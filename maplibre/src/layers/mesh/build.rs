//! Worker-side MLT v2 `Meshes` (`0xE`) tessellation into GPU-ready [`MeshLayerPayload`]s.

mod coloring;
pub(crate) mod normals;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use coloring::MeshColorEvaluator;
use normals::{emit_feature_mesh, meters_per_tile_unit, MeshBuildBuffers};

use crate::{
    coords::{WorldTileCoords, EXTENT},
    io::vector_tile::mlt::mesh::DecodedMeshLayer,
    mesh::{union_bounds_3d, MeshCluster, MeshFeatureSpan, MeshLayerPayload, EMPTY_BOUNDS_3D},
    render::resource::OverAlignedVertexBuffer,
    style::{
        expression::FeatureProperties,
        feature_state::{resolve_effective_expr_id, FeatureStateSyncContext},
        filter::{FeatureContext, Filter, GeometryType},
        layer::{layer_reads_identity, StyleLayer},
    },
};

const CLUSTER_MAX_FEATURES: usize = 32;
const CLUSTER_MAX_INDICES: u32 = 3 * 512;

#[inline]
fn spread_bits_u16(value: u16) -> u32 {
    let mut x = u32::from(value);
    x = (x | (x << 8)) & 0x00ff_00ff;
    x = (x | (x << 4)) & 0x0f0f_0f0f;
    x = (x | (x << 2)) & 0x3333_3333;
    (x | (x << 1)) & 0x5555_5555
}

/// Computes a 2D Z-order (Morton) key over canonical `0..=4096` tile coordinates.
#[inline]
pub(crate) fn morton_code_2d(center: [f32; 2]) -> u32 {
    let nx = (f64::from(center[0]) / EXTENT).clamp(0.0, 1.0);
    let ny = (f64::from(center[1]) / EXTENT).clamp(0.0, 1.0);
    let qx = (nx * f64::from(u16::MAX)).round() as u16;
    let qy = (ny * f64::from(u16::MAX)).round() as u16;
    spread_bits_u16(qx) | (spread_bits_u16(qy) << 1)
}

struct ClusterAcc {
    bounds: ([f32; 3], [f32; 3]),
    start: u32,
    end: u32,
    count: usize,
}

struct OrderedFeature {
    morton: u32,
    feature_idx: usize,
    bounds_3d: ([f32; 3], [f32; 3]),
}

/// Groups consecutive Morton-sorted feature spans into compact clusters with tight 3D AABBs.
pub(crate) fn build_clusters_from_features(
    features: &[MeshFeatureSpan],
) -> (Vec<MeshCluster>, ([f32; 3], [f32; 3])) {
    let mut clusters = Vec::new();
    let mut cur: Option<ClusterAcc> = None;
    let mut tile_bounds: Option<([f32; 3], [f32; 3])> = None;

    for span in features {
        let span_indices = span.index_range.end.saturating_sub(span.index_range.start);
        if span_indices == 0 {
            continue;
        }
        cur = match cur {
            Some(acc)
                if acc.end == span.index_range.start
                    && acc.count < CLUSTER_MAX_FEATURES
                    && acc
                        .end
                        .saturating_sub(acc.start)
                        .saturating_add(span_indices)
                        <= CLUSTER_MAX_INDICES =>
            {
                Some(ClusterAcc {
                    bounds: union_bounds_3d(acc.bounds, span.bounds_3d),
                    start: acc.start,
                    end: span.index_range.end,
                    count: acc.count + 1,
                })
            }
            Some(acc) => {
                clusters.push(MeshCluster {
                    bounds_3d: acc.bounds,
                    index_range: acc.start..acc.end,
                });
                tile_bounds =
                    Some(tile_bounds.map_or(acc.bounds, |t| union_bounds_3d(t, acc.bounds)));
                Some(ClusterAcc {
                    bounds: span.bounds_3d,
                    start: span.index_range.start,
                    end: span.index_range.end,
                    count: 1,
                })
            }
            None => Some(ClusterAcc {
                bounds: span.bounds_3d,
                start: span.index_range.start,
                end: span.index_range.end,
                count: 1,
            }),
        };
    }
    if let Some(acc) = cur {
        clusters.push(MeshCluster {
            bounds_3d: acc.bounds,
            index_range: acc.start..acc.end,
        });
        tile_bounds = Some(tile_bounds.map_or(acc.bounds, |t| union_bounds_3d(t, acc.bounds)));
    }
    (clusters, tile_bounds.unwrap_or(EMPTY_BOUNDS_3D))
}

struct FeatureEmitContext<'a, 'tile> {
    layer: &'a DecodedMeshLayer<'tile>,
    filter: Option<&'a Filter>,
    promote: Option<&'a str>,
    zoom: f64,
    m_per_unit: f64,
    color_eval: &'a MeshColorEvaluator<'a>,
}

fn sorted_feature_order(layer: &DecodedMeshLayer<'_>) -> Vec<OrderedFeature> {
    let count = layer.feature_count();
    let mut order = Vec::with_capacity(count);
    for feature_idx in 0..count {
        let Some(bounds_3d) = layer.feature_bbox_3d(feature_idx) else {
            continue;
        };
        let center = [
            (bounds_3d.0[0] + bounds_3d.1[0]) * 0.5,
            (bounds_3d.0[1] + bounds_3d.1[1]) * 0.5,
        ];
        order.push(OrderedFeature {
            morton: morton_code_2d(center),
            feature_idx,
            bounds_3d,
        });
    }
    order.sort_unstable_by_key(|f| (f.morton, f.feature_idx));
    order
}

fn emit_single_feature(
    ctx: &FeatureEmitContext<'_, '_>,
    feature_idx: usize,
    bounds_3d: ([f32; 3], [f32; 3]),
    feature_props: &Arc<FeatureProperties>,
    bufs: &mut MeshBuildBuffers,
    features: &mut Vec<MeshFeatureSpan>,
) {
    if let Some(filter) = ctx.filter {
        let id = resolve_effective_expr_id(
            ctx.layer.ids().get(feature_idx).copied().flatten(),
            feature_props,
            ctx.promote,
        );
        let matched = filter.evaluate(&FeatureContext {
            properties: feature_props,
            geometry_type: GeometryType::Mesh,
            id,
            zoom: ctx.zoom,
        });
        if !matched {
            return;
        }
    }
    let (Some(v_range), Some(tris)) = (
        ctx.layer.vertex_range(feature_idx),
        ctx.layer.feature_triangles(feature_idx),
    ) else {
        return;
    };
    if tris.is_empty() {
        return;
    }
    let bbox_center = [
        (bounds_3d.0[0] + bounds_3d.1[0]) * 0.5,
        (bounds_3d.0[1] + bounds_3d.1[1]) * 0.5,
    ];
    let v_start = u32::try_from(bufs.vertices.len()).unwrap_or(u32::MAX);
    let i_start = u32::try_from(bufs.indices.len()).unwrap_or(u32::MAX);
    let tri_colors =
        ctx.color_eval
            .triangle_colors(ctx.layer, feature_idx, tris.len(), feature_props);
    let vert_colors =
        ctx.color_eval
            .vertex_colors(ctx.layer, feature_idx, v_range.len(), feature_props);
    emit_feature_mesh(
        ctx.layer,
        v_range,
        tris,
        &tri_colors,
        vert_colors.as_deref(),
        ctx.m_per_unit,
        bufs,
    );
    let v_end = u32::try_from(bufs.vertices.len()).unwrap_or(u32::MAX);
    let i_end = u32::try_from(bufs.indices.len()).unwrap_or(u32::MAX);
    if i_end > i_start {
        features.push(MeshFeatureSpan {
            bbox_center,
            bounds_3d,
            ground_offset_m: 0.0,
            vertex_range: v_start..v_end,
            index_range: i_start..i_end,
        });
    }
}

/// Builds one [`MeshLayerPayload`] from a validated [`DecodedMeshLayer`] for `style` at `coords`.
///
/// Returns `Ok(None)` when the layer filter selects no drawable triangles. Returns `Err(String)`
/// when the style layer's `filter` expression fails to parse.
pub(crate) fn build_mesh_layer(
    layer: &DecodedMeshLayer<'_>,
    coords: WorldTileCoords,
    style: &StyleLayer,
    zoom: f64,
    state_ctx: Option<&FeatureStateSyncContext>,
) -> Result<Option<MeshLayerPayload>, String> {
    let filter = match &style.filter {
        Some(raw) => Some(Filter::parse(raw).map_err(|err| err.to_string())?),
        None => None,
    };
    let reads_id = layer_reads_identity(style);
    let props = layer.props_for_style(state_ctx, reads_id);
    let color_eval = MeshColorEvaluator::new(layer, style, zoom);
    let ctx = FeatureEmitContext {
        layer,
        filter: filter.as_ref(),
        promote: state_ctx.and_then(|c| c.promote_property.as_deref()),
        zoom,
        m_per_unit: meters_per_tile_unit(coords),
        color_eval: &color_eval,
    };

    let order = sorted_feature_order(layer);
    let mut bufs = MeshBuildBuffers::new();
    let mut features = Vec::with_capacity(order.len());
    for OrderedFeature {
        feature_idx,
        bounds_3d,
        ..
    } in order
    {
        let Some(feature_props) = props.get(feature_idx) else {
            continue;
        };
        emit_single_feature(
            &ctx,
            feature_idx,
            bounds_3d,
            feature_props,
            &mut bufs,
            &mut features,
        );
    }

    if bufs.indices.is_empty() {
        return Ok(None);
    }
    let Ok(usable_indices) = u32::try_from(bufs.indices.len()) else {
        return Ok(None);
    };
    let (clusters, tile_bounds_3d) = build_clusters_from_features(&features);
    Ok(Some(MeshLayerPayload {
        coords,
        source_layer: layer.name().to_owned(),
        style_layer_id: style.id.clone(),
        height_mode: layer.height_mode(),
        buffer: OverAlignedVertexBuffer::from_vecs(bufs.vertices, bufs.indices, usable_indices),
        vertex_colors: bufs.vertex_colors,
        features,
        clusters,
        tile_bounds_3d,
    }))
}

#[cfg(test)]
mod morton_tests {
    use super::*;

    fn span(cx: f32, cy: f32, z_hi: f32, idx_start: u32, idx_len: u32) -> MeshFeatureSpan {
        MeshFeatureSpan {
            bbox_center: [cx, cy],
            bounds_3d: ([cx - 10.0, cy - 10.0, 0.0], [cx + 10.0, cy + 10.0, z_hi]),
            ground_offset_m: 0.0,
            vertex_range: 0..3,
            index_range: idx_start..(idx_start + idx_len),
        }
    }

    #[test]
    fn morton_code_preserves_quadrant_z_order() {
        let nw = morton_code_2d([256.0, 256.0]);
        let ne = morton_code_2d([3840.0, 256.0]);
        let sw = morton_code_2d([256.0, 3840.0]);
        let se = morton_code_2d([3840.0, 3840.0]);
        assert!(nw < ne && ne < sw && sw < se);
    }

    #[test]
    fn clusters_split_at_feature_and_index_budgets_with_tight_bounds() {
        let mut features = Vec::new();
        let mut cursor = 0_u32;
        for i in 0..(CLUSTER_MAX_FEATURES + 4) {
            let x = (i as f32) * 100.0 + 100.0;
            let z = if i < CLUSTER_MAX_FEATURES { 20.0 } else { 90.0 };
            features.push(span(x, 200.0, z, cursor, 6));
            cursor += 6;
        }
        let (clusters, tile_bounds) = build_clusters_from_features(&features);
        assert_eq!(clusters.len(), 2);
        assert_eq!(
            clusters.first().map(|c| c.index_range.len()),
            Some(CLUSTER_MAX_FEATURES * 6)
        );
        assert_eq!(clusters.first().map(|c| c.bounds_3d.1[2]), Some(20.0));
        assert_eq!(clusters.get(1).map(|c| c.index_range.len()), Some(4 * 6));
        assert_eq!(clusters.get(1).map(|c| c.bounds_3d.1[2]), Some(90.0));
        assert_eq!(tile_bounds.1[2], 90.0);

        let large = vec![span(100.0, 100.0, 50.0, 0, CLUSTER_MAX_INDICES + 3)];
        let (big_clusters, _) = build_clusters_from_features(&large);
        assert_eq!(big_clusters.len(), 1);
        assert_eq!(
            big_clusters.first().map(|c| c.index_range.end),
            Some(CLUSTER_MAX_INDICES + 3)
        );
    }
}
