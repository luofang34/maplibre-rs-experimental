//! Integration tests for the UniFFI `MapController` mobile SDK API.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use maplibre_mobile::{
    CameraPose, EdgePadding, GeoBounds, MapConfig, MapController, MapProjection,
};
use serde_json::{json, Value};

fn sample_style_json() -> String {
    json!({
        "version": 8,
        "center": [-98.5, 39.8],
        "zoom": 4.0,
        "sources": {
            "stations": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [
                        {
                            "type": "Feature",
                            "id": 1,
                            "geometry": { "type": "Point", "coordinates": [-98.5, 39.8] },
                            "properties": { "name": "Center Station", "fuel": "E85" }
                        }
                    ]
                }
            }
        },
        "layers": [
            {
                "id": "bg",
                "type": "background",
                "paint": { "background-color": "#101820" }
            },
            {
                "id": "stations-circle",
                "type": "circle",
                "source": "stations",
                "paint": {
                    "circle-radius": 8.0,
                    "circle-color": "#00c853"
                }
            }
        ]
    })
    .to_string()
}

fn create_controller(width: u32, height: u32) -> MapController {
    MapController::new(
        MapConfig {
            width,
            height,
            pixel_ratio: 1.0,
            cache_dir: None,
            max_pitch_deg: 60.0,
        },
        sample_style_json(),
    )
    .expect("MapController creation should succeed")
}

#[test]
fn camera_gestures_bounds_and_unproject() {
    let map = create_controller(256, 256);
    assert_eq!(map.dimensions().width, 256);
    assert_eq!(map.dimensions().height, 256);

    map.jump_to(CameraPose {
        latitude: 37.7749,
        longitude: -122.4194,
        zoom: 10.0,
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    })
    .unwrap();
    let cam = map.camera().unwrap();
    assert!((cam.latitude - 37.7749).abs() < 1e-3);
    assert!((cam.longitude + 122.4194).abs() < 1e-3);
    assert!((cam.zoom - 10.0).abs() < 1e-3);

    map.pan_by(40.0, -25.0).unwrap();
    let panned = map.camera().unwrap();
    assert!((panned.longitude - cam.longitude).abs() > 1e-4);

    map.zoom_by(1.5, 128.0, 128.0).unwrap();
    assert!((map.camera().unwrap().zoom - 11.5).abs() < 0.2);

    map.rotate_by(25.0).unwrap();
    assert!((map.camera().unwrap().bearing_deg - 25.0).abs() < 1e-2);

    map.pitch_by(15.0).unwrap();
    assert!((map.camera().unwrap().pitch_deg - 15.0).abs() < 1e-2);

    map.fit_bounds(
        GeoBounds {
            south: 37.0,
            west: -123.0,
            north: 38.5,
            east: -121.5,
        },
        EdgePadding {
            top: 16.0,
            right: 16.0,
            bottom: 16.0,
            left: 16.0,
        },
    )
    .unwrap();
    let fitted = map.camera().unwrap();
    assert!(fitted.latitude > 37.0 && fitted.latitude < 38.5);
    assert!(fitted.longitude > -123.0 && fitted.longitude < -121.5);

    map.step_frame(0.016).unwrap();
    let ll = map.screen_to_lat_lon(128.0, 128.0).unwrap();
    assert!(ll.is_some());
}

#[test]
fn async_geojson_queries_and_pacing() {
    let map = create_controller(128, 128);
    map.set_available_memory(512 * 1024 * 1024).unwrap();
    let _ = map.needs_redraw().unwrap();
    let _ = map.has_ready_work().unwrap();

    let updated = json!({
        "type": "FeatureCollection",
        "features": [
            {
                "type": "Feature",
                "id": 2,
                "geometry": { "type": "Point", "coordinates": [-98.5, 39.8] },
                "properties": { "name": "Updated E85", "fuel": "E85" }
            }
        ]
    })
    .to_string();
    map.set_geojson_source_async("stations".to_owned(), updated)
        .unwrap();
    map.step_frame(0.016).unwrap();
    map.step_frame(0.016).unwrap();

    let raw = map
        .query_rendered_features_json(0.0, 0.0, 128.0, 128.0, None)
        .unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert!(parsed.is_array());
}

#[cfg(target_os = "macos")]
#[test]
fn metal_zero_copy_handles_are_non_null() {
    let map = create_controller(128, 128);
    let queue_addr = map.metal_command_queue_address().unwrap();
    assert_ne!(queue_addr, 0, "expected live Metal command queue pointer");

    let tex_addr = map.render_metal_texture_address(0.016).unwrap();
    assert_ne!(tex_addr, 0, "expected live Metal offscreen texture pointer");
}

#[test]
fn globe_projection_drag_padding_and_switch() {
    let style = json!({
        "version": 8,
        "projection": { "type": "globe" },
        "sky": {},
        "center": [-98.5, 39.8],
        "zoom": 2.0,
        "sources": {},
        "layers": [
            {
                "id": "bg",
                "type": "background",
                "paint": { "background-color": "#0b1420" }
            }
        ]
    })
    .to_string();
    let map = MapController::new(
        MapConfig {
            width: 256,
            height: 256,
            pixel_ratio: 1.0,
            cache_dir: None,
            max_pitch_deg: 60.0,
        },
        style,
    )
    .expect("globe MapController creation should succeed");

    map.step_frame(0.016).unwrap();
    let before = map.camera().unwrap();
    map.drag_screen(128.0, 128.0, 168.0, 112.0).unwrap();
    let after = map.camera().unwrap();
    assert!(
        (after.longitude - before.longitude).abs() > 1e-3
            || (after.latitude - before.latitude).abs() > 1e-3,
        "drag_screen should move globe camera center"
    );

    map.set_padding(EdgePadding {
        top: 0.0,
        right: 0.0,
        bottom: 96.0,
        left: 0.0,
    })
    .unwrap();
    map.set_projection(MapProjection::Mercator).unwrap();
    map.step_frame(0.016).unwrap();
    map.set_projection(MapProjection::VerticalPerspective)
        .unwrap();
    map.step_frame(0.016).unwrap();
    map.set_projection(MapProjection::Globe).unwrap();
    map.step_frame(0.016).unwrap();
}

#[test]
fn runtime_set_style_json_resolves_local_file_tilejson() {
    let dir = std::env::temp_dir().join(format!("maplibre-mobile-tj-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tj_path = dir.join("tiles.json");
    let tilejson = json!({
        "tilejson": "3.0.0",
        "tiles": ["file:///nonexistent/{z}/{x}/{y}.pbf"],
        "minzoom": 0,
        "maxzoom": 5
    })
    .to_string();
    std::fs::write(&tj_path, tilejson).unwrap();

    let map = create_controller(128, 128);
    let next_style = json!({
        "version": 8,
        "projection": { "type": "globe" },
        "sources": {
            "offline_vec": {
                "type": "vector",
                "url": format!("file://{}", tj_path.display())
            }
        },
        "layers": [
            {
                "id": "bg",
                "type": "background",
                "paint": { "background-color": "#101820" }
            }
        ]
    })
    .to_string();

    map.set_style_json(next_style).unwrap();
    map.step_frame(0.016).unwrap();

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn globe_north_lock_pan_zoom_orbit_and_snap() {
    let style = json!({
        "version": 8,
        "projection": { "type": "vertical-perspective" },
        "sky": {},
        "center": [-98.5, 39.8],
        "zoom": 3.0,
        "sources": {},
        "layers": [
            {
                "id": "bg",
                "type": "background",
                "paint": { "background-color": "#0b1420" }
            }
        ]
    })
    .to_string();
    let map = MapController::new(
        MapConfig {
            width: 320,
            height: 320,
            pixel_ratio: 1.0,
            cache_dir: None,
            max_pitch_deg: 75.0,
        },
        style,
    )
    .expect("vertical-perspective MapController creation should succeed");
    map.step_frame(0.016).unwrap();

    // 1. North-locked pan holds bearing near 0° while translating center.
    let before = map.camera().unwrap();
    let anchor = map.screen_to_ground(160.0, 160.0).unwrap();
    assert!(anchor.is_some(), "center ray should hit globe");
    let _ = map
        .pan_globe(anchor, 160.0, 160.0, 210.0, 120.0, true, true)
        .unwrap();
    let after_pan = map.camera().unwrap();
    assert!(
        (after_pan.longitude - before.longitude).abs() > 0.1
            || (after_pan.latitude - before.latitude).abs() > 0.1
    );
    assert!(
        after_pan.bearing_deg.abs() < 0.05,
        "north_locked pan drifted bearing to {}",
        after_pan.bearing_deg
    );

    // 2. North-locked zoom holds bearing near 0°.
    map.zoom_globe(180.0, 140.0, 1.4, 0.5, 18.0, 75.0, true)
        .unwrap();
    let after_zoom = map.camera().unwrap();
    assert!(
        after_zoom.bearing_deg.abs() < 0.05,
        "north_locked zoom drifted bearing to {}",
        after_zoom.bearing_deg
    );

    // 3. North-locked orbit tilts pitch while holding bearing at 0°; unlocked orbit rotates.
    map.orbit_globe(25.0, 20.0, 75.0, true).unwrap();
    let tilted = map.camera().unwrap();
    assert!(
        tilted.pitch_deg > 10.0,
        "expected pitch > 10, got {}",
        tilted.pitch_deg
    );
    assert!(
        tilted.bearing_deg.abs() < 0.05,
        "north_locked orbit drifted bearing to {}",
        tilted.bearing_deg
    );

    map.orbit_globe(32.0, 0.0, 75.0, false).unwrap();
    let rotated = map.camera().unwrap();
    assert!(
        rotated.bearing_deg.abs() > 20.0,
        "unlocked orbit should rotate bearing, got {}",
        rotated.bearing_deg
    );

    // 4. Snap back toward north with lock_north resets bearing to 0°.
    map.snap_globe_toward(true, 0.0, true, 0.0, 1.0, 75.0, true)
        .unwrap();
    let snapped = map.camera().unwrap();
    assert!(
        snapped.bearing_deg.abs() < 0.05,
        "snap_globe_toward should return bearing to 0, got {}",
        snapped.bearing_deg
    );
    assert!(
        snapped.pitch_deg.abs() < 0.1,
        "snap_globe_toward should return pitch to 0, got {}",
        snapped.pitch_deg
    );
}

#[test]
fn drain_missing_images_reports_once_and_clears_after_add() {
    let style = json!({
        "version": 8,
        "center": [0.0, 0.0],
        "zoom": 1.0,
        "sources": {
            "pins": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [{
                        "type": "Feature",
                        "geometry": { "type": "Point", "coordinates": [0.0, 0.0] },
                        "properties": { "icon": "test-shield-missing" }
                    }]
                }
            }
        },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "#000000" } },
            {
                "id": "pin-layer",
                "type": "symbol",
                "source": "pins",
                "layout": {
                    "icon-image": ["get", "icon"],
                    "icon-allow-overlap": true,
                    "icon-ignore-placement": true
                }
            }
        ]
    })
    .to_string();
    let map = MapController::new(
        MapConfig {
            width: 128,
            height: 128,
            pixel_ratio: 1.0,
            cache_dir: None,
            max_pitch_deg: 60.0,
        },
        style,
    )
    .expect("missing-image MapController creation should succeed");

    let mut seen = Vec::new();
    for _ in 0..80 {
        map.step_frame(0.016).unwrap();
        seen.extend(map.drain_missing_images().unwrap());
        if seen.contains(&"test-shield-missing".to_owned()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        seen.contains(&"test-shield-missing".to_owned()),
        "expected StyleImageMissing for test-shield-missing, saw {seen:?}"
    );
    assert!(
        map.drain_missing_images().unwrap().is_empty(),
        "drain_missing_images should clear queued ids"
    );

    let rgba = [0_u8, 255, 0, 255].repeat(4 * 4);
    map.add_image_rgba8("test-shield-missing".to_owned(), 4, 4, rgba, 1.0, false)
        .unwrap();
    for _ in 0..10 {
        map.step_frame(0.016).unwrap();
    }
    assert!(map.drain_missing_images().unwrap().is_empty());
}
