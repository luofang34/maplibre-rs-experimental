use std::{io::BufWriter, path::PathBuf, time::Duration};

use maplibre_chartpack::{
    format::{Body, ChartMeta, PackMetadata, Samples},
    projection::{ChartProjection, Ellipsoid, LambertConformalConic},
    pyramid::{write_chart, Plane},
    writer::PackWriter,
};

use super::*;
use crate::{
    background::BackgroundPlugin,
    headless::{
        create_headless_renderer,
        map::{
            readback::{FrameReadback, PixelLayout},
            HeadlessMap,
        },
    },
    map::RenderPlugin,
    style::Style,
};

const COLOUR: [u8; 4] = [200, 30, 40, 255];
const SIZE: u32 = 128;

/// A Lambert chart 200 km square around 40°N 74°W, all one colour inside a transparent collar.
fn write_pack(name: &str) -> PathBuf {
    let projection = ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
        lat0_deg: 40.0,
        lon0_deg: -74.0,
        lat1_deg: 38.0,
        lat2_deg: 42.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::GRS80,
    });
    let (w, h) = (2000u32, 2000u32);
    let indices = (0..w * h)
        .map(|i| if i % w < 8 || i / w < 8 { 0 } else { 7 })
        .collect();
    let mut palette = vec![[0u8, 0, 0, 255]; 256];
    palette[7] = COLOUR;
    let path = std::env::temp_dir().join(format!("{name}-{}.chartpack", std::process::id()));
    let mut writer =
        PackWriter::new(BufWriter::new(std::fs::File::create(&path).unwrap())).unwrap();
    let levels = write_chart(
        &mut writer,
        0,
        Plane {
            width: w,
            height: h,
            indices,
        },
        256,
        &Samples::Palette {
            colours: palette.clone(),
        },
        Some(0),
    )
    .unwrap();
    let meta = PackMetadata {
        title: "test".into(),
        attribution: String::new(),
        body: Body::earth(),
        provenance: serde_json::Value::Null,
        bounds_deg: [-75.2, 39.1, -72.8, 40.9],
        min_zoom: 0,
        max_zoom: 12,
        charts: vec![ChartMeta {
            id: "c".into(),
            name: "c".into(),
            projection,
            origin_m: [-100_000.0, 100_000.0],
            pixel_size_m: [100.0, -100.0],
            tile_size: 256,
            samples: Samples::Palette { colours: palette },
            transparent_index: Some(0),
            bounds_deg: [-75.2, 39.1, -72.8, 40.9],
            levels,
        }],
    };
    writer.finish(&meta).unwrap();
    path
}

struct View<'a> {
    projection: &'a str,
    centre: [f64; 2],
    zoom: f64,
    pitch: f64,
    size: u32,
}

/// The iPad app's camera: free-globe navigation moved by `jump_to`, as `render_orbit` does.
#[derive(Clone, Copy)]
struct Orbit {
    pitch: f64,
    bearing: f64,
}

thread_local! {
    static ORBIT: std::cell::Cell<Option<Orbit>> = const { std::cell::Cell::new(None) };
}

/// Renders `pack` alone over black on Earth and returns RGBA8 pixels.
fn render(pack: &std::path::Path, view: &View<'_>) -> Vec<u8> {
    render_on(pack, view, crate::projection::body::Body::EARTH)
}

/// Renders `pack` alone over black on `body` and returns RGBA8 pixels.
fn render_on(
    pack: &std::path::Path,
    view: &View<'_>,
    body: crate::projection::body::Body,
) -> Vec<u8> {
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": view.centre,
        "zoom": view.zoom,
        "pitch": view.pitch,
        "projection": { "type": view.projection },
        "sources": {},
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "#000000" } },
            { "id": "chart", "type": "custom" }
        ]
    }))
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer(view.size, view.size, None))
        .unwrap();
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![Box::new(RenderPlugin), Box::new(BackgroundPlugin)],
    )
    .unwrap();
    map.set_body(body);
    if let Some(orbit) = ORBIT.with(std::cell::Cell::get) {
        map.clear_external_view();
        map.set_navigation_mode(crate::render::view_state::NavigationMode::FreeGlobe)
            .unwrap();
        map.jump_to(crate::render::view_state::CameraOptions {
            center: Some(crate::coords::LatLon::new(view.centre[1], view.centre[0])),
            zoom: Some(view.zoom),
            pitch: Some(cgmath::Deg(orbit.pitch)),
            bearing: Some(cgmath::Deg(orbit.bearing)),
            ..Default::default()
        })
        .unwrap();
    }
    let layer = ChartpackLayer::open("chart", &[pack]).unwrap();
    let wait = layer.idle_waiter();
    map.register_custom_layer(layer);
    for _ in 0..24 {
        map.run_frame().unwrap();
        assert!(wait(Duration::from_secs(30)), "tiles did not decode");
    }
    map.run_frame().unwrap();
    let mut readback = FrameReadback::new(&map, view.size, view.size);
    let mut rgba = vec![0_u8; readback.frame_len(PixelLayout::Rgba8)];
    readback
        .read_into_blocking(
            &map,
            map.head_texture().unwrap(),
            PixelLayout::Rgba8,
            &mut rgba,
        )
        .unwrap();
    rgba
}

fn centre_pixel(projection: &str, name: &str) -> [u8; 4] {
    let path = write_pack(name);
    let view = View {
        projection,
        centre: [-74.0, 40.0],
        zoom: 8.0,
        pitch: 0.0,
        size: SIZE,
    };
    let rgba = render(&path, &view);
    std::fs::remove_file(&path).ok();
    let at = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

/// A polar stereographic chart 2400 km square centred on the North Pole, one colour throughout.
fn write_polar_pack(name: &str) -> PathBuf {
    let projection =
        ChartProjection::PolarStereographic(maplibre_chartpack::projection::PolarStereographic {
            lat_ts_deg: 70.0,
            scale_factor: 1.0,
            lon0_deg: -45.0,
            false_easting_m: 0.0,
            false_northing_m: 0.0,
            ellipsoid: Ellipsoid::WGS84,
        });
    let (w, h) = (800u32, 800u32);
    let mut palette = vec![[0u8, 0, 0, 255]; 256];
    palette[7] = COLOUR;
    let path = std::env::temp_dir().join(format!("{name}-{}.chartpack", std::process::id()));
    let mut writer =
        PackWriter::new(BufWriter::new(std::fs::File::create(&path).unwrap())).unwrap();
    let plane = Plane {
        width: w,
        height: h,
        indices: vec![7; (w * h) as usize],
    };
    let levels = write_chart(
        &mut writer,
        0,
        plane,
        256,
        &Samples::Palette {
            colours: palette.clone(),
        },
        Some(0),
    )
    .unwrap();
    let meta = PackMetadata {
        title: "polar".into(),
        attribution: String::new(),
        body: Body::earth(),
        provenance: serde_json::Value::Null,
        bounds_deg: [-180.0, 78.0, 180.0, 90.0],
        min_zoom: 0,
        max_zoom: 8,
        charts: vec![ChartMeta {
            id: "arctic".into(),
            name: "Arctic".into(),
            projection,
            origin_m: [-1_200_000.0, 1_200_000.0],
            pixel_size_m: [3000.0, -3000.0],
            tile_size: 256,
            samples: Samples::Palette { colours: palette },
            transparent_index: Some(0),
            bounds_deg: [-180.0, 78.0, 180.0, 90.0],
            levels,
        }],
    };
    writer.finish(&meta).unwrap();
    path
}

#[test]
fn polar_chart_covers_the_pole_on_the_globe() {
    let path = write_polar_pack("chartpack-polar");
    let view = View {
        projection: "vertical-perspective",
        centre: [30.0, 89.0],
        zoom: 4.0,
        pitch: 0.0,
        size: SIZE,
    };
    let rgba = render(&path, &view);
    std::fs::remove_file(&path).ok();
    let at = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    assert_eq!(
        &rgba[at..at + 4],
        &COLOUR[..],
        "the chart must cover the view centre at 89°N"
    );
}

#[test]
fn chart_is_drawn_at_its_projected_place_on_the_flat_map() {
    assert_eq!(centre_pixel("mercator", "chartpack-flat"), COLOUR);
}

#[test]
fn chart_is_drawn_at_its_projected_place_on_the_globe() {
    assert_eq!(
        centre_pixel("vertical-perspective", "chartpack-globe"),
        COLOUR
    );
}

mod bodies;
mod globe_tiles;
mod review;
mod terrain_drape;
