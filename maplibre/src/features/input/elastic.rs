//! Elastic rubber-band overscroll, critically-damped spring-back, and magnetic north detent.

use std::time::Duration;

use cgmath::{Deg, Point2, Rad, Vector2};

use super::InputController;
use crate::{coords::Zoom, render::view_state::ViewState};

/// Configuration for elastic camera overscroll, spring-back, and north magnetic detent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraElasticConfig {
    /// Master switch; disabled by default so deterministic hard-clamp input remains unchanged.
    pub enabled: bool,
    /// Resistance factor controlling how quickly rubber-band displacement saturates.
    pub rubber_band_resistance: f64,
    /// Critically-damped spring stiffness (`omega = sqrt(stiffness)`).
    pub spring_stiffness: f64,
    /// Maximum elastic zoom overshoot beyond `[min_zoom, max_zoom]`.
    pub max_zoom_overscroll: f64,
    /// Maximum elastic pitch overshoot in degrees beyond `[0, max_pitch]`.
    pub max_pitch_overscroll_deg: f64,
    /// Maximum elastic pan overshoot in world pixels beyond mercator bounds.
    pub max_pan_overscroll_px: f64,
    /// Bearing threshold in degrees around due north (`0°`) that triggers magnetic detent.
    pub north_detent_threshold_deg: f64,
}

impl Default for CameraElasticConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            rubber_band_resistance: 0.55,
            spring_stiffness: 120.0,
            max_zoom_overscroll: 0.8,
            max_pitch_overscroll_deg: 12.0,
            max_pan_overscroll_px: 120.0,
            north_detent_threshold_deg: 5.0,
        }
    }
}

impl CameraElasticConfig {
    /// Returns a configuration with elastic overscroll, spring-back, and north detent enabled.
    pub fn enabled_default() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }
}

/// Active spring-back velocities for elastic camera recovery.
#[derive(Debug, Clone, Copy)]
pub struct CameraElasticState {
    zoom_velocity: f64,
    pitch_velocity: f64,
    bearing_velocity: f64,
    pan_velocity: Vector2<f64>,
    active: bool,
}

impl Default for CameraElasticState {
    fn default() -> Self {
        Self {
            zoom_velocity: 0.0,
            pitch_velocity: 0.0,
            bearing_velocity: 0.0,
            pan_velocity: Vector2::new(0.0, 0.0),
            active: false,
        }
    }
}

impl CameraElasticState {
    /// Whether any elastic spring-back or north-detent settle is currently running.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Resets all spring velocities and marks the state idle.
    pub fn reset(&mut self) {
        self.zoom_velocity = 0.0;
        self.pitch_velocity = 0.0;
        self.bearing_velocity = 0.0;
        self.pan_velocity = Vector2::new(0.0, 0.0);
        self.active = false;
    }

    /// Advances critically-damped spring-back toward legal zoom, pitch, pan, and north-detent
    /// targets. Returns `true` when the camera was modified.
    pub fn step_spring_back(
        &mut self,
        view_state: &mut ViewState,
        min_zoom: f64,
        max_zoom: f64,
        config: &CameraElasticConfig,
        dt: Duration,
    ) -> bool {
        if !config.enabled || dt.is_zero() {
            self.active = false;
            return false;
        }
        let stiffness = config.spring_stiffness.max(1.0);
        let (z_chg, z_act) = self.spring_zoom(view_state, min_zoom, max_zoom, stiffness, dt);
        let (p_chg, p_act) = self.spring_pitch(view_state, stiffness, dt);
        let (b_chg, b_act) =
            self.spring_bearing(view_state, config.north_detent_threshold_deg, stiffness, dt);
        let (m_chg, m_act) = self.spring_pan(view_state, stiffness, dt);
        self.active = z_act || p_act || b_act || m_act;
        z_chg || p_chg || b_chg || m_chg
    }

    fn spring_zoom(
        &mut self,
        view_state: &mut ViewState,
        min_zoom: f64,
        max_zoom: f64,
        stiffness: f64,
        dt: Duration,
    ) -> (bool, bool) {
        let zoom = view_state.zoom().value();
        let target = zoom.clamp(min_zoom, max_zoom);
        if (zoom - target).abs() <= 1e-4 && self.zoom_velocity.abs() <= 1e-3 {
            return (false, false);
        }
        let next = spring_step(zoom, target, &mut self.zoom_velocity, stiffness, dt);
        view_state.update_zoom(Zoom::new(next));
        let active = (next - target).abs() > 1e-4 || self.zoom_velocity.abs() > 1e-3;
        (true, active)
    }

    fn spring_pitch(
        &mut self,
        view_state: &mut ViewState,
        stiffness: f64,
        dt: Duration,
    ) -> (bool, bool) {
        let max_pitch = view_state.camera().max_pitch().0.to_degrees();
        let pitch = view_state.camera().get_pitch().0.to_degrees();
        let target = pitch.clamp(0.0, max_pitch);
        if (pitch - target).abs() <= 1e-4 && self.pitch_velocity.abs() <= 1e-3 {
            return (false, false);
        }
        let next = spring_step(pitch, target, &mut self.pitch_velocity, stiffness, dt);
        view_state.camera_mut().set_pitch(Deg(next));
        let active = (next - target).abs() > 1e-4 || self.pitch_velocity.abs() > 1e-3;
        (true, active)
    }

    fn spring_bearing(
        &mut self,
        view_state: &mut ViewState,
        threshold_deg: f64,
        stiffness: f64,
        dt: Duration,
    ) -> (bool, bool) {
        if threshold_deg <= 0.0 {
            return (false, false);
        }
        let bearing = normalize_angle_deg(view_state.camera().get_bearing().0.to_degrees());
        if bearing.abs() > threshold_deg
            || (bearing.abs() <= 1e-4 && self.bearing_velocity.abs() <= 1e-3)
        {
            return (false, false);
        }
        let next = spring_step(bearing, 0.0, &mut self.bearing_velocity, stiffness, dt);
        view_state.camera_mut().set_bearing(Rad::from(Deg(next)));
        let active = next.abs() > 1e-4 || self.bearing_velocity.abs() > 1e-3;
        (true, active)
    }

    fn spring_pan(
        &mut self,
        view_state: &mut ViewState,
        stiffness: f64,
        dt: Duration,
    ) -> (bool, bool) {
        let Some((min_pt, max_pt)) = view_state.camera().world_bounds_px() else {
            return (false, false);
        };
        let pos = view_state.camera().position();
        let target = Point2::new(
            pos.x.clamp(min_pt.x, max_pt.x),
            pos.y.clamp(min_pt.y, max_pt.y),
        );
        if (pos.x - target.x).abs() <= 1e-4
            && (pos.y - target.y).abs() <= 1e-4
            && self.pan_velocity.x.abs() <= 1e-3
            && self.pan_velocity.y.abs() <= 1e-3
        {
            return (false, false);
        }
        let nx = spring_step(pos.x, target.x, &mut self.pan_velocity.x, stiffness, dt);
        let ny = spring_step(pos.y, target.y, &mut self.pan_velocity.y, stiffness, dt);
        view_state
            .camera_mut()
            .move_to_unclamped(Point2::new(nx, ny));
        let active = (nx - target.x).abs() > 1e-4
            || (ny - target.y).abs() > 1e-4
            || self.pan_velocity.x.abs() > 1e-3
            || self.pan_velocity.y.abs() > 1e-3;
        (true, active)
    }
}

/// Maps a signed raw `overshoot` past a bound into a smoothly saturating elastic offset whose
/// magnitude stays strictly below `limit`.
pub fn rubber_band(overshoot: f64, limit: f64, resistance: f64) -> f64 {
    if limit <= 0.0 || resistance <= 0.0 || overshoot.abs() <= f64::EPSILON {
        return 0.0;
    }
    let abs = overshoot.abs();
    let scaled = (1.0 - 1.0 / ((abs * resistance / limit) + 1.0)) * limit;
    scaled.copysign(overshoot)
}

/// Returns `value` unchanged inside `[min, max]`, or applies [`rubber_band`] resistance beyond
/// either bound.
pub fn elastic_clamp(value: f64, min: f64, max: f64, limit: f64, resistance: f64) -> f64 {
    if value < min {
        min + rubber_band(value - min, limit, resistance)
    } else if value > max {
        max + rubber_band(value - max, limit, resistance)
    } else {
        value
    }
}

/// Wraps an angle in degrees to `(-180.0, 180.0]`.
pub fn normalize_angle_deg(deg: f64) -> f64 {
    let mut wrapped = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if wrapped <= -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// Applies a magnetic north detent: snaps bearings within `threshold_deg` of `0°` to `0.0`.
pub fn apply_north_detent(bearing_deg: f64, threshold_deg: f64) -> f64 {
    let normalized = normalize_angle_deg(bearing_deg);
    if threshold_deg > 0.0 && normalized.abs() <= threshold_deg {
        0.0
    } else {
        normalized
    }
}

/// Advances a critically-damped spring from `current` toward `target` over `dt`.
pub fn spring_step(
    current: f64,
    target: f64,
    velocity: &mut f64,
    stiffness: f64,
    dt: Duration,
) -> f64 {
    let t = dt.as_secs_f64();
    if t <= 0.0 || stiffness <= 0.0 {
        return current;
    }
    let omega = stiffness.sqrt();
    let x0 = current - target;
    let v0 = *velocity;
    let decay = (-omega * t).exp();
    let c2 = v0 + omega * x0;
    let x = (x0 + c2 * t) * decay;
    let v = (v0 - omega * c2 * t) * decay;
    if x.abs() < 1e-4 && v.abs() < 1e-3 {
        *velocity = 0.0;
        target
    } else {
        *velocity = v;
        target + x
    }
}

impl InputController {
    /// Returns the current elastic overscroll and north-detent configuration.
    pub fn elastic_config(&self) -> &CameraElasticConfig {
        &self.elastic_config
    }

    /// Updates the elastic overscroll and north-detent configuration.
    pub fn set_elastic_config(&mut self, config: CameraElasticConfig) {
        self.elastic_config = config;
        if !config.enabled {
            self.elastic_state.reset();
        }
    }

    /// Whether any pointer, touch, or keyboard gesture is actively manipulating the camera.
    pub(super) fn is_gesture_active(&self) -> bool {
        self.pan_handler.is_coasting()
            || self.pinch_handler.is_coasting()
            || self.camera_handler.is_active()
            || self.shift_handler.is_active()
            || self.navigation_state.is_animating()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cgmath::{Deg, Point2, Rad};

    use super::*;
    use crate::{
        coords::{WorldCoords, Zoom},
        render::view_state::ViewState,
        window::PhysicalSize,
    };

    #[test]
    fn rubber_band_is_monotonic_antisymmetric_and_bounded() {
        let limit = 12.0;
        let r1 = rubber_band(2.0, limit, 0.55);
        let r2 = rubber_band(10.0, limit, 0.55);
        let r3 = rubber_band(1000.0, limit, 0.55);
        assert!(r1 > 0.0 && r1 < r2 && r2 < r3 && r3 < limit);
        assert!((rubber_band(-10.0, limit, 0.55) + r2).abs() < 1e-12);
        assert_eq!(elastic_clamp(5.0, 0.0, 10.0, limit, 0.55), 5.0);
        let clamped_neg = elastic_clamp(-5.0, 0.0, 10.0, limit, 0.55);
        assert!(clamped_neg < 0.0 && clamped_neg > -limit);
    }

    #[test]
    fn north_detent_snaps_within_threshold_and_preserves_outside() {
        assert_eq!(apply_north_detent(3.5, 5.0), 0.0);
        assert_eq!(apply_north_detent(-4.9, 5.0), 0.0);
        assert_eq!(apply_north_detent(358.0, 5.0), 0.0);
        assert!((apply_north_detent(12.0, 5.0) - 12.0).abs() < 1e-12);
        assert!((apply_north_detent(350.0, 5.0) + 10.0).abs() < 1e-12);
    }

    #[test]
    fn spring_back_recovers_zoom_negative_pitch_pan_and_north_detent() {
        let Some(size) = PhysicalSize::new(800, 600) else {
            assert!(false, "window size must be non-zero");
            return;
        };
        let mut view = ViewState::new(
            size,
            WorldCoords::from((0.0, 0.0)),
            Zoom::new(18.5),
            Deg(60.0),
            Deg(36.87),
        );
        view.camera_mut().set_pitch(Deg(-8.0));
        view.camera_mut().set_bearing(Rad::from(Deg(3.0)));
        view.camera_mut()
            .set_mercator_bounds(Some((Point2::new(0.2, 0.2), Point2::new(0.8, 0.8))));
        let Some((min_px, max_px)) = view.camera().world_bounds_px() else {
            assert!(false, "world bounds should be active");
            return;
        };
        view.camera_mut()
            .move_to_unclamped(Point2::new(max_px.x + 100.0, min_px.y - 100.0));

        let mut controller = InputController::new(1.0, 1.0, 1.0);
        controller.set_elastic_config(CameraElasticConfig::enabled_default());
        let dt = Duration::from_millis(16);

        let cfg = *controller.elastic_config();
        for _ in 0..120 {
            controller
                .elastic_state
                .step_spring_back(&mut view, 0.0, 18.0, &cfg, dt);
        }

        let Some((final_min, final_max)) = view.camera().world_bounds_px() else {
            assert!(false, "world bounds should stay active");
            return;
        };
        assert!((view.zoom().value() - 18.0).abs() < 1e-3);
        assert!(view.camera().get_pitch().0.to_degrees().abs() < 1e-3);
        assert!(view.camera().get_bearing().0.to_degrees().abs() < 1e-3);
        assert!(view.camera().position().x >= final_min.x - 1e-2);
        assert!(view.camera().position().x <= final_max.x + 1e-2);
        assert!(view.camera().position().y >= final_min.y - 1e-2);
        assert!(view.camera().position().y <= final_max.y + 1e-2);
        assert!(!controller.elastic_state.is_active());
    }
}
