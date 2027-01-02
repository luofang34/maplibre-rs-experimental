//! Integration test verifying `MobileImageProvider` serves dynamic icons inside tile workers
//! without emitting `StyleImageMissing` or re-requesting cached sprites.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

use maplibre_mobile::{
    MapConfig, MapController, MobileImageProvider, ProvidedImageOutcome, ProvidedSpriteImage,
};
use serde_json::json;

struct RecordingShieldProvider {
    calls: AtomicUsize,
    requested_ids: Mutex<Vec<String>>,
}

impl RecordingShieldProvider {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            requested_ids: Mutex::new(Vec::new()),
        }
    }
}

impl MobileImageProvider for RecordingShieldProvider {
    fn provide_image(&self, id: String, pixel_ratio: f32) -> ProvidedImageOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requested_ids.lock().unwrap().push(id.clone());
        if id == "US:I|95|" {
            let side = 16_u32;
            let mut rgba = Vec::with_capacity((side * side * 4) as usize);
            for _ in 0..(side * side) {
                rgba.extend_from_slice(&[20, 80, 200, 255]);
            }
            ProvidedImageOutcome::Ready {
                image: ProvidedSpriteImage {
                    width: side,
                    height: side,
                    rgba,
                    pixel_ratio,
                    sdf: false,
                    anchor_x: None,
                    anchor_y: None,
                },
            }
        } else {
            ProvidedImageOutcome::Absent
        }
    }
}

struct SharedProvider(Arc<RecordingShieldProvider>);

impl MobileImageProvider for SharedProvider {
    fn provide_image(&self, id: String, pixel_ratio: f32) -> ProvidedImageOutcome {
        self.0.provide_image(id, pixel_ratio)
    }
}

#[test]
fn image_provider_resolves_dynamic_shields_without_missing_events_or_reloads() {
    let style = json!({
        "version": 8,
        "center": [-77.0369, 38.9072],
        "zoom": 10.0,
        "sources": {
            "routes": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [
                        {
                            "type": "Feature",
                            "properties": { "icon": "roadshield:US:I|95|" },
                            "geometry": { "type": "Point", "coordinates": [-77.04, 38.91] }
                        },
                        {
                            "type": "Feature",
                            "properties": { "icon": "roadshield:UNKNOWN:NET|99|" },
                            "geometry": { "type": "Point", "coordinates": [-77.02, 38.90] }
                        }
                    ]
                }
            }
        },
        "layers": [
            {
                "id": "bg",
                "type": "background",
                "paint": { "background-color": "#101720" }
            },
            {
                "id": "shields",
                "type": "symbol",
                "source": "routes",
                "layout": {
                    "icon-image": ["get", "icon"],
                    "icon-allow-overlap": true
                }
            }
        ]
    })
    .to_string();

    let map = MapController::new(
        MapConfig {
            width: 320,
            height: 320,
            pixel_ratio: 2.0,
            cache_dir: None,
            max_pitch_deg: 60.0,
        },
        style,
    )
    .expect("MapController creation should succeed");

    let recorder = Arc::new(RecordingShieldProvider::new());
    let registered = map
        .register_image_provider(
            "roadshield".to_owned(),
            "test-v1".to_owned(),
            Box::new(SharedProvider(Arc::clone(&recorder))),
        )
        .expect("register_image_provider should succeed");
    assert!(
        registered,
        "headless map must expose image provider registry"
    );

    for _ in 0..80 {
        map.step_frame(0.016).unwrap();
        let seen = recorder.requested_ids.lock().unwrap().clone();
        if seen.iter().any(|s| s == "US:I|95|")
            && seen.iter().any(|s| s == "UNKNOWN:NET|99|")
            && !map.needs_redraw().unwrap()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let requested = recorder.requested_ids.lock().unwrap().clone();
    assert!(
        requested.iter().any(|s| s == "US:I|95|"),
        "expected US:I|95| request, got {requested:?}"
    );
    assert!(
        requested.iter().any(|s| s == "UNKNOWN:NET|99|"),
        "expected UNKNOWN:NET|99| request, got {requested:?}"
    );
    assert!(
        requested.iter().all(|s| !s.starts_with("roadshield:")),
        "namespace prefix must be stripped before callback: {requested:?}"
    );

    let missing = map.drain_missing_images().unwrap();
    assert!(
        missing.is_empty(),
        "provided namespace must not emit StyleImageMissing: {missing:?}"
    );

    let calls_before = recorder.calls.load(Ordering::SeqCst);
    for _ in 0..10 {
        map.step_frame(0.016).unwrap();
    }
    let calls_after = recorder.calls.load(Ordering::SeqCst);
    assert_eq!(
        calls_after, calls_before,
        "cached Ready and Absent answers must not re-invoke provider"
    );

    let _ = map
        .invalidate_provided_images("roadshield".to_owned())
        .expect("invalidate_provided_images should succeed");
}
