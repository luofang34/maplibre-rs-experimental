//! Choosing which stored tiles, at which pyramid level, cover the view.
//!
//! The view is approximated by a geographic cap around the centre, sized from the zoom, the
//! viewport and the pitch. For each chart that the cap touches, the level is the coarsest whose
//! pixels are no larger than a screen pixel, and the tile range comes from projecting a lattice
//! over the cap into the chart's own grid, so tiles are chosen without walking the pyramid.

use maplibre_chartpack::format::{ChartMeta, PackMetadata, TileKey};

/// Upper bound on tiles drawn per chart; past it the chart steps to a coarser level.
const MAX_TILES_PER_CHART: usize = 64;
const EARTH_RADIUS_M: f64 = 6_378_137.0;
/// Lattice points per side when projecting the cap into a chart.
const LATTICE: usize = 7;

/// The part of the view that decides tile choice.
#[derive(Clone, Copy, Debug)]
pub(super) struct ViewEstimate {
    /// Ground metres per physical screen pixel at the centre.
    pub(super) metres_per_pixel: f64,
    /// `[west, south, east, north]` of the visible cap in degrees; west may be below -180.
    pub(super) bounds: [f64; 4],
}

impl ViewEstimate {
    /// Estimates the view from the centre, zoom, viewport, pitch and physical pixels per world
    /// pixel (the factor between the 512-pixel world and the framebuffer).
    pub(super) fn new(
        centre: (f64, f64),
        zoom: f64,
        viewport: [u32; 2],
        pitch_deg: f64,
        screen_per_world: f64,
    ) -> Self {
        let (lat, lon) = centre;
        let world_size = 512.0 * zoom.exp2();
        let world_metres = 2.0 * std::f64::consts::PI * EARTH_RADIUS_M * lat.to_radians().cos();
        let metres_per_pixel = world_metres / world_size / screen_per_world.max(1e-9);
        let half_diagonal = f64::from(viewport[0]).hypot(f64::from(viewport[1])) / 2.0;
        let pitch_stretch = 1.0 / pitch_deg.to_radians().cos().max(0.3);
        let radius = (half_diagonal / screen_per_world.max(1e-9) * 360.0 / world_size
            * lat.to_radians().cos()
            * pitch_stretch
            * 1.25)
            .min(90.0);
        let (south, north) = ((lat - radius).max(-90.0), (lat + radius).min(90.0));
        let widest = south.abs().max(north.abs());
        let half_width = if north >= 89.9 || south <= -89.9 {
            180.0
        } else {
            (radius / widest.to_radians().cos().max(1e-6)).min(180.0)
        };
        Self {
            metres_per_pixel,
            bounds: [lon - half_width, south, lon + half_width, north],
        }
    }

    fn touches(&self, chart: &ChartMeta) -> bool {
        let [w, s, e, n] = self.bounds;
        let [cw, cs, ce, cn] = chart.bounds_deg;
        let lon_overlap = [-360.0, 0.0, 360.0]
            .iter()
            .any(|shift| cw + shift <= e && w <= ce + shift);
        lon_overlap && cs <= n && s <= cn
    }
}

/// Pyramid level whose pixels best match the screen.
fn level_for(chart: &ChartMeta, view: &ViewEstimate) -> u8 {
    let ratio = view.metres_per_pixel / chart.pixel_size_m[0].abs().max(1e-9);
    let level = if ratio >= 2.0 {
        ratio.log2().floor()
    } else {
        0.0
    };
    let max = chart.levels.len().saturating_sub(1) as f64;
    level.clamp(0.0, max) as u8
}

/// Inclusive `[col0, row0, col1, row1]` of tiles at `level` under the view, if any.
fn tile_range(chart: &ChartMeta, level: u8, view: &ViewEstimate) -> Option<[u32; 4]> {
    let meta = chart.levels.get(usize::from(level))?;
    let [w, s, e, n] = view.bounds;
    let scale = f64::from(1u32 << level) * chart.pixel_size_m[0].abs();
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for j in 0..LATTICE {
        for i in 0..LATTICE {
            let lon = w + (e - w) * i as f64 / (LATTICE - 1) as f64;
            let lat = s + (n - s) * j as f64 / (LATTICE - 1) as f64;
            let (x, y) = chart.projection.forward(lon, lat);
            let px = (x - chart.origin_m[0]) / scale;
            let py = (y - chart.origin_m[1]) / (scale * chart.pixel_size_m[1].signum());
            lo = [lo[0].min(px), lo[1].min(py)];
            hi = [hi[0].max(px), hi[1].max(py)];
        }
    }
    let t = f64::from(chart.tile_size);
    let first = |v: f64, count: u32| {
        ((v / t).floor() - 1.0).clamp(0.0, f64::from(count.saturating_sub(1))) as u32
    };
    let last = |v: f64, count: u32| {
        ((v / t).floor() + 1.0).clamp(0.0, f64::from(count.saturating_sub(1))) as u32
    };
    if hi[0] < 0.0 || hi[1] < 0.0 || lo[0] > f64::from(meta.width) || lo[1] > f64::from(meta.height)
    {
        return None;
    }
    Some([
        first(lo[0], meta.cols),
        first(lo[1], meta.rows),
        last(hi[0], meta.cols),
        last(hi[1], meta.rows),
    ])
}

/// Stored tiles to draw, per chart in drawing order.
pub(super) fn visible_tiles(meta: &PackMetadata, view: &ViewEstimate) -> Vec<TileKey> {
    let mut keys = Vec::new();
    for (index, chart) in meta.charts.iter().enumerate() {
        let Ok(chart_index) = u32::try_from(index) else {
            continue;
        };
        if !view.touches(chart) {
            continue;
        }
        let mut level = level_for(chart, view);
        while let Some([c0, r0, c1, r1]) = tile_range(chart, level, view) {
            let count = (c1 - c0 + 1) as usize * (r1 - r0 + 1) as usize;
            if count > MAX_TILES_PER_CHART && usize::from(level) + 1 < chart.levels.len() {
                level += 1;
                continue;
            }
            for row in r0..=r1 {
                for col in c0..=c1 {
                    keys.push(TileKey {
                        chart: chart_index,
                        level,
                        col,
                        row,
                    });
                }
            }
            break;
        }
    }
    keys
}

/// The tile one level coarser that contains `key`, if the chart has that level.
pub(super) fn parent(meta: &PackMetadata, key: TileKey) -> Option<TileKey> {
    let chart = meta.charts.get(key.chart as usize)?;
    (usize::from(key.level) + 1 < chart.levels.len()).then_some(TileKey {
        chart: key.chart,
        level: key.level + 1,
        col: key.col / 2,
        row: key.row / 2,
    })
}
