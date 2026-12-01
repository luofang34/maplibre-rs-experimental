//! Finding each chart's map area and clearing its collar to the transparent index.
//!
//! FAA sheets put the map inside a neatline of meridians and parallels and surround it with a
//! paper-white collar carrying legends. The map body is almost never paper white (foreign
//! territory is printed grey, not white), so each neatline side is found as the meridian or
//! parallel, on a one-arc-minute lattice, across which the share of paper white jumps most.
//! A side with no clear drop is the sheet's own edge. Sheets whose map area is not such a box take
//! a polygon from the override table instead.

use anyhow::{bail, Result};
use maplibre_chartpack::projection::ChartProjection;
use serde::Deserialize;

use crate::geotiff::SourceChart;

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

/// Reviewed corrections for one sheet, keyed by sheet name in the overrides file.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Override {
    /// Replaces detected sides `[west, south, east, north]`; `null` keeps the detected side.
    #[serde(default)]
    pub box_deg: Option<[Option<f64>; 4]>,
    /// Skips neatline detection, so only the fields below apply.
    #[serde(default)]
    pub skip_detection: bool,
    /// Keeps only pixels inside this ring of source-pixel vertices.
    #[serde(default)]
    pub polygon_px: Option<Vec<[f64; 2]>>,
    /// Clears these source-pixel rectangles `[x0, y0, x1, y1]` (legend panels, page art).
    #[serde(default)]
    pub exclude_px: Vec<[u32; 4]>,
    /// Clears inset maps: rectangles estimated from a review image, whose edges are then moved
    /// to the outer line of the inset's white-and-black frame within `inset_snap_px`.
    #[serde(default)]
    pub insets_px: Vec<[u32; 4]>,
    /// Search radius for inset frames.
    #[serde(default = "default_snap")]
    pub inset_snap_px: u32,
}

fn default_snap() -> u32 {
    48
}

/// Share of frame-coloured (paper white or near-black) pixels along a row or column segment.
fn frame_share(chart: &SourceChart, vertical: bool, at: u32, span: (u32, u32)) -> f64 {
    let (w, h) = (chart.plane.width, chart.plane.height);
    let (mut hits, mut n) = (0u32, 0u32);
    for t in (span.0..span.1).step_by(2) {
        let (x, y) = if vertical { (at, t) } else { (t, at) };
        if x >= w || y >= h {
            continue;
        }
        let Some(c) = chart
            .plane
            .indices
            .get((y * w + x) as usize)
            .and_then(|v| chart.palette.get(usize::from(*v)))
        else {
            continue;
        };
        let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        hits += u32::from((min > 228 && max - min < 16) || max < 70);
        n += 1;
    }
    if n == 0 {
        0.0
    } else {
        f64::from(hits) / f64::from(n)
    }
}

/// Moves each edge of `rect` to the outermost frame line within `radius`.
fn snap_inset(chart: &SourceChart, rect: [u32; 4], radius: u32) -> [u32; 4] {
    let [x0, y0, x1, y1] = rect;
    let inner = |a: u32, b: u32| (a + (b - a) / 10, b - (b - a) / 10);
    let search = |vertical: bool, from: u32, outward: bool, span: (u32, u32)| -> u32 {
        let candidates: Vec<u32> = (from.saturating_sub(radius)..=from + radius).collect();
        let ordered: Vec<u32> = if outward {
            candidates.into_iter().rev().collect()
        } else {
            candidates
        };
        ordered
            .into_iter()
            .find(|&at| frame_share(chart, vertical, at, span) >= 0.8)
            .unwrap_or(from)
    };
    let left = search(true, x0, false, inner(y0, y1));
    let right = search(true, x1, true, inner(y0, y1)) + 1;
    let top = search(false, y0, false, inner(x0, x1));
    let bottom = search(false, y1, true, inner(x0, x1)) + 1;
    [left, top, right, bottom]
}

impl Override {
    /// The map area: detected unless skipped, with any reviewed sides substituted.
    pub fn area(&self, detected: impl FnOnce() -> Result<MapArea>) -> Result<MapArea> {
        let mut sides = if self.skip_detection {
            [
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::INFINITY,
            ]
        } else {
            match detected()? {
                MapArea::Box(b) => b,
                MapArea::Polygon(_) => bail!("detection returned a polygon"),
            }
        };
        if let Some(replace) = self.box_deg {
            for (side, value) in sides.iter_mut().zip(replace) {
                if let Some(v) = value {
                    *side = v;
                }
            }
        }
        Ok(MapArea::Box(sides))
    }

    /// Clears pixels outside `polygon_px` and inside `exclude_px`; returns the number cleared.
    pub fn apply_pixel_masks(&self, chart: &mut SourceChart, transparent: u8) -> u64 {
        let mut rects = self.exclude_px.clone();
        for inset in &self.insets_px {
            let snapped = snap_inset(chart, *inset, self.inset_snap_px);
            tracing::info!(?inset, ?snapped, "inset cleared");
            rects.push(snapped);
        }
        let w = chart.plane.width as usize;
        let mut cleared = 0u64;
        for (y, row) in chart.plane.indices.chunks_exact_mut(w).enumerate() {
            let fy = y as f64 + 0.5;
            for (x, v) in row.iter_mut().enumerate() {
                if *v == transparent {
                    continue;
                }
                let outside = self.polygon_px.as_ref().is_some_and(|ring| {
                    !MapArea::Polygon(ring.clone()).contains(x as f64 + 0.5, fy)
                });
                let excluded = rects.iter().any(|r| {
                    (r[0] as usize..r[2] as usize).contains(&x)
                        && (r[1] as usize..r[3] as usize).contains(&y)
                });
                if outside || excluded {
                    *v = transparent;
                    cleared += 1;
                }
            }
        }
        cleared
    }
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
                let len = (qx - px).hypot(qy - py).max(1e-9);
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

/// Fits the neatline box of a chart, refining each side against the others.
pub fn detect_box(chart: &SourceChart) -> Result<MapArea> {
    let foot = footprint(chart);
    let probe = Probe {
        chart,
        body: body_colours(&chart.palette),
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
        bail!("neatline fit collapsed: {b:?}");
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
