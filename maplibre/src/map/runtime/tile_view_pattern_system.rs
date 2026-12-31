//! Extracts data from the current state.

use crate::{
    context::MapContext,
    coords::{ViewRegion, WorldTileCoords, Zoom, ZoomLevel},
    io::tile_sources::RasterSourceId,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        eye_covering::drawn_covering_fast,
        tile_view_pattern::{
            compute_fast_memo_key, compute_memo_key, FastPatternKey, PatternEpochSnapshot,
            PatternMemoKey, TileViewPatternMemo, ViewTileSources, WgpuTileViewPattern,
            DEFAULT_TILE_SIZE,
        },
    },
    schedule::system::{SystemError, SystemResult},
    tcs::world::World,
    vector::{VectorBufferPool, VectorLayerBucketComponent},
};

fn capture_epoch_snapshot(world: &World, has_raster: bool) -> PatternEpochSnapshot {
    #[cfg(feature = "raster")]
    let has_active_cross_fade = has_raster
        && world
            .resources
            .get::<crate::raster::cross_fade::RasterCrossFade>()
            .is_some_and(|fade| !fade.is_empty());
    #[cfg(not(feature = "raster"))]
    let has_active_cross_fade = false;

    let (mut vector_pool_rev, mut vector_pool_eviction_gen, vector_pool_has_capacity) =
        match world.resources.get::<Eventually<VectorBufferPool>>() {
            Some(Initialized(pool)) => (
                pool.revision(),
                pool.eviction_generation(),
                pool.has_capacity(),
            ),
            _ => (0, 0, false),
        };
    // Combine mesh and vector pool/arrival epochs so mesh-only changes invalidate the memo.
    let (mesh_pool_rev, mesh_pool_eviction_gen) = match world
        .resources
        .get::<Eventually<crate::mesh::MeshBufferPool>>()
    {
        Some(Initialized(pool)) => (pool.revision(), pool.eviction_generation()),
        _ => (0, 0),
    };
    vector_pool_rev = mix_epoch(vector_pool_rev, mesh_pool_rev);
    vector_pool_eviction_gen = mix_epoch(vector_pool_eviction_gen, mesh_pool_eviction_gen);
    let vector_arrival_epoch = mix_epoch(
        crate::vector::arrival_epoch(world),
        crate::tcs::tile_epochs::mesh_arrival_epoch(world),
    );
    #[cfg(feature = "raster")]
    let raster_mutation_gen = if has_raster {
        match world
            .resources
            .get::<Eventually<crate::raster::resource::RasterResources>>()
        {
            Some(Initialized(raster)) => raster.mutation_generation(),
            _ => 0,
        }
    } else {
        0
    };
    #[cfg(not(feature = "raster"))]
    let raster_mutation_gen = 0_u64;

    #[cfg(feature = "raster")]
    let raster_tiles_len = if has_raster {
        world
            .tiles
            .pyramid_of::<crate::raster::RasterLayersDataComponent>()
            .len()
    } else {
        0
    };
    #[cfg(not(feature = "raster"))]
    let raster_tiles_len = 0_usize;

    #[cfg(not(feature = "raster"))]
    let _ = has_raster;

    PatternEpochSnapshot {
        has_active_cross_fade,
        vector_pool_rev,
        vector_pool_eviction_gen,
        vector_pool_has_capacity,
        vector_arrival_epoch,
        vector_upload_stamp_epoch: crate::vector::upload_stamp_epoch(world),
        vector_tiles_len: world.tiles.pyramid_of::<VectorLayerBucketComponent>().len(),
        raster_tiles_len,
        raster_mutation_gen,
    }
}

#[inline]
fn mix_epoch(primary: u64, secondary: u64) -> u64 {
    if secondary == 0 {
        return primary;
    }
    primary
        ^ secondary
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(17)
}

fn try_reuse_full_memo(
    world: &mut World,
    view_region: &ViewRegion,
    raster_coverings: &[(RasterSourceId, Vec<WorldTileCoords>)],
    fast_key: Option<&FastPatternKey>,
    snapshot: PatternEpochSnapshot,
    (style_rev, zoom): (u64, Zoom),
) -> Result<Option<Option<PatternMemoKey>>, SystemError> {
    let tiles = &world.tiles;
    let next_key = compute_memo_key(
        view_region,
        raster_coverings,
        style_rev,
        snapshot,
        |canonical| {
            tiles
                .query::<&VectorLayerBucketComponent>(canonical)
                .map(|buckets| (buckets.done, buckets.failed, buckets.uploaded_stamp))
        },
    );
    let Some((memo, pattern)) = world.resources.query_mut::<(
        &mut TileViewPatternMemo,
        &mut Eventually<WgpuTileViewPattern>,
    )>() else {
        return Ok(Some(next_key));
    };
    let Initialized(pattern) = pattern else {
        return Err(SystemError::Dependencies);
    };
    if memo.try_reuse_full(pattern, next_key.as_ref(), fast_key.cloned(), zoom) {
        return Ok(None);
    }
    Ok(Some(next_key))
}

pub fn tile_view_pattern_system(
    MapContext {
        style,
        view_state,
        world,
        ..
    }: &mut MapContext,
) -> SystemResult {
    let level: ZoomLevel = view_state.zoom().zoom_level(DEFAULT_TILE_SIZE);
    let mut covering = drawn_covering_fast(style, view_state, world, level).map_err(|error| {
        tracing::error!(%error, "unable to select tiles for rendering");
        SystemError::Setup
    })?;
    if !covering.has_tiles() {
        return Ok(());
    }
    let zoom = view_state.zoom();
    let style_rev = style.revision();
    let snapshot = capture_epoch_snapshot(world, !covering.raster.is_empty());
    let fast_key = covering
        .tiles_arc()
        .and_then(|arc| compute_fast_memo_key(arc, &covering.raster, style_rev, snapshot));
    if let Some((memo, Initialized(pattern))) = world.resources.query_mut::<(
        &mut TileViewPatternMemo,
        &mut Eventually<WgpuTileViewPattern>,
    )>() && memo.try_reuse_fast(pattern, fast_key.as_ref(), zoom)
    {
        return Ok(());
    }
    let raster_coverings = std::mem::take(&mut covering.raster);
    let Some(view_region) = covering.into_region() else {
        return Ok(());
    };
    let Some(next_key) = try_reuse_full_memo(
        world,
        &view_region,
        &raster_coverings,
        fast_key.as_ref(),
        snapshot,
        (style_rev, zoom),
    )?
    else {
        return Ok(());
    };
    let mut view_tiles = world
        .resources
        .get_mut::<TileViewPatternMemo>()
        .map_or_else(Vec::new, TileViewPatternMemo::begin_rebuild);
    let Some((Initialized(tile_view_pattern), view_tile_sources)) = world
        .resources
        .query::<(&Eventually<WgpuTileViewPattern>, &ViewTileSources)>()
    else {
        if let Some(memo) = world.resources.get_mut::<TileViewPatternMemo>() {
            memo.put_scratch(view_tiles);
        }
        return Err(SystemError::Dependencies);
    };
    tile_view_pattern.generate_pattern_into(
        &view_region,
        view_tile_sources,
        &raster_coverings,
        zoom,
        world,
        &mut view_tiles,
    );
    log::trace!("Tiles in view: {}", view_tiles.len());

    let Some(Initialized(tile_view_pattern)) = world
        .resources
        .query_mut::<&mut Eventually<WgpuTileViewPattern>>()
    else {
        if let Some(memo) = world.resources.get_mut::<TileViewPatternMemo>() {
            memo.put_scratch(view_tiles);
        }
        return Err(SystemError::Dependencies);
    };
    tile_view_pattern.update_pattern_swapped(&mut view_tiles);
    let memo = world.resources.get_or_init_mut::<TileViewPatternMemo>();
    memo.finish_rebuild(view_tiles, next_key, fast_key, zoom);

    Ok(())
}
