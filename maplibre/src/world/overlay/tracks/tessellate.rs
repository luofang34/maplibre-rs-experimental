//! Screen-space ribbon and marker tessellation into [`OverlayMesh`].

use crate::overlay::{OverlayMesh, OverlayVertex};

/// Pre-projected screen-space vertex along a polyline strip.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScreenPoint {
    pub(super) pos: [f32; 2],
    pub(super) depth: f32,
}

/// Draw style for one polyline ribbon pass.
#[derive(Clone, Copy, Debug)]
pub(super) struct PolylineStyle {
    pub(super) z_order: i32,
    pub(super) core_color: [f32; 4],
    pub(super) casing_color: [f32; 4],
    pub(super) core_width_px: f32,
    pub(super) casing_width_px: f32,
    pub(super) dash_px: [f32; 2],
    pub(super) dash_phase_px: f32,
}

/// Pre-projected screen-space marker ready for disc/ring tessellation.
#[derive(Clone, Copy, Debug)]
pub(super) struct ProjectedMarker {
    pub(super) center: [f32; 2],
    pub(super) depth: f32,
    pub(super) radius_px: f32,
    pub(super) fill_color: [f32; 4],
    pub(super) stroke_color: [f32; 4],
    pub(super) stroke_width_px: f32,
    pub(super) outer_ring_radius_px: f32,
    pub(super) z_order: i32,
}

/// Converts straight-alpha RGBA `[r, g, b, a]` to premultiplied RGBA matching `OVERLAY_PASS`.
#[inline]
pub(super) fn premultiply(rgba: [f32; 4]) -> [f32; 4] {
    let a = rgba[3].clamp(0.0, 1.0);
    [rgba[0] * a, rgba[1] * a, rgba[2] * a, a]
}

/// Emits casings, cores (with optional dashing), and markers into `mesh` in painter order.
pub(super) fn tessellate_scene(
    strips: &mut [(PolylineStyle, Vec<Vec<ScreenPoint>>)],
    markers: &mut [ProjectedMarker],
) -> OverlayMesh {
    let mut mesh = OverlayMesh::default();
    strips.sort_by_key(|(style, _)| style.z_order);

    // Emit every casing before any core at equal/lower z, matching overlay painter semantics.
    for (style, chains) in strips.iter() {
        let cw = style.casing_width_px;
        if cw > style.core_width_px && style.casing_color[3] > 0.001 {
            let color = premultiply(style.casing_color);
            for chain in chains {
                emit_ribbon_chain(
                    &mut mesh,
                    chain,
                    cw,
                    color,
                    style.dash_px,
                    style.dash_phase_px,
                );
            }
        }
    }
    for (style, chains) in strips.iter() {
        if style.core_width_px > 0.05 && style.core_color[3] > 0.001 {
            let color = premultiply(style.core_color);
            for chain in chains {
                emit_ribbon_chain(
                    &mut mesh,
                    chain,
                    style.core_width_px,
                    color,
                    style.dash_px,
                    style.dash_phase_px,
                );
            }
        }
    }

    markers.sort_by_key(|m| m.z_order);
    for marker in markers.iter() {
        emit_marker(&mut mesh, *marker);
    }
    mesh
}

fn emit_ribbon_chain(
    mesh: &mut OverlayMesh,
    chain: &[ScreenPoint],
    width_px: f32,
    color: [f32; 4],
    dash_px: [f32; 2],
    dash_phase_px: f32,
) {
    if chain.len() < 2 || width_px <= 0.05 {
        return;
    }
    let half_w = width_px * 0.5;
    let period = dash_px[0] + dash_px[1];
    if dash_px[0] > 0.5 && dash_px[1] > 0.5 && period > 1.0 {
        emit_dashed_chain(
            mesh,
            chain,
            half_w,
            color,
            dash_px[0],
            period,
            dash_phase_px,
        );
        return;
    }
    emit_solid_chain(mesh, chain, half_w, color);
}

fn emit_solid_chain(mesh: &mut OverlayMesh, chain: &[ScreenPoint], half_w: f32, color: [f32; 4]) {
    for pair in chain.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        emit_segment_quad(mesh, a, b, half_w, color);
    }
    for pt in chain {
        emit_cap_disc(mesh, *pt, half_w, color);
    }
}

fn emit_dashed_chain(
    mesh: &mut OverlayMesh,
    chain: &[ScreenPoint],
    half_w: f32,
    color: [f32; 4],
    dash_len: f32,
    period: f32,
    phase: f32,
) {
    let mut dist = phase.rem_euclid(period);
    for pair in chain.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let dx = b.pos[0] - a.pos[0];
        let dy = b.pos[1] - a.pos[1];
        let seg_len = dx.hypot(dy);
        if seg_len < 0.05 {
            continue;
        }
        let mut cursor = 0.0_f32;
        while cursor < seg_len {
            let phase_here = (dist + cursor).rem_euclid(period);
            if phase_here < dash_len {
                let end_c = (cursor + (dash_len - phase_here)).min(seg_len);
                let p0 = lerp_screen(a, b, cursor / seg_len);
                let p1 = lerp_screen(a, b, end_c / seg_len);
                emit_segment_quad(mesh, p0, p1, half_w, color);
                emit_cap_disc(mesh, p0, half_w, color);
                emit_cap_disc(mesh, p1, half_w, color);
                cursor = end_c;
            } else {
                let skip = (period - phase_here).max(0.05);
                cursor += skip;
            }
        }
        dist += seg_len;
    }
}

#[inline]
fn lerp_screen(a: ScreenPoint, b: ScreenPoint, t: f32) -> ScreenPoint {
    ScreenPoint {
        pos: [
            a.pos[0] + (b.pos[0] - a.pos[0]) * t,
            a.pos[1] + (b.pos[1] - a.pos[1]) * t,
        ],
        depth: a.depth + (b.depth - a.depth) * t,
    }
}

fn emit_segment_quad(
    mesh: &mut OverlayMesh,
    a: ScreenPoint,
    b: ScreenPoint,
    half_w: f32,
    color: [f32; 4],
) {
    let dx = b.pos[0] - a.pos[0];
    let dy = b.pos[1] - a.pos[1];
    let len = dx.hypot(dy);
    if len < 0.05 {
        return;
    }
    let nx = -dy / len * half_w;
    let ny = dx / len * half_w;
    let base = mesh.vertices.len() as u32;
    mesh.vertices.extend_from_slice(&[
        OverlayVertex {
            position: [a.pos[0] + nx, a.pos[1] + ny],
            depth: a.depth,
            color,
        },
        OverlayVertex {
            position: [a.pos[0] - nx, a.pos[1] - ny],
            depth: a.depth,
            color,
        },
        OverlayVertex {
            position: [b.pos[0] - nx, b.pos[1] - ny],
            depth: b.depth,
            color,
        },
        OverlayVertex {
            position: [b.pos[0] + nx, b.pos[1] + ny],
            depth: b.depth,
            color,
        },
    ]);
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

const CAP_STEPS: u32 = 10;
const MARKER_STEPS: u32 = 24;

fn emit_cap_disc(mesh: &mut OverlayMesh, center: ScreenPoint, radius: f32, color: [f32; 4]) {
    emit_disc(mesh, center.pos, center.depth, radius, CAP_STEPS, color);
}

fn emit_disc(
    mesh: &mut OverlayMesh,
    center: [f32; 2],
    depth: f32,
    radius: f32,
    steps: u32,
    color: [f32; 4],
) {
    if radius <= 0.1 || steps < 3 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    mesh.vertices.push(OverlayVertex {
        position: center,
        depth,
        color,
    });
    let inv = std::f32::consts::TAU / steps as f32;
    for s in 0..steps {
        let angle = s as f32 * inv;
        mesh.vertices.push(OverlayVertex {
            position: [
                center[0] + radius * angle.cos(),
                center[1] + radius * angle.sin(),
            ],
            depth,
            color,
        });
    }
    for s in 0..steps {
        let next = (s + 1) % steps;
        mesh.indices
            .extend_from_slice(&[base, base + 1 + s, base + 1 + next]);
    }
}

fn emit_ring(
    mesh: &mut OverlayMesh,
    center: [f32; 2],
    depth: f32,
    inner_r: f32,
    outer_r: f32,
    steps: u32,
    color: [f32; 4],
) {
    if outer_r <= inner_r || outer_r <= 0.1 || steps < 3 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    let inv = std::f32::consts::TAU / steps as f32;
    for s in 0..steps {
        let angle = s as f32 * inv;
        let (sin_a, cos_a) = angle.sin_cos();
        mesh.vertices.push(OverlayVertex {
            position: [center[0] + inner_r * cos_a, center[1] + inner_r * sin_a],
            depth,
            color,
        });
        mesh.vertices.push(OverlayVertex {
            position: [center[0] + outer_r * cos_a, center[1] + outer_r * sin_a],
            depth,
            color,
        });
    }
    for s in 0..steps {
        let i0 = base + s * 2;
        let o0 = i0 + 1;
        let n = (s + 1) % steps;
        let i1 = base + n * 2;
        let o1 = i1 + 1;
        mesh.indices.extend_from_slice(&[i0, o0, o1, i0, o1, i1]);
    }
}

fn emit_marker(mesh: &mut OverlayMesh, marker: ProjectedMarker) {
    if marker.fill_color[3] > 0.001 && marker.radius_px > 0.1 {
        emit_disc(
            mesh,
            marker.center,
            marker.depth,
            marker.radius_px,
            MARKER_STEPS,
            premultiply(marker.fill_color),
        );
    }
    if marker.stroke_color[3] > 0.001 && marker.stroke_width_px > 0.1 {
        let half_s = marker.stroke_width_px * 0.5;
        let inner = (marker.radius_px - half_s).max(0.0);
        let outer = marker.radius_px + half_s;
        emit_ring(
            mesh,
            marker.center,
            marker.depth,
            inner,
            outer,
            MARKER_STEPS,
            premultiply(marker.stroke_color),
        );
    }
    if marker.outer_ring_radius_px > marker.radius_px + 0.5 && marker.stroke_color[3] > 0.001 {
        let half_s = (marker.stroke_width_px * 0.45).max(0.75);
        let inner = (marker.outer_ring_radius_px - half_s).max(0.0);
        let outer = marker.outer_ring_radius_px + half_s;
        emit_ring(
            mesh,
            marker.center,
            marker.depth,
            inner,
            outer,
            MARKER_STEPS,
            premultiply(marker.stroke_color),
        );
    }
}
