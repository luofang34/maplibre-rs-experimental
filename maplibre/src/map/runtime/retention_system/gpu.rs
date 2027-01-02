//! Releases evicted tile buffers, raster/DEM GPU textures, and empty slab pages.

use rustc_hash::FxHashSet;

#[cfg(feature = "raster")]
use crate::raster::resource::RasterResources;
use crate::{
    coords::WorldTileCoords,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        upload_queue::UploadQueue,
    },
    tcs::{resources::Resources, world::World},
    terrain::resources::TerrainResources,
    vector::VectorBufferPool,
};

/// Bytes of raster imagery the graphics card holds for a tile. Uploading releases the decoded
/// pixels, so the tile's own components no longer account for them.
#[cfg(feature = "raster")]
pub(super) fn tile_imagery_bytes(resources: &Resources, coords: WorldTileCoords) -> usize {
    match resources.get::<Eventually<RasterResources>>() {
        Some(Initialized(raster)) => raster.tile_imagery_bytes(coords),
        _ => 0,
    }
}

/// Without raster layers no tile holds imagery.
#[cfg(not(feature = "raster"))]
pub(super) fn tile_imagery_bytes(_: &Resources, _: WorldTileCoords) -> usize {
    0
}

pub(super) fn drop_gpu_data_with_queue(
    world: &mut World,
    evicted: &[WorldTileCoords],
    _queue: Option<&UploadQueue>,
) {
    if evicted.is_empty() {
        return;
    }
    let evicted_set: FxHashSet<WorldTileCoords> = evicted.iter().copied().collect();
    if let Some(Initialized(pool)) = world.resources.get_mut::<Eventually<VectorBufferPool>>() {
        pool.remove_evicted_tiles_batch(&evicted_set);
    }
    if let Some(Initialized(pool)) = world
        .resources
        .get_mut::<Eventually<crate::sdf::SymbolBufferPool>>()
    {
        pool.remove_evicted_tiles_batch(&evicted_set);
    }
    if let Some(Initialized(pool)) = world
        .resources
        .get_mut::<Eventually<crate::mesh::MeshBufferPool>>()
    {
        pool.remove_evicted_tiles_batch(&evicted_set);
    }
    #[cfg(feature = "raster")]
    if let Some(Initialized(raster)) = world.resources.get_mut::<Eventually<RasterResources>>() {
        for coords in evicted {
            raster.remove_texture(*coords);
        }
    }
    if let Some(Initialized(terrain)) = world.resources.get_mut::<Eventually<TerrainResources>>() {
        for coords in evicted {
            terrain.drop_dem(*coords);
        }
    }
    if let Some(pool) = world.resources.get_mut::<crate::terrain::GpuDemPool>() {
        for coords in evicted {
            pool.drop_coords(*coords);
        }
    }
    #[cfg(feature = "geojson")]
    if let Some(dynamic) = world
        .resources
        .get_mut::<crate::vector::upload_system::dynamic_points::DynamicPointGeoJson>(
    ) {
        for coords in evicted {
            dynamic.evict_tile(*coords);
        }
    }
}

pub(super) fn reclaim_pool_pages(world: &mut World, queue: Option<&UploadQueue>) {
    let is_tight = world
        .resources
        .get::<crate::render::memory_budget::MemoryBudget>()
        .is_some_and(crate::render::memory_budget::MemoryBudget::is_tight);
    let keep_spare = usize::from(!is_tight && !cfg!(target_arch = "wasm32"));
    reclaim_pool_pages_with_spare(world, queue, keep_spare);
}

pub(super) fn reclaim_pool_pages_with_spare(
    world: &mut World,
    queue: Option<&UploadQueue>,
    keep_spare: usize,
) {
    if let Some(Initialized(pool)) = world.resources.get_mut::<Eventually<VectorBufferPool>>() {
        pool.reclaim_empty_pages_with_queue(keep_spare, queue);
    }
    if let Some(Initialized(pool)) = world
        .resources
        .get_mut::<Eventually<crate::sdf::SymbolBufferPool>>()
    {
        pool.reclaim_empty_pages_with_queue(keep_spare, queue);
    }
    if let Some(Initialized(pool)) = world
        .resources
        .get_mut::<Eventually<crate::mesh::MeshBufferPool>>()
    {
        pool.reclaim_empty_pages_with_queue(keep_spare, queue);
    }
}
