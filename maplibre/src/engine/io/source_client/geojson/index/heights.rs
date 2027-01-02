//! Optional per-vertex Z-height extraction, 3D simplification, clipping, and `MZ3D` tile encoding
//! for GeoJSON sources with `heightMode: "ground" | "absolute"`.

use serde_json::Value;

use super::{encode::TileEncoder, simplify, Geometry, IndexedFeature, Point, Ring, EXTENT};
use crate::{
    io::vector_tile::{raised_3d::encode_raised_3d, MeshHeightMode},
    style::source::GeoJsonHeightMode,
};

const EARTH_CIRCUMFERENCE_M: f64 = 40_075_016.685_578_49;

/// Parallel per-vertex heights in metres matching [`Geometry`]'s lines and polygon rings.
#[derive(Default, Clone)]
pub(super) struct GeometryHeights {
    pub(super) lines: Vec<Vec<f32>>,
    pub(super) polygons: Vec<Vec<Vec<f32>>>,
}

impl GeometryHeights {
    pub(super) fn byte_count(&self) -> usize {
        let line_pts: usize = self.lines.iter().map(Vec::len).sum();
        let poly_pts: usize = self
            .polygons
            .iter()
            .flat_map(|rings| rings.iter())
            .map(Vec::len)
            .sum();
        (line_pts + poly_pts) * std::mem::size_of::<f32>()
    }
}

pub(super) fn mesh_height_mode(mode: GeoJsonHeightMode) -> MeshHeightMode {
    match mode {
        GeoJsonHeightMode::Absolute => MeshHeightMode::Absolute,
        GeoJsonHeightMode::Ground => MeshHeightMode::Ground,
    }
}

fn record_z(z: f32, bounds_z: &mut Option<(f64, f64)>) {
    let zf = f64::from(z);
    *bounds_z = Some(match *bounds_z {
        Some((lo, hi)) => (lo.min(zf), hi.max(zf)),
        None => (zf, zf),
    });
}

fn project_3d(
    position: &Value,
    bounds_z: &mut Option<(f64, f64)>,
) -> Result<(Point, f32), &'static str> {
    let pt = super::read::project_position(position)?;
    let z = position
        .as_array()
        .and_then(|arr| arr.get(2))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0) as f32;
    record_z(z, bounds_z);
    Ok((pt, z))
}

fn read_ring_3d(
    value: &Value,
    bounds_z: &mut Option<(f64, f64)>,
) -> Result<(Ring, Vec<f32>), &'static str> {
    let arr = value.as_array().ok_or("coordinates are not an array")?;
    let mut pts = Vec::with_capacity(arr.len());
    let mut zs = Vec::with_capacity(arr.len());
    for pos in arr {
        let (pt, z) = project_3d(pos, bounds_z)?;
        pts.push(pt);
        zs.push(z);
    }
    Ok((pts, zs))
}

fn read_rings_3d(
    value: &Value,
    bounds_z: &mut Option<(f64, f64)>,
) -> Result<(Vec<Ring>, Vec<Vec<f32>>), &'static str> {
    let arr = value.as_array().ok_or("coordinates are not an array")?;
    let mut rings = Vec::with_capacity(arr.len());
    let mut z_rings = Vec::with_capacity(arr.len());
    for r in arr {
        let (pts, zs) = read_ring_3d(r, bounds_z)?;
        rings.push(pts);
        z_rings.push(zs);
    }
    Ok((rings, z_rings))
}

pub(super) fn read_geometry_3d(
    geometry: &Value,
    out: &mut Geometry,
    out_h: &mut GeometryHeights,
    bounds_z: &mut Option<(f64, f64)>,
) -> Result<(), &'static str> {
    let coordinates = geometry.get("coordinates");
    let need = || coordinates.ok_or("geometry has no coordinates");
    match geometry.get("type").and_then(Value::as_str) {
        Some("Point") => out.points.push(project_3d(need()?, bounds_z)?.0),
        Some("MultiPoint") => out.points.extend(read_ring_3d(need()?, bounds_z)?.0),
        Some("LineString") => {
            let (pts, zs) = read_ring_3d(need()?, bounds_z)?;
            out.lines.push(pts);
            out_h.lines.push(zs);
        }
        Some("MultiLineString") => {
            let (rings, z_rings) = read_rings_3d(need()?, bounds_z)?;
            out.lines.extend(rings);
            out_h.lines.extend(z_rings);
        }
        Some("Polygon") => {
            let (rings, z_rings) = read_rings_3d(need()?, bounds_z)?;
            out.polygons.push(rings);
            out_h.polygons.push(z_rings);
        }
        Some("MultiPolygon") => {
            for poly in need()?.as_array().ok_or("coordinates are not an array")? {
                let (rings, z_rings) = read_rings_3d(poly, bounds_z)?;
                out.polygons.push(rings);
                out_h.polygons.push(z_rings);
            }
        }
        Some("GeometryCollection") => {
            for member in geometry
                .get("geometries")
                .and_then(Value::as_array)
                .ok_or("collection has no geometries")?
            {
                read_geometry_3d(member, out, out_h, bounds_z)?;
            }
        }
        _ => return Err("unsupported geometry type"),
    }
    Ok(())
}

/// Computes 3D-aware Douglas-Peucker importance weights so vertical climbs (`xy` equal, `z`
/// different) and height inflection points are never dropped during zoom simplification.
pub(super) fn importance_thresholds_3d(points: &[Point], heights: &[f32]) -> Vec<f64> {
    let len = points.len();
    let mut thresholds = vec![0.0_f64; len];
    if let Some(first) = thresholds.first_mut() {
        *first = f64::INFINITY;
    }
    if let Some(last) = thresholds.last_mut() {
        *last = f64::INFINITY;
    }
    if len <= 2 || heights.len() != len {
        return simplify::importance_thresholds(points);
    }
    // Pin vertices bordering any vertical climb so vertical stems survive every zoom level.
    for i in 0..len - 1 {
        if let (Some(&a), Some(&b), Some(&za), Some(&zb)) = (
            points.get(i),
            points.get(i + 1),
            heights.get(i),
            heights.get(i + 1),
        ) && (a[0] - b[0]).abs() < 1e-12
            && (a[1] - b[1]).abs() < 1e-12
            && (za - zb).abs() > 1e-4
        {
            if let Some(t) = thresholds.get_mut(i) {
                *t = f64::INFINITY;
            }
            if let Some(t) = thresholds.get_mut(i + 1) {
                *t = f64::INFINITY;
            }
        }
    }
    let mut stack = vec![(0_usize, len - 1, f64::INFINITY)];
    while let Some((first, last, parent_bound)) = stack.pop() {
        if last <= first + 1 {
            continue;
        }
        let (Some(&a), Some(&b), Some(&za), Some(&zb)) = (
            points.get(first),
            points.get(last),
            heights.get(first),
            heights.get(last),
        ) else {
            continue;
        };
        let lat_rad = std::f64::consts::PI * (1.0 - (a[1] + b[1]));
        let meters_to_world = 1.0 / (EARTH_CIRCUMFERENCE_M * lat_rad.cos().abs().max(0.05));
        let mut max_sq = 0.0_f64;
        let mut split = None;
        for idx in (first + 1)..last {
            let (Some(&p), Some(&zp)) = (points.get(idx), heights.get(idx)) else {
                continue;
            };
            let sq = sq_seg_dist_3d(
                [p[0], p[1], f64::from(zp) * meters_to_world],
                [a[0], a[1], f64::from(za) * meters_to_world],
                [b[0], b[1], f64::from(zb) * meters_to_world],
            );
            if sq > max_sq {
                max_sq = sq;
                split = Some(idx);
            }
        }
        if let Some(idx) = split {
            let thresh = max_sq.min(parent_bound);
            if let Some(slot) = thresholds.get_mut(idx) {
                *slot = slot.max(thresh);
            }
            if thresh > 0.0 {
                stack.push((first, idx, thresh));
                stack.push((idx, last, thresh));
            }
        }
    }
    thresholds
}

fn sq_seg_dist_3d(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
    let len_sq = dx * dx + dy * dy + dz * dz;
    let t = if len_sq > 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy + (p[2] - a[2]) * dz) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ex = p[0] - (a[0] + dx * t);
    let ey = p[1] - (a[1] + dy * t);
    let ez = p[2] - (a[2] + dz * t);
    ex * ex + ey * ey + ez * ez
}

pub(super) fn clip_line_3d_world(
    pts: &[Point],
    zs: &[f32],
    weights: &[f64],
    sq_tol: f64,
    bounds: [f64; 4],
) -> Vec<(Vec<Point>, Vec<f32>)> {
    let mut kept_pts = Vec::with_capacity(pts.len());
    let mut kept_zs = Vec::with_capacity(pts.len());
    if pts.len() <= 2 || sq_tol <= 0.0 || weights.len() != pts.len() || zs.len() != pts.len() {
        kept_pts.extend_from_slice(pts);
        kept_zs.extend_from_slice(zs);
    } else {
        for ((&p, &z), &w) in pts.iter().zip(zs).zip(weights) {
            if w > sq_tol {
                kept_pts.push(p);
                kept_zs.push(z);
            }
        }
    }
    let mut out = Vec::new();
    let mut current: Option<(Vec<Point>, Vec<f32>, bool)> = None;
    for i in 0..kept_pts.len().saturating_sub(1) {
        let (Some(&a), Some(&b), Some(&za), Some(&zb)) = (
            kept_pts.get(i),
            kept_pts.get(i + 1),
            kept_zs.get(i),
            kept_zs.get(i + 1),
        ) else {
            break;
        };
        let Some((t0, t1)) = super::line_metrics::clip_segment(a, b, bounds) else {
            flush_3d(&mut out, &mut current);
            continue;
        };
        let p0 = [a[0] + t0 * (b[0] - a[0]), a[1] + t0 * (b[1] - a[1])];
        let p1 = [a[0] + t1 * (b[0] - a[0]), a[1] + t1 * (b[1] - a[1])];
        let z0 = za + (t0 as f32) * (zb - za);
        let z1 = za + (t1 as f32) * (zb - za);
        if let Some((rp, rz, prev_ok)) = current.as_mut()
            && *prev_ok
            && t0 == 0.0
        {
            rp.push(p1);
            rz.push(z1);
            *prev_ok = t1 == 1.0;
            continue;
        }
        flush_3d(&mut out, &mut current);
        current = Some((vec![p0, p1], vec![z0, z1], t1 == 1.0));
    }
    flush_3d(&mut out, &mut current);
    out
}

fn flush_3d(
    out: &mut Vec<(Vec<Point>, Vec<f32>)>,
    current: &mut Option<(Vec<Point>, Vec<f32>, bool)>,
) {
    if let Some((rp, rz, _)) = current.take()
        && rp.len() >= 2
    {
        out.push((rp, rz));
    }
}

pub(super) fn encode_raised_tile(
    mode: GeoJsonHeightMode,
    features: &[IndexedFeature],
    hits: &[u32],
    bounds: [f64; 4],
    sq_tol: f64,
    line_metrics: bool,
    (west, north, tiles): (f64, f64, f64),
) -> Option<Vec<u8>> {
    let to_tile_i32 = |p: &Point| -> (i32, i32) {
        (
            ((p[0] - west) * tiles * f64::from(EXTENT)).round() as i32,
            ((p[1] - north) * tiles * f64::from(EXTENT)).round() as i32,
        )
    };
    let to_tile_f32 = |p: &Point, z: f32| -> [f32; 3] {
        [
            ((p[0] - west) * tiles * f64::from(EXTENT)) as f32,
            ((p[1] - north) * tiles * f64::from(EXTENT)) as f32,
            z,
        ]
    };
    let mut encoder = TileEncoder::default();
    let mut features_3d = Vec::new();
    let mut scratch = super::clip::TileClipScratch::default();
    let mut clipped_2d = Geometry::default();
    for &idx in hits {
        let Some(feat) = features.get(idx as usize) else {
            continue;
        };
        let heights = feat.heights.as_ref();
        if line_metrics && feat.is_line_string {
            encode_metric_lines_3d(
                feat,
                heights,
                bounds,
                sq_tol,
                (&to_tile_i32, &to_tile_f32),
                (&mut encoder, &mut features_3d),
            );
            continue;
        }
        encode_feature_3d(
            feat,
            heights,
            bounds,
            sq_tol,
            (&to_tile_i32, &to_tile_f32),
            (
                &mut scratch,
                &mut clipped_2d,
                &mut encoder,
                &mut features_3d,
            ),
        );
    }
    if encoder.is_empty() {
        return None;
    }
    Some(encode_raised_3d(
        mesh_height_mode(mode),
        EXTENT,
        encoder.finish(),
        &features_3d,
    ))
}

mod encode;
use encode::{encode_feature_3d, encode_metric_lines_3d};

#[cfg(test)]
mod tests;
