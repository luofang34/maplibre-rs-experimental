//! Amortized tile eviction and cancellation teardown for [`super::retention_system`].

use std::{collections::HashSet, hash::BuildHasher};

use rustc_hash::FxHashSet;

use super::{ancestors, bytes_cache, gpu, policy, CacheBudget, TileRetention};
use crate::{
    coords::WorldTileCoords, io::tile_backpressure::is_settled, render::upload_queue::UploadQueue,
    tcs::world::World,
};

pub(super) fn evict_beyond_with_limit<S: BuildHasher>(
    world: &mut World,
    in_use: &HashSet<WorldTileCoords, S>,
    budget: CacheBudget,
    max_evict: Option<usize>,
) -> (Vec<WorldTileCoords>, bool) {
    let mut candidates = collect_eviction_candidates(world, in_use);
    let (vector_pool, symbol_pool, mesh_pool) = policy::gpu_pools(&world.resources);
    if vector_pool.is_some() || symbol_pool.is_some() || mesh_pool.is_some() {
        for (_, coords, bytes) in &mut candidates {
            let gpu_bytes = vector_pool.map_or(0, |p| p.as_ref().tile_gpu_bytes(*coords))
                + symbol_pool.map_or(0, |p| p.as_ref().tile_gpu_bytes(*coords))
                + mesh_pool.map_or(0, |p| p.as_ref().tile_gpu_bytes(*coords));
            *bytes = bytes.saturating_add(gpu_bytes);
        }
    }
    let imagery_bytes = |coords| gpu::tile_imagery_bytes(&world.resources, coords);
    let mut kept = candidates.len();
    let mut kept_geometry: usize = candidates.iter().map(|(_, _, bytes)| bytes).sum();
    let mut kept_imagery: usize = candidates.iter().map(|&(_, c, _)| imagery_bytes(c)).sum();
    // The buffer pools can be over their own cap, which only evicting geometry relieves.
    let geometry_limit = policy::effective_bytes_budget(
        budget.bytes,
        kept_geometry,
        vector_pool,
        symbol_pool,
        mesh_pool,
    );
    let fits = |tiles: usize, geometry: usize, imagery: usize| {
        tiles <= budget.tiles
            && geometry <= geometry_limit
            && geometry.saturating_add(imagery) <= budget.bytes
    };
    if fits(kept, kept_geometry, kept_imagery) {
        return (Vec::new(), false);
    }
    order_candidates(&mut candidates, in_use, max_evict);
    let mut evicted = Vec::new();
    let mut has_more = false;
    for (_, coords, bytes) in candidates {
        if fits(kept, kept_geometry, kept_imagery) {
            break;
        }
        if max_evict.is_some_and(|limit| evicted.len() >= limit) {
            has_more = true;
            break;
        }
        kept -= 1;
        kept_geometry -= bytes;
        kept_imagery -= imagery_bytes(coords);
        evicted.push(coords);
    }
    remove_evicted_tiles(world, &evicted);
    (evicted, has_more)
}

fn collect_eviction_candidates<S: BuildHasher>(
    world: &mut World,
    in_use: &HashSet<WorldTileCoords, S>,
) -> Vec<(u64, WorldTileCoords, usize)> {
    let World { resources, tiles } = world;
    let retention = resources.get_or_init_mut::<TileRetention>();
    retention.frame = retention.frame.wrapping_add(1);
    let frame = retention.frame;
    for coords in in_use {
        retention.last_used.insert(*coords, frame);
    }
    retention.bytes_cache.prune_if_oversized(tiles);
    bytes_cache::prune_last_used(&mut retention.last_used, tiles, in_use);
    tiles
        .coords()
        .filter(|coords| !in_use.contains(coords) && is_settled(tiles, *coords))
        .map(|coords| {
            (
                retention.last_used.get(&coords).copied().unwrap_or(0),
                coords,
                retention.bytes_cache.get_or_compute(tiles, coords),
            )
        })
        .collect()
}

fn order_candidates<S: BuildHasher>(
    candidates: &mut [(u64, WorldTileCoords, usize)],
    in_use: &HashSet<WorldTileCoords, S>,
    max_evict: Option<usize>,
) {
    let key_of = |&(used, coords, _): &(u64, WorldTileCoords, usize)| {
        (policy::is_adjacent_zoom_relative(coords, in_use), used)
    };
    if let Some(limit) = max_evict.filter(|&l| l > 0 && l < candidates.len()) {
        candidates.select_nth_unstable_by_key(limit, key_of);
        if let Some(head) = candidates.get_mut(..limit) {
            head.sort_by_key(key_of);
        }
    } else {
        candidates.sort_by_key(key_of);
    }
}

fn remove_evicted_tiles(world: &mut World, evicted: &[WorldTileCoords]) {
    if evicted.is_empty() {
        return;
    }
    let World { resources, tiles } = world;
    let retention = resources.get_or_init_mut::<TileRetention>();
    for coords in evicted {
        tiles.remove(*coords);
        retention.last_used.remove(coords);
        retention.bytes_cache.remove(coords);
    }
}

/// Drops the tiles whose requests no one wants any more, preserving tiles that already hold
/// committed geometry as fallback/cache stand-ins while clearing only their pending refresh.
pub(super) fn drop_cancelled<S: BuildHasher>(
    world: &mut World,
    in_use: &HashSet<WorldTileCoords, S>,
    queue: Option<&UploadQueue>,
) -> bool {
    let spared_parents = policy::gentle_handoff_in_flight_parents(world, in_use);
    let cancelled_kinds = if spared_parents.is_empty() {
        crate::io::tile_retry::cancel_unwanted_with_kinds(world, in_use)
    } else {
        let mut protected: FxHashSet<WorldTileCoords> = in_use.iter().copied().collect();
        protected.extend(spared_parents);
        crate::io::tile_retry::cancel_unwanted_with_kinds(world, &protected)
    };
    if cancelled_kinds.is_empty() {
        return false;
    }
    let mut cancelled = Vec::new();
    for &(coords, _) in &cancelled_kinds {
        if !cancelled.contains(&coords) {
            cancelled.push(coords);
        }
    }
    tracing::debug!(
        count = cancelled.len(),
        "cancelled requests for tiles out of view"
    );
    let (kept, to_drop): (Vec<_>, Vec<_>) = cancelled
        .into_iter()
        .partition(|&coords| crate::vector::content::has_committed_resident_layers(world, coords));
    for coords in kept {
        crate::vector::content::discard_pending_refresh(world, coords);
        for &(c, kind) in &cancelled_kinds {
            if c == coords {
                crate::io::tile_retry::reschedule_cancelled_kept(world, coords, kind);
            }
        }
    }
    if to_drop.is_empty() {
        ancestors::bump_arrival_epochs(world);
        return false;
    }
    remove_evicted_tiles(world, &to_drop);
    ancestors::bump_arrival_epochs(world);
    gpu::drop_gpu_data_with_queue(world, &to_drop, queue);
    true
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::{coords::ZoomLevel, vector::VectorLayerBucketComponent};

    #[test]
    fn amortized_eviction_caps_per_frame_batch_and_signals_remainder() {
        let mut world = World::default();
        for x in 0..40_i32 {
            let coords = WorldTileCoords::from((x, 0, ZoomLevel::new(8)));
            world
                .tiles
                .spawn_mut(coords)
                .expect("spawn")
                .insert(VectorLayerBucketComponent {
                    done: true,
                    ..Default::default()
                });
        }
        let budget = CacheBudget {
            tiles: 4,
            bytes: usize::MAX,
        };
        let (first_batch, has_more) =
            evict_beyond_with_limit(&mut world, &HashSet::new(), budget, Some(16));
        assert_eq!(first_batch.len(), 16);
        assert!(has_more);
        assert_eq!(world.tiles.len(), 24);

        let (second_batch, has_more_2) =
            evict_beyond_with_limit(&mut world, &HashSet::new(), budget, Some(16));
        assert_eq!(second_batch.len(), 16);
        assert!(has_more_2);
        assert_eq!(world.tiles.len(), 8);

        let (final_batch, has_more_3) =
            evict_beyond_with_limit(&mut world, &HashSet::new(), budget, Some(16));
        assert_eq!(final_batch.len(), 4);
        assert!(!has_more_3);
        assert_eq!(world.tiles.len(), 4);
    }
}
