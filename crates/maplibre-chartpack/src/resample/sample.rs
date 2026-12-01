//! Per-pixel sampling for [`super::render`].

use super::{ChartPlan, DecodedTiles};
use crate::format::{ChartMeta, LevelMeta};

/// The plan's tiles copied into one contiguous index plane.
pub(super) struct Window {
    indices: Vec<u8>,
    width: usize,
    height: usize,
    /// Level pixel coordinates of the window's top-left pixel.
    origin: [f64; 2],
    /// Pixels of the level that exist; samples beyond them are transparent.
    level_extent: [f64; 2],
    transparent: u8,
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
        let mut indices = vec![chart.transparent_index; width * height];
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
        Self {
            indices,
            width,
            height,
            origin: [
                f64::from(plan.origin[0]) * t as f64,
                f64::from(plan.origin[1]) * t as f64,
            ],
            level_extent: [f64::from(level.width), f64::from(level.height)],
            transparent: chart.transparent_index,
        }
    }

    fn index_at(&self, x: i64, y: i64) -> u8 {
        let lx = x as f64 + self.origin[0];
        let ly = y as f64 + self.origin[1];
        if x < 0 || y < 0 || lx >= self.level_extent[0] || ly >= self.level_extent[1] {
            return self.transparent;
        }
        let (x, y) = (x as usize, y as usize);
        if x >= self.width || y >= self.height {
            return self.transparent;
        }
        self.indices
            .get(y * self.width + x)
            .copied()
            .unwrap_or(self.transparent)
    }
}

fn lerp(a: [f64; 2], b: [f64; 2], t: f64) -> [f64; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// Draws one chart over `accum` (premultiplied RGBA in `[0, 1]`); `true` if any pixel was covered.
pub(super) fn composite(
    window: &Window,
    lut: &[[u8; 4]; 256],
    grid: &[[f64; 2]],
    size: usize,
    cells: usize,
    accum: &mut [[f32; 4]],
) -> bool {
    let step = size as f64 / cells as f64;
    let at = |gx: usize, gy: usize| grid.get(gy * (cells + 1) + gx).copied().unwrap_or([0.0; 2]);
    let mut covered = false;
    for (py, row) in accum.chunks_exact_mut(size).enumerate() {
        let fy = (py as f64 + 0.5) / step;
        let gy = (fy.floor() as usize).min(cells - 1);
        let ty = fy - gy as f64;
        for (px, out) in row.iter_mut().enumerate() {
            let fx = (px as f64 + 0.5) / step;
            let gx = (fx.floor() as usize).min(cells - 1);
            let tx = fx - gx as f64;
            let top = lerp(at(gx, gy), at(gx + 1, gy), tx);
            let bottom = lerp(at(gx, gy + 1), at(gx + 1, gy + 1), tx);
            let [sx, sy] = lerp(top, bottom, ty);
            let src = bilinear(window, lut, sx - window.origin[0], sy - window.origin[1]);
            if src[3] > 0.0 {
                covered = true;
                let keep = 1.0 - src[3];
                for (o, s) in out.iter_mut().zip(src) {
                    *o = s + *o * keep;
                }
            }
        }
    }
    covered
}

/// Premultiplied RGBA in `[0, 1]` at window coordinates (`x`, `y`), pixel centres at `.5`.
fn bilinear(window: &Window, lut: &[[u8; 4]; 256], x: f64, y: f64) -> [f32; 4] {
    let (fx, fy) = (x - 0.5, y - 0.5);
    let (x0, y0) = (fx.floor(), fy.floor());
    let (tx, ty) = ((fx - x0) as f32, (fy - y0) as f32);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let mut out = [0f32; 4];
    for (dx, dy, w) in [
        (0, 0, (1.0 - tx) * (1.0 - ty)),
        (1, 0, tx * (1.0 - ty)),
        (0, 1, (1.0 - tx) * ty),
        (1, 1, tx * ty),
    ] {
        if w <= 0.0 {
            continue;
        }
        let colour = lut
            .get(usize::from(window.index_at(x0 + dx, y0 + dy)))
            .copied()
            .unwrap_or([0; 4]);
        let alpha = f32::from(colour[3]) / 255.0 * w;
        for (o, c) in out.iter_mut().zip(colour).take(3) {
            *o += f32::from(c) / 255.0 * alpha;
        }
        out[3] += alpha;
    }
    out
}

/// Premultiplied float accumulation to straight-alpha RGBA8.
pub(super) fn to_rgba8(accum: &[[f32; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(accum.len() * 4);
    for p in accum {
        let a = p[3].clamp(0.0, 1.0);
        let unpremultiply = if a > 0.0 { 1.0 / a } else { 0.0 };
        for c in &p[..3] {
            out.push(((c * unpremultiply).clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        }
        out.push((a * 255.0 + 0.5) as u8);
    }
    out
}
