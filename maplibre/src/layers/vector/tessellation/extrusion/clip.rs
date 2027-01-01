//! Ring extraction, hole classification and tile-box clipping for extruded polygons.

use lyon::path::{Event, Path};

use crate::coords::EXTENT;

pub(super) type Ring = Vec<[f32; 2]>;

pub(super) fn rings(path: &Path) -> Vec<Ring> {
    let mut rings = Vec::new();
    let mut current = Ring::new();
    for event in path.iter() {
        match event {
            Event::Begin { at } => current = vec![at.to_array()],
            Event::Line { to, .. } => current.push(to.to_array()),
            Event::End { .. } => rings.push(std::mem::take(&mut current)),
            Event::Quadratic { to, .. } | Event::Cubic { to, .. } => current.push(to.to_array()),
        }
    }
    rings
}

/// The sum of `(x2 - x1) * (y1 + y2)` over the ring's edges, as geojson-vt measures the winding.
pub(super) fn trapezoid_area(ring: &Ring) -> f32 {
    ring.iter()
        .zip(ring.iter().cycle().skip(1))
        .map(|(a, b)| (b[0] - a[0]) * (a[1] + b[1]))
        .sum()
}

/// Twice the signed area in the raw coordinates; the sign tells which side the inside is on.
pub(super) fn signed_area(ring: &Ring) -> f32 {
    ring.iter()
        .zip(ring.iter().cycle().skip(1))
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum()
}

fn contains(ring: &Ring, [x, y]: [f32; 2]) -> bool {
    let mut inside = false;
    for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
    }
    inside
}

/// A ring inside an odd number of others is a hole.
pub(super) fn is_hole(index: usize, rings: &[Ring]) -> bool {
    if rings.len() <= 1 {
        return false;
    }
    let Some(&point) = rings.get(index).and_then(|ring| ring.first()) else {
        return false;
    };
    rings
        .iter()
        .enumerate()
        .filter(|(other, ring)| *other != index && contains(ring, point))
        .count()
        % 2
        == 1
}

/// Walls along a tile's clipped edge would show a seam between tiles. When `include_tile_boundary`
/// is true (polygons clipped tightly to `[0, EXTENT]` for translucent volumes), edges lying right
/// on `0` or `EXTENT` are also omitted so adjacent tiles share no internal vertical curtain.
pub(super) fn on_clipped_edge(a: [f32; 2], b: [f32; 2], include_tile_boundary: bool) -> bool {
    let extent = EXTENT as f32;
    if include_tile_boundary {
        (a[0] == b[0] && (a[0] <= 0.0 || a[0] >= extent))
            || (a[1] == b[1] && (a[1] <= 0.0 || a[1] >= extent))
    } else {
        (a[0] == b[0] && (a[0] < 0.0 || a[0] > extent))
            || (a[1] == b[1] && (a[1] < 0.0 || a[1] > extent))
    }
}

fn axis_coord(point: &[f32; 2], axis: usize) -> f32 {
    if axis == 0 {
        point[0]
    } else {
        point[1]
    }
}

fn set_axis_coord(point: &mut [f32; 2], axis: usize, value: f32) {
    if axis == 0 {
        point[0] = value;
    } else {
        point[1] = value;
    }
}

fn clip_edge(src: &Ring, dst: &mut Ring, axis: usize, keep_above: bool, bound: f32) {
    dst.clear();
    if src.is_empty() {
        return;
    }
    let inside = |point: &[f32; 2]| {
        if keep_above {
            axis_coord(point, axis) >= bound
        } else {
            axis_coord(point, axis) <= bound
        }
    };
    let next_points = src.iter().skip(1).chain(src.first());
    for (a, b) in src.iter().zip(next_points) {
        let a_in = inside(a);
        if a_in {
            dst.push(*a);
        }
        if a_in != inside(b) {
            let va = axis_coord(a, axis);
            let vb = axis_coord(b, axis);
            let t = (bound - va) / (vb - va);
            let mut crossing = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
            set_axis_coord(&mut crossing, axis, bound);
            dst.push(crossing);
        }
    }
}

/// Clips `ring` to `[low, high]` on both axes via ping-pong scratch buffers; output lands in `scratch_a`.
fn clip_ring_into(
    ring: &Ring,
    (low, high): (f32, f32),
    scratch_a: &mut Ring,
    scratch_b: &mut Ring,
) {
    scratch_a.clear();
    if ring.is_empty() {
        return;
    }
    if ring
        .iter()
        .all(|p| p[0] >= low && p[0] <= high && p[1] >= low && p[1] <= high)
    {
        scratch_a.extend_from_slice(ring);
        return;
    }
    clip_edge(ring, scratch_b, 0, true, low);
    if scratch_b.is_empty() {
        return;
    }
    clip_edge(scratch_b, scratch_a, 0, false, high);
    if scratch_a.is_empty() {
        return;
    }
    clip_edge(scratch_a, scratch_b, 1, true, low);
    if scratch_b.is_empty() {
        scratch_a.clear();
        return;
    }
    clip_edge(scratch_b, scratch_a, 1, false, high);
}

/// `path` with each ring clipped to `buffer` tile units past the tile and wound the way a
/// GeoJSON source winds them, outer rings counterclockwise on the map and holes the other way;
/// a ring left with no area is dropped. The wall distance of a pattern runs along that winding.
pub(in crate::layers::vector::tessellation) fn clipped(path: &Path, buffer: f32) -> Path {
    let bounds = (-buffer, EXTENT as f32 + buffer);
    let mut scratch_a = Ring::new();
    let mut scratch_b = Ring::new();
    let mut out = Vec::new();
    for ring in rings(path) {
        clip_ring_into(&ring, bounds, &mut scratch_a, &mut scratch_b);
        if scratch_a.len() >= 3 && signed_area(&scratch_a) != 0.0 {
            out.push(scratch_a.clone());
        }
    }
    build_wound_rings(&out)
}

/// Normalizes ring winding without clipping so outer walls and hole walls wind consistently for
/// back/front face culling.
pub(super) fn normalized_rings(rings: &[Ring]) -> Vec<Ring> {
    rings
        .iter()
        .enumerate()
        .filter(|(_, ring)| ring.len() >= 3 && signed_area(ring) != 0.0)
        .map(|(index, ring)| {
            let mut ring = ring.clone();
            if (trapezoid_area(&ring) > 0.0) != is_hole(index, rings)
                && let Some(tail) = ring.get_mut(1..)
            {
                tail.reverse();
            }
            ring
        })
        .collect()
}

fn build_wound_rings(rings: &[Ring]) -> Path {
    let mut builder = Path::builder();
    for ring in normalized_rings(rings) {
        let Some((&first, rest)) = ring.split_first() else {
            continue;
        };
        builder.begin(lyon::math::point(first[0], first[1]));
        for point in rest {
            builder.line_to(lyon::math::point(point[0], point[1]));
        }
        builder.end(true);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ref_clip_ring(ring: &Ring, (low, high): (f32, f32)) -> Ring {
        let mut clipped = ring.clone();
        for axis in 0..2 {
            for keep_above in [true, false] {
                let bound = if keep_above { low } else { high };
                let inside = |point: &[f32; 2]| {
                    if keep_above {
                        axis_coord(point, axis) >= bound
                    } else {
                        axis_coord(point, axis) <= bound
                    }
                };
                let mut next = Ring::new();
                for (a, b) in clipped.iter().zip(clipped.iter().cycle().skip(1)) {
                    if inside(a) {
                        next.push(*a);
                    }
                    if inside(a) != inside(b) {
                        let (va, vb) = (axis_coord(a, axis), axis_coord(b, axis));
                        let t = (bound - va) / (vb - va);
                        let mut crossing = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
                        set_axis_coord(&mut crossing, axis, bound);
                        next.push(crossing);
                    }
                }
                clipped = next;
            }
        }
        clipped
    }

    #[test]
    fn ping_pong_clip_ring_matches_reference() {
        let bounds = (-64.0, EXTENT as f32 + 64.0);
        let samples = [
            vec![[10.0, 10.0], [100.0, 10.0], [100.0, 100.0], [10.0, 100.0]],
            vec![
                [-200.0, -200.0],
                [5000.0, -200.0],
                [5000.0, 5000.0],
                [-200.0, 5000.0],
            ],
            vec![
                [-100.0, 500.0],
                [200.0, 500.0],
                [200.0, 900.0],
                [-100.0, 900.0],
            ],
            vec![[-500.0, -500.0], [-200.0, -500.0], [-200.0, -200.0]],
        ];
        let mut scratch_a = Ring::new();
        let mut scratch_b = Ring::new();
        for ring in &samples {
            clip_ring_into(ring, bounds, &mut scratch_a, &mut scratch_b);
            assert_eq!(scratch_a, ref_clip_ring(ring, bounds));
        }
    }
}
