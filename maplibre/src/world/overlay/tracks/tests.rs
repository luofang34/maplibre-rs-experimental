#![allow(clippy::unwrap_used, clippy::expect_used)]

use cgmath::Deg;

use super::*;
use crate::{
    background::BackgroundPlugin,
    coords::LatLon,
    headless::{create_headless_renderer_with_settings, map::HeadlessMap, HeadlessPlugin},
    map::RenderPlugin,
    overlay::OverlayPlugin,
    render::{
        settings::{Msaa, RendererSettings},
        view_state::{CameraOptions, NavigationMode, ViewState},
    },
    style::Style,
    tcs::world::World,
    window::PhysicalSize,
};

fn globe_style() -> Style {
    serde_json::from_value(serde_json::json!({
        "version": 8,
        "projection": { "type": "vertical-perspective" },
        "sources": {},
        "layers": [{
            "id": "bg",
            "type": "background",
            "paint": { "background-color": "#05070b" }
        }]
    }))
    .expect("style")
}

fn globe_view(center: LatLon, zoom: f64, pitch_deg: f64, size: (u32, u32)) -> ViewState {
    let z = crate::coords::Zoom::new(zoom);
    let mut vs = ViewState::new(
        PhysicalSize::new(size.0, size.1).expect("viewport"),
        crate::coords::WorldCoords::from_lat_lon(center, z),
        z,
        Deg(pitch_deg),
        cgmath::Rad(0.6435011087932844),
    );
    vs.set_navigation_mode(
        NavigationMode::FreeGlobe,
        &crate::projection::ProjectionType::VerticalPerspective,
    )
    .expect("free globe");
    vs.jump_to(CameraOptions {
        center: Some(center),
        zoom: Some(zoom),
        pitch: Some(Deg(pitch_deg)),
        ..CameraOptions::default()
    })
    .expect("jump_to");
    vs
}

#[test]
fn polar_orbit_and_antimeridian_produce_continuous_finite_mesh() {
    let style = globe_style();
    let world = World::default();
    let view = globe_view(LatLon::new(89.5, 179.0), 1.5, 0.0, (512, 512));

    let mut tracks = HostTracks::default();
    tracks.set(TrackScene {
        polylines: vec![
            TrackPolyline {
                id: 1,
                points: vec![[80.0, 175.0, 0.0], [90.0, 0.0, 0.0], [80.0, -5.0, 0.0]],
                altitude_mode: AltitudeMode::ClampToDatum,
                interpolation: PathInterpolation::Geodesic,
                color: [0.0, 1.0, 1.0, 1.0],
                casing_color: [0.0, 0.0, 0.0, 0.9],
                width_px: 3.0,
                casing_width_px: 5.5,
                dash_px: [0.0, 0.0],
                dash_phase_px: 0.0,
                z_order: 10,
            },
            TrackPolyline {
                id: 2,
                points: vec![[75.0, 175.0, 0.0], [75.0, -175.0, 0.0]],
                altitude_mode: AltitudeMode::ClampToDatum,
                interpolation: PathInterpolation::Geodesic,
                color: [1.0, 0.25, 1.0, 1.0],
                casing_color: [0.0; 4],
                width_px: 2.5,
                casing_width_px: 0.0,
                dash_px: [6.0, 4.0],
                dash_phase_px: 0.0,
                z_order: 20,
            },
        ],
        markers: vec![TrackMarker {
            id: 3,
            position: [90.0, 0.0, 0.0],
            altitude_mode: AltitudeMode::ClampToDatum,
            radius_px: 6.0,
            fill_color: [1.0, 0.25, 1.0, 1.0],
            stroke_color: [1.0, 1.0, 1.0, 1.0],
            stroke_width_px: 2.0,
            outer_ring_radius_px: 10.0,
            z_order: 40,
        }],
    });

    let mesh = collect_track_mesh(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );
    assert!(!mesh.is_empty());
    assert!(mesh.vertices.iter().all(|v| {
        v.position[0].is_finite()
            && v.position[1].is_finite()
            && v.depth.is_finite()
            && (0.0..=1.0).contains(&v.depth)
    }));
}

#[test]
fn leo_orbital_track_remains_visible_past_horizon_until_occluded_by_limb() {
    let style = globe_style();
    let world = World::default();
    let view = globe_view(LatLon::new(0.0, 0.0), 1.5, 0.0, (512, 512));

    let mut tracks = HostTracks::default();
    // Quarter-orbit past the surface horizon at 800 km altitude: the subsatellite surface at 88 deg
    // is behind the limb from nadir, while 800 km altitude still clears the Earth sphere!
    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 1,
            points: vec![[0.0, 0.0, 800_000.0], [0.0, 92.0, 800_000.0]],
            altitude_mode: AltitudeMode::AbsoluteMeters,
            interpolation: PathInterpolation::Geodesic,
            color: [0.2, 0.9, 1.0, 1.0],
            casing_color: [0.0; 4],
            width_px: 3.0,
            casing_width_px: 0.0,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 1,
        }],
        markers: vec![],
    });
    let elevated = collect_track_mesh(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );

    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 2,
            points: vec![[0.0, 0.0, 0.0], [0.0, 92.0, 0.0]],
            altitude_mode: AltitudeMode::ClampToDatum,
            interpolation: PathInterpolation::Geodesic,
            color: [0.2, 0.9, 1.0, 1.0],
            casing_color: [0.0; 4],
            width_px: 3.0,
            casing_width_px: 0.0,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 1,
        }],
        markers: vec![],
    });
    let surface = collect_track_mesh(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );

    let max_x = |m: &crate::overlay::OverlayMesh| {
        m.vertices
            .iter()
            .map(|v| v.position[0])
            .fold(0.0_f32, f32::max)
    };
    assert!(
        max_x(&elevated) > max_x(&surface) + 2.0,
        "elevated LEO arc ({}) should extend visibly past surface horizon ({})",
        max_x(&elevated),
        max_x(&surface)
    );
}

#[test]
fn set_tracks_does_not_bump_style_revision_and_renders_gpu_pixels() {
    let size = 64_u32;
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer_with_settings(
            size,
            size,
            None,
            RendererSettings {
                msaa: Msaa { samples: 1 },
                ..Default::default()
            },
        ))
        .expect("renderer");
    let mut map = HeadlessMap::new(
        globe_style(),
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(OverlayPlugin),
            Box::new(HeadlessPlugin::new(false)),
        ],
    )
    .expect("map");
    map.set_navigation_mode(NavigationMode::FreeGlobe)
        .expect("free globe");
    map.jump_to(CameraOptions {
        center: Some(LatLon::new(40.0, -75.0)),
        zoom: Some(5.0),
        pitch: Some(Deg(0.0)),
        ..CameraOptions::default()
    })
    .expect("jump_to");
    let rev_before = map.style_revision();
    let scene = TrackScene {
        polylines: vec![TrackPolyline {
            id: 1,
            points: vec![[39.0, -76.0, 0.0], [41.0, -74.0, 0.0]],
            altitude_mode: AltitudeMode::ClampToDatum,
            interpolation: PathInterpolation::Geodesic,
            color: [0.0, 1.0, 1.0, 1.0],
            casing_color: [0.0, 0.0, 0.0, 1.0],
            width_px: 4.0,
            casing_width_px: 7.0,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 10,
        }],
        markers: vec![TrackMarker {
            id: 2,
            position: [40.0, -75.0, 0.0],
            altitude_mode: AltitudeMode::ClampToDatum,
            radius_px: 6.0,
            fill_color: [1.0, 0.25, 1.0, 1.0],
            stroke_color: [1.0, 1.0, 1.0, 1.0],
            stroke_width_px: 2.0,
            outer_ring_radius_px: 0.0,
            z_order: 20,
        }],
    };
    map.set_tracks(scene.clone());
    assert_eq!(map.style_revision(), rev_before);

    // Repeating identical scene is a no-op that does not mark dirty.
    map.run_frame().expect("frame");
    assert!(!map.needs_redraw());
    map.set_tracks(scene);
    assert!(!map.needs_redraw());

    let tex = map.head_texture().expect("head texture");
    let row = (size * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = map.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("tracks readback"),
        size: u64::from(row * size),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = map.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        tex.size(),
    );
    map.queue().submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("read"));
    map.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let bytes = buffer.slice(..).get_mapped_range().expect("range").to_vec();
    buffer.unmap();

    let center_at = (size / 2 * row + (size / 2) * 4) as usize;
    let center_px = [bytes[center_at], bytes[center_at + 1], bytes[center_at + 2]];
    // Magenta marker at center should overwrite dark background!
    assert!(
        center_px[0] > 180 && center_px[2] > 180,
        "expected magenta center marker pixel, got {center_px:?}"
    );
}
