//! Near-field and frustum-center prioritization for steep-pitch tile requests and lookahead.

use rustc_hash::FxHashSet;

use super::velocity::{normalized_position, CameraVelocityState};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    io::tile_sources::{outside_source_bounds, TileKind},
    render::view_state::ViewState,
    style::Style,
};

/// Pitch threshold (degrees) where far-horizon tiles compete with near-field tiles.
pub(super) const STEEP_PITCH_DEG: f64 = 50.0;
/// Near-field visible tiles dispatched ahead of steep-pitch lookahead tiles.
pub(super) const NEAR_FIELD_PRIMARY_SLICE: usize = 8;
const MAX_SUPPORTED_ZOOM: u8 = 24;

#[inline]
fn wrapped_dx(tx: f64, cx: f64) -> f64 {
    let mut d = (tx - cx).rem_euclid(1.0);
    if d > 0.5 {
        d -= 1.0;
    }
    d
}

/// Forward unit vector `[dx, dy]` in normalized `[0, 1]` Mercator space for `bearing_rad`.
#[inline]
fn forward_dir(bearing_rad: f64) -> [f64; 2] {
    [bearing_rad.sin(), -bearing_rad.cos()]
}

/// Computes a near-field / frustum-center priority score (smaller = higher priority).
#[inline]
fn frustum_weight(coords: WorldTileCoords, center: [f64; 2], fwd: [f64; 2]) -> f64 {
    let z = u8::from(coords.z);
    if z > MAX_SUPPORTED_ZOOM {
        return f64::INFINITY;
    }
    let scale = f64::from(1_i32 << u32::from(z));
    let tx = ((f64::from(coords.x) + 0.5) / scale).rem_euclid(1.0);
    let ty = (f64::from(coords.y) + 0.5) / scale;
    let dx = wrapped_dx(tx, center[0]);
    let dy = ty - center[1];
    let dist = dx.hypot(dy);
    let along = dx * fwd[0] + dy * fwd[1];
    let cross = (dx * fwd[1] - dy * fwd[0]).abs();
    let behind_penalty = if along < 0.0 { -along * 0.85 } else { 0.0 };
    dist + cross * 1.25 + behind_penalty
}

/// Writes `tiles` into `out` ordered by near-field and frustum-center weight, reusing `scored`.
pub(super) fn prioritize_view_tiles_into(
    view_state: &ViewState,
    tiles: &[WorldTileCoords],
    out: &mut Vec<WorldTileCoords>,
    scored: &mut Vec<(f64, WorldTileCoords)>,
) {
    let zoom = view_state.zoom().value();
    let center = normalized_position(view_state, zoom);
    let fwd = forward_dir(view_state.camera().get_bearing().0);
    scored.clear();
    scored.extend(
        tiles
            .iter()
            .copied()
            .map(|t| (frustum_weight(t, center, fwd), t)),
    );
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.clear();
    out.extend(scored.iter().map(|(_, t)| *t));
}

/// Returns `tiles` ordered by near-field and frustum-center weight (closest / most centered first).
#[cfg(test)]
pub(super) fn prioritize_view_tiles(
    view_state: &ViewState,
    tiles: &[WorldTileCoords],
) -> Vec<WorldTileCoords> {
    let mut out = Vec::with_capacity(tiles.len());
    let mut scored = Vec::with_capacity(tiles.len());
    prioritize_view_tiles_into(view_state, tiles, &mut out, &mut scored);
    out
}

/// Appends steep-pitch frustum-center and leading-flank lookahead tiles up to `total_cap`.
pub(super) fn append_canyon_lookahead(
    style: &Style,
    view_state: &ViewState,
    vel: CameraVelocityState,
    (base_z, max_zoom): (u8, Option<u8>),
    seen: &mut FxHashSet<WorldTileCoords>,
    planned: &mut Vec<WorldTileCoords>,
    total_cap: usize,
) -> usize {
    let canyon_cap = total_cap.saturating_sub(planned.len());
    if canyon_cap == 0 {
        return 0;
    }
    let dt = (0.5 + vel.speed_norm_xy() * f64::from(1_i32 << u32::from(base_z.min(24))) * 0.8)
        .clamp(0.5, 1.5);
    let mut added = 0;
    if vel.v_zoom > 0.15 {
        let next_z = base_z.saturating_add(1);
        if next_z <= MAX_SUPPORTED_ZOOM && max_zoom.is_none_or(|m| next_z <= m) {
            let dive_cap = (canyon_cap / 2).max(4).min(canyon_cap);
            let dive =
                plan_canyon_frustum_lookahead(style, view_state, vel, (next_z, dt), seen, dive_cap);
            added += dive.len();
            planned.extend(dive);
        }
    }
    let rem = total_cap.saturating_sub(planned.len());
    if rem > 0 {
        let extra = plan_canyon_frustum_lookahead(style, view_state, vel, (base_z, dt), seen, rem);
        added += extra.len();
        planned.extend(extra);
    }
    added
}

/// Plans steep-pitch near-field / leading-flank lookahead tiles along the predicted frustum sweep.
pub(super) fn plan_canyon_frustum_lookahead(
    style: &Style,
    view_state: &ViewState,
    vel: CameraVelocityState,
    (base_z, dt): (u8, f64),
    seen: &mut FxHashSet<WorldTileCoords>,
    cap: usize,
) -> Vec<WorldTileCoords> {
    let pitch_deg = view_state.camera().get_pitch().0.to_degrees().abs();
    if pitch_deg < STEEP_PITCH_DEG || cap == 0 || base_z > MAX_SUPPORTED_ZOOM {
        return Vec::new();
    }
    let Some(dim) = 1_i32.checked_shl(u32::from(base_z)) else {
        return Vec::new();
    };
    let zoom = view_state.zoom().value();
    let center = normalized_position(view_state, zoom);
    let bearing = view_state.camera().get_bearing().0;
    let aspect = (view_state.width() / view_state.height().max(1.0)).clamp(0.5, 3.0);
    let half_fov_x = ((view_state.field_of_view().0 * 0.5).tan() * aspect).atan();
    let turn_shift = if vel.v_bearing.abs() > 0.01 {
        vel.v_bearing.signum() * half_fov_x * 0.9 + (vel.v_bearing * dt).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let fwd = forward_dir(bearing + turn_shift);
    let dim_f = f64::from(dim);
    let ox = ((center[0].rem_euclid(1.0) * dim_f).floor() as i32).rem_euclid(dim);
    let oy = ((center[1].clamp(0.0, 1.0 - f64::EPSILON) * dim_f).floor() as i32).clamp(0, dim - 1);
    let reach: i32 = if pitch_deg >= 70.0 { 10 } else { 5 };
    let mut cands = Vec::new();
    for dy in -reach..=reach {
        let Some(ty) = oy.checked_add(dy).filter(|&y| y >= 0 && y < dim) else {
            continue;
        };
        for dx in -reach..=reach {
            let dist = f64::from(dx).hypot(f64::from(dy));
            if dist <= 0.0 || dist > f64::from(reach) + 0.5 {
                continue;
            }
            let along = f64::from(dx) * fwd[0] + f64::from(dy) * fwd[1];
            let align = along / dist;
            if align < 0.72 {
                continue;
            }
            let Some(tx) = ox.checked_add(dx).map(|x| x.rem_euclid(dim)) else {
                continue;
            };
            let tile = WorldTileCoords {
                x: tx,
                y: ty,
                z: ZoomLevel::new(base_z),
            };
            if !outside_source_bounds(style, TileKind::Vector, tile) && !seen.contains(&tile) {
                let cross = (f64::from(dx) * fwd[1] - f64::from(dy) * fwd[0]).abs();
                cands.push((dist + cross * 1.15 - align * 0.6, tile));
            }
        }
    }
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::with_capacity(cap.min(cands.len()));
    for (_, tile) in cands.into_iter().take(cap) {
        if seen.insert(tile) {
            out.push(tile);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        coords::{LatLon, WorldCoords, Zoom},
        window::PhysicalSize,
    };

    #[test]
    fn steep_pitch_prioritizes_near_field_frustum_center_before_far_periphery() {
        let zoom = Zoom::new(15.0);
        let pos = WorldCoords::from_lat_lon(LatLon::new(0.015, 0.015), zoom);
        let mut view = ViewState::new(
            PhysicalSize::new(1024, 768).expect("size"),
            pos,
            zoom,
            cgmath::Deg(78.0),
            cgmath::Deg(45.0),
        );
        view.camera_mut().set_bearing(cgmath::Deg(0.0));
        let center = normalized_position(&view, 15.0);
        let dim = f64::from(1_i32 << 15);
        let cx = (center[0] * dim).floor() as i32;
        let cy = (center[1] * dim).floor() as i32;
        let near = WorldTileCoords::from((cx, cy - 1, ZoomLevel::new(15)));
        let side = WorldTileCoords::from((cx + 3, cy - 1, ZoomLevel::new(15)));
        let far = WorldTileCoords::from((cx + 8, cy - 12, ZoomLevel::new(15)));
        let ordered = prioritize_view_tiles(&view, &[far, side, near]);
        assert_eq!(ordered, vec![near, side, far]);
    }
}
