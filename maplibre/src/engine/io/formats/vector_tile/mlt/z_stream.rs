//! Stride-3 per-vertex Z-height extraction and query indexing for MLT v2 (`Tag02`) vector layers.

use std::{ops::Range, sync::Arc};

use geo_types::{Coord, LineString, Point};
use mlt_core::{GeometryType as MltGeomType, GeometryValues};

use super::stream::ColumnarLayer;
use crate::{
    coords::{WorldTileCoords, EXTENT},
    io::{
        geometry_index::{FeatureMeta, IndexedGeometry, IndexedLine3d},
        vector_tile::{raised_3d::clip_polyline_3d_into, MeshHeightMode},
    },
    style::expression::FeatureProperties,
};

/// Tile-space 3D geometry parts extracted from one MLT v2 feature with `z_axis`.
pub(crate) struct RaisedMltFeature {
    pub(crate) closed: bool,
    pub(crate) parts: Vec<Vec<[f32; 3]>>,
}

/// Optional overscale `(scale, offset_x, offset_y)` mapping parent tile coords into a descendant.
#[derive(Clone, Copy)]
pub(crate) struct TileRescale {
    pub(crate) scale: f64,
    pub(crate) ox: f64,
    pub(crate) oy: f64,
    pub(crate) clip_bounds: Option<[f32; 4]>,
}

impl TileRescale {
    pub(crate) fn from_pair(rescale: Option<(WorldTileCoords, WorldTileCoords)>) -> Self {
        let Some((from, to)) = rescale else {
            return Self {
                scale: 1.0,
                ox: 0.0,
                oy: 0.0,
                clip_bounds: None,
            };
        };
        let dz = u8::from(to.z).saturating_sub(u8::from(from.z));
        if dz == 0 {
            return Self {
                scale: 1.0,
                ox: 0.0,
                oy: 0.0,
                clip_bounds: None,
            };
        }
        let shift = dz.min(24);
        let scale = f64::from(1_u32 << shift);
        let ox = f64::from(to.x - (from.x << shift)) * EXTENT;
        let oy = f64::from(to.y - (from.y << shift)) * EXTENT;
        let buf = (EXTENT * 0.25) as f32;
        let ext = EXTENT as f32;
        Self {
            scale,
            ox,
            oy,
            clip_bounds: Some([-buf, -buf, ext + buf, ext + buf]),
        }
    }

    #[inline]
    pub(crate) fn transform_xy(self, x: f64, y: f64) -> (f64, f64) {
        (x * self.scale - self.ox, y * self.scale - self.oy)
    }
}

#[inline]
fn off_at(slice: &[u32], idx: usize) -> Option<usize> {
    slice.get(idx).map(|&v| v as usize)
}

#[inline]
fn off_range(slice: &[u32], idx: usize) -> Option<Range<usize>> {
    Some(off_at(slice, idx)?..off_at(slice, idx.checked_add(1)?)?)
}

fn read_vertex_3d(
    verts: &[i32],
    v_idx: usize,
    extent_scale: f64,
    z_scale_meters: f64,
    rescale: TileRescale,
) -> Option<[f32; 3]> {
    let base = v_idx.checked_mul(3)?;
    let &[vx, vy, vz] = verts.get(base..base.checked_add(3)?)? else {
        return None;
    };
    let (x, y) = rescale.transform_xy(f64::from(vx) * extent_scale, f64::from(vy) * extent_scale);
    let z = (f64::from(vz) * z_scale_meters) as f32;
    if x.is_finite() && y.is_finite() && z.is_finite() {
        Some([x as f32, y as f32, z])
    } else {
        None
    }
}

fn read_run_3d(
    verts: &[i32],
    range: Range<usize>,
    close_ring: bool,
    extent_scale: f64,
    z_scale_meters: f64,
    rescale: TileRescale,
) -> Option<Vec<[f32; 3]>> {
    if range.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(range.len() + usize::from(close_ring));
    for v_idx in range {
        out.push(read_vertex_3d(
            verts,
            v_idx,
            extent_scale,
            z_scale_meters,
            rescale,
        )?);
    }
    if close_ring && out.first() != out.last() {
        if let Some(&first) = out.first() {
            out.push(first);
        }
    }
    Some(out)
}

fn push_clipped_or_raw(
    raw: Vec<[f32; 3]>,
    closed: bool,
    bounds: Option<[f32; 4]>,
    out: &mut Vec<Vec<[f32; 3]>>,
) {
    if raw.len() < 2 {
        return;
    }
    match (closed, bounds) {
        (false, Some(b)) => clip_polyline_3d_into(&raw, b, out),
        (true, Some(b)) => {
            if raw
                .iter()
                .any(|p| p[0] >= b[0] && p[0] <= b[2] && p[1] >= b[1] && p[1] <= b[3])
            {
                out.push(raw);
            }
        }
        (_, None) => out.push(raw),
    }
}

/// Extracts tile-local 3D polyline/ring parts for feature `index` from a stride-3 MLT v2 layer.
pub(crate) fn extract_feature_3d_parts(
    geom: &GeometryValues,
    index: usize,
    extent_scale: f64,
    z_scale_meters: f64,
    rescale: TileRescale,
) -> Option<RaisedMltFeature> {
    if geom.stride() != 3 {
        return None;
    }
    let verts = geom.vertices()?;
    let geoms = geom.geometry_offsets();
    let parts = geom.part_offsets();
    let rings = geom.ring_offsets();
    let kind = *geom.vector_types().get(index)?;
    let mut out = Vec::new();
    match kind {
        MltGeomType::LineString => {
            let parts = parts?;
            let part_idx = geoms.map_or(Some(index), |g| off_at(g, index))?;
            let v_range = match rings {
                Some(r) => off_range(r, off_at(parts, part_idx)?)?,
                None => off_range(parts, part_idx)?,
            };
            let pts = read_run_3d(verts, v_range, false, extent_scale, z_scale_meters, rescale)?;
            push_clipped_or_raw(pts, false, rescale.clip_bounds, &mut out);
            (!out.is_empty()).then_some(RaisedMltFeature {
                closed: false,
                parts: out,
            })
        }
        MltGeomType::MultiLineString => {
            let g_range = off_range(geoms?, index)?;
            let parts = parts?;
            for part_idx in g_range {
                let v_range = match rings {
                    Some(r) => off_range(r, off_at(parts, part_idx)?)?,
                    None => off_range(parts, part_idx)?,
                };
                let pts =
                    read_run_3d(verts, v_range, false, extent_scale, z_scale_meters, rescale)?;
                push_clipped_or_raw(pts, false, rescale.clip_bounds, &mut out);
            }
            (!out.is_empty()).then_some(RaisedMltFeature {
                closed: false,
                parts: out,
            })
        }
        MltGeomType::Polygon => {
            let parts = parts?;
            let rings = rings?;
            let idx = geoms.map_or(Some(index), |g| off_at(g, index))?;
            let p_range = off_range(parts, idx)?;
            for ring_idx in p_range {
                let v_range = off_range(rings, ring_idx)?;
                let pts = read_run_3d(verts, v_range, true, extent_scale, z_scale_meters, rescale)?;
                push_clipped_or_raw(pts, true, rescale.clip_bounds, &mut out);
            }
            (!out.is_empty()).then_some(RaisedMltFeature {
                closed: true,
                parts: out,
            })
        }
        MltGeomType::MultiPolygon => {
            let g_range = off_range(geoms?, index)?;
            let parts = parts?;
            let rings = rings?;
            for poly_idx in g_range {
                let p_range = off_range(parts, poly_idx)?;
                for ring_idx in p_range {
                    let v_range = off_range(rings, ring_idx)?;
                    let pts =
                        read_run_3d(verts, v_range, true, extent_scale, z_scale_meters, rescale)?;
                    push_clipped_or_raw(pts, true, rescale.clip_bounds, &mut out);
                }
            }
            (!out.is_empty()).then_some(RaisedMltFeature {
                closed: true,
                parts: out,
            })
        }
        MltGeomType::Point | MltGeomType::MultiPoint | MltGeomType::Mesh => None,
    }
}

/// Appends `ExactGeometry::LineString3d` (and point fallback) query entries for an MLT v2 layer
/// carrying a `z_axis`.
pub(crate) fn append_mlt_3d_query_geometries(
    col: &ColumnarLayer<'_>,
    rescale: Option<(WorldTileCoords, WorldTileCoords)>,
    props: &[Arc<FeatureProperties>],
    out: &mut Vec<IndexedGeometry<f64>>,
) {
    let Some(mode) = col.height_mode else {
        return;
    };
    let ground_relative = mode == MeshHeightMode::Ground;
    let geom = col.parsed.geometry_values();
    let Some(verts) = geom.vertices() else {
        return;
    };
    let scale = TileRescale::from_pair(rescale);
    let source_layer: Arc<str> = Arc::from(col.parsed.name());
    let empty = crate::style::expression::empty_feature_properties();
    for (idx, &kind) in geom.vector_types().iter().enumerate() {
        let feature_props = props.get(idx).map_or_else(|| Arc::clone(empty), Arc::clone);
        let id = col.ids.get(idx).copied().flatten();
        let feature_index = u32::try_from(idx).unwrap_or(u32::MAX);
        match kind {
            MltGeomType::Point => {
                let p_idx = geom
                    .geometry_offsets()
                    .map_or(Some(idx), |g| off_at(g, idx));
                let p_idx =
                    p_idx.and_then(|i| geom.part_offsets().map_or(Some(i), |p| off_at(p, i)));
                let p_idx =
                    p_idx.and_then(|i| geom.ring_offsets().map_or(Some(i), |r| off_at(r, i)));
                if let Some(v) = p_idx.and_then(|v| {
                    read_vertex_3d(verts, v, col.extent_scale, col.z_scale_meters, scale)
                }) {
                    let meta = FeatureMeta {
                        properties: feature_props,
                        source_layer: Arc::clone(&source_layer),
                        id,
                        feature_index,
                    };
                    if let Some(entry) = IndexedGeometry::from_point(
                        Point::new(f64::from(v[0]), f64::from(v[1])),
                        meta,
                    ) {
                        out.push(entry);
                    }
                }
            }
            MltGeomType::LineString
            | MltGeomType::MultiLineString
            | MltGeomType::Polygon
            | MltGeomType::MultiPolygon => {
                let Some(raised) = extract_feature_3d_parts(
                    geom,
                    idx,
                    col.extent_scale,
                    col.z_scale_meters,
                    scale,
                ) else {
                    continue;
                };
                for part in raised.parts {
                    let coords: Vec<Coord<f64>> = part
                        .iter()
                        .map(|p| Coord {
                            x: f64::from(p[0]),
                            y: f64::from(p[1]),
                        })
                        .collect();
                    let heights: Vec<f32> = part.iter().map(|p| p[2]).collect();
                    let Some(line) = IndexedLine3d::new(
                        LineString::new(coords),
                        heights.into_boxed_slice(),
                        ground_relative,
                    ) else {
                        continue;
                    };
                    let meta = FeatureMeta {
                        properties: Arc::clone(&feature_props),
                        source_layer: Arc::clone(&source_layer),
                        id,
                        feature_index,
                    };
                    if let Some(entry) = IndexedGeometry::from_linestring_3d(line, meta) {
                        out.push(entry);
                    }
                }
            }
            MltGeomType::MultiPoint | MltGeomType::Mesh => {}
        }
    }
}
