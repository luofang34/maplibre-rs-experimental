//! Cutting rings and lines down to a rectangle, as GL JS's `geojson-vt` cuts a GeoJSON feature
//! for each tile it reaches: one axis at a time, each ring on its own.
//!
//! A cut ring follows the rectangle's edges where it left it, so a ring that encloses the whole
//! rectangle becomes the rectangle itself.

use std::ops::Range;

use geo_types::{Coord, Rect};

/// One side of the clipping rectangle: the axis it bounds and the range kept on it.
#[derive(Clone, Copy)]
struct Slab {
    axis: usize,
    min: f64,
    max: f64,
}

impl Slab {
    #[inline]
    fn of(coord: Coord<f64>, axis: usize) -> f64 {
        if axis == 0 {
            coord.x
        } else {
            coord.y
        }
    }

    /// Where the segment `a`–`b` crosses `at` on this slab's axis.
    #[inline]
    fn crossing(&self, a: Coord<f64>, b: Coord<f64>, at: f64) -> Coord<f64> {
        let (from, to) = (Self::of(a, self.axis), Self::of(b, self.axis));
        let t = (at - from) / (to - from);
        let point = Coord {
            x: a.x + (b.x - a.x) * t,
            y: a.y + (b.y - a.y) * t,
        };
        if self.axis == 0 {
            Coord { x: at, ..point }
        } else {
            Coord { y: at, ..point }
        }
    }

    /// Up to two slab edge crossings ordered from `from` toward `to` without heap allocation.
    #[inline]
    fn edge_crossings(&self, from: f64, to: f64) -> ([f64; 2], usize) {
        let (first, second) = if from > to {
            (self.max, self.min)
        } else {
            (self.min, self.max)
        };
        let hit_first = (from - first) * (to - first) < 0.0;
        let hit_second = (from - second) * (to - second) < 0.0;
        match (hit_first, hit_second) {
            (true, true) => ([first, second], 2),
            (true, false) => ([first, 0.0], 1),
            (false, true) => ([second, 0.0], 1),
            (false, false) => ([0.0, 0.0], 0),
        }
    }

    /// A closed ring cut to the slab, writing directly into `out`.
    fn ring_into(&self, ring: &[Coord<f64>], out: &mut Vec<Coord<f64>>) {
        out.clear();
        out.reserve(ring.len());
        let inside = |value: f64| (self.min..=self.max).contains(&value);
        for pair in ring.windows(2) {
            let &[a, b] = pair else {
                continue;
            };
            let (from, to) = (Self::of(a, self.axis), Self::of(b, self.axis));
            if inside(from) {
                out.push(a);
            }
            let (crossings, count) = self.edge_crossings(from, to);
            for &edge in crossings.iter().take(count) {
                out.push(self.crossing(a, b, edge));
            }
        }
        if let Some(&first) = out.first() {
            out.push(first);
        }
    }

    /// Appends runs of `line` inside this slab into flat coordinate and range pools.
    fn line_flat(
        &self,
        line: &[Coord<f64>],
        out_coords: &mut Vec<Coord<f64>>,
        out_ranges: &mut Vec<Range<usize>>,
    ) {
        let inside =
            |coord: Coord<f64>| (self.min..=self.max).contains(&Self::of(coord, self.axis));
        let mut run_start = out_coords.len();
        for (index, &point) in line.iter().enumerate() {
            if let Some(&a) = index.checked_sub(1).and_then(|prev| line.get(prev)) {
                let (from, to) = (Self::of(a, self.axis), Self::of(point, self.axis));
                let (crossings, count) = self.edge_crossings(from, to);
                for &edge in crossings.iter().take(count) {
                    let crossing = self.crossing(a, point, edge);
                    if out_coords.len() == run_start {
                        out_coords.push(crossing);
                    } else {
                        out_coords.push(crossing);
                        if out_coords.len() - run_start >= 2 {
                            out_ranges.push(run_start..out_coords.len());
                        } else {
                            out_coords.truncate(run_start);
                        }
                        run_start = out_coords.len();
                    }
                }
            }
            if inside(point) {
                out_coords.push(point);
            }
        }
        if out_coords.len() - run_start >= 2 {
            out_ranges.push(run_start..out_coords.len());
        } else {
            out_coords.truncate(run_start);
        }
    }
}

/// Reusable ping-pong flat buffers for zero-allocation multi-slab polyline clipping.
#[derive(Default)]
pub(crate) struct LineClipScratch {
    coords_a: Vec<Coord<f64>>,
    ranges_a: Vec<Range<usize>>,
    coords_b: Vec<Coord<f64>>,
    ranges_b: Vec<Range<usize>>,
}

impl LineClipScratch {
    /// Iterates clipped line runs produced by the most recent [`line_within_into`] call.
    pub(crate) fn runs(&self) -> impl Iterator<Item = &[Coord<f64>]> {
        self.ranges_a
            .iter()
            .filter_map(|range| self.coords_a.get(range.clone()))
    }
}

#[inline]
fn slabs(area: Rect<f64>) -> [Slab; 2] {
    let (min, max) = (area.min(), area.max());
    [
        Slab {
            axis: 0,
            min: min.x,
            max: max.x,
        },
        Slab {
            axis: 1,
            min: min.y,
            max: max.y,
        },
    ]
}

#[inline]
fn rect_contains(area: Rect<f64>, coord: Coord<f64>) -> bool {
    let (min, max) = (area.min(), area.max());
    (min.x..=max.x).contains(&coord.x) && (min.y..=max.y).contains(&coord.y)
}

/// Clips closed `ring` to `area` using reusable `scratch` and writes the closed result into `out`.
pub(crate) fn ring_within_into(
    ring: &[Coord<f64>],
    area: Rect<f64>,
    scratch: &mut Vec<Coord<f64>>,
    out: &mut Vec<Coord<f64>>,
) {
    out.clear();
    if ring.len() < 4 {
        return;
    }
    if ring.first() == ring.last() && ring.iter().all(|&coord| rect_contains(area, coord)) {
        out.extend_from_slice(ring);
        return;
    }
    let [across, down] = slabs(area);
    across.ring_into(ring, scratch);
    if scratch.len() < 4 {
        return;
    }
    down.ring_into(scratch, out);
}

/// Clips `line` to `area` into reusable ping-pong `scratch`; read surviving runs via [`LineClipScratch::runs`].
pub(crate) fn line_within_into(
    line: &[Coord<f64>],
    area: Rect<f64>,
    scratch: &mut LineClipScratch,
) {
    scratch.coords_a.clear();
    scratch.ranges_a.clear();
    scratch.coords_b.clear();
    scratch.ranges_b.clear();
    if line.len() < 2 {
        return;
    }
    if line.iter().all(|&coord| rect_contains(area, coord)) {
        scratch.coords_a.extend_from_slice(line);
        scratch.ranges_a.push(0..line.len());
        return;
    }
    let [across, down] = slabs(area);
    across.line_flat(line, &mut scratch.coords_b, &mut scratch.ranges_b);
    for range in &scratch.ranges_b {
        if let Some(run) = scratch.coords_b.get(range.clone()) {
            down.line_flat(run, &mut scratch.coords_a, &mut scratch.ranges_a);
        }
    }
}

/// The closed ring `ring` cut to `area`, closed again; fewer than four points when nothing of
/// it encloses any of `area`.
#[cfg(test)]
pub(crate) fn ring_within(ring: &[Coord<f64>], area: Rect<f64>) -> Vec<Coord<f64>> {
    let mut scratch = Vec::new();
    let mut out = Vec::new();
    ring_within_into(ring, area, &mut scratch, &mut out);
    out
}

/// The runs of `line` within `area`, each at least two points long.
#[cfg(test)]
pub(crate) fn line_within(line: Vec<Coord<f64>>, area: Rect<f64>) -> Vec<Vec<Coord<f64>>> {
    let mut scratch = LineClipScratch::default();
    line_within_into(&line, area, &mut scratch);
    scratch.runs().map(<[Coord<f64>]>::to_vec).collect()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod scratch_tests {
    use super::*;

    fn pt(x: f64, y: f64) -> Coord<f64> {
        Coord { x, y }
    }

    fn ref_ring(ring: &[Coord<f64>], area: Rect<f64>) -> Vec<Coord<f64>> {
        let mut cur = ring.to_vec();
        for slab in slabs(area) {
            let mut next = Vec::with_capacity(cur.len());
            for pair in cur.windows(2) {
                let &[a, b] = pair else { continue };
                let (from, to) = (Slab::of(a, slab.axis), Slab::of(b, slab.axis));
                if (slab.min..=slab.max).contains(&from) {
                    next.push(a);
                }
                let mut crossings: Vec<f64> = [slab.min, slab.max]
                    .into_iter()
                    .filter(|edge| (from - edge) * (to - edge) < 0.0)
                    .collect();
                if from > to {
                    crossings.reverse();
                }
                next.extend(crossings.into_iter().map(|edge| slab.crossing(a, b, edge)));
            }
            if let Some(&first) = next.first() {
                next.push(first);
            }
            cur = next;
        }
        cur
    }

    #[test]
    fn stack_edge_crossings_and_scratch_match_reference() {
        let area = Rect::new(pt(0.0, 0.0), pt(10.0, 10.0));
        let rings = [
            vec![
                pt(1.0, 1.0),
                pt(8.0, 1.0),
                pt(8.0, 8.0),
                pt(1.0, 8.0),
                pt(1.0, 1.0),
            ],
            vec![pt(-5.0, 2.0), pt(15.0, 2.0), pt(5.0, 12.0), pt(-5.0, 2.0)],
            vec![
                pt(20.0, 20.0),
                pt(30.0, 20.0),
                pt(30.0, 30.0),
                pt(20.0, 20.0),
            ],
        ];
        let mut scratch = Vec::new();
        let mut out = Vec::new();
        for ring in &rings {
            ring_within_into(ring, area, &mut scratch, &mut out);
            let expected = ref_ring(ring, area);
            if expected.len() < 4 {
                assert!(out.len() < 4);
            } else {
                assert_eq!(out, expected);
            }
        }
        let line = vec![pt(-5.0, 5.0), pt(15.0, 5.0), pt(15.0, 8.0), pt(-5.0, 8.0)];
        let mut line_scratch = LineClipScratch::default();
        line_within_into(&line, area, &mut line_scratch);
        let collected: Vec<Vec<Coord<f64>>> = line_scratch.runs().map(<[_]>::to_vec).collect();
        assert_eq!(
            collected,
            vec![
                vec![pt(0.0, 5.0), pt(10.0, 5.0)],
                vec![pt(10.0, 8.0), pt(0.0, 8.0)]
            ]
        );
    }
}
