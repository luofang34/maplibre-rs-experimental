use cgmath::{InnerSpace, Vector3, Vector4};

use super::{
    ProjectedGlobeSegment, ProjectionBackend, Projector, EMIT_CLIP_PADDING_PX, MAX_COARSE_STEP_RAD,
    MAX_COARSE_SUBSTEPS, MAX_CURVE_SUBDIV_DEPTH, MAX_TERRAIN_SUBDIV_DEPTH, TARGET_CURVE_PX,
    TARGET_TERRAIN_PX,
};
use crate::{
    coords::LatLon,
    overlay::tracks::{tessellate::ScreenPoint, AltitudeMode, PathInterpolation, TrackPolyline},
    projection::globe::lat_lon_to_unit_sphere,
};

impl<'a> Projector<'a> {
    pub(super) fn project_polyline(&self, line: &TrackPolyline) -> Vec<Vec<ScreenPoint>> {
        if line.points.len() < 2 {
            return Vec::new();
        }
        match self.backend {
            ProjectionBackend::Globe { .. } => self.project_polyline_globe(line),
            ProjectionBackend::Flat { world_size, .. } => {
                self.project_polyline_flat(line, world_size)
            }
        }
    }

    fn project_polyline_globe(&self, line: &TrackPolyline) -> Vec<Vec<ScreenPoint>> {
        let mut chains: Vec<Vec<ScreenPoint>> = Vec::new();
        let mut active_chain: Vec<ScreenPoint> = Vec::new();
        for pair in line.points.windows(2) {
            let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            if !a[0].is_finite() || !a[1].is_finite() || !b[0].is_finite() || !b[1].is_finite() {
                flush_chain(&mut chains, &mut active_chain);
                continue;
            }
            let ua = lat_lon_to_unit_sphere(LatLon::new(a[0], a[1]));
            let ub = lat_lon_to_unit_sphere(LatLon::new(b[0], b[1]));
            let alt_a = if a[2].is_finite() { a[2] } else { 0.0 };
            let alt_b = if b[2].is_finite() { b[2] } else { 0.0 };
            let steps = match line.interpolation {
                PathInterpolation::Geodesic => {
                    let dot = ua.dot(ub).clamp(-1.0, 1.0);
                    let angle = dot.acos();
                    ((angle / MAX_COARSE_STEP_RAD).ceil() as usize).clamp(1, MAX_COARSE_SUBSTEPS)
                }
                PathInterpolation::Piecewise => 1,
            };
            for step in 0..steps {
                let t0 = step as f64 / steps as f64;
                let t1 = (step + 1) as f64 / steps as f64;
                let u0 = slerp_unit(ua, ub, t0);
                let u1 = slerp_unit(ua, ub, t1);
                let h0 = alt_a + (alt_b - alt_a) * t0;
                let h1 = alt_a + (alt_b - alt_a) * t1;
                self.emit_terrain_refined_arc(
                    (u0, h0),
                    (u1, h1),
                    line.altitude_mode,
                    line.interpolation,
                    0,
                    &mut chains,
                    &mut active_chain,
                );
            }
        }
        flush_chain(&mut chains, &mut active_chain);
        chains
    }

    #[expect(clippy::too_many_arguments)]
    fn emit_terrain_refined_arc(
        &self,
        (u0, h0): (Vector3<f64>, f64),
        (u1, h1): (Vector3<f64>, f64),
        alt_mode: AltitudeMode,
        interp: PathInterpolation,
        depth: u8,
        chains: &mut Vec<Vec<ScreenPoint>>,
        active_chain: &mut Vec<ScreenPoint>,
    ) {
        let p0 = self.world_point(u0, h0, alt_mode);
        let p1 = self.world_point(u1, h1, alt_mode);
        let occ0 = self.is_occluded(p0, alt_mode);
        let occ1 = self.is_occluded(p1, alt_mode);
        if occ0 && occ1 {
            flush_chain(chains, active_chain);
            return;
        }
        let (eff_u0, eff_h0, eff_p0, eff_u1, eff_h1, eff_p1) = if occ0 || occ1 {
            let cut = self.bisect_limb((u0, h0), (u1, h1), alt_mode, occ0);
            let cut_p = self.world_point(cut.0, cut.1, alt_mode);
            if occ0 {
                flush_chain(chains, active_chain);
                (cut.0, cut.1, cut_p, u1, h1, p1)
            } else {
                (u0, h0, p0, cut.0, cut.1, cut_p)
            }
        } else {
            (u0, h0, p0, u1, h1, p1)
        };

        let Some(ProjectedGlobeSegment {
            raw_s0,
            raw_s1,
            vis0,
            vis1,
            clipped_clip_space,
        }) = self.project_segment_globe(eff_p0, eff_p1)
        else {
            flush_chain(chains, active_chain);
            return;
        };

        let (max_depth, target_px) = self.subdivision_budget(interp, alt_mode);
        let px_len = f64::from((vis1.pos[0] - vis0.pos[0]).hypot(vis1.pos[1] - vis0.pos[1]));
        if depth < max_depth && (clipped_clip_space || px_len > target_px) {
            let um = slerp_unit(eff_u0, eff_u1, 0.5);
            let hm = (eff_h0 + eff_h1) * 0.5;
            self.emit_terrain_refined_arc(
                (eff_u0, eff_h0),
                (um, hm),
                alt_mode,
                interp,
                depth + 1,
                chains,
                active_chain,
            );
            self.emit_terrain_refined_arc(
                (um, hm),
                (eff_u1, eff_h1),
                alt_mode,
                interp,
                depth + 1,
                chains,
                active_chain,
            );
            return;
        }

        let emit_rect = self.screen_rect(EMIT_CLIP_PADDING_PX);
        if let Some((e0, e1)) = clip_segment_2d(raw_s0, raw_s1, emit_rect) {
            push_segment_to_chain(chains, active_chain, e0, e1);
            if occ1 {
                flush_chain(chains, active_chain);
            }
        } else {
            flush_chain(chains, active_chain);
        }
    }

    /// How deep an arc may split and the screen length it splits down to: draped geodesics
    /// follow the terrain finer than free-floating ones, and straight paths never split.
    fn subdivision_budget(&self, interp: PathInterpolation, alt_mode: AltitudeMode) -> (u8, f64) {
        if interp != PathInterpolation::Geodesic {
            return (0, f64::INFINITY);
        }
        if alt_mode == AltitudeMode::ClampToGround && self.terrain.is_some() {
            (MAX_TERRAIN_SUBDIV_DEPTH, TARGET_TERRAIN_PX)
        } else {
            (MAX_CURVE_SUBDIV_DEPTH, TARGET_CURVE_PX)
        }
    }

    fn bisect_limb(
        &self,
        (u0, h0): (Vector3<f64>, f64),
        (u1, h1): (Vector3<f64>, f64),
        alt_mode: AltitudeMode,
        start_occluded: bool,
    ) -> (Vector3<f64>, f64) {
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        for _ in 0..5 {
            let mid = (lo + hi) * 0.5;
            let um = slerp_unit(u0, u1, mid);
            let hm = h0 + (h1 - h0) * mid;
            let pm = self.world_point(um, hm, alt_mode);
            let mid_occ = self.is_occluded(pm, alt_mode);
            if mid_occ == start_occluded {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let t = if start_occluded { hi } else { lo };
        (slerp_unit(u0, u1, t), h0 + (h1 - h0) * t)
    }

    fn project_polyline_flat(
        &self,
        line: &TrackPolyline,
        world_size: f64,
    ) -> Vec<Vec<ScreenPoint>> {
        let cam_x = self.view_state.camera().position().x;
        let mut chains: Vec<Vec<ScreenPoint>> = Vec::new();
        let mut active: Vec<ScreenPoint> = Vec::new();
        let mut prev_shifted: Option<[f64; 3]> = None;

        for &pt in &line.points {
            if !pt[0].is_finite() || !pt[1].is_finite() {
                flush_chain(&mut chains, &mut active);
                prev_shifted = None;
                continue;
            }
            if let Some(prev) = prev_shifted {
                let d_lon = ((pt[1] - prev[1] + 180.0).rem_euclid(360.0)) - 180.0;
                if (prev[1] + d_lon).abs() > 180.0 && (pt[1] - prev[1]).abs() > 180.0 {
                    flush_chain(&mut chains, &mut active);
                }
            }
            let wc_x = (pt[1] / 360.0 + 0.5) * world_size;
            let wrap = ((cam_x - wc_x) / world_size).round() * world_size;
            if let Some(sp) = self.project_point_flat(pt[0], pt[1], pt[2], line.altitude_mode, wrap)
            {
                active.push(sp);
            } else {
                flush_chain(&mut chains, &mut active);
            }
            prev_shifted = Some(pt);
        }
        flush_chain(&mut chains, &mut active);
        chains
    }
}

fn flush_chain(chains: &mut Vec<Vec<ScreenPoint>>, active: &mut Vec<ScreenPoint>) {
    if active.len() >= 2 {
        chains.push(std::mem::take(active));
    } else {
        active.clear();
    }
}

fn push_segment_to_chain(
    chains: &mut Vec<Vec<ScreenPoint>>,
    active: &mut Vec<ScreenPoint>,
    s0: ScreenPoint,
    s1: ScreenPoint,
) {
    if let Some(&tail) = active.last() {
        let gap = (tail.pos[0] - s0.pos[0]).hypot(tail.pos[1] - s0.pos[1]);
        if gap > 1.5 {
            flush_chain(chains, active);
            active.push(s0);
        }
    } else {
        active.push(s0);
    }
    active.push(s1);
}

#[inline]
fn slerp_unit(a: Vector3<f64>, b: Vector3<f64>, t: f64) -> Vector3<f64> {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let dot = a.dot(b).clamp(-1.0, 1.0);
    if dot > 0.999_999_9 {
        return (a * (1.0 - t) + b * t).normalize();
    }
    if dot < -0.999_999_9 {
        let axis_seed = if a.x.abs() < 0.9 {
            Vector3::new(1.0, 0.0, 0.0)
        } else {
            Vector3::new(0.0, 1.0, 0.0)
        };
        let ortho = a.cross(axis_seed).normalize();
        let theta = std::f64::consts::PI * t;
        return a * theta.cos() + ortho * theta.sin();
    }
    let theta = dot.acos();
    let sin_theta = theta.sin();
    let wa = ((1.0 - t) * theta).sin() / sin_theta;
    let wb = (t * theta).sin() / sin_theta;
    (a * wa + b * wb).normalize()
}

pub(super) struct ClippedClipSegment {
    pub(super) c0: Vector4<f64>,
    pub(super) ws0: f32,
    pub(super) c1: Vector4<f64>,
    pub(super) ws1: f32,
    pub(super) clipped: bool,
}

#[inline]
fn clip_halfspace(
    a: &mut Vector4<f64>,
    ws_a: &mut f32,
    b: &mut Vector4<f64>,
    ws_b: &mut f32,
    clipped: &mut bool,
    eval: impl Fn(Vector4<f64>) -> f64,
) -> bool {
    let da = eval(*a);
    let db = eval(*b);
    if da < 0.0 && db < 0.0 {
        return false;
    }
    if da < 0.0 {
        let t = da / (da - db);
        *a = *a + (*b - *a) * t;
        *ws_a += (*ws_b - *ws_a) * (t as f32);
        *clipped = true;
    } else if db < 0.0 {
        let t = da / (da - db);
        *b = *a + (*b - *a) * t;
        *ws_b = *ws_a + (*ws_b - *ws_a) * (t as f32);
        *clipped = true;
    }
    true
}

/// Clips a 4D clip-space segment against `w >= 1e-6`, reversed-Z near (`w - z >= 0`), and
/// reversed-Z far (`z >= 0`), returning whether any endpoint was clipped.
pub(super) fn clip_segment_clip_space(
    mut a: Vector4<f64>,
    mut ws_a: f32,
    mut b: Vector4<f64>,
    mut ws_b: f32,
) -> Option<ClippedClipSegment> {
    let mut clipped = false;
    let w_eps = 1e-6;
    if !clip_halfspace(&mut a, &mut ws_a, &mut b, &mut ws_b, &mut clipped, |v| {
        v.w - w_eps
    }) {
        return None;
    }
    if !clip_halfspace(&mut a, &mut ws_a, &mut b, &mut ws_b, &mut clipped, |v| {
        v.w - v.z
    }) {
        return None;
    }
    if !clip_halfspace(&mut a, &mut ws_a, &mut b, &mut ws_b, &mut clipped, |v| v.z) {
        return None;
    }
    Some(ClippedClipSegment {
        c0: a,
        ws0: ws_a,
        c1: b,
        ws1: ws_b,
        clipped,
    })
}

/// Liang-Barsky 2D segment-vs-rectangle clip interpolating depth and `width_scale`.
pub(super) fn clip_segment_2d(
    a: ScreenPoint,
    b: ScreenPoint,
    (min_x, max_x, min_y, max_y): (f32, f32, f32, f32),
) -> Option<(ScreenPoint, ScreenPoint)> {
    let dx = b.pos[0] - a.pos[0];
    let dy = b.pos[1] - a.pos[1];
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;

    for (p, q) in [
        (-dx, a.pos[0] - min_x),
        (dx, max_x - a.pos[0]),
        (-dy, a.pos[1] - min_y),
        (dy, max_y - a.pos[1]),
    ] {
        if p.abs() < 1e-6 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    let lerp = |t: f32| ScreenPoint {
        pos: [a.pos[0] + dx * t, a.pos[1] + dy * t],
        depth: a.depth + (b.depth - a.depth) * t,
        width_scale: a.width_scale + (b.width_scale - a.width_scale) * t,
    };
    Some((lerp(t0), lerp(t1)))
}
