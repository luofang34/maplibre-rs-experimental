//! The reviewed override table: corrections a person checked against each sheet's review image.

use serde::Deserialize;

use super::MapArea;
use crate::{error::BuildError, geotiff::SourceChart};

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
    let colours = chart.samples.colours();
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
            .and_then(|v| colours.get(usize::from(*v)))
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
    /// The map area of sheet `name`: detected unless skipped, with any reviewed sides
    /// substituted.
    pub fn area(
        &self,
        name: &str,
        detected: impl FnOnce() -> Result<MapArea, BuildError>,
    ) -> Result<MapArea, BuildError> {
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
                MapArea::Polygon(_) => {
                    return Err(BuildError::sheet(name, "detection returned a polygon"))
                }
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
