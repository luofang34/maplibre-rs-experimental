//! End-to-end headless GPU tests verifying non-color per-feature paint updates
//! (`circle-radius`, `circle-stroke-width`, `line-width`, `line-offset`,
//! `fill-extrusion-height`) apply in place with zero worker re-tessellation.

use serde_json::json;

use super::tile;
use crate::{
    background::BackgroundPlugin,
    coords::{WorldTileCoords, ZoomLevel},
    headless::{
        create_headless_renderer,
        map::{
            process_geojson_layers,
            readback::{FrameReadback, PixelLayout},
            HeadlessMap,
        },
        HeadlessPlugin,
    },
    io::tile_retry::{self, RequestDisposition, RequestKind, TileRequestOutcome},
    map::RenderPlugin,
    projection::ProjectionType,
    style::{feature_state::FeatureStateTarget, Style},
    vector::{DefaultVectorTransferables, VectorPlugin},
};

fn read_frame_rgba(map: &HeadlessMap, width: u32, height: u32) -> Vec<u8> {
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

fn px(pixels: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    let off = (y * width + x) * 4;
    [
        pixels[off],
        pixels[off + 1],
        pixels[off + 2],
        pixels[off + 3],
    ]
}

fn mark_tile_complete(map: &mut HeadlessMap, coords: WorldTileCoords) {
    let attempt = tile_retry::next_attempt(&mut map.map_context.world);
    tile_retry::started(
        &mut map.map_context.world,
        coords,
        RequestKind::Vector,
        attempt,
        None,
    );
    tile_retry::completed(
        &mut map.map_context.world,
        TileRequestOutcome {
            coords,
            kind: RequestKind::Vector,
            attempt: Some(attempt),
            disposition: RequestDisposition::Complete,
        },
    );
}

fn bool_state(key: &str, value: bool) -> serde_json::Map<String, serde_json::Value> {
    let mut state = serde_json::Map::new();
    state.insert(key.to_owned(), json!(value));
    state
}

async fn single_tile_map(
    style_json: serde_json::Value,
    source_name: &str,
    coords: WorldTileCoords,
    (width, height): (u32, u32),
) -> HeadlessMap {
    let style: Style = serde_json::from_value(style_json).expect("valid style");
    let geojson = style
        .sources
        .get(source_name)
        .and_then(|s| match s {
            crate::style::source::Source::GeoJson(g) => match &g.data {
                crate::style::source::GeoJsonData::Inline(val) => Some(val.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("inline geojson");
    let layers = style
        .layers
        .iter()
        .filter(|l| l.source.as_deref() == Some(source_name))
        .cloned()
        .collect();
    let processed = process_geojson_layers(
        &geojson,
        source_name,
        layers,
        coords,
        ProjectionType::Mercator,
    )
    .expect("processed geojson");
    let (kernel, renderer) = create_headless_renderer(width, height, None)
        .await
        .expect("headless renderer");
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            Box::new(HeadlessPlugin::new(false).preserve_tile_sources()),
        ],
    )
    .expect("headless map");
    map.render_frames_with_terrain(processed, vec![], vec![], 2)
        .expect("initial frames");
    mark_tile_complete(&mut map, coords);
    map
}

#[test]
fn feature_state_driven_circle_radius_and_stroke_width_update_gpu_without_retessellation() {
    crate::headless::map::test_async::run_async(async {
        let mut map = single_tile_map(
            json!({
                "version": 8,
                "center": [0.0, 0.0],
                "zoom": 0.0,
                "sources": {
                    "pts": {
                        "type": "geojson",
                        "promoteId": "slug",
                        "data": {
                            "type": "FeatureCollection",
                            "features": [{
                                "type": "Feature",
                                "properties": {"slug": "dot"},
                                "geometry": {"type": "Point", "coordinates": [0.0, 0.0]}
                            }]
                        }
                    }
                },
                "layers": [
                    {"id": "bg", "type": "background", "paint": {"background-color": "#000000"}},
                    {
                        "id": "dots",
                        "type": "circle",
                        "source": "pts",
                        "paint": {
                            "circle-color": "#00ff00",
                            "circle-stroke-color": "#0000ff",
                            "circle-radius": ["case", ["boolean", ["feature-state", "big"], false], 18.0, 4.0],
                            "circle-stroke-width": ["case", ["boolean", ["feature-state", "big"], false], 10.0, 0.0]
                        }
                    }
                ]
            }),
            "pts",
            tile(),
            (64, 64),
        )
        .await;

        let before = read_frame_rgba(&map, 64, 64);
        assert_eq!(px(&before, 64, 44, 32), [0, 0, 0, 255]);
        assert_eq!(px(&before, 64, 55, 32), [0, 0, 0, 255]);

        map.set_feature_state(
            FeatureStateTarget::geojson("pts"),
            "dot",
            bool_state("big", true),
        );
        map.run_frame().expect("in-place circle frame");
        assert!(!tile_retry::waiting(
            map.world(),
            tile(),
            RequestKind::Vector
        ));

        let after = read_frame_rgba(&map, 64, 64);
        let fill_px = px(&after, 64, 44, 32);
        let stroke_px = px(&after, 64, 55, 32);
        assert!(
            fill_px[1] > 200 && fill_px[0] < 30 && fill_px[2] < 30,
            "{fill_px:?}"
        );
        assert!(
            stroke_px[2] > 200 && stroke_px[0] < 30 && stroke_px[1] < 30,
            "{stroke_px:?}"
        );
    })
}

#[test]
fn feature_state_driven_line_width_and_offset_update_gpu_without_retessellation() {
    crate::headless::map::test_async::run_async(async {
        let mut map = single_tile_map(
            json!({
                "version": 8,
                "center": [0.0, 0.0],
                "zoom": 0.0,
                "sources": {
                    "roads": {
                        "type": "geojson",
                        "promoteId": "slug",
                        "data": {
                            "type": "FeatureCollection",
                            "features": [{
                                "type": "Feature",
                                "properties": {"slug": "main"},
                                "geometry": {"type": "LineString", "coordinates": [[-170.0, 0.0], [170.0, 0.0]]}
                            }]
                        }
                    }
                },
                "layers": [
                    {"id": "bg", "type": "background", "paint": {"background-color": "#000000"}},
                    {
                        "id": "road",
                        "type": "line",
                        "source": "roads",
                        "paint": {
                            "line-color": "#ff0000",
                            "line-width": ["case", ["boolean", ["feature-state", "wide"], false], 10.0, 2.0],
                            "line-offset": ["case", ["boolean", ["feature-state", "wide"], false], 16.0, 0.0]
                        }
                    }
                ]
            }),
            "roads",
            tile(),
            (64, 64),
        )
        .await;

        let before = read_frame_rgba(&map, 64, 64);
        assert!(px(&before, 64, 32, 32)[0] > 200);
        assert_eq!(px(&before, 64, 32, 48), [0, 0, 0, 255]);

        map.set_feature_state(
            FeatureStateTarget::geojson("roads"),
            "main",
            bool_state("wide", true),
        );
        map.run_frame().expect("in-place line frame");
        assert!(!tile_retry::waiting(
            map.world(),
            tile(),
            RequestKind::Vector
        ));

        let after = read_frame_rgba(&map, 64, 64);
        assert_eq!(
            px(&after, 64, 32, 32),
            [0, 0, 0, 255],
            "offset moves line off center"
        );
        assert!(
            px(&after, 64, 32, 48)[0] > 200,
            "widened offset line hits y=48"
        );
        assert_eq!(
            px(&after, 64, 32, 16),
            [0, 0, 0, 255],
            "line shifts one way only"
        );
    })
}

fn green_pixel_count_top_half(pixels: &[u8], width: usize, height: usize) -> usize {
    let mut count = 0_usize;
    for y in 0..height / 2 {
        for x in 0..width {
            let p = px(pixels, width, x, y);
            if p[1] > 80 && p[1] > p[0].saturating_mul(2) && p[1] > p[2].saturating_mul(2) {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn feature_state_driven_fill_extrusion_height_raises_from_zero_with_walls_without_retessellation() {
    crate::headless::map::test_async::run_async(async {
        let coords = WorldTileCoords::from((1 << 14, 1 << 14, ZoomLevel::from(15)));
        let style_json = json!({
            "version": 8,
            "center": [0.0055, -0.0055],
            "zoom": 15.0,
            "pitch": 55.0,
            "bearing": 0.0,
            "sources": {
                "bld": {
                    "type": "geojson",
                    "promoteId": "slug",
                    "data": {
                        "type": "FeatureCollection",
                        "features": [{
                            "type": "Feature",
                            "properties": {"slug": "tower"},
                            "geometry": {
                                "type": "Polygon",
                                "coordinates": [[
                                    [0.0050, -0.0060],
                                    [0.0060, -0.0060],
                                    [0.0060, -0.0050],
                                    [0.0050, -0.0050],
                                    [0.0050, -0.0060]
                                ]]
                            }
                        }]
                    }
                }
            },
            "layers": [
                {"id": "bg", "type": "background", "paint": {"background-color": "#000000"}},
                {
                    "id": "buildings",
                    "type": "fill-extrusion",
                    "source": "bld",
                    "paint": {
                        "fill-extrusion-color": "#00ff00",
                        "fill-extrusion-height": ["case", ["boolean", ["feature-state", "tall"], false], 200.0, 0.0]
                    }
                }
            ]
        });
        let mut map = single_tile_map(style_json, "bld", coords, (128, 128)).await;

        let before = read_frame_rgba(&map, 128, 128);
        let before_top = green_pixel_count_top_half(&before, 128, 128);

        map.set_feature_state(
            FeatureStateTarget::geojson("bld"),
            "tower",
            bool_state("tall", true),
        );
        map.run_frame().expect("in-place extrusion raise frame");
        assert!(!tile_retry::waiting(
            map.world(),
            coords,
            RequestKind::Vector
        ));

        let after = read_frame_rgba(&map, 128, 128);
        let after_top = green_pixel_count_top_half(&after, 128, 128);
        assert!(
            after_top > before_top + 100,
            "expected raised walls/roof in upper half: before={before_top}, after={after_top}"
        );
    })
}

#[test]
fn set_paint_property_on_data_driven_line_width_circle_radius_and_extrusion_height_updates_in_place(
) {
    crate::headless::map::test_async::run_async(async {
        let coords = WorldTileCoords::from((1 << 14, 1 << 14, ZoomLevel::from(15)));
        let style_json = json!({
            "version": 8,
            "center": [0.0055, -0.0055],
            "zoom": 15.0,
            "pitch": 55.0,
            "bearing": 0.0,
            "sources": {
                "mix": {
                    "type": "geojson",
                    "data": {
                        "type": "FeatureCollection",
                        "features": [
                            {
                                "type": "Feature",
                                "properties": {"big": true},
                                "geometry": {"type": "Point", "coordinates": [0.0055, -0.0055]}
                            },
                            {
                                "type": "Feature",
                                "properties": {"big": true},
                                "geometry": {"type": "LineString", "coordinates": [[0.0040, -0.0055], [0.0070, -0.0055]]}
                            },
                            {
                                "type": "Feature",
                                "properties": {"big": true},
                                "geometry": {
                                    "type": "Polygon",
                                    "coordinates": [[
                                        [0.0050, -0.0060],
                                        [0.0060, -0.0060],
                                        [0.0060, -0.0050],
                                        [0.0050, -0.0050],
                                        [0.0050, -0.0060]
                                    ]]
                                }
                            }
                        ]
                    }
                }
            },
            "layers": [
                {"id": "bg", "type": "background", "paint": {"background-color": "#000000"}},
                {
                    "id": "ext",
                    "type": "fill-extrusion",
                    "source": "mix",
                    "paint": {
                        "fill-extrusion-color": "#00ff00",
                        "fill-extrusion-height": ["case", ["boolean", ["get", "big"], false], 10.0, 2.0]
                    }
                },
                {
                    "id": "ln",
                    "type": "line",
                    "source": "mix",
                    "paint": {
                        "line-color": "#ff0000",
                        "line-width": ["case", ["boolean", ["get", "big"], false], 2.0, 1.0]
                    }
                },
                {
                    "id": "pt",
                    "type": "circle",
                    "source": "mix",
                    "filter": ["==", ["geometry-type"], "Point"],
                    "paint": {
                        "circle-color": "#0000ff",
                        "circle-radius": ["case", ["boolean", ["get", "big"], false], 3.0, 1.0]
                    }
                }
            ]
        });
        let mut map = single_tile_map(style_json, "mix", coords, (128, 128)).await;
        let before = read_frame_rgba(&map, 128, 128);
        let before_top = green_pixel_count_top_half(&before, 128, 128);
        assert!(px(&before, 128, 76, 64)[2] < 30);
        assert!(px(&before, 128, 100, 68)[0] < 30);

        let c_ext = map
            .mutate_style(|s| {
                s.set_paint_property(
                    "ext",
                    "fill-extrusion-height",
                    json!(["case", ["boolean", ["get", "big"], false], 200.0, 2.0]),
                )
            })
            .expect("edit extrusion height");
        let c_line = map
            .mutate_style(|s| {
                s.set_paint_property(
                    "ln",
                    "line-width",
                    json!(["case", ["boolean", ["get", "big"], false], 20.0, 1.0]),
                )
            })
            .expect("edit line width");
        let c_circle = map
            .mutate_style(|s| {
                s.set_paint_property(
                    "pt",
                    "circle-radius",
                    json!(["case", ["boolean", ["get", "big"], false], 20.0, 1.0]),
                )
            })
            .expect("edit circle radius");
        assert!(!c_ext.redraw_tiles && !c_line.redraw_tiles && !c_circle.redraw_tiles);

        map.run_frame().expect("in-place paint edit frame");
        assert!(!tile_retry::waiting(
            map.world(),
            coords,
            RequestKind::Vector
        ));

        let after = read_frame_rgba(&map, 128, 128);
        let after_top = green_pixel_count_top_half(&after, 128, 128);
        assert!(
            after_top > before_top + 100,
            "before={before_top}, after={after_top}"
        );
        assert!(
            px(&after, 128, 76, 64)[2] > 200,
            "expanded blue circle at x=76"
        );
        assert!(
            px(&after, 128, 100, 68)[0] > 200,
            "expanded red line at (100, 68)"
        );
    })
}
