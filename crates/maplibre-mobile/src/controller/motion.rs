//! Coasting, ramps and north lock: the motion that goes on after a gesture.

use super::MapController;
use crate::types::{CompassHeadingInfo, MobileMapError, MotionStepOutcome, NorthLockConfig};

#[uniffi::export]
impl MapController {
    /// Starts an exponential pan deceleration coast in Rust if speed exceeds the threshold.
    pub fn start_pan_coast(
        &self,
        now_secs: f64,
        anchor_x: f64,
        anchor_y: f64,
        vx: f64,
        vy: f64,
    ) -> bool {
        self.engine
            .start_pan_coast(now_secs, anchor_x, anchor_y, vx, vy)
    }

    /// Starts an exponential pinch-zoom release coast in Rust.
    pub fn start_zoom_coast(
        &self,
        now_secs: f64,
        anchor_x: f64,
        anchor_y: f64,
        velocity_zoom_per_sec: f64,
    ) -> bool {
        self.engine
            .start_zoom_coast(now_secs, anchor_x, anchor_y, velocity_zoom_per_sec)
    }

    /// Starts a smooth cubic anchored zoom ramp in Rust.
    pub fn start_zoom_ramp(
        &self,
        now_secs: f64,
        duration_secs: f64,
        anchor_x: f64,
        anchor_y: f64,
        total_delta_zoom: f64,
    ) {
        self.engine.start_zoom_ramp(
            now_secs,
            duration_secs,
            anchor_x,
            anchor_y,
            total_delta_zoom,
        );
    }

    /// Starts a smooth cubic pitch ramp to `target_pitch_deg`.
    pub fn start_pitch_ramp(
        &self,
        now_secs: f64,
        duration_secs: f64,
        target_pitch_deg: f64,
        north_locked: bool,
    ) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .start_pitch_ramp(now_secs, duration_secs, target_pitch_deg, north_locked)?)
    }

    /// Starts an underdamped spring bearing ramp to `target_bearing_deg`.
    pub fn start_bearing_ramp(
        &self,
        now_secs: f64,
        duration_secs: f64,
        target_bearing_deg: f64,
        lock_north_on_finish: bool,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.start_bearing_ramp(
            now_secs,
            duration_secs,
            target_bearing_deg,
            lock_north_on_finish,
        )?)
    }

    /// Cancels all active camera coasts and ramps.
    pub fn cancel_motion(&self) {
        self.engine.cancel_motion();
    }

    /// Whether any camera coast or spring/cubic ramp is currently active.
    pub fn has_active_motion(&self) -> bool {
        self.engine.has_active_motion()
    }

    /// Advances all active camera coasts and ramps in a single Rust worker tick.
    pub fn step_motion(
        &self,
        now_secs: f64,
        north_locked: bool,
    ) -> Result<MotionStepOutcome, MobileMapError> {
        Ok(self.engine.step_motion(now_secs, north_locked)?.into())
    }

    /// Maximum allowed camera pitch in degrees at `zoom` given `ceiling_deg`.
    pub fn max_allowed_pitch(&self, zoom: f64, ceiling_deg: f64) -> f64 {
        maplibre_ffi::max_allowed_pitch(zoom, ceiling_deg)
    }

    /// Returns shared north-lock deadzone and snap-back thresholds.
    pub fn north_lock_config(&self) -> NorthLockConfig {
        maplibre_ffi::north_lock_config().into()
    }

    /// Formats camera bearing into cardinal direction, rotation state, and accessibility speech.
    pub fn compass_heading(&self, bearing_deg: f64) -> CompassHeadingInfo {
        maplibre_ffi::compass_heading(bearing_deg).into()
    }

    /// Shortest signed angular delta in `[-180, 180)` from `from_deg` to `to_deg`.
    pub fn shortest_signed_angle_deg(&self, from_deg: f64, to_deg: f64) -> f64 {
        maplibre_ffi::shortest_signed_angle_deg(from_deg, to_deg)
    }
}
