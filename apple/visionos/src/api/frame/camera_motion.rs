//! Where a globe camera is part-way through a move: coasting after a released pan or pinch, or
//! easing to a view a control asked for.
//!
//! Each call takes the pose the move started from and the time since, and returns the pose of
//! that moment, so the host keeps the camera and stops or redirects a move by no longer asking
//! for it. The path is the same at any frame rate.

use cgmath::{Deg, InnerSpace, Point2, Rad, Vector2};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    input::{BearingDeceleration, PanDeceleration, ZoomDeceleration},
    render::view_state::{CameraOptions, Easing, FlightCurve, FlyOptions, GlobePose},
};

use super::{globe_pose, *};

/// Center and zoom change together.
pub const MAPLIBRE_VISIONOS_CURVE_EASE: i32 = 1;
/// The camera zooms out to cross the distance and in again.
pub const MAPLIBRE_VISIONOS_CURVE_FLY: i32 = 2;

/// How far a coasting pan turns the globe at a time, in logical pixels. The turn that carries
/// one pixel to another changes across the globe, so a long coast is walked rather than leapt.
const COAST_STEP_PIXELS: f64 = 16.0;

/// Coasting further than this in one frame's pose is a velocity no finger reaches.
const MAX_COAST_STEPS: usize = 256;

/// A pan at the moment the finger left the globe. Mirrors `MaplibreVisionOSPanRelease` in the
/// header.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MaplibreVisionOSPanRelease {
    /// The camera when the finger left.
    pub pose: MaplibreVisionOSGlobePose,
    /// Where the finger left, in logical viewport pixels.
    pub x: f64,
    pub y: f64,
    /// The finger's velocity in logical pixels a second.
    pub velocity_x: f64,
    pub velocity_y: f64,
    /// Elevation in metres of the ground the finger held.
    pub ground_elevation_meters: f64,
    /// Whether the drag began on the globe, as [`maplibre_visionos_pan_globe`] was told.
    pub started_on_globe: bool,
    /// Whether north stays up.
    pub north_locked: bool,
}

/// A pinch at the moment the fingers left the globe. Mirrors `MaplibreVisionOSPinchRelease` in the
/// header.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MaplibreVisionOSPinchRelease {
    /// The camera when the fingers left.
    pub pose: MaplibreVisionOSGlobePose,
    /// The middle between the fingers, in logical viewport pixels.
    pub x: f64,
    pub y: f64,
    /// Zoom levels a second, towards the ground when positive.
    pub zoom_velocity: f64,
    /// Degrees of bearing a second, as [`maplibre_visionos_orbit_globe`] turns.
    pub bearing_velocity: f64,
    /// A turn that would rest nearer to north than this many degrees ends with north up.
    pub bearing_snap_deg: f64,
    /// The limits, as [`maplibre_visionos_zoom_globe`] is told.
    pub min_eq_zoom: f64,
    pub max_eq_zoom: f64,
    pub max_pitch_deg: f64,
    /// Whether north stays up.
    pub north_locked: bool,
}

/// The view a move ends at; a value that is not a number keeps what the camera shows. Mirrors
/// `MaplibreVisionOSCameraOptions` in the header.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MaplibreVisionOSCameraOptions {
    pub center_lat: f64,
    pub center_lon: f64,
    pub zoom: f64,
    pub bearing_deg: f64,
    pub pitch_deg: f64,
}

impl MaplibreVisionOSCameraOptions {
    fn options(&self) -> CameraOptions {
        let given = |value: f64| value.is_finite().then_some(value);
        CameraOptions {
            center: given(self.center_lat)
                .zip(given(self.center_lon))
                .map(|(latitude, longitude)| LatLon::new(latitude, longitude)),
            zoom: given(self.zoom),
            bearing: given(self.bearing_deg).map(Deg),
            pitch: given(self.pitch_deg).map(Deg),
            ..CameraOptions::default()
        }
    }
}

/// Puts the camera back at `pose`, its center resting at the height the map has it at now: the
/// ground under a move loads while the move is under way.
fn place_at(map: &mut HeadlessMap, pose: GlobePose) -> Option<GlobePose> {
    globe_pose::ensure_free_globe(map);
    let pose = GlobePose {
        target_elevation_meters: map.view_state().center_elevation(),
        ..pose
    };
    map.restore_globe_pose(pose).ok()?;
    Some(pose)
}

/// The ground `elevation` metres up under `pixel`, to hold on to while the globe turns.
fn ground_at(map: &HeadlessMap, pixel: Point2<f64>, elevation: f64) -> Option<LatLon> {
    let camera = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;
    camera
        .is_point_on_map_surface(pixel)
        .then(|| {
            camera
                .screen_point_to_location_at(pixel, elevation)
                .or_else(|| camera.screen_point_to_location(pixel))
        })
        .flatten()
}

/// The pose `elapsed` after `release`, and whether the pan has come to rest.
pub(super) fn decelerate_pan_impl(
    map: &mut HeadlessMap,
    release: &MaplibreVisionOSPanRelease,
    elapsed: Duration,
) -> Option<(MaplibreVisionOSGlobePose, bool)> {
    place_at(map, release.pose.to_globe_pose())?;
    let pan = PanDeceleration::new(Vector2::new(release.velocity_x, release.velocity_y));
    let offset = pan.offset(elapsed);
    let length = offset.magnitude();
    let from = Point2::new(release.x, release.y);
    let mut walked = 0.0;
    for _ in 0..MAX_COAST_STEPS {
        let step = (length - walked).min(COAST_STEP_PIXELS);
        if step <= 0.0 {
            break;
        }
        // The ground moves away under a point that stays where the finger left the glass, so
        // the globe keeps turning at the rate the finger last turned it.
        let anchor = if release.started_on_globe {
            ground_at(map, from, release.ground_elevation_meters)
                .map(|ground| (ground, release.ground_elevation_meters))
        } else {
            None
        };
        let to = from + offset * (step / length);
        if globe_pose::pan_globe_impl(
            map,
            anchor,
            from,
            to,
            release.north_locked,
            release.started_on_globe,
        )
        .is_none()
        {
            break;
        }
        walked += step;
    }
    let pose = globe_pose::export_pose(map.view_state())?;
    Some((pose, pan.at_rest(elapsed)))
}

/// The pose `elapsed` after `release`, and whether the pinch has come to rest.
pub(super) fn decelerate_pinch_impl(
    map: &mut HeadlessMap,
    release: &MaplibreVisionOSPinchRelease,
    elapsed: Duration,
) -> Option<(MaplibreVisionOSGlobePose, bool)> {
    let zoom = ZoomDeceleration::new(release.zoom_velocity);
    let turn = released_turn(map, release, zoom.reach())?;
    let at_rest = zoom.at_rest(elapsed) && turn.at_rest(elapsed);
    // The last pose is the one the pinch was going to, so that north is up to the bit.
    let (levels, degrees) = if at_rest {
        (zoom.reach(), turn.reach())
    } else {
        (zoom.offset(elapsed), turn.offset(elapsed))
    };
    let mut pose = zoomed_by(map, release, levels)?;
    if degrees != 0.0 {
        pose = globe_pose::orbit_globe_impl(map, degrees, 0.0, release.max_pitch_deg)?;
    }
    Some((pose, at_rest))
}

/// How a pinch turns on that zooms by `reach` levels.
fn released_turn(
    map: &mut HeadlessMap,
    release: &MaplibreVisionOSPinchRelease,
    reach: f64,
) -> Option<BearingDeceleration> {
    if release.north_locked {
        return Some(BearingDeceleration::new(0.0));
    }
    let turn = BearingDeceleration::new(release.bearing_velocity);
    if release.bearing_snap_deg <= 0.0 {
        return Some(turn);
    }
    // A zoom about a place beside the middle moves the middle to another meridian, whose north
    // lies elsewhere.
    let bearing = zoomed_by(map, release, reach)?.bearing_deg;
    Some(turn.snapping_to_north(bearing, release.bearing_snap_deg))
}

/// The pose of `release` zoomed by `levels` about the ground between the fingers.
fn zoomed_by(
    map: &mut HeadlessMap,
    release: &MaplibreVisionOSPinchRelease,
    levels: f64,
) -> Option<MaplibreVisionOSGlobePose> {
    place_at(map, release.pose.to_globe_pose())?;
    if levels == 0.0 {
        return globe_pose::export_pose(map.view_state());
    }
    globe_pose::zoom_globe_impl(
        map,
        Point2::new(release.x, release.y),
        levels.exp2(),
        (release.min_eq_zoom, release.max_eq_zoom),
        release.max_pitch_deg,
        release.north_locked,
    )
}

/// The pose `elapsed` into a move from `from` to `options` along `curve`.
pub(super) fn ease_globe_impl(
    map: &mut HeadlessMap,
    from: GlobePose,
    options: CameraOptions,
    curve: FlightCurve,
    elapsed: Duration,
) -> Option<MaplibreVisionOSGlobePose> {
    let from = place_at(map, from)?;
    let path = map.view_state().flight_path(options, curve);
    let elevation = from.target_elevation_meters;
    let start = path.at(Duration::ZERO, elevation, elevation);
    let now = path.at(elapsed, elevation, elevation);
    if options.center.is_none() && options.zoom.is_none() {
        // A turn in place keeps the target and the distance to the bit, over a pole too.
        let turned = |now: Option<Deg<f64>>, start: Option<Deg<f64>>| {
            Rad::from(now.zip(start).map_or(Deg(0.0), |(now, start)| now - start))
        };
        map.orbit_globe_pose(
            from,
            turned(now.bearing, start.bearing),
            turned(now.pitch, start.pitch),
        )
        .ok()?;
    } else {
        map.jump_to(now).ok()?;
    }
    globe_pose::export_pose(map.view_state())
}

fn curve(kind: i32, duration: Duration) -> Option<FlightCurve> {
    let easing = Easing::EASE_IN_OUT;
    match kind {
        MAPLIBRE_VISIONOS_CURVE_EASE => Some(FlightCurve::Ease { duration, easing }),
        MAPLIBRE_VISIONOS_CURVE_FLY => Some(FlightCurve::Fly(FlyOptions {
            duration: Some(duration),
            easing,
            ..FlyOptions::default()
        })),
        _ => None,
    }
}

/// Seconds from the host; `None` when they are not a length of time.
fn seconds(value: f64) -> Option<Duration> {
    Duration::try_from_secs_f64(value.max(0.0)).ok()
}

/// Writes the pose of a released pan `elapsed_seconds` after the finger left to `out_pose`, and
/// whether it has come to rest to `out_at_rest`. Returns false, writing nothing, when the pose
/// it was released from cannot be drawn.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`]; the other pointers must be valid and
/// aligned. Any may be null, and then nothing is written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_decelerate_pan(
    map: *mut MaplibreVisionOSMap,
    release: *const MaplibreVisionOSPanRelease,
    elapsed_seconds: f64,
    out_pose: *mut MaplibreVisionOSGlobePose,
    out_at_rest: *mut bool,
) -> bool {
    // SAFETY: the caller upholds the pointer contracts documented above.
    let (Some(handle), Some(release), Some(out), Some(out_at_rest)) = (unsafe {
        (
            map.as_mut(),
            release.as_ref(),
            out_pose.as_mut(),
            out_at_rest.as_mut(),
        )
    }) else {
        return false;
    };
    let Some(elapsed) = seconds(elapsed_seconds) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some((pose, at_rest)) = decelerate_pan_impl(&mut handle.map, release, elapsed) else {
        return false;
    };
    *out = pose;
    *out_at_rest = at_rest;
    true
}

/// Writes the pose of a released pinch `elapsed_seconds` after the fingers left to `out_pose`, and
/// whether it has come to rest to `out_at_rest`. Returns false, writing nothing, when the pose it
/// was released from cannot be drawn.
///
/// # Safety
///
/// As [`maplibre_visionos_decelerate_pan`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_decelerate_pinch(
    map: *mut MaplibreVisionOSMap,
    release: *const MaplibreVisionOSPinchRelease,
    elapsed_seconds: f64,
    out_pose: *mut MaplibreVisionOSGlobePose,
    out_at_rest: *mut bool,
) -> bool {
    // SAFETY: the caller upholds the pointer contracts documented above.
    let (Some(handle), Some(release), Some(out), Some(out_at_rest)) = (unsafe {
        (
            map.as_mut(),
            release.as_ref(),
            out_pose.as_mut(),
            out_at_rest.as_mut(),
        )
    }) else {
        return false;
    };
    let Some(elapsed) = seconds(elapsed_seconds) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some((pose, at_rest)) = decelerate_pinch_impl(&mut handle.map, release, elapsed) else {
        return false;
    };
    *out = pose;
    *out_at_rest = at_rest;
    true
}

/// Writes the pose `elapsed_seconds` into a move of `duration_seconds` from `from` to `to` to
/// `out_pose`; at the end of the move and after it, the pose `to` describes. `to` may differ
/// from one call to the next, for a move that ends at something moving. Returns false, writing
/// nothing, for a curve that is not one of `MAPLIBRE_VISIONOS_CURVE_*`, or a pose that cannot
/// be drawn.
///
/// # Safety
///
/// As [`maplibre_visionos_decelerate_pan`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_ease_globe(
    map: *mut MaplibreVisionOSMap,
    from: *const MaplibreVisionOSGlobePose,
    to: *const MaplibreVisionOSCameraOptions,
    curve_kind: i32,
    duration_seconds: f64,
    elapsed_seconds: f64,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    // SAFETY: the caller upholds the pointer contracts documented above.
    let (Some(handle), Some(from), Some(to), Some(out)) =
        (unsafe { (map.as_mut(), from.as_ref(), to.as_ref(), out_pose.as_mut()) })
    else {
        return false;
    };
    let (Some(duration), Some(elapsed)) = (seconds(duration_seconds), seconds(elapsed_seconds))
    else {
        return false;
    };
    let Some(curve) = curve(curve_kind, duration) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some(pose) = ease_globe_impl(
        &mut handle.map,
        from.to_globe_pose(),
        to.options(),
        curve,
        elapsed,
    ) else {
        return false;
    };
    *out = pose;
    true
}

#[cfg(test)]
mod tests;
