//! 3D ribbon stroke mesh generation (quads, joins, caps, and viewport climb-angle tagging)
//! for raised lines with per-vertex elevations in metres.

use crate::{
    render::{resource::vertex_buffer::gpu_vertex::pack_climb_sentinel, ShaderVertex},
    style::{
        layer::ElevationDatum,
        line_stroke::{LineCap, LineJoin, LineStroke},
    },
};

/// Parameters controlling how a single clipped 3D polyline run is stroked into triangles.
#[derive(Clone, Copy)]
pub(super) struct Stroke3dParams {
    pub stroke: LineStroke,
    pub join: LineJoin,
    pub datum: ElevationDatum,
    pub viewport_aligned: bool,
    pub meters_per_tile_unit: f32,
    pub edge_distance: f32,
    pub has_per_feature_style: bool,
    pub is_gradient: bool,
    pub gradient_offset: f32,
    pub gradient_scale: f32,
}

#[derive(Clone, Copy)]
struct Seg3d {
    a: [f32; 3],
    b: [f32; 3],
    da: f32,
    db: f32,
    normal: [f32; 2],
    climb_rad: f32,
    is_vertical: bool,
}

fn build_segments(pts: &[[f32; 3]], dists: &[f32], meters_per_tile_unit: f32) -> Vec<Seg3d> {
    let mut segs = Vec::with_capacity(pts.len().saturating_sub(1));
    let mut last_normal = [0.0_f32, 1.0_f32];
    for i in 0..pts.len().saturating_sub(1) {
        let (Some(&a), Some(&b), Some(&da), Some(&db)) =
            (pts.get(i), pts.get(i + 1), dists.get(i), dists.get(i + 1))
        else {
            break;
        };
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let dz = b[2] - a[2];
        let horiz = dx.hypot(dy);
        if horiz <= 1e-4 && dz.abs() <= 1e-4 {
            continue;
        }
        let is_vertical = horiz <= 1e-4;
        let normal = if is_vertical {
            last_normal
        } else {
            let n = [-dy / horiz, dx / horiz];
            last_normal = n;
            n
        };
        let climb_rad = dz.atan2(horiz * meters_per_tile_unit.max(1e-6));
        segs.push(Seg3d {
            a,
            b,
            da,
            db,
            normal,
            climb_rad,
            is_vertical,
        });
    }
    // Back-fill leading vertical segments so a vertical mast rising into a horizontal deck matches
    // the deck's horizontal normal.
    if let Some(first_horiz) = segs.iter().find(|s| !s.is_vertical).map(|s| s.normal) {
        for seg in &mut segs {
            if seg.is_vertical {
                seg.normal = first_horiz;
            } else {
                break;
            }
        }
    }
    segs
}

#[inline]
fn vertex_edge_distance(params: Stroke3dParams, climb_rad: f32) -> f32 {
    if params.viewport_aligned && !params.has_per_feature_style {
        pack_climb_sentinel(climb_rad)
    } else {
        params.edge_distance
    }
}

#[inline]
fn vertex_dist(params: Stroke3dParams, raw_dist: f32) -> f32 {
    if params.is_gradient {
        (params.gradient_offset + raw_dist) * params.gradient_scale
    } else {
        raw_dist.floor()
    }
}

#[inline]
fn make_vertex(
    p: [f32; 3],
    normal: [f32; 2],
    negative_side: bool,
    raw_dist: f32,
    climb_rad: f32,
    params: Stroke3dParams,
) -> ShaderVertex {
    ShaderVertex {
        position: [p[0], p[1]],
        normal,
        distance: vertex_dist(params, raw_dist),
        edge_distance: vertex_edge_distance(params, climb_rad),
        elevation: p[2],
        corner_code: f32::from(params.datum.code()) + if negative_side { 0.5 } else { 0.0 },
    }
}

fn push_quad(
    vertices: &mut Vec<ShaderVertex>,
    indices: &mut Vec<u32>,
    a: [ShaderVertex; 2],
    b: [ShaderVertex; 2],
) {
    let base = vertices.len() as u32;
    vertices.extend_from_slice(&[a[0], a[1], b[0], b[1]]);
    indices.extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 1, base + 3]);
}

fn push_tri(vertices: &mut Vec<ShaderVertex>, indices: &mut Vec<u32>, tri: [ShaderVertex; 3]) {
    let base = vertices.len() as u32;
    vertices.extend_from_slice(&tri);
    indices.extend_from_slice(&[base, base + 1, base + 2]);
}

struct CapEndpoint {
    pos: [f32; 3],
    raw_dist: f32,
    out_dir: [f32; 2],
    normal: [f32; 2],
    climb_rad: f32,
}

fn push_cap(
    vertices: &mut Vec<ShaderVertex>,
    indices: &mut Vec<u32>,
    end: CapEndpoint,
    params: Stroke3dParams,
) {
    let CapEndpoint {
        pos: p,
        raw_dist,
        out_dir,
        normal,
        climb_rad,
    } = end;
    match params.stroke.cap {
        LineCap::Butt => {}
        LineCap::Square => {
            let v_pos0 = make_vertex(p, normal, false, raw_dist, climb_rad, params);
            let v_neg0 = make_vertex(
                p,
                [-normal[0], -normal[1]],
                true,
                raw_dist,
                climb_rad,
                params,
            );
            let n_pos = [normal[0] + out_dir[0], normal[1] + out_dir[1]];
            let n_neg = [-normal[0] + out_dir[0], -normal[1] + out_dir[1]];
            let v_pos1 = make_vertex(p, n_pos, false, raw_dist, climb_rad, params);
            let v_neg1 = make_vertex(p, n_neg, true, raw_dist, climb_rad, params);
            push_quad(vertices, indices, [v_pos0, v_neg0], [v_pos1, v_neg1]);
        }
        LineCap::Round => {
            const STEPS: usize = 6;
            let center = make_vertex(p, [0.0, 0.0], false, raw_dist, climb_rad, params);
            let mut prev = make_vertex(p, normal, false, raw_dist, climb_rad, params);
            for step in 1..=STEPS {
                let theta = std::f32::consts::PI * (step as f32 / STEPS as f32);
                let (s, c) = theta.sin_cos();
                let n = [
                    normal[0] * c + out_dir[0] * s,
                    normal[1] * c + out_dir[1] * s,
                ];
                let neg = step > STEPS / 2;
                let curr = make_vertex(p, n, neg, raw_dist, climb_rad, params);
                push_tri(vertices, indices, [center, prev, curr]);
                prev = curr;
            }
        }
    }
}

fn push_join(
    vertices: &mut Vec<ShaderVertex>,
    indices: &mut Vec<u32>,
    prev: Seg3d,
    next: Seg3d,
    params: Stroke3dParams,
) {
    let climb_diff = (prev.climb_rad - next.climb_rad).abs();
    let is_elbow =
        params.viewport_aligned && (climb_diff > 0.05 || prev.is_vertical != next.is_vertical);
    if is_elbow {
        // Split steep elevation elbows cleanly so neither segment shears the other's climb angle.
        let p_dir = [-prev.normal[1], prev.normal[0]];
        let n_dir = [next.normal[1], -next.normal[0]];
        push_cap(
            vertices,
            indices,
            CapEndpoint {
                pos: prev.b,
                raw_dist: prev.db,
                out_dir: p_dir,
                normal: prev.normal,
                climb_rad: prev.climb_rad,
            },
            params,
        );
        push_cap(
            vertices,
            indices,
            CapEndpoint {
                pos: next.a,
                raw_dist: next.da,
                out_dir: n_dir,
                normal: next.normal,
                climb_rad: next.climb_rad,
            },
            params,
        );
        return;
    }
    let dot = (prev.normal[0] * next.normal[0] + prev.normal[1] * next.normal[1]).clamp(-1.0, 1.0);
    if dot > 0.999 {
        return;
    }
    let cross = prev.normal[0] * next.normal[1] - prev.normal[1] * next.normal[0];
    let outer_neg = cross < 0.0;
    let n0 = if outer_neg {
        [-prev.normal[0], -prev.normal[1]]
    } else {
        prev.normal
    };
    let n1 = if outer_neg {
        [-next.normal[0], -next.normal[1]]
    } else {
        next.normal
    };
    let avg_climb = 0.5 * (prev.climb_rad + next.climb_rad);
    let center = make_vertex(prev.b, [0.0, 0.0], outer_neg, prev.db, avg_climb, params);
    let v0 = make_vertex(prev.b, n0, outer_neg, prev.db, prev.climb_rad, params);
    let v1 = make_vertex(next.a, n1, outer_neg, next.da, next.climb_rad, params);
    let miter_denom = (1.0 + dot).max(0.0);
    let miter_ratio = if miter_denom > 1e-6 {
        (2.0 / miter_denom).sqrt()
    } else {
        f32::INFINITY
    };
    let use_miter = params.join == LineJoin::Miter && miter_ratio <= params.stroke.miter_limit
        || (params.join == LineJoin::Round && miter_ratio <= params.stroke.round_limit);
    if use_miter {
        let bx = n0[0] + n1[0];
        let by = n0[1] + n1[1];
        let blen = bx.hypot(by);
        if blen > 1e-5 {
            let mn = [bx / blen * miter_ratio, by / blen * miter_ratio];
            let tip = make_vertex(prev.b, mn, outer_neg, prev.db, avg_climb, params);
            push_tri(vertices, indices, [center, v0, tip]);
            push_tri(vertices, indices, [center, tip, v1]);
            return;
        }
    }
    if params.join == LineJoin::Round {
        const ARC_STEPS: usize = 4;
        let angle = dot.acos();
        let sign = if cross >= 0.0 { 1.0 } else { -1.0 };
        let mut cur = v0;
        for step in 1..=ARC_STEPS {
            let a = sign * angle * (step as f32 / ARC_STEPS as f32);
            let (s, c) = a.sin_cos();
            let rn = [n0[0] * c - n0[1] * s, n0[0] * s + n0[1] * c];
            let nv = make_vertex(prev.b, rn, outer_neg, prev.db, avg_climb, params);
            push_tri(vertices, indices, [center, cur, nv]);
            cur = nv;
        }
        return;
    }
    push_tri(vertices, indices, [center, v0, v1]);
}

/// Emits 3D stroke geometry for one clipped polyline run `(pts, dists)` into `(vertices, indices)`.
pub(super) fn stroke_run_3d(
    pts: &[[f32; 3]],
    dists: &[f32],
    closed: bool,
    params: Stroke3dParams,
    (vertices, indices): (&mut Vec<ShaderVertex>, &mut Vec<u32>),
) {
    let segs = build_segments(pts, dists, params.meters_per_tile_unit);
    if segs.is_empty() {
        return;
    }
    for seg in &segs {
        let pos_n = seg.normal;
        let neg_n = [-pos_n[0], -pos_n[1]];
        let a_pos = make_vertex(seg.a, pos_n, false, seg.da, seg.climb_rad, params);
        let a_neg = make_vertex(seg.a, neg_n, true, seg.da, seg.climb_rad, params);
        let b_pos = make_vertex(seg.b, pos_n, false, seg.db, seg.climb_rad, params);
        let b_neg = make_vertex(seg.b, neg_n, true, seg.db, seg.climb_rad, params);
        push_quad(vertices, indices, [a_pos, a_neg], [b_pos, b_neg]);
    }
    for pair in segs.windows(2) {
        if let [prev, next] = *pair {
            push_join(vertices, indices, prev, next, params);
        }
    }
    if closed && segs.len() >= 2 {
        if let (Some(&last), Some(&first)) = (segs.last(), segs.first()) {
            push_join(vertices, indices, last, first, params);
        }
    } else if let (Some(&first), Some(&last)) = (segs.first(), segs.last()) {
        let start_out = [first.normal[1], -first.normal[0]];
        let end_out = [-last.normal[1], last.normal[0]];
        if !first.is_vertical {
            push_cap(
                vertices,
                indices,
                CapEndpoint {
                    pos: first.a,
                    raw_dist: first.da,
                    out_dir: start_out,
                    normal: first.normal,
                    climb_rad: first.climb_rad,
                },
                params,
            );
        }
        if !last.is_vertical {
            push_cap(
                vertices,
                indices,
                CapEndpoint {
                    pos: last.b,
                    raw_dist: last.db,
                    out_dir: end_out,
                    normal: last.normal,
                    climb_rad: last.climb_rad,
                },
                params,
            );
        }
    }
}
