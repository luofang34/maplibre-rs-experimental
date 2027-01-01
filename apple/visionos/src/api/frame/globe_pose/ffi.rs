//! C ABI entrypoints for free-globe `SO(3)` pose queries, rendering, pan, zoom, and orbit.

use std::{ffi::c_void, ptr, time::Duration};

use cgmath::Point2;
use maplibre::{coords::LatLon, render::view_state::NavigationMode};

use super::{
    export_pose, orbit_globe_impl, pan_globe_impl, zoom_globe_impl, MaplibreVisionOSGlobePose,
    MaplibreVisionOSMap,
};

/// Exports the map's current free-globe `SO(3)` pose into `out_pose`.
///
/// # Safety
///
/// `map` and `out_pose` must be valid aligned pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_get_globe_pose(
    map: *const MaplibreVisionOSMap,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_ref() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    let Some(exported) = export_pose(handle.map.view_state()) else {
        return false;
    };
    *out = exported;
    true
}

/// Draws one frame directly from a singularity-free `SO(3)` `pose` and returns the map's
/// offscreen `id<MTLTexture>`, owned by the map and valid until the next draw call.
///
/// # Safety
///
/// `map` and `pose` must be valid aligned pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_render_globe_pose(
    map: *mut MaplibreVisionOSMap,
    pose: *const MaplibreVisionOSGlobePose,
    timestamp_seconds: f64,
) -> *const c_void {
    let (Some(handle), Some(in_pose)) = (unsafe { map.as_mut() }, unsafe { pose.as_ref() }) else {
        return ptr::null();
    };
    handle.sync_opaque_environment_if_changed();
    if handle
        .last_globe_pose
        .as_ref()
        .is_none_or(|prev| !prev.exact_eq(in_pose))
    {
        handle.map.clear_external_view();
        handle
            .map
            .set_navigation_mode(NavigationMode::FreeGlobe)
            .ok();
        if let Err(error) = handle.map.restore_globe_pose(in_pose.to_globe_pose()) {
            tracing::error!(%error, "restore_globe_pose failed");
            return ptr::null();
        }
        handle.last_globe_pose = Some(*in_pose);
        handle.last_orbit_camera = None;
    }
    let frame_timestamp = Duration::from_secs_f64(timestamp_seconds.max(0.0));
    handle.record_frame_clock(frame_timestamp);
    handle.map.frame_input_mut().timestamp = frame_timestamp;
    {
        let _runtime = handle.runtime.enter();
        if let Err(error) = handle.map.run_frame() {
            tracing::error!(%error, "globe_pose frame failed");
            return ptr::null();
        }
    }
    handle.frames = handle.frames.wrapping_add(1);
    if let Err(error) = handle.map.device().poll(wgpu::PollType::Poll) {
        tracing::error!(%error, "GPU polling failed");
        return ptr::null();
    }
    let Some(texture) = handle.map.head_texture() else {
        return ptr::null();
    };
    unsafe { texture.as_hal::<wgpu::hal::api::Metal>() }.map_or(ptr::null(), |texture| {
        ptr::from_ref(texture.raw_handle()).cast()
    })
}

/// Incremental `SO(3)` globe pan with optional ground-anchor lock and `C^1`-continuous limb/space
/// trackball fallback.
///
/// # Safety
///
/// `map`, `out_pose`, and `out_anchor_held` must be valid writable pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_pan_globe(
    map: *mut MaplibreVisionOSMap,
    has_anchor: bool,
    anchor_lat: f64,
    anchor_lon: f64,
    anchor_elev_m: f64,
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
    north_locked: bool,
    started_on_globe: bool,
    out_pose: *mut MaplibreVisionOSGlobePose,
    out_anchor_held: *mut bool,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_mut() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some((pose, anchor_held)) = pan_globe_impl(
        &mut handle.map,
        has_anchor.then_some((LatLon::new(anchor_lat, anchor_lon), anchor_elev_m)),
        Point2::new(from_x, from_y),
        Point2::new(to_x, to_y),
        north_locked,
        started_on_globe,
    ) else {
        return false;
    };
    *out = pose;
    if let Some(held) = unsafe { out_anchor_held.as_mut() } {
        *held = anchor_held;
    }
    true
}

/// Incremental physical-distance pinch zoom anchored around `(pixel_x, pixel_y)`.
///
/// # Safety
///
/// `map` and `out_pose` must be valid writable pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_zoom_globe(
    map: *mut MaplibreVisionOSMap,
    pixel_x: f64,
    pixel_y: f64,
    scale_factor: f64,
    min_eq_zoom: f64,
    max_eq_zoom: f64,
    max_pitch_deg: f64,
    north_locked: bool,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_mut() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some(pose) = zoom_globe_impl(
        &mut handle.map,
        Point2::new(pixel_x, pixel_y),
        scale_factor,
        (min_eq_zoom, max_eq_zoom),
        max_pitch_deg,
        north_locked,
    ) else {
        return false;
    };
    *out = pose;
    true
}

/// Incremental bearing/pitch orbit around the live `SO(3)` target without pole singularity.
///
/// # Safety
///
/// `map` and `out_pose` must be valid writable pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_orbit_globe(
    map: *mut MaplibreVisionOSMap,
    delta_bearing_deg: f64,
    delta_pitch_deg: f64,
    max_pitch_deg: f64,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_mut() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some(pose) = orbit_globe_impl(
        &mut handle.map,
        delta_bearing_deg,
        delta_pitch_deg,
        max_pitch_deg,
    ) else {
        return false;
    };
    *out = pose;
    true
}
