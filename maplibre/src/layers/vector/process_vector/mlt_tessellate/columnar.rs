use std::sync::Arc;

use crate::{
    io::apc::Context,
    sdf::{
        assets::SymbolAtlas,
        tessellation::{TextTessellationInput, TextTessellator},
    },
    style::{
        expression::FeatureProperties,
        layer::{LayerPaint, StyleLayer},
    },
    vector::{
        mlt::stream::{stream_layer_slice, ColumnarLayer},
        process_vector::{ProcessVectorContext, ProcessVectorError, VectorTileRequest},
        tessellation::{
            feature_paint::FeatureStateSyncContext, ZeroTessellatorFinishOptions,
            ZeroTessellatorTileInput,
        },
        transferables::{DefaultSymbolLayerTessellated, VectorTransferables},
    },
};

pub(super) struct ColumnarLayerContext<'a, 'b, 'ctx> {
    pub col: &'a ColumnarLayer<'b>,
    pub layer_name: &'ctx str,
    pub style: &'ctx StyleLayer,
    pub request: &'ctx VectorTileRequest,
    pub rescale: Option<(
        crate::coords::WorldTileCoords,
        crate::coords::WorldTileCoords,
    )>,
    pub sel_slice: Option<&'ctx [usize]>,
    pub sliced_ids: Vec<Option<u64>>,
    pub sliced_props: Vec<Arc<FeatureProperties>>,
    pub state_ctx: Option<FeatureStateSyncContext>,
}

pub(super) fn tessellate_columnar_vector<T: VectorTransferables, C: Context>(
    ctx: ColumnarLayerContext<'_, '_, '_>,
    paint: &LayerPaint,
    atlases: (&Arc<SymbolAtlas>, &Arc<SymbolAtlas>),
    context: &mut ProcessVectorContext<T, C>,
) -> Result<(), ProcessVectorError> {
    let ColumnarLayerContext {
        col,
        layer_name,
        style,
        request,
        rescale,
        sel_slice,
        sliced_ids,
        sliced_props,
        state_ctx,
    } = ctx;
    if let (LayerPaint::Line(line_paint), Some(height_mode)) = (paint, col.height_mode) {
        return crate::vector::process_vector::raised_3d::tessellate_raised_mlt_line(
            col,
            line_paint,
            style,
            request,
            crate::vector::process_vector::raised_3d::RaisedMltSlice {
                height_mode,
                rescale,
                sel_slice,
                sliced_ids,
                sliced_props,
                state_ctx,
            },
            context,
        );
    }
    if let Some((from, to)) = rescale
        && col.height_mode.is_none()
    {
        return process_rescaled_2d_mlt_layer(
            col,
            (from, to),
            layer_name,
            style,
            request,
            context,
            atlases,
        );
    }
    #[cfg(any(target_arch = "wasm32", not(test)))]
    let uniform_paint = crate::vector::uniform_paint::uniform_color(style, request.style_zoom())
        .is_some()
        && style.type_ != "circle"
        && !crate::style::feature_state::layer_paint_reads_feature_state(style);
    #[cfg(any(target_arch = "wasm32", not(test)))]
    let omit_colors_if_uniform = Some((uniform_paint, true));
    #[cfg(not(any(target_arch = "wasm32", not(test))))]
    let omit_colors_if_uniform = None;
    #[cfg(any(target_arch = "wasm32", not(test)))]
    let clear_uniform_feature_colors = uniform_paint;
    #[cfg(not(any(target_arch = "wasm32", not(test))))]
    let clear_uniform_feature_colors = false;

    let mut tessellator = crate::vector::process_vector::build_zero_tessellator(paint, request);
    tessellator.set_layer_strokes(style);
    tessellator.configure_tile_input(ZeroTessellatorTileInput {
        coordinate_scale: col.extent_scale,
        source_ids: sliced_ids,
        shared_properties: sliced_props,
        feature_state_ctx: state_ctx,
        feature_paint_retention: crate::vector::feature_paint::feature_paint_retention(style),
        sort_key: crate::vector::tessellation::SortKeys::by(
            crate::vector::tessellation::sort_key_of(style),
        ),
        omit_colors_if_uniform,
        ..Default::default()
    });
    if context.allow_prepack_for_style(request.coords, style, tessellator.has_sort_keys(), false) {
        tessellator.maybe_enable_streaming_prepack(style.type_.as_str());
    }
    if let Err(error) = stream_layer_slice(col, sel_slice, &mut tessellator) {
        tracing::error!(coords = %request.coords, layer = %layer_name, ?error, "MLT vector tessellation failed");
        return context.layer_missing(&request.coords, layer_name);
    }
    let output = tessellator.into_output(ZeroTessellatorFinishOptions {
        commit_bare_geometry: false,
        apply_sort_keys: true,
        clear_uniform_feature_colors,
        shrink_to_fit: true,
    });
    context.layer_tessellation_finished(
        &request.coords,
        output.buffer,
        output.feature_indices,
        (
            output.feature_colors,
            output.sort_keys,
            output.feature_paint,
        ),
        col.header.clone(),
        style,
    )
}

pub(super) fn tessellate_columnar_symbol<T: VectorTransferables, C: Context>(
    ctx: ColumnarLayerContext<'_, '_, '_>,
    paint: &crate::style::layer::SymbolPaint,
    prop_count: usize,
    (layout_atlas, gpu_atlas): (&Arc<SymbolAtlas>, &Arc<SymbolAtlas>),
    context: &mut ProcessVectorContext<T, C>,
) -> Result<(), ProcessVectorError> {
    let ColumnarLayerContext {
        col,
        layer_name,
        style,
        request,
        rescale,
        sel_slice,
        sliced_ids,
        sliced_props,
        state_ctx,
    } = ctx;
    if let Some((from, to)) = rescale {
        return process_rescaled_2d_mlt_layer(
            col,
            (from, to),
            layer_name,
            style,
            request,
            context,
            (layout_atlas, gpu_atlas),
        );
    }
    let promote_prop = state_ctx
        .as_ref()
        .and_then(|ctx| ctx.promote_property.as_deref());
    let mut tessellator =
        TextTessellator::with_assets(paint.clone(), request.style_zoom(), layout_atlas.clone());
    tessellator.configure_input(TextTessellationInput {
        coordinate_scale: col.extent_scale,
        overscaling: request.overscaling(),
        clip_buffer: None,
        source_ids: sliced_ids,
        source_indices: crate::sdf::tessellation::source_feature_indices(prop_count, sel_slice),
        shared_properties: sliced_props,
        feature_state_ctx: state_ctx.clone(),
        stream_point_runtime_keys: None,
    });
    if let Err(error) = stream_layer_slice(col, sel_slice, &mut tessellator) {
        tracing::error!(coords = %request.coords, layer = %layer_name, ?error, "MLT symbol tessellation failed");
        return context.layer_missing(&request.coords, layer_name);
    }
    let prune = (!context.index_geometry()).then_some((style, promote_prop));
    let output = tessellator.finish_output(false, prune);
    context.symbol_layer_tessellation_finished(DefaultSymbolLayerTessellated {
        coords: request.coords,
        buffer: output.buffer,
        features: output.features,
        atlas: output.has_geometry.then(|| gpu_atlas.clone()),
        layer_data: col.header.clone(),
        style_layer_id: style.id.clone(),
    })
}

fn process_rescaled_2d_mlt_layer<T: VectorTransferables, C: Context>(
    col: &ColumnarLayer<'_>,
    (from, to): (
        crate::coords::WorldTileCoords,
        crate::coords::WorldTileCoords,
    ),
    layer_name: &str,
    style: &StyleLayer,
    request: &VectorTileRequest,
    context: &mut ProcessVectorContext<T, C>,
    atlases: (&Arc<SymbolAtlas>, &Arc<SymbolAtlas>),
) -> Result<(), ProcessVectorError> {
    let mut mvt_decoder = mlt_core::Decoder::default();
    let Ok(tile_layer) = col.parsed.clone().into_tile(&mut mvt_decoder) else {
        return context.layer_missing(&request.coords, layer_name);
    };
    let mut mvt_layer = crate::vector::mlt::convert_layer(&tile_layer);
    let _ = crate::io::vector_tile::rescale::into_descendant_layer(&mut mvt_layer, from, to);
    crate::vector::process_vector::process_layer_from_mvt(
        Some(&mvt_layer),
        layer_name,
        None,
        style,
        request,
        context,
        atlases,
    )
}

pub(super) fn index_rescaled_2d_mlt_layer(
    col: &ColumnarLayer<'_>,
    (from, to): (
        crate::coords::WorldTileCoords,
        crate::coords::WorldTileCoords,
    ),
    state_ctx: Option<FeatureStateSyncContext>,
    index: &mut crate::io::geometry_index::IndexProcessor,
) {
    let mut mvt_decoder = mlt_core::Decoder::default();
    let Ok(tile_layer) = col.parsed.clone().into_tile(&mut mvt_decoder) else {
        return;
    };
    let mut mvt_layer = crate::vector::mlt::convert_layer(&tile_layer);
    let _ = crate::io::vector_tile::rescale::into_descendant_layer(&mut mvt_layer, from, to);
    index.begin_layer(
        &mvt_layer.name,
        mvt_layer.features.iter().map(|f| f.id).collect(),
    );
    index.configure_layer(crate::io::geometry_index::LayerIndexConfig {
        coordinate_scale: crate::io::vector_tile::extent_scale(&mvt_layer),
        feature_state_ctx: state_ctx,
        shared_properties: Vec::new(),
    });
    if let Err(error) =
        crate::io::vector_tile::mvt_slice::process_mvt_slice(&mvt_layer, None, false, index)
    {
        tracing::warn!(layer = %mvt_layer.name, ?error, "skipping rescaled MLT query index");
    }
}
