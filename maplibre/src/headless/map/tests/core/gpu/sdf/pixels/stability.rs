#![cfg_attr(test, allow(clippy::expect_used))]
use std::time::Duration;

use super::*;
use crate::{coords::LatLon, render::view_state::CameraOptions};

#[test]
fn settled_text_pixels_and_allocations_stay_identical() {
    futures::executor::block_on(async {
        let style = style(0.0, "ground");
        let layers = layers(&style);
        let mut map = fixture_map(style, layers, 1).await;
        let expected = read_blocking(&map);
        assert!(colored_bounds(&expected, 0).0 > 70);
        for _ in 0..24 {
            map.run_frame().expect("stationary frame");
            assert_eq!(
                read_blocking(&map),
                expected,
                "stationary text or terrain blinked"
            );
        }
    })
}

#[test]
fn parent_labels_follow_the_finer_rendered_surface() {
    futures::executor::block_on(async {
        let mut value = serde_json::to_value(style(0.0, "ground")).expect("style");
        value["zoom"] = 14.into();
        value["sources"]["dem"]["maxzoom"] = 14.into();
        let style: Style = serde_json::from_value(value).expect("fine terrain style");
        let layers = layers(&style);
        let mut map = fixture_map(style, layers, 1).await;
        let coords = WorldTileCoords {
            x: 4097,
            y: 4097,
            z: ZoomLevel::from(13),
        };
        let dem = image::RgbaImage::from_pixel(16, 16, image::Rgba([134, 64, 0, 255]));
        map.render_frames_with_terrain(Default::default(), vec![], vec![(coords, dem)], 16)
            .expect("fine terrain arrival");
        let pixels = read_blocking(&map);
        assert!(
            colored_bounds(&pixels, 0).0 > 70,
            "coarse symbol anchor sank below fine terrain"
        );
        assert!(
            colored_bounds(&pixels, 1).0 > 100,
            "sprite sank below fine terrain"
        );
    })
}

/// Keeps the camera still above `center` at `zoom` until every label has faded.
fn stay(map: &mut HeadlessMap, center: LatLon, zoom: f64) -> Vec<u8> {
    map.jump_to(CameraOptions {
        center: Some(center),
        zoom: Some(zoom),
        ..Default::default()
    })
    .expect("camera");
    for _ in 0..90 {
        map.frame_input_mut().advance(Duration::from_millis(16));
        map.run_frame().expect("still frame");
    }
    assert!(!map.needs_redraw(), "the labels came to rest");
    read_blocking(map)
}

#[test]
fn a_tile_shows_the_labels_of_a_fresh_map_when_the_view_returns_to_it() {
    futures::executor::block_on(async {
        let mut value = serde_json::to_value(style(0.0, "ground")).expect("style");
        value["pitch"] = 0.into();
        value["layers"][2]["layout"]["text-allow-overlap"] = false.into();
        let style: Style = serde_json::from_value(value).expect("colliding style");
        let map = || {
            let layers = layers_at(&style, atlas(), &[[1600.0, 2048.0], [2500.0, 2048.0]]);
            fixture_map(style.clone(), layers, 1)
        };
        let place = LatLon::new(-0.04394530819, 0.0439453125);
        let elsewhere = LatLon::new(10.0, 10.0);
        // The labels fit beside each other at zoom 12 and collide at zoom 11.
        let wide = stay(&mut map().await, place, 11.0);

        let mut map = map().await;
        let close = stay(&mut map, place, 12.0);
        let red = |pixels: &[u8]| colored_bounds(pixels, 0).0;
        assert!(red(&wide) > 200 && red(&close) > red(&wide) * 3 / 2);
        assert_eq!(red(&stay(&mut map, elsewhere, 12.0)), 0);
        let returned = stay(&mut map, place, 11.0);
        assert_eq!(red(&returned), red(&wide), "one label of the two has room");
        assert!(returned == wide, "the picture is that of a fresh map");
        stay(&mut map, elsewhere, 12.0);
        assert!(stay(&mut map, place, 12.0) == close, "both labels return");
    })
}
