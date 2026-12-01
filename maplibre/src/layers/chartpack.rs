//! A custom style layer that draws chart packs straight from their native grids on the GPU.
//!
//! Stored tiles are decoded off the render thread and drawn as meshes whose vertices are placed by
//! each chart's exact inverse projection, so there is no resampling into Web Mercator: charts in
//! any supported projection, including polar ones, land on the flat map and on the globe with one
//! filtering step. While a tile loads, the nearest loaded coarser tile covering it is drawn.

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
};

use cgmath::{Matrix4, Vector4};
use maplibre_chartpack::format::TileKey;

use crate::custom_layer::{CustomLayerContext, CustomStyleLayer};

mod gpu;
mod loader;
mod mesh;
mod select;

pub use loader::OpenError;

use self::{
    gpu::{Gpu, GpuTile},
    loader::Loader,
    select::ViewEstimate,
};

/// Stored tiles kept on the GPU; each is one byte per pixel (256 KiB for 512² tiles, so 80 MiB
/// in all), enough for two charts that both fill a turned, pitched iPad Pro view.
const RESIDENT_TILES: usize = 320;
/// Decoded tiles uploaded per frame, bounding the upload cost of a single frame.
const UPLOADS_PER_FRAME: usize = 6;
/// Coarser levels searched for a stand-in while a tile loads.
const FALLBACK_LEVELS: u8 = 4;

/// Draws one chart pack as the custom style layer `id`.
pub struct ChartpackLayer {
    id: String,
    loader: Loader,
    gpu: Option<Gpu>,
    tiles: HashMap<TileKey, GpuTile>,
    /// Decoded tiles waiting for upload.
    ready: VecDeque<loader::LoadedTile>,
    draws: Vec<TileKey>,
    clock: u64,
    /// Set once a body mismatch has been logged.
    wrong_body_reported: bool,
    opacity: Arc<AtomicU32>,
}

impl ChartpackLayer {
    /// Opens the pack at `path` for the style layer `id` (`"type": "custom"`).
    pub fn open(id: impl Into<String>, path: &Path) -> Result<Self, OpenError> {
        Ok(Self {
            id: id.into(),
            loader: Loader::open(path)?,
            gpu: None,
            tiles: HashMap::new(),
            ready: VecDeque::new(),
            draws: Vec::new(),
            clock: 0,
            wrong_body_reported: false,
            opacity: Arc::new(AtomicU32::new(1.0f32.to_bits())),
        })
    }

    /// Blocks until every requested tile has been decoded or `timeout` passes; `true` when idle.
    /// Hosts that render on demand use it to know when another frame will show new tiles.
    pub fn idle_waiter(&self) -> impl Fn(std::time::Duration) -> bool + Send + Sync + 'static {
        let outstanding = self.loader.outstanding.clone();
        move |timeout| outstanding.wait_idle(timeout)
    }

    /// A handle that sets the layer's opacity in `0..=1` from any thread.
    pub fn opacity_handle(&self) -> Arc<AtomicU32> {
        self.opacity.clone()
    }

    fn upload_finished(&mut self, ctx: &CustomLayerContext<'_>) {
        self.ready.extend(self.loader.drain());
        let Some(gpu) = &self.gpu else { return };
        for _ in 0..UPLOADS_PER_FRAME {
            let Some(loaded) = self.ready.pop_front() else {
                break;
            };
            let Some(chart) = self.loader.meta.charts.get(loaded.key.chart as usize) else {
                continue;
            };
            let Some(mesh) = mesh::build(chart, loaded.key) else {
                continue;
            };
            let place = (loaded.key.chart as usize, chart.tile_size);
            if let Some(tile) = gpu.upload(ctx.device, ctx.queue, place, &loaded.indices, mesh) {
                self.tiles.insert(loaded.key, tile);
            }
        }
    }

    /// The tile to draw for `key`: itself when resident, else its nearest resident ancestor.
    fn stand_in(&self, key: TileKey) -> Option<TileKey> {
        let mut candidate = Some(key);
        for _ in 0..=FALLBACK_LEVELS {
            let current = candidate?;
            if self.tiles.contains_key(&current) {
                return Some(current);
            }
            candidate = select::parent(&self.loader.meta, current);
        }
        None
    }

    fn evict(&mut self) {
        if self.tiles.len() <= RESIDENT_TILES {
            return;
        }
        let mut by_age: Vec<(u64, TileKey)> =
            self.tiles.iter().map(|(k, t)| (t.last_used, *k)).collect();
        by_age.sort_unstable();
        let excess = self.tiles.len() - RESIDENT_TILES;
        for (_, key) in by_age.into_iter().take(excess) {
            self.tiles.remove(&key);
        }
    }
}

/// Framebuffer pixels between two clip-space points.
fn pixel_distance(a: Vector4<f64>, b: Vector4<f64>, viewport: [u32; 2]) -> f64 {
    let half = [f64::from(viewport[0]) / 2.0, f64::from(viewport[1]) / 2.0];
    let (ax, ay) = (a.x / a.w * half[0], a.y / a.w * half[1]);
    let (bx, by) = (b.x / b.w * half[0], b.y / b.w * half[1]);
    (bx - ax).hypot(by - ay)
}

/// Ground metres per framebuffer pixel at the view centre, measured through the projection the
/// frame actually uses: the globe matrix once the globe is in, the flat view otherwise.
fn metres_per_pixel(ctx: &CustomLayerContext<'_>) -> f64 {
    let (lat, lon) = (
        ctx.center.latitude.to_radians(),
        ctx.center.longitude.to_radians(),
    );
    let step = 1e-4;
    let pixels = if ctx.projection.transition > 0.0 {
        let globe = Matrix4::from(ctx.projection.main_matrix.map(|c| c.map(f64::from)));
        let point = |lon: f64| {
            let p = crate::projection::globe::angular_radians_to_unit_sphere(lon, lat);
            globe * Vector4::new(p.x, p.y, p.z, 1.0)
        };
        pixel_distance(
            point(lon),
            point(lon + step / lat.cos().max(1e-6)),
            ctx.viewport,
        )
    } else {
        let world_size = 512.0 * ctx.zoom.exp2();
        let x = (ctx.center.longitude + 180.0) / 360.0 * world_size;
        let y = (1.0 - lat.tan().asinh() / std::f64::consts::PI) / 2.0 * world_size;
        let view_proj = Matrix4::from(ctx.view_proj);
        let dx = step / (2.0 * std::f64::consts::PI) * world_size / lat.cos().max(1e-6);
        let a = view_proj * Vector4::new(x, y, 0.0, 1.0);
        let b = view_proj * Vector4::new(x + dx, y, 0.0, 1.0);
        pixel_distance(a, b, ctx.viewport)
    };
    step * f64::from(ctx.projection.radius_meters) / pixels.max(1e-9)
}

impl CustomStyleLayer for ChartpackLayer {
    fn id(&self) -> &str {
        &self.id
    }

    fn initialize(
        &mut self,
        _device: &wgpu::Device,
        _queue: &crate::render::upload_queue::UploadQueue,
        _color_format: wgpu::TextureFormat,
        _sample_count: u32,
    ) {
        self.gpu = None;
    }

    fn prepare(&mut self, ctx: &CustomLayerContext<'_>) {
        let globe_radius = f64::from(ctx.projection.radius_meters);
        let pack_radius = self.loader.meta.body.mean_radius_m;
        if (pack_radius / globe_radius - 1.0).abs() > 0.01 {
            if !self.wrong_body_reported {
                tracing::error!(
                    pack = %self.loader.meta.body.name,
                    pack_radius,
                    globe_radius,
                    "chart pack maps another body than the map; not drawing it"
                );
                self.wrong_body_reported = true;
            }
            self.draws.clear();
            return;
        }
        if self.gpu.is_none() {
            self.gpu = Some(Gpu::new(ctx, &self.loader.meta));
        }
        self.clock = self.clock.wrapping_add(1);
        self.upload_finished(ctx);
        let view = ViewEstimate::new(
            (ctx.center.latitude, ctx.center.longitude),
            (metres_per_pixel(ctx), globe_radius),
            ctx.viewport,
            (ctx.pitch_deg, ctx.bearing_deg),
        );
        let wanted = select::visible_tiles(&self.loader.meta, &view);
        let mut draws: Vec<TileKey> = Vec::with_capacity(wanted.len());
        for key in wanted {
            if !self.tiles.contains_key(&key) {
                self.loader.request(key);
            }
            if let Some(found) = self.stand_in(key) {
                if !draws.contains(&found) {
                    draws.push(found);
                }
            }
        }
        draws.sort_by_key(|k| (k.chart, std::cmp::Reverse(k.level)));
        for key in &draws {
            if let Some(tile) = self.tiles.get_mut(key) {
                tile.last_used = self.clock;
            }
        }
        self.evict();
        let opacity = f32::from_bits(self.opacity.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        if let Some(gpu) = &self.gpu {
            gpu.write_frame(
                ctx.queue,
                ctx,
                opacity,
                draws.iter().filter_map(|k| self.tiles.get(k)),
            );
        }
        self.draws = draws;
    }

    fn render<'pass>(
        &'pass self,
        pass: &mut wgpu::RenderPass<'pass>,
        _ctx: &CustomLayerContext<'_>,
    ) {
        let Some(gpu) = &self.gpu else { return };
        gpu.draw(pass, self.draws.iter().filter_map(|k| self.tiles.get(k)));
    }

    fn deinitialize(&mut self) {
        self.tiles.clear();
        self.ready.clear();
        self.draws.clear();
        self.gpu = None;
    }
}

#[cfg(test)]
mod tests;
