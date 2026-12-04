use super::{premultiply, ProjectedMarker, ScreenPoint};
use crate::overlay::{OverlayMesh, OverlayVertex};

const HALF_CAP_STEPS: u32 = 8;
const MARKER_STEPS: u32 = 24;

pub(super) fn emit_half_cap(
    mesh: &mut OverlayMesh,
    center: ScreenPoint,
    out_dir: [f32; 2],
    radius: f32,
    color: [f32; 4],
) {
    if radius <= 0.1 {
        return;
    }
    let right = [-out_dir[1], out_dir[0]];
    let base = mesh.vertices.len() as u32;
    mesh.vertices.push(OverlayVertex {
        position: center.pos,
        depth: center.depth,
        color,
    });
    for s in 0..=HALF_CAP_STEPS {
        let frac = s as f32 / HALF_CAP_STEPS as f32;
        let angle = (frac - 0.5) * std::f32::consts::PI;
        let (sin_a, cos_a) = angle.sin_cos();
        let ox = (out_dir[0] * cos_a + right[0] * sin_a) * radius;
        let oy = (out_dir[1] * cos_a + right[1] * sin_a) * radius;
        mesh.vertices.push(OverlayVertex {
            position: [center.pos[0] + ox, center.pos[1] + oy],
            depth: center.depth,
            color,
        });
    }
    for s in 0..HALF_CAP_STEPS {
        mesh.indices
            .extend_from_slice(&[base, base + 1 + s, base + 2 + s]);
    }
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

pub(super) fn emit_marker(mesh: &mut OverlayMesh, marker: ProjectedMarker) {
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
