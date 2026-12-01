//! Placing stored chart tiles on the map: a grid of exactly projected vertices per tile.
//!
//! Each vertex is a chart pixel mapped through the chart's own inverse projection to longitude
//! and latitude, then to the unit sphere and to Web Mercator. Positions are kept relative to the
//! tile's centre so they stay precise in `f32`; the centre itself is projected in `f64` each frame.

use bytemuck_derive::{Pod, Zeroable};
use maplibre_chartpack::{
    format::{ChartMeta, TileKey},
    projection::normalise_lon,
};

use crate::projection::globe::angular_radians_to_unit_sphere;

/// Grid cells along each edge of a tile mesh.
pub(super) const CELLS: u16 = 16;
/// Web Mercator's latitude limit; flat drawing clamps to it.
const MERCATOR_LIMIT_DEG: f64 = 85.051_128_779_806_59;

/// One mesh vertex.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct Vertex {
    /// Unit-sphere position relative to the tile centre.
    pub(super) sphere: [f32; 3],
    /// Mercator position (`0..1` world units) relative to the tile centre.
    pub(super) mercator: [f32; 2],
    /// Texture coordinate.
    pub(super) uv: [f32; 2],
}

/// A tile's vertices and its centre.
pub(super) struct TileMesh {
    pub(super) vertices: Vec<Vertex>,
    pub(super) sphere_centre: [f64; 3],
    pub(super) mercator_centre: [f64; 2],
}

fn mercator(lon: f64, lat: f64) -> [f64; 2] {
    let lat = lat
        .clamp(-MERCATOR_LIMIT_DEG, MERCATOR_LIMIT_DEG)
        .to_radians();
    [
        (lon + 180.0) / 360.0,
        (1.0 - lat.tan().asinh() / std::f64::consts::PI) / 2.0,
    ]
}

/// Geographic position of a level pixel, longitude unwrapped around the central meridian.
fn lon_lat(chart: &ChartMeta, level: u8, px: f64, py: f64) -> (f64, f64) {
    let scale = f64::from(1u32 << level);
    let x = chart.origin_m[0] + px * scale * chart.pixel_size_m[0];
    let y = chart.origin_m[1] + py * scale * chart.pixel_size_m[1];
    let (lon, lat) = chart.projection.inverse(x, y);
    let centre = chart.projection.central_meridian_deg();
    (centre + normalise_lon(lon - centre), lat)
}

/// Builds the mesh of `key`, covering only the pixels the level actually has.
pub(super) fn build(chart: &ChartMeta, key: TileKey) -> Option<TileMesh> {
    let level = chart.levels.get(usize::from(key.level))?;
    let t = f64::from(chart.tile_size);
    let x0 = f64::from(key.col) * t;
    let y0 = f64::from(key.row) * t;
    let x1 = (x0 + t).min(f64::from(level.width));
    let y1 = (y0 + t).min(f64::from(level.height));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let n = usize::from(CELLS);
    let mut points = Vec::with_capacity((n + 1) * (n + 1));
    for j in 0..=n {
        for i in 0..=n {
            let px = x0 + (x1 - x0) * i as f64 / n as f64;
            let py = y0 + (y1 - y0) * j as f64 / n as f64;
            let (lon, lat) = lon_lat(chart, key.level, px, py);
            let sphere = angular_radians_to_unit_sphere(lon.to_radians(), lat.to_radians());
            points.push((
                [sphere.x, sphere.y, sphere.z],
                mercator(lon, lat),
                [(px - x0) / t, (py - y0) / t],
            ));
        }
    }
    let (sphere_centre, mercator_centre, _) = *points.get(points.len() / 2)?;
    let vertices = points
        .iter()
        .map(|(s, m, uv)| Vertex {
            sphere: [
                (s[0] - sphere_centre[0]) as f32,
                (s[1] - sphere_centre[1]) as f32,
                (s[2] - sphere_centre[2]) as f32,
            ],
            mercator: [
                (m[0] - mercator_centre[0]) as f32,
                (m[1] - mercator_centre[1]) as f32,
            ],
            uv: [uv[0] as f32, uv[1] as f32],
        })
        .collect();
    Some(TileMesh {
        vertices,
        sphere_centre,
        mercator_centre,
    })
}

/// Triangle indices shared by every tile mesh.
pub(super) fn indices() -> Vec<u16> {
    let row = CELLS + 1;
    let mut out = Vec::with_capacity(usize::from(CELLS) * usize::from(CELLS) * 6);
    for j in 0..CELLS {
        for i in 0..CELLS {
            let a = j * row + i;
            out.extend_from_slice(&[a, a + 1, a + row, a + 1, a + row + 1, a + row]);
        }
    }
    out
}
