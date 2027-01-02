//! Shared camera coasting, spring bearing snaps, and cubic zoom/pitch ramps driven from a
//! single per-frame Rust tick so Swift and Kotlin hosts stay thin gesture forwarders.

mod curves;

use cgmath::Point2;
pub use curves::{
    compass_heading, max_allowed_pitch, normalize_degrees, north_lock_config,
    shortest_signed_angle_deg, CompassHeadingInfo, MotionStepOutcome, NorthLockConfig,
};
use curves::{
    pan_coast_at_rest, pan_coast_offset, DEFAULT_PITCH_CEILING_DEG, MAX_COAST_STEP_PX,
    MAX_GESTURE_ZOOM, MAX_PAN_COAST_SPEED_PX, MIN_GESTURE_ZOOM, MIN_PAN_COAST_SPEED_PX,
    ZOOM_TAU_SECS,
};
use maplibre::headless::map::HeadlessMap;

use super::{camera, globe_pose, MapEngine};
use crate::types::FfiError;

#[derive(Clone, Copy)]
struct PanCoast {
    start_time: f64,
    anchor_x: f64,
    anchor_y: f64,
    vx: f64,
    vy: f64,
    applied_dx: f64,
    applied_dy: f64,
}

#[derive(Clone, Copy)]
struct ZoomCoast {
    start_time: f64,
    anchor_x: f64,
    anchor_y: f64,
    velocity_zoom_per_sec: f64,
    applied_zoom: f64,
}

#[derive(Clone, Copy)]
struct ZoomRamp {
    start_time: f64,
    duration: f64,
    anchor_x: f64,
    anchor_y: f64,
    total_delta_zoom: f64,
    applied_zoom: f64,
}

#[derive(Clone, Copy)]
struct PitchRamp {
    start_time: f64,
    duration: f64,
    to_pitch: f64,
    prev_ease: f64,
}

#[derive(Clone, Copy)]
struct BearingRamp {
    start_time: f64,
    duration: f64,
    from_deg: f64,
    delta_deg: f64,
    target_deg: f64,
    lock_north_on_finish: bool,
}

/// Active camera motion state owned by [`MapEngine`].
#[derive(Default)]
pub(super) struct CameraMotionState {
    pan_coast: Option<PanCoast>,
    zoom_coast: Option<ZoomCoast>,
    zoom_ramp: Option<ZoomRamp>,
    pitch_ramp: Option<PitchRamp>,
    bearing_ramp: Option<BearingRamp>,
}

impl CameraMotionState {
    fn cancel_all(&mut self) {
        self.pan_coast = None;
        self.zoom_coast = None;
        self.zoom_ramp = None;
        self.pitch_ramp = None;
        self.bearing_ramp = None;
    }

    fn has_active(&self) -> bool {
        self.pan_coast.is_some()
            || self.zoom_coast.is_some()
            || self.zoom_ramp.is_some()
            || self.pitch_ramp.is_some()
            || self.bearing_ramp.is_some()
    }

    fn apply_pan_coast(&mut self, map: &mut HeadlessMap, now: f64, north_locked: bool) -> bool {
        let Some(mut coast) = self.pan_coast else {
            return false;
        };
        let elapsed = (now - coast.start_time).max(0.0);
        let (total_dx, total_dy) = pan_coast_offset(coast.vx, coast.vy, elapsed);
        let rem_dx = total_dx - coast.applied_dx;
        let rem_dy = total_dy - coast.applied_dy;
        let dist = rem_dx.hypot(rem_dy);
        let mut moved = false;
        if dist > 0.05 {
            let steps = ((dist / MAX_COAST_STEP_PX).ceil() as usize).clamp(1, 16);
            let step_dx = rem_dx / steps as f64;
            let step_dy = rem_dy / steps as f64;
            let from_px = Point2::new(coast.anchor_x, coast.anchor_y);
            let to_px = Point2::new(coast.anchor_x + step_dx, coast.anchor_y + step_dy);
            for _ in 0..steps {
                drop(globe_pose::pan_globe_step(
                    map,
                    from_px,
                    to_px,
                    north_locked,
                    true,
                ));
            }
            coast.applied_dx = total_dx;
            coast.applied_dy = total_dy;
            moved = true;
        }
        self.pan_coast = (!pan_coast_at_rest(coast.vx, coast.vy, elapsed)).then_some(coast);
        moved
    }

    fn apply_zoom_coast(&mut self, map: &mut HeadlessMap, now: f64, north_locked: bool) -> bool {
        let Some(mut z_coast) = self.zoom_coast else {
            return false;
        };
        let elapsed = (now - z_coast.start_time).max(0.0);
        let total = (z_coast.velocity_zoom_per_sec
            * ZOOM_TAU_SECS
            * (1.0 - (-elapsed / ZOOM_TAU_SECS).exp()))
        .clamp(-1.2, 1.2);
        let delta = total - z_coast.applied_zoom;
        let mut moved = false;
        if delta.abs() > 1e-4 {
            let cur_zoom = camera::read_camera_state(map).zoom;
            let max_pitch = max_allowed_pitch(cur_zoom + delta, DEFAULT_PITCH_CEILING_DEG);
            drop(globe_pose::zoom_globe_step(
                map,
                Point2::new(z_coast.anchor_x, z_coast.anchor_y),
                delta.exp2(),
                (MIN_GESTURE_ZOOM, MAX_GESTURE_ZOOM),
                max_pitch,
                north_locked,
            ));
            z_coast.applied_zoom = total;
            moved = true;
        }
        let remaining = (z_coast.velocity_zoom_per_sec * ZOOM_TAU_SECS).abs()
            * (-elapsed / ZOOM_TAU_SECS).exp();
        self.zoom_coast = (remaining >= 0.004 && elapsed <= 0.6).then_some(z_coast);
        moved
    }

    fn apply_zoom_ramp(&mut self, map: &mut HeadlessMap, now: f64, north_locked: bool) -> bool {
        let Some(mut ramp) = self.zoom_ramp else {
            return false;
        };
        let t = ((now - ramp.start_time) / ramp.duration).clamp(0.0, 1.0);
        let target_applied = ramp.total_delta_zoom * curves::cubic_ease_in_out(t);
        let step = target_applied - ramp.applied_zoom;
        let mut moved = false;
        if step.abs() > 1e-4 {
            let cur_zoom = camera::read_camera_state(map).zoom;
            let max_pitch = max_allowed_pitch(cur_zoom + step, DEFAULT_PITCH_CEILING_DEG);
            drop(globe_pose::zoom_globe_step(
                map,
                Point2::new(ramp.anchor_x, ramp.anchor_y),
                step.exp2(),
                (MIN_GESTURE_ZOOM, MAX_GESTURE_ZOOM),
                max_pitch,
                north_locked,
            ));
            ramp.applied_zoom = target_applied;
            moved = true;
        }
        self.zoom_ramp = (t < 1.0).then_some(ramp);
        moved
    }

    fn apply_pitch_ramp(&mut self, map: &mut HeadlessMap, now: f64, north_locked: bool) -> bool {
        let Some(mut ramp) = self.pitch_ramp else {
            return false;
        };
        let t = ((now - ramp.start_time) / ramp.duration).clamp(0.0, 1.0);
        let ease = curves::cubic_ease_in_out(t);
        let frac = if t >= 1.0 || ramp.prev_ease >= 0.9999 {
            1.0
        } else {
            ((ease - ramp.prev_ease) / (1.0 - ramp.prev_ease)).clamp(0.0, 1.0)
        };
        ramp.prev_ease = ease;
        let cur_zoom = camera::read_camera_state(map).zoom;
        let max_pitch = max_allowed_pitch(cur_zoom, DEFAULT_PITCH_CEILING_DEG);
        drop(globe_pose::snap_globe_step(
            map,
            false,
            0.0,
            true,
            ramp.to_pitch,
            frac,
            max_pitch,
            north_locked,
        ));
        self.pitch_ramp = (t < 1.0).then_some(ramp);
        true
    }

    fn apply_bearing_ramp(&mut self, map: &mut HeadlessMap, now: f64) -> (bool, bool) {
        let Some(ramp) = self.bearing_ramp else {
            return (false, false);
        };
        let t = ((now - ramp.start_time) / ramp.duration).clamp(0.0, 1.0);
        let eased = curves::apple_snap_spring_ease(t);
        let finished = t >= 1.0;
        let cam = camera::read_camera_state(map);
        let max_pitch = max_allowed_pitch(cam.zoom, DEFAULT_PITCH_CEILING_DEG);
        let mut locked_north = false;
        if !finished {
            let desired = normalize_degrees(ramp.from_deg + ramp.delta_deg * eased);
            let step_delta = shortest_signed_angle_deg(cam.bearing_deg, desired);
            drop(globe_pose::orbit_globe_step(
                map, step_delta, 0.0, max_pitch, false,
            ));
        } else {
            drop(globe_pose::snap_globe_step(
                map,
                true,
                ramp.target_deg,
                false,
                0.0,
                1.0,
                max_pitch,
                ramp.lock_north_on_finish,
            ));
            locked_north = ramp.lock_north_on_finish;
            self.bearing_ramp = None;
        }
        (true, locked_north)
    }
}

impl MapEngine {
    /// Starts an exponential pan deceleration coast if release speed exceeds the threshold.
    pub fn start_pan_coast(
        &self,
        now_secs: f64,
        anchor_x: f64,
        anchor_y: f64,
        vx: f64,
        vy: f64,
    ) -> bool {
        if ![now_secs, anchor_x, anchor_y, vx, vy]
            .iter()
            .all(|v| v.is_finite())
        {
            return false;
        }
        let speed = vx.hypot(vy);
        if speed < MIN_PAN_COAST_SPEED_PX {
            return false;
        }
        let scale = speed.min(MAX_PAN_COAST_SPEED_PX) / speed;
        let mut state = self
            .motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pan_coast = Some(PanCoast {
            start_time: now_secs,
            anchor_x,
            anchor_y,
            vx: vx * scale,
            vy: vy * scale,
            applied_dx: 0.0,
            applied_dy: 0.0,
        });
        true
    }

    /// Starts an exponential pinch-zoom release coast anchored at `(anchor_x, anchor_y)`.
    pub fn start_zoom_coast(
        &self,
        now_secs: f64,
        anchor_x: f64,
        anchor_y: f64,
        velocity_zoom_per_sec: f64,
    ) -> bool {
        if ![now_secs, anchor_x, anchor_y, velocity_zoom_per_sec]
            .iter()
            .all(|v| v.is_finite())
            || velocity_zoom_per_sec.abs() < 0.05
        {
            return false;
        }
        let mut state = self
            .motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.zoom_coast = Some(ZoomCoast {
            start_time: now_secs,
            anchor_x,
            anchor_y,
            velocity_zoom_per_sec: velocity_zoom_per_sec.clamp(-8.0, 8.0),
            applied_zoom: 0.0,
        });
        true
    }

    /// Starts a smooth cubic anchored zoom ramp (e.g., double-tap or two-finger tap).
    pub fn start_zoom_ramp(
        &self,
        now_secs: f64,
        duration_secs: f64,
        anchor_x: f64,
        anchor_y: f64,
        total_delta_zoom: f64,
    ) {
        if ![
            now_secs,
            duration_secs,
            anchor_x,
            anchor_y,
            total_delta_zoom,
        ]
        .iter()
        .all(|v| v.is_finite())
        {
            return;
        }
        let mut state = self
            .motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.cancel_all();
        state.zoom_ramp = Some(ZoomRamp {
            start_time: now_secs,
            duration: duration_secs.max(0.05),
            anchor_x,
            anchor_y,
            total_delta_zoom,
            applied_zoom: 0.0,
        });
    }

    /// Starts a smooth cubic pitch ramp to `target_pitch_deg`.
    pub fn start_pitch_ramp(
        &self,
        now_secs: f64,
        duration_secs: f64,
        target_pitch_deg: f64,
        north_locked: bool,
    ) -> Result<(), FfiError> {
        if ![now_secs, duration_secs, target_pitch_deg]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(FfiError::InvalidNumber("start_pitch_ramp"));
        }
        let cam = self.camera()?;
        let max_pitch = max_allowed_pitch(cam.zoom, DEFAULT_PITCH_CEILING_DEG);
        let clamped = target_pitch_deg.clamp(0.0, max_pitch);
        let mut state = self
            .motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pan_coast = None;
        if (clamped - cam.pitch_deg).abs() < 0.05 {
            state.pitch_ramp = None;
            drop(state);
            return self.snap_globe_toward(false, 0.0, true, clamped, 1.0, max_pitch, north_locked);
        }
        state.pitch_ramp = Some(PitchRamp {
            start_time: now_secs,
            duration: duration_secs.max(0.05),
            to_pitch: clamped,
            prev_ease: 0.0,
        });
        Ok(())
    }

    /// Starts an underdamped spring bearing ramp to `target_bearing_deg`.
    pub fn start_bearing_ramp(
        &self,
        now_secs: f64,
        duration_secs: f64,
        target_bearing_deg: f64,
        lock_north_on_finish: bool,
    ) -> Result<(), FfiError> {
        if ![now_secs, duration_secs, target_bearing_deg]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(FfiError::InvalidNumber("start_bearing_ramp"));
        }
        let cam = self.camera()?;
        let max_pitch = max_allowed_pitch(cam.zoom, DEFAULT_PITCH_CEILING_DEG);
        let delta = shortest_signed_angle_deg(cam.bearing_deg, target_bearing_deg);
        let mut state = self
            .motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if delta.abs() < 0.05 {
            state.bearing_ramp = None;
            drop(state);
            return self.snap_globe_toward(
                true,
                target_bearing_deg,
                false,
                0.0,
                1.0,
                max_pitch,
                lock_north_on_finish,
            );
        }
        state.bearing_ramp = Some(BearingRamp {
            start_time: now_secs,
            duration: duration_secs.max(0.05),
            from_deg: cam.bearing_deg,
            delta_deg: delta,
            target_deg: target_bearing_deg,
            lock_north_on_finish,
        });
        Ok(())
    }

    /// Cancels all active coasts and camera ramps.
    pub fn cancel_motion(&self) {
        self.motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cancel_all();
    }

    /// Whether any coast or spring/cubic camera ramp is currently active.
    pub fn has_active_motion(&self) -> bool {
        self.motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .has_active()
    }

    /// Advances all active camera coasts and ramps in one worker call.
    pub fn step_motion(
        &self,
        now_secs: f64,
        north_locked: bool,
    ) -> Result<MotionStepOutcome, FfiError> {
        if !now_secs.is_finite() {
            return Err(FfiError::InvalidNumber("now_secs"));
        }
        let motion = std::sync::Arc::clone(&self.motion);
        if !motion
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .has_active()
        {
            return Ok(MotionStepOutcome {
                moved: false,
                active: false,
                locked_north: false,
            });
        }
        Ok(self.runtime.handle().call_blocking(move |map| {
            let mut state = motion
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut moved = false;
            moved |= state.apply_pan_coast(map, now_secs, north_locked);
            moved |= state.apply_zoom_coast(map, now_secs, north_locked);
            moved |= state.apply_zoom_ramp(map, now_secs, north_locked);
            moved |= state.apply_pitch_ramp(map, now_secs, north_locked);
            let (b_moved, locked_north) = state.apply_bearing_ramp(map, now_secs);
            moved |= b_moved;
            MotionStepOutcome {
                moved,
                active: state.has_active(),
                locked_north,
            }
        })?)
    }
}
