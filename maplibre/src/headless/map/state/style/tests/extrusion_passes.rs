//! Headless GPU tests of the depth and colour passes of flat extruded polygons.

use serde_json::json;

use super::bitmask_and_prewarm::{
    empty_vector_map, process_source, px, queued_vector_masks, read_frame_rgba,
};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    custom_layer::{CustomLayerContext, CustomStyleLayer},
    headless::map::{HeadlessMap, ProcessedLayers},
    io::tile_retry::{self, RequestDisposition, RequestKind, TileRequestOutcome},
    raster::AvailableRasterLayerData,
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

/// Covers the view in blue and sets every stencil bit.
#[derive(Default)]
struct StencilFillingLayer {
    pipeline: Option<wgpu::RenderPipeline>,
}

impl CustomStyleLayer for StencilFillingLayer {
    fn id(&self) -> &str {
        "custom"
    }

    fn prepare(&mut self, ctx: &CustomLayerContext<'_>) {
        let module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(
                    "@vertex
                    fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                        return vec4(f32(i & 1u) * 4.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
                    }
                    @fragment
                    fn fragment() -> @location(0) vec4<f32> {
                        return vec4(0.0, 0.0, 1.0, 1.0);
                    }"
                    .into(),
                ),
            });
        let replace = wgpu::StencilFaceState {
            pass_op: wgpu::StencilOperation::Replace,
            ..wgpu::StencilFaceState::IGNORE
        };
        let pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: None,
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: None,
                    compilation_options: Default::default(),
                    targets: &[Some(ctx.color_format.into())],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    stencil: wgpu::StencilState {
                        front: replace,
                        back: replace,
                        read_mask: 0xff,
                        write_mask: 0xff,
                    },
                    ..ctx.painter_depth_stencil_state()
                }),
                multisample: wgpu::MultisampleState {
                    count: ctx.sample_count,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            });
        self.pipeline = Some(pipeline);
    }

    fn render<'pass>(&'pass self, pass: &mut wgpu::RenderPass<'pass>, _: &CustomLayerContext<'_>) {
        if let Some(pipeline) = &self.pipeline {
            pass.set_stencil_reference(0xff);
            pass.set_pipeline(pipeline);
            pass.draw(0..3, 0..1);
        }
    }
}

/// Draws a `building` above `below`, and above both a red picture fill that covers the building's
/// south side. Each of two tiles holds its half of them, because the mask value of the first tile
/// is 0, as in a wiped stencil. Returns from both tiles the pixels of the building, of the fill on
/// it and beside it, and of `below`.
async fn pixels_above(below: serde_json::Value, building: &serde_json::Value) -> [[[u8; 4]; 2]; 4] {
    let style: Style = serde_json::from_value(json!({
        "version": 8,
        "center": [0.02197265625, -0.010986327456],
        "zoom": 15.0,
        "images": {
            "red": {"width": 1, "height": 1, "data": [255, 0, 0, 255]},
            "blue": {"width": 1, "height": 1, "data": [0, 0, 255, 255]}
        },
        "sources": {
            "src": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}},
            "imagery": {"type": "raster", "tiles": ["https://imagery.invalid/{z}/{x}/{y}.png"]}
        },
        "layers": [
            below,
            {
                "id": "ext",
                "type": "fill-extrusion",
                "source": "src",
                "filter": ["==", ["get", "kind"], "building"],
                "paint": building
            },
            {
                "id": "top",
                "type": "fill",
                "source": "src",
                "filter": ["==", ["get", "kind"], "top"],
                "paint": {"fill-pattern": "red"}
            }
        ]
    }))
    .expect("style");
    let edge = 0.02197265625;
    let east = WorldTileCoords {
        x: TILE.x + 1,
        ..TILE
    };
    let mut data = ProcessedLayers::default();
    let mut imagery = Vec::new();
    for (coords, w, e) in [(TILE, 0.020, edge), (east, edge, 0.024)] {
        let area = |kind: &str, s: f64, n: f64| {
            json!({"type": "Feature", "properties": {"kind": kind}, "geometry": {
                "type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]}})
        };
        let geojson = json!({"type": "FeatureCollection", "features": [
            area("floor", -0.021, -0.001),
            area("building", -0.0120, -0.0100),
            area("top", -0.0130, -0.0112)
        ]});
        data.append(&mut process_source(&style, "src", &geojson, coords));
        imagery.push(AvailableRasterLayerData {
            coords,
            source: "imagery".into(),
            image: image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 255, 255])),
        });
    }
    let mut map = empty_vector_map(style, 256, 256).await;
    map.register_custom_layer(StencilFillingLayer::default());
    map.render_frames_with_terrain(data, imagery, vec![], 6)
        .expect("frames");
    let pixels = read_frame_rgba(&map, 256, 256);
    let masks = queued_vector_masks(&mut map);
    assert_eq!(masks, 2, "the picture fill must test the tile masks");
    [110, 155, 200, 20].map(|y| [50, 206].map(|x| px(&pixels, 256, x, y)))
}

#[test]
fn buildings_and_picture_fills_show_above_layers_that_change_the_stencil() {
    crate::headless::map::test_async::run_async(async {
        let volume = json!({
            "fill-extrusion-translucent": true,
            "fill-extrusion-wall-pattern": "pattern:hex",
            "fill-extrusion-color": "#00ff00",
            "fill-extrusion-height": 20.0
        });
        for building in [
            json!({"fill-extrusion-color": "#00ff00", "fill-extrusion-height": 20.0}),
            volume,
        ] {
            let background = json!({
                "id": "background", "type": "background", "paint": {"background-color": "#0000ff"}
            });
            let plain = pixels_above(background, &building).await;
            let [drawn, top @ .., below] = plain;
            assert!(
                drawn.iter().all(|p| p[1] > 100 && p[2] < 50),
                "got {drawn:?} for {building}"
            );
            assert_eq!(top, [[[255, 0, 0, 255]; 2]; 2]);
            assert_eq!(below, [[0, 0, 255, 255]; 2]);

            for below in [
                json!({
                    "id": "floor", "type": "fill", "source": "src",
                    "filter": ["==", ["get", "kind"], "floor"],
                    "paint": {"fill-pattern": "blue"}
                }),
                json!({
                    "id": "raster", "type": "raster", "source": "imagery",
                    "paint": {"raster-fade-duration": 0}
                }),
                json!({"id": "custom", "type": "custom"}),
            ] {
                let name = below["id"].clone();
                let pixels = pixels_above(below, &building).await;
                assert_eq!(pixels, plain, "{building} above {name}");
            }
        }
    })
}
