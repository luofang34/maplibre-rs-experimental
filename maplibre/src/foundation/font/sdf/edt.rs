//! Thread-local `f32` Felzenszwalb & Huttenlocher 2D EDT scratch buffers and SDF conversion.

use std::cell::RefCell;

#[cfg(feature = "font-shaping")]
use super::Segment;
use super::{SDF_CUTOFF, SDF_RADIUS};

/// Sentinel squared distance for `f32` EDT (`(512 + 6)^2 * 2 = 536_648 << 2^24`, exact).
const EDT_INF: f32 = 1.0e9;
#[cfg(target_arch = "wasm32")]
const SCRATCH_MAX_PIXELS: usize = 48 * 48;
#[cfg(not(target_arch = "wasm32"))]
const SCRATCH_MAX_PIXELS: usize = 64 * 64;
const SCRATCH_MAX_DIM: usize = 128;
#[cfg(feature = "font-shaping")]
const SCRATCH_MAX_COMMANDS: usize = 256;

#[derive(Default)]
pub(super) struct EdtBuffers {
    grid_outer: Vec<f32>,
    grid_inner: Vec<f32>,
    transposed: Vec<f32>,
    d: Vec<f32>,
    v: Vec<usize>,
    z: Vec<f32>,
}

impl EdtBuffers {
    #[inline(always)]
    fn prepare_1d(&mut self, max_len: usize, total: usize) {
        if self.transposed.len() < total {
            self.transposed.resize(total, 0.0);
        }
        if self.d.len() < max_len {
            self.d.resize(max_len, 0.0);
        }
        if self.v.len() < max_len {
            self.v.resize(max_len, 0);
        }
        if self.z.len() <= max_len {
            self.z.resize(max_len + 1, 0.0);
        }
    }

    fn trim(&mut self) {
        trim_vec(&mut self.grid_outer, SCRATCH_MAX_PIXELS);
        trim_vec(&mut self.grid_inner, SCRATCH_MAX_PIXELS);
        trim_vec(&mut self.transposed, SCRATCH_MAX_PIXELS);
        trim_vec(&mut self.d, SCRATCH_MAX_DIM);
        trim_vec(&mut self.v, SCRATCH_MAX_DIM);
        trim_vec(&mut self.z, SCRATCH_MAX_DIM + 1);
    }
}

#[derive(Default)]
pub(super) struct EdtScratch {
    pub(super) buffers: EdtBuffers,
    #[cfg(any(feature = "font-shaping", target_arch = "wasm32"))]
    pub(super) coverage: Vec<f32>,
    #[cfg(feature = "font-shaping")]
    pub(super) commands: Vec<Segment>,
}

impl EdtScratch {
    fn trim(&mut self) {
        self.buffers.trim();
        #[cfg(any(feature = "font-shaping", target_arch = "wasm32"))]
        trim_vec(&mut self.coverage, SCRATCH_MAX_PIXELS);
        #[cfg(feature = "font-shaping")]
        trim_vec(&mut self.commands, SCRATCH_MAX_COMMANDS);
    }
}

#[inline(always)]
fn trim_vec<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to(max_cap);
    }
}

thread_local! {
    static EDT_SCRATCH: RefCell<EdtScratch> = RefCell::new(EdtScratch::default());
}

pub(super) fn with_edt_scratch<R>(f: impl FnOnce(&mut EdtScratch) -> R) -> R {
    EDT_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let out = f(&mut scratch);
        scratch.trim();
        out
    })
}

/// Fills thread-local coverage scratch via `fill` and converts to an SDF bitmap when `fill` returns `true`.
#[cfg(target_arch = "wasm32")]
pub(super) fn with_coverage_to_sdf(
    width: usize,
    height: usize,
    fill: impl FnOnce(&mut Vec<f32>) -> bool,
) -> Option<Vec<u8>> {
    let total = width.checked_mul(height)?;
    with_edt_scratch(|scratch| {
        scratch.coverage.clear();
        scratch.coverage.reserve(total);
        if !fill(&mut scratch.coverage) || scratch.coverage.len() < total {
            return None;
        }
        Some(coverage_to_sdf_fields(
            &scratch.coverage,
            width,
            height,
            &mut scratch.buffers,
        ))
    })
}

/// Converts subpixel `[0, 1]` coverage values into an 8-bit TinySDF bitmap.
#[cfg(any(feature = "svg-sprites", test))]
pub(crate) fn coverage_to_sdf(coverage: &[f32], width: usize, height: usize) -> Vec<u8> {
    with_edt_scratch(|scratch| {
        coverage_to_sdf_fields(coverage, width, height, &mut scratch.buffers)
    })
}

pub(super) fn coverage_to_sdf_fields(
    coverage: &[f32],
    width: usize,
    height: usize,
    buffers: &mut EdtBuffers,
) -> Vec<u8> {
    let Some(total) = width.checked_mul(height) else {
        return Vec::new();
    };
    if total == 0 || coverage.len() < total {
        return Vec::new();
    }
    buffers.grid_outer.resize(total, EDT_INF);
    buffers.grid_inner.resize(total, 0.0);
    let inv_255 = 1.0_f32 / 255.0;
    for ((&alpha, outer), inner) in coverage
        .iter()
        .zip(buffers.grid_outer.iter_mut())
        .zip(buffers.grid_inner.iter_mut())
        .take(total)
    {
        // Quantize to 8-bit coverage (matching Canvas 2D + TinySDF) so `f32` scanline residuals
        // never seed false contour boundaries across empty padding or solid interiors.
        let quantized = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        if quantized == 0 {
            *outer = EDT_INF;
            *inner = 0.0;
        } else if quantized == u8::MAX {
            *outer = 0.0;
            *inner = EDT_INF;
        } else {
            let delta = 0.5 - f32::from(quantized) * inv_255;
            *outer = if delta > 0.0 { delta * delta } else { 0.0 };
            *inner = if delta < 0.0 { delta * delta } else { 0.0 };
        }
    }

    let mut outer_grid = std::mem::take(&mut buffers.grid_outer);
    let mut inner_grid = std::mem::take(&mut buffers.grid_inner);
    edt_2d(&mut outer_grid, width, height, buffers);
    edt_2d(&mut inner_grid, width, height, buffers);

    let edge = 1.0_f32 - SDF_CUTOFF;
    let inv_radius = 1.0_f32 / SDF_RADIUS;
    let out = outer_grid
        .iter()
        .zip(inner_grid.iter())
        .take(total)
        .map(|(&outer, &inner)| {
            let dist = outer.sqrt() - inner.sqrt();
            ((edge - dist * inv_radius) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8
        })
        .collect();
    buffers.grid_outer = outer_grid;
    buffers.grid_inner = inner_grid;
    out
}

/// In-place 2D squared Euclidean distance transform (Felzenszwalb & Huttenlocher 2012).
#[expect(
    clippy::indexing_slicing,
    reason = "2D EDT scratch buffers are sized from checked width * height and max(width, height)"
)]
#[cfg_attr(maplibre_wasm_opt_speed, optimize(speed))]
fn edt_2d(grid: &mut [f32], width: usize, height: usize, buffers: &mut EdtBuffers) {
    let Some(total) = width.checked_mul(height) else {
        return;
    };
    let max_len = width.max(height);
    if max_len == 0 || grid.len() < total {
        return;
    }
    buffers.prepare_1d(max_len, total);

    for y in 0..height {
        let row = y * width;
        edt_1d(
            &grid[row..row + width],
            &mut buffers.d[..width],
            &mut buffers.v[..width],
            &mut buffers.z[..=width],
        );
        for (x, &val) in buffers.d[..width].iter().enumerate() {
            buffers.transposed[x * height + y] = val;
        }
    }
    for x in 0..width {
        let col = x * height;
        edt_1d(
            &buffers.transposed[col..col + height],
            &mut buffers.d[..height],
            &mut buffers.v[..height],
            &mut buffers.z[..=height],
        );
        for (y, &val) in buffers.d[..height].iter().enumerate() {
            grid[y * width + x] = val;
        }
    }
}

#[inline(always)]
#[expect(
    clippy::indexing_slicing,
    reason = "1D EDT hull stack enforces 0 <= k <= q < n with output/scratch lengths checked up front"
)]
fn edt_1d(f: &[f32], d: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 || d.len() < n || v.len() < n || z.len() <= n {
        return;
    }
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    let mut k = 0usize;
    for q in 1..n {
        let qf = q as f32;
        let fq_q2 = f[q] + qf * qf;
        let s = loop {
            let vk = v[k];
            let vkf = vk as f32;
            let num = fq_q2 - (f[vk] + vkf * vkf);
            let denom = qf - vkf;
            if k == 0 || num > 2.0 * z[k] * denom {
                break (num * 0.5) / denom;
            }
            k -= 1;
        };
        k += 1;
        v[k] = q;
        z[k] = s.max(z[k - 1]);
        z[k + 1] = f32::INFINITY;
    }

    k = 0;
    for (q, out) in d.iter_mut().enumerate() {
        let qf = q as f32;
        while z[k + 1] < qf {
            k += 1;
        }
        let vk = v[k];
        let delta = qf - vk as f32;
        *out = delta * delta + f[vk];
    }
}
