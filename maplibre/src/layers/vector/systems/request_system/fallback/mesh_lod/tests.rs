use std::time::Duration;

use super::*;
use crate::{
    coords::{LatLon, WorldCoords, Zoom},
    render::frame_input::FrameInput,
    window::PhysicalSize,
};

fn view_at(lng: f64, z: f64) -> Option<ViewState> {
    let zoom = Zoom::new(z);
    let pos = WorldCoords::from_lat_lon(LatLon::new(35.68, lng), zoom);
    Some(ViewState::new(
        PhysicalSize::new(800, 600)?,
        pos,
        zoom,
        cgmath::Deg(45.0),
        cgmath::Deg(0.0),
    ))
}

fn plan(w: &mut World, s: &Style, v: &ViewState, ms: u64, lv: u8) -> TileVec {
    w.resources.get_or_init_mut::<FrameInput>().timestamp = Duration::from_millis(ms);
    let _ = velocity::record_motion_step(w, v);
    plan_mesh_velocity_prefetch_for_platform(s, v, w, &[], (lv, Some(15), None), (false, 0))
}

fn has_z(tiles: &[WorldTileCoords], z: u8) -> bool {
    tiles.iter().any(|t| u8::from(t.z) == z)
}

#[test]
fn cruise_dive_climb_reversal_and_memory_tight() {
    let json = concat!(
        r#"{"version":8,"sources":{"v":{"type":"vector","#,
        r#""tiles":["https://example.invalid/{z}/{x}/{y}.pbf"],"maxzoom":15},"#,
        r#""d":{"type":"raster-dem","tiles":["https://example.invalid/{z}/{x}/{y}.png"]}},"#,
        r#""terrain":{"source":"d"},"#,
        r#""layers":[{"id":"m","type":"mesh","source":"v","source-layer":"mesh"}]}"#,
    );
    let s: Option<Style> = serde_json::from_str(json).ok();
    let (c0, c1, d0) = (
        view_at(139.70, 12.0),
        view_at(139.76, 12.0),
        view_at(139.70, 14.0),
    );
    let (dive, climb) = (view_at(139.70, 14.3), view_at(139.70, 13.7));
    let (east, rev) = (view_at(139.72, 14.0), view_at(139.69, 14.0));
    assert!(s.is_some() && c0.is_some() && c1.is_some() && d0.is_some());
    assert!(dive.is_some() && climb.is_some() && east.is_some() && rev.is_some());
    let (Some(s), Some(c0), Some(c1), Some(d0)) = (s, c0, c1, d0) else {
        return;
    };
    let (Some(dive), Some(climb), Some(east), Some(rev)) = (dive, climb, east, rev) else {
        return;
    };

    let mut w = World::default();
    let _ = plan(&mut w, &s, &c0, 100, 12);
    let cruise = plan(&mut w, &s, &c1, 200, 12);
    assert!(has_z(&cruise, 10) && has_z(&cruise, 11) && has_z(&cruise, 12));
    assert_eq!(last_prefetch_tiles(&w), cruise.len());

    let mut dw = World::default();
    let _ = plan(&mut dw, &s, &d0, 0, 14);
    let dive_tiles = plan(&mut dw, &s, &dive, 200, 14);
    assert!(has_z(&dive_tiles, 15) && plan(&mut dw, &s, &climb, 400, 14).is_empty());
    assert_eq!(
        dw.resources
            .get::<PrefetchStats>()
            .map(|st| st.last_cancelled_on_reversal),
        Some(dive_tiles.len())
    );

    let mut cw = World::default();
    let _ = plan(&mut cw, &s, &d0, 0, 14);
    assert!(has_z(&plan(&mut cw, &s, &climb, 200, 14), 13));

    let mut rw = World::default();
    let _ = plan(&mut rw, &s, &d0, 0, 14);
    assert!(!plan(&mut rw, &s, &east, 100, 14).is_empty());
    assert!(plan(&mut rw, &s, &rev, 200, 14).is_empty() && last_prefetch_tiles(&rw) == 0);
    rw.resources.insert(MemoryBudget {
        available_bytes: Some(400 << 20),
    });
    assert!(plan(&mut rw, &s, &rev, 300, 14).is_empty() && should_suppress_prefetch(&rw));
}

#[test]
fn visible_headroom_reserves_half_of_in_flight_budget() {
    assert_eq!(velocity::speculative_prefetch_budget(16, 0, 16, false), 8);
    assert_eq!(velocity::speculative_prefetch_budget(16, 6, 10, false), 2);
    assert_eq!(velocity::speculative_prefetch_budget(16, 8, 8, false), 0);
    assert_eq!(velocity::speculative_prefetch_budget(16, 0, 16, true), 0);
    assert_eq!(velocity::speculative_prefetch_budget(15, 0, 15, false), 7);
}

#[test]
fn speculative_tiles_take_half_of_what_the_memory_left_allows() {
    use crate::{io::tile_backpressure::request_budget, render::memory_budget::LOW_MEMORY_BYTES};

    let mut world = World::default();
    world.resources.insert(MemoryBudget {
        available_bytes: Some(LOW_MEMORY_BYTES - 1),
    });
    let allowed = request_budget(&world);
    let still = velocity::MotionState::default();
    let mut budget = velocity::FrameRequestBudget::new(&world, allowed, still, false);
    let taken = (0..allowed).filter(|_| budget.take(true)).count();
    assert_eq!(taken, allowed / 2, "of {allowed} tiles in flight");
}

#[test]
fn wasm_gates_prefetch_by_mesh_gpu_headroom_and_fast_jump_while_native_keeps_canyon() {
    let flat_json = concat!(
        r#"{"version":8,"sources":{"v":{"type":"vector","#,
        r#""tiles":["https://example.invalid/{z}/{x}/{y}.pbf"],"maxzoom":15}},"#,
        r#""layers":[{"id":"b","type":"fill-extrusion","source":"v","source-layer":"building"}]}"#,
    );
    let mesh_json = concat!(
        r#"{"version":8,"sources":{"v":{"type":"vector","#,
        r#""tiles":["https://example.invalid/{z}/{x}/{y}.pbf"],"maxzoom":15}},"#,
        r#""layers":[{"id":"m","type":"mesh","source":"v","source-layer":"mesh"}]}"#,
    );
    let flat = serde_json::from_str::<Style>(flat_json).ok();
    let mesh = serde_json::from_str::<Style>(mesh_json).ok();
    let (v0, v1, v_jump) = (
        view_at(139.70, 14.0),
        view_at(139.72, 14.0),
        view_at(139.95, 14.0),
    );
    assert!(flat.is_some() && mesh.is_some() && v0.is_some() && v1.is_some() && v_jump.is_some());
    let (Some(flat), Some(mesh), Some(v0), Some(v1), Some(v_jump)) = (flat, mesh, v0, v1, v_jump)
    else {
        return;
    };

    let mut w = World::default();
    w.resources.get_or_init_mut::<FrameInput>().timestamp = Duration::from_millis(0);
    let _ = velocity::record_motion_step(&mut w, &v0);
    w.resources.get_or_init_mut::<FrameInput>().timestamp = Duration::from_millis(100);
    let _ = velocity::record_motion_step(&mut w, &v1);

    let web_flat = plan_mesh_velocity_prefetch_for_platform(
        &flat,
        &v1,
        &mut w,
        &[],
        (14, Some(15), None),
        (true, 0),
    );
    assert!(
        web_flat.is_empty(),
        "non-mesh web styles must not hoard velocity/canyon prefetch"
    );

    let native_flat = plan_mesh_velocity_prefetch_for_platform(
        &flat,
        &v1,
        &mut w,
        &[],
        (14, Some(15), None),
        (false, 0),
    );
    assert!(
        !native_flat.is_empty(),
        "native canyon keeps full velocity prefetch"
    );

    let web_mesh_over_cap = plan_mesh_velocity_prefetch_for_platform(
        &mesh,
        &v1,
        &mut w,
        &[],
        (14, Some(15), None),
        (true, WASM_PREFETCH_GPU_HEADROOM_CAP),
    );
    assert!(web_mesh_over_cap.is_empty() && should_suppress_prefetch(&w));

    let mut jw = World::default();
    jw.resources.get_or_init_mut::<FrameInput>().timestamp = Duration::from_millis(0);
    let _ = velocity::record_motion_step(&mut jw, &v0);
    jw.resources.get_or_init_mut::<FrameInput>().timestamp = Duration::from_millis(100);
    let _ = velocity::record_motion_step(&mut jw, &v_jump);
    let web_fast_jump = plan_mesh_velocity_prefetch_for_platform(
        &mesh,
        &v_jump,
        &mut jw,
        &[],
        (14, Some(15), None),
        (true, 0),
    );
    assert!(
        web_fast_jump.is_empty(),
        "fast jumps on web suppress speculative prefetch"
    );
}
