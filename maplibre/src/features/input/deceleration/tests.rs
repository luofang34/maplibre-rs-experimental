use std::time::Duration;

use cgmath::{InnerSpace, Vector2};

use super::PanDeceleration;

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
