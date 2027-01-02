//! Single-worker-call step helpers shared by `globe_pose` and the `motion` coast/ramp loop.

use cgmath::Point2;
use maplibre::headless::map::HeadlessMap;

use super::{
    orbit_globe_impl, pan, shortest_signed_angle_deg, try_enter_free_globe, zoom,
};
use crate::{engine::camera, types::FfiError};

pub(in crate::engine) fn pan_globe_step(
    map: &mut HeadlessMap,
    from_px: Point2<f64>,
    to_px: Point2<f64>,
    north_locked: bool,
    started_on_globe: bool,
) -> Result<bool, FfiError> {
    if try_enter_free_globe(map) {
        Ok(pan::pan_globe_impl(
            map,
            None,
            from_px,
            to_px,
            north_locked,
            started_on_globe,
        ))
    } else {
        pan::pan_mercator_impl(map, None, from_px, to_px, north_locked)
    }
}

pub(in crate::engine) fn zoom_globe_step(
    map: &mut HeadlessMap,
    pixel: Point2<f64>,
    scale_factor: f64,
    zoom_bounds: (f64, f64),
    max_pitch_deg: f64,
    north_locked: bool,
) -> Result<(), FfiError> {
    if try_enter_free_globe(map) {
        zoom::zoom_globe_impl(
            map,
            pixel,
            scale_factor,
            zoom_bounds,
            max_pitch_deg,
            north_locked,
        );
        Ok(())
    } else {
        zoom::zoom_mercator_impl(
            map,
            pixel,
            scale_factor,
            zoom_bounds,
            max_pitch_deg,
            north_locked,
        )
    }
}

pub(in crate::engine) fn orbit_globe_step(
    map: &mut HeadlessMap,
    delta_bearing_deg: f64,
    delta_pitch_deg: f64,
    max_pitch_deg: f64,
    north_locked: bool,
) -> Result<(), FfiError> {
    orbit_globe_impl(
        map,
        delta_bearing_deg,
        delta_pitch_deg,
        max_pitch_deg,
        north_locked,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "Matches snap_globe_toward parameter set inside a single worker call"
)]
pub(in crate::engine) fn snap_globe_step(
    map: &mut HeadlessMap,
    snap_bearing: bool,
    target_bearing_deg: f64,
    snap_pitch: bool,
    target_pitch_deg: f64,
    fraction: f64,
    max_pitch_deg: f64,
    lock_north: bool,
) -> Result<(), FfiError> {
    let frac = fraction.clamp(0.0, 1.0);
    let max_pitch = max_pitch_deg.clamp(0.0, 89.0);
    let cur = camera::read_camera_state(map);
    let db = if snap_bearing {
        shortest_signed_angle_deg(cur.bearing_deg, target_bearing_deg) * frac
    } else {
        0.0
    };
    let dp = if snap_pitch {
        (target_pitch_deg.clamp(0.0, max_pitch) - cur.pitch_deg) * frac
    } else {
        0.0
    };
    let exact_lock = lock_north && snap_bearing && frac >= 1.0;
    orbit_globe_impl(map, db, dp, max_pitch, exact_lock)
}
