use std::time::Duration;

use maplibre::headless::map::HeadlessMap;

use super::{distance, drawn_at, ground_at, millis, FINGER};
use crate::api::frame::{
    camera_motion::{decelerate_pinch_impl, MaplibreVisionOSPinchRelease},
    globe_pose::{
        export_pose, orbit_globe_impl, tests::test_globe_map, zoom_globe_impl,
        MaplibreVisionOSGlobePose,
    },
};

const ZOOMS: (f64, f64) = (0.5, 18.0);
const STEEPEST: f64 = 82.0;

fn release(
    pose: MaplibreVisionOSGlobePose,
    zoom_velocity: f64,
    bearing_velocity: f64,
) -> MaplibreVisionOSPinchRelease {
    MaplibreVisionOSPinchRelease {
        pose,
        x: FINGER.x,
        y: FINGER.y,
        zoom_velocity,
        bearing_velocity,
        bearing_snap_deg: 0.0,
        min_eq_zoom: ZOOMS.0,
        max_eq_zoom: ZOOMS.1,
        max_pitch_deg: STEEPEST,
        north_locked: false,
    }
}

fn go_on(
    map: &mut HeadlessMap,
    release: &MaplibreVisionOSPinchRelease,
    elapsed: Duration,
) -> (MaplibreVisionOSGlobePose, bool) {
    decelerate_pinch_impl(map, release, elapsed).expect("pinch")
}

#[test]
fn the_globe_leaves_the_fingers_at_the_speeds_they_zoomed_and_turned_it() {
    let frame = millis(4);
    for (zoom, turn, pitch) in [(3.6, 0.0, 0.0), (-6.0, 90.0, 0.0), (5.0, -120.0, 45.0)] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
        let start = orbit_globe_impl(&mut map, 20.0, pitch, STEEPEST).expect("tilt");
        let seconds = frame.as_secs_f64();
        zoom_globe_impl(
            &mut map,
            FINGER,
            (zoom * seconds).exp2(),
            ZOOMS,
            STEEPEST,
            false,
        )
        .expect("zoom");
        let fingers = orbit_globe_impl(&mut map, turn * seconds, 0.0, STEEPEST).expect("turn");
        let (pose, at_rest) = go_on(&mut map, &release(start, zoom, turn), frame);
        assert!(!at_rest);
        for (part, now, held) in [
            (
                "zoom",
                pose.equatorial_zoom - start.equatorial_zoom,
                fingers.equatorial_zoom - start.equatorial_zoom,
            ),
            (
                "turn",
                pose.bearing_deg - start.bearing_deg,
                fingers.bearing_deg - start.bearing_deg,
            ),
        ] {
            // Slower than the fingers only by what the pinch lost in that frame.
            assert!(
                (now - held).abs() <= held.abs() * 0.05 + 1e-9,
                "{part} of {zoom}, {turn}, {pitch}: {now} after {held}"
            );
        }
    }
}

#[test]
fn the_ground_between_the_fingers_stays_there_while_the_zoom_goes_on() {
    for (north_locked, zoom, pitch) in [
        (true, 7.0, 0.0),
        (false, 7.0, 40.0),
        (true, -12.0, 40.0),
        (false, -12.0, 0.0),
    ] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
        let start = orbit_globe_impl(&mut map, 0.0, pitch, STEEPEST).expect("tilt");
        let held = ground_at(&map, FINGER, 0.0).expect("ground");
        let release = MaplibreVisionOSPinchRelease {
            north_locked,
            ..release(start, zoom, 0.0)
        };
        for step in 1..=30 {
            let (pose, _) = go_on(&mut map, &release, millis(step * 33));
            let off = distance(FINGER, drawn_at(&mut map, &pose, held));
            assert!(
                off < 0.5,
                "{north_locked} {zoom} {pitch}: {off} px off at {step}"
            );
        }
    }
}

#[test]
fn a_released_pinch_shows_the_same_at_any_frame_rate() {
    let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
    let start = orbit_globe_impl(&mut map, 300.0, 30.0, STEEPEST).expect("tilt");
    let release = release(start, 6.0, 200.0);
    let straight = go_on(&mut map, &release, millis(400));
    for step in 1..=48 {
        go_on(
            &mut map,
            &release,
            Duration::from_secs_f64(f64::from(step) / 120.0),
        );
    }
    assert_eq!(straight, go_on(&mut map, &release, millis(400)));
}

#[test]
fn a_released_pinch_slows_down_without_a_jump_and_ends_where_it_was_going() {
    for (zoom, turn) in [(7.0, 0.0), (-14.0, 0.0), (0.0, 300.0), (5.0, -300.0)] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
        let start = export_pose(map.view_state()).expect("pose");
        let release = release(start, zoom, turn);
        let mut before = start;
        let mut last = (f64::INFINITY, f64::INFINITY);
        let mut rested_at = None;
        for frame in 1..=240u32 {
            let elapsed = Duration::from_secs_f64(f64::from(frame) / 120.0);
            let (pose, at_rest) = go_on(&mut map, &release, elapsed);
            let zoomed = (pose.equatorial_zoom - before.equatorial_zoom).abs();
            let turned =
                ((pose.bearing_deg - before.bearing_deg + 180.0).rem_euclid(360.0) - 180.0).abs();
            assert!(
                zoomed <= last.0 + 0.001 && turned <= last.1 + 0.04,
                "{zoom}, {turn}, frame {frame}: {zoomed}, {turned} after {last:?}"
            );
            last = (zoomed, turned);
            before = pose;
            if at_rest {
                rested_at = Some(pose);
                break;
            }
        }
        let rested = rested_at.expect("the globe never stops");
        assert_eq!(rested, go_on(&mut map, &release, Duration::from_secs(60)).0);
    }
}

#[test]
fn a_turn_that_ends_near_north_ends_with_north_up() {
    // Far north and far out the middle crosses many meridians while the map zooms.
    for (latitude, zoom, levels) in [(40.7, 9.0, 4.0), (65.0, 3.0, 9.0), (65.0, 4.0, -9.0)] {
        let (_rt, mut map) = test_globe_map(latitude, -74.0, zoom);
        let start = orbit_globe_impl(&mut map, 354.0, 20.0, STEEPEST).expect("tilt");
        let release = MaplibreVisionOSPinchRelease {
            bearing_snap_deg: 7.0,
            ..release(start, levels, 0.0)
        };
        let off_north = |pose: MaplibreVisionOSGlobePose| {
            let bearing = pose.bearing_deg.rem_euclid(360.0);
            bearing.min(360.0 - bearing)
        };
        let mut last = off_north(start);
        for frame in 1..=200u32 {
            let elapsed = Duration::from_secs_f64(f64::from(frame) / 120.0);
            let (pose, at_rest) = go_on(&mut map, &release, elapsed);
            let off = off_north(pose);
            assert!(
                (off - last).abs() < 0.6,
                "jumped from {last} to {off} off north"
            );
            last = off;
            if at_rest {
                break;
            }
        }
        assert!(last < 1e-6, "{latitude}, {zoom}: ended at {last}");
        let (rested, _) = go_on(&mut map, &release, Duration::from_secs(60));
        assert!((rested.pitch_deg - 20.0).abs() < 1e-6);
        assert!((rested.equatorial_zoom - start.equatorial_zoom).abs() > 0.4);
    }
}

#[test]
fn a_locked_globe_only_zooms_and_the_limits_hold() {
    for (zoom, limits, pitch) in [(12.0, (0.5, 9.5), 0.0), (-40.0, (6.0, 18.0), 50.0)] {
        let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
        let start = orbit_globe_impl(&mut map, 0.0, pitch, STEEPEST).expect("tilt");
        let locked = MaplibreVisionOSPinchRelease {
            north_locked: true,
            bearing_snap_deg: 7.0,
            min_eq_zoom: limits.0,
            max_eq_zoom: limits.1,
            max_pitch_deg: 30.0,
            ..release(start, zoom, 400.0)
        };
        for step in 1..=20 {
            let (pose, _) = go_on(&mut map, &locked, millis(step * 50));
            assert!(pose.bearing_deg.abs() < 1e-6, "turned {}", pose.bearing_deg);
            assert!(pose.pitch_deg <= 30.0 + 1e-6, "leans {}", pose.pitch_deg);
            assert!(
                pose.equatorial_zoom > limits.0 - 1e-6 && pose.equatorial_zoom < limits.1 + 1e-6,
                "zoomed to {}",
                pose.equatorial_zoom
            );
        }
    }
}

#[test]
fn fingers_that_rested_leave_the_globe_where_it_is() {
    let (_rt, mut map) = test_globe_map(40.7, -74.0, 9.0);
    let start = export_pose(map.view_state()).expect("pose");
    for (zoom, turn) in [(0.0, 0.0), (f64::NAN, f64::INFINITY)] {
        let (pose, at_rest) = go_on(&mut map, &release(start, zoom, turn), millis(16));
        assert!(at_rest);
        assert!(pose.exact_eq(&start), "{zoom}, {turn}: {pose:?}");
    }
}
