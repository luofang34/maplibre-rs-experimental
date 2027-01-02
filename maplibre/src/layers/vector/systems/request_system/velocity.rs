//! Camera velocity, reversal detection, and displacement gating for speculative vector fallbacks.

use std::time::Duration;

use crate::{
    io::tile_backpressure::{allowed_in_flight, tiles_in_flight},
    render::{
        frame_input::frame_time, tile_view_pattern::DEFAULT_TILE_SIZE, view_state::ViewState,
    },
    tcs::world::World,
};

/// Cosine similarity threshold below which a velocity direction change counts as a reversal.
pub(crate) const REVERSAL_COS_THRESHOLD: f64 = 0.25;
/// Minimum tile-space speed (tiles/s) before directional reversal checks trigger.
pub(super) const MIN_REVERSAL_TILE_SPEED: f64 = 0.03;
/// Minimum zoom rate (levels/s) before dive/climb sign flips count as a reversal.
const MIN_ZOOM_REVERSAL_SPEED: f64 = 0.15;
/// Gaps longer than this reset velocity tracking so idle pauses do not leave stale headings.
const MAX_TRACK_DT_SECS: f64 = 2.0;
const VELOCITY_SMOOTH_RATE: f64 = 12.0;
const STOP_TILE_SPEED: f64 = 0.005;

/// Tracked camera velocity in normalized Mercator coordinates, zoom, and bearing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CameraVelocityState {
    /// Horizontal velocity in `[0, 1]` Mercator world units per second.
    pub(crate) v_norm_xy: [f64; 2],
    /// Zoom rate in zoom levels per second (`> 0` diving in, `< 0` climbing out).
    pub(crate) v_zoom: f64,
    /// Bearing angular velocity in radians per second.
    pub(crate) v_bearing: f64,
    /// True on a frame where heading or zoom direction reversed against the prior velocity.
    pub(crate) reversal_detected: bool,
}

impl CameraVelocityState {
    /// Horizontal speed magnitude in normalized Mercator world units per second.
    #[inline]
    pub(crate) fn speed_norm_xy(self) -> f64 {
        let [vx, vy] = self.v_norm_xy;
        vx.hypot(vy)
    }

    /// Whether the camera has meaningful 3D translational, zoom, or turning velocity.
    #[inline]
    pub(crate) fn has_active_3d_velocity(self, zoom: f64) -> bool {
        let tile_speed = self.speed_norm_xy() * 2.0_f64.powf(zoom);
        tile_speed > MIN_REVERSAL_TILE_SPEED
            || self.v_zoom.abs() > 0.05
            || self.v_bearing.abs() > 0.05
    }
}

#[derive(Default)]
struct CameraVelocityTracker {
    prev_timestamp: Option<Duration>,
    prev_norm_xy: Option<[f64; 2]>,
    prev_zoom: f64,
    prev_bearing: f64,
    state: CameraVelocityState,
}

#[derive(Default)]
struct FallbackMotionTracker {
    prev_norm_xy: Option<[f64; 2]>,
    prev_zoom: f64,
    anchor_norm_xy: Option<[f64; 2]>,
    anchor_zoom: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MotionState {
    pub(super) rapid_zoom: bool,
    pub(super) rapid_tilt: bool,
    pub(super) reversal_detected: bool,
}

impl MotionState {
    #[inline]
    pub(super) fn any_rapid(self) -> bool {
        self.rapid_zoom || self.rapid_tilt
    }
}

#[derive(Default)]
struct ZoomMotionTracker {
    prev_zoom: Option<f64>,
    prev_pitch_rad: Option<f64>,
}

/// Returns the latest engine-level camera velocity sample tracked from `FrameInput.timestamp`.
pub(crate) fn current_velocity(world: &World) -> CameraVelocityState {
    world
        .resources
        .get::<CameraVelocityTracker>()
        .map_or_else(CameraVelocityState::default, |tracker| tracker.state)
}

/// Updates velocity and returns rapid zoom (`|Δz| > 0.08`), rapid tilt (`|Δpitch| > ~1.4°`),
/// and heading/zoom reversal flags since the previous frame.
pub(super) fn record_motion_step(world: &mut World, view_state: &ViewState) -> MotionState {
    let zoom = view_state.zoom().value();
    let pitch = view_state.camera().get_pitch().0;
    let reversal_detected = update_velocity_tracker(world, view_state);
    let tracker = world.resources.get_or_init_mut::<ZoomMotionTracker>();
    let rapid_zoom = tracker
        .prev_zoom
        .is_some_and(|prev| (zoom - prev).abs() > 0.08);
    let rapid_tilt = tracker
        .prev_pitch_rad
        .is_some_and(|prev| (pitch - prev).abs() > 0.025);
    tracker.prev_zoom = Some(zoom);
    tracker.prev_pitch_rad = Some(pitch);
    MotionState {
        rapid_zoom,
        rapid_tilt,
        reversal_detected,
    }
}

fn update_velocity_tracker(world: &mut World, view_state: &ViewState) -> bool {
    let now = frame_time(world);
    let zoom = view_state.zoom().value();
    let norm_xy = normalized_position(view_state, zoom);
    let bearing = view_state.camera().get_bearing().0;
    let tracker = world.resources.get_or_init_mut::<CameraVelocityTracker>();
    let next_state = match (tracker.prev_timestamp, tracker.prev_norm_xy) {
        (Some(prev_ts), Some(prev_xy)) if now > prev_ts => {
            let dt = (now - prev_ts).as_secs_f64();
            if dt > MAX_TRACK_DT_SECS {
                CameraVelocityState::default()
            } else {
                step_velocity(
                    tracker.state,
                    (prev_xy, tracker.prev_zoom, tracker.prev_bearing),
                    (norm_xy, zoom, bearing),
                    dt,
                )
            }
        }
        (Some(prev_ts), Some(_)) if now == prev_ts => CameraVelocityState {
            reversal_detected: false,
            ..tracker.state
        },
        _ => CameraVelocityState::default(),
    };
    tracker.prev_timestamp = Some(now);
    tracker.prev_norm_xy = Some(norm_xy);
    tracker.prev_zoom = zoom;
    tracker.prev_bearing = bearing;
    tracker.state = next_state;
    next_state.reversal_detected
}

fn step_velocity(
    prev: CameraVelocityState,
    (prev_xy, prev_zoom, prev_bearing): ([f64; 2], f64, f64),
    (norm_xy, zoom, bearing): ([f64; 2], f64, f64),
    dt: f64,
) -> CameraVelocityState {
    let [nx, ny] = norm_xy;
    let [px, py] = prev_xy;
    let dx = wrapped_signed_delta(nx, px);
    let dy = ny - py;
    let inst_v = [dx / dt, dy / dt];
    let inst_vz = (zoom - prev_zoom) / dt;
    let inst_vb = shortest_angle_delta(bearing, prev_bearing) / dt;

    let scale_tiles = 2.0_f64.powf(zoom);
    let [ivx, ivy] = inst_v;
    let [pvx, pvy] = prev.v_norm_xy;
    let inst_tile_speed = ivx.hypot(ivy) * scale_tiles;
    let prev_tile_speed = pvx.hypot(pvy) * scale_tiles;

    let xy_reversal = prev_tile_speed > MIN_REVERSAL_TILE_SPEED
        && inst_tile_speed > MIN_REVERSAL_TILE_SPEED
        && dot_cos(inst_v, prev.v_norm_xy) < REVERSAL_COS_THRESHOLD;
    let zoom_reversal = prev.v_zoom.abs() > MIN_ZOOM_REVERSAL_SPEED
        && inst_vz.abs() > MIN_ZOOM_REVERSAL_SPEED
        && prev.v_zoom * inst_vz < 0.0;
    let reversal_detected = xy_reversal || zoom_reversal;

    let (v_norm_xy, v_zoom, v_bearing) = if reversal_detected
        || (prev_tile_speed <= 1e-6 && prev.v_zoom.abs() <= 1e-6)
    {
        (inst_v, inst_vz, inst_vb)
    } else {
        let alpha = (dt * VELOCITY_SMOOTH_RATE).clamp(0.0, 1.0);
        let mix = |a: f64, b: f64| a + (b - a) * alpha;
        let vx = mix(pvx, ivx);
        let vy = mix(pvy, ivy);
        let vz = mix(prev.v_zoom, inst_vz);
        let vb = mix(prev.v_bearing, inst_vb);
        let smoothed_xy =
            if vx.hypot(vy) * scale_tiles < STOP_TILE_SPEED && inst_tile_speed < STOP_TILE_SPEED {
                [0.0, 0.0]
            } else {
                [vx, vy]
            };
        (smoothed_xy, if vz.abs() < 1e-4 { 0.0 } else { vz }, vb)
    };
    CameraVelocityState {
        v_norm_xy,
        v_zoom,
        v_bearing,
        reversal_detected,
    }
}

/// Maximum speculative tiles permitted while reserving at least 50% of `max_in_flight`
/// exclusively for on-screen visible tiles.
pub(crate) fn speculative_prefetch_budget(
    max_in_flight: usize,
    in_flight_now: usize,
    remaining_budget: usize,
    visible_deferred: bool,
) -> usize {
    if visible_deferred {
        return 0;
    }
    let speculative_cap = max_in_flight.saturating_sub(max_in_flight.div_ceil(2));
    speculative_cap
        .saturating_sub(in_flight_now)
        .min(remaining_budget)
}

/// Tracks primary vs. speculative request admission against in-flight headroom.
pub(super) struct FrameRequestBudget {
    allowed_in_flight: usize,
    remaining: usize,
    in_flight_start: usize,
    issued: usize,
    visible_deferred: bool,
    any_deferred: bool,
    suppress_prefetch: bool,
}

impl FrameRequestBudget {
    pub(super) fn new(
        world: &World,
        remaining: usize,
        motion: MotionState,
        suppress_prefetch: bool,
    ) -> Self {
        let suppress = motion.rapid_tilt || motion.reversal_detected || suppress_prefetch;
        Self {
            allowed_in_flight: allowed_in_flight(world),
            remaining,
            in_flight_start: tiles_in_flight(world),
            issued: 0,
            visible_deferred: false,
            any_deferred: false,
            suppress_prefetch: suppress,
        }
    }

    pub(super) fn suppress_prefetch(&self) -> bool {
        self.suppress_prefetch
    }

    pub(super) fn take(&mut self, is_speculative: bool) -> bool {
        let in_flight = self.in_flight_start.saturating_add(self.issued);
        let allowed = if is_speculative {
            speculative_prefetch_budget(
                self.allowed_in_flight,
                in_flight,
                self.remaining,
                self.visible_deferred,
            )
        } else {
            self.remaining
        };
        if allowed == 0 {
            self.any_deferred = true;
            if !is_speculative {
                self.visible_deferred = true;
            }
            return false;
        }
        self.remaining -= 1;
        self.issued += 1;
        true
    }

    pub(super) fn visible_deferred(&self) -> bool {
        self.visible_deferred
    }

    pub(super) fn any_deferred(&self) -> bool {
        self.any_deferred
    }
}

pub(super) fn normalized_position(view_state: &ViewState, zoom: f64) -> [f64; 2] {
    let world_size = (DEFAULT_TILE_SIZE * 2.0_f64.powf(zoom)).max(1.0);
    let pos = view_state.camera().position();
    [pos.x / world_size, pos.y / world_size]
}

fn wrapped_signed_delta(next: f64, prev: f64) -> f64 {
    let mut delta = (next - prev).rem_euclid(1.0);
    if delta > 0.5 {
        delta -= 1.0;
    }
    delta
}

fn shortest_angle_delta(next: f64, prev: f64) -> f64 {
    let mut delta = (next - prev).rem_euclid(std::f64::consts::TAU);
    if delta > std::f64::consts::PI {
        delta -= std::f64::consts::TAU;
    }
    delta
}

fn dot_cos(a: [f64; 2], b: [f64; 2]) -> f64 {
    let [ax, ay] = a;
    let [bx, by] = b;
    let denom = ax.hypot(ay) * bx.hypot(by);
    if denom <= 0.0 {
        return 1.0;
    }
    (ax * bx + ay * by) / denom
}

/// Returns `true` when camera zoom changed rapidly (`|Δz| > 0.08`) since the previous frame.
#[cfg(test)]
pub(super) fn record_zoom_step(world: &mut World, view_state: &ViewState) -> bool {
    record_motion_step(world, view_state).rapid_zoom
}

fn wrapped_norm_distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    let [ax, ay] = a;
    let [bx, by] = b;
    let raw_dx = (ax - bx).rem_euclid(1.0);
    let dx = raw_dx.min(1.0 - raw_dx);
    let dy = ay - by;
    dx.hypot(dy)
}

/// Returns `true` only during active velocity lookahead or rapid/sustained pan/zoom motion so
/// gentle continuous idle micro-jitter does not spawn coarse `z - 3` tiles.
pub(super) fn should_request_coarse_fallback(
    world: &mut World,
    view_state: &ViewState,
    has_ahead: bool,
) -> bool {
    let zoom = view_state.zoom().value();
    let world_size = (DEFAULT_TILE_SIZE * 2.0_f64.powf(zoom)).max(1.0);
    let norm_xy = normalized_position(view_state, zoom);
    let viewport_norm = (view_state.width().max(view_state.height()).max(1.0)) / world_size;
    let inv_viewport = 1.0 / viewport_norm.max(1e-9);

    let tracker = world.resources.get_or_init_mut::<FallbackMotionTracker>();
    let triggered =
        if let (Some(prev), Some(anchor)) = (tracker.prev_norm_xy, tracker.anchor_norm_xy) {
            let step_pan = wrapped_norm_distance(norm_xy, prev) * inv_viewport;
            let step_dz = (zoom - tracker.prev_zoom).abs();
            if step_pan <= 1e-4 && step_dz <= 1e-4 {
                tracker.anchor_norm_xy = Some(norm_xy);
                tracker.anchor_zoom = zoom;
                false
            } else {
                let net_pan_viewports = wrapped_norm_distance(norm_xy, anchor) * inv_viewport;
                let net_dz = (zoom - tracker.anchor_zoom).abs();
                step_pan > 1.15 || step_dz > 0.12 || net_pan_viewports > 0.15 || net_dz > 0.12
            }
        } else {
            tracker.anchor_norm_xy = Some(norm_xy);
            tracker.anchor_zoom = zoom;
            false
        };
    tracker.prev_norm_xy = Some(norm_xy);
    tracker.prev_zoom = zoom;

    has_ahead || triggered
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{current_velocity, record_motion_step, should_request_coarse_fallback};
    use crate::{
        coords::{LatLon, WorldCoords, Zoom},
        render::{frame_input::FrameInput, view_state::ViewState},
        tcs::world::World,
        window::PhysicalSize,
    };

    fn make_view(lng: f64, zoom_val: f64, pitch_deg: f64, bearing_deg: f64) -> Option<ViewState> {
        let zoom = Zoom::new(zoom_val);
        let mut view = ViewState::new(
            PhysicalSize::new(800, 600)?,
            WorldCoords::from_lat_lon(LatLon::new(35.6812, lng), zoom),
            zoom,
            cgmath::Deg(pitch_deg),
            cgmath::Deg(45.0),
        );
        view.camera_mut().set_bearing(cgmath::Deg(bearing_deg));
        Some(view)
    }

    fn step(world: &mut World, ms: u64, view: &ViewState) -> super::MotionState {
        world.resources.get_or_init_mut::<FrameInput>().timestamp = Duration::from_millis(ms);
        record_motion_step(world, view)
    }

    #[test]
    fn cumulative_pan_triggers_coarse_fallback_while_jitter_and_stop_do_not() {
        let mut world = World::default();
        let Some(base) = make_view(139.7671, 14.0, 0.0, 45.0) else {
            return;
        };
        assert!(!should_request_coarse_fallback(&mut world, &base, false));
        for d in [0.0001, -0.0001, 0.00015, 0.0] {
            if let Some(j) = make_view(139.7671 + d, 14.0, 0.0, 45.0) {
                assert!(!should_request_coarse_fallback(&mut world, &j, false));
            }
        }
        let saw_trigger = (1..=8).any(|s| {
            make_view(139.7671 - f64::from(s) * 0.0025, 14.0, 0.0, 45.0)
                .is_some_and(|p| should_request_coarse_fallback(&mut world, &p, false))
        });
        assert!(saw_trigger, "smooth pan should trigger cumulative fallback");
        if let Some(stopped) = make_view(139.7500, 14.0, 0.0, 45.0) {
            let _ = should_request_coarse_fallback(&mut world, &stopped, false);
            assert!(!should_request_coarse_fallback(&mut world, &stopped, false));
        }
    }

    #[test]
    fn rapid_tilt_detects_fast_pitch_sweep_and_clears_on_settle() {
        let mut world = World::default();
        let (v0, v1, v2) = (
            make_view(-74.0, 11.0, 10.0, 45.0),
            make_view(-74.0, 11.0, 10.5, 45.0),
            make_view(-74.0, 11.0, 15.0, 45.0),
        );
        assert!(v0.is_some() && v1.is_some() && v2.is_some());
        let (Some(v0), Some(v1), Some(v2)) = (v0, v1, v2) else {
            return;
        };
        assert!(!record_motion_step(&mut world, &v0).rapid_tilt);
        assert!(!record_motion_step(&mut world, &v1).rapid_tilt);
        assert!(record_motion_step(&mut world, &v2).rapid_tilt);
        assert!(!record_motion_step(&mut world, &v2).rapid_tilt);
    }

    #[test]
    fn velocity_tracker_detects_heading_zoom_reversals_and_bad_timestamps() {
        let mut w = World::default();
        let (v0, v1) = (
            make_view(139.70, 14.0, 30.0, 0.0),
            make_view(139.72, 14.0, 30.0, 10.0),
        );
        let (v2, v3) = (
            make_view(139.74, 14.0, 30.0, 20.0),
            make_view(139.71, 14.0, 30.0, 20.0),
        );
        let (dive, climb) = (
            make_view(139.70, 14.2, 30.0, 20.0),
            make_view(139.70, 13.9, 30.0, 20.0),
        );
        assert!(v0.is_some() && v1.is_some() && v2.is_some() && v3.is_some());
        assert!(dive.is_some() && climb.is_some());
        let (Some(v0), Some(v1), Some(v2), Some(v3)) = (v0, v1, v2, v3) else {
            return;
        };
        let (Some(dive), Some(climb)) = (dive, climb) else {
            return;
        };
        assert!(!step(&mut w, 100, &v0).reversal_detected);
        assert_eq!(current_velocity(&w).speed_norm_xy(), 0.0);
        assert!(!step(&mut w, 200, &v1).reversal_detected);
        let [vx1, _] = current_velocity(&w).v_norm_xy;
        assert!(vx1 > 0.0 && current_velocity(&w).v_bearing > 0.0);
        assert!(!step(&mut w, 300, &v2).reversal_detected);
        assert!(step(&mut w, 400, &v3).reversal_detected);
        let [vx3, _] = current_velocity(&w).v_norm_xy;
        assert!(vx3 < 0.0 && current_velocity(&w).reversal_detected);
        let _ = step(&mut w, 500, &dive);
        assert!(step(&mut w, 600, &climb).reversal_detected);
        assert!(current_velocity(&w).v_zoom < 0.0);
        let active = current_velocity(&w).v_norm_xy;
        assert!(!step(&mut w, 600, &climb).reversal_detected);
        assert_eq!(current_velocity(&w).v_norm_xy, active);
        assert!(!step(&mut w, 100, &v0).reversal_detected);
        assert_eq!(current_velocity(&w).speed_norm_xy(), 0.0);
    }
}
