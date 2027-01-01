use cgmath::{InnerSpace, Vector3};

use super::{
    resolved::{fallback_sun_dir, shadow_elevation_fade_for_z},
    ResolvedFrameLighting, SceneLighting,
};
use crate::{
    coords::{LatLon, WorldCoords, Zoom},
    render::view_state::ViewState,
    style::{light::LightSpecification, Style},
    tcs::world::World,
    window::PhysicalSize,
};

fn test_view_at(lat: f64, lon: f64, zoom: f64, bearing_deg: f64) -> ViewState {
    let size = PhysicalSize::new(256, 256).expect("size");
    let center = WorldCoords::from_lat_lon(LatLon::new(lat, lon), Zoom::new(zoom));
    let mut view = ViewState::new(
        size,
        center,
        Zoom::new(zoom),
        cgmath::Deg(0.0),
        cgmath::Deg(36.87),
    );
    view.camera_mut()
        .set_bearing(cgmath::Rad(bearing_deg.to_radians()));
    view
}

fn assert_vec3_close(actual: [f32; 3], expected: [f32; 3], eps: f32) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "component {i}: actual={actual:?} expected={expected:?} (eps={eps})"
        );
    }
}

#[test]
fn test_scene_lighting_defaults() {
    let lighting = SceneLighting::default();
    assert_eq!(lighting.sun_direction, None);
    assert_eq!(lighting.daylight_uniform(), [0.0; 4]);
    assert_eq!(lighting.sun_visible(), 1.0);
    assert!(!lighting.atmosphere);
}

#[test]
fn test_scene_lighting_with_sun() {
    let lighting = SceneLighting {
        sun_direction: Some(Vector3::new(1.0, 0.0, 0.0)),
        twilight: [0.0, 0.0, 0.15, 0.5],
        ..Default::default()
    };
    assert_eq!(lighting.daylight_uniform(), [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(lighting.sun_visible(), 0.5);
}

#[test]
fn default_style_light_preserves_exact_extrusion_and_terrain_defaults() {
    let style = Style::default();
    let view = test_view_at(0.0, 0.0, 15.0, 30.0);
    let resolved = ResolvedFrameLighting::resolve(None, &style, &view);

    let expected_ext = LightSpecification::default()
        .extrusion_light(15.0, 30.0_f64.to_radians())
        .expect("default extrusion light");
    assert_eq!(resolved.globe_sun_dir, None);
    assert_eq!(resolved.extrusion_light(), expected_ext);
    assert_eq!(resolved.light_color, expected_ext.color);
    assert_eq!(resolved.light_intensity, expected_ext.intensity);
    assert_vec3_close(resolved.terrain_sun_dir, fallback_sun_dir(), 1e-6);

    let exp_len = (expected_ext.position[0].powi(2)
        + expected_ext.position[1].powi(2)
        + expected_ext.position[2].powi(2))
    .sqrt();
    let expected_unit = expected_ext.position.map(|v| v / exp_len);
    assert_vec3_close(resolved.local_sun_dir, expected_unit, 1e-5);
    assert!((resolved.shadow_elevation_fade - 1.0).abs() < 1e-6);
    assert!(!resolved.shadows_suppressed_by_sun);
}

#[test]
fn custom_style_light_drives_local_and_terrain_sun_without_host_override() {
    let mut style = Style::default();
    style.light = Some(
        serde_json::from_value(serde_json::json!({
            "anchor": "map",
            "position": [1.5, 270.0, 72.0],
            "color": "#ffeedd",
            "intensity": 0.7
        }))
        .expect("custom light"),
    );
    let view = test_view_at(0.0, 0.0, 15.0, 0.0);
    let resolved = ResolvedFrameLighting::resolve(None, &style, &view);

    assert_eq!(resolved.globe_sun_dir, None);
    assert_eq!(resolved.terrain_sun_dir, resolved.local_sun_dir);
    let expected = style
        .light
        .as_ref()
        .expect("light")
        .extrusion_light(15.0, 0.0)
        .expect("eval");
    assert_eq!(resolved.extrusion_light(), expected);
    assert!(resolved.local_sun_dir[0] > 0.9, "east light should have +x");
    assert!((resolved.shadow_elevation_fade - 1.0).abs() < 1e-6);
}

#[test]
fn host_scene_lighting_takes_priority_and_converts_globe_to_local_axes() {
    let mut style = Style::default();
    style.light = Some(
        serde_json::from_value(serde_json::json!({
            "anchor": "map",
            "position": [1.5, 90.0, 30.0]
        }))
        .expect("west style light"),
    );
    let view = test_view_at(0.0, 0.0, 15.0, 0.0);
    // At 0N 0E: globe +x is East, -y is South, +z is Up.
    let elev = 30.0_f64.to_radians();
    let east_sun_globe = Vector3::new(elev.cos(), 0.0, elev.sin());
    let scene = SceneLighting {
        sun_direction: Some(east_sun_globe),
        ..Default::default()
    };

    let resolved = ResolvedFrameLighting::resolve(Some(&scene), &style, &view);
    assert!(resolved.globe_sun_dir.is_some());
    assert_vec3_close(
        resolved.local_sun_dir,
        [elev.cos() as f32, 0.0, elev.sin() as f32],
        1e-4,
    );
    assert_eq!(resolved.terrain_sun_dir, resolved.local_sun_dir);
    assert_vec3_close(resolved.mesh_light().position, resolved.local_sun_dir, 1e-5);
    assert_vec3_close(
        resolved.extrusion_light().position,
        [
            -resolved.local_sun_dir[0],
            -resolved.local_sun_dir[1],
            resolved.local_sun_dir[2],
        ],
        1e-5,
    );
}

#[test]
fn shadow_elevation_fade_is_smooth_across_twilight_and_zero_at_night() {
    let fade_neg5 = shadow_elevation_fade_for_z((-5.0_f32).to_radians().sin());
    let fade_0 = shadow_elevation_fade_for_z(0.0);
    let fade_below_old = shadow_elevation_fade_for_z(0.049);
    let fade_above_old = shadow_elevation_fade_for_z(0.051);
    let fade_4 = shadow_elevation_fade_for_z(4.0_f32.to_radians().sin());
    let fade_8 = shadow_elevation_fade_for_z(8.0_f32.to_radians().sin());
    let fade_15 = shadow_elevation_fade_for_z(15.0_f32.to_radians().sin());

    assert_eq!(fade_neg5, 0.0);
    assert_eq!(fade_0, 0.0);
    assert!(fade_below_old > 0.2 && fade_below_old < 0.4);
    assert!(
        (fade_above_old - fade_below_old).abs() < 0.03,
        "must not jump across dz==0.05: {fade_below_old} -> {fade_above_old}"
    );
    assert!(
        (fade_4 - 0.5).abs() < 0.01,
        "4 deg should be midpoint: {fade_4}"
    );
    assert_eq!(fade_8, 1.0);
    assert_eq!(fade_15, 1.0);
    assert!(fade_0 < fade_below_old && fade_below_old < fade_4 && fade_4 < fade_8);
}

#[test]
fn night_sun_suppresses_shadows_and_zeros_effective_strength() {
    let style = Style::default();
    let view = test_view_at(0.0, 0.0, 15.0, 0.0);
    let elev = (-5.0_f64).to_radians();
    let night_sun = Vector3::new(elev.cos(), 0.0, elev.sin());
    let scene = SceneLighting {
        sun_direction: Some(night_sun),
        ..Default::default()
    };

    let resolved = ResolvedFrameLighting::resolve(Some(&scene), &style, &view);
    assert!(resolved.local_sun_dir[2] < 0.0);
    assert_eq!(resolved.shadow_elevation_fade, 0.0);
    assert!(resolved.shadows_suppressed_by_sun);
    assert_eq!(resolved.effective_shadow_strength(0.75), 0.0);
    assert_eq!(resolved.extrusion_light().position, [0.0, 0.0, 0.0]);
    assert_eq!(resolved.mesh_light().position, [0.0, 0.0, 0.0]);
}

#[test]
fn diffuse_and_shadow_directions_track_moving_celestial_sun() {
    let style = Style::default();
    let view = test_view_at(37.7749, -122.4194, 15.0, 0.0);
    let mut world = World::default();

    let sun_a = Vector3::new(0.6, 0.5, 0.624).normalize();
    let sun_b = Vector3::new(-0.5, 0.4, 0.768).normalize();

    world.resources.insert(SceneLighting {
        sun_direction: Some(sun_a),
        ..Default::default()
    });
    let res_a = ResolvedFrameLighting::from_world_or_resolve(&world, &style, &view);

    world.resources.insert(SceneLighting {
        sun_direction: Some(sun_b),
        ..Default::default()
    });
    let res_b = ResolvedFrameLighting::from_world_or_resolve(&world, &style, &view);

    assert_ne!(res_a.local_sun_dir, res_b.local_sun_dir);
    for res in [res_a, res_b] {
        if !res.shadows_suppressed_by_sun {
            let mesh_pos = res.mesh_light().position;
            let dot_mesh = res.local_sun_dir[0] * mesh_pos[0]
                + res.local_sun_dir[1] * mesh_pos[1]
                + res.local_sun_dir[2] * mesh_pos[2];
            assert!(
                dot_mesh > 0.0,
                "mesh diffuse and shadow directions must align"
            );
            let ext_pos = res.extrusion_light().position;
            let expected_ext = [
                -res.local_sun_dir[0] * res.shadow_elevation_fade,
                -res.local_sun_dir[1] * res.shadow_elevation_fade,
                res.local_sun_dir[2] * res.shadow_elevation_fade,
            ];
            assert_vec3_close(ext_pos, expected_ext, 1e-5);
        }
    }
}
