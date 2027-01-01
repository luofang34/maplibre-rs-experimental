//! Uploads raster imagery and shared `raster-dem` elevation textures to the GPU.

use crate::{
    context::MapContext,
    coords::WorldTileCoords,
    raster::{
        resource::RasterResources, AvailableRasterLayerData, RasterLayerData,
        RasterLayersDataComponent,
    },
    render::{
        eventually::{Eventually, Eventually::Initialized},
        memory_budget::{FrameUploads, UploadKind},
        Renderer,
    },
    schedule::system::{SystemError, SystemResult},
    tcs::tiles::Tiles,
    terrain::{DemLayersComponent, GpuDemPool},
};

#[derive(Default)]
struct RasterUploadCache {
    last_key: Option<(u64, u64, u64, u64, usize)>,
    last_deferred: bool,
}

pub fn upload_system(
    MapContext {
        style,
        view_state,
        world,
        renderer: Renderer { device, queue, .. },
        ..
    }: &mut MapContext,
) -> SystemResult {
    let Some(Initialized(raster_resources)) = world.resources.get::<Eventually<RasterResources>>()
    else {
        return Ok(());
    };
    let pre_raster_gen = raster_resources.mutation_generation();
    if crate::render::eye_covering::EyeInFrame::reuses_content(world) {
        return Ok(());
    }
    let has_media_sources = style.cached_has_media_sources();
    let has_raster_or_media = style
        .cached_has_any_raster_type(&crate::io::tile_sources::RASTER_LAYER_TYPES)
        || has_media_sources;
    if !has_raster_or_media
        && world
            .tiles
            .pyramid_of::<RasterLayersDataComponent>()
            .is_empty()
        && world.tiles.pyramid_of::<DemLayersComponent>().is_empty()
    {
        return Ok(());
    }
    let has_active_media = has_media_sources
        && style.sources.values().any(|s| {
            matches!(
                s,
                crate::style::source::Source::Video(v) if v.frame.is_some()
            ) || matches!(
                s,
                crate::style::source::Source::Canvas(c) if c.frame.is_some()
            )
        });
    let pre_key = (
        crate::raster::raster_arrival_epoch(world),
        crate::terrain::dem_arrival_epoch(world),
        pre_raster_gen,
        style.revision(),
        world.tiles.len(),
    );
    if !has_active_media
        && world
            .resources
            .get::<RasterUploadCache>()
            .is_some_and(|c| !c.last_deferred && c.last_key == Some(pre_key))
    {
        return Ok(());
    }
    if has_active_media {
        crate::raster::media_source::sync_media_sources(style, view_state, world);
    }
    world.resources.get_or_init_mut::<FrameUploads>();
    world.resources.get_or_init_mut::<GpuDemPool>();
    let visible = collect_visible_tiles(world);
    let cam_center = camera_mercator_center(view_state);
    let Some((Initialized(raster_resources), budget, gpu_dem_pool)) = world.resources.query_mut::<(
        &mut Eventually<RasterResources>,
        &mut FrameUploads,
        &mut GpuDemPool,
    )>() else {
        return Err(SystemError::Dependencies);
    };

    let mut source_tiles: Vec<WorldTileCoords> = world
        .tiles
        .pyramid_of::<RasterLayersDataComponent>()
        .coords_coarse_to_fine()
        .collect();
    sort_by_viewport_and_distance(&mut source_tiles, &visible, cam_center);
    let mut deferred = upload_raster_layer(
        raster_resources,
        (device, queue),
        &mut world.tiles,
        source_tiles,
        budget,
    );
    if !deferred {
        let mut dem_tiles: Vec<WorldTileCoords> = world
            .tiles
            .pyramid_of::<DemLayersComponent>()
            .coords_coarse_to_fine()
            .collect();
        sort_by_viewport_and_distance(&mut dem_tiles, &visible, cam_center);
        deferred |= upload_dem_layers(
            style,
            raster_resources,
            gpu_dem_pool,
            (device, queue),
            &world.tiles,
            dem_tiles,
            budget,
        );
    }
    let post_raster_gen = raster_resources.mutation_generation();
    let post_key = (
        crate::raster::raster_arrival_epoch(world),
        crate::terrain::dem_arrival_epoch(world),
        post_raster_gen,
        style.revision(),
        world.tiles.len(),
    );
    world.resources.insert(RasterUploadCache {
        last_key: Some(post_key),
        last_deferred: deferred,
    });
    if deferred {
        crate::render::frame_signals::defer_uploads(world);
    }

    Ok(())
}

fn collect_visible_tiles(
    world: &crate::tcs::world::World,
) -> rustc_hash::FxHashSet<WorldTileCoords> {
    let mut visible = rustc_hash::FxHashSet::default();
    if let Some(Initialized(pattern)) = world
        .resources
        .get::<Eventually<crate::render::tile_view_pattern::WgpuTileViewPattern>>()
    {
        for tile in pattern.iter() {
            visible.insert(tile.coords());
            tile.render(|shape| {
                visible.insert(shape.coords());
            });
        }
    }
    visible
}

fn camera_mercator_center(view_state: &crate::render::view_state::ViewState) -> (f64, f64) {
    let world_size = crate::coords::TILE_SIZE * 2.0_f64.powf(view_state.zoom().value());
    if world_size <= 0.0 || !world_size.is_finite() {
        return (0.5, 0.5);
    }
    let pos = view_state.camera().position();
    (pos.x / world_size, pos.y / world_size)
}

fn normalized_dist_sq(coords: WorldTileCoords, (cam_x, cam_y): (f64, f64)) -> f64 {
    let scale = 2.0_f64.powi(i32::from(u8::from(coords.z)));
    let mut dx = ((f64::from(coords.x) + 0.5) / scale - cam_x).abs();
    if dx > 0.5 {
        dx = 1.0 - dx;
    }
    let dy = (f64::from(coords.y) + 0.5) / scale - cam_y;
    dx * dx + dy * dy
}

fn sort_by_viewport_and_distance(
    tiles: &mut [WorldTileCoords],
    visible: &rustc_hash::FxHashSet<WorldTileCoords>,
    cam_center: (f64, f64),
) {
    tiles.sort_by(|a, b| {
        (!visible.contains(a))
            .cmp(&(!visible.contains(b)))
            .then_with(|| {
                normalized_dist_sq(*a, cam_center).total_cmp(&normalized_dist_sq(*b, cam_center))
            })
            .then_with(|| u8::from(a.z).cmp(&u8::from(b.z)))
            .then_with(|| (a.x, a.y).cmp(&(b.x, b.y)))
    });
}

#[cfg(test)]
const MOVING_RASTER_UPLOADS_PER_FRAME: usize = 16;
#[cfg(all(not(test), not(target_arch = "wasm32")))]
const MOVING_RASTER_UPLOADS_PER_FRAME: usize = 4;
#[cfg(all(not(test), target_arch = "wasm32"))]
const MOVING_RASTER_UPLOADS_PER_FRAME: usize = 2;
#[cfg(not(target_arch = "wasm32"))]
const RASTER_BYTES_LIMITS: (usize, usize) = (4_200_000, 4_500_000);
#[cfg(target_arch = "wasm32")]
const RASTER_BYTES_LIMITS: (usize, usize) = (2_100_000, 2_500_000);
#[cfg(not(target_arch = "wasm32"))]
const RASTER_COUNT_AND_US: ((usize, u64), (usize, u64)) = ((8, 2_000), (2, 1_500));
#[cfg(target_arch = "wasm32")]
const RASTER_COUNT_AND_US: ((usize, u64), (usize, u64)) = ((4, 1_500), (2, 1_200));
const MOVING_RASTER_BUDGET: std::time::Duration = std::time::Duration::from_micros(700);
const MOVING_DEM_UPLOADS_PER_FRAME: usize = 1;
const MOVING_DEM_BUDGET: std::time::Duration = std::time::Duration::from_micros(800);

type PacingStart = instant::Instant;

#[inline]
fn pacing_start() -> PacingStart {
    instant::Instant::now()
}

#[inline]
fn pacing_reached(
    (moving, paced): (bool, bool),
    count: usize,
    (max_count, max_bytes, max_elapsed): (usize, usize, std::time::Duration),
    next_total_bytes: usize,
    started: PacingStart,
) -> bool {
    if !paced || (cfg!(test) && !moving) {
        return false;
    }
    count >= 1
        && (count >= max_count
            || next_total_bytes > max_bytes
            || (!cfg!(test) && started.elapsed() >= max_elapsed))
}

#[inline]
fn native_raster_pacing_reached(
    (moving, paced): (bool, bool),
    count: usize,
    next_total_bytes: usize,
    started: PacingStart,
) -> bool {
    let limits = if moving {
        (
            MOVING_RASTER_UPLOADS_PER_FRAME,
            RASTER_BYTES_LIMITS.0,
            MOVING_RASTER_BUDGET,
        )
    } else {
        (
            RASTER_COUNT_AND_US.0 .0,
            RASTER_BYTES_LIMITS.1,
            std::time::Duration::from_micros(RASTER_COUNT_AND_US.0 .1),
        )
    };
    pacing_reached((moving, paced), count, limits, next_total_bytes, started)
}

#[inline]
fn native_dem_pacing_reached(
    (moving, paced): (bool, bool),
    count: usize,
    started: PacingStart,
) -> bool {
    let (max_count, max_elapsed) = if moving {
        (MOVING_DEM_UPLOADS_PER_FRAME, MOVING_DEM_BUDGET)
    } else {
        (
            RASTER_COUNT_AND_US.1 .0,
            std::time::Duration::from_micros(RASTER_COUNT_AND_US.1 .1),
        )
    };
    pacing_reached(
        (moving, paced),
        count,
        (max_count, usize::MAX, max_elapsed),
        0,
        started,
    )
}

/// Uploads the imagery textures of loaded tiles that the frame's budget admits, immediately
/// releasing uploaded CPU `RgbaImage` pixel buffers; returns `true` when some wait for a later frame.
#[tracing::instrument(skip_all)]
fn upload_raster_layer(
    raster_resources: &mut RasterResources,
    (device, queue): (&wgpu::Device, &crate::render::upload_queue::UploadQueue),
    tiles: &mut Tiles,
    source_tiles: impl IntoIterator<Item = WorldTileCoords>,
    budget: &mut FrameUploads,
) -> bool {
    let mut mipmapped = Vec::new();
    let mut deferred = false;
    let pacing = (budget.is_moving(), budget.is_paced());
    let started = pacing_start();
    let mut uploaded_count = 0_usize;
    let mut uploaded_bytes = 0_usize;
    'tiles: for coords in source_tiles {
        let Some(layers) = tiles.query_mut::<&mut RasterLayersDataComponent>(coords) else {
            continue;
        };
        for data in &mut layers.layers {
            if let RasterLayerData::Available(data) = data {
                if data.image.is_empty() {
                    continue;
                }
                // A result that lands after its source left the style is never drawn.
                if !raster_resources.draws(&data.source) {
                    continue;
                }
                if raster_resources.imagery_is_current(&data.source, coords) {
                    data.image = image::RgbaImage::new(0, 0);
                    continue;
                }
                let tile_bytes = data.image.as_raw().len();
                let next_total_bytes = uploaded_bytes.saturating_add(tile_bytes);
                if native_raster_pacing_reached(pacing, uploaded_count, next_total_bytes, started)
                    || !budget.take(UploadKind::Image, tile_bytes)
                {
                    deferred = true;
                    break 'tiles;
                }
                mipmapped.push(upload_imagery(
                    raster_resources,
                    device,
                    queue,
                    coords,
                    data,
                ));
                uploaded_count = uploaded_count.wrapping_add(1);
                uploaded_bytes = next_total_bytes;
                data.image = image::RgbaImage::new(0, 0);
            }
        }
    }
    // One submission fills every new texture's mip chain.
    raster_resources.generate_mipmaps(device, queue, &mipmapped);
    deferred
}

/// Uploads or reuses shared `(dim + 4) x (dim + 4)` DEM textures in [`GpuDemPool`] for every
/// `hillshade` and `color-relief` source drawn by the style.
#[tracing::instrument(skip_all)]
fn upload_dem_layers(
    style: &crate::style::Style,
    raster_resources: &mut RasterResources,
    gpu_dem_pool: &mut GpuDemPool,
    (device, queue): (&wgpu::Device, &crate::render::upload_queue::UploadQueue),
    tiles: &Tiles,
    dem_tiles: impl IntoIterator<Item = WorldTileCoords>,
    budget: &mut FrameUploads,
) -> bool {
    let mut deferred = false;
    let pacing = (budget.is_moving(), budget.is_paced());
    let started = pacing_start();
    let mut uploaded_count = 0_usize;
    'tiles: for coords in dem_tiles {
        let Some(layers) = tiles.query::<&DemLayersComponent>(coords) else {
            continue;
        };
        for (source, dem) in layers.iter() {
            if !raster_resources.draws(source)
                || raster_resources.dem_is_current(source, coords, dem)
            {
                continue;
            }
            let pool_source = crate::terrain::dem_store::canonical_dem_source(style, source);
            let needs_gpu_write = gpu_dem_pool.needs_upload(&pool_source, coords, dem);
            let dem_bytes = dem.pixels().len();
            if needs_gpu_write
                && (budget.heavy_moving_image_uploaded()
                    || native_dem_pacing_reached(pacing, uploaded_count, started)
                    || !budget.take(UploadKind::Image, dem_bytes))
            {
                deferred = true;
                break 'tiles;
            }
            let entry = if needs_gpu_write {
                uploaded_count = uploaded_count.wrapping_add(1);
                gpu_dem_pool.upload(device, queue, &pool_source, coords, dem)
            } else if let Some(existing) = gpu_dem_pool.get(&pool_source, coords) {
                existing
            } else {
                uploaded_count = uploaded_count.wrapping_add(1);
                gpu_dem_pool.upload(device, queue, &pool_source, coords, dem)
            };
            raster_resources.bind_dem_texture(
                device,
                source,
                coords,
                &entry.texture,
                dem.revision_key(),
            );
        }
    }
    deferred
}

/// Uploads an imagery tile stored at `coords` and returns its `wgpu::Texture` handle for mipmap
/// generation.
fn upload_imagery(
    raster_resources: &mut RasterResources,
    device: &wgpu::Device,
    queue: &crate::render::upload_queue::UploadQueue,
    coords: WorldTileCoords,
    data: &AvailableRasterLayerData,
) -> wgpu::Texture {
    let (width, height) = data.image.dimensions();

    // Raster style colors are sampled in the encoded color space, matching WebGL's default
    // RGBA upload path. An sRGB texture view would decode the texels to linear values before
    // writing them to the non-sRGB render target, making imagery too dark.
    let texture = raster_resources.create_imagery_texture(device, width, height);

    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            aspect: wgpu::TextureAspect::All,
            texture: texture.as_ref(),
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
        },
        &data.image,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * width),
            rows_per_image: Some(height),
        },
        texture.extent(),
    );

    let mips = texture.as_ref().clone();
    raster_resources.bind_texture(device, &data.source, &coords, texture);
    mips
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod priority_tests {
    use super::*;
    use crate::coords::ZoomLevel;

    #[test]
    fn raster_uploads_prioritize_visible_and_nearest_tiles() {
        let z2 = ZoomLevel::new(2);
        let far_vis = WorldTileCoords::from((3, 3, z2));
        let near_vis = WorldTileCoords::from((1, 1, z2));
        let near_off = WorldTileCoords::from((1, 2, z2));
        let mut visible = rustc_hash::FxHashSet::default();
        visible.insert(far_vis);
        visible.insert(near_vis);
        let mut tiles = vec![near_off, far_vis, near_vis];
        sort_by_viewport_and_distance(&mut tiles, &visible, (0.375, 0.375));
        assert_eq!(tiles, vec![near_vis, far_vis, near_off]);
    }
}
