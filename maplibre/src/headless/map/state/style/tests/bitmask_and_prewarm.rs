//! Headless GPU tests for 16x16 partial-tile fallback clip bitmasks and deferred
//! out-of-zoom shader pipeline prewarming.

use serde_json::json;

use crate::{
    background::BackgroundPlugin,
    coords::{WorldTileCoords, ZoomLevel},
    headless::{
        create_headless_renderer,
        environment::HeadlessEnvironment,
        map::{
            process_geojson_layers,
            readback::{FrameReadback, PixelLayout},
            HeadlessMap,
        },
        HeadlessPlugin,
    },
    io::tile_retry::{self, RequestDisposition, RequestKind, TileRequestOutcome},
    kernel::Kernel,
    map::RenderPlugin,
    projection::ProjectionType,
    raster::{DefaultRasterTransferables, RasterPlugin},
    render::{
        eventually::Eventually,
        render_phase::{RenderPhase, TileMaskItem},
        tile_view_pattern::WgpuTileViewPattern,
        Renderer,
    },
    style::Style,
    vector::{
        CirclePipeline, DefaultVectorTransferables, ExtrusionPipeline, LinePipeline,
        VectorPipeline, VectorPlugin,
    },
};

pub(super) fn read_frame_rgba(map: &HeadlessMap, width: u32, height: u32) -> Vec<u8> {
    let mut readback = FrameReadback::new(map, width, height);
    let mut pixels = vec![0_u8; readback.frame_len(PixelLayout::Rgba8)];
    readback
        .read_into_blocking(
            map,
            map.head_texture().expect("head texture"),
            PixelLayout::Rgba8,
            &mut pixels,
        )
        .expect("readback");
    pixels
}

pub(super) fn px(pixels: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    let off = (y * width + x) * 4;
    [
        pixels[off],
        pixels[off + 1],
        pixels[off + 2],
        pixels[off + 3],
    ]
}

pub(super) fn process_source(
    style: &Style,
    source_name: &str,
    geojson: &serde_json::Value,
    coords: WorldTileCoords,
) -> crate::headless::map::ProcessedLayers {
    let layers = style
        .layers
        .iter()
        .filter(|l| l.source.as_deref() == Some(source_name))
        .cloned()
        .collect();
    process_geojson_layers(
        geojson,
        source_name,
        layers,
        coords,
        ProjectionType::Mercator,
    )
    .expect("processed geojson")
}

pub(super) async fn empty_vector_map(style: Style, width: u32, height: u32) -> HeadlessMap {
    let (kernel, renderer) = create_headless_renderer(width, height, None)
        .await
        .expect("headless renderer");
    vector_map(style, kernel, renderer)
}

pub(super) fn vector_map(
    style: Style,
    kernel: Kernel<HeadlessEnvironment>,
    renderer: Renderer,
) -> HeadlessMap {
    HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            Box::new(RasterPlugin::<DefaultRasterTransferables>::default()),
            Box::new(HeadlessPlugin::new(false).preserve_tile_sources()),
        ],
    )
    .expect("headless map")
}

/// Queues the vector layers again and counts their stencil masks.
pub(super) fn queued_vector_masks(map: &mut HeadlessMap) -> usize {
    if let Some(mask_phase) = map
        .map_context
        .world
        .resources
        .get_mut::<RenderPhase<TileMaskItem>>()
    {
        mask_phase.clear();
    }
    crate::vector::run_queue_system(&mut map.map_context).expect("queue_system");
    map.world()
        .resources
        .get::<RenderPhase<TileMaskItem>>()
        .map_or(0, |phase| {
            phase.as_ref().iter().filter(|m| m.is_vector).count()
        })
}

#[test]
fn partial_fallback_2d_fill_and_plain_line_clip_with_bitmask_without_stencil_masks() {
    crate::headless::map::test_async::run_async(async {
        let style: Style = serde_json::from_value(json!({
            "version": 8,
            "center": [0.0, 0.0],
            "zoom": 1.0,
            "sources": {
                "parent": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}},
                "child": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
            },
            "layers": [
                {"id": "bg", "type": "background", "paint": {"background-color": "#000000"}},
                {"id": "p-fill", "type": "fill", "source": "parent", "paint": {"fill-color": "#ff0000"}},
                {
                    "id": "p-line",
                    "type": "line",
                    "source": "parent",
                    "paint": {"line-color": "#0000ff", "line-width": 16.0}
                },
                {"id": "c-fill", "type": "fill", "source": "child", "paint": {"fill-color": "#ffff00"}}
            ]
        }))
        .expect("style");

        let parent_geojson = json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "properties": {},
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[-179.0, -80.0], [179.0, -80.0], [179.0, 80.0], [-179.0, 80.0], [-179.0, -80.0]]]
                    }
                },
                {
                    "type": "Feature",
                    "properties": {},
                    "geometry": {
                        "type": "LineString",
                        "coordinates": [[-179.0, -20.0], [179.0, -20.0]]
                    }
                }
            ]
        });
        let child_geojson = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0.0, -85.0], [180.0, -85.0], [180.0, 0.0], [0.0, 0.0], [0.0, -85.0]]]
                }
            }]
        });

        let parent_coords = WorldTileCoords {
            x: 0,
            y: 0,
            z: ZoomLevel::from(0),
        };
        let child_coords = WorldTileCoords {
            x: 1,
            y: 1,
            z: ZoomLevel::from(1),
        };
        let mut data = process_source(&style, "parent", &parent_geojson, parent_coords);
        let mut child_data = process_source(&style, "child", &child_geojson, child_coords);
        data.append(&mut child_data);

        let mut map = empty_vector_map(style, 256, 256).await;
        map.render_frames_with_terrain(data, vec![], vec![], 2)
            .expect("frames");

        let can_bitmask = matches!(
            map.world().resources.get::<Eventually<WgpuTileViewPattern>>(),
            Some(Eventually::Initialized(tvp)) if tvp.can_bitmask_clip_2d()
        );
        assert!(
            can_bitmask,
            "2D partial fallback must enable 16x16 bitmask clipping"
        );

        assert_eq!(
            queued_vector_masks(&mut map),
            0,
            "fill + plain line partial fallback must emit zero vector stencil masks"
        );

        let pixels = read_frame_rgba(&map, 256, 256);
        assert_eq!(
            px(&pixels, 256, 64, 64),
            [255, 0, 0, 255],
            "parent fill in TL"
        );
        assert_eq!(
            px(&pixels, 256, 64, 186),
            [0, 0, 255, 255],
            "parent line in BL"
        );
        assert_eq!(
            px(&pixels, 256, 192, 186),
            [255, 255, 0, 255],
            "child quadrant must mask parent line underneath"
        );
        assert_eq!(
            px(&pixels, 256, 192, 192),
            [255, 255, 0, 255],
            "child fill in BR"
        );
    })
}

#[test]
fn partial_fallback_flat_extrusion_discards_parent_buildings_in_covered_child_quadrant() {
    crate::headless::map::test_async::run_async(async {
        let style: Style = serde_json::from_value(json!({
            "version": 8,
            "center": [0.010986328125, -0.010986327456],
            "zoom": 15.0,
            "pitch": 0.0,
            "sources": {
                "parent": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}},
                "child": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
            },
            "layers": [
                {"id": "bg", "type": "background", "paint": {"background-color": "#000000"}},
                {"id": "c-base", "type": "fill", "source": "child", "paint": {"fill-color": "#0000ff"}},
                {
                    "id": "p-ext",
                    "type": "fill-extrusion",
                    "source": "parent",
                    "paint": {
                        "fill-extrusion-color": "#00ff00",
                        "fill-extrusion-height": 20.0,
                        "fill-extrusion-base": 0.0
                    }
                }
            ]
        }))
        .expect("style");

        let parent_geojson = json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "properties": {},
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[0.006, -0.010], [0.010, -0.010], [0.010, -0.006], [0.006, -0.006], [0.006, -0.010]]]
                    }
                },
                {
                    "type": "Feature",
                    "properties": {},
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[0.012, -0.016], [0.016, -0.016], [0.016, -0.012], [0.012, -0.012], [0.012, -0.016]]]
                    }
                }
            ]
        });
        let child_geojson = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0.0109, -0.022], [0.022, -0.022], [0.022, -0.0109], [0.0109, -0.0109], [0.0109, -0.022]]]
                }
            }]
        });

        let parent_coords = WorldTileCoords {
            x: 8192,
            y: 8192,
            z: ZoomLevel::from(14),
        };
        let child_coords = WorldTileCoords {
            x: 16385,
            y: 16385,
            z: ZoomLevel::from(15),
        };
        let mut data = process_source(&style, "parent", &parent_geojson, parent_coords);
        let mut child_data = process_source(&style, "child", &child_geojson, child_coords);
        data.append(&mut child_data);

        let mut map = empty_vector_map(style, 256, 256).await;
        map.render_frames_with_terrain(data, vec![], vec![], 6)
            .expect("frames");
        assert!(
            matches!(
                map.world().resources.get::<Eventually<ExtrusionPipeline>>(),
                Some(Eventually::Initialized(pipeline)) if pipeline.next_whole_tile_pass().is_none()
            ),
            "the pipelines without a clip test must exist beside a partly covered tile"
        );
        assert_eq!(
            super::extrusion_passes::passes_without_clip_test(&mut map),
            [false; 2],
            "a partly covered tile keeps the clip test"
        );
        assert_eq!(
            queued_vector_masks(&mut map),
            0,
            "opaque buildings need no stencil masks"
        );

        let pixels = read_frame_rgba(&map, 256, 256);
        let mut tl_green = 0_usize;
        let mut br_green = 0_usize;
        for y in 0..120 {
            for x in 0..120 {
                let p = px(&pixels, 256, x, y);
                if p[1] > 150 && p[0] < 60 && p[2] < 60 {
                    tl_green += 1;
                }
            }
        }
        for y in 136..256 {
            for x in 136..256 {
                let p = px(&pixels, 256, x, y);
                if p[1] > 150 && p[0] < 60 && p[2] < 60 {
                    br_green += 1;
                }
            }
        }
        assert!(
            tl_green > 100,
            "uncovered TL quadrant must draw parent building (got {tl_green})"
        );
        assert_eq!(
            br_green, 0,
            "covered BR child quadrant must discard parent extrusion building"
        );
    })
}

#[test]
fn deferred_prewarm_skips_out_of_zoom_pipelines_until_after_first_complete_frame() {
    crate::headless::map::test_async::run_async(async {
        let style_at = |zoom: f64| -> Style {
            serde_json::from_value(json!({
                "version": 8,
                "center": [0.0, 0.0],
                "zoom": zoom,
                "sources": {
                    "src": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
                },
                "layers": [
                    {"id": "f", "type": "fill", "source": "src", "paint": {"fill-color": "#ff0000"}},
                    {"id": "l", "type": "line", "source": "src", "minzoom": 10.0, "paint": {"line-color": "#00ff00"}},
                    {"id": "c", "type": "circle", "source": "src", "minzoom": 13.0, "paint": {"circle-color": "#0000ff"}}
                ]
            }))
            .expect("style")
        };

        let mut map = empty_vector_map(style_at(0.0), 64, 64).await;
        let root = WorldTileCoords {
            x: 0,
            y: 0,
            z: ZoomLevel::from(0),
        };
        let attempt = tile_retry::next_attempt(&mut map.map_context.world);
        tile_retry::started(
            &mut map.map_context.world,
            root,
            RequestKind::Vector,
            attempt,
            None,
        );

        map.run_frame().expect("frame 1");
        assert!(matches!(
            map.world().resources.get::<Eventually<VectorPipeline>>(),
            Some(Eventually::Initialized(_))
        ));
        assert!(matches!(
            map.world().resources.get::<Eventually<LinePipeline>>(),
            Some(Eventually::Uninitialized)
        ));
        assert!(matches!(
            map.world().resources.get::<Eventually<CirclePipeline>>(),
            Some(Eventually::Uninitialized)
        ));
        assert!(!crate::render::frame_signals::initial_load_complete(
            map.world()
        ));

        tile_retry::completed(
            &mut map.map_context.world,
            TileRequestOutcome {
                coords: root,
                kind: RequestKind::Vector,
                attempt: Some(attempt),
                disposition: RequestDisposition::Complete,
            },
        );
        map.run_frame().expect("frame 2");
        assert!(matches!(
            map.world().resources.get::<Eventually<LinePipeline>>(),
            Some(Eventually::Uninitialized)
        ));
        assert!(matches!(
            map.world().resources.get::<Eventually<CirclePipeline>>(),
            Some(Eventually::Uninitialized)
        ));
        assert!(crate::render::frame_signals::initial_load_complete(
            map.world()
        ));

        map.run_frame().expect("frame 3");
        assert!(matches!(
            map.world().resources.get::<Eventually<LinePipeline>>(),
            Some(Eventually::Initialized(_))
        ));
        assert!(matches!(
            map.world().resources.get::<Eventually<CirclePipeline>>(),
            Some(Eventually::Uninitialized)
        ));

        map.run_frame().expect("frame 4");
        assert!(matches!(
            map.world().resources.get::<Eventually<CirclePipeline>>(),
            Some(Eventually::Initialized(_))
        ));

        let mut zoomed_map = empty_vector_map(style_at(13.0), 64, 64).await;
        zoomed_map.run_frame().expect("z13 frame 1");
        assert!(matches!(
            zoomed_map
                .world()
                .resources
                .get::<Eventually<CirclePipeline>>(),
            Some(Eventually::Initialized(_))
        ));
    })
}
