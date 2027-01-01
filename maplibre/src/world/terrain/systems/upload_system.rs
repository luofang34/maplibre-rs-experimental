//! Uploads decoded DEM tiles to the shared GPU elevation pool and binds them for terrain meshes.

use crate::{
    context::MapContext,
    io::tile_sources::RasterSourceId,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        memory_budget::{FrameUploads, UploadKind},
        Renderer,
    },
    schedule::system::SystemResult,
    terrain::{
        gpu_dem_pool::GpuDemPool, resources::TerrainResources, source::dem_source, DemTileComponent,
    },
};

#[derive(Default)]
struct TerrainUploadCache {
    last_key: Option<(u64, u64, usize, u64, usize, usize)>,
    last_deferred: bool,
}

const MOVING_TERRAIN_DEM_UPLOADS_PER_FRAME: usize = 1;
const MOVING_TERRAIN_DEM_BUDGET: std::time::Duration = std::time::Duration::from_micros(800);
const STATIONARY_TERRAIN_DEM_UPLOADS_PER_FRAME: usize = 2;
#[cfg(not(target_arch = "wasm32"))]
const STATIONARY_TERRAIN_DEM_BUDGET: std::time::Duration = std::time::Duration::from_micros(1_500);
#[cfg(target_arch = "wasm32")]
const STATIONARY_TERRAIN_DEM_BUDGET: std::time::Duration = std::time::Duration::from_micros(1_200);

#[inline]
fn dem_pacing_reached(
    count: usize,
    (moving, paced): (bool, bool),
    started: instant::Instant,
) -> bool {
    if !paced || (cfg!(test) && !moving) {
        return false;
    }
    let (max_count, max_elapsed) = if moving {
        (
            MOVING_TERRAIN_DEM_UPLOADS_PER_FRAME,
            MOVING_TERRAIN_DEM_BUDGET,
        )
    } else {
        (
            STATIONARY_TERRAIN_DEM_UPLOADS_PER_FRAME,
            STATIONARY_TERRAIN_DEM_BUDGET,
        )
    };
    count >= 1 && (count >= max_count || (!cfg!(test) && started.elapsed() >= max_elapsed))
}

fn collect_visible_tiles(
    world: &crate::tcs::world::World,
) -> rustc_hash::FxHashSet<crate::coords::WorldTileCoords> {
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

fn normalized_dist_sq(coords: crate::coords::WorldTileCoords, (cam_x, cam_y): (f64, f64)) -> f64 {
    let scale = 2.0_f64.powi(i32::from(u8::from(coords.z)));
    let mut dx = ((f64::from(coords.x) + 0.5) / scale - cam_x).abs();
    if dx > 0.5 {
        dx = 1.0 - dx;
    }
    let dy = (f64::from(coords.y) + 0.5) / scale - cam_y;
    dx * dx + dy * dy
}

fn sort_dem_uploads<T>(
    uploads: &mut [(crate::coords::WorldTileCoords, T)],
    visible: &rustc_hash::FxHashSet<crate::coords::WorldTileCoords>,
    cam_center: (f64, f64),
) {
    uploads.sort_by(|(a, _), (b, _)| {
        let a_vis = !visible.contains(a);
        let b_vis = !visible.contains(b);
        a_vis
            .cmp(&b_vis)
            .then_with(|| {
                normalized_dist_sq(*a, cam_center).total_cmp(&normalized_dist_sq(*b, cam_center))
            })
            .then_with(|| u8::from(a.z).cmp(&u8::from(b.z)))
            .then_with(|| a.x.cmp(&b.x))
            .then_with(|| a.y.cmp(&b.y))
    });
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
    if crate::render::eye_covering::EyeInFrame::reuses_content(world) {
        return Ok(());
    }
    let Some(dem_spec) = dem_source(style) else {
        return Ok(());
    };
    let source_id = crate::terrain::dem_store::canonical_dem_source(
        style,
        &RasterSourceId::from(dem_spec.name.as_str()),
    );
    world.resources.get_or_init_mut::<FrameUploads>();
    world.resources.get_or_init_mut::<GpuDemPool>();
    let Some(Initialized(terrain_resources)) =
        world.resources.get::<Eventually<TerrainResources>>()
    else {
        return Ok(());
    };
    let dem_arrival_epoch = crate::terrain::dem_arrival_epoch(world);
    let wanted_epoch = crate::terrain::request_system::wanted_dems_epoch(world);
    let wanted_dems = world
        .resources
        .get::<crate::terrain::request_system::TerrainWantedDems>();
    let wanted_len = wanted_dems.map_or(usize::MAX, |w| w.0.len());
    let key = (
        dem_arrival_epoch,
        wanted_epoch,
        wanted_len,
        style.revision(),
        world.tiles.len(),
        terrain_resources.dem_texture_count(),
    );
    if world
        .resources
        .get::<TerrainUploadCache>()
        .is_some_and(|c| !c.last_deferred && c.last_key == Some(key))
    {
        return Ok(());
    }
    let mut to_upload: Vec<_> = world
        .tiles
        .pyramid_of::<DemTileComponent>()
        .coords_coarse_to_fine()
        .filter_map(|coords| {
            if wanted_dems.is_some_and(|wanted| !wanted.0.contains(&coords)) {
                return None;
            }
            let Some(DemTileComponent::Loaded(dem)) =
                world.tiles.query::<&DemTileComponent>(coords)
            else {
                return None;
            };
            terrain_resources
                .needs_dem_upload(coords, dem)
                .then(|| (coords, dem.clone()))
        })
        .collect();
    if to_upload.is_empty() {
        world.resources.insert(TerrainUploadCache {
            last_key: Some(key),
            last_deferred: false,
        });
        return Ok(());
    }
    let visible = collect_visible_tiles(world);
    let cam_center = camera_mercator_center(view_state);
    sort_dem_uploads(&mut to_upload, &visible, cam_center);

    let mut deferred = false;
    let (pacing, heavy_moving_image) =
        world
            .resources
            .get::<FrameUploads>()
            .map_or(((false, true), false), |b| {
                (
                    (b.is_moving(), b.is_paced()),
                    b.heavy_moving_image_uploaded(),
                )
            });
    if heavy_moving_image {
        world.resources.insert(TerrainUploadCache {
            last_key: Some(key),
            last_deferred: true,
        });
        crate::render::frame_signals::defer_uploads(world);
        return Ok(());
    }
    let started = instant::Instant::now();
    let mut uploaded_count = 0_usize;
    for (coords, dem) in to_upload {
        let needs_gpu_write = world
            .resources
            .get::<GpuDemPool>()
            .is_none_or(|pool| pool.needs_upload(&source_id, coords, &dem));
        if needs_gpu_write {
            if dem_pacing_reached(uploaded_count, pacing, started) {
                deferred = true;
                break;
            }
            let Some(budget) = world.resources.get_mut::<FrameUploads>() else {
                break;
            };
            if !budget.take(UploadKind::Image, dem.pixels().len()) {
                deferred = true;
                break;
            }
            uploaded_count = uploaded_count.wrapping_add(1);
        }
        let shared = {
            let pool = world.resources.get_or_init_mut::<GpuDemPool>();
            let entry = if needs_gpu_write {
                pool.upload(device, queue, &source_id, coords, &dem)
            } else if let Some(existing) = pool.get(&source_id, coords) {
                existing
            } else {
                pool.upload(device, queue, &source_id, coords, &dem)
            };
            entry
                .texture
                .clone_handle()
                .map(|texture| (texture, entry.revision))
        };
        if let Some((Initialized(terrain_resources), (texture, revision))) = world
            .resources
            .get_mut::<Eventually<TerrainResources>>()
            .zip(shared)
        {
            terrain_resources.bind_shared_dem(coords, texture, revision, dem.revision_key());
        } else if let Some(Initialized(terrain_resources)) =
            world.resources.get_mut::<Eventually<TerrainResources>>()
        {
            terrain_resources.upload_loaded_dem(device, queue, coords, &dem);
        }
    }
    let next_dem_count = world
        .resources
        .get::<Eventually<TerrainResources>>()
        .and_then(|res| match res {
            Initialized(terrain_resources) => Some(terrain_resources.dem_texture_count()),
            _ => None,
        })
        .unwrap_or(0);
    world.resources.insert(TerrainUploadCache {
        last_key: Some((key.0, key.1, key.2, key.3, key.4, next_dem_count)),
        last_deferred: deferred,
    });
    if deferred {
        crate::render::frame_signals::defer_uploads(world);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::{WorldTileCoords, ZoomLevel};

    #[test]
    fn terrain_uploads_sort_visible_then_nearest_then_coarse() {
        let z2 = ZoomLevel::new(2);
        let far_vis = WorldTileCoords::from((3, 3, z2));
        let near_vis = WorldTileCoords::from((1, 1, z2));
        let near_off = WorldTileCoords::from((1, 2, z2));
        let mut visible = rustc_hash::FxHashSet::default();
        visible.insert(far_vis);
        visible.insert(near_vis);
        let mut list = vec![(near_off, 0), (far_vis, 1), (near_vis, 2)];
        sort_dem_uploads(&mut list, &visible, (0.375, 0.375));
        let ordered: Vec<_> = list.into_iter().map(|(c, _)| c).collect();
        assert_eq!(ordered, vec![near_vis, far_vis, near_off]);
    }

    #[test]
    fn terrain_moving_dem_pacing_caps_after_first_upload() {
        let started = instant::Instant::now();
        assert!(!dem_pacing_reached(0, (true, true), started));
        assert!(dem_pacing_reached(1, (true, true), started));
        assert!(!dem_pacing_reached(1, (true, false), started));
    }
}
