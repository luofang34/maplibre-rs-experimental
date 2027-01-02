//! Explicit memory reclamation and automatic still-mode settle trimming.

use rustc_hash::FxHashSet;

use super::{
    ancestors, bytes_cache::TileBytesCache, drawn_tiles, evict_beyond, gpu, policy, CacheBudget,
    TileRetention,
};
use crate::{
    coords::WorldTileCoords,
    io::{
        tile_backpressure::{has_unrequested_visible_tiles, tiles_in_flight},
        tile_retry::awaits_retry,
    },
    render::{
        eventually::{Eventually, Eventually::Initialized},
        eye_covering::SlotResidencyFloor,
        frame_signals::FrameSignals,
        memory_budget::FrameUploads,
        tile_mesh::GlobeTileMeshCache,
        upload_queue::UploadQueue,
        Renderer,
    },
    sdf::{collision_system::request_memory_trim, provided, textures::SymbolTextures},
    style::Style,
    tcs::world::World,
    terrain::{queue_system::PendingDrapes, resources::TerrainResources},
};

/// Reclaims all off-screen cached tiles, drops spare GPU buffer slabs and terrain drape scratch
/// attachments, prunes off-screen symbol/DEM caches, and requests collision cache trimming.
pub(crate) fn reduce_memory_use(world: &mut World, style: &Style, renderer: &Renderer) {
    reduce_memory_use_with_queue(world, style, Some(&renderer.queue));
}

pub(super) fn reduce_memory_use_with_queue(
    world: &mut World,
    style: &Style,
    queue: Option<&UploadQueue>,
) {
    let mut combined = drawn_tiles(world);
    #[cfg(feature = "headless")]
    for covering in crate::sdf::PlacedViews::other_coverings(world) {
        combined.extend(covering.tiles.iter().chain(&covering.held_tiles));
    }
    if let Some(floor) = world.resources.get::<SlotResidencyFloor>() {
        combined.extend(floor.retained_tiles.iter().copied());
        combined.extend(floor.retained_drapes.iter().copied());
    }
    let in_use: FxHashSet<WorldTileCoords> = ancestors::finish_tiles_in_use(world, style, combined);
    let evicted = evict_beyond(world, &in_use, CacheBudget { tiles: 0, bytes: 0 });
    if !evicted.is_empty() {
        tracing::debug!(count = evicted.len(), "reduced memory use: evicted tiles");
        ancestors::bump_arrival_epochs(world);
        gpu::drop_gpu_data_with_queue(world, &evicted, queue);
    }
    gpu::reclaim_pool_pages_with_spare(world, queue, 0);
    let World { resources, tiles } = world;
    let retention = resources.get_or_init_mut::<TileRetention>();
    retention.bytes_cache = TileBytesCache::default();
    retention
        .last_used
        .retain(|coords, _| in_use.contains(coords));
    retention.last_used.shrink_to_fit();
    retention.moving_skip_streak = 0;
    retention.last_evict_tiles_len = tiles.len();
    retention.settled_frames = policy::SETTLE_TRIM_FRAMES;
    retention.settle_trimmed = true;
    if let Some(Initialized(terrain)) = resources.get_mut::<Eventually<TerrainResources>>() {
        terrain.shed_spare_drapes();
        terrain.trim_idle_resources(0, 0);
        terrain.retain_dem_textures(|coords| in_use.contains(coords) || tiles.exists(*coords));
    }
    if let Some(textures) = resources.get_mut::<SymbolTextures>() {
        textures.retain(tiles, style);
    }
    if let Some(mesh_cache) = resources.get_mut::<GlobeTileMeshCache>() {
        mesh_cache.evict_stale(0);
    }
    request_memory_trim(world, true);
}

/// Resets the consecutive idle-frame counter when motion skips eviction.
pub(super) fn reset_settle_streak(world: &mut World) {
    let retention = world.resources.get_or_init_mut::<TileRetention>();
    retention.settled_frames = 0;
    retention.settle_trimmed = false;
}

/// Advances the still-mode settle streak and trims idle scratch and spare caches once settled.
pub(super) fn tick_settle_trim(world: &mut World, queue: Option<&UploadQueue>) -> bool {
    let settled = is_frame_settled(world);
    let should_trim = {
        let retention = world.resources.get_or_init_mut::<TileRetention>();
        if !settled {
            retention.settled_frames = 0;
            retention.settle_trimmed = false;
            false
        } else {
            retention.settled_frames = retention.settled_frames.saturating_add(1);
            if retention.settled_frames >= policy::SETTLE_TRIM_FRAMES && !retention.settle_trimmed {
                retention.settle_trimmed = true;
                true
            } else {
                false
            }
        }
    };
    if !should_trim {
        return false;
    }
    trim_settled_caches(world, queue);
    true
}

fn is_frame_settled(world: &World) -> bool {
    let moving = world
        .resources
        .get::<FrameUploads>()
        .is_some_and(FrameUploads::is_moving);
    let animating_or_deferred = world
        .resources
        .get::<FrameSignals>()
        .is_some_and(|s| s.animating || s.deferring_uploads || s.uploads_deferred);
    let pending_drapes = world
        .resources
        .get::<PendingDrapes>()
        .is_some_and(PendingDrapes::any_pending);
    !moving
        && !animating_or_deferred
        && !pending_drapes
        && tiles_in_flight(world) == 0
        && !has_unrequested_visible_tiles(world)
        && !awaits_retry(world)
        && !provided::awaiting(world)
}

fn trim_settled_caches(world: &mut World, queue: Option<&UploadQueue>) {
    if let Some(Initialized(terrain)) = world.resources.get_mut::<Eventually<TerrainResources>>() {
        terrain.trim_spare_drapes(
            policy::SETTLE_MAX_PARKED_DRAPES,
            policy::SETTLE_MAX_FREE_DRAPES,
        );
    }
    let keep_spare = usize::from(!cfg!(target_arch = "wasm32"));
    gpu::reclaim_pool_pages_with_spare(world, queue, keep_spare);
    request_memory_trim(world, true);
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::{
        coords::ZoomLevel,
        io::tile_retry::{self, RequestKind},
        terrain::{drape_cache::DrapeCache, DemTileComponent},
        vector::VectorLayerBucketComponent,
    };

    fn tile(x: i32) -> WorldTileCoords {
        WorldTileCoords {
            x,
            y: 0,
            z: ZoomLevel::new(5),
        }
    }

    fn spawn_settled(world: &mut World, coords: WorldTileCoords) {
        world
            .tiles
            .spawn_mut(coords)
            .expect("spawn")
            .insert(VectorLayerBucketComponent {
                failed: false,
                done: true,
                layers: Vec::new(),
                overscaled_zoom: 0,
                uploaded_stamp: None,
            });
    }

    #[test]
    fn reduce_memory_use_evicts_offscreen_tiles_and_clears_bytes_cache() {
        let mut world = World::default();
        let style = Style::default();
        let visible = tile(1);
        let offscreen = tile(2);
        let in_flight = tile(3);
        spawn_settled(&mut world, visible);
        spawn_settled(&mut world, offscreen);
        world
            .tiles
            .spawn_mut(in_flight)
            .expect("spawn")
            .insert(DemTileComponent::Pending);
        let attempt = tile_retry::next_attempt(&mut world);
        tile_retry::started(&mut world, in_flight, RequestKind::Dem, attempt, None);
        world.resources.insert(SlotResidencyFloor {
            drawn_count: 1,
            retained_tiles: FxHashSet::from_iter([visible]),
            retained_drapes: FxHashSet::default(),
        });
        {
            let World { resources, tiles } = &mut world;
            let retention = resources.get_or_init_mut::<TileRetention>();
            let _ = retention.bytes_cache.get_or_compute(tiles, visible);
            let _ = retention.bytes_cache.get_or_compute(tiles, offscreen);
            assert_eq!(retention.bytes_cache.len(), 2);
        }

        reduce_memory_use_with_queue(&mut world, &style, None);

        assert!(world.tiles.exists(visible));
        assert!(world.tiles.exists(in_flight));
        assert!(!world.tiles.exists(offscreen));
        let retention = world.resources.get::<TileRetention>().expect("retention");
        assert_eq!(retention.bytes_cache.len(), 0);
        assert!(retention.settle_trimmed);
    }

    #[test]
    fn still_mode_settle_trim_fires_once_and_resets_on_activity() {
        assert_eq!(policy::SETTLE_TRIM_FRAMES, 180);
        let mut world = World::default();
        for _ in 1..policy::SETTLE_TRIM_FRAMES {
            assert!(!tick_settle_trim(&mut world, None));
        }
        assert!(tick_settle_trim(&mut world, None));
        assert!(!tick_settle_trim(&mut world, None));

        world
            .resources
            .get_or_init_mut::<FrameUploads>()
            .begin_frame(true);
        assert!(!tick_settle_trim(&mut world, None));
        world
            .resources
            .get_or_init_mut::<FrameUploads>()
            .begin_frame(false);
        for _ in 1..policy::SETTLE_TRIM_FRAMES {
            assert!(!tick_settle_trim(&mut world, None));
        }
        assert!(tick_settle_trim(&mut world, None));
    }

    #[test]
    fn drape_cache_trim_spares_keeps_newest_parked_and_drops_excess_free() {
        let mut cache: DrapeCache<u32> = DrapeCache::default();
        let mut next = 1_u32;
        for x in 0..5 {
            let _ = cache.acquire(tile(x), 1, true, || {
                let id = next;
                next += 1;
                id
            });
            cache.retain(|k| *k != tile(x));
        }
        assert_eq!(cache.parked_len(), 5);
        cache.trim_spares(2, 0);
        assert_eq!(cache.parked_len(), 2);
        assert_eq!(cache.free_len(), 0);
        assert!(cache.holds_shown(tile(4)));
        assert!(cache.holds_shown(tile(3)));
        assert!(!cache.holds_shown(tile(0)));
    }
}
