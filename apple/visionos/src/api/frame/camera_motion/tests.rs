#![allow(clippy::expect_used, clippy::panic)]

use std::time::Duration;

use cgmath::{Deg, Point2, Vector2};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    render::view_state::{CameraOptions, Easing, FlightCurve, FlyOptions},
};

use super::{
    decelerate_pan_impl, ease_globe_impl, ground_at, MaplibreVisionOSCameraOptions,
    MaplibreVisionOSPanRelease,
};
use crate::api::frame::globe_pose::{
    export_pose, orbit_globe_impl, pan_globe_impl, tests::test_globe_map, MaplibreVisionOSGlobePose,
};

mod pinch;

const FINGER: Point2<f64> = Point2 { x: 430.0, y: 330.0 };

fn millis(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn release(
    pose: MaplibreVisionOSGlobePose,
    velocity: Vector2<f64>,
    north_locked: bool,
) -> MaplibreVisionOSPanRelease {
    MaplibreVisionOSPanRelease {
        pose,
        x: FINGER.x,
        y: FINGER.y,
        velocity_x: velocity.x,
        velocity_y: velocity.y,
        ground_elevation_meters: 0.0,
        started_on_globe: true,
        north_locked,
    }
}

/// Where `ground` is drawn by the camera at `pose`.
fn drawn_at(
    map: &mut HeadlessMap,
    pose: &MaplibreVisionOSGlobePose,
    ground: LatLon,
) -> Point2<f64> {
    map.restore_globe_pose(pose.to_globe_pose()).expect("pose");
    map.globe_lat_lon_to_screen(ground, 0.0).expect("camera").0
}

fn distance(a: Point2<f64>, b: Point2<f64>) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn coast(
    map: &mut HeadlessMap,
    release: &MaplibreVisionOSPanRelease,
    elapsed: Duration,
) -> MaplibreVisionOSGlobePose {
    decelerate_pan_impl(map, release, elapsed).expect("coast").0
}

#[test]
fn the_globe_leaves_the_finger_at_the_speed_the_finger_turned_it() {
    for (north_locked, pitch) in [(true, 0.0), (false, 0.0), (true, 45.0), (false, 45.0)] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
        let start = orbit_globe_impl(&mut map, 0.0, pitch, 82.0).expect("tilt");
        let velocity = Vector2::new(720.0, -540.0);
        let frame = Duration::from_millis(8);
        let step = velocity * frame.as_secs_f64();
        let held = ground_at(&map, FINGER, 0.0).expect("ground");

        let dragged = pan_globe_impl(
            &mut map,
            Some((held, 0.0)),
            FINGER,
            FINGER + step,
            north_locked,
            true,
        )
        .expect("drag")
        .0;
        let dragged_to = drawn_at(&mut map, &dragged, held);
        let coasted = coast(&mut map, &release(start, velocity, north_locked), frame);
        let coasted_to = drawn_at(&mut map, &coasted, held);

        let (drag, coast) = (distance(FINGER, dragged_to), distance(FINGER, coasted_to));
        assert!((drag - 7.2).abs() < 0.1, "the drag did not follow: {drag}");
        // Slower than the finger only by what the pan lost in that frame.
        assert!(
            coast < drag && coast > drag * 0.96,
            "north_locked={north_locked} pitch={pitch}: {coast} px after a drag of {drag} px"
        );
    }
}

#[test]
fn a_coast_shows_the_same_at_any_frame_rate() {
    for north_locked in [true, false] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 6.0);
        let start = export_pose(map.view_state()).expect("pose");
        let release = release(start, Vector2::new(-900.0, 1400.0), north_locked);
        let straight = coast(&mut map, &release, millis(400));
        for step in 1..=48 {
            coast(
                &mut map,
                &release,
                Duration::from_secs_f64(f64::from(step) / 120.0),
            );
        }
        let stepped = coast(&mut map, &release, millis(400));
        assert_eq!(straight, stepped, "north_locked={north_locked}");
    }
}

#[test]
fn a_coast_slows_down_without_a_jump_and_comes_to_rest() {
    for north_locked in [true, false] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 6.0);
        let start = export_pose(map.view_state()).expect("pose");
        let release = release(start, Vector2::new(1500.0, 700.0), north_locked);
        let mut before = start;
        let mut last_step = f64::INFINITY;
        let mut rested_at = None;
        for frame in 1..=240u32 {
            let elapsed = Duration::from_secs_f64(f64::from(frame) / 120.0);
            let (pose, at_rest) = decelerate_pan_impl(&mut map, &release, elapsed).expect("coast");
            map.restore_globe_pose(before.to_globe_pose())
                .expect("pose");
            let middle = Point2::new(400.0, 300.0);
            let ground = ground_at(&map, middle, 0.0).expect("ground");
            let step = distance(middle, drawn_at(&mut map, &pose, ground));
            assert!(
                step < last_step + 0.35,
                "north_locked={north_locked} frame {frame}: {step} px after {last_step} px"
            );
            last_step = step;
            before = pose;
            if at_rest {
                rested_at = Some(frame);
                break;
            }
        }
        assert!(rested_at.is_some(), "the globe never stops");
        assert!(last_step < 0.05, "stopped short at {last_step} px a frame");
    }
}

#[test]
fn a_north_locked_coast_keeps_north_up_and_stays_on_the_map() {
    let (_rt, mut map) = test_globe_map(80.0, 10.0, 2.0);
    let start = export_pose(map.view_state()).expect("pose");
    let release = release(start, Vector2::new(300.0, 6000.0), true);
    for step in 0..=20 {
        let pose = coast(&mut map, &release, millis(step * 50));
        assert!(pose.bearing_deg.abs() < 1e-6, "turned {}", pose.bearing_deg);
        assert!(pose.center_lat <= 85.052, "went to {}", pose.center_lat);
        let scale = pose.distance_meters / start.distance_meters;
        assert!((scale - 1.0).abs() < 1e-6, "zoomed by {scale}");
    }
}

#[test]
fn a_finger_that_rested_leaves_the_globe_where_it_is() {
    let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
    let start = export_pose(map.view_state()).expect("pose");
    for velocity in [Vector2::new(0.0, 0.0), Vector2::new(f64::NAN, 40.0)] {
        let (pose, at_rest) =
            decelerate_pan_impl(&mut map, &release(start, velocity, false), millis(16))
                .expect("pose");
        assert!(at_rest);
        assert!(pose.exact_eq(&start), "{velocity:?}: {pose:?}");
    }
}

fn ease(duration: Duration) -> FlightCurve {
    FlightCurve::Ease {
        duration,
        easing: Easing::EASE_IN_OUT,
    }
}

fn north_up() -> CameraOptions {
    CameraOptions {
        bearing: Some(Deg(0.0)),
        ..Default::default()
    }
}

#[test]
fn a_move_starts_at_the_pose_it_was_given_and_ends_at_the_view_asked_for() {
    let duration = millis(400);
    for curve in [
        ease(duration),
        FlightCurve::Fly(FlyOptions {
            duration: Some(duration),
            easing: Easing::EASE_IN_OUT,
            ..FlyOptions::default()
        }),
    ] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
        let start = orbit_globe_impl(&mut map, 350.0, 30.0, 82.0).expect("tilt");
        let asked = MaplibreVisionOSCameraOptions {
            center_lat: 42.36,
            center_lon: -71.0,
            zoom: 11.0,
            bearing_deg: 20.0,
            pitch_deg: 0.0,
        }
        .options();
        let from = start.to_globe_pose();
        let first = ease_globe_impl(&mut map, from, asked, curve, Duration::ZERO).expect("start");
        assert!(
            (first.center_lat - start.center_lat).abs() < 1e-9,
            "{curve:?}"
        );
        assert!(
            (first.style_zoom - start.style_zoom).abs() < 1e-6,
            "{curve:?}"
        );
        assert!((first.pitch_deg - 30.0).abs() < 1e-6, "{curve:?}");
        let last = ease_globe_impl(&mut map, from, asked, curve, millis(900)).expect("end");
        assert!(
            (last.center_lat - 42.36).abs() < 1e-9,
            "{curve:?}: {last:?}"
        );
        assert!((last.center_lon + 71.0).abs() < 1e-9, "{curve:?}");
        assert!((last.style_zoom - 11.0).abs() < 1e-6, "{curve:?}");
        assert!((last.bearing_deg - 20.0).abs() < 1e-6, "{curve:?}");
        assert!(last.pitch_deg.abs() < 1e-6, "{curve:?}");
    }
}

#[test]
fn a_turn_to_north_goes_the_short_way_and_moves_nothing_else() {
    for (latitude, bearing) in [(40.7, 350.0), (40.7, 100.0), (89.5, 60.0)] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 5.0);
        map.jump_to(CameraOptions {
            center: Some(LatLon::new(latitude, -74.0)),
            bearing: Some(Deg(bearing)),
            pitch: Some(Deg(35.0)),
            ..Default::default()
        })
        .expect("start");
        let start = export_pose(map.view_state()).expect("pose");
        let mut left = f64::INFINITY;
        for step in 0..=15 {
            let pose = ease_globe_impl(
                &mut map,
                start.to_globe_pose(),
                north_up(),
                ease(millis(300)),
                millis(step * 20),
            )
            .expect("turn");
            let to_go = (pose.bearing_deg + 180.0).rem_euclid(360.0) - 180.0;
            assert!(
                to_go.abs() <= left + 1e-9,
                "turned away from north at {step}: {to_go} after {left}"
            );
            left = to_go.abs();
            assert!((pose.center_lat - latitude).abs() < 1e-9, "{pose:?}");
            assert!((pose.pitch_deg - 35.0).abs() < 1e-6, "{pose:?}");
            assert_eq!(pose.distance_meters, start.distance_meters);
        }
        assert!(left < 1e-6, "ended {left} degrees off north");
    }
}

#[test]
fn a_move_can_end_at_something_that_moves() {
    let (_rt, mut map) = test_globe_map(40.7, -74.0, 12.0);
    let from = export_pose(map.view_state()).expect("pose").to_globe_pose();
    let aircraft = |step: u32| LatLon::new(40.75 + 0.0002 * f64::from(step), -74.0);
    let mut before = 40.7;
    for step in 0..=25 {
        let to = CameraOptions {
            center: Some(aircraft(step)),
            ..Default::default()
        };
        let pose = ease_globe_impl(
            &mut map,
            from,
            to,
            ease(millis(400)),
            millis(u64::from(step) * 16),
        )
        .expect("move");
        assert!(pose.center_lat >= before, "went back at {step}");
        assert!(pose.center_lat - before < 0.008, "jumped at {step}");
        before = pose.center_lat;
    }
    assert!((before - aircraft(25).latitude).abs() < 1e-9);
}
