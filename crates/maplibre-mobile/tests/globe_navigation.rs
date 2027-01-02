//! Multi-projection navigation integration tests for `MapController` globe & north-lock ops.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use maplibre_mobile::{MapConfig, MapController};
use serde_json::json;

#[test]
fn pan_zoom_orbit_work_on_globe_and_mercator_projections() {
    for proj_type in ["vertical-perspective", "globe", "mercator"] {
        let style = json!({
            "version": 8,
            "projection": { "type": proj_type },
            "center": [-98.5, 39.8],
            "zoom": 4.0,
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
        .expect("MapController creation should succeed");
        map.step_frame(0.016).unwrap();

        let before = map.camera().unwrap();
        let anchor = map.screen_to_ground(160.0, 160.0).unwrap();
        let _ = map
            .pan_globe(anchor, 160.0, 160.0, 220.0, 110.0, true, anchor.is_some())
            .unwrap();
        let after_pan = map.camera().unwrap();
        assert!(
            (after_pan.longitude - before.longitude).abs() > 0.1
                || (after_pan.latitude - before.latitude).abs() > 0.1,
            "{proj_type}: pan_globe failed to move camera ({before:?} -> {after_pan:?})"
        );
        assert!(
            after_pan.bearing_deg.abs() < 0.05,
            "{proj_type}: north_locked pan drifted bearing to {}",
            after_pan.bearing_deg
        );

        map.zoom_globe(160.0, 160.0, 1.8, 0.5, 18.0, 75.0, true)
            .unwrap();
        let after_zoom = map.camera().unwrap();
        assert!(
            after_zoom.zoom > after_pan.zoom + 0.3,
            "{proj_type}: zoom_globe failed to zoom in ({} -> {})",
            after_pan.zoom,
            after_zoom.zoom
        );
        assert!(
            after_zoom.bearing_deg.abs() < 0.05,
            "{proj_type}: north_locked zoom drifted bearing to {}",
            after_zoom.bearing_deg
        );

        map.orbit_globe(25.0, 18.0, 75.0, true).unwrap();
        let tilted = map.camera().unwrap();
        assert!(
            tilted.pitch_deg > 10.0,
            "{proj_type}: orbit_globe failed to tilt ({})",
            tilted.pitch_deg
        );
        assert!(
            tilted.bearing_deg.abs() < 0.05,
            "{proj_type}: north_locked orbit drifted bearing to {}",
            tilted.bearing_deg
        );

        map.orbit_globe(30.0, 0.0, 75.0, false).unwrap();
        let rotated = map.camera().unwrap();
        assert!(
            rotated.bearing_deg.abs() > 15.0,
            "{proj_type}: unlocked orbit failed to rotate ({})",
            rotated.bearing_deg
        );

        map.snap_globe_toward(true, 0.0, true, 0.0, 1.0, 75.0, true)
            .unwrap();
        let snapped = map.camera().unwrap();
        assert!(
            snapped.bearing_deg.abs() < 0.05,
            "{proj_type}: snap bearing"
        );
        assert!(snapped.pitch_deg.abs() < 0.1, "{proj_type}: snap pitch");
    }
}
