//! Resampling native chart tiles into Web Mercator raster tiles.
//!
//! Rendering one output tile is two steps. [`plan`] maps a sparse grid of output points through
//! each overlapping chart's projection, picks the pyramid level whose pixels best match the output
//! scale and lists the stored tiles that cover the footprint. [`render`] then fills every output
//! pixel by interpolating that grid and sampling the chart bilinearly, treating the transparent
//! index as empty so collars never cover neighbouring charts. Exact projection math runs only at
//! grid points; between them the mapping is smooth enough that bilinear interpolation stays far
//! below a tenth of a source pixel.

use std::{collections::HashMap, sync::Arc};

use crate::format::{ChartMeta, PackMetadata, TileKey};

mod sample;

/// Grid cells along one edge of an output tile.
const GRID: usize = 16;

/// The Web Mercator tile to produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputTile {
    /// Zoom.
    pub z: u8,
    /// Column.
    pub x: u32,
    /// Row.
    pub y: u32,
    /// Edge length in pixels.
    pub size: u32,
}

impl OutputTile {
    /// Longitude/latitude in degrees of a point given in output-pixel units.
    fn lon_lat(&self, px: f64, py: f64) -> (f64, f64) {
        let n = f64::from(1u32 << self.z.min(31));
        let size = f64::from(self.size);
        let gx = (f64::from(self.x) + px / size) / n;
        let gy = (f64::from(self.y) + py / size) / n;
        let lat = (std::f64::consts::PI * (1.0 - 2.0 * gy)).sinh().atan();
        (gx * 360.0 - 180.0, lat.to_degrees())
    }

    /// `[west, south, east, north]` in degrees.
    fn bounds(&self) -> [f64; 4] {
        let size = f64::from(self.size);
        let (w, n) = self.lon_lat(0.0, 0.0);
        let (e, s) = self.lon_lat(size, size);
        [w, s, e, n]
    }
}

/// How one chart contributes to an output tile.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartPlan {
    /// Chart index.
    pub chart: u32,
    /// Pyramid level to sample.
    pub level: u8,
    /// Source pixel coordinates at `level` for each grid point, row-major, `(GRID+1)²` points.
    grid: Vec<[f64; 2]>,
    /// First tile column and row of the footprint.
    origin: [u32; 2],
    /// Footprint size in tiles.
    span: [u32; 2],
}

impl ChartPlan {
    /// The stored tiles this plan samples.
    pub fn tiles(&self) -> impl Iterator<Item = TileKey> + '_ {
        let [c0, r0] = self.origin;
        let [cols, rows] = self.span;
        (r0..r0 + rows).flat_map(move |row| {
            (c0..c0 + cols).map(move |col| TileKey {
                chart: self.chart,
                level: self.level,
                col,
                row,
            })
        })
    }
}

fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    [-360.0, 0.0, 360.0]
        .iter()
        .any(|shift| a[0] + shift < b[2] && b[0] < a[2] + shift && a[1] < b[3] && b[1] < a[3])
}

/// Grid points of `tile` in level-0 pixel coordinates of `chart`.
fn project_grid(chart: &ChartMeta, tile: &OutputTile) -> Vec<[f64; 2]> {
    let step = f64::from(tile.size) / GRID as f64;
    let mut grid = Vec::with_capacity((GRID + 1) * (GRID + 1));
    for gy in 0..=GRID {
        for gx in 0..=GRID {
            let (lon, lat) = tile.lon_lat(gx as f64 * step, gy as f64 * step);
            let (x, y) = chart.projection.forward(lon, lat);
            grid.push([
                (x - chart.origin_m[0]) / chart.pixel_size_m[0],
                (y - chart.origin_m[1]) / chart.pixel_size_m[1],
            ]);
        }
    }
    grid
}

/// Coarsest level whose pixels are still no larger than an output pixel.
fn choose_level(chart: &ChartMeta, grid: &[[f64; 2]], tile_size: u32) -> u8 {
    let centre = GRID / 2 * (GRID + 1) + GRID / 2;
    let (Some(a), Some(b), Some(c)) = (
        grid.get(centre),
        grid.get(centre + 1),
        grid.get(centre + GRID + 1),
    ) else {
        return 0;
    };
    let step = f64::from(tile_size) / GRID as f64;
    let du = (b[0] - a[0]).hypot(b[1] - a[1]) / step;
    let dv = (c[0] - a[0]).hypot(c[1] - a[1]) / step;
    let source_per_output = du.max(dv);
    let max_level = chart.levels.len().saturating_sub(1);
    let level = if source_per_output >= 2.0 {
        source_per_output.log2().floor() as usize
    } else {
        0
    };
    u8::try_from(level.min(max_level)).unwrap_or(0)
}

/// Output edge length that carries all the detail the charts under `tile` hold: the finest
/// source density over its footprint, rounded up to a power of two in `[min, tile.size]`.
/// Rendering more pixels than the source has only repeats the GPU's own magnification.
pub fn useful_size(meta: &PackMetadata, tile: &OutputTile, min: u32) -> u32 {
    let mut finest = 0f64;
    for (index, chart) in meta.charts.iter().enumerate() {
        if !overlaps(chart.bounds_deg, tile.bounds()) || u32::try_from(index).is_err() {
            continue;
        }
        let grid = project_grid(chart, tile);
        let centre = GRID / 2 * (GRID + 1) + GRID / 2;
        if let (Some(a), Some(b)) = (grid.get(centre), grid.get(centre + 1)) {
            let step = f64::from(tile.size) / GRID as f64;
            finest = finest.max((b[0] - a[0]).hypot(b[1] - a[1]) / step);
        }
    }
    let needed = (finest * f64::from(tile.size)).ceil().max(1.0) as u32;
    needed
        .next_power_of_two()
        .clamp(min.min(tile.size), tile.size)
}

/// Lists, per overlapping chart, the level and stored tiles needed to render `tile`.
pub fn plan(meta: &PackMetadata, tile: &OutputTile) -> Vec<ChartPlan> {
    let bounds = tile.bounds();
    let mut plans = Vec::new();
    for (index, chart) in meta.charts.iter().enumerate() {
        if !overlaps(chart.bounds_deg, bounds) {
            continue;
        }
        let Ok(chart_index) = u32::try_from(index) else {
            continue;
        };
        let mut grid = project_grid(chart, tile);
        let level = choose_level(chart, &grid, tile.size);
        let Some(level_meta) = chart.levels.get(usize::from(level)) else {
            continue;
        };
        let scale = f64::from(1u32 << level);
        for point in &mut grid {
            point[0] /= scale;
            point[1] /= scale;
        }
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &grid {
            for ((l, h), v) in lo.iter_mut().zip(hi.iter_mut()).zip(p) {
                *l = l.min(v - 1.0);
                *h = h.max(v + 1.0);
            }
        }
        let extent = [f64::from(level_meta.width), f64::from(level_meta.height)];
        if hi[0] < 0.0 || hi[1] < 0.0 || lo[0] > extent[0] || lo[1] > extent[1] {
            continue;
        }
        let t = f64::from(chart.tile_size);
        let first = |v: f64| (v.max(0.0) / t).floor() as u32;
        let last = |v: f64, count: u32| ((v / t).floor() as u32).min(count.saturating_sub(1));
        let origin = [first(lo[0]), first(lo[1])];
        let end = [last(hi[0], level_meta.cols), last(hi[1], level_meta.rows)];
        plans.push(ChartPlan {
            chart: chart_index,
            level,
            grid,
            origin,
            span: [
                end[0].saturating_sub(origin[0]) + 1,
                end[1].saturating_sub(origin[1]) + 1,
            ],
        });
    }
    plans
}

/// Decoded palette indices of stored tiles, keyed by tile.
pub type DecodedTiles = HashMap<TileKey, Arc<[u8]>>;

/// Renders `tile` as straight-alpha RGBA8, or `None` when no chart covers any pixel.
pub fn render(
    meta: &PackMetadata,
    tile: &OutputTile,
    plans: &[ChartPlan],
    tiles: &DecodedTiles,
) -> Option<Vec<u8>> {
    let size = tile.size as usize;
    let mut out = vec![0u8; size * size * 4];
    let mut any = false;
    for plan in plans {
        let Some(chart) = meta.charts.get(plan.chart as usize) else {
            continue;
        };
        let Some(level) = chart.levels.get(usize::from(plan.level)) else {
            continue;
        };
        let window = sample::Window::assemble(chart, level, plan, tiles);
        let pm = sample::premultiplied(&chart.colours());
        any |= sample::composite(&window, &pm, &plan.grid, size, GRID, &mut out);
    }
    any.then(|| {
        sample::unpremultiply(&mut out);
        sample::bleed_edges(&mut out, size);
        out
    })
}

#[cfg(all(test, feature = "encode"))]
mod tests;
