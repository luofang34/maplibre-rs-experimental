//! Compact tile-local 3D elevated polyline stored inside [`ExactGeometry::LineString3d`].

use geo::{MapCoords, Rect};
use geo_types::{Coord, LineString, Point};
use rstar::AABB;

use super::{ExactGeometry, FeatureMeta, IndexedGeometry};
use crate::util::math::bounds_from_points;

/// Wire tag for an absolute-height 3D line (`z = 0` is mean sea level).
pub(super) const KIND_LINE3D_ABSOLUTE: u8 = 5;
/// Wire tag for a ground-relative 3D line (`z = 0` is sampled terrain height).
pub(super) const KIND_LINE3D_GROUND: u8 = 6;

/// Tile-local polyline with parallel per-vertex elevations in metres.
#[derive(Debug, Clone)]
pub struct IndexedLine3d {
    /// Tile-local `(x, y)` coordinates on the 4096 grid.
    pub coords: LineString<f64>,
    /// Per-vertex heights in metres (`heights.len() == coords.0.len()`).
    pub heights: Box<[f32]>,
    /// Whether `heights` are offsets above local terrain (`true`) or absolute metres (`false`).
    pub ground_relative: bool,
}

impl IndexedLine3d {
    /// Creates a validated 3D polyline when coordinate and height lengths match and stay finite.
    pub fn new(
        coords: LineString<f64>,
        heights: Box<[f32]>,
        ground_relative: bool,
    ) -> Option<Self> {
        if coords.0.len() < 2
            || coords.0.len() != heights.len()
            || !heights.iter().all(|z| z.is_finite())
        {
            return None;
        }
        Some(Self {
            coords,
            heights,
            ground_relative,
        })
    }

    /// Approximate heap bytes occupied by coordinates and heights.
    #[inline]
    pub fn geometry_bytes(&self) -> usize {
        self.coords.0.len() * (std::mem::size_of::<Coord<f64>>() + std::mem::size_of::<f32>())
    }

    /// Rescales horizontal `(x, y)` coordinates into a descendant tile while preserving heights.
    pub fn rescaled(&self, scale: f64, offset: [f64; 2]) -> Self {
        let coords = self.coords.map_coords(|c| Coord {
            x: c.x * scale - offset[0],
            y: c.y * scale - offset[1],
        });
        Self {
            coords,
            heights: self.heights.clone(),
            ground_relative: self.ground_relative,
        }
    }

    /// Clips this 3D polyline to `area`, interpolating Z linearly at boundary intersections and
    /// preserving vertical climbs where `(x, y)` matches and `z` differs.
    pub fn clipped_runs(&self, area: Rect<f64>) -> Vec<Self> {
        let (min, max) = (area.min(), area.max());
        let bounds = [min.x, min.y, max.x, max.y];
        let mut out = Vec::new();
        let mut current: Option<(Vec<Coord<f64>>, Vec<f32>, bool)> = None;
        let pts = &self.coords.0;
        let zs = &self.heights;
        for i in 0..pts.len().saturating_sub(1) {
            let (Some(&a), Some(&b), Some(&za), Some(&zb)) =
                (pts.get(i), pts.get(i + 1), zs.get(i), zs.get(i + 1))
            else {
                break;
            };
            let Some((t0, t1)) = clip_segment_2d([a.x, a.y], [b.x, b.y], bounds) else {
                flush_run(&mut out, &mut current, self.ground_relative);
                continue;
            };
            let p0 = Coord {
                x: a.x + t0 * (b.x - a.x),
                y: a.y + t0 * (b.y - a.y),
            };
            let p1 = Coord {
                x: a.x + t1 * (b.x - a.x),
                y: a.y + t1 * (b.y - a.y),
            };
            let z0 = za + (t0 as f32) * (zb - za);
            let z1 = za + (t1 as f32) * (zb - za);
            if let Some((run_pts, run_zs, prev_unclipped)) = current.as_mut()
                && *prev_unclipped
                && t0 == 0.0
            {
                run_pts.push(p1);
                run_zs.push(z1);
                *prev_unclipped = t1 == 1.0;
                continue;
            }
            flush_run(&mut out, &mut current, self.ground_relative);
            current = Some((vec![p0, p1], vec![z0, z1], t1 == 1.0));
        }
        flush_run(&mut out, &mut current, self.ground_relative);
        out
    }
}

type RunAccum = (Vec<Coord<f64>>, Vec<f32>, bool);

fn flush_run(out: &mut Vec<IndexedLine3d>, current: &mut Option<RunAccum>, ground_relative: bool) {
    if let Some((pts, zs, _)) = current.take()
        && let Some(line) =
            IndexedLine3d::new(LineString::new(pts), zs.into_boxed_slice(), ground_relative)
    {
        out.push(line);
    }
}

fn clip_segment_2d(
    a: [f64; 2],
    b: [f64; 2],
    [west, north, east, south]: [f64; 4],
) -> Option<(f64, f64)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, a[0] - west),
        (dx, east - a[0]),
        (-dy, a[1] - north),
        (dy, south - a[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let r = q / p;
        if p < 0.0 {
            if r > t1 {
                return None;
            }
            t0 = t0.max(r);
        } else {
            if r < t0 {
                return None;
            }
            t1 = t1.min(r);
        }
    }
    Some((t0, t1))
}

impl IndexedGeometry<f64> {
    /// Builds an indexed 3D line part when its vertices have finite, non-empty bounds.
    pub fn from_linestring_3d(line: IndexedLine3d, meta: FeatureMeta) -> Option<Self> {
        let (min, max) = bounds_from_points(line.coords.points())?;
        Some(Self {
            exact: ExactGeometry::LineString3d(line),
            bounds: AABB::from_corners(Point::from(min), Point::from(max)),
            properties: meta.properties,
            source_layer: meta.source_layer,
            id: meta.id,
            feature_index: meta.feature_index,
        })
    }
}

pub(super) fn push_line3d_wire(
    line: &IndexedLine3d,
    xy: &mut Vec<f64>,
    ring_ends: &mut Vec<u32>,
) -> (u8, u32, u32) {
    for coord in &line.coords.0 {
        xy.push(coord.x);
        xy.push(coord.y);
    }
    for &z in &line.heights {
        ring_ends.push(z.to_bits());
    }
    let kind = if line.ground_relative {
        KIND_LINE3D_GROUND
    } else {
        KIND_LINE3D_ABSOLUTE
    };
    let count = line.coords.0.len() as u32;
    (kind, count, count)
}

pub(super) fn decode_line3d_wire(
    xy: &[f64],
    ring_ends: &[u32],
    (coord_start, coord_count): (usize, usize),
    (ring_start, ring_count): (usize, usize),
    ground_relative: bool,
    meta: FeatureMeta,
) -> Option<IndexedGeometry<f64>> {
    if coord_count < 2 || coord_count != ring_count {
        return None;
    }
    let xy_start = coord_start.checked_mul(2)?;
    let xy_end = coord_start.checked_add(coord_count)?.checked_mul(2)?;
    let pairs = xy.get(xy_start..xy_end)?;
    let z_end = ring_start.checked_add(ring_count)?;
    let z_bits = ring_ends.get(ring_start..z_end)?;
    let coords = pairs
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[x, y]| Coord { x, y })
        .collect();
    let heights: Vec<f32> = z_bits.iter().map(|&b| f32::from_bits(b)).collect();
    let line = IndexedLine3d::new(
        LineString::new(coords),
        heights.into_boxed_slice(),
        ground_relative,
    )?;
    IndexedGeometry::from_linestring_3d(line, meta)
}
