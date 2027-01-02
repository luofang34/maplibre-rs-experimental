//! 3D projected hit-testing and terrain occlusion for raised lines (`LineString3d` and legacy
//! `paint.line-elevation` layers).

use super::{
    ground,
    occlusion::{is_depth_occluded_by_terrain, terrain_depth_at_pixel, OcclusionContext},
    order::Candidate,
    surface::{sample_ground_elevation, ScreenQuery},
    tiles::QueryTile,
};
use crate::{
    io::geometry_index::{ExactGeometry, IndexedGeometry, IndexedLine3d},
    render::resolved_view::ProjectedWindowPoint,
    style::{
        layer::{ElevationDatum, LayerPaint},
        line_stroke::{LinePitchAlignment, LineStroke},
    },
    vector::tessellation::LineElevationOptions,
};

struct LineStyleParams {
    half_width_px: f64,
    offset_px: f64,
    translate_world: [f64; 2],
    viewport_aligned: bool,
    perspective_viewport: bool,
    has_legacy_elev: bool,
}

impl LineStyleParams {
    fn from_candidate(
        candidate: &Candidate<'_>,
        geometry: &IndexedGeometry<f64>,
        zoom: f64,
    ) -> Self {
        let (half_width_px, offset_px, has_legacy_elev) = match &candidate.layer.paint {
            Some(LayerPaint::Line(paint)) => {
                let [hw, off] = ground::line_reach(paint, &geometry.properties, zoom);
                (hw, off, paint.line_elevation.is_some())
            }
            _ => (0.5, 0.0, false),
        };
        let alignment =
            LineStroke::of_layer(candidate.layer).resolved_pitch_alignment(has_legacy_elev);
        let viewport_aligned = alignment == LinePitchAlignment::Viewport;
        Self {
            half_width_px,
            offset_px,
            translate_world: candidate.translate,
            viewport_aligned,
            perspective_viewport: viewport_aligned && !has_legacy_elev,
            has_legacy_elev,
        }
    }
}

/// Returns the closest unoccluded normalized depth when `geometry` (as an elevated line) meets
/// `screen`, or `None` if it misses or sits behind terrain.
pub(super) fn raised_line_depth(
    geometry: &IndexedGeometry<f64>,
    tile: &QueryTile,
    candidate: &Candidate<'_>,
    screen: ScreenQuery,
    occlusion: OcclusionContext<'_>,
    zoom: f64,
) -> Option<f64> {
    let params = LineStyleParams::from_candidate(candidate, geometry, zoom);
    let runs = extract_world_runs(geometry, tile, candidate, &params, occlusion, zoom)?;
    let center_w = occlusion.resolved.center_clip_w().max(1e-6);
    let world_per_px = tile.units_per_pixel * tile.world_per_unit;
    let mut best: Option<f64> = None;
    for run in runs {
        if let Some(depth) = hit_run(&run, &params, screen, occlusion, (center_w, world_per_px)) {
            best = Some(best.map_or(depth, |prev| prev.min(depth)));
        }
    }
    best
}

type ElevatedRun = Vec<([f64; 2], f64)>;

fn extract_world_runs(
    geometry: &IndexedGeometry<f64>,
    tile: &QueryTile,
    candidate: &Candidate<'_>,
    params: &LineStyleParams,
    occlusion: OcclusionContext<'_>,
    zoom: f64,
) -> Option<Vec<ElevatedRun>> {
    let to_world = |x: f64, y: f64| {
        [
            tile.origin[0] + x * tile.world_per_unit + params.translate_world[0],
            tile.origin[1] + y * tile.world_per_unit + params.translate_world[1],
        ]
    };
    match &geometry.exact {
        ExactGeometry::LineString3d(line3d) => {
            Some(vec![resolve_line3d_run(line3d, to_world, occlusion)])
        }
        ExactGeometry::LineString(line) if params.has_legacy_elev => {
            let paint = match &candidate.layer.paint {
                Some(LayerPaint::Line(p)) => p,
                _ => return None,
            };
            let opts = LineElevationOptions::for_paint(paint, zoom)?;
            let pts: Vec<[f64; 2]> = line.0.iter().map(|c| to_world(c.x, c.y)).collect();
            Some(vec![resolve_legacy_run(&pts, &opts, geometry, occlusion)])
        }
        ExactGeometry::Polygon(poly) if params.has_legacy_elev => {
            let paint = match &candidate.layer.paint {
                Some(LayerPaint::Line(p)) => p,
                _ => return None,
            };
            let opts = LineElevationOptions::for_paint(paint, zoom)?;
            let mut runs = Vec::with_capacity(1 + poly.interiors().len());
            let outer: Vec<[f64; 2]> = poly
                .exterior()
                .0
                .iter()
                .map(|c| to_world(c.x, c.y))
                .collect();
            runs.push(resolve_legacy_run(&outer, &opts, geometry, occlusion));
            for inner in poly.interiors() {
                let pts: Vec<[f64; 2]> = inner.0.iter().map(|c| to_world(c.x, c.y)).collect();
                runs.push(resolve_legacy_run(&pts, &opts, geometry, occlusion));
            }
            Some(runs)
        }
        _ => None,
    }
}

fn resolve_line3d_run(
    line3d: &IndexedLine3d,
    to_world: impl Fn(f64, f64) -> [f64; 2],
    occlusion: OcclusionContext<'_>,
) -> Vec<([f64; 2], f64)> {
    line3d
        .coords
        .0
        .iter()
        .zip(line3d.heights.iter())
        .map(|(c, &z)| {
            let wp = to_world(c.x, c.y);
            let ground = if line3d.ground_relative {
                sample_ground_elevation(
                    occlusion.world,
                    occlusion.resolved,
                    occlusion.terrain_index,
                    wp,
                )
            } else {
                0.0
            };
            (wp, ground + f64::from(z))
        })
        .collect()
}

fn resolve_legacy_run(
    pts: &[[f64; 2]],
    opts: &LineElevationOptions,
    geometry: &IndexedGeometry<f64>,
    occlusion: OcclusionContext<'_>,
) -> Vec<([f64; 2], f64)> {
    let (raw_m, datum, clearance) = opts.evaluate(&geometry.properties);
    let centroid_ground = if datum == ElevationDatum::CentroidAgl && !pts.is_empty() {
        let sum = pts
            .iter()
            .fold([0.0, 0.0], |acc, p| [acc[0] + p[0], acc[1] + p[1]]);
        let mid = [sum[0] / pts.len() as f64, sum[1] / pts.len() as f64];
        sample_ground_elevation(
            occlusion.world,
            occlusion.resolved,
            occlusion.terrain_index,
            mid,
        )
    } else {
        0.0
    };
    pts.iter()
        .map(|&wp| {
            let vertex_ground = if datum == ElevationDatum::VertexAgl || clearance.is_some() {
                sample_ground_elevation(
                    occlusion.world,
                    occlusion.resolved,
                    occlusion.terrain_index,
                    wp,
                )
            } else {
                0.0
            };
            let base = match datum {
                ElevationDatum::Msl => 0.0,
                ElevationDatum::CentroidAgl => centroid_ground,
                ElevationDatum::VertexAgl => vertex_ground,
            };
            let mut elev = f64::from(raw_m) + base;
            if let Some(min_agl) = clearance {
                elev = elev.max(vertex_ground + f64::from(min_agl));
            }
            (wp, elev)
        })
        .collect()
}

fn hit_run(
    run: &[([f64; 2], f64)],
    params: &LineStyleParams,
    screen: ScreenQuery,
    occlusion: OcclusionContext<'_>,
    scale: (f64, f64),
) -> Option<f64> {
    let mut best: Option<f64> = None;
    for pair in run.windows(2) {
        let [a, b] = pair else { continue };
        let Some((pa, pb)) = clip_projected_segment(*a, *b, occlusion) else {
            continue;
        };
        let reach_px = effective_reach_px(*a, *b, &pa, &pb, params, scale, occlusion);
        if let Some((hit_px, depth)) = segment_query_hit(&pa, &pb, reach_px, screen) {
            if !is_depth_occluded_by_terrain(depth, terrain_depth_at_pixel(occlusion, hit_px)) {
                best = Some(best.map_or(depth, |prev| prev.min(depth)));
            }
        }
    }
    best
}

fn clip_projected_segment(
    (wa, ea): ([f64; 2], f64),
    (wb, eb): ([f64; 2], f64),
    occlusion: OcclusionContext<'_>,
) -> Option<(ProjectedWindowPoint, ProjectedWindowPoint)> {
    let proj_at = |t: f64| {
        let wp = [wa[0] + t * (wb[0] - wa[0]), wa[1] + t * (wb[1] - wa[1])];
        occlusion
            .resolved
            .project_world_point(wp, ea + t * (eb - ea))
    };
    match (proj_at(0.0), proj_at(1.0)) {
        (Some(pa), Some(pb)) => Some((pa, pb)),
        (Some(pa), None) => Some((pa, bisect_visible(proj_at, 0.0, 1.0)?)),
        (None, Some(pb)) => Some((bisect_visible(proj_at, 1.0, 0.0)?, pb)),
        (None, None) => None,
    }
}

fn bisect_visible(
    proj_at: impl Fn(f64) -> Option<ProjectedWindowPoint>,
    mut inside: f64,
    mut outside: f64,
) -> Option<ProjectedWindowPoint> {
    let mut best = proj_at(inside)?;
    for _ in 0..8 {
        let mid = 0.5 * (inside + outside);
        if let Some(p) = proj_at(mid) {
            inside = mid;
            best = p;
        } else {
            outside = mid;
        }
    }
    Some(best)
}

fn effective_reach_px(
    (wa, ea): ([f64; 2], f64),
    (wb, eb): ([f64; 2], f64),
    pa: &ProjectedWindowPoint,
    pb: &ProjectedWindowPoint,
    params: &LineStyleParams,
    (center_w, world_per_px): (f64, f64),
    occlusion: OcclusionContext<'_>,
) -> f64 {
    let nominal = params.half_width_px + params.offset_px.abs();
    if params.viewport_aligned {
        let avg_w = (0.5 * (pa.clip_w + pb.clip_w)).max(1e-6);
        let scale = if params.perspective_viewport {
            (center_w / avg_w).clamp(0.125, 8.0)
        } else {
            1.0
        };
        return (nominal * scale).max(0.5);
    }
    let dx = wb[0] - wa[0];
    let dy = wb[1] - wa[1];
    let len = dx.hypot(dy);
    if len <= 1e-6 {
        return nominal.max(0.5);
    }
    let nx = -dy / len;
    let ny = dx / len;
    let world_offset = nominal * world_per_px;
    let mid_w = [0.5 * (wa[0] + wb[0]), 0.5 * (wa[1] + wb[1])];
    let mid_e = 0.5 * (ea + eb);
    let (Some(pm), Some(pe)) = (
        occlusion.resolved.project_world_point(mid_w, mid_e),
        occlusion.resolved.project_world_point(
            [mid_w[0] + nx * world_offset, mid_w[1] + ny * world_offset],
            mid_e,
        ),
    ) else {
        return nominal.max(0.5);
    };
    (pe.window[0] - pm.window[0])
        .hypot(pe.window[1] - pm.window[1])
        .max(0.5)
}

fn segment_query_hit(
    pa: &ProjectedWindowPoint,
    pb: &ProjectedWindowPoint,
    reach_px: f64,
    screen: ScreenQuery,
) -> Option<([f64; 2], f64)> {
    let (ax, ay) = (pa.window[0], pa.window[1]);
    let (bx, by) = (pb.window[0], pb.window[1]);
    match screen {
        ScreenQuery::Point([px, py]) => {
            let (dx, dy) = (bx - ax, by - ay);
            let len_sq = dx * dx + dy * dy;
            let t = if len_sq <= 1e-12 {
                0.0
            } else {
                (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
            };
            let cx = ax + t * dx;
            let cy = ay + t * dy;
            ((px - cx).hypot(py - cy) <= reach_px)
                .then_some(([cx, cy], pa.depth + t * (pb.depth - pa.depth)))
        }
        ScreenQuery::Box([x0, y0, x1, y1]) => {
            let min_x = ax.min(bx) - reach_px;
            let max_x = ax.max(bx) + reach_px;
            let min_y = ay.min(by) - reach_px;
            let max_y = ay.max(by) + reach_px;
            if max_x < x0 || min_x > x1 || max_y < y0 || min_y > y1 {
                return None;
            }
            let samples = 4;
            let mut best: Option<([f64; 2], f64)> = None;
            for i in 0..=samples {
                let t = f64::from(i) / f64::from(samples);
                let cx = ax + t * (bx - ax);
                let cy = ay + t * (by - ay);
                let dx = (x0 - cx).max(0.0).max(cx - x1);
                let dy = (y0 - cy).max(0.0).max(cy - y1);
                if dx.hypot(dy) <= reach_px {
                    let depth = pa.depth + t * (pb.depth - pa.depth);
                    if best.is_none_or(|(_, d)| depth < d) {
                        best = Some(([cx, cy], depth));
                    }
                }
            }
            best
        }
    }
}

#[cfg(test)]
mod tests;
