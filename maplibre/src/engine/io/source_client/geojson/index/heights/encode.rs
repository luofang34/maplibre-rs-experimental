//! Per-feature 3D line-metric and geometry encoding helpers for GeoJSON `heightMode` tiles.

use super::{clip_line_3d_world, Geometry, GeometryHeights, IndexedFeature, Point, TileEncoder};
use crate::io::vector_tile::raised_3d::{RaisedFeature3d, RaisedGeomKind};

pub(super) fn encode_metric_lines_3d(
    feat: &IndexedFeature,
    heights: Option<&GeometryHeights>,
    bounds: [f64; 4],
    sq_tol: f64,
    (to_tile_i32, to_tile_f32): (
        &impl Fn(&Point) -> (i32, i32),
        &impl Fn(&Point, f32) -> [f32; 3],
    ),
    (encoder, features_3d): (&mut TileEncoder, &mut Vec<RaisedFeature3d>),
) {
    let mut cumulative = Vec::new();
    let mut runs = Vec::new();
    for (li, line) in feat.geometry.lines.iter().enumerate() {
        let zs = heights
            .and_then(|h| h.lines.get(li))
            .map_or(&[][..], Vec::as_slice);
        let weights = feat.weights.lines.get(li).map_or(&[][..], Vec::as_slice);
        let mut kept_p = Vec::with_capacity(line.len());
        let mut kept_z = Vec::with_capacity(line.len());
        if line.len() <= 2 || sq_tol <= 0.0 || weights.len() != line.len() || zs.len() != line.len()
        {
            kept_p.extend_from_slice(line);
            kept_z.extend(
                line.iter()
                    .enumerate()
                    .map(|(i, _)| zs.get(i).copied().unwrap_or(0.0)),
            );
        } else {
            for ((&p, &z), &w) in line.iter().zip(zs).zip(weights) {
                if w > sq_tol {
                    kept_p.push(p);
                    kept_z.push(z);
                }
            }
        }
        super::super::line_metrics::clip_line_with_metrics_3d_into(
            &kept_p,
            &kept_z,
            bounds,
            &mut cumulative,
            &mut runs,
        );
        for run in &runs {
            let part3d: Vec<[f32; 3]> = run
                .points
                .iter()
                .zip(&run.heights)
                .map(|(p, &z)| to_tile_f32(p, z))
                .collect();
            if encoder.metric_line_checked(
                feat,
                &run.points,
                run.start_fraction,
                run.end_fraction,
                to_tile_i32,
            ) {
                features_3d.push(RaisedFeature3d {
                    kind: RaisedGeomKind::Line,
                    parts: vec![part3d],
                });
            }
        }
    }
}

pub(super) fn encode_feature_3d(
    feat: &IndexedFeature,
    heights: Option<&GeometryHeights>,
    bounds: [f64; 4],
    sq_tol: f64,
    (to_tile_i32, to_tile_f32): (
        &impl Fn(&Point) -> (i32, i32),
        &impl Fn(&Point, f32) -> [f32; 3],
    ),
    (scratch, clipped_2d, encoder, features_3d): (
        &mut super::super::clip::TileClipScratch,
        &mut Geometry,
        &mut TileEncoder,
        &mut Vec<RaisedFeature3d>,
    ),
) {
    feat.geometry
        .simplified_within_into(&feat.weights, sq_tol, bounds, scratch, clipped_2d);
    if !clipped_2d.points.is_empty() {
        let mut pts_only = Geometry::default();
        std::mem::swap(&mut pts_only.points, &mut clipped_2d.points);
        if encoder.push_points(feat, &pts_only.points, to_tile_i32) {
            features_3d.push(RaisedFeature3d {
                kind: RaisedGeomKind::Point,
                parts: Vec::new(),
            });
        }
    }
    let mut line_parts = Vec::new();
    for (li, line) in feat.geometry.lines.iter().enumerate() {
        let zs = heights
            .and_then(|h| h.lines.get(li))
            .map_or(&[][..], Vec::as_slice);
        let weights = feat.weights.lines.get(li).map_or(&[][..], Vec::as_slice);
        let z_owned;
        let zs_ref = if zs.len() == line.len() {
            zs
        } else {
            z_owned = vec![0.0_f32; line.len()];
            &z_owned
        };
        for (rp, rz) in clip_line_3d_world(line, zs_ref, weights, sq_tol, bounds) {
            line_parts.push(
                rp.iter()
                    .zip(rz)
                    .map(|(p, z)| to_tile_f32(p, z))
                    .collect::<Vec<_>>(),
            );
        }
    }
    if !line_parts.is_empty() && encoder.push_raised_lines(feat, &line_parts) {
        features_3d.push(RaisedFeature3d {
            kind: RaisedGeomKind::Line,
            parts: line_parts,
        });
    }
    if !clipped_2d.polygons.is_empty() {
        let mut poly_parts = Vec::new();
        for (pi, poly) in clipped_2d.polygons.iter().enumerate() {
            let z_rings = heights.and_then(|h| h.polygons.get(pi));
            for (ri, ring) in poly.iter().enumerate() {
                let z = z_rings
                    .and_then(|zr| zr.get(ri))
                    .and_then(|v| v.first())
                    .copied()
                    .unwrap_or(0.0);
                poly_parts.push(ring.iter().map(|p| to_tile_f32(p, z)).collect());
            }
        }
        if encoder.push_polygons(feat, &clipped_2d.polygons, to_tile_i32) {
            features_3d.push(RaisedFeature3d {
                kind: RaisedGeomKind::Polygon,
                parts: poly_parts,
            });
        }
    }
}
