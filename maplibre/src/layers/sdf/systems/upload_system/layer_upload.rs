//! Per-tile symbol geometry and atlas upload pass for [`super::upload_system`].

use super::{
    atlas_zoom_target, pending_layer_data, prepare_atlas,
    replacements::{commit_symbols, ensure, SymbolLayerReplacements},
    upload_geometry, SymbolStyleIndex,
};
use crate::{
    render::{
        memory_budget::{FrameUploads, UploadKind},
        resource::OverAlignedVertexBuffer,
        shaders::SDFShaderFeatureMetadata,
    },
    sdf::{
        textures::{SymbolTextures, TextureContext, TileLabels},
        SymbolBufferPool, SymbolLayersDataComponent,
    },
    style::{layer::StyleLayer, Style},
    tcs::tiles::Tiles,
};

struct SymbolLayerUploadCtx<'a> {
    symbol_buffer_pool: &'a mut SymbolBufferPool,
    textures: &'a mut SymbolTextures,
    gpu: &'a TextureContext<'a>,
    style: &'a Style,
    symbol_style: &'a SymbolStyleIndex,
    visible_set: &'a rustc_hash::FxHashSet<crate::coords::WorldTileCoords>,
    budget: &'a mut FrameUploads,
    atlas_zoom: f32,
    exact_zoom_q32: i32,
    target_zoom_q32: i32,
    moving: bool,
    stamp: (u64, u64),
    upload_started: Option<instant::Instant>,
    sdf_time_budget: Option<std::time::Duration>,
    charged_atlases: rustc_hash::FxHashSet<usize>,
}

fn pending_atlas_bytes(
    textures: &SymbolTextures,
    layer: &crate::sdf::SymbolLayerData,
    charged: &rustc_hash::FxHashSet<usize>,
) -> usize {
    let Some(atlas) = &layer.atlas else {
        return 0;
    };
    if charged.contains(&atlas.gpu_identity()) {
        return 0;
    }
    textures.estimate_upload_bytes(atlas)
}

struct UploadProgress {
    did_gpu_work: bool,
    needs_refetch: bool,
    needs_atlas_settle: bool,
}

fn all_tiles_uploaded(
    tiles: &Tiles,
    visible: &[crate::coords::WorldTileCoords],
    stamp: (u64, u64),
    target_zoom_q32: i32,
) -> bool {
    visible.iter().all(|&coords| {
        tiles
            .query::<(&SymbolLayersDataComponent, &SymbolLayerReplacements)>(coords)
            .is_some_and(|(layers, pending)| {
                !layers.pending_assets
                    && pending.symbols.is_empty()
                    && layers.uploaded_stamp == Some(stamp)
                    && layers.atlas_zoom_q32 == Some(target_zoom_q32)
            })
    })
}

fn time_budget_spent(ctx: &SymbolLayerUploadCtx<'_>, progress: &UploadProgress) -> bool {
    ctx.sdf_time_budget.is_some_and(|limit| {
        progress.did_gpu_work
            && ctx
                .upload_started
                .is_some_and(|started| started.elapsed() >= limit)
    })
}

fn record_gpu_work(ctx: &mut SymbolLayerUploadCtx<'_>, progress: &mut UploadProgress) {
    progress.did_gpu_work = true;
    if ctx.sdf_time_budget.is_some() && ctx.upload_started.is_none() {
        ctx.upload_started = Some(instant::Instant::now());
    }
}

fn update_committed_atlases(
    ctx: &mut SymbolLayerUploadCtx<'_>,
    layers: &mut SymbolLayersDataComponent,
    progress: &mut UploadProgress,
) -> bool {
    if ctx.moving && ctx.target_zoom_q32 != ctx.exact_zoom_q32 && !layers.layers.is_empty() {
        progress.needs_atlas_settle = true;
    }
    if layers.atlas_zoom_q32 == Some(ctx.target_zoom_q32) {
        return true;
    }
    if time_budget_spent(ctx, progress) {
        return false;
    }
    for committed in &layers.layers {
        if let Some(style_layer) = ctx
            .symbol_style
            .layer(ctx.style, committed.style_layer_id.as_str())
        {
            let _ = prepare_atlas(
                ctx.textures,
                ctx.gpu,
                committed,
                style_layer,
                ctx.atlas_zoom,
            );
            record_gpu_work(ctx, progress);
        }
    }
    layers.atlas_zoom_q32 = Some(ctx.target_zoom_q32);
    true
}

struct TileUploadFlags<'a> {
    progress: &'a mut UploadProgress,
    tile_incomplete: &'a mut bool,
    tile_geometry_uploaded: &'a mut bool,
}

fn upload_single_symbol_layer(
    ctx: &mut SymbolLayerUploadCtx<'_>,
    coords: crate::coords::WorldTileCoords,
    style_layer: &StyleLayer,
    loaded: &rustc_hash::FxHashSet<crate::style::StyleLayerId>,
    (layers, pending, flags): (
        &mut SymbolLayersDataComponent,
        &mut SymbolLayerReplacements,
        &mut TileUploadFlags<'_>,
    ),
) -> bool {
    let replacement = pending
        .symbols
        .iter()
        .position(|layer| layer.style_layer_id == style_layer.id);
    let upload = replacement
        .and_then(|index| pending.symbols.get(index))
        .or_else(|| pending_layer_data(&layers.layers, loaded, style_layer));
    let Some(layer) = upload.or_else(|| {
        layers
            .layers
            .iter()
            .find(|layer| layer.style_layer_id == style_layer.id)
    }) else {
        return true;
    };
    let pending_atlas = if upload.is_some() {
        pending_atlas_bytes(ctx.textures, layer, &ctx.charged_atlases)
    } else {
        0
    };
    let did_upload = if upload.is_some() {
        match upload_pending_symbol_geometry(
            ctx,
            coords,
            style_layer,
            layer,
            (layers, replacement, pending_atlas, flags),
        ) {
            PendingGeometry::Uploaded => true,
            PendingGeometry::FinishLayer => return true,
            PendingGeometry::Defer => return false,
        }
    } else {
        false
    };
    let uploaded_atlas = prepare_atlas(ctx.textures, ctx.gpu, layer, style_layer, ctx.atlas_zoom);
    if uploaded_atlas > 0 {
        if let Some(atlas) = &layer.atlas {
            ctx.charged_atlases.insert(atlas.gpu_identity());
        }
        ctx.budget.take(UploadKind::Image, uploaded_atlas);
    }
    if did_upload || (layer.atlas.is_some() && layers.atlas_zoom_q32 != Some(ctx.target_zoom_q32)) {
        record_gpu_work(ctx, flags.progress);
    }
    commit_symbol_upload(layers, pending, replacement, did_upload, style_layer);
    true
}

enum PendingGeometry {
    Uploaded,
    FinishLayer,
    Defer,
}

fn upload_pending_symbol_geometry(
    ctx: &mut SymbolLayerUploadCtx<'_>,
    coords: crate::coords::WorldTileCoords,
    style_layer: &StyleLayer,
    layer: &crate::sdf::SymbolLayerData,
    (layers, replacement, pending_atlas, flags): (
        &SymbolLayersDataComponent,
        Option<usize>,
        usize,
        &mut TileUploadFlags<'_>,
    ),
) -> PendingGeometry {
    let buffer = &layer.buffer;
    if replacement.is_none() && buffer.usable_indices > 0 && buffer.vertices.is_empty() {
        flags.progress.needs_refetch = true;
        *flags.tile_incomplete = true;
        return PendingGeometry::FinishLayer;
    }
    let size = symbol_upload_bytes(buffer);
    let tile_cap_hit =
        !*flags.tile_geometry_uploaded && ctx.budget.geometry_tiles_exhausted_for(false);
    let geom_blocked = !ctx.budget.can_take(UploadKind::Geometry, size);
    let atlas_blocked = pending_atlas > 0 && !ctx.budget.can_take(UploadKind::Image, pending_atlas);
    if tile_cap_hit || geom_blocked || atlas_blocked || time_budget_spent(ctx, flags.progress) {
        if (geom_blocked || atlas_blocked) && replacement.is_some() {
            prepare_committed_atlas(ctx, layers, style_layer);
        }
        return PendingGeometry::Defer;
    }
    let uploaded_ok = if !buffer.vertices.is_empty()
        && let Some(atlas) = &layer.atlas
    {
        let mut remapped = buffer.vertices.clone();
        let uploaded = ctx
            .textures
            .remap_quads_for_atlas(ctx.gpu, coords, atlas, &mut remapped);
        if uploaded > 0 {
            ctx.charged_atlases.insert(atlas.gpu_identity());
            ctx.budget.take(UploadKind::Image, uploaded);
        }
        let remapped_buf = OverAlignedVertexBuffer::from_symbol_quads(remapped);
        upload_geometry(
            ctx.symbol_buffer_pool,
            ctx.gpu,
            coords,
            style_layer,
            &remapped_buf,
            ctx.visible_set,
        )
    } else {
        upload_geometry(
            ctx.symbol_buffer_pool,
            ctx.gpu,
            coords,
            style_layer,
            buffer,
            ctx.visible_set,
        )
    };
    if !uploaded_ok {
        *flags.tile_incomplete = true;
        if replacement.is_some() {
            prepare_committed_atlas(ctx, layers, style_layer);
        }
        return PendingGeometry::FinishLayer;
    }
    ctx.budget.take(UploadKind::Geometry, size);
    *flags.tile_geometry_uploaded = true;
    PendingGeometry::Uploaded
}

fn symbol_upload_bytes(
    buffer: &OverAlignedVertexBuffer<crate::render::shaders::GpuSymbolQuad, u32>,
) -> usize {
    buffer.vertex_count()
        * (size_of::<crate::render::shaders::GpuSymbolQuad>()
            + size_of::<SDFShaderFeatureMetadata>())
}

fn prepare_committed_atlas(
    ctx: &mut SymbolLayerUploadCtx<'_>,
    layers: &SymbolLayersDataComponent,
    style_layer: &StyleLayer,
) {
    if let Some(committed) = layers
        .layers
        .iter()
        .find(|item| item.style_layer_id == style_layer.id)
    {
        let _ = prepare_atlas(
            ctx.textures,
            ctx.gpu,
            committed,
            style_layer,
            ctx.atlas_zoom,
        );
    }
}

fn commit_symbol_upload(
    layers: &mut SymbolLayersDataComponent,
    pending: &mut SymbolLayerReplacements,
    replacement: Option<usize>,
    did_upload: bool,
    style_layer: &StyleLayer,
) {
    if let Some(index) = replacement {
        let mut committed = pending.symbols.remove(index);
        committed.buffer.release_uploaded_symbol_quads();
        commit_symbols(layers, committed);
    } else if did_upload {
        if let Some(committed) = layers
            .layers
            .iter_mut()
            .find(|item| item.style_layer_id == style_layer.id)
        {
            committed.buffer.release_uploaded_symbol_quads();
        }
    }
}

/// Uploads the labels of `visible` tiles that the frame's budget admits; returns
/// `(deferred, needs_refetch, needs_atlas_settle)`.
pub(crate) fn upload_symbol_layer(
    symbol_buffer_pool: &mut SymbolBufferPool,
    textures: &mut SymbolTextures,
    gpu: &TextureContext<'_>,
    tiles: &mut Tiles,
    (style, symbol_style, visible, zoom): (
        &Style,
        &SymbolStyleIndex,
        &[crate::coords::WorldTileCoords],
        f32,
    ),
    budget: &mut FrameUploads,
) -> (bool, bool, bool) {
    let stamp = (style.revision(), symbol_buffer_pool.eviction_generation());
    let moving = symbol_style.has_zoom_dependent_uniforms && budget.is_moving();
    let (exact_zoom_q32, target_zoom_q32, atlas_zoom) = if symbol_style.has_zoom_dependent_uniforms
    {
        atlas_zoom_target(zoom, moving)
    } else {
        (0, 0, zoom)
    };
    if all_tiles_uploaded(tiles, visible, stamp, target_zoom_q32) {
        let needs_settle = moving
            && target_zoom_q32 != exact_zoom_q32
            && visible.iter().any(|&coords| {
                tiles
                    .query::<&SymbolLayersDataComponent>(coords)
                    .is_some_and(|layers| !layers.layers.is_empty())
            });
        return (false, false, needs_settle);
    }
    if budget.heavy_moving_image_uploaded() {
        return (true, false, false);
    }
    let visible_set: rustc_hash::FxHashSet<_> = visible.iter().copied().collect();
    let sdf_time_budget = budget.sdf_upload_time_budget();
    let mut ctx = SymbolLayerUploadCtx {
        symbol_buffer_pool,
        textures,
        gpu,
        style,
        symbol_style,
        visible_set: &visible_set,
        budget,
        atlas_zoom,
        exact_zoom_q32,
        target_zoom_q32,
        moving,
        stamp,
        upload_started: None,
        sdf_time_budget,
        charged_atlases: rustc_hash::FxHashSet::default(),
    };
    let mut progress = UploadProgress {
        did_gpu_work: false,
        needs_refetch: false,
        needs_atlas_settle: false,
    };
    for &coords in visible {
        if !upload_tile_symbols(&mut ctx, tiles, coords, &mut progress) {
            return (true, progress.needs_refetch, progress.needs_atlas_settle);
        }
    }
    (false, progress.needs_refetch, progress.needs_atlas_settle)
}

fn upload_tile_symbols(
    ctx: &mut SymbolLayerUploadCtx<'_>,
    tiles: &mut Tiles,
    coords: crate::coords::WorldTileCoords,
    progress: &mut UploadProgress,
) -> bool {
    ensure(tiles, coords);
    let Some((layers, pending)) =
        tiles.query_mut::<(&mut SymbolLayersDataComponent, &mut SymbolLayerReplacements)>(coords)
    else {
        return true;
    };
    if !layers.pending_assets
        && pending.symbols.is_empty()
        && layers.uploaded_stamp == Some(ctx.stamp)
    {
        return update_committed_atlases(ctx, layers, progress);
    }
    if time_budget_spent(ctx, progress) {
        return false;
    }
    let mut tile_incomplete = false;
    let mut tile_geometry_uploaded = false;
    let loaded = ctx.symbol_buffer_pool.loaded_style_layer_ids_at(coords);
    let mut ok = true;
    for &idx in &ctx.symbol_style.symbol_indices {
        let Some(style_layer) = ctx.style.layers.get(idx) else {
            continue;
        };
        let mut flags = TileUploadFlags {
            progress,
            tile_incomplete: &mut tile_incomplete,
            tile_geometry_uploaded: &mut tile_geometry_uploaded,
        };
        if !upload_single_symbol_layer(
            ctx,
            coords,
            style_layer,
            &loaded,
            (layers, pending, &mut flags),
        ) {
            ok = false;
            break;
        }
    }
    if tile_geometry_uploaded {
        ctx.budget.count_geometry_tile();
    }
    if !ok {
        return false;
    }
    ctx.textures.release_unused(
        coords,
        TileLabels {
            committed: &layers.layers,
            pending: &pending.symbols,
        },
    );
    if !tile_incomplete && !layers.pending_assets && pending.symbols.is_empty() {
        layers.uploaded_stamp = Some(ctx.stamp);
        layers.atlas_zoom_q32 = Some(ctx.target_zoom_q32);
        if ctx.moving && ctx.target_zoom_q32 != ctx.exact_zoom_q32 && !layers.layers.is_empty() {
            progress.needs_atlas_settle = true;
        }
    }
    true
}
