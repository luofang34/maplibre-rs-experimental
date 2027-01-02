//! Tile processing for `MZ3D` GeoJSON `heightMode` tiles and MLT v2 per-vertex Z-height line
//! layers.

use std::sync::Arc;

use geozero::FeatureProcessor as _;

use super::{
    mvt_slice::{select_filtered_features, shared_props_for_slice, source_ids_for_slice},
    processing::{process_layer as process_layer_from_mvt, tessellator as build_zero_tessellator},
    ProcessVectorContext, ProcessVectorError, VectorTileRequest,
};
use crate::{
    coords::EXTENT,
    io::{
        apc::Context,
        vector_tile::raised_3d::{index_raised_3d_tile, Raised3dTile, RaisedGeomKind},
    },
    sdf::assets::SymbolAtlas,
    style::{
        expression::FeatureProperties,
        filter::Filter,
        layer::{LayerPaint, StyleLayer},
        line_stroke::{LinePitchAlignment, LineStroke},
    },
    vector::{
        tessellation::{
            line::raised::RaisedLineContext, ZeroTessellatorFinishOptions, ZeroTessellatorTileInput,
        },
        transferables::{LayerIndexed, VectorTransferables},
    },
};

fn resolved_viewport_aligned(style: &StyleLayer, zoom: f64, has_legacy_elev: bool) -> bool {
    LineStroke::of_layer_at_zoom(style, zoom).resolved_pitch_alignment(has_legacy_elev)
        == LinePitchAlignment::Viewport
}

pub(crate) fn process_raised_3d_tile_with_assets<T: VectorTransferables, C: Context>(
    tile: &Raised3dTile,
    tile_request: VectorTileRequest,
    context: &mut ProcessVectorContext<T, C>,
    atlas: Arc<SymbolAtlas>,
) -> Result<(), ProcessVectorError> {
    context.set_overscaled_zoom(tile_request.overscaled_zoom);
    let gpu_atlas = atlas.gpu_upload_handle();
    let mut ordered_layers: Vec<&StyleLayer> = tile_request.layers.iter().collect();
    ordered_layers.sort_by_key(|sl| sl.index);
    let mvt_name = tile.mvt_layer.name.as_str();
    let state_ctx = context.state_context_for_layer(mvt_name);
    let predecoded_props =
        super::mvt_slice::decode_layer_properties(&tile.mvt_layer, state_ctx.as_ref(), None);
    for style in ordered_layers {
        let target_layer = style
            .source_layer
            .as_deref()
            .unwrap_or(crate::style::source::GEOJSON_LAYER);
        if target_layer != mvt_name {
            context.layer_missing(&tile_request.coords, target_layer)?;
            continue;
        }
        if let Some(LayerPaint::Line(line_paint)) = style.paint.as_ref() {
            process_raised_3d_line_layer(
                tile,
                style,
                line_paint,
                predecoded_props.as_deref(),
                &tile_request,
                context,
            )?;
        } else {
            process_layer_from_mvt(
                Some(&tile.mvt_layer),
                mvt_name,
                predecoded_props.as_deref(),
                style,
                &tile_request,
                context,
                (&atlas, &gpu_atlas),
            )?;
        }
    }
    if context.index_geometry() {
        let geometries = if T::LayerIndexed::requires_geometry_index() {
            index_raised_3d_tile(
                tile,
                context.promote_id.as_ref(),
                context.feature_state.as_ref(),
            )
        } else {
            Vec::new()
        };
        let source = tile_request
            .layers
            .iter()
            .find_map(|layer| layer.source.clone());
        context.layer_indexing_finished(&tile_request.coords, source, geometries)?;
    }
    context.tile_finished(&tile_request.coords)?;
    Ok(())
}

fn process_raised_3d_line_layer<T: VectorTransferables, C: Context>(
    tile: &Raised3dTile,
    style: &StyleLayer,
    line_paint: &crate::style::layer::LinePaint,
    predecoded_props: Option<&[Arc<FeatureProperties>]>,
    request: &VectorTileRequest,
    context: &mut ProcessVectorContext<T, C>,
) -> Result<(), ProcessVectorError> {
    let state_ctx = context.state_context_for_layer(&tile.mvt_layer.name);
    let selected = if let Some(raw_filter) = &style.filter {
        match Filter::parse(raw_filter) {
            Ok(filter) => Some(select_filtered_features(
                &tile.mvt_layer,
                &filter,
                request.style_zoom(),
                state_ctx.as_ref(),
                predecoded_props,
            )),
            Err(error) => {
                tracing::error!(layer = %style.id, %error, "unsupported filter; the layer renders nothing");
                return context.layer_missing(&request.coords, &tile.mvt_layer.name);
            }
        }
    } else {
        None
    };
    let sel_slice = selected.as_deref();
    let source_ids = source_ids_for_slice(&tile.mvt_layer, sel_slice);
    let shared_props = shared_props_for_slice(predecoded_props, sel_slice);
    let mut tessellator = build_zero_tessellator(&LayerPaint::Line(line_paint.clone()), request);
    tessellator.set_layer_strokes(style);
    tessellator.configure_tile_input(ZeroTessellatorTileInput {
        coordinate_scale: 1.0,
        source_ids,
        shared_properties: shared_props,
        feature_state_ctx: state_ctx,
        feature_paint_retention: crate::vector::feature_paint::feature_paint_retention(style),
        sort_key: crate::vector::tessellation::SortKeys::by(
            crate::vector::tessellation::sort_key_of(style),
        ),
        ..Default::default()
    });
    let ctx = RaisedLineContext {
        mode: tile.height_mode,
        viewport_aligned: resolved_viewport_aligned(
            style,
            request.style_zoom(),
            line_paint.line_elevation.is_some(),
        ),
        terrain_active: context.has_dem_source,
        tile_coords: request.coords,
    };
    let scale = (EXTENT / f64::from(tile.extent.max(1))) as f32;
    let iter_len = sel_slice.map_or(tile.features_3d.len(), <[usize]>::len);
    for out_idx in 0..iter_len {
        let feat_idx = sel_slice
            .and_then(|s| s.get(out_idx).copied())
            .unwrap_or(out_idx);
        let Some(feat3d) = tile.features_3d.get(feat_idx) else {
            continue;
        };
        if feat3d.kind == RaisedGeomKind::Point {
            continue;
        }
        let closed = feat3d.kind == RaisedGeomKind::Polygon;
        let parts: Vec<Vec<[f32; 3]>> = feat3d
            .parts
            .iter()
            .map(|p| {
                p.iter()
                    .map(|&[x, y, z]| [x * scale, y * scale, z])
                    .collect()
            })
            .collect();
        if tessellator.feature_begin(out_idx as u64).is_err()
            || tessellator.geometry_begin().is_err()
        {
            continue;
        }
        tessellator.tessellate_raised_feature(&parts, closed, ctx);
        if tessellator.feature_end(out_idx as u64).is_err() {
            continue;
        }
    }
    let output = tessellator.into_output(ZeroTessellatorFinishOptions {
        commit_bare_geometry: false,
        apply_sort_keys: true,
        clear_uniform_feature_colors: false,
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
        tile.mvt_layer.clone(),
        style,
    )
}

#[cfg(feature = "mlt")]
pub(crate) struct RaisedMltSlice<'a> {
    pub(crate) height_mode: crate::io::vector_tile::MeshHeightMode,
    pub(crate) rescale: Option<(
        crate::coords::WorldTileCoords,
        crate::coords::WorldTileCoords,
    )>,
    pub(crate) sel_slice: Option<&'a [usize]>,
    pub(crate) sliced_ids: Vec<Option<u64>>,
    pub(crate) sliced_props: Vec<Arc<FeatureProperties>>,
    pub(crate) state_ctx:
        Option<crate::vector::tessellation::feature_paint::FeatureStateSyncContext>,
}

#[cfg(feature = "mlt")]
pub(crate) fn tessellate_raised_mlt_line<T: VectorTransferables, C: Context>(
    col: &crate::vector::mlt::stream::ColumnarLayer<'_>,
    line_paint: &crate::style::layer::LinePaint,
    style: &StyleLayer,
    request: &VectorTileRequest,
    slice: RaisedMltSlice<'_>,
    context: &mut ProcessVectorContext<T, C>,
) -> Result<(), ProcessVectorError> {
    let RaisedMltSlice {
        height_mode,
        rescale,
        sel_slice,
        sliced_ids,
        sliced_props,
        state_ctx,
    } = slice;
    let mut tessellator = build_zero_tessellator(&LayerPaint::Line(line_paint.clone()), request);
    tessellator.set_layer_strokes(style);
    tessellator.configure_tile_input(ZeroTessellatorTileInput {
        coordinate_scale: 1.0,
        source_ids: sliced_ids,
        shared_properties: sliced_props,
        feature_state_ctx: state_ctx,
        feature_paint_retention: crate::vector::feature_paint::feature_paint_retention(style),
        sort_key: crate::vector::tessellation::SortKeys::by(
            crate::vector::tessellation::sort_key_of(style),
        ),
        ..Default::default()
    });
    let ctx = RaisedLineContext {
        mode: height_mode,
        viewport_aligned: resolved_viewport_aligned(
            style,
            request.style_zoom(),
            line_paint.line_elevation.is_some(),
        ),
        terrain_active: context.has_dem_source,
        tile_coords: request.coords,
    };
    let tile_rescale = crate::vector::mlt::z_stream::TileRescale::from_pair(rescale);
    let geom = col.parsed.geometry_values();
    let total = geom.vector_types().len();
    let iter_len = sel_slice.map_or(total, <[usize]>::len);
    for out_idx in 0..iter_len {
        let feat_idx = sel_slice
            .and_then(|s| s.get(out_idx).copied())
            .unwrap_or(out_idx);
        let Some(raised) = crate::vector::mlt::z_stream::extract_feature_3d_parts(
            geom,
            feat_idx,
            col.extent_scale,
            col.z_scale_meters,
            tile_rescale,
        ) else {
            continue;
        };
        if tessellator.feature_begin(out_idx as u64).is_err()
            || tessellator.geometry_begin().is_err()
        {
            continue;
        }
        tessellator.tessellate_raised_feature(&raised.parts, raised.closed, ctx);
        if tessellator.feature_end(out_idx as u64).is_err() {
            continue;
        }
    }
    let output = tessellator.into_output(ZeroTessellatorFinishOptions {
        commit_bare_geometry: false,
        apply_sort_keys: true,
        clear_uniform_feature_colors: false,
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
