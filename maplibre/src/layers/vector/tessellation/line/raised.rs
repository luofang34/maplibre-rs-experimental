//! 3D per-vertex raised line tessellation with grid/terrain subdivision, `[0, EXTENT]` clipping,
//! 3D distance accumulation, and elevation vertex tagging.

use super::{
    line_style::PackedLine,
    stroke::{LINE_CLIP_END_PROPERTY, LINE_CLIP_START_PROPERTY},
};
use crate::{
    coords::{WorldTileCoords, EXTENT},
    io::vector_tile::MeshHeightMode,
    projection::globe::subdivision::subdivide_line_segment_on_grid,
    style::{
        expression::{FeatureProperties, Value},
        layer::ElevationDatum,
        line_stroke::LineJoin,
    },
    vector::tessellation::ZeroTessellator,
};

mod stroke_3d;

const EARTH_CIRCUMFERENCE_M: f64 = 40_075_016.685_578_49;
const MAX_LINE_METRIC_LENGTH: f32 = 32_767.0;

/// Per-layer settings controlling 3D line tessellation for one tile.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RaisedLineContext {
    pub mode: MeshHeightMode,
    pub viewport_aligned: bool,
    pub terrain_active: bool,
    pub tile_coords: WorldTileCoords,
}

fn meters_per_tile_unit(coords: WorldTileCoords) -> f32 {
    let tiles = f64::from(
        1_u32
            .checked_shl(u32::from(u8::from(coords.z)))
            .unwrap_or(1),
    );
    let my = (f64::from(coords.y) + 0.5) / tiles;
    let lat_rad = ((std::f64::consts::PI * (1.0 - 2.0 * my)).exp().atan() * 2.0
        - std::f64::consts::FRAC_PI_2)
        .abs();
    let cos_lat = lat_rad.cos().max(0.05);
    (EARTH_CIRCUMFERENCE_M * cos_lat / (tiles * EXTENT)) as f32
}

fn subdivide_part_3d(pts: &[[f32; 3]], granularity: u32, diagonals: bool) -> Vec<[f32; 3]> {
    if pts.len() < 2 || granularity <= 1 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(pts.len());
    if let Some(&first) = pts.first() {
        out.push(first);
    }
    for pair in pts.windows(2) {
        let [a, b] = *pair else { continue };
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
            // Preserve vertical climbs verbatim without collapsing zero-XY spans.
            if (b[2] - a[2]).abs() > 1e-4 {
                out.push(b);
            }
            continue;
        }
        let Ok(splits) =
            subdivide_line_segment_on_grid([a[0], a[1]], [b[0], b[1]], granularity, diagonals)
        else {
            out.push(b);
            continue;
        };
        let horiz_sq = dx * dx + dy * dy;
        for p in splits {
            let t = if horiz_sq > 1e-8 {
                (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / horiz_sq).clamp(0.0, 1.0)
            } else {
                1.0
            };
            out.push([p[0], p[1], a[2] + t * (b[2] - a[2])]);
        }
    }
    out
}

fn is_polygon_tile_border(a: [f32; 3], b: [f32; 3], extent: f32) -> bool {
    (a[0] <= 0.0 && b[0] <= 0.0)
        || (a[0] >= extent && b[0] >= extent)
        || (a[1] <= 0.0 && b[1] <= 0.0)
        || (a[1] >= extent && b[1] >= extent)
}

fn clip_seg_box(a: [f32; 2], b: [f32; 2], extent: f32) -> Option<(f32, f32)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [
        (-dx, a[0]),
        (dx, extent - a[0]),
        (-dy, a[1]),
        (dy, extent - a[1]),
    ] {
        if p.abs() <= f32::EPSILON {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let t = q / p;
        if p < 0.0 {
            if t > t1 {
                return None;
            }
            t0 = t0.max(t);
        } else {
            if t < t0 {
                return None;
            }
            t1 = t1.min(t);
        }
    }
    Some((t0, t1))
}

type RaisedRun = (Vec<[f32; 3]>, Vec<f32>, bool);

fn clip_part_3d(pts: &[[f32; 3]], closed: bool, meters_per_unit: f32) -> (Vec<RaisedRun>, f32) {
    let extent = EXTENT as f32;
    let inv_m = 1.0 / meters_per_unit.max(1e-6);
    let mut runs = Vec::new();
    let mut cur_pts: Vec<[f32; 3]> = Vec::new();
    let mut cur_dists: Vec<f32> = Vec::new();
    let mut travelled = 0.0_f32;
    let mut all_intact = closed;
    let flush = |runs: &mut Vec<RaisedRun>, pts: &mut Vec<[f32; 3]>, dists: &mut Vec<f32>| {
        if pts.len() >= 2 {
            runs.push((std::mem::take(pts), std::mem::take(dists), false));
        } else {
            pts.clear();
            dists.clear();
        }
    };
    for pair in pts.windows(2) {
        let [a, b] = *pair else { continue };
        let seg_len = (b[0] - a[0])
            .hypot(b[1] - a[1])
            .hypot((b[2] - a[2]) * inv_m);
        if closed && is_polygon_tile_border(a, b, extent) {
            all_intact = false;
            flush(&mut runs, &mut cur_pts, &mut cur_dists);
            travelled += seg_len;
            continue;
        }
        let Some((t0, t1)) = clip_seg_box([a[0], a[1]], [b[0], b[1]], extent) else {
            all_intact = false;
            flush(&mut runs, &mut cur_pts, &mut cur_dists);
            travelled += seg_len;
            continue;
        };
        if t0 > 0.0 || t1 < 1.0 {
            all_intact = false;
        }
        let lerp_pt = |t: f32| {
            [
                a[0] + t * (b[0] - a[0]),
                a[1] + t * (b[1] - a[1]),
                a[2] + t * (b[2] - a[2]),
            ]
        };
        let p0 = lerp_pt(t0);
        let p1 = lerp_pt(t1);
        let d0 = travelled + t0 * seg_len;
        let d1 = travelled + t1 * seg_len;
        if t0 > 0.0 || cur_pts.last().is_none_or(|last| *last != p0) {
            flush(&mut runs, &mut cur_pts, &mut cur_dists);
            cur_pts.push(p0);
            cur_dists.push(d0);
        }
        if cur_pts.last() != Some(&p1) {
            cur_pts.push(p1);
            cur_dists.push(d1);
        }
        if t1 < 1.0 {
            flush(&mut runs, &mut cur_pts, &mut cur_dists);
        }
        travelled += seg_len;
    }
    if all_intact && cur_pts.len() >= 4 {
        cur_pts.pop();
        cur_dists.pop();
        runs.push((cur_pts, cur_dists, true));
    } else {
        flush(&mut runs, &mut cur_pts, &mut cur_dists);
    }
    (runs, travelled)
}

fn clip_metrics(props: &FeatureProperties) -> Option<(f64, f64)> {
    let start = match props.get(LINE_CLIP_START_PROPERTY)? {
        Value::Number(n) => *n,
        _ => return None,
    };
    let end = match props.get(LINE_CLIP_END_PROPERTY)? {
        Value::Number(n) => *n,
        _ => return None,
    };
    (start.is_finite() && end.is_finite() && start >= 0.0 && end > start && end <= 1.0)
        .then_some((start, end))
}

impl ZeroTessellator<crate::vector::tessellation::IndexDataType> {
    /// Tessellates one feature's 3D polyline/ring parts into spatial line stroke vertices.
    pub(crate) fn tessellate_raised_feature(
        &mut self,
        parts: &[Vec<[f32; 3]>],
        closed_rings: bool,
        ctx: RaisedLineContext,
    ) {
        let mut granularity = self.subdivision_granularity;
        let diagonals =
            self.terrain_grid || (ctx.mode == MeshHeightMode::Ground && ctx.terrain_active);
        if ctx.mode == MeshHeightMode::Ground && ctx.terrain_active {
            granularity = granularity.max(64);
        }
        let mpu = meters_per_tile_unit(ctx.tile_coords);
        let mut clipped_runs = Vec::new();
        let mut total_len = 0.0_f32;
        for part in parts {
            let sub = subdivide_part_3d(part, granularity, diagonals);
            let (runs, len) = clip_part_3d(&sub, closed_rings, mpu);
            total_len = total_len.max(len);
            clipped_runs.extend(runs);
        }
        if clipped_runs.is_empty() {
            return;
        }
        let mut gradient_offset = 0.0_f32;
        if self.line_gradient {
            if let Some((clip_start, clip_end)) = clip_metrics(self.props())
                && total_len > 0.0
            {
                let full_len = (f64::from(total_len) / (clip_end - clip_start)) as f32;
                self.line_length = self.line_length.max(full_len);
                gradient_offset = (clip_start * f64::from(full_len)) as f32;
            } else {
                self.line_length = self.line_length.max(total_len);
            }
        } else {
            self.line_length = self.line_length.max(total_len);
        }
        let gradient_scale = if self.line_gradient && self.line_length > MAX_LINE_METRIC_LENGTH {
            let s = MAX_LINE_METRIC_LENGTH / self.line_length;
            self.line_length = MAX_LINE_METRIC_LENGTH;
            s
        } else {
            1.0
        };
        let join = self
            .join_property
            .as_ref()
            .and_then(|p| p.evaluate_for(self.props(), self.zoom))
            .and_then(|name| crate::style::line_stroke::LineStroke::join_named(&name))
            .unwrap_or(self.stroke.join);
        let (has_per_feature_style, edge_distance) = match &self.line_feature_style {
            Some(style) => (true, style.pack(self.props()).style),
            None => (false, PackedLine::LAYER.style),
        };
        let datum = match ctx.mode {
            MeshHeightMode::Absolute => ElevationDatum::Msl,
            MeshHeightMode::Ground => ElevationDatum::VertexAgl,
        };
        let params = stroke_3d::Stroke3dParams {
            stroke: self.stroke,
            join: if join == LineJoin::Miter {
                LineJoin::Miter
            } else {
                join
            },
            datum,
            viewport_aligned: ctx.viewport_aligned,
            meters_per_tile_unit: mpu,
            edge_distance,
            has_per_feature_style,
            is_gradient: self.line_gradient,
            gradient_offset,
            gradient_scale,
        };
        let index_start = self.buffer.indices.len();
        for (pts, dists, closed) in &clipped_runs {
            stroke_3d::stroke_run_3d(
                pts,
                dists,
                *closed,
                params,
                (&mut self.buffer.vertices, &mut self.buffer.indices),
            );
        }
        self.flush_streaming_prepack(index_start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        render::resource::vertex_buffer::gpu_vertex::{
            pack_spatial_elevation_u16, unpack_spatial_elevation_u16,
        },
        style::line_stroke::LineStroke,
        vector::tessellation::IndexDataType,
    };

    #[test]
    fn piecewise_elevation_preserves_sub_14km_and_reaches_leo_orbit() {
        for elev in [-500.0_f32, 0.0, 500.0, 14_000.0] {
            let raw = pack_spatial_elevation_u16(elev);
            assert!(raw <= 60_000);
            assert!((unpack_spatial_elevation_u16(raw) - elev).abs() <= 0.25);
        }
        let leo = 500_000.0_f32;
        let raw_leo = pack_spatial_elevation_u16(leo);
        assert!(raw_leo > 60_000 && raw_leo <= 65_535);
        let decoded = unpack_spatial_elevation_u16(raw_leo);
        assert!((decoded - leo).abs() < 250.0, "got {decoded}");
    }

    #[test]
    fn raised_line_preserves_vertical_climb_and_tags_datum_side_bits() {
        let mut tess = ZeroTessellator::<IndexDataType> {
            is_line_layer: true,
            stroke: LineStroke::default(),
            ..Default::default()
        };
        let parts = vec![vec![
            [1000.0_f32, 1000.0, 0.0],
            [1000.0, 1000.0, 200.0],
            [2000.0, 1000.0, 200.0],
        ]];
        tess.tessellate_raised_feature(
            &parts,
            false,
            RaisedLineContext {
                mode: MeshHeightMode::Ground,
                viewport_aligned: true,
                terrain_active: true,
                tile_coords: WorldTileCoords {
                    x: 0,
                    y: 0,
                    z: 10.into(),
                },
            },
        );
        assert!(!tess.buffer.vertices.is_empty());
        assert!(tess.buffer.vertices.iter().any(|v| v.elevation == 0.0));
        assert!(tess.buffer.vertices.iter().any(|v| v.elevation == 200.0));
        assert!(tess
            .buffer
            .vertices
            .iter()
            .all(|v| v.corner_code.floor() as u8 == ElevationDatum::VertexAgl.code()));
        assert!(tess
            .buffer
            .vertices
            .iter()
            .any(|v| (v.corner_code.fract() - 0.5).abs() < 0.01));
    }

    #[test]
    fn raised_polygon_clips_tile_border_seams_and_interpolates_3d_distance() {
        let pts = vec![
            [0.0_f32, 100.0, 50.0],
            [1000.0, 100.0, 150.0],
            [1000.0, 900.0, 250.0],
            [0.0, 900.0, 350.0],
            [0.0, 100.0, 50.0],
        ];
        let (runs, total) = clip_part_3d(&pts, true, 1.0);
        assert_eq!(runs.len(), 1);
        assert!(!runs[0].2, "border seam drops closure");
        assert_eq!(runs[0].0.len(), 4);
        assert!(total > 3200.0);
    }
}
