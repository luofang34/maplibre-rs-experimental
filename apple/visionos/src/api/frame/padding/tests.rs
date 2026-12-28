#![allow(clippy::expect_used)]

use cgmath::Point2;
use maplibre::{coords::LatLon, render::camera::EdgeInsets};

use super::set_padding_impl;
use crate::api::frame::globe_pose::{export_pose, pan_globe_impl, tests::test_globe_map};

const BOSTON: LatLon = LatLon {
    latitude: 42.36,
    longitude: -71.01,
};

fn under(bottom: f64) -> EdgeInsets {
    EdgeInsets {
        top: 0.0,
        bottom,
        left: 0.0,
        right: 0.0,
    }
}

fn is_near(a: Point2<f64>, b: Point2<f64>) -> bool {
    (a.x - b.x).hypot(a.y - b.y) < 1e-6
}

/// The viewport is 800 by 600.
#[test]
fn the_camera_looks_at_its_center_in_the_middle_of_what_padding_leaves() {
    for zoom in [1.0, 9.0, 14.0] {
        let (_rt, mut map) = test_globe_map(BOSTON.latitude, BOSTON.longitude, zoom);
        let pose = export_pose(map.view_state()).expect("pose");
        assert!(set_padding_impl(&mut map, under(240.0)));
        let (center, _) = map.globe_lat_lon_to_screen(BOSTON, 0.0).expect("camera");
        assert!(is_near(center, Point2::new(400.0, 180.0)), "{center:?}");
        assert!(export_pose(map.view_state()).expect("pose").exact_eq(&pose));
    }
}

#[test]
fn a_finger_holds_the_ground_it_touches_on_a_padded_map() {
    let (_rt, mut map) = test_globe_map(BOSTON.latitude, BOSTON.longitude, 9.0);
    assert!(set_padding_impl(&mut map, under(240.0)));
    let from = Point2::new(400.0, 180.0);
    let to = Point2::new(470.0, 90.0);
    pan_globe_impl(&mut map, Some((BOSTON, 0.0)), from, to, true, true).expect("pan");
    let (held, _) = map.globe_lat_lon_to_screen(BOSTON, 0.0).expect("camera");
    assert!((held.x - to.x).hypot(held.y - to.y) < 0.5, "{held:?}");
}

#[test]
fn padding_that_is_no_length_changes_nothing() {
    let (_rt, mut map) = test_globe_map(BOSTON.latitude, BOSTON.longitude, 9.0);
    assert!(set_padding_impl(&mut map, under(240.0)));
    for bottom in [f64::NAN, f64::INFINITY, -1.0] {
        assert!(!set_padding_impl(&mut map, under(bottom)));
    }
    let (center, _) = map.globe_lat_lon_to_screen(BOSTON, 0.0).expect("camera");
    assert!(is_near(center, Point2::new(400.0, 180.0)), "{center:?}");
}
