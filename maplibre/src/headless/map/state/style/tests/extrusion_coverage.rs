//! Headless GPU test that the colour passes of extruded polygons draw all that the depth pass drew.

use serde_json::json;

use super::bitmask_and_prewarm::{process_source, read_frame_rgba, vector_map};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    headless::{
        environment::create_kernel,
        map::{HeadlessMap, ProcessedLayers},
        window::HeadlessMapWindowConfig,
    },
    render::{
        builder::RendererBuilder,
        settings::{Backends, WgpuSettings},
    },
    style::Style,
    window::{MapWindowConfig, PhysicalSize},
};

const SIZE: u32 = 256;
/// Buildings along each side of the tile.
const BUILDINGS: u32 = 20;

/// A tilted view of low and high buildings above a blue ground, each kind in its own layer.
fn city_style(paint: &serde_json::Value, projection: &str) -> Style {
    let layer = |kind: &str, height: u32| {
        let mut paint = paint.clone();
        if paint["fill-extrusion-height"].is_null() {
            paint["fill-extrusion-height"] = json!(height);
        }
        json!({
            "id": kind, "type": "fill-extrusion", "source": "src",
            "filter": ["==", ["get", "kind"], kind], "paint": paint
        })
    };
    serde_json::from_value(json!({
        "version": 8,
        "center": [0.0113, -0.0107],
        "zoom": 17.0,
        "pitch": 60.0,
        "bearing": 20.0,
        "projection": {"type": projection},
        "images": {"green": {"width": 1, "height": 1, "data": [0, 255, 0, 255]}},
        "sources": {
            "src": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
        },
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#0000ff"}},
            layer("low", 10),
            layer("high", 39)
        ]
    }))
    .expect("style")
}

/// Buildings that stand wall to wall on the whole tile, low and high ones in turn.
fn city(style: &Style) -> ProcessedLayers {
    let side = 360.0 / f64::from(1 << 14) / f64::from(BUILDINGS);
    let features: Vec<_> = (0..BUILDINGS * BUILDINGS)
        .map(|i| {
            let (column, row) = (i % BUILDINGS, i / BUILDINGS);
            let [w, e] = [column, column + 1].map(|c| f64::from(c) * side);
            let [n, s] = [row, row + 1].map(|r| -f64::from(r) * side);
            let kind = ["low", "high"][(column + row) as usize % 2];
            json!({
                "type": "Feature",
                "properties": {"kind": kind, "height": 10 + i * 7 % 30},
                "geometry": {
                    "type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]
                }
            })
        })
        .collect();
    let geojson = json!({"type": "FeatureCollection", "features": features});
    let (x, y, z) = (8192, 8192, ZoomLevel::new(14));
    process_source(style, "src", &geojson, WorldTileCoords { x, y, z })
}

async fn map_on(backends: Option<Backends>, style: Style) -> HeadlessMap {
    let size = PhysicalSize::new(SIZE, SIZE).expect("size");
    let kernel = create_kernel(size, None, None, None).expect("kernel");
    let window = kernel.map_window_config().create().expect("window");
    let renderer = RendererBuilder::new()
        .with_wgpu_settings(WgpuSettings {
            backends,
            ..WgpuSettings::default()
        })
        .build()
        .initialize_headless::<HeadlessMapWindowConfig>(&window)
        .await
        .expect("renderer");
    vector_map(style, kernel, renderer)
}

/// The depth pass and each colour pass compute the same positions in shaders of their own. Direct3D
/// runs on Windows also where another backend is the default, because there a debug build compiles
/// shaders without optimisation, and equal expressions may then round differently.
#[test]
fn the_ground_does_not_show_through_buildings_that_stand_wall_to_wall() {
    crate::headless::map::test_async::run_async(async {
        let mut backends = vec![WgpuSettings::default().backends];
        if cfg!(windows) {
            backends.push(Some(Backends::DX12));
        }
        let height = json!(["get", "height"]);
        let by_elevation = json!([
            "interpolate",
            ["linear"],
            ["elevation"],
            0,
            "#00ff00",
            20,
            "#00ff00"
        ]);
        for paint in [
            // One height for all buildings of a layer packs their vertices.
            json!({"fill-extrusion-color": "#00ff00"}),
            json!({"fill-extrusion-color": "#00ff00", "fill-extrusion-height": height}),
            json!({"fill-extrusion-pattern": "green", "fill-extrusion-height": height}),
            json!({"fill-extrusion-color": by_elevation, "fill-extrusion-height": height}),
        ] {
            for projection in ["mercator", "vertical-perspective"] {
                for backends in &backends {
                    let style = city_style(&paint, projection);
                    let data = city(&style);
                    let mut map = map_on(*backends, style).await;
                    map.render_frames_with_terrain(data, vec![], vec![], 6)
                        .expect("frames");
                    let pixels = read_frame_rgba(&map, SIZE, SIZE);
                    let (pixels, _) = pixels.as_chunks::<4>();
                    let ground = pixels.iter().filter(|p| p[2] > 40).count();
                    assert_eq!(ground, 0, "{projection} on {backends:?}, {paint}");
                }
            }
        }
    })
}
