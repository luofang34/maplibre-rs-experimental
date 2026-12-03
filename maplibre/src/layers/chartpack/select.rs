//! Choosing which stored tiles, at which pyramid level, cover the view.
//!
//! The view is approximated by a geographic cap around the centre, sized from the zoom, the
//! viewport and the pitch. For each chart that the cap touches, the level is the coarsest whose
//! pixels are no larger than a screen pixel, and the tile range comes from projecting a lattice
//! over the cap into the chart's own grid, so tiles are chosen without walking the pyramid.

use maplibre_chartpack::format::{ChartMeta, PackMetadata, TileKey};

/// Lattice points per side when projecting the cap into a chart.
const LATTICE: usize = 7;

/// The part of the view that decides tile choice.
#[derive(Clone, Copy, Debug)]
pub(super) struct ViewEstimate {
    /// Ground metres per physical screen pixel at the centre.
    pub(super) metres_per_pixel: f64,
    /// Radius of the body the map shows, metres.
    radius_m: f64,
    /// `[west, south, east, north]` of the visible cap in degrees; west may be below -180.
    pub(super) bounds: [f64; 4],
    /// The same extent without the pitch stretch: the part of the view seen at full detail.
    flat_reach: [f64; 2],
    /// Centre latitude and longitude in degrees.
    centre: (f64, f64),
}

impl ViewEstimate {
    /// Estimates the view from its centre, the ground size of a framebuffer pixel there, the
    /// viewport, the pitch (which stretches the far side) and the bearing (which turns the
    /// framebuffer's rectangle on the ground).
    pub(super) fn new(
        centre: (f64, f64),
        (metres_per_pixel, radius_m): (f64, f64),
        viewport: [u32; 2],
        (pitch_deg, bearing_deg): (f64, f64),
    ) -> Self {
        let (lat, lon) = centre;
        // Up to the app's 82° limit: the far edge then lies about seven view heights away.
        let pitch_stretch = 1.0 / pitch_deg.to_radians().cos().max(0.12);
        let (w, h) = (
            f64::from(viewport[0]) / 2.0,
            f64::from(viewport[1]) / 2.0 * pitch_stretch,
        );
        let (sin, cos) = bearing_deg.to_radians().sin_cos();
        let turned =
            |w: f64, h: f64| [w * cos.abs() + h * sin.abs(), w * sin.abs() + h * cos.abs()];
        let half = turned(w, h).map(|v| v * 1.05);
        let flat = turned(w, h / pitch_stretch);
        let half_lat = (half[1] * metres_per_pixel / radius_m).to_degrees();
        let (south, north) = ((lat - half_lat).max(-90.0), (lat + half_lat).min(90.0));
        let widest = south.abs().max(north.abs());
        let half_lon = if north >= 89.9 || south <= -89.9 {
            180.0
        } else {
            ((half[0] * metres_per_pixel / radius_m).to_degrees()
                / widest.to_radians().cos().max(1e-6))
            .min(180.0)
        };
        Self {
            metres_per_pixel,
            radius_m,
            bounds: [lon - half_lon, south, lon + half_lon, north],
            flat_reach: [flat[0] * 2.0, flat[1] * 2.0],
            centre: (lat, lon),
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

/// Tiles one chart may need: four times the unpitched framebuffer in tiles (at most √2 source
/// pixels per screen pixel, plus a ring for partial tiles), which holds the coarsening rings of
/// a pitched view's far side.
fn tile_budget(chart: &ChartMeta, view: &ViewEstimate) -> usize {
    let t = f64::from(chart.tile_size.max(1));
    let tiles = |reach: [f64; 2]| {
        (reach[0] * std::f64::consts::SQRT_2 / t + 3.0)
            * (reach[1] * std::f64::consts::SQRT_2 / t + 3.0)
    };
    (4.0 * tiles(view.flat_reach)).ceil() as usize
}

mod globe;
pub(super) use globe::visible_tiles_globe;

/// Maximum total chart tiles selected across every sheet in one frame so multi-sheet
/// zoomed-out views remain well below [`super::RESIDENT_TILES`] and never thrash the cache.
const MAX_TOTAL_VISIBLE_TILES: usize = 512;

/// Clamps `(lat, lon)` to the nearest point inside `chart.bounds_deg`, unwrapping longitude by
/// `±360°` so distant projections are measured at the sheet itself rather than at `view.centre`.
fn nearest_chart_point(chart: &ChartMeta, (lat, lon): (f64, f64)) -> (f64, f64) {
    let [cw, cs, ce, cn] = chart.bounds_deg;
    let best_lon = [-360.0, 0.0, 360.0]
        .into_iter()
        .map(|shift| lon + shift)
        .min_by(|a, b| {
            let da = if *a < cw {
                cw - *a
            } else if *a > ce {
                *a - ce
            } else {
                0.0
            };
            let db = if *b < cw {
                cw - *b
            } else if *b > ce {
                *b - ce
            } else {
                0.0
            };
            da.total_cmp(&db)
        })
        .unwrap_or(lon)
        .clamp(cw, ce);
    let best_lat = lat.clamp(cs, cn).clamp(-89.9, 89.9);
    (best_lat, best_lon)
}

/// Ground size in metres of one full-resolution chart pixel at the point on `chart` closest to
/// the view centre: the geometric mean of its east–west and north–south extent, which differ where
/// a grid is not conformal (an equirectangular sheet away from its standard parallel).
fn ground_pixel_m(chart: &ChartMeta, view: &ViewEstimate) -> f64 {
    let (lat, lon) = nearest_chart_point(chart, view.centre);
    let step_deg = (1_000.0 / view.radius_m).to_degrees();
    let pixel = |lon: f64, lat: f64| {
        let (x, y) = chart.projection.forward(lon, lat);
        [x / chart.pixel_size_m[0], y / chart.pixel_size_m[1]]
    };
    let here = pixel(lon, lat);
    let north = pixel(lon, lat + step_deg);
    let east = pixel(lon + step_deg / lat.to_radians().cos().max(1e-6), lat);
    let along = |p: [f64; 2]| (p[0] - here[0]).hypot(p[1] - here[1]).max(1e-12);
    1_000.0 / (along(north) * along(east)).sqrt()
}

/// Pyramid level whose pixels best match the screen: a source pixel spans between 1/√2 and √2
/// framebuffer pixels.
pub(super) fn level_for(chart: &ChartMeta, view: &ViewEstimate) -> u8 {
    let ratio = view.metres_per_pixel / ground_pixel_m(chart, view).max(1e-9);
    let level = (ratio.log2() + 0.5).floor().max(0.0);
    let max = chart.levels.len().saturating_sub(1) as f64;
    level.clamp(0.0, max) as u8
}

/// Inclusive `[col0, row0, col1, row1]` of tiles at `level` under the view, if any.
fn tile_range(chart: &ChartMeta, level: u8, view: &ViewEstimate) -> Option<[u32; 4]> {
    let meta = chart.levels.get(usize::from(level))?;
    let [vw, vs, ve, vn] = view.bounds;
    let [cw, cs, ce, cn] = chart.bounds_deg;
    let s = vs.max(cs);
    let n = vn.min(cn);
    if s > n {
        return None;
    }
    let scale = f64::from(1u32 << level) * chart.pixel_size_m[0].abs();
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    let mut touched = false;
    for shift in [-360.0, 0.0, 360.0] {
        if cw + shift > ve || vw > ce + shift {
            continue;
        }
        let w = (vw - shift).max(cw);
        let e = (ve - shift).min(ce);
        if w > e {
            continue;
        }
        touched = true;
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
    }
    if !touched {
        return None;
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

/// Tiles of `range` at `level`: those within the unpitched view of the centre as they are, the
/// rest (the far side of a pitched view) replaced by ancestors one level coarser per doubling
/// of distance, as a mip chain would choose.
fn detail_split(
    chart: &ChartMeta,
    chart_index: u32,
    level: u8,
    range: [u32; 4],
    view: &ViewEstimate,
) -> Vec<TileKey> {
    let [c0, r0, c1, r1] = range;
    let t = f64::from(chart.tile_size.max(1));
    let scale = f64::from(1u32 << level) * chart.pixel_size_m[0].abs();
    let (x, y) = chart.projection.forward(view.centre.1, view.centre.0);
    let centre = [
        (x - chart.origin_m[0]) / scale / t,
        (y - chart.origin_m[1]) / (scale * chart.pixel_size_m[1].signum()) / t,
    ];
    let near = view
        .flat_reach
        .map(|v| v * std::f64::consts::SQRT_2 / 2.0 / t + 1.0);
    let coarsest = chart.levels.len().saturating_sub(1).max(usize::from(level));
    let mut keys = Vec::new();
    for row in r0..=r1 {
        for col in c0..=c1 {
            let reach = ((f64::from(col) + 0.5 - centre[0]).abs() / near[0])
                .max((f64::from(row) + 0.5 - centre[1]).abs() / near[1]);
            let extra = if reach <= 1.0 {
                0
            } else {
                reach.log2().ceil() as u32
            };
            let extra = extra.min(u32::try_from(coarsest - usize::from(level)).unwrap_or(0));
            let key = TileKey {
                chart: chart_index,
                level: level + u8::try_from(extra).unwrap_or(0),
                col: col >> extra,
                row: row >> extra,
            };
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

fn chosen_for_level(
    chart: &ChartMeta,
    chart_index: u32,
    level: u8,
    view: &ViewEstimate,
) -> Vec<TileKey> {
    let Some(range) = tile_range(chart, level, view) else {
        return Vec::new();
    };
    detail_split(chart, chart_index, level, range, view)
}

/// Stored tiles to draw, per chart in drawing order.
pub(super) fn visible_tiles(meta: &PackMetadata, view: &ViewEstimate) -> Vec<TileKey> {
    struct ChartChoice<'a> {
        chart_index: u32,
        chart: &'a ChartMeta,
        level: u8,
        tiles: Vec<TileKey>,
    }

    let mut per_chart: Vec<ChartChoice<'_>> = Vec::new();
    for (index, chart) in meta.charts.iter().enumerate() {
        let Ok(chart_index) = u32::try_from(index) else {
            continue;
        };
        if !view.touches(chart) {
            continue;
        }
        let mut level = level_for(chart, view);
        let budget = tile_budget(chart, view);
        let mut tiles = Vec::new();
        while let Some(range) = tile_range(chart, level, view) {
            let chosen = detail_split(chart, chart_index, level, range, view);
            if chosen.len() > budget && usize::from(level) + 1 < chart.levels.len() {
                level = level.saturating_add(1);
                continue;
            }
            tiles = chosen;
            break;
        }
        if !tiles.is_empty() {
            per_chart.push(ChartChoice {
                chart_index,
                chart,
                level,
                tiles,
            });
        }
    }

    let mut total: usize = per_chart.iter().map(|c| c.tiles.len()).sum();
    while total > MAX_TOTAL_VISIBLE_TILES {
        let Some(widest) = per_chart
            .iter_mut()
            .filter(|c| usize::from(c.level) + 1 < c.chart.levels.len())
            .max_by_key(|c| (c.tiles.len(), std::cmp::Reverse(c.level)))
        else {
            break;
        };
        let old_len = widest.tiles.len();
        widest.level = widest.level.saturating_add(1);
        widest.tiles = chosen_for_level(widest.chart, widest.chart_index, widest.level, view);
        total = total
            .saturating_sub(old_len)
            .saturating_add(widest.tiles.len());
    }

    let mut keys = Vec::with_capacity(total);
    for choice in per_chart {
        keys.extend(choice.tiles);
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

#[cfg(test)]
mod tests;
