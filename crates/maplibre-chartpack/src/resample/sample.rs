//! Per-pixel sampling for [`super::render`].
//!
//! Source coordinates are linear across each grid cell, so they are stepped by a constant per
//! pixel instead of re-interpolated. Bilinear weights are 8-bit fixed point over a premultiplied
//! palette, and a pixel whose four neighbours share one index is copied straight from the palette,
//! which covers most of a chart. Samples beyond the sheet's own pixels carry no colour; the
//! outer half of an edge pixel keeps its colour, so abutting sheets meet without a seam.

use super::{ChartPlan, DecodedTiles};
use crate::format::{ChartMeta, LevelMeta};

/// Sample value standing for "no chart here": outside the sheet or its stored pixels.
const NOTHING: u16 = 256;

/// Premultiplied colours of the 256 sample values, then [`NOTHING`].
pub(super) type Premultiplied = [[u32; 4]; 257];

/// The plan's tiles copied into one contiguous index plane.
pub(super) struct Window {
    indices: Vec<u8>,
    width: usize,
    /// Columns and rows of the window that hold the level's own pixels; beyond them is padding.
    valid: [usize; 2],
    /// Level pixel coordinates of the window's top-left pixel.
    origin: [f64; 2],
}

impl Window {
    pub(super) fn assemble(
        chart: &ChartMeta,
        level: &LevelMeta,
        plan: &ChartPlan,
        tiles: &DecodedTiles,
    ) -> Self {
        let t = chart.tile_size as usize;
        let width = plan.span[0] as usize * t;
        let height = plan.span[1] as usize * t;
        let mut indices = vec![chart.padding(); width * height];
        for key in plan.tiles() {
            let Some(src) = tiles.get(&key) else { continue };
            let ox = (key.col - plan.origin[0]) as usize * t;
            let oy = (key.row - plan.origin[1]) as usize * t;
            for (row, line) in src.chunks_exact(t).enumerate() {
                let at = (oy + row) * width + ox;
                if let Some(dst) = indices.get_mut(at..at + t) {
                    dst.copy_from_slice(line);
                }
            }
        }
        let origin = [plan.origin[0] as usize * t, plan.origin[1] as usize * t];
        Self {
            indices,
            width,
            valid: [
                (level.width as usize).saturating_sub(origin[0]).min(width),
                (level.height as usize)
                    .saturating_sub(origin[1])
                    .min(height),
            ],
            origin: [origin[0] as f64, origin[1] as f64],
        }
    }

    fn index(&self, x: i64, y: i64) -> u16 {
        if x < 0 || y < 0 || x as usize >= self.valid[0] || y as usize >= self.valid[1] {
            return NOTHING;
        }
        self.indices
            .get(y as usize * self.width + x as usize)
            .map_or(NOTHING, |v| u16::from(*v))
    }
}

/// Premultiplied colours of a chart's sample values.
pub(super) fn premultiplied(lut: &[[u8; 4]; 256]) -> Premultiplied {
    let mut out = [[0u32; 4]; 257];
    for (o, c) in out.iter_mut().zip(lut) {
        let a = u32::from(c[3]);
        *o = [
            (u32::from(c[0]) * a + 127) / 255,
            (u32::from(c[1]) * a + 127) / 255,
            (u32::from(c[2]) * a + 127) / 255,
            a,
        ];
    }
    out
}

fn colour(pm: &Premultiplied, index: u16) -> [u32; 4] {
    pm.get(usize::from(index)).copied().unwrap_or([0; 4])
}

/// The four sample values around window position (`xi`, `yi`), clamped to the sheet's own
/// pixels so a sample in the outer half of an edge pixel keeps that pixel's colour.
fn quad(window: &Window, xi: i64, yi: i64) -> [u16; 4] {
    let max = |valid: usize| i64::try_from(valid).unwrap_or(i64::MAX) - 1;
    let (x0, x1) = (
        xi.clamp(0, max(window.valid[0])),
        (xi + 1).clamp(0, max(window.valid[0])),
    );
    let (y0, y1) = (
        yi.clamp(0, max(window.valid[1])),
        (yi + 1).clamp(0, max(window.valid[1])),
    );
    if x1 == x0 + 1 && y1 == y0 + 1 {
        return quad_inside(window, x0, y0);
    }
    [
        window.index(x0, y0),
        window.index(x1, y0),
        window.index(x0, y1),
        window.index(x1, y1),
    ]
}

fn quad_inside(window: &Window, xi: i64, yi: i64) -> [u16; 4] {
    let inside = xi >= 0
        && yi >= 0
        && (xi as usize) + 1 < window.valid[0]
        && (yi as usize) + 1 < window.valid[1];
    if inside {
        let at = yi as usize * window.width + xi as usize;
        let row = window.indices.get(at..at + 2);
        let next = window.indices.get(at + window.width..at + window.width + 2);
        if let (Some(&[a, b]), Some(&[c, d])) = (row, next) {
            return [a, b, c, d].map(u16::from);
        }
    }
    [
        window.index(xi, yi),
        window.index(xi + 1, yi),
        window.index(xi, yi + 1),
        window.index(xi + 1, yi + 1),
    ]
}

/// Premultiplied colour at fixed-point window coordinates (16.16, pixel centres at integers).
fn sample(window: &Window, pm: &Premultiplied, sx: i32, sy: i32) -> [u32; 4] {
    let half = 1 << 15;
    let limit = |valid: usize| i64::try_from(valid).unwrap_or(i64::MAX) * 65_536 - i64::from(half);
    if i64::from(sx) < -i64::from(half)
        || i64::from(sy) < -i64::from(half)
        || i64::from(sx) > limit(window.valid[0])
        || i64::from(sy) > limit(window.valid[1])
    {
        return [0; 4];
    }
    let (xi, yi) = (sx >> 16, sy >> 16);
    let [a, b, c, d] = quad(window, i64::from(xi), i64::from(yi));
    if a == b && a == c && a == d {
        return colour(pm, a);
    }
    let tx = ((sx >> 8) & 0xff) as u32;
    let ty = ((sy >> 8) & 0xff) as u32;
    let weights = [
        (256 - tx) * (256 - ty),
        tx * (256 - ty),
        (256 - tx) * ty,
        tx * ty,
    ];
    let colours = [colour(pm, a), colour(pm, b), colour(pm, c), colour(pm, d)];
    let mut out = [0u32; 4];
    for (colour, weight) in colours.iter().zip(weights) {
        for (o, v) in out.iter_mut().zip(colour) {
            *o += v * weight;
        }
    }
    out.map(|v| (v + 32_768) >> 16)
}

/// 16.16 fixed point.
fn fixed(v: f64) -> i32 {
    (v * 65_536.0)
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn lerp(a: [f64; 2], b: [f64; 2], t: f64) -> [f64; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// Draws one chart over `out` (premultiplied RGBA8); `true` if any pixel was covered.
pub(super) fn composite(
    window: &Window,
    pm: &Premultiplied,
    grid: &[[f64; 2]],
    size: usize,
    cells: usize,
    out: &mut [u8],
) -> bool {
    let step = size as f64 / cells as f64;
    let at = |gx: usize, gy: usize| grid.get(gy * (cells + 1) + gx).copied().unwrap_or([0.0; 2]);
    let shift = [window.origin[0] + 0.5, window.origin[1] + 0.5];
    let mut covered = false;
    for (py, row) in out.chunks_exact_mut(size * 4).enumerate() {
        let fy = (py as f64 + 0.5) / step;
        let gy = (fy.floor() as usize).min(cells - 1);
        let ty = fy - gy as f64;
        for gx in 0..cells {
            let left = lerp(at(gx, gy), at(gx, gy + 1), ty);
            let right = lerp(at(gx + 1, gy), at(gx + 1, gy + 1), ty);
            let first = gx * size / cells;
            let last = (gx + 1) * size / cells;
            let du = [(right[0] - left[0]) / step, (right[1] - left[1]) / step];
            let t0 = (first as f64 + 0.5) - gx as f64 * step;
            let mut sx = fixed(left[0] + du[0] * t0 - shift[0]);
            let mut sy = fixed(left[1] + du[1] * t0 - shift[1]);
            let (dx, dy) = (fixed(du[0]), fixed(du[1]));
            let Some(pixels) = row.get_mut(first * 4..last * 4) else {
                continue;
            };
            for pixel in pixels.as_chunks_mut::<4>().0 {
                let src = sample(window, pm, sx, sy);
                sx = sx.wrapping_add(dx);
                sy = sy.wrapping_add(dy);
                if src[3] == 0 {
                    continue;
                }
                covered = true;
                if src[3] >= 255 {
                    *pixel = src.map(|v| v.min(255) as u8);
                    continue;
                }
                let keep = 255 - src[3];
                for (p, s) in pixel.iter_mut().zip(src) {
                    *p = (s + (u32::from(*p) * keep + 127) / 255).min(255) as u8;
                }
            }
        }
    }
    covered
}

/// Premultiplied RGBA8 to straight alpha, in place.
pub(super) fn unpremultiply(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a == 0 || a == 255 {
            continue;
        }
        for c in &mut p[..3] {
            *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
        }
    }
}

/// Copies colour from opaque neighbours into fully transparent pixels next to them, twice, so
/// bilinear filtering and mipmapping of straight-alpha textures do not pull black into chart
/// edges. Alpha is left at zero.
pub(super) fn bleed_edges(rgba: &mut [u8], size: usize) {
    if !rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0) {
        return;
    }
    for _ in 0..2 {
        let source = rgba.to_vec();
        let opaque = |x: usize, y: usize| -> Option<[u8; 3]> {
            let at = (y * size + x) * 4;
            match source.get(at..at + 4) {
                Some(&[r, g, b, a]) if a > 0 => Some([r, g, b]),
                _ => None,
            }
        };
        for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if pixel[3] != 0 {
                continue;
            }
            let (x, y) = (i % size, i / size);
            let neighbours = [
                (x.wrapping_sub(1), y),
                (x + 1, y),
                (x, y.wrapping_sub(1)),
                (x, y + 1),
            ];
            if let Some(rgb) = neighbours
                .into_iter()
                .filter(|&(nx, ny)| nx < size && ny < size)
                .find_map(|(nx, ny)| opaque(nx, ny))
            {
                pixel[..3].copy_from_slice(&rgb);
                pixel[3] = 0;
            }
        }
    }
}
