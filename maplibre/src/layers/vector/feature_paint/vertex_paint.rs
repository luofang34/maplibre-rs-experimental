//! In-place CPU/GPU vertex attribute refresh for non-color per-feature style and `feature-state`
//! paint properties (`line-width/offset/gap-width/blur`, `circle-radius/stroke-width/blur/
//! stroke-opacity`, `fill-extrusion-height/base`).

use super::BucketFeatureEntry;
use crate::{
    style::{
        expression::FeatureProperties,
        layer::{
            classify::layer_vertex_paint_reads_feature_state, ExtrusionPart, LayerPaint, StyleLayer,
        },
    },
    vector::{
        tessellation::{
            evaluate_circle_vertex_attrs, CircleOptions, ExtrusionHeights, ExtrusionOptions,
            LineFeatureStyle, PackedLine,
        },
        AvailableVectorLayerBucket,
    },
};

/// Outcome of refreshing non-color per-feature paint attributes inside a bucket's CPU vertices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VertexPaintRefresh {
    /// No vertex attributes changed (or the layer does not require vertex updates).
    Unchanged,
    /// One or more CPU vertices changed (or a compact circle must promote to standard).
    Updated,
    /// CPU vertices or topology needed for the edit are absent; fall back to worker re-tessellation.
    NeedsWorkerRefresh,
}

/// Frame and transition context passed to [`refresh_bucket_vertex_paint`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct VertexPaintContext<'a> {
    /// Previous layer definition on `setPaintProperty`, or `None` on `feature-state` / arrival sync.
    pub prev_layer: Option<&'a StyleLayer>,
    /// Current GPU packing format of the resident slab entry, if already uploaded.
    pub entry_compact: Option<crate::render::shaders::CompactVertexFormat>,
    /// Zoom level at which paint expressions evaluate.
    pub style_zoom: f64,
    /// Tile overscaling factor (`>= 1.0`) for extrusion zoom-rise encoding.
    pub overscaling: f64,
}

/// Refreshes non-color per-feature paint values directly inside `bucket.buffer.vertices`.
pub(crate) fn refresh_bucket_vertex_paint(
    style_layer: &StyleLayer,
    bucket: &mut AvailableVectorLayerBucket,
    entries: Option<&[BucketFeatureEntry]>,
    ctx: VertexPaintContext<'_>,
) -> VertexPaintRefresh {
    if bucket.buffer.usable_indices == 0 {
        return VertexPaintRefresh::Unchanged;
    }
    match style_layer.paint.as_ref() {
        Some(LayerPaint::Line(paint)) => refresh_line_vertices(paint, bucket, entries, ctx),
        Some(LayerPaint::Circle(paint)) => refresh_circle_vertices(paint, bucket, entries, ctx),
        Some(LayerPaint::FillExtrusion(paint)) => {
            refresh_extrusion_vertices(style_layer, paint, bucket, entries, ctx)
        }
        _ => VertexPaintRefresh::Unchanged,
    }
}

fn feature_props<'a>(
    entries: Option<&'a [BucketFeatureEntry]>,
    idx: usize,
    empty: &'a FeatureProperties,
) -> &'a FeatureProperties {
    entries
        .and_then(|slice| slice.get(idx))
        .map_or(empty, |entry| entry.properties.as_ref())
}

fn refresh_line_vertices(
    paint: &crate::style::layer::LinePaint,
    bucket: &mut AvailableVectorLayerBucket,
    entries: Option<&[BucketFeatureEntry]>,
    ctx: VertexPaintContext<'_>,
) -> VertexPaintRefresh {
    let new_style = LineFeatureStyle::for_paint(paint, ctx.style_zoom);
    let prev_had_style = ctx
        .prev_layer
        .and_then(|layer| match layer.paint.as_ref() {
            Some(LayerPaint::Line(prev)) => LineFeatureStyle::for_paint(prev, ctx.style_zoom),
            _ => None,
        })
        .is_some();
    if new_style.is_none() && !prev_had_style {
        return VertexPaintRefresh::Unchanged;
    }
    if !bucket.buffer.has_cpu_vertices() || (new_style.is_some() && entries.is_none()) {
        return VertexPaintRefresh::NeedsWorkerRefresh;
    }
    let empty = FeatureProperties::default();
    let mut cursor = 0_usize;
    let mut changed = false;
    for (idx, &count) in bucket.feature_indices.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let end = cursor.saturating_add(count as usize);
        let Some(slice) = bucket.buffer.vertices.get_mut(cursor..end) else {
            return VertexPaintRefresh::NeedsWorkerRefresh;
        };
        let props = feature_props(entries, idx, &empty);
        let packed = new_style
            .as_ref()
            .map_or(PackedLine::LAYER, |style| style.pack(props));
        for v in slice {
            if v.edge_distance.to_bits() != packed.style.to_bits() {
                v.edge_distance = packed.style;
                changed = true;
            }
            if v.elevation <= -1e20 {
                let neg_side = ((v.elevation.to_bits() >> 22) & 1) != 0;
                let next_elev = packed.stroke_elevation(neg_side);
                if v.elevation.to_bits() != next_elev.to_bits() {
                    v.elevation = next_elev;
                    changed = true;
                }
            }
        }
        cursor = end;
    }
    if changed {
        VertexPaintRefresh::Updated
    } else {
        VertexPaintRefresh::Unchanged
    }
}

fn refresh_circle_vertices(
    paint: &crate::style::circle::CirclePaint,
    bucket: &mut AvailableVectorLayerBucket,
    entries: Option<&[BucketFeatureEntry]>,
    ctx: VertexPaintContext<'_>,
) -> VertexPaintRefresh {
    let new_uniform = paint.uses_uniform_circle_geometry();
    let entry_compact = ctx.entry_compact.is_some_and(|fmt| fmt.is_circle());
    if new_uniform && entry_compact {
        return VertexPaintRefresh::Unchanged;
    }
    if !bucket.buffer.has_cpu_vertices() || (!new_uniform && entries.is_none()) {
        return VertexPaintRefresh::NeedsWorkerRefresh;
    }
    let options = CircleOptions::for_paint(paint, ctx.style_zoom);
    let empty = FeatureProperties::default();
    let mut cursor = 0_usize;
    let mut changed = false;
    for (idx, &count) in bucket.feature_indices.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let end = cursor.saturating_add(count as usize);
        let Some(slice) = bucket.buffer.vertices.get_mut(cursor..end) else {
            return VertexPaintRefresh::NeedsWorkerRefresh;
        };
        let props = if new_uniform {
            &empty
        } else {
            feature_props(entries, idx, &empty)
        };
        let attrs = evaluate_circle_vertex_attrs(&options, props);
        let next_normal = [attrs.radius, attrs.stroke_width];
        for v in slice {
            let next_corner = v.corner_code.floor() + attrs.stroke_opacity_frac;
            if v.normal[0].to_bits() != next_normal[0].to_bits()
                || v.normal[1].to_bits() != next_normal[1].to_bits()
                || v.distance.to_bits() != attrs.blur.to_bits()
                || v.edge_distance.to_bits() != attrs.radius_next.to_bits()
                || v.corner_code.to_bits() != next_corner.to_bits()
            {
                v.normal = next_normal;
                v.distance = attrs.blur;
                v.edge_distance = attrs.radius_next;
                v.corner_code = next_corner;
                changed = true;
            }
        }
        cursor = end;
    }
    if changed || (entry_compact && !new_uniform) {
        VertexPaintRefresh::Updated
    } else {
        VertexPaintRefresh::Unchanged
    }
}

fn extrusion_height_or_base_changed(
    style_layer: &StyleLayer,
    paint: &crate::style::layer::FillExtrusionPaint,
    prev_layer: Option<&StyleLayer>,
) -> bool {
    let Some(prev) = prev_layer else {
        return layer_vertex_paint_reads_feature_state(style_layer);
    };
    let Some(LayerPaint::FillExtrusion(prev_paint)) = prev.paint.as_ref() else {
        return true;
    };
    serde_json::to_value(&prev_paint.fill_extrusion_height).ok()
        != serde_json::to_value(&paint.fill_extrusion_height).ok()
        || serde_json::to_value(&prev_paint.fill_extrusion_base).ok()
            != serde_json::to_value(&paint.fill_extrusion_base).ok()
}

fn refresh_extrusion_vertices(
    style_layer: &StyleLayer,
    paint: &crate::style::layer::FillExtrusionPaint,
    bucket: &mut AvailableVectorLayerBucket,
    entries: Option<&[BucketFeatureEntry]>,
    ctx: VertexPaintContext<'_>,
) -> VertexPaintRefresh {
    if !extrusion_height_or_base_changed(style_layer, paint, ctx.prev_layer) {
        return VertexPaintRefresh::Unchanged;
    }
    let needs_entries = paint
        .fill_extrusion_height
        .as_ref()
        .is_some_and(|p| !p.is_feature_constant())
        || paint
            .fill_extrusion_base
            .as_ref()
            .is_some_and(|p| !p.is_feature_constant());
    if !bucket.buffer.has_cpu_vertices() || (needs_entries && entries.is_none()) {
        return VertexPaintRefresh::NeedsWorkerRefresh;
    }
    let options = ExtrusionOptions::for_paint(paint, ctx.overscaling);
    let empty = FeatureProperties::default();
    let mut cursor = 0_usize;
    let mut changed = false;
    for (idx, &count) in bucket.feature_indices.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let end = cursor.saturating_add(count as usize);
        let Some(slice) = bucket.buffer.vertices.get_mut(cursor..end) else {
            return VertexPaintRefresh::NeedsWorkerRefresh;
        };
        let props = if needs_entries {
            feature_props(entries, idx, &empty)
        } else {
            &empty
        };
        let heights = ExtrusionHeights::for_feature(&options, props, ctx.style_zoom);
        let has_height = (heights.height - heights.base).abs() > 1e-4
            || (heights.height_next - heights.base_next).abs() > 1e-4;
        let needs_walls = has_height
            && heights.part != ExtrusionPart::Roof
            && heights.part != ExtrusionPart::Floor;
        if needs_walls && !slice.iter().any(|v| v.normal[0].hypot(v.normal[1]) > 0.5) {
            return VertexPaintRefresh::NeedsWorkerRefresh;
        }
        if heights.translucent {
            let has_floor =
                heights.base > 0.0 || heights.base_next > 0.0 || heights.base_min_agl.is_some();
            let slice_has_floor = slice.iter().any(|v| {
                let len = v.normal[0].hypot(v.normal[1]);
                len > 0.1 && len <= 0.5
            });
            if has_floor != slice_has_floor {
                return VertexPaintRefresh::NeedsWorkerRefresh;
            }
        }
        for v in slice {
            let before = (
                v.distance.to_bits(),
                v.elevation.to_bits(),
                v.corner_code.to_bits(),
            );
            heights.apply_to_vertex(v);
            if before
                != (
                    v.distance.to_bits(),
                    v.elevation.to_bits(),
                    v.corner_code.to_bits(),
                )
            {
                changed = true;
            }
        }
        cursor = end;
    }
    if changed {
        VertexPaintRefresh::Updated
    } else {
        VertexPaintRefresh::Unchanged
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used))]

    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::{
        coords::WorldTileCoords,
        render::{shaders::CompactVertexFormat, ShaderVertex},
        style::expression::Value,
        vector::{
            feature_paint::BucketEntryKind,
            tessellation::{OverAlignedVertexBuffer, FLOOR_NORMAL},
        },
    };

    fn make_bucket(verts: Vec<ShaderVertex>, indices: Vec<u32>) -> AvailableVectorLayerBucket {
        let count = verts.len();
        let usable = if indices.is_empty() {
            count as u32
        } else {
            indices.len() as u32
        };
        AvailableVectorLayerBucket {
            coords: WorldTileCoords::from((0, 0, 0_u8.into())),
            style_layer_id: "l".into(),
            source_layer: "s".into(),
            buffer: OverAlignedVertexBuffer::from_vecs(verts, indices, usable),
            feature_indices: vec![count as u32],
            feature_colors: Vec::new(),
            feature_sort_keys: Vec::new(),
        }
    }

    fn state_entry(key: &str, val: Value) -> BucketFeatureEntry {
        let mut props = FeatureProperties::default();
        props.insert(format!("\u{1}state:{key}"), val);
        BucketFeatureEntry {
            raw_id: Some(1),
            properties: Arc::new(props),
            kind: BucketEntryKind::Feature,
        }
    }

    #[test]
    fn line_vertex_paint_updates_width_and_preserves_side_and_spatial_elevation() {
        let layer: StyleLayer = serde_json::from_value(json!({
            "id": "l", "type": "line", "source": "s",
            "paint": {
                "line-width": ["case", ["boolean", ["feature-state", "active"], false], 12.0, 2.0],
                "line-offset": ["case", ["boolean", ["feature-state", "active"], false], 6.0, 0.0]
            }
        }))
        .expect("line layer");
        let mut flat_neg = ShaderVertex::new([0.0, 0.0], [1.0, 0.0]);
        flat_neg.elevation = PackedLine::LAYER.stroke_elevation(true);
        let mut spatial = ShaderVertex::new([10.0, 0.0], [1.0, 0.0]);
        spatial.elevation = 250.0;
        let mut bucket = make_bucket(vec![flat_neg, spatial], vec![0, 1, 0]);
        let entries = [state_entry("active", Value::Bool(true))];
        let res = refresh_bucket_vertex_paint(
            &layer,
            &mut bucket,
            Some(&entries),
            VertexPaintContext {
                prev_layer: None,
                entry_compact: None,
                style_zoom: 12.0,
                overscaling: 1.0,
            },
        );
        assert_eq!(res, VertexPaintRefresh::Updated);
        assert_eq!(
            ((bucket.buffer.vertices[0].elevation.to_bits() >> 22) & 1),
            1
        );
        assert_eq!(bucket.buffer.vertices[1].elevation, 250.0);
        assert_eq!(
            bucket.buffer.vertices[0].edge_distance.to_bits(),
            bucket.buffer.vertices[1].edge_distance.to_bits()
        );
    }

    #[test]
    fn circle_vertex_paint_skips_compact_uniform_and_promotes_when_data_driven() {
        let uniform_layer: StyleLayer = serde_json::from_value(json!({
            "id": "l", "type": "circle", "source": "s",
            "paint": { "circle-radius": 8.0 }
        }))
        .expect("uniform circle");
        let mut bucket = make_bucket(vec![ShaderVertex::new([10.0, 20.0], [8.0, 0.0])], vec![]);
        assert_eq!(
            refresh_bucket_vertex_paint(
                &uniform_layer,
                &mut bucket,
                None,
                VertexPaintContext {
                    prev_layer: Some(&uniform_layer),
                    entry_compact: Some(CompactVertexFormat::Circle),
                    style_zoom: 10.0,
                    overscaling: 1.0,
                },
            ),
            VertexPaintRefresh::Unchanged
        );

        let dynamic_layer: StyleLayer = serde_json::from_value(json!({
            "id": "l", "type": "circle", "source": "s",
            "paint": { "circle-radius": ["case", ["boolean", ["feature-state", "big"], false], 20.0, 5.0] }
        }))
        .expect("dynamic circle");
        let entries = [state_entry("big", Value::Bool(true))];
        assert_eq!(
            refresh_bucket_vertex_paint(
                &dynamic_layer,
                &mut bucket,
                Some(&entries),
                VertexPaintContext {
                    prev_layer: Some(&uniform_layer),
                    entry_compact: Some(CompactVertexFormat::Circle),
                    style_zoom: 10.0,
                    overscaling: 1.0,
                },
            ),
            VertexPaintRefresh::Updated
        );
        assert_eq!(bucket.buffer.vertices[0].position, [10.0, 20.0]);
        assert_eq!(bucket.buffer.vertices[0].normal, [20.0, 0.0]);
    }

    #[test]
    fn extrusion_vertex_paint_checks_walls_and_skips_color_only_edits() {
        let layer: StyleLayer = serde_json::from_value(json!({
            "id": "l", "type": "fill-extrusion", "source": "s",
            "paint": {
                "fill-extrusion-color": "#ff0000",
                "fill-extrusion-height": ["case", ["boolean", ["feature-state", "tall"], false], 40.0, 0.0]
            }
        }))
        .expect("extrusion layer");
        let color_only: StyleLayer = serde_json::from_value(json!({
            "id": "l", "type": "fill-extrusion", "source": "s",
            "paint": {
                "fill-extrusion-color": "#00ff00",
                "fill-extrusion-height": ["case", ["boolean", ["feature-state", "tall"], false], 40.0, 0.0]
            }
        }))
        .expect("extrusion layer 2");

        let roof = ShaderVertex::new([0.0, 0.0], [0.0, 0.0]);
        let floor = ShaderVertex::new([0.0, 0.0], FLOOR_NORMAL);
        let wall_bot = ShaderVertex::new([0.0, 0.0], [1.0, 0.0]);
        let wall_top = ShaderVertex::new([0.0, 0.0], [2.0, 0.0]);
        let entries = [state_entry("tall", Value::Bool(true))];

        let mut roof_only = make_bucket(vec![roof], vec![0, 0, 0]);
        assert_eq!(
            refresh_bucket_vertex_paint(
                &layer,
                &mut roof_only,
                Some(&entries),
                VertexPaintContext {
                    prev_layer: Some(&color_only),
                    entry_compact: None,
                    style_zoom: 14.0,
                    overscaling: 1.0,
                },
            ),
            VertexPaintRefresh::Unchanged
        );
        assert_eq!(
            refresh_bucket_vertex_paint(
                &layer,
                &mut roof_only,
                Some(&entries),
                VertexPaintContext {
                    prev_layer: None,
                    entry_compact: None,
                    style_zoom: 14.0,
                    overscaling: 1.0,
                },
            ),
            VertexPaintRefresh::NeedsWorkerRefresh
        );

        let mut with_walls = make_bucket(vec![roof, floor, wall_bot, wall_top], vec![0, 2, 3]);
        assert_eq!(
            refresh_bucket_vertex_paint(
                &layer,
                &mut with_walls,
                Some(&entries),
                VertexPaintContext {
                    prev_layer: None,
                    entry_compact: None,
                    style_zoom: 14.0,
                    overscaling: 1.0,
                },
            ),
            VertexPaintRefresh::Updated
        );
        assert_eq!(with_walls.buffer.vertices[0].elevation, 40.0);
        assert_eq!(with_walls.buffer.vertices[2].distance, 0.0);
        assert_eq!(with_walls.buffer.vertices[3].elevation, 40.0);
    }
}
