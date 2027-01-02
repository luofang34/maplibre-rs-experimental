//! Headless GPU tests of the depth and colour passes of flat extruded polygons.

use serde_json::json;

use super::bitmask_and_prewarm::{empty_vector_map, process_source, read_frame_rgba};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    headless::map::{HeadlessMap, ProcessedLayers},
    io::tile_retry::{self, RequestDisposition, RequestKind, TileRequestOutcome},
    render::{
        eventually::Eventually,
        eye_covering::EyeInFrame,
        render_phase::{LayerDrawKind, LayerItem, RenderPhase},
        shaders::ExtrusionPass,
        shadow::ShadowConfig,
    },
    style::Style,
    vector::{render_commands::draws_without_clip_test, ExtrusionPipeline},
};

const TILE: WorldTileCoords = WorldTileCoords {
    x: 8192,
    y: 8192,
    z: ZoomLevel::new(14),
};

/// A tilted view of one tile with two layers of buildings: `even` has one height and colour for
/// all of them and so packs its vertices, `odd` has one of each per building. The circles show
/// only at a closer zoom.
fn building_style() -> Style {
    serde_json::from_value(json!({
        "version": 8,
        "center": [0.010986328125, -0.010986327456],
        "zoom": 15.0,
        "pitch": 40.0,
        "light": {"anchor": "map", "position": [1.5, 270.0, 60.0]},
        "sources": {
            "src": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
        },
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#102030"}},
            {
                "id": "even",
                "type": "fill-extrusion",
                "source": "src",
                "filter": ["==", ["get", "odd"], 0],
                "paint": {
                    "fill-extrusion-color": "#c08040",
                    "fill-extrusion-height": 90.0,
                    "fill-extrusion-opacity": 0.6
                }
            },
            {
                "id": "odd",
                "type": "fill-extrusion",
                "source": "src",
                "filter": ["==", ["get", "odd"], 1],
                "paint": {
                    "fill-extrusion-color": ["get", "color"],
                    "fill-extrusion-height": ["get", "height"]
                }
            },
            {"id": "pins", "type": "circle", "source": "src", "minzoom": 20.0}
        ]
    }))
    .expect("style")
}

fn buildings(style: &Style) -> ProcessedLayers {
    let features: Vec<serde_json::Value> = (0..25)
        .map(|i| {
            let w = 0.002 + f64::from(i % 5) * 0.004;
            let n = -0.002 - f64::from(i / 5) * 0.004;
            let (e, s) = (w + 0.003, n - 0.003);
            json!({
                "type": "Feature",
                "properties": {
                    "odd": i % 2,
                    "height": 40 + 3 * i,
                    "color": if i % 3 == 0 { "#40c060" } else { "#6070d0" }
                },
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]
                }
            })
        })
        .collect();
    let geojson = json!({"type": "FeatureCollection", "features": features});
    process_source(style, "src", &geojson, TILE)
}

/// The next pass of whole tiles to build, and whether it draws compact vertices.
fn missing_pass(map: &HeadlessMap) -> Option<(ExtrusionPass, bool)> {
    match map.world().resources.get::<Eventually<ExtrusionPipeline>>() {
        Some(Eventually::Initialized(pipeline)) => pipeline.next_whole_tile_pass(),
        _ => panic!("extrusion pipelines must exist"),
    }
}

/// Queues the vector layers again and tells of each depth and colour pass of buildings whether
/// it draws without a clip test.
pub(super) fn passes_without_clip_test(map: &mut HeadlessMap) -> Vec<bool> {
    crate::vector::run_queue_system(&mut map.map_context).expect("queue_system");
    let world = map.world();
    let layers = world.resources.get::<RenderPhase<LayerItem>>();
    layers
        .expect("queued layers")
        .as_ref()
        .iter()
        .filter(|item| {
            matches!(
                item.draw_kind,
                LayerDrawKind::ExtrusionDepth | LayerDrawKind::ExtrusionColor
            )
        })
        .map(|item| draws_without_clip_test(world, item))
        .collect()
}

/// Draws the frames after the load until every pass of whole tiles exists.
fn build_whole_tile_passes(map: &mut HeadlessMap) {
    let first = missing_pass(map);
    assert!(first.is_some(), "no pass is built during the load");
    assert!(map.needs_redraw(), "a loaded map must go on");
    map.run_frame().expect("frame that builds the circles");
    assert_eq!(missing_pass(map), first, "one category a frame");

    let eye = |index| EyeInFrame { index, frame: 1 };
    map.map_context.world.resources.insert(eye(1));
    map.run_frame().expect("frame of a later eye");
    assert_eq!(missing_pass(map), first, "a later eye builds none");
    map.map_context.world.resources.insert(eye(0));

    // Depth and colour for both vertex encodings, one a frame.
    for built in 0..4 {
        assert!(missing_pass(map).is_some(), "only {built} passes exist");
        assert!(map.needs_redraw(), "a map with {built} passes must go on");
        map.run_frame().expect("frame after the load");
    }
    assert_eq!(missing_pass(map), None);
    assert!(!map.needs_redraw(), "a map with every pass must rest");
}

#[test]
fn whole_tiles_look_the_same_once_their_buildings_draw_without_a_clip_test() {
    crate::headless::map::test_async::run_async(async {
        let style = building_style();
        let data = buildings(&style);
        let mut map = empty_vector_map(style, 256, 256).await;
        map.set_shadow_config(ShadowConfig {
            enabled: true,
            ..ShadowConfig::default()
        });
        let attempt = tile_retry::next_attempt(&mut map.map_context.world);
        tile_retry::started(
            &mut map.map_context.world,
            TILE,
            RequestKind::Vector,
            attempt,
            None,
        );
        map.render_frames_with_terrain(data, vec![], vec![], 1)
            .expect("first frame");
        assert!(map.shadow_pass_executed_last_frame());
        map.run_frame().expect("second frame");
        assert!(!map.has_ready_work(), "nothing to draw before the tile");
        let clipped = read_frame_rgba(&map, 256, 256);

        tile_retry::completed(
            &mut map.map_context.world,
            TileRequestOutcome {
                coords: TILE,
                kind: RequestKind::Vector,
                attempt: Some(attempt),
                disposition: RequestDisposition::Complete,
            },
        );
        map.run_frame().expect("frame that completes the load");
        build_whole_tile_passes(&mut map);
        map.run_frame().expect("frame without a clip test");
        let whole = read_frame_rgba(&map, 256, 256);
        assert_eq!(passes_without_clip_test(&mut map), [true; 4]);

        let (pixels, _) = clipped.as_chunks::<4>();
        let background = pixels.first();
        let drawn = pixels.iter().filter(|&p| Some(p) != background).count();
        assert!(drawn > 10_000, "buildings must cover the view, got {drawn}");
        assert_eq!(clipped, whole);
    })
}
