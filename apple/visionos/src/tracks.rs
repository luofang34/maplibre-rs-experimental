//! C ABI for non-tiled geodesic polylines, orbital ground tracks, and waypoint markers.

use std::slice;

use maplibre::overlay::{AltitudeMode, PathInterpolation, TrackMarker, TrackPolyline, TrackScene};

use crate::MaplibreVisionOSMap;

/// Non-tiled geodesic/piecewise polyline descriptor passed across the C ABI.
/// Mirrors `MaplibreVisionOSTrackPolyline` in `maplibre_visionos.h`.
#[repr(C)]
pub struct MaplibreVisionOSTrackPolyline {
    /// Caller-assigned stable identifier.
    pub id: u64,
    /// Pointer to `point_count * 3` tightly packed `[lat_deg, lon_deg, alt_m]` doubles.
    pub points_lat_lon_alt: *const f64,
    /// Number of vertices in `points_lat_lon_alt`.
    pub point_count: u32,
    /// `0` = `ClampToGround`, `1` = `ClampToDatum`, `2` = `AbsoluteMeters`.
    pub altitude_mode: u32,
    /// `0` = `Geodesic` (SLERP), `1` = `Piecewise`.
    pub interpolation: u32,
    /// Core RGBA stroke color in `0..=1` straight alpha.
    pub color_rgba: [f32; 4],
    /// Casing RGBA outline color in `0..=1` straight alpha (`alpha == 0` disables casing).
    pub casing_rgba: [f32; 4],
    /// Core line width in logical display pixels.
    pub width_px: f32,
    /// Total casing width in logical display pixels.
    pub casing_width_px: f32,
    /// Dash segment length in logical display pixels (`<= 0` draws solid).
    pub dash_px: f32,
    /// Gap length between dashes in logical display pixels (`<= 0` draws solid).
    pub gap_px: f32,
    /// Initial dash phase offset in logical display pixels.
    pub dash_phase_px: f32,
    /// Relative draw order (higher draws on top).
    pub z_order: i32,
}

/// Non-tiled circular waypoint or ground-track marker descriptor passed across the C ABI.
/// Mirrors `MaplibreVisionOSTrackMarker` in `maplibre_visionos.h`.
#[repr(C)]
pub struct MaplibreVisionOSTrackMarker {
    /// Caller-assigned stable identifier.
    pub id: u64,
    /// Marker latitude in degrees.
    pub latitude: f64,
    /// Marker longitude in degrees.
    pub longitude: f64,
    /// Marker altitude in metres (meaning depends on `altitude_mode`).
    pub altitude_meters: f64,
    /// `0` = `ClampToGround`, `1` = `ClampToDatum`, `2` = `AbsoluteMeters`.
    pub altitude_mode: u32,
    /// Inner disc radius in logical display pixels.
    pub radius_px: f32,
    /// Inner disc RGBA color in `0..=1` straight alpha.
    pub fill_rgba: [f32; 4],
    /// Border stroke RGBA color in `0..=1` straight alpha.
    pub stroke_rgba: [f32; 4],
    /// Border stroke width in logical display pixels.
    pub stroke_width_px: f32,
    /// Optional outer ring radius in logical display pixels (`<= 0` omits).
    pub outer_ring_radius_px: f32,
    /// Relative draw order (higher draws on top).
    pub z_order: i32,
}

fn parse_altitude_mode(raw: u32) -> AltitudeMode {
    match raw {
        1 => AltitudeMode::ClampToDatum,
        2 => AltitudeMode::AbsoluteMeters,
        _ => AltitudeMode::ClampToGround,
    }
}

fn parse_interpolation(raw: u32) -> PathInterpolation {
    match raw {
        1 => PathInterpolation::Piecewise,
        _ => PathInterpolation::Geodesic,
    }
}

fn convert_polyline(src: &MaplibreVisionOSTrackPolyline) -> Option<TrackPolyline> {
    if src.points_lat_lon_alt.is_null() || src.point_count < 2 {
        return None;
    }
    let floats = (src.point_count as usize).checked_mul(3)?;
    // SAFETY: caller upholds `points_lat_lon_alt` points to `point_count * 3` readable `f64`s.
    let raw = unsafe { slice::from_raw_parts(src.points_lat_lon_alt, floats) };
    let mut points = Vec::with_capacity(src.point_count as usize);
    for &[lat, lon, alt] in raw.as_chunks::<3>().0 {
        if lat.is_finite() && lon.is_finite() && alt.is_finite() {
            points.push([lat, lon, alt]);
        }
    }
    if points.len() < 2 {
        return None;
    }
    Some(TrackPolyline {
        id: src.id,
        points,
        altitude_mode: parse_altitude_mode(src.altitude_mode),
        interpolation: parse_interpolation(src.interpolation),
        color: src.color_rgba,
        casing_color: src.casing_rgba,
        width_px: src.width_px,
        casing_width_px: src.casing_width_px,
        dash_px: [src.dash_px, src.gap_px],
        dash_phase_px: src.dash_phase_px,
        z_order: src.z_order,
    })
}

fn convert_marker(src: &MaplibreVisionOSTrackMarker) -> Option<TrackMarker> {
    if !src.latitude.is_finite() || !src.longitude.is_finite() || !src.altitude_meters.is_finite() {
        return None;
    }
    Some(TrackMarker {
        id: src.id,
        position: [src.latitude, src.longitude, src.altitude_meters],
        altitude_mode: parse_altitude_mode(src.altitude_mode),
        radius_px: src.radius_px,
        fill_color: src.fill_rgba,
        stroke_color: src.stroke_rgba,
        stroke_width_px: src.stroke_width_px,
        outer_ring_radius_px: src.outer_ring_radius_px,
        z_order: src.z_order,
    })
}

/// Replaces all non-tiled geodesic polylines and markers rendered in `OVERLAY_PASS` without
/// mutating style layers or invalidating terrain drapes. Passing unchanged geometry is a no-op.
///
/// # Safety
///
/// `map` must be valid or null. When `polyline_count > 0`, `polylines` must point to
/// `polyline_count` valid [`MaplibreVisionOSTrackPolyline`] entries (each with valid
/// `points_lat_lon_alt`). When `marker_count > 0`, `markers` must point to `marker_count`
/// valid [`MaplibreVisionOSTrackMarker`] entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_tracks(
    map: *mut MaplibreVisionOSMap,
    polylines: *const MaplibreVisionOSTrackPolyline,
    polyline_count: u32,
    markers: *const MaplibreVisionOSTrackMarker,
    marker_count: u32,
) {
    let Some(handle) = (unsafe { map.as_mut() }) else {
        return;
    };
    let mut scene = TrackScene::default();
    if polyline_count > 0 && !polylines.is_null() {
        // SAFETY: caller upholds slice contract documented above.
        let src_lines = unsafe { slice::from_raw_parts(polylines, polyline_count as usize) };
        scene.polylines = src_lines.iter().filter_map(convert_polyline).collect();
    }
    if marker_count > 0 && !markers.is_null() {
        // SAFETY: caller upholds slice contract documented above.
        let src_markers = unsafe { slice::from_raw_parts(markers, marker_count as usize) };
        scene.markers = src_markers.iter().filter_map(convert_marker).collect();
    }
    let _runtime = handle.runtime.enter();
    handle.map.set_tracks(scene);
}

/// Clears all non-tiled geodesic polylines and markers rendered in `OVERLAY_PASS`.
///
/// # Safety
///
/// `map` must be valid or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_clear_tracks(map: *mut MaplibreVisionOSMap) {
    let Some(handle) = (unsafe { map.as_mut() }) else {
        return;
    };
    let _runtime = handle.runtime.enter();
    handle.map.clear_tracks();
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::{ffi::CString, ptr};

    use super::*;
    use crate::{
        maplibre_visionos_create, maplibre_visionos_destroy, maplibre_visionos_get_globe_pose,
        maplibre_visionos_has_ready_work, maplibre_visionos_needs_redraw,
        maplibre_visionos_render_globe_pose, maplibre_visionos_render_orbit,
        maplibre_visionos_set_sky, MaplibreVisionOSGlobePose,
    };

    #[test]
    fn c_abi_tracks_sky_gating_and_stationary_pose_settle_cleanly() {
        let style_json = CString::new(
            r##"{
                "version": 8,
                "center": [-75.0, 40.0],
                "zoom": 5.0,
                "projection": { "type": "vertical-perspective" },
                "sources": {},
                "layers": [{ "id": "bg", "type": "background", "paint": { "background-color": "#050a14" } }]
            }"##,
        )
        .expect("style cstr");
        // SAFETY: valid C string and destroyed cleanly before returning.
        let map = unsafe { maplibre_visionos_create(style_json.as_ptr(), 128, 128, ptr::null()) };
        assert!(!map.is_null(), "maplibre_visionos_create failed");

        // Render until initial Tokio worker messages settle, then confirm stationary orbit
        // frames keep camera_moved == false and report zero ready work / needs_redraw.
        unsafe {
            for step in 0..16 {
                let ts = f64::from(step) * 0.1;
                assert!(
                    !maplibre_visionos_render_orbit(map, 40.0, -75.0, 5.0, 0.0, 0.0, 0.0, ts)
                        .is_null()
                );
                if !maplibre_visionos_needs_redraw(map) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(
                !maplibre_visionos_render_orbit(map, 40.0, -75.0, 5.0, 0.0, 0.0, 0.0, 2.0)
                    .is_null()
            );
            assert!(
                !maplibre_visionos_needs_redraw(map),
                "reasons: {:?}",
                (*map).map.redraw_reasons()
            );
            assert!(!maplibre_visionos_has_ready_work(map));
        }

        // Same GlobePose settle check.
        let mut pose = MaplibreVisionOSGlobePose {
            target_x: 0.0,
            target_y: 0.0,
            target_z: 0.0,
            target_elevation_meters: 0.0,
            orient_w: 1.0,
            orient_x: 0.0,
            orient_y: 0.0,
            orient_z: 0.0,
            distance_meters: 0.0,
            center_lat: 0.0,
            center_lon: 0.0,
            style_zoom: 0.0,
            pitch_deg: 0.0,
            bearing_deg: 0.0,
            equatorial_zoom: 0.0,
        };
        unsafe {
            assert!(maplibre_visionos_get_globe_pose(map, &mut pose));
            assert!(!maplibre_visionos_render_globe_pose(map, &pose, 1.0).is_null());
            assert!(!maplibre_visionos_render_globe_pose(map, &pose, 1.5).is_null());
            assert!(!maplibre_visionos_needs_redraw(map));
            assert!(!maplibre_visionos_has_ready_work(map));
        }

        // Epsilon-gated sky update (< 0.05 deg drift) must not dirty settled map.
        let sun0 = [1.0_f64, 0.0, 0.0];
        let sun1 = [1.0_f64, 0.0002, 0.0];
        unsafe {
            maplibre_visionos_set_sky(
                map,
                true,
                sun0.as_ptr(),
                0.27,
                false,
                ptr::null(),
                0.0,
                0.25,
                true,
            );
            assert!(!maplibre_visionos_render_globe_pose(map, &pose, 2.0).is_null());
            assert!(!maplibre_visionos_needs_redraw(map));
            maplibre_visionos_set_sky(
                map,
                true,
                sun1.as_ptr(),
                0.27,
                false,
                ptr::null(),
                0.0,
                0.25,
                true,
            );
            assert!(!maplibre_visionos_needs_redraw(map));
        }

        // Track C ABI sets tracks cleanly and ignores identical re-uploads.
        let coords = [40.6895_f64, -74.1745, 0.0, 37.6213, -122.3790, 0.0];
        let polyline = MaplibreVisionOSTrackPolyline {
            id: 1,
            points_lat_lon_alt: coords.as_ptr(),
            point_count: 2,
            altitude_mode: 1,
            interpolation: 0,
            color_rgba: [1.0, 0.2, 0.85, 1.0],
            casing_rgba: [0.05, 0.05, 0.08, 1.0],
            width_px: 4.0,
            casing_width_px: 7.0,
            dash_px: 0.0,
            gap_px: 0.0,
            dash_phase_px: 0.0,
            z_order: 30,
        };
        let marker = MaplibreVisionOSTrackMarker {
            id: 2,
            latitude: 37.6213,
            longitude: -122.3790,
            altitude_meters: 0.0,
            altitude_mode: 1,
            radius_px: 6.0,
            fill_rgba: [1.0, 0.2, 0.85, 1.0],
            stroke_rgba: [1.0, 1.0, 1.0, 1.0],
            stroke_width_px: 2.0,
            outer_ring_radius_px: 9.0,
            z_order: 50,
        };
        unsafe {
            maplibre_visionos_set_tracks(map, &polyline, 1, &marker, 1);
            assert!(maplibre_visionos_needs_redraw(map));
            assert!(!maplibre_visionos_render_globe_pose(map, &pose, 2.5).is_null());
            assert!(!maplibre_visionos_needs_redraw(map));
            maplibre_visionos_set_tracks(map, &polyline, 1, &marker, 1);
            assert!(!maplibre_visionos_needs_redraw(map));
            maplibre_visionos_clear_tracks(map);
            assert!(maplibre_visionos_needs_redraw(map));
            maplibre_visionos_destroy(map);
        }
    }
}
