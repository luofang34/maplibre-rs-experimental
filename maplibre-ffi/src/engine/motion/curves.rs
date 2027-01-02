//! Pure camera damping curves, north-lock constants, and compass heading helpers shared by
//! SwiftUI (`MapLibreKit`) and Jetpack Compose (`maplibre-kit`).

/// Apple Maps measured pan half-life (`125 ms`), matching `maplibre::input::PanDeceleration`.
pub(super) const PAN_HALF_LIFE_SECS: f64 = 0.125;
/// Time constant `tau = half_life / ln(2)` for exponential pan deceleration.
pub(super) const PAN_TAU_SECS: f64 = PAN_HALF_LIFE_SECS / std::f64::consts::LN_2;
/// Remaining coast distance (logical px) below which a pan coast comes to rest.
pub(super) const PAN_REST_DISTANCE_PX: f64 = 0.5;
/// Maximum logical pixel step per coast substep so globe curvature tracks accurately.
pub(super) const MAX_COAST_STEP_PX: f64 = 16.0;
/// Minimum release speed (logical px/s) required to start a pan coast.
pub(super) const MIN_PAN_COAST_SPEED_PX: f64 = 28.0;
/// Upper clamp on release speed (logical px/s) to prevent runaway jumps.
pub(super) const MAX_PAN_COAST_SPEED_PX: f64 = 5500.0;

/// Short half-life (`85 ms`) for subtle pinch-zoom release inertia.
pub(super) const ZOOM_HALF_LIFE_SECS: f64 = 0.085;
/// Time constant `tau = half_life / ln(2)` for exponential zoom deceleration.
pub(super) const ZOOM_TAU_SECS: f64 = ZOOM_HALF_LIFE_SECS / std::f64::consts::LN_2;

/// Minimum continuous zoom bounds used by gesture coasting and zoom ramps.
pub(super) const MIN_GESTURE_ZOOM: f64 = 0.5;
/// Maximum continuous zoom bound used by gesture coasting and zoom ramps.
pub(super) const MAX_GESTURE_ZOOM: f64 = 20.0;
/// Default pitch ceiling in degrees for 3D tilt gestures and pitch ramps.
pub(super) const DEFAULT_PITCH_CEILING_DEG: f64 = 75.0;

/// Outcome of advancing one VSync tick of the Rust camera motion state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionStepOutcome {
    /// Whether the camera moved during this tick.
    pub moved: bool,
    /// Whether any coast or spring/cubic ramp remains active.
    pub active: bool,
    /// When `true`, a bearing snap finished with north-lock re-engaged.
    pub locked_north: bool,
}

/// Shared north-lock deadzone and snap-back thresholds for gesture recognizers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NorthLockConfig {
    /// Two-finger rotation twist (radians) required to unlock north-up lock (`~5.2°`).
    pub break_radians: f64,
    /// Bearing distance from north (°) that snaps back when rotation started locked.
    pub snap_threshold_locked_deg: f64,
    /// Bearing distance from north (°) that snaps back when rotation started unlocked.
    pub snap_threshold_unlocked_deg: f64,
}

/// Formatted compass heading metadata derived from camera bearing.
#[derive(Clone, Debug, PartialEq)]
pub struct CompassHeadingInfo {
    /// Normalized bearing in `[0, 360)`.
    pub normalized_deg: f64,
    /// Whether the map is rotated meaningfully away from north (`> 0.5°`).
    pub is_rotated: bool,
    /// Short cardinal label (`"N"`, `"NE"`, `"E"`, etc.).
    pub cardinal: String,
    /// Spoken accessibility phrase (e.g., `"45 degrees northeast"`).
    pub spoken: String,
}

const CARDINALS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
const SPOKEN: [&str; 8] = [
    "north",
    "northeast",
    "east",
    "southeast",
    "south",
    "southwest",
    "west",
    "northwest",
];

/// Returns the shared north-lock deadzone and snap thresholds.
#[must_use]
pub const fn north_lock_config() -> NorthLockConfig {
    NorthLockConfig {
        break_radians: 0.09,
        snap_threshold_locked_deg: 8.0,
        snap_threshold_unlocked_deg: 6.5,
    }
}

/// Lightly underdamped spring curve (`~3%` overshoot around `t = 0.42`, settled at `1.0`).
#[must_use]
pub fn apple_snap_spring_ease(t: f64) -> f64 {
    let x = t.clamp(0.0, 1.0);
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let raw = |u: f64| 1.0 - (-8.14 * u).exp() * ((7.40 * u).cos() + 1.10 * (7.40 * u).sin());
    raw(x) / raw(1.0)
}

/// Cubic ease-in-out curve used by pitch and zoom ramps.
#[must_use]
pub fn cubic_ease_in_out(t: f64) -> f64 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        return 4.0 * x * x * x;
    }
    let f = -2.0 * x + 2.0;
    1.0 - (f * f * f) / 2.0
}

/// Maximum allowed camera pitch at a given zoom level (`0°` at `z <= 2.4`, ramping to
/// `ceiling_deg` by `z = 5.4`).
#[must_use]
pub fn max_allowed_pitch(zoom: f64, ceiling_deg: f64) -> f64 {
    if !zoom.is_finite() || zoom <= 2.4 {
        return 0.0;
    }
    let ramp = ((zoom - 2.4) / 3.0).clamp(0.0, 1.0);
    ramp * ceiling_deg.clamp(0.0, 89.0)
}

/// Shortest signed angular delta in `[-180, 180)` from `from_deg` to `to_deg`.
#[must_use]
pub fn shortest_signed_angle_deg(from_deg: f64, to_deg: f64) -> f64 {
    let diff = (to_deg - from_deg).rem_euclid(360.0);
    (diff + 540.0).rem_euclid(360.0) - 180.0
}

/// Normalizes an angle into `[0, 360)` degrees.
#[must_use]
pub fn normalize_degrees(raw_deg: f64) -> f64 {
    if !raw_deg.is_finite() {
        return 0.0;
    }
    raw_deg.rem_euclid(360.0)
}

/// Computes normalized bearing, rotation state, cardinal label, and spoken accessibility text.
#[must_use]
pub fn compass_heading(bearing_deg: f64) -> CompassHeadingInfo {
    let normalized_deg = normalize_degrees(bearing_deg);
    let is_rotated = shortest_signed_angle_deg(normalized_deg, 0.0).abs() > 0.5;
    let idx = (((normalized_deg + 22.5) / 45.0).floor() as usize) % 8;
    let deg_rounded = (normalized_deg.round() as i64).rem_euclid(360);
    let cardinal = CARDINALS.get(idx).copied().unwrap_or("N").to_owned();
    let dir = SPOKEN.get(idx).copied().unwrap_or("north");
    CompassHeadingInfo {
        normalized_deg,
        is_rotated,
        cardinal,
        spoken: format!("{deg_rounded} degrees {dir}"),
    }
}

/// Exponential pan coast offset at `elapsed` seconds after release at `(vx, vy)` logical px/s.
pub(super) fn pan_coast_offset(vx: f64, vy: f64, elapsed: f64) -> (f64, f64) {
    if !vx.is_finite() || !vy.is_finite() || elapsed < 0.0 {
        return (0.0, 0.0);
    }
    let factor = PAN_TAU_SECS * (1.0 - (-elapsed / PAN_TAU_SECS).exp());
    (vx * factor, vy * factor)
}

/// Whether a pan coast has decayed below [`PAN_REST_DISTANCE_PX`].
pub(super) fn pan_coast_at_rest(vx: f64, vy: f64, elapsed: f64) -> bool {
    if !vx.is_finite() || !vy.is_finite() || elapsed < 0.0 {
        return true;
    }
    let reach = vx.hypot(vy) * PAN_TAU_SECS;
    reach * (-elapsed / PAN_TAU_SECS).exp() < PAN_REST_DISTANCE_PX
}

#[cfg(test)]
mod tests {
    use super::{
        apple_snap_spring_ease, max_allowed_pitch, pan_coast_at_rest, pan_coast_offset,
        shortest_signed_angle_deg, PAN_HALF_LIFE_SECS, PAN_TAU_SECS,
    };

    #[test]
    fn the_snap_spring_overshoots_once_and_ends_at_its_target() {
        assert_eq!(apple_snap_spring_ease(0.0), 0.0);
        assert_eq!(apple_snap_spring_ease(1.0), 1.0);
        let overshoot = apple_snap_spring_ease(0.42);
        assert!(overshoot > 1.0 && overshoot < 1.05, "{overshoot}");
    }

    #[test]
    fn a_pan_coast_covers_half_its_reach_in_one_half_life() {
        assert_eq!(pan_coast_offset(1000.0, 0.0, 0.0), (0.0, 0.0));
        let (half, _) = pan_coast_offset(1000.0, 0.0, PAN_HALF_LIFE_SECS);
        assert!((half - 1000.0 * PAN_TAU_SECS * 0.5).abs() < 1e-6, "{half}");
        assert!(!pan_coast_at_rest(1000.0, 0.0, 0.1));
        assert!(pan_coast_at_rest(1000.0, 0.0, 2.0));
    }

    #[test]
    fn the_globe_stays_level_and_near_views_may_tilt() {
        assert_eq!(max_allowed_pitch(2.0, 75.0), 0.0);
        assert_eq!(max_allowed_pitch(6.0, 75.0), 75.0);
    }

    #[test]
    fn the_shortest_turn_crosses_north() {
        assert!((shortest_signed_angle_deg(355.0, 5.0) - 10.0).abs() < 1e-9);
        assert!((shortest_signed_angle_deg(5.0, 355.0) + 10.0).abs() < 1e-9);
    }
}
