//! Ramer-Douglas-Peucker simplification in `[0..1]` world Mercator coordinates.

use geo_types::Coord;

use super::{Geometry, Point, Ring};

/// Squared world-space Douglas-Peucker tolerance at `zoom` for a pixel `tolerance` on a 512-px tile.
pub(super) fn squared_world_tolerance(tolerance: f64, zoom: u32) -> f64 {
    if tolerance <= 0.0 || zoom >= 24 {
        return 0.0;
    }
    let scale = 512.0 * f64::from(1_u32 << zoom);
    (tolerance / scale).powi(2)
}

/// Simplifies a polyline or ring with squared world-space tolerance `sq_tol`, always preserving
/// the first and last vertices.
#[cfg(test)]
pub(super) fn simplify_points(points: &[Point], sq_tol: f64) -> Ring {
    if points.len() <= 2 || sq_tol <= 0.0 {
        return points.to_vec();
    }
    let len = points.len();
    let mut keep = vec![false; len];
    if let Some(first) = keep.first_mut() {
        *first = true;
    }
    if let Some(last) = keep.last_mut() {
        *last = true;
    }

    let mut stack = vec![(0_usize, len - 1)];
    while let Some((first, last)) = stack.pop() {
        if last <= first + 1 {
            continue;
        }
        let (Some(&a), Some(&b)) = (points.get(first), points.get(last)) else {
            continue;
        };
        let mut max_sq_dist = sq_tol;
        let mut split_index = None;
        for (index, &point) in points.iter().enumerate().take(last).skip(first + 1) {
            let sq_dist = sq_seg_dist(point, a, b);
            if sq_dist > max_sq_dist {
                max_sq_dist = sq_dist;
                split_index = Some(index);
            }
        }
        if let Some(index) = split_index {
            if let Some(slot) = keep.get_mut(index) {
                *slot = true;
            }
            stack.push((first, index));
            stack.push((index, last));
        }
    }

    points
        .iter()
        .zip(keep)
        .filter_map(|(&point, retained)| retained.then_some(point))
        .collect()
}

/// Computes per-vertex squared world-space Douglas-Peucker retention thresholds for `points`.
///
/// Filtering `points` with `threshold > sq_tol` matches `simplify_points(points, sq_tol)`
/// bit-for-bit across any zoom level so adjacent tiles share identical unclipped vertices.
pub(super) fn importance_thresholds(points: &[Point]) -> Vec<f64> {
    let len = points.len();
    let mut thresholds = vec![0.0_f64; len];
    if let Some(first) = thresholds.first_mut() {
        *first = f64::INFINITY;
    }
    if let Some(last) = thresholds.last_mut() {
        *last = f64::INFINITY;
    }
    if len <= 2 {
        return thresholds;
    }
    let mut stack = vec![(0_usize, len - 1, f64::INFINITY)];
    while let Some((first, last, parent_bound)) = stack.pop() {
        if last <= first + 1 {
            continue;
        }
        let (Some(&a), Some(&b)) = (points.get(first), points.get(last)) else {
            continue;
        };
        let mut max_sq_dist = 0.0_f64;
        let mut split_index = None;
        for (index, &point) in points.iter().enumerate().take(last).skip(first + 1) {
            let sq_dist = sq_seg_dist(point, a, b);
            if sq_dist > max_sq_dist {
                max_sq_dist = sq_dist;
                split_index = Some(index);
            }
        }
        if let Some(index) = split_index {
            let threshold = max_sq_dist.min(parent_bound);
            if let Some(slot) = thresholds.get_mut(index) {
                *slot = threshold;
            }
            if threshold > 0.0 {
                stack.push((first, index, threshold));
                stack.push((index, last, threshold));
            }
        }
    }
    thresholds
}

/// Retains vertices of `points` whose precomputed importance threshold exceeds `sq_tol`.
#[cfg(test)]
pub(super) fn filter_by_importance(points: &[Point], importance: &[f64], sq_tol: f64) -> Ring {
    let mut out = Ring::new();
    filter_by_importance_points_into(points, importance, sq_tol, &mut out);
    out
}

/// Writes retained `Point` vertices into reusable `out` without per-ring allocation.
pub(super) fn filter_by_importance_points_into(
    points: &[Point],
    importance: &[f64],
    sq_tol: f64,
    out: &mut Ring,
) {
    out.clear();
    if points.len() <= 2 || sq_tol <= 0.0 || importance.len() != points.len() {
        out.extend_from_slice(points);
        return;
    }
    out.reserve(points.len());
    for (&point, &threshold) in points.iter().zip(importance) {
        if threshold > sq_tol {
            out.push(point);
        }
    }
}

/// Writes retained vertices directly as `Coord<f64>` into reusable `out`, skipping `Ring` copies.
pub(super) fn filter_by_importance_into(
    points: &[Point],
    importance: &[f64],
    sq_tol: f64,
    out: &mut Vec<Coord<f64>>,
) {
    out.clear();
    out.reserve(points.len());
    if points.len() <= 2 || sq_tol <= 0.0 || importance.len() != points.len() {
        out.extend(points.iter().map(|p| Coord { x: p[0], y: p[1] }));
        return;
    }
    for (&point, &threshold) in points.iter().zip(importance) {
        if threshold > sq_tol {
            out.push(Coord {
                x: point[0],
                y: point[1],
            });
        }
    }
}

/// Computes precomputed importance weights matching a [`super::Geometry`].
#[derive(Clone, Default)]
pub(super) struct GeometryWeights {
    pub(super) lines: Vec<Vec<f64>>,
    pub(super) polygons: Vec<Vec<Vec<f64>>>,
}

impl GeometryWeights {
    pub(super) fn of(geometry: &Geometry) -> Self {
        Self {
            lines: geometry
                .lines
                .iter()
                .map(|line| importance_thresholds(line))
                .collect(),
            polygons: geometry
                .polygons
                .iter()
                .map(|rings| {
                    rings
                        .iter()
                        .map(|ring| importance_thresholds(ring))
                        .collect()
                })
                .collect(),
        }
    }
}

fn sq_seg_dist(p: Point, a: Point, b: Point) -> f64 {
    let mut x = a[0];
    let mut y = a[1];
    let dx = b[0] - x;
    let dy = b[1] - y;
    if dx != 0.0 || dy != 0.0 {
        let t = ((p[0] - x) * dx + (p[1] - y) * dy) / (dx * dx + dy * dy);
        if t > 1.0 {
            x = b[0];
            y = b[1];
        } else if t > 0.0 {
            x += dx * t;
            y += dy * t;
        }
    }
    let ex = p[0] - x;
    let ey = p[1] - y;
    ex * ex + ey * ey
}

#[cfg(test)]
mod tests {
    use super::{
        filter_by_importance, importance_thresholds, simplify_points, squared_world_tolerance,
    };

    #[test]
    fn importance_thresholds_match_simplify_points_across_zooms() {
        let arc: Vec<[f64; 2]> = (0..=48)
            .map(|i| {
                let t = f64::from(i) / 48.0;
                let x = 0.16 + 0.13 * t;
                let y = 0.38 - 0.03 * (std::f64::consts::PI * t).sin();
                [x, y]
            })
            .collect();
        let thresholds = importance_thresholds(&arc);
        for zoom in 0..=8_u32 {
            let sq_tol = squared_world_tolerance(0.375, zoom);
            assert_eq!(
                filter_by_importance(&arc, &thresholds, sq_tol),
                simplify_points(&arc, sq_tol),
                "mismatch at zoom {zoom}"
            );
        }
    }
}
