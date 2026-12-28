use std::time::Duration;

use cgmath::{InnerSpace, Vector2};

use super::{BearingDeceleration, PanDeceleration, ZoomDeceleration};

fn millis(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn a_pan_leaves_the_finger_at_the_speed_it_was_released() {
    let pan = PanDeceleration::new(Vector2::new(600.0, -800.0));
    let first = pan.offset(Duration::from_micros(100));
    let speed = first / 0.0001;
    assert!((speed - Vector2::new(600.0, -800.0)).magnitude() < 1.0);
}

#[test]
fn the_speed_halves_every_half_life() {
    let pan = PanDeceleration::new(Vector2::new(1000.0, 0.0));
    let half_life = PanDeceleration::HALF_LIFE;
    let first = pan.offset(half_life).x;
    let second = pan.offset(half_life * 2).x - first;
    let third = pan.offset(half_life * 3).x - first - second;
    assert!((second / first - 0.5).abs() < 1e-9, "{second} {first}");
    assert!((third / second - 0.5).abs() < 1e-9, "{third} {second}");
}

#[test]
fn a_pan_comes_to_rest_where_it_said_it_would() {
    let pan = PanDeceleration::new(Vector2::new(700.0, 0.0));
    assert!(!pan.at_rest(Duration::ZERO));
    let end = (0..5000)
        .map(millis)
        .find(|elapsed| pan.at_rest(*elapsed))
        .expect("the pan never stops");
    assert!((pan.reach() - pan.offset(end)).magnitude() < 0.5);
    assert!(end < millis(1200), "still coasting after {end:?}");
}

#[test]
fn a_finger_that_stopped_leaves_the_map_where_it_is() {
    for velocity in [
        Vector2::new(0.0, 0.0),
        Vector2::new(f64::NAN, 0.0),
        Vector2::new(0.0, f64::INFINITY),
    ] {
        let pan = PanDeceleration::new(velocity);
        assert!(pan.at_rest(Duration::ZERO), "{velocity:?}");
        assert_eq!(pan.offset(millis(100)), Vector2::new(0.0, 0.0));
    }
}

#[test]
fn a_half_life_of_zero_stops_at_once() {
    let pan = PanDeceleration::with_half_life(Vector2::new(900.0, 0.0), Duration::ZERO);
    assert!(pan.at_rest(Duration::ZERO));
    assert_eq!(pan.offset(millis(16)), Vector2::new(0.0, 0.0));
}

#[test]
fn a_pinch_leaves_the_fingers_at_the_speed_it_was_released() {
    for velocity in [3.6, -14.0] {
        let zoom = ZoomDeceleration::new(velocity);
        let speed = zoom.offset(Duration::from_micros(10)) / 0.000_01;
        assert!((speed / velocity - 1.0).abs() < 0.001, "{speed}");
    }
}

/// Apple's Maps on an iPad after fingers moved apart or together at an even speed: the zoom
/// levels a second at the end of it, and how many levels the map went on, from pictures of the
/// map at rest.
#[test]
fn a_pinch_goes_on_as_far_as_in_apple_maps() {
    for (velocity, went_on) in [
        (2.65, 0.40),
        (3.61, 0.56),
        (4.24, 0.62),
        (5.30, 0.74),
        (7.07, 0.93),
        (-10.6, -0.56),
        (-14.1, -0.76),
        (-21.2, -1.46),
        (-25.5, -2.05),
    ] {
        let reach = ZoomDeceleration::new(velocity).reach();
        assert!((reach - went_on).abs() < 0.06, "{velocity}: {reach}");
    }
}

/// The same for fingers that turned by 49 degrees: degrees a second, and how far the map turned
/// on after them.
#[test]
fn a_turn_goes_on_as_far_as_in_apple_maps() {
    for (velocity, went_on) in [(193.0, 37.7), (270.0, 52.0), (540.0, 109.7)] {
        let reach = BearingDeceleration::new(velocity).reach();
        assert!((reach / went_on - 1.0).abs() < 0.05, "{velocity}: {reach}");
    }
}

#[test]
fn the_fastest_pinch_leaves_a_map_to_look_at() {
    for velocity in [-30.0, -100.0, -1e6] {
        let reach = ZoomDeceleration::new(velocity).reach();
        assert!((reach - 0.2_f64.log2()).abs() < 1e-9, "{velocity}: {reach}");
    }
}

#[test]
fn a_zoom_and_a_turn_come_to_rest_where_they_said_they_would() {
    for velocity in [5.0, -14.0, 300.0, -300.0] {
        let zoom = ZoomDeceleration::new(velocity);
        let turn = BearingDeceleration::new(velocity);
        assert!(!zoom.at_rest(Duration::ZERO) && !turn.at_rest(Duration::ZERO));
        let mut before = (0.0, 0.0);
        for step in 1..=250 {
            let now = (zoom.offset(millis(step * 8)), turn.offset(millis(step * 8)));
            assert!(
                now.0.abs() >= before.0 && now.1.abs() >= before.1,
                "went back at {step}"
            );
            before = (now.0.abs(), now.1.abs());
        }
        assert!(zoom.at_rest(millis(2000)) && turn.at_rest(millis(2000)));
        assert!((zoom.reach() - zoom.offset(millis(2000))).abs() < 0.001);
        assert!((turn.reach() - turn.offset(millis(2000))).abs() < 0.04);
    }
}

#[test]
fn fingers_that_stopped_neither_zoom_nor_turn_the_map() {
    for velocity in [0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let zoom = ZoomDeceleration::new(velocity);
        let turn = BearingDeceleration::new(velocity);
        assert!(zoom.at_rest(Duration::ZERO) && turn.at_rest(Duration::ZERO));
        assert_eq!(zoom.offset(millis(100)), 0.0);
        assert_eq!(turn.offset(millis(100)), 0.0);
    }
}

#[test]
fn a_turn_that_would_rest_near_north_ends_there() {
    let turned = |bearing: f64, velocity: f64| {
        let turn = BearingDeceleration::new(velocity).snapping_to_north(bearing, 7.0);
        (bearing + turn.reach()).rem_euclid(360.0)
    };
    // At rest, and on the way, from either side.
    for (bearing, velocity) in [(5.0, 0.0), (355.0, 0.0), (330.0, 120.0), (40.0, -200.0)] {
        let rest = turned(bearing, velocity);
        assert!(rest.min(360.0 - rest) < 1e-9, "{bearing}: rests at {rest}");
    }
    // A flick through north leaves it behind.
    let flicked = BearingDeceleration::new(200.0).reach() - 5.0;
    assert!(flicked > 7.0 && (turned(355.0, 200.0) - flicked).abs() < 1e-9);
    assert!((turned(9.0, 0.0) - 9.0).abs() < 1e-9);
    let free = BearingDeceleration::new(0.0).snapping_to_north(5.0, 0.0);
    assert_eq!(free.reach(), 0.0);
}
