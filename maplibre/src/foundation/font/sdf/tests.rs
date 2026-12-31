use super::{coverage_to_sdf, SDF_CUTOFF, SDF_RADIUS};

const REF_INF: f64 = 1.0e12;

fn reference_edt_1d(f: &[f64], d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    let mut k = 0usize;
    for q in 1..n {
        let qf = q as f64;
        let s = loop {
            let vk = v[k];
            let vkf = vk as f64;
            let intersect = ((f[q] + qf * qf) - (f[vk] + vkf * vkf)) / (2.0 * (qf - vkf));
            if intersect > z[k] || k == 0 {
                break intersect;
            }
            k -= 1;
        };
        k += 1;
        v[k] = q;
        z[k] = s.max(z[k - 1]);
        z[k + 1] = f64::INFINITY;
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate() {
        let qf = q as f64;
        while z[k + 1] < qf {
            k += 1;
        }
        let delta = qf - v[k] as f64;
        *out = delta * delta + f[v[k]];
    }
}

fn reference_edt_2d(grid: &mut [f64], width: usize, height: usize) {
    let max_len = width.max(height);
    let mut f = vec![0.0_f64; max_len];
    let mut d = vec![0.0_f64; max_len];
    let mut v = vec![0usize; max_len];
    let mut z = vec![0.0_f64; max_len + 1];
    for y in 0..height {
        let row = y * width;
        f[..width].copy_from_slice(&grid[row..row + width]);
        reference_edt_1d(
            &f[..width],
            &mut d[..width],
            &mut v[..width],
            &mut z[..=width],
        );
        grid[row..row + width].copy_from_slice(&d[..width]);
    }
    for x in 0..width {
        for y in 0..height {
            f[y] = grid[y * width + x];
        }
        reference_edt_1d(
            &f[..height],
            &mut d[..height],
            &mut v[..height],
            &mut z[..=height],
        );
        for y in 0..height {
            grid[y * width + x] = d[y];
        }
    }
}

fn reference_coverage_to_sdf(coverage: &[f32], width: usize, height: usize) -> Vec<u8> {
    let total = width * height;
    let mut outer = vec![REF_INF; total];
    let mut inner = vec![0.0_f64; total];
    for ((&alpha, o), i) in coverage.iter().zip(outer.iter_mut()).zip(inner.iter_mut()) {
        let q = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        if q == 0 {
            *o = REF_INF;
            *i = 0.0;
        } else if q == u8::MAX {
            *o = 0.0;
            *i = REF_INF;
        } else {
            let delta = 0.5 - f64::from(q) / 255.0;
            *o = if delta > 0.0 { delta * delta } else { 0.0 };
            *i = if delta < 0.0 { delta * delta } else { 0.0 };
        }
    }
    reference_edt_2d(&mut outer, width, height);
    reference_edt_2d(&mut inner, width, height);
    let edge = f64::from(1.0 - SDF_CUTOFF);
    let radius = f64::from(SDF_RADIUS);
    outer
        .iter()
        .zip(inner.iter())
        .map(|(&o, &i)| {
            ((edge - (o.sqrt() - i.sqrt()) / radius) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8
        })
        .collect()
}

fn assert_within_one_lsb(name: &str, coverage: &[f32], width: usize, height: usize) {
    let got = coverage_to_sdf(coverage, width, height);
    let expected = reference_coverage_to_sdf(coverage, width, height);
    assert_eq!(got.len(), expected.len(), "{name}: bitmap length mismatch");
    let max_diff = got
        .iter()
        .zip(expected.iter())
        .map(|(&a, &b)| a.abs_diff(b))
        .max()
        .unwrap_or(0);
    assert!(max_diff <= 1, "{name}: max_diff={max_diff} exceeded 1 LSB");
}

#[test]
fn f32_sdf_matches_f64_reference_on_synthetic_shapes() {
    assert_within_one_lsb("empty", &vec![0.0; 16 * 16], 16, 16);
    assert_within_one_lsb("solid", &vec![1.0; 16 * 16], 16, 16);

    let (w, h) = (37, 19);
    let mut rect = vec![0.0_f32; w * h];
    for y in 4..15 {
        for x in 6..30 {
            rect[y * w + x] = 1.0;
        }
    }
    assert_within_one_lsb("non_square_rect", &rect, w, h);

    let mut cross = vec![0.0_f32; 24 * 24];
    for i in 4..20 {
        cross[12 * 24 + i] = 1.0;
        cross[i * 24 + 12] = 1.0;
    }
    assert_within_one_lsb("thin_cross", &cross, 24, 24);

    let (cw, ch) = (32, 32);
    let mut aa_circle = vec![0.0_f32; cw * ch];
    for y in 0..ch {
        for x in 0..cw {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let r = (dx * dx + dy * dy).sqrt();
            aa_circle[y * cw + x] = (9.5 - r).clamp(0.0, 1.0);
        }
    }
    assert_within_one_lsb("aa_circle", &aa_circle, cw, ch);

    let mut diagonal = vec![0.0_f32; 28 * 28];
    for y in 0..28 {
        for x in 0..28 {
            let d = (x as f32 - y as f32).abs();
            diagonal[y * 28 + x] = (1.5 - d).clamp(0.0, 1.0);
        }
    }
    assert_within_one_lsb("aa_diagonal", &diagonal, 28, 28);
}

#[test]
fn large_glyph_sdf_trims_scratch_and_matches_reference() {
    let (w, h) = (96, 80);
    let mut ring = vec![0.0_f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - 48.0;
            let dy = y as f32 - 40.0;
            let r = (dx * dx + dy * dy).sqrt();
            ring[y * w + x] = (4.0 - (r - 22.0).abs()).clamp(0.0, 1.0);
        }
    }
    assert_within_one_lsb("large_aa_ring", &ring, w, h);
    let small = vec![0.0_f32; 12 * 12];
    assert_within_one_lsb("small_after_large", &small, 12, 12);
}
