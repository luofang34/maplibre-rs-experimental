//! Finding each chart's map area and clearing its collar to the transparent index.
//!
//! FAA sheets put the map inside a neatline of meridians and parallels and surround it with a
//! paper-white collar carrying legends. The map body is almost never paper white (foreign
//! territory is printed grey, not white), so each neatline side is found as the meridian or
//! parallel, on a one-arc-minute lattice, across which the share of paper white jumps most.
//! A side with no clear drop is the sheet's own edge. Sheets whose map area is not such a box take
//! a polygon from the override table instead.

use maplibre_chartpack::{math::Portable, projection::ChartProjection};
use serde::Deserialize;

use crate::{error::BuildError, geotiff::SourceChart};

mod reviewed;

pub use reviewed::Override;

/// Map area of one chart in geographic coordinates.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MapArea {
    /// `[west, south, east, north]`; a side may be infinite.
    Box([f64; 4]),
    /// Closed ring of `[lon, lat]` vertices.
    Polygon(Vec<[f64; 2]>),
}

impl MapArea {
    fn contains(&self, lon: f64, lat: f64) -> bool {
        match self {
            Self::Box([w, s, e, n]) => lon >= *w && lon <= *e && lat >= *s && lat <= *n,
            Self::Polygon(ring) => {
                let mut inside = false;
                let mut j = ring.len().wrapping_sub(1);
                for (i, a) in ring.iter().enumerate() {
                    if let Some(b) = ring.get(j) {
                        if (a[1] > lat) != (b[1] > lat)
                            && lon < (b[0] - a[0]) * (lat - a[1]) / (b[1] - a[1]) + a[0]
                        {
                            inside = !inside;
                        }
                    }
                    j = i;
                }
                inside
            }
        }
    }
}

/// Sheets end in a trim line a few pixels wide where the map runs off the paper; neighbouring
/// sheets cover that ground, so this many pixels along every sheet edge are always cleared.
pub const EDGE_TRIM_PX: u32 = 8;

/// Clears the [`EDGE_TRIM_PX`] border of the sheet; returns the number of pixels cleared.
pub fn trim_sheet_edges(chart: &mut SourceChart, transparent: u8) -> u64 {
    let (w, h) = (chart.plane.width, chart.plane.height);
    let mut cleared = 0u64;
    for (y, row) in chart.plane.indices.chunks_exact_mut(w as usize).enumerate() {
        let y = y as u32;
        for (x, v) in row.iter_mut().enumerate() {
            let x = x as u32;
            let edge = x < EDGE_TRIM_PX
                || y < EDGE_TRIM_PX
                || x + EDGE_TRIM_PX >= w
                || y + EDGE_TRIM_PX >= h;
            if edge && *v != transparent {
                *v = transparent;
                cleared += 1;
            }
        }
    }
    cleared
}

/// `[west, south, east, north]` of the pixels that stayed opaque.
pub fn opaque_bounds(chart: &SourceChart, transparent: u8) -> Option<[f64; 4]> {
    const STEP: usize = 16;
    let w = chart.plane.width as usize;
    let mut b: Option<[f64; 4]> = None;
    for (y, row) in chart
        .plane
        .indices
        .chunks_exact(w)
        .enumerate()
        .step_by(STEP)
    {
        for (x, v) in row.iter().enumerate().step_by(STEP) {
            if *v == transparent {
                continue;
            }
            let (lon, lat) = pixel_lon_lat(chart, x as f64, y as f64);
            b = Some(b.map_or([lon, lat, lon, lat], |b| {
                [b[0].min(lon), b[1].min(lat), b[2].max(lon), b[3].max(lat)]
            }));
        }
    }
    let pad = 2.0 * STEP as f64 * chart.pixel_size_m[0].abs() / 111_000.0;
    b.map(|b| [b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad])
}

/// Geographic position of a fractional pixel, longitudes unwrapped around the central meridian.
pub fn pixel_lon_lat(chart: &SourceChart, px: f64, py: f64) -> (f64, f64) {
    let x = chart.origin_m[0] + px * chart.pixel_size_m[0];
    let y = chart.origin_m[1] + py * chart.pixel_size_m[1];
    let (lon, lat) = chart.projection.inverse(x, y);
    (unwrap_lon(&chart.projection, lon), lat)
}

fn unwrap_lon(projection: &ChartProjection, lon: f64) -> f64 {
    let centre = projection.central_meridian_deg();
    centre + maplibre_chartpack::projection::normalise_lon(lon - centre)
}

fn pixel_of(chart: &SourceChart, lon: f64, lat: f64) -> (f64, f64) {
    let (x, y) = chart.projection.forward(lon, lat);
    (
        (x - chart.origin_m[0]) / chart.pixel_size_m[0],
        (y - chart.origin_m[1]) / chart.pixel_size_m[1],
    )
}

/// `[west, south, east, north]` of the whole sheet.
pub fn footprint(chart: &SourceChart) -> [f64; 4] {
    let (w, h) = (f64::from(chart.plane.width), f64::from(chart.plane.height));
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for k in 0..=64 {
        let t = f64::from(k) / 64.0;
        for (px, py) in [(t * w, 0.0), (t * w, h), (0.0, t * h), (w, t * h)] {
            let (lon, lat) = pixel_lon_lat(chart, px, py);
            b = [b[0].min(lon), b[1].min(lat), b[2].max(lon), b[3].max(lat)];
        }
    }
    b
}

/// Per palette index: does this colour belong to the map body? Collars are paper white; grey
/// foreign territory, tints, relief and linework all count as map.
fn body_colours(palette: &[[u8; 4]]) -> [bool; 256] {
    let mut body = [false; 256];
    for (slot, c) in body.iter_mut().zip(palette) {
        let max = c[0].max(c[1]).max(c[2]);
        let min = c[0].min(c[1]).min(c[2]);
        *slot = !(min > 228 && max - min < 16);
    }
    body
}

struct Probe<'a> {
    chart: &'a SourceChart,
    body: [bool; 256],
}

impl Probe<'_> {
    fn is_body(&self, px: f64, py: f64) -> Option<bool> {
        let (w, h) = (self.chart.plane.width, self.chart.plane.height);
        if px < 0.0 || py < 0.0 || px >= f64::from(w) || py >= f64::from(h) {
            return None;
        }
        let index = (py as usize) * (w as usize) + px as usize;
        let v = self.chart.plane.indices.get(index)?;
        self.body.get(usize::from(*v)).copied()
    }

    /// Contrast of body colour across a geographic line: per segment, the share of samples that
    /// are body just inside minus the share just outside, then the third quartile over segments.
    /// A quartile rather than the mean keeps an edge whose far side is the same tint for part of
    /// its length (open ocean continuing past the neatline) detectable.
    fn edge_score(&self, line: &dyn Fn(f64) -> (f64, f64), inward: (f64, f64)) -> Option<f64> {
        const SEGMENTS: usize = 8;
        const PER_SEGMENT: usize = 60;
        let mut scores = Vec::with_capacity(SEGMENTS);
        for segment in 0..SEGMENTS {
            let (mut inside, mut outside, mut n) = (0u32, 0u32, 0u32);
            for k in 0..PER_SEGMENT {
                let t = (segment * PER_SEGMENT + k) as f64 / (SEGMENTS * PER_SEGMENT) as f64;
                let (lon, lat) = line(0.05 + 0.9 * t);
                let (px, py) = pixel_of(self.chart, lon, lat);
                let (qx, qy) = pixel_of(self.chart, lon + inward.0, lat + inward.1);
                let len = (qx - px).phypot(qy - py).max(1e-9);
                let (ux, uy) = ((qx - px) / len, (qy - py) / len);
                for d in PROBE_OFFSETS_PX {
                    let (Some(a), Some(b)) = (
                        self.is_body(px + ux * d, py + uy * d),
                        self.is_body(px - ux * d, py - uy * d),
                    ) else {
                        continue;
                    };
                    inside += u32::from(a);
                    outside += u32::from(b);
                    n += 1;
                }
            }
            if n >= (PER_SEGMENT * PROBE_OFFSETS_PX.len() / 2) as u32 {
                scores.push((f64::from(inside) - f64::from(outside)) / f64::from(n));
            }
        }
        if scores.len() < SEGMENTS / 2 {
            return None;
        }
        scores.sort_by(f64::total_cmp);
        scores.get(scores.len() * 3 / 4).copied()
    }
}

const MINUTE: f64 = 1.0 / 60.0;
/// Distances from a candidate line at which both sides are sampled. Collars are wide bands of
/// paper white, so sampling out to 40 px rejects thin white linework inside the map.
const PROBE_OFFSETS_PX: [f64; 5] = [4.0, 10.0, 18.0, 28.0, 40.0];
/// Neatlines of FAA sheets fall on whole or half degrees; a fit this close snaps to one.
const SNAP: f64 = 0.5;
const SNAP_TOLERANCE: f64 = 2.5 * MINUTE;
const MIN_EDGE_SCORE: f64 = 0.5;

fn snap(v: f64) -> f64 {
    let half = (v / SNAP).round() * SNAP;
    if (v - half).abs() <= SNAP_TOLERANCE {
        half
    } else {
        (v / MINUTE).round() * MINUTE
    }
}

/// Share of paper white over the whole region beyond a candidate side, out to the sheet edge.
fn beyond_white_share(probe: &Probe<'_>, foot: [f64; 4], b: [f64; 4], side: usize, v: f64) -> f64 {
    let (mut white, mut n) = (0u32, 0u32);
    for i in 0..40 {
        let along = 0.1 + 0.8 * f64::from(i) / 39.0;
        for j in 0..12 {
            let across = (f64::from(j) + 0.5) / 12.0;
            let (lon, lat) = match side {
                0 => (
                    foot[0] + (v - foot[0]) * across,
                    b[1] + (b[3] - b[1]) * along,
                ),
                2 => (v + (foot[2] - v) * across, b[1] + (b[3] - b[1]) * along),
                1 => (
                    b[0] + (b[2] - b[0]) * along,
                    foot[1] + (v - foot[1]) * across,
                ),
                _ => (b[0] + (b[2] - b[0]) * along, v + (foot[3] - v) * across),
            };
            let (px, py) = pixel_of(probe.chart, lon, lat);
            if let Some(body) = probe.is_body(px, py) {
                white += u32::from(!body);
                n += 1;
            }
        }
    }
    if n < 40 {
        0.0
    } else {
        f64::from(white) / f64::from(n)
    }
}

/// Minimum paper-white share beyond a neatline: collars and legend panels are mostly blank.
const MIN_BEYOND_WHITE: f64 = 0.55;

/// Best neatline value for one side, or `None` when the sheet edge bounds the map.
fn fit_side(probe: &Probe<'_>, foot: [f64; 4], b: [f64; 4], side: usize) -> Option<f64> {
    let (lo, hi, inward_sign) = match side {
        0 => (b[0], b[0] + 0.45 * (b[2] - b[0]), 1.0),
        1 => (b[1], b[1] + 0.45 * (b[3] - b[1]), 1.0),
        2 => (b[2] - 0.45 * (b[2] - b[0]), b[2], -1.0),
        _ => (b[3] - 0.45 * (b[3] - b[1]), b[3], -1.0),
    };
    let mut candidates = Vec::new();
    let mut v = (lo / MINUTE).ceil() * MINUTE;
    while v <= hi {
        let score = if side.is_multiple_of(2) {
            probe.edge_score(
                &|t| (v, b[1] + t * (b[3] - b[1])),
                (inward_sign * MINUTE, 0.0),
            )
        } else {
            probe.edge_score(
                &|t| (b[0] + t * (b[2] - b[0]), v),
                (0.0, inward_sign * MINUTE),
            )
        };
        if let Some(s) = score.filter(|s| *s >= MIN_EDGE_SCORE) {
            candidates.push((v, s));
        }
        v += MINUTE;
    }
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (v, score) in candidates.iter().take(4) {
        let beyond = beyond_white_share(probe, foot, b, side, *v);
        tracing::debug!(side, v, score, beyond, "neatline candidate");
    }
    let found = candidates
        .into_iter()
        .take(8)
        .find(|(v, _)| beyond_white_share(probe, foot, b, side, *v) >= MIN_BEYOND_WHITE);
    tracing::debug!(side, ?found, "neatline candidate");
    found.map(|(v, _)| snap(v))
}

/// Fits the neatline box of sheet `name`, refining each side against the others.
pub fn detect_box(name: &str, chart: &SourceChart) -> Result<MapArea, BuildError> {
    let foot = footprint(chart);
    let probe = Probe {
        chart,
        body: body_colours(&chart.samples.colours()),
    };
    let mut fitted = [None; 4];
    let mut b = foot;
    for _ in 0..3 {
        for (side, slot) in fitted.iter_mut().enumerate() {
            *slot = fit_side(&probe, foot, b, side);
        }
        b = [
            fitted[0].unwrap_or(foot[0]),
            fitted[1].unwrap_or(foot[1]),
            fitted[2].unwrap_or(foot[2]),
            fitted[3].unwrap_or(foot[3]),
        ];
    }
    if b[0] >= b[2] || b[1] >= b[3] {
        return Err(BuildError::Neatline {
            name: name.to_owned(),
            bounds: b,
        });
    }
    Ok(MapArea::Box([
        fitted[0].unwrap_or(f64::NEG_INFINITY),
        fitted[1].unwrap_or(f64::NEG_INFINITY),
        fitted[2].unwrap_or(f64::INFINITY),
        fitted[3].unwrap_or(f64::INFINITY),
    ]))
}

/// Sets every pixel outside `area` to `transparent`; returns the number cleared.
pub fn clear_collar(chart: &mut SourceChart, area: &MapArea, transparent: u8) -> u64 {
    const STEP: u32 = 32;
    let (w, h) = (chart.plane.width, chart.plane.height);
    let gw = w.div_ceil(STEP) + 1;
    let gh = h.div_ceil(STEP) + 1;
    let mut grid = Vec::with_capacity((gw * gh) as usize);
    for gy in 0..gh {
        for gx in 0..gw {
            grid.push(pixel_lon_lat(
                chart,
                f64::from(gx * STEP),
                f64::from(gy * STEP),
            ));
        }
    }
    let at = |gx: u32, gy: u32| {
        grid.get((gy * gw + gx) as usize)
            .copied()
            .unwrap_or((0.0, 0.0))
    };
    let mut cleared = 0u64;
    for (y, row) in chart.plane.indices.chunks_exact_mut(w as usize).enumerate() {
        let fy = (y as f64 + 0.5) / f64::from(STEP);
        let gy = (fy.floor() as u32).min(gh - 2);
        let ty = fy - f64::from(gy);
        for (x, v) in row.iter_mut().enumerate() {
            let fx = (x as f64 + 0.5) / f64::from(STEP);
            let gx = (fx.floor() as u32).min(gw - 2);
            let tx = fx - f64::from(gx);
            let (a, b, c, d) = (
                at(gx, gy),
                at(gx + 1, gy),
                at(gx, gy + 1),
                at(gx + 1, gy + 1),
            );
            let lon =
                (a.0 * (1.0 - tx) + b.0 * tx) * (1.0 - ty) + (c.0 * (1.0 - tx) + d.0 * tx) * ty;
            let lat =
                (a.1 * (1.0 - tx) + b.1 * tx) * (1.0 - ty) + (c.1 * (1.0 - tx) + d.1 * tx) * ty;
            if !area.contains(lon, lat) {
                *v = transparent;
                cleared += 1;
            }
        }
    }
    cleared
}
