//! A feature's geometry cut to the window of the tile it is drawn in.
//!
//! The renderer tessellates and, on the globe, subdivides everything a tile carries, so a
//! polygon left whole would cost each tile it touches as much as the polygon's whole area.

use geo_types::{Coord, Rect};

use super::{line_metrics, simplify, Geometry, Ring};
use crate::coords::clip::{line_within_into, ring_within_into, LineClipScratch};

/// Reusable buffers shared across all features sliced into one vector tile.
#[derive(Default)]
pub(super) struct TileClipScratch {
    pub(super) simplified_coords: Vec<Coord<f64>>,
    pub(super) ring_scratch: Vec<Coord<f64>>,
    pub(super) ring_out: Vec<Coord<f64>>,
    pub(super) line_scratch: LineClipScratch,
    pub(super) metric_points: Ring,
    pub(super) cumulative: Vec<f64>,
    pub(super) metric_runs: Vec<line_metrics::MetricClippedLine>,
    ring_pool: Vec<Ring>,
}

impl TileClipScratch {
    fn recycle_geometry(&mut self, geometry: &mut Geometry) {
        geometry.points.clear();
        for mut line in geometry.lines.drain(..) {
            line.clear();
            self.ring_pool.push(line);
        }
        for poly in geometry.polygons.drain(..) {
            for mut ring in poly {
                ring.clear();
                self.ring_pool.push(ring);
            }
        }
    }

    fn take_points_ring(ring_pool: &mut Vec<Ring>, coords: &[Coord<f64>]) -> Ring {
        let mut ring = ring_pool.pop().unwrap_or_default();
        ring.clear();
        ring.extend(coords.iter().map(|coord| [coord.x, coord.y]));
        ring
    }
}

impl Geometry {
    /// Global pre-clip simplification at `sq_tol` and clipping to `[west, north, east, south]`
    /// into reusable `out` using `scratch`.
    pub(super) fn simplified_within_into(
        &self,
        weights: &simplify::GeometryWeights,
        sq_tol: f64,
        bounds: [f64; 4],
        scratch: &mut TileClipScratch,
        out: &mut Self,
    ) {
        let [west, north, east, south] = bounds;
        let area = Rect::new(Coord { x: west, y: north }, Coord { x: east, y: south });
        scratch.recycle_geometry(out);

        for (poly_idx, rings) in self.polygons.iter().enumerate() {
            let poly_weights = weights.polygons.get(poly_idx);
            let mut clipped_rings: Option<Vec<Ring>> = None;
            for (ring_idx, ring) in rings.iter().enumerate() {
                let ring_weights = poly_weights
                    .and_then(|pw| pw.get(ring_idx))
                    .map_or(&[][..], Vec::as_slice);
                simplify::filter_by_importance_into(
                    ring,
                    ring_weights,
                    sq_tol,
                    &mut scratch.simplified_coords,
                );
                ring_within_into(
                    &scratch.simplified_coords,
                    area,
                    &mut scratch.ring_scratch,
                    &mut scratch.ring_out,
                );
                if scratch.ring_out.len() < 4 {
                    if ring_idx == 0 {
                        break;
                    }
                    continue;
                }
                let copied =
                    TileClipScratch::take_points_ring(&mut scratch.ring_pool, &scratch.ring_out);
                if let Some(poly) = &mut clipped_rings {
                    poly.push(copied);
                } else {
                    clipped_rings = Some(vec![copied]);
                }
            }
            if let Some(poly) = clipped_rings {
                out.polygons.push(poly);
            }
        }

        for (idx, line) in self.lines.iter().enumerate() {
            let line_weights = weights.lines.get(idx).map_or(&[][..], Vec::as_slice);
            simplify::filter_by_importance_into(
                line,
                line_weights,
                sq_tol,
                &mut scratch.simplified_coords,
            );
            line_within_into(&scratch.simplified_coords, area, &mut scratch.line_scratch);
            let (line_scratch, ring_pool) = (&scratch.line_scratch, &mut scratch.ring_pool);
            for run in line_scratch.runs() {
                out.lines
                    .push(TileClipScratch::take_points_ring(ring_pool, run));
            }
        }

        out.points.extend(
            self.points
                .iter()
                .filter(|point| {
                    (west..=east).contains(&point[0]) && (north..=south).contains(&point[1])
                })
                .copied(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reused_tile_clip_scratch_preserves_exact_geometry() {
        let geom = Geometry {
            points: vec![[0.2, 0.2], [0.9, 0.9]],
            lines: vec![vec![[0.0, 0.3], [0.5, 0.3], [0.8, 0.3]]],
            polygons: vec![vec![vec![
                [-0.1, -0.1],
                [0.6, -0.1],
                [0.6, 0.6],
                [-0.1, 0.6],
                [-0.1, -0.1],
            ]]],
        };
        let weights = simplify::GeometryWeights::of(&geom);
        let bounds = [0.0, 0.0, 0.5, 0.5];
        let mut scratch = TileClipScratch::default();
        let mut out_first = Geometry::default();
        let mut out_second = Geometry::default();
        geom.simplified_within_into(&weights, 0.0, bounds, &mut scratch, &mut out_first);
        let snapshot_points = out_first.points.clone();
        let snapshot_lines = out_first.lines.clone();
        let snapshot_polys = out_first.polygons.clone();
        geom.simplified_within_into(&weights, 0.0, bounds, &mut scratch, &mut out_first);
        assert_eq!(out_first.points, snapshot_points);
        assert_eq!(out_first.lines, snapshot_lines);
        assert_eq!(out_first.polygons, snapshot_polys);
        geom.simplified_within_into(&weights, 0.0, bounds, &mut scratch, &mut out_second);
        assert_eq!(out_second.points, vec![[0.2, 0.2]]);
        assert_eq!(out_second.lines, vec![vec![[0.0, 0.3], [0.5, 0.3]]]);
        assert_eq!(out_second.polygons.len(), 1);
    }
}
