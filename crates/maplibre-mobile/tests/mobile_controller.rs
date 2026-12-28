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
