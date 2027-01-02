//! A frame of view slots leaves the camera of the map's own view, and a move it is on, alone,
//! and that move leaves the slots alone.

use super::*;
use crate::{
    context::{FlightId, FlightOutcome},
    headless::HeadlessPlugin,
    map::TerrainPlugin,
    render::{
        camera::EyeFrustum,
        view_state::{
            CameraOptions, ExternalAnchor, ExternalView, FlightCurve, FlyOptions, SymbolUp,
        },
        xr::PrefetchView,
    },
    terrain::DefaultDemTransferables,
};

pub(super) async fn plain_map() -> HeadlessMap {
    let style = serde_json::json!({"version": 8, "zoom": 2, "sources": {}, "layers": [
        {"id": "ground", "type": "background", "paint": {"background-color": "#334455"}}]});
    map_with(style, Vec::new()).await
}

/// An eye of the host, `altitude_meters` above a place away from the map's own center.
pub(super) fn eye(altitude_meters: f64) -> ExternalView {
    ExternalView {
        anchor: ExternalAnchor {
            position: LatLon::new(0.5, 0.5),
            altitude_meters,
        },
        view: cgmath::SquareMatrix::identity(),
        frustum: EyeFrustum::symmetric(cgmath::Rad(0.7), 1.0, 1.0, 350_000.0),
        symbol_up: SymbolUp::Ground,
    }
}

pub(super) fn through(slot: ViewSlotId, eye: ExternalView) -> ViewSlotEntry {
    ViewSlotEntry {
        view: SlotView::External(eye),
        ..chart(slot, 0.0)
    }
}

/// Sends the own camera on a move of a second to a place no slot of these tests looks at.
fn take_off(map: &mut HeadlessMap) -> FlightId {
    map.fly_to(
        CameraOptions {
            center: Some(LatLon::new(40.0, 60.0)),
            zoom: Some(4.0),
            ..Default::default()
        },
        FlightCurve::Fly(FlyOptions {
            duration: Some(Duration::from_secs(1)),
            ..Default::default()
        }),
    )
}

/// The camera the map's own view draws its next frame with.
fn own_camera(map: &mut HeadlessMap) -> [[f64; 4]; 4] {
    map.run_frame().expect("own frame");
    map.view_state().view_projection().0.into()
}

#[test]
fn the_own_camera_stays_after_a_slot_drew_through_an_eye() {
    crate::headless::map::test_async::run_async(async {
        let mut map = plain_map().await;
        let before = own_camera(&mut map);
        let slot = slot(&mut map, 64);
        let view = through(slot, eye(9_000.0));

        draw(&mut map, 0, &[view]).expect("slot frame");
        let after_a_frame = own_camera(&mut map);
        fail(&mut map, 1, view);
        let after_a_failure = own_camera(&mut map);

        assert_eq!([after_a_frame, after_a_failure], [before; 2]);
        assert!(!map.view_state().has_external_view());
    })
}

#[test]
fn the_own_eye_stays_after_slots_drew_with_a_camera_or_another_eye() {
    crate::headless::map::test_async::run_async(async {
        let mut map = plain_map().await;
        map.frame_input_mut().view = Some(eye(4_000.0));
        let before = own_camera(&mut map);
        let slot = slot(&mut map, 64);

        let others = [chart(slot, 3.0), through(slot, eye(9_000.0))];
        let after = others.map(|view| {
            draw(&mut map, 0, &[view]).expect("slot frame");
            let after_a_frame = own_camera(&mut map);
            fail(&mut map, 1, view);
            [after_a_frame, own_camera(&mut map)]
        });

        assert_eq!(after, [[before; 2]; 2]);
        assert!(map.view_state().has_external_view());
    })
}

#[test]
fn a_move_of_the_own_camera_goes_on_after_frames_of_slots() {
    crate::headless::map::test_async::run_async(async {
        let mut map = plain_map().await;
        map.run_frame().expect("own frame");
        let slot = slot(&mut map, 64);
        let view = chart(slot, 5.0);
        for frame in 0..4 {
            draw(&mut map, frame, &[view]).expect("slot frame");
        }
        assert!(!map.needs_redraw(), "nothing moves");

        let flight = take_off(&mut map);
        for frame in 4..8 {
            draw(&mut map, frame, &[view]).expect("slot frame");
            assert!(map.needs_redraw(), "the own camera is on its way");
        }
        fail(&mut map, 8, view);
        assert!(map.needs_redraw(), "the own camera is on its way");
        assert_eq!(map.context().flight_outcome(flight), FlightOutcome::Flying);

        let mut frames = 0;
        while map.needs_redraw() && frames < 200 {
            map.frame_input_mut().advance(Duration::from_millis(16));
            map.run_frame().expect("own frame");
            frames += 1;
        }
        assert_eq!(map.context().flight_outcome(flight), FlightOutcome::Arrived);
        assert!((map.view_state().zoom().value() - 4.0).abs() < 1e-9);
        assert!((60..200).contains(&frames), "{frames} frames for a second");
    })
}

/// The tiles `slot` asked for in its last frame.
fn wanted(map: &HeadlessMap, slot: ViewSlotId) -> FxHashSet<WorldTileCoords> {
    let registry = map.world().resources.get::<MultiViewRegistry>();
    registry.expect("slots").slots[&slot]
        .last_wanted_vector
        .clone()
}

#[test]
fn a_slot_asks_for_no_tiles_ahead_of_the_own_camera() {
    crate::headless::map::test_async::run_async(async {
        let mut map = plain_map().await;
        let slot = slot(&mut map, 64);
        let view = chart(slot, 5.0);
        draw(&mut map, 0, &[view]).expect("slot frame");
        let before = wanted(&map, slot);

        take_off(&mut map);
        map.run_frame().expect("own frame");
        draw(&mut map, 1, &[view]).expect("slot frame");

        assert_eq!(wanted(&map, slot), before);
        let ahead = map.world().resources.get::<PrefetchView>();
        assert!(
            ahead.is_some_and(|ahead| ahead.view_state.is_some()),
            "the own view still asks for the tiles ahead of it"
        );
    })
}

/// A map over terrain that has no ground loaded yet.
async fn terrain_map() -> HeadlessMap {
    let style = serde_json::json!({"version": 8, "zoom": 2, "terrain": {"source": "dem"},
        "sources": {"dem": {"type": "raster-dem", "tiles": ["offline://dem"],
            "tileSize": 256, "maxzoom": 14, "encoding": "terrarium"}},
        "layers": []});
    map_with(
        style,
        vec![
            Box::new(TerrainPlugin::<DefaultDemTransferables>::default()),
            Box::new(HeadlessPlugin::new(false)),
        ],
    )
    .await
}

/// The camera `slot` drew last.
fn drawn_camera(map: &HeadlessMap, slot: ViewSlotId) -> [f64; 24] {
    let registry = map.world().resources.get::<MultiViewRegistry>();
    registry.expect("slots").slots[&slot].swap.cameras[0]
}

#[test]
fn a_slot_stands_on_its_ground_while_the_own_camera_moves() {
    crate::headless::map::test_async::run_async(async {
        let mut map = terrain_map().await;
        let slot = slot(&mut map, 64);
        let view = chart(slot, 10.0);
        draw(&mut map, 0, &[view]).expect("slot frame");
        let at_sea_level = drawn_camera(&map, slot);

        // Terrarium: 2000 m everywhere.
        let ground = image::RgbaImage::from_pixel(256, 256, image::Rgba([135, 208, 0, 255]));
        map.load_dem_tiles(vec![((0, 0, 0.into()).into(), ground)])
            .expect("ground");
        draw(&mut map, 1, &[view]).expect("slot frame");
        let on_the_ground = drawn_camera(&map, slot);
        assert_ne!(on_the_ground, at_sea_level);

        take_off(&mut map);
        map.run_frame().expect("own frame");
        draw(&mut map, 2, &[view]).expect("slot frame");
        assert_eq!(drawn_camera(&map, slot), on_the_ground);
    })
}
