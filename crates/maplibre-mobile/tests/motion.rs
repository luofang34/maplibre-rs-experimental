//! Integration tests verifying Rust-side camera damping physics, ramps, and compass heading.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use maplibre_mobile::{MapConfig, MapController};
use serde_json::json;

fn test_map() -> MapController {
    let style = json!({
        "version": 8,
        "projection": { "type": "vertical-perspective" },
        "center": [-98.5, 39.8],
        "zoom": 6.0,
        "sources": {},
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "#101720" } }
        ]
    })
    .to_string();
    MapController::new(
        MapConfig {
            width: 320,
            height: 320,
            pixel_ratio: 1.0,
            cache_dir: None,
            max_pitch_deg: 75.0,
        },
        style,
    )
    .expect("MapController creation should succeed")
}

#[test]
fn pan_and_zoom_coast_move_camera_and_settle() {
    let map = test_map();
    map.step_frame(0.016).unwrap();

    let start = map.camera().unwrap();
    assert!(!map.start_pan_coast(1.0, 160.0, 160.0, 5.0, 0.0));
    assert!(map.start_pan_coast(1.0, 160.0, 160.0, 600.0, 0.0));
    assert!(map.has_active_motion());

    let step = map.step_motion(1.05, true).unwrap();
    assert!(step.moved);
    let mid = map.camera().unwrap();
    assert!(
        (mid.longitude - start.longitude).abs() > 0.01,
        "expected pan coast to shift longitude: {start:?} -> {mid:?}"
    );

    let done = map.step_motion(3.0, true).unwrap();
    assert!(!done.active, "pan coast should settle after 2 seconds");

    let before_zoom = map.camera().unwrap();
    assert!(map.start_zoom_coast(4.0, 160.0, 160.0, 3.0));
    let z_step = map.step_motion(4.05, true).unwrap();
    assert!(z_step.moved);
    assert!(map.camera().unwrap().zoom > before_zoom.zoom);
    let z_done = map.step_motion(5.0, true).unwrap();
    assert!(!z_done.active);
}

#[test]
fn pitch_and_bearing_ramps_and_compass_heading_work() {
    let map = test_map();
    map.step_frame(0.016).unwrap();
    map.orbit_globe(45.0, 30.0, 75.0, false).unwrap();

    assert_eq!(map.max_allowed_pitch(2.0, 75.0), 0.0);
    assert!((map.max_allowed_pitch(5.4, 75.0) - 75.0).abs() < 1e-6);

    let heading = map.compass_heading(45.0);
    assert!(heading.is_rotated);
    assert_eq!(heading.cardinal, "NE");
    assert_eq!(heading.spoken, "45 degrees northeast");

    let north = map.compass_heading(359.8);
    assert!(!north.is_rotated);
    assert_eq!(north.cardinal, "N");

    map.start_pitch_ramp(10.0, 0.2, 0.0, false).unwrap();
    map.start_bearing_ramp(10.0, 0.2, 0.0, true).unwrap();
    let end = map.step_motion(10.5, false).unwrap();
    assert!(end.moved);
    assert!(!end.active);
    assert!(end.locked_north);
    let settled = map.camera().unwrap();
    assert!(settled.pitch_deg.abs() < 0.2, "pitch={}", settled.pitch_deg);
    assert!(
        map.shortest_signed_angle_deg(settled.bearing_deg, 0.0)
            .abs()
            < 0.2,
        "bearing={}",
        settled.bearing_deg
    );
    let nl = map.north_lock_config();
    assert!(nl.break_radians > 0.05);
}
