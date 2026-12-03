//! Exact `S^2` / `SO(3)` frustum and horizon-plane culling + hierarchical quadtree LOD for
//! chart-pack raster sheets on the globe.

use cgmath::{InnerSpace, Matrix4, Vector3, Vector4};
use maplibre_chartpack::format::{ChartMeta, PackMetadata, TileKey};
use rustc_hash::FxHashSet;

use super::MAX_TOTAL_VISIBLE_TILES;
use crate::{custom_layer::CustomLayerContext, projection::globe::angular_radians_to_unit_sphere};

/// Inward-pointing reversed-Z WebGPU frustum planes plus the visible-hemisphere horizon plane
/// extracted directly from [`CustomLayerContext::projection`].
pub(super) struct GlobeFrustumView {
    globe: Matrix4<f64>,
    viewport: [f64; 2],
    planes: [Vector4<f64>; 7],
}

impl GlobeFrustumView {
    pub(super) fn from_context(ctx: &CustomLayerContext<'_>) -> Self {
        let globe = Matrix4::from(ctx.projection.main_matrix.map(|c| c.map(f64::from)));
        let cols: [[f64; 4]; 4] = globe.into();
        let row = |r: usize| Vector4::new(cols[0][r], cols[1][r], cols[2][r], cols[3][r]);
        let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
        let horizon = Vector4::new(
            f64::from(ctx.projection.clipping_plane[0]),
            f64::from(ctx.projection.clipping_plane[1]),
            f64::from(ctx.projection.clipping_plane[2]),
            f64::from(ctx.projection.clipping_plane[3]),
        );
        let planes = [
            normalize_plane(r3 + r0),
            normalize_plane(r3 - r0),
            normalize_plane(r3 + r1),
            normalize_plane(r3 - r1),
            normalize_plane(r2),
            normalize_plane(r3 - r2),
            normalize_plane(horizon),
        ];
        Self {
            globe,
            viewport: [
                f64::from(ctx.viewport[0].max(1)),
                f64::from(ctx.viewport[1].max(1)),
            ],
            planes,
        }
    }

    fn intersects_sphere(&self, center: Vector3<f64>, radius: f64) -> bool {
        self.planes
            .iter()
            .all(|plane| plane.truncate().dot(center) + plane.w >= -radius)
    }
}

fn normalize_plane(plane: Vector4<f64>) -> Vector4<f64> {
    let mag = plane.truncate().magnitude();
    if mag.is_finite() && mag > 1e-12 {
        plane / mag
    } else {
        Vector4::new(0.0, 0.0, 0.0, 1.0)
    }
}

fn sample_unit_sphere(chart: &ChartMeta, level: u8, px: f64, py: f64) -> Option<Vector3<f64>> {
    let scale = f64::from(1u32 << level);
    let x = chart.origin_m[0] + px * scale * chart.pixel_size_m[0];
    let y = chart.origin_m[1] + py * scale * chart.pixel_size_m[1];
    let (lon, lat) = chart.projection.inverse(x, y);
    if !lon.is_finite() || !lat.is_finite() {
        return None;
    }
    let lat = lat.clamp(-90.0, 90.0);
    Some(angular_radians_to_unit_sphere(
        lon.to_radians(),
        lat.to_radians(),
    ))
}

fn sheet_visible(chart: &ChartMeta, frustum: &GlobeFrustumView) -> bool {
    let Some(coarsest_idx) = chart.levels.len().checked_sub(1) else {
        return false;
    };
    let Some(level_u8) = u8::try_from(coarsest_idx).ok() else {
        return false;
    };
    let level = &chart.levels[coarsest_idx];
    let (w, h) = (f64::from(level.width), f64::from(level.height));
    if w <= 0.0 || h <= 0.0 {
        return false;
    }
    const GRID: usize = 5;
    let mut grid = [None; GRID * GRID];
    let mut sum = Vector3::new(0.0, 0.0, 0.0);
    let mut count = 0_usize;
    for j in 0..GRID {
        let py = h * (j as f64) / ((GRID - 1) as f64);
        for i in 0..GRID {
            let px = w * (i as f64) / ((GRID - 1) as f64);
            if let Some(p) = sample_unit_sphere(chart, level_u8, px, py) {
                grid[j * GRID + i] = Some(p);
                sum += p;
                count += 1;
            }
        }
    }
    if count == 0 {
        return false;
    }
    let center = sum / (count as f64);
    let mut max_r = 0.0_f64;
    for p in grid.iter().flatten() {
        max_r = max_r.max((*p - center).magnitude());
    }
    let mut max_adj_chord = 0.0_f64;
    for j in 0..GRID {
        for i in 0..GRID {
            if let Some(a) = grid[j * GRID + i] {
                if i + 1 < GRID
                    && let Some(b) = grid[j * GRID + (i + 1)]
                {
                    max_adj_chord = max_adj_chord.max((a - b).magnitude());
                }
                if j + 1 < GRID
                    && let Some(b) = grid[(j + 1) * GRID + i]
                {
                    max_adj_chord = max_adj_chord.max((a - b).magnitude());
                }
            }
        }
    }
    let sagitta = 0.5 * max_adj_chord * max_adj_chord;
    let radius = max_r * 1.05 + 0.5 * max_adj_chord + sagitta + 0.01;
    frustum.intersects_sphere(center, radius)
}

fn tile_sphere_bounds(
    chart: &ChartMeta,
    level: u8,
    bounds: [f64; 4],
) -> Option<(Vector3<f64>, f64, [Option<Vector3<f64>>; 5])> {
    let [x0, y0, x1, y1] = bounds;
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let samples = [
        sample_unit_sphere(chart, level, x0, y0),
        sample_unit_sphere(chart, level, x1, y0),
        sample_unit_sphere(chart, level, x0, y1),
        sample_unit_sphere(chart, level, x1, y1),
        sample_unit_sphere(chart, level, cx, cy),
    ];
    let mut sum = Vector3::new(0.0, 0.0, 0.0);
    let mut count = 0_usize;
    for p in samples.iter().flatten() {
        sum += *p;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let center = sum / (count as f64);
    let mut edge_r = 0.0_f64;
    for p in samples.iter().flatten() {
        edge_r = edge_r.max((*p - center).magnitude());
    }
    let sagitta = 0.5 * edge_r * edge_r;
    let radius = edge_r * 1.12 + sagitta + 0.004;
    Some((center, radius, samples))
}

fn needs_subdivision(
    level: u8,
    texel_span: f64,
    samples: &[Option<Vector3<f64>>; 5],
    frustum: &GlobeFrustumView,
) -> bool {
    if level == 0 {
        return false;
    }
    let mut screen = [None; 5];
    for (idx, sample) in samples.iter().enumerate() {
        let Some(p) = sample else {
            return true;
        };
        let clip = frustum.globe * Vector4::new(p.x, p.y, p.z, 1.0);
        if !clip.w.is_finite() || clip.w <= 1e-4 {
            return true;
        }
        let sx = (clip.x / clip.w + 1.0) * 0.5 * frustum.viewport[0];
        let sy = (1.0 - clip.y / clip.w) * 0.5 * frustum.viewport[1];
        if !sx.is_finite() || !sy.is_finite() {
            return true;
        }
        screen[idx] = Some((sx, sy));
    }
    let (Some(tl), Some(tr), Some(bl), Some(br), Some(ctr)) =
        (screen[0], screen[1], screen[2], screen[3], screen[4])
    else {
        return true;
    };
    let dist = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
    let span = dist(tl, tr)
        .max(dist(bl, br))
        .max(dist(tl, bl))
        .max(dist(tr, br))
        .max(dist(tl, ctr) * 2.0)
        .max(dist(br, ctr) * 2.0);
    span > texel_span * std::f64::consts::SQRT_2
}

fn descend_tile(
    chart: &ChartMeta,
    chart_index: u32,
    level: u8,
    (col, row): (u32, u32),
    frustum: &GlobeFrustumView,
    out: &mut Vec<TileKey>,
) {
    let Some(level_meta) = chart.levels.get(usize::from(level)) else {
        return;
    };
    let t = f64::from(chart.tile_size.max(1));
    let x0 = f64::from(col) * t;
    let y0 = f64::from(row) * t;
    let x1 = (x0 + t).min(f64::from(level_meta.width));
    let y1 = (y0 + t).min(f64::from(level_meta.height));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let Some((center, radius, samples)) = tile_sphere_bounds(chart, level, [x0, y0, x1, y1]) else {
        return;
    };
    if !frustum.intersects_sphere(center, radius) {
        return;
    }
    let texel_span = (x1 - x0).max(y1 - y0);
    if level > 0 && needs_subdivision(level, texel_span, &samples, frustum) {
        let child_level = level - 1;
        if let Some(child_meta) = chart.levels.get(usize::from(child_level)) {
            for dy in 0..2_u32 {
                let crow = row.saturating_mul(2).saturating_add(dy);
                if crow >= child_meta.rows {
                    continue;
                }
                for dx in 0..2_u32 {
                    let ccol = col.saturating_mul(2).saturating_add(dx);
                    if ccol >= child_meta.cols {
                        continue;
                    }
                    descend_tile(chart, chart_index, child_level, (ccol, crow), frustum, out);
                }
            }
            return;
        }
    }
    out.push(TileKey {
        chart: chart_index,
        level,
        col,
        row,
    });
}

fn coarsen_to_budget(meta: &PackMetadata, keys: &mut Vec<TileKey>) {
    while keys.len() > MAX_TOTAL_VISIBLE_TILES {
        let mut finest: Option<(u32, u8)> = None;
        let mut counts: rustc_hash::FxHashMap<(u32, u8), usize> = Default::default();
        for k in keys.iter() {
            let Some(chart) = meta.charts.get(k.chart as usize) else {
                continue;
            };
            if usize::from(k.level) + 1 >= chart.levels.len() {
                continue;
            }
            *counts.entry((k.chart, k.level)).or_insert(0) += 1;
        }
        let mut best_count = 0_usize;
        for (&(chart, level), &count) in &counts {
            let better = match finest {
                None => true,
                Some((_, best_lvl)) => {
                    level < best_lvl || (level == best_lvl && count > best_count)
                }
            };
            if better {
                finest = Some((chart, level));
                best_count = count;
            }
        }
        let Some((target_chart, target_level)) = finest else {
            break;
        };
        let mut seen: FxHashSet<TileKey> = FxHashSet::default();
        let mut next = Vec::with_capacity(keys.len());
        for &k in keys.iter() {
            let mapped = if k.chart == target_chart && k.level == target_level {
                super::parent(meta, k).unwrap_or(k)
            } else {
                k
            };
            if seen.insert(mapped) {
                next.push(mapped);
            }
        }
        if next.len() >= keys.len() {
            break;
        }
        *keys = next;
    }
}

/// Chooses visible tiles directly against the 3D globe frustum and horizon plane, descending
/// per-tile quadtrees until projected screen size fits source texels.
pub(in crate::layers::chartpack) fn visible_tiles_globe(
    meta: &PackMetadata,
    ctx: &CustomLayerContext<'_>,
) -> Vec<TileKey> {
    let frustum = GlobeFrustumView::from_context(ctx);
    let mut keys = Vec::new();
    for (index, chart) in meta.charts.iter().enumerate() {
        let Ok(chart_index) = u32::try_from(index) else {
            continue;
        };
        if !sheet_visible(chart, &frustum) {
            continue;
        }
        let Some(coarsest) = chart
            .levels
            .len()
            .checked_sub(1)
            .and_then(|l| u8::try_from(l).ok())
        else {
            continue;
        };
        let coarsest_meta = &chart.levels[usize::from(coarsest)];
        for row in 0..coarsest_meta.rows {
            for col in 0..coarsest_meta.cols {
                descend_tile(
                    chart,
                    chart_index,
                    coarsest,
                    (col, row),
                    &frustum,
                    &mut keys,
                );
            }
        }
    }
    coarsen_to_budget(meta, &mut keys);
    keys
}
