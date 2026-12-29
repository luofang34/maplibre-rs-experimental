use super::overscaled_zoom_is_current;
use crate::style::Style;

#[test]
fn overscaled_zoom_stays_current_on_zoom_down_unless_filter_or_maxzoom_requires_relayout() {
    let style: Style = serde_json::from_str(
        r#"{
            "version": 8,
            "sources": {},
            "layers": [
                {
                    "id": "building-3d",
                    "type": "fill-extrusion",
                    "source": "openmaptiles",
                    "source-layer": "building",
                    "minzoom": 14,
                    "paint": { "fill-extrusion-opacity": 0.8 }
                },
                {
                    "id": "poi-z15",
                    "type": "symbol",
                    "source": "openmaptiles",
                    "source-layer": "poi",
                    "minzoom": 15,
                    "paint": { "text-opacity": 1.0 }
                }
            ]
        }"#,
    )
    .expect("style parses");

    assert!(overscaled_zoom_is_current(&style, 15, 14));
    assert!(!overscaled_zoom_is_current(&style, 14, 15));

    let with_maxzoom: Style = serde_json::from_str(
        r##"{
            "version": 8,
            "sources": {},
            "layers": [
                {
                    "id": "mid-only",
                    "type": "fill",
                    "source": "openmaptiles",
                    "source-layer": "landuse",
                    "minzoom": 12,
                    "maxzoom": 15,
                    "paint": { "fill-color": "#abcdef" }
                }
            ]
        }"##,
    )
    .expect("style parses");
    assert!(!overscaled_zoom_is_current(&with_maxzoom, 15, 14));

    let with_zoom_filter: Style = serde_json::from_str(
        r##"{
            "version": 8,
            "sources": {},
            "layers": [
                {
                    "id": "filtered",
                    "type": "line",
                    "source": "openmaptiles",
                    "source-layer": "road",
                    "filter": ["all", [">=", ["zoom"], 15]],
                    "paint": { "line-color": "#000000" }
                }
            ]
        }"##,
    )
    .expect("style parses");
    assert!(!overscaled_zoom_is_current(&with_zoom_filter, 15, 14));
}

#[test]
fn rapid_zoom_defers_overscaled_relayout_and_cancellation_restores_previous_zoom() {
    use super::dispatch::should_defer_overscaled_relayout;
    use crate::{
        coords::{LatLon, WorldCoords, WorldTileCoords, Zoom, ZoomLevel},
        render::view_state::ViewState,
        tcs::world::World,
        vector::{
            content::{discard_pending_refresh, LayerReplacements},
            VectorLayerBucketComponent,
        },
        window::PhysicalSize,
    };

    let style: Style = serde_json::from_str(
        r#"{
            "version": 8,
            "sources": {},
            "layers": [{
                "id": "building-3d",
                "type": "fill-extrusion",
                "source": "openmaptiles",
                "source-layer": "building",
                "minzoom": 14,
                "paint": { "fill-extrusion-opacity": 0.8 }
            }]
        }"#,
    )
    .expect("style parses");
    let coords = WorldTileCoords::from((4825, 6156, ZoomLevel::new(14)));
    let mut world = World::default();
    world
        .tiles
        .spawn_mut(coords)
        .expect("tile")
        .insert(VectorLayerBucketComponent {
            done: true,
            failed: false,
            layers: Vec::new(),
            overscaled_zoom: 15,
            uploaded_stamp: None,
        })
        .insert(LayerReplacements {
            previous_overscaled_zoom: Some(15),
            ..LayerReplacements::default()
        });

    let view = |z: f64| {
        let zoom = Zoom::new(z);
        ViewState::new(
            PhysicalSize::new(512, 512).expect("size"),
            WorldCoords::from_lat_lon(LatLon::new(40.7082, -74.009), zoom),
            zoom,
            cgmath::Deg(0.0),
            cgmath::Deg(45.0),
        )
    };
    assert!(!super::velocity::record_zoom_step(&mut world, &view(15.2)));
    let rapid = super::velocity::record_zoom_step(&mut world, &view(16.1));
    assert!(rapid);
    assert!(should_defer_overscaled_relayout(
        &mut world,
        &style,
        coords,
        (rapid, Some(14), true, 16, 1.0),
    ));

    let settled_rapid = super::velocity::record_zoom_step(&mut world, &view(16.1));
    assert!(!settled_rapid);
    assert!(!should_defer_overscaled_relayout(
        &mut world,
        &style,
        coords,
        (settled_rapid, Some(14), true, 16, 1.0),
    ));

    if let Some(tile) = world
        .tiles
        .query_mut::<&mut VectorLayerBucketComponent>(coords)
    {
        tile.overscaled_zoom = 16;
    }
    discard_pending_refresh(&mut world, coords);
    let restored = world
        .tiles
        .query::<&VectorLayerBucketComponent>(coords)
        .expect("tile")
        .overscaled_zoom;
    assert_eq!(restored, 15);
}

/// A worker says which images its labels wait for before it finishes the request. A frame that
/// finds the tile out of view between the two must not leave the request in flight for ever.
#[cfg(all(feature = "native-io", not(target_arch = "wasm32")))]
#[test]
fn a_tile_that_leaves_the_view_between_two_answers_of_its_worker_finishes_loading() {
    use rustc_hash::FxHashSet;

    use crate::{
        coords::{WorldTileCoords, ZoomLevel},
        environment::OffscreenKernelConfig,
        io::{
            apc::{AsyncProcedureCall, IntoMessage, Message, SchedulerAsyncProcedureCall},
            scheduler::NopScheduler,
            tile_retry::{
                self, RequestDisposition, RequestKind, TileRequestOutcome, TileRequestReport,
            },
        },
        platform::ReqwestOffscreenKernelEnvironment,
        sdf::provided::{self, ProvidedImagesReport, ProvidedImagesState},
        tcs::world::World,
    };

    type Apc = SchedulerAsyncProcedureCall<ReqwestOffscreenKernelEnvironment, NopScheduler>;

    fn frame(world: &mut World, apc: &Apc) {
        tile_retry::stop_cancelled(world, apc);
        let in_view = FxHashSet::default();
        tile_retry::want(world, RequestKind::Vector, &in_view);
        super::release_unwanted_tiles(world, &in_view);
        for message in apc.receive(|_| true) {
            if message.has_tag(ProvidedImagesReport::message_tag()) {
                let report = message.into_transferable().expect("images report");
                provided::apply(world, *report);
            } else {
                let report = message.into_transferable::<TileRequestReport>();
                tile_retry::completed(world, *report.expect("request report"));
            }
        }
    }

    let coords = WorldTileCoords::from((9, 12, ZoomLevel::new(5)));
    let attempt = 3;
    let apc = Apc::new(NopScheduler, OffscreenKernelConfig::default());
    let answer = |message: Message| {
        let sent = apc.channel.0.send(message.with_attempt(attempt));
        sent.expect("the map listens");
    };
    let mut world = World::default();
    tile_retry::started(&mut world, coords, RequestKind::Vector, attempt, None);

    answer(IntoMessage::into(ProvidedImagesReport {
        coords,
        attempt: Some(attempt),
        names: vec!["shield:1".to_owned()],
        sources: Vec::new(),
        partial: false,
        pixel_ratio: 1.0,
        state: ProvidedImagesState::Awaiting,
    }));
    frame(&mut world, &apc);
    assert!(provided::is_awaiting(&world, coords));
    frame(&mut world, &apc);
    frame(&mut world, &apc);

    answer(IntoMessage::into(TileRequestOutcome {
        coords,
        kind: RequestKind::Vector,
        attempt: Some(attempt),
        disposition: RequestDisposition::Complete,
    }));
    frame(&mut world, &apc);
    frame(&mut world, &apc);
    assert!(
        !tile_retry::needs_frame(&world),
        "nothing is left to load, so no more frames are asked for"
    );
    assert!(
        !provided::is_awaiting(&world, coords),
        "the worker of a tile out of view stops waiting for images"
    );
}
