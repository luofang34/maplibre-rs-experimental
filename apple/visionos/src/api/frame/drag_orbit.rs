//! Incremental orbit drag C ABI.

use cgmath::Deg;

use super::MaplibreVisionOSMap;

/// Incremental globe pan from `(from_x, from_y)` to `(to_x, to_y)` supporting empty-space drags
/// outside the planetary limb, cross-limb hyperbolic trackball drags, North-Up pole-dialing when
/// `north_locked` is `true`, and unrestricted pole-crossing `FreeGlobe` rotation when `false`.
///
/// # Safety
///
/// `map` must be valid or null; output pointers must be valid writable `f64` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_drag_orbit(
    map: *mut MaplibreVisionOSMap,
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
    zoom: f64,
    pitch_deg: f64,
    bearing_deg: f64,
    north_locked: bool,
    out_center_lat: *mut f64,
    out_center_lon: *mut f64,
    out_bearing_deg: *mut f64,
) -> bool {
    let Some(handle) = (unsafe { map.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    if out_center_lat.is_null() || out_center_lon.is_null() || out_bearing_deg.is_null() {
        return false;
    }
    handle.map.clear_external_view();
    handle
        .map
        .set_navigation_mode(maplibre::render::view_state::NavigationMode::FreeGlobe)
        .ok();
    handle
        .map
        .jump_to(maplibre::render::view_state::CameraOptions {
            zoom: Some(zoom),
            pitch: Some(Deg(pitch_deg)),
            bearing: Some(Deg(if north_locked { 0.0 } else { bearing_deg })),
            roll: Some(Deg(0.0)),
            ..maplibre::render::view_state::CameraOptions::default()
        })
        .ok();
    let from_px = cgmath::Point2::new(from_x, from_y);
    let to_px = cgmath::Point2::new(to_x, to_y);
    let saved_dist = handle
        .map
        .view_state()
        .globe_pose()
        .map(|p| (p.distance_meters, p.target_elevation_meters));
    let moved = if north_locked {
        let Some(ok) =
            drag_orbit_north_locked(&mut handle.map, from_px, to_px, pitch_deg, saved_dist)
        else {
            return false;
        };
        ok
    } else {
        handle.map.drag_globe(from_px, to_px)
    };
    let Some(pose) = handle.map.view_state().pose_view() else {
        return false;
    };
    // SAFETY: null checks performed above; caller owns the output scalars.
    unsafe {
        *out_center_lat = pose.center.latitude;
        *out_center_lon = pose.center.longitude;
        *out_bearing_deg = if north_locked {
            0.0
        } else {
            pose.bearing_degrees
        };
    }
    moved
}

fn drag_orbit_north_locked(
    map: &mut maplibre::headless::map::HeadlessMap,
    from_px: cgmath::Point2<f64>,
    to_px: cgmath::Point2<f64>,
    pitch_deg: f64,
    saved_dist: Option<(f64, f64)>,
) -> Option<bool> {
    let camera = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;
    let center_px = camera.location_to_screen(camera.center(), map.view_state().center_elevation());
    let Some(update) = maplibre::projection::globe::interaction::pan_camera_by_pixels(
        &camera,
        to_px,
        center_px,
        to_px - from_px,
    ) else {
        return Some(false);
    };
    let ok = map
        .jump_to(maplibre::render::view_state::CameraOptions {
            center: Some(update.center),
            pitch: Some(Deg(pitch_deg)),
            bearing: Some(Deg(0.0)),
            roll: Some(Deg(0.0)),
            ..maplibre::render::view_state::CameraOptions::default()
        })
        .is_ok();
    if ok
        && let Some((dist, elev)) = saved_dist
        && let Some(mut pose) = map.view_state().globe_pose()
    {
        pose.distance_meters = dist;
        pose.target_elevation_meters = elev;
        map.restore_globe_pose(pose).ok();
    }
    Some(ok)
}
