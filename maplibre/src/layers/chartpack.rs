//! A custom style layer that draws chart packs straight from their native grids on the GPU.
//!
//! Stored tiles are decoded off the render thread and drawn as meshes whose vertices are placed by
//! each chart's exact inverse projection, so there is no resampling into Web Mercator: charts in
//! any supported projection, including polar ones, land on the flat map and on the globe with one
//! filtering step. While a tile loads, the nearest loaded coarser tile covering it is drawn.

use std::{
    collections::{HashMap, HashSet, VecDeque},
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

/// Stored tiles kept on the GPU; each is one byte per pixel (256 KiB for 512² tiles, so 192 MiB
/// ceiling), enough for a full 57-sheet chart set or two fine sheets pitched to the horizon plus
/// stand-in ancestors without eviction thrash.
const RESIDENT_TILES: usize = 768;
/// Decoded tiles uploaded per frame: 6 MiB of one-byte texels, bounding a frame's upload cost.
const UPLOADS_PER_FRAME: usize = 24;
/// Coarser levels searched for a stand-in while a tile loads (removed: walks to coarsest).
const DESCENDANT_FALLBACK_DEPTH: u8 = 2;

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
    progress: Arc<LoadProgress>,
}

/// How far the current view's tiles have loaded, readable from any thread.
#[derive(Debug, Default)]
pub struct LoadProgress {
    wanted: AtomicU32,
    resident: AtomicU32,
    delivered: AtomicU32,
    queued_uploads: AtomicU32,
}

impl LoadProgress {
    /// Tiles the last frame wanted.
    pub fn wanted(&self) -> u32 {
        self.wanted.load(Ordering::Relaxed)
    }

    /// Tiles the last frame wanted that were not yet on the GPU (drawn from a coarser stand-in).
    pub fn pending(&self) -> u32 {
        self.wanted
            .load(Ordering::Relaxed)
            .saturating_sub(self.resident.load(Ordering::Relaxed))
    }

    /// Whether decoded tiles have arrived from background workers or wait in the upload queue
    /// (excluding background decodes still in flight).
    pub fn has_ready_work(&self) -> bool {
        self.delivered.load(Ordering::Relaxed) > 0
            || self.queued_uploads.load(Ordering::Relaxed) > 0
    }

    pub(super) fn set_delivered(&self, count: usize) {
        self.delivered
            .store(u32::try_from(count).unwrap_or(u32::MAX), Ordering::Relaxed);
    }

    pub(super) fn set_queued_uploads(&self, count: usize) {
        self.queued_uploads
            .store(u32::try_from(count).unwrap_or(u32::MAX), Ordering::Relaxed);
    }
}

impl ChartpackLayer {
    /// Opens the packs at `paths` as one chart set for the style layer `id` (`"type": "custom"`);
    /// charts draw in the order the files and their charts come.
    pub fn open(id: impl Into<String>, paths: &[&Path]) -> Result<Self, OpenError> {
        let progress: Arc<LoadProgress> = Arc::default();
        Ok(Self {
            id: id.into(),
            loader: Loader::open(paths, progress.clone())?,
            gpu: None,
            tiles: HashMap::new(),
            ready: VecDeque::new(),
            draws: Vec::new(),
            clock: 0,
            wrong_body_reported: false,
            opacity: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            progress,
        })
    }

    /// Blocks until every requested tile has been decoded or `timeout` passes; `true` when idle.
    /// Hosts that render on demand use it to know when another frame will show new tiles.
    pub fn idle_waiter(&self) -> impl Fn(std::time::Duration) -> bool + Send + Sync + 'static {
        let queue = self.loader.queue.clone();
        move |timeout| queue.wait_idle(timeout)
    }

    /// A handle reporting how far the current view has loaded; hosts that draw on demand keep
    /// drawing while [`LoadProgress::pending`] is non-zero.
    pub fn load_progress(&self) -> Arc<LoadProgress> {
        self.progress.clone()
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
            if self.tiles.contains_key(&loaded.key) {
                continue;
            }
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
        self.progress.set_queued_uploads(self.ready.len());
    }

    fn evict(&mut self) {
        let meta = &self.loader.meta;
        let to_remove = select_eviction_keys(
            meta,
            self.tiles.iter().map(|(k, t)| (*k, t.last_used)),
            self.clock,
            RESIDENT_TILES,
        );
        for key in to_remove {
            self.tiles.remove(&key);
        }
    }
}

fn is_coarsest_tile(meta: &maplibre_chartpack::format::PackMetadata, key: TileKey) -> bool {
    meta.charts
        .get(key.chart as usize)
        .is_some_and(|chart| usize::from(key.level) + 1 >= chart.levels.len())
}

pub(super) fn select_eviction_keys(
    meta: &maplibre_chartpack::format::PackMetadata,
    entries: impl Iterator<Item = (TileKey, u64)>,
    clock: u64,
    limit: usize,
) -> Vec<TileKey> {
    let items: Vec<(TileKey, u64)> = entries.collect();
    if items.len() <= limit {
        return Vec::new();
    }
    let mut by_age: Vec<(u64, TileKey)> = items
        .iter()
        .filter(|(k, last_used)| *last_used < clock && !is_coarsest_tile(meta, *k))
        .map(|(k, last_used)| (*last_used, *k))
        .collect();
    by_age.sort_unstable();
    let excess = items.len() - limit;
    by_age.into_iter().take(excess).map(|(_, key)| key).collect()
}

fn collect_descendants_rec(
    meta: &maplibre_chartpack::format::PackMetadata,
    is_resident: &impl Fn(TileKey) -> bool,
    key: TileKey,
    depth: u8,
    out: &mut Vec<TileKey>,
) -> bool {
    if is_resident(key) {
        out.push(key);
        return true;
    }
    if depth == 0 || key.level == 0 {
        return false;
    }
    let Some(chart) = meta.charts.get(key.chart as usize) else {
        return false;
    };
    let child_level = key.level - 1;
    let Some(child_meta) = chart.levels.get(usize::from(child_level)) else {
        return false;
    };
    let mut all_covered = true;
    for dy in 0..2_u32 {
        let crow = key.row.saturating_mul(2).saturating_add(dy);
        if crow >= child_meta.rows {
            continue;
        }
        for dx in 0..2_u32 {
            let ccol = key.col.saturating_mul(2).saturating_add(dx);
            if ccol >= child_meta.cols {
                continue;
            }
            let child = TileKey {
                chart: key.chart,
                level: child_level,
                col: ccol,
                row: crow,
            };
            if !collect_descendants_rec(meta, is_resident, child, depth - 1, out) {
                all_covered = false;
            }
        }
    }
    all_covered
}

fn collect_resident_descendants(
    meta: &maplibre_chartpack::format::PackMetadata,
    is_resident: &impl Fn(TileKey) -> bool,
    key: TileKey,
    depth: u8,
) -> (Vec<TileKey>, bool) {
    let mut out = Vec::new();
    let complete = collect_descendants_rec(meta, is_resident, key, depth, &mut out);
    (out, complete)
}

fn nearest_resident_ancestor(
    meta: &maplibre_chartpack::format::PackMetadata,
    is_resident: &impl Fn(TileKey) -> bool,
    mut key: TileKey,
) -> Option<TileKey> {
    while let Some(parent) = select::parent(meta, key) {
        if is_resident(parent) {
            return Some(parent);
        }
        key = parent;
    }
    None
}

pub(super) fn collect_stand_ins_with(
    meta: &maplibre_chartpack::format::PackMetadata,
    is_resident: &impl Fn(TileKey) -> bool,
    key: TileKey,
    opacity: f32,
    out: &mut Vec<TileKey>,
    seen: &mut HashSet<TileKey>,
) {
    if is_resident(key) {
        if seen.insert(key) {
            out.push(key);
        }
        return;
    }
    let (descendants, complete) =
        collect_resident_descendants(meta, is_resident, key, DESCENDANT_FALLBACK_DEPTH);
    if complete && !descendants.is_empty() {
        for desc in descendants {
            if seen.insert(desc) {
                out.push(desc);
            }
        }
        return;
    }
    if let Some(ancestor) = nearest_resident_ancestor(meta, is_resident, key) {
        if seen.insert(ancestor) {
            out.push(ancestor);
        }
        if opacity >= 0.999 {
            for desc in descendants {
                if seen.insert(desc) {
                    out.push(desc);
                }
            }
        }
        return;
    }
    for desc in descendants {
        if seen.insert(desc) {
            out.push(desc);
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
        let wanted = if ctx.projection.transition > 0.0 {
            select::visible_tiles_globe(&self.loader.meta, ctx)
        } else {
            let view = ViewEstimate::new(
                (ctx.center.latitude, ctx.center.longitude),
                (metres_per_pixel(ctx), globe_radius),
                ctx.viewport,
                (ctx.pitch_deg, ctx.bearing_deg),
            );
            select::visible_tiles(&self.loader.meta, &view)
        };
        let resident = wanted
            .iter()
            .filter(|k| self.tiles.contains_key(k) || self.loader.queue.failed(k))
            .count();
        self.progress.wanted.store(
            u32::try_from(wanted.len()).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        self.progress.resident.store(
            u32::try_from(resident).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        let waiting: HashSet<TileKey> = self.ready.iter().map(|t| t.key).collect();
        let mut want_queue: Vec<TileKey> = wanted
            .iter()
            .filter(|k| !self.tiles.contains_key(k) && !waiting.contains(k))
            .copied()
            .collect();
        let mut queued_or_wanted: HashSet<TileKey> = want_queue.iter().copied().collect();
        let mut seen_charts: HashSet<u32> = HashSet::new();
        for &k in &wanted {
            if !seen_charts.insert(k.chart) {
                continue;
            }
            let Some(chart) = self.loader.meta.charts.get(k.chart as usize) else {
                continue;
            };
            let Some(coarsest_lvl) = chart
                .levels
                .len()
                .checked_sub(1)
                .and_then(|l| u8::try_from(l).ok())
            else {
                continue;
            };
            let Some(level_meta) = chart.levels.get(usize::from(coarsest_lvl)) else {
                continue;
            };
            for row in 0..level_meta.rows {
                for col in 0..level_meta.cols {
                    let overview = TileKey {
                        chart: k.chart,
                        level: coarsest_lvl,
                        col,
                        row,
                    };
                    if !self.tiles.contains_key(&overview)
                        && !waiting.contains(&overview)
                        && queued_or_wanted.insert(overview)
                    {
                        want_queue.push(overview);
                    }
                }
            }
        }
        self.loader.want(want_queue);
        let opacity = f32::from_bits(self.opacity.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        let mut draws: Vec<TileKey> = Vec::with_capacity(wanted.len());
        let mut seen_draws: HashSet<TileKey> = HashSet::with_capacity(wanted.len());
        let is_resident = |k: TileKey| self.tiles.contains_key(&k);
        for key in wanted {
            collect_stand_ins_with(
                &self.loader.meta,
                &is_resident,
                key,
                opacity,
                &mut draws,
                &mut seen_draws,
            );
        }
        draws.sort_by_key(|k| (k.chart, std::cmp::Reverse(k.level)));
        for key in &draws {
            if let Some(tile) = self.tiles.get_mut(key) {
                tile.last_used = self.clock;
            }
        }
        self.evict();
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
