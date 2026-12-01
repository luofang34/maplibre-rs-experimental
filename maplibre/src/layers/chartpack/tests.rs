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
    let layer = ChartpackLayer::open("chart", pack).unwrap();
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

/// With `CHARTPACK_REVIEW_PACK=<pack>` and `CHARTPACK_REVIEW_DIR=<dir>`, renders review images of
/// a real pack; without them it does nothing.
#[test]
fn review_images_of_a_real_pack_when_requested() {
    let (Some(pack), Some(dir)) = (
        std::env::var_os("CHARTPACK_REVIEW_PACK"),
        std::env::var_os("CHARTPACK_REVIEW_DIR"),
    ) else {
        return;
    };
    let views = [
        (
            "ny-globe-z10",
            View {
                projection: "vertical-perspective",
                centre: [-73.9, 40.75],
                zoom: 10.0,
                pitch: 0.0,
                size: 1024,
            },
        ),
        (
            "ny-globe-z12-pitch",
            View {
                projection: "vertical-perspective",
                centre: [-73.9, 40.75],
                zoom: 12.0,
                pitch: 55.0,
                size: 1024,
            },
        ),
        (
            "conus-globe-z4",
            View {
                projection: "vertical-perspective",
                centre: [-98.0, 39.0],
                zoom: 3.6,
                pitch: 0.0,
                size: 1024,
            },
        ),
        (
            "alaska-globe-z5",
            View {
                projection: "vertical-perspective",
                centre: [-152.0, 66.0],
                zoom: 4.6,
                pitch: 0.0,
                size: 1024,
            },
        ),
        (
            "aleutians-antimeridian",
            View {
                projection: "vertical-perspective",
                centre: [179.5, 52.0],
                zoom: 6.0,
                pitch: 0.0,
                size: 1024,
            },
        ),
        (
            "ny-flat-z9",
            View {
                projection: "mercator",
                centre: [-73.9, 40.75],
                zoom: 9.0,
                pitch: 0.0,
                size: 1024,
            },
        ),
    ];
    for (name, view) in views {
        let rgba = render(std::path::Path::new(&pack), &view);
        let file =
            std::fs::File::create(std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), view.size, view.size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgba)
            .unwrap();
    }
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

/// A grey Moon mosaic sheet (IAU 2015 sphere, equirectangular, no transparent value) drawn on a
/// Moon-sized globe; the same pack on an Earth-sized globe is refused, not misdrawn.
#[test]
fn grey_moon_sheet_draws_on_the_moon_and_not_on_earth() {
    use maplibre_chartpack::projection::Equirectangular;
    let projection = ChartProjection::Equirectangular(Equirectangular {
        lat_ts_deg: 0.0,
        lat0_deg: 0.0,
        lon0_deg: 0.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::MOON_IAU2015,
    });
    let (w, h) = (1024u32, 1024u32);
    let path =
        std::env::temp_dir().join(format!("chartpack-moon-{}.chartpack", std::process::id()));
    let mut writer =
        PackWriter::new(BufWriter::new(std::fs::File::create(&path).unwrap())).unwrap();
    let plane = Plane {
        width: w,
        height: h,
        indices: vec![180; (w * h) as usize],
    };
    let levels = write_chart(&mut writer, 0, plane, 256, &Samples::Gray8, None).unwrap();
    let degree_m = 1_737_400.0_f64.to_radians();
    let meta = PackMetadata {
        title: "moon".into(),
        attribution: String::new(),
        body: Body::moon(),
        provenance: serde_json::Value::Null,
        bounds_deg: [18.0, -2.0, 28.0, 8.0],
        min_zoom: 0,
        max_zoom: 10,
        charts: vec![ChartMeta {
            id: "moon".into(),
            name: "Moon".into(),
            projection,
            origin_m: [18.0 * degree_m, 8.0 * degree_m],
            pixel_size_m: [10.0 * degree_m / 1024.0, -10.0 * degree_m / 1024.0],
            tile_size: 256,
            samples: Samples::Gray8,
            transparent_index: None,
            bounds_deg: [18.0, -2.0, 28.0, 8.0],
            levels,
        }],
    };
    writer.finish(&meta).unwrap();
    let view = View {
        projection: "vertical-perspective",
        centre: [23.0, 3.0],
        zoom: 6.0,
        pitch: 0.0,
        size: SIZE,
    };
    let moon_body = crate::projection::body::Body {
        radius_meters: 1_737_400.0,
        highest_ground_meters: 10_786.0,
        lowest_ground_meters: -9_118.0,
    };
    let moon = render_on(&path, &view, moon_body);
    let earth = render(&path, &view);
    std::fs::remove_file(&path).ok();
    let at = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    assert_eq!(
        &moon[at..at + 4],
        &[180, 180, 180, 255],
        "grey sheet at the view centre on the Moon"
    );
    assert_eq!(
        &earth[at..at + 3],
        &[0, 0, 0],
        "a Moon pack must not draw on Earth"
    );
}

/// Two seamless grey Mars sheets whose size is no whole number of tiles, meeting at the view
/// centre: a row across the meeting line is the sheets' grey throughout on the globe.
#[test]
fn abutting_grey_sheets_meet_without_a_seam_on_the_globe() {
    use maplibre_chartpack::projection::Equirectangular;
    let degree_m = 3_396_190.0_f64.to_radians();
    let pixel_m = degree_m / 50.0;
    let (w, h) = (250u32, 300u32);
    let path =
        std::env::temp_dir().join(format!("chartpack-seam-{}.chartpack", std::process::id()));
    let mut writer =
        PackWriter::new(BufWriter::new(std::fs::File::create(&path).unwrap())).unwrap();
    let mut charts = Vec::new();
    for (i, west) in [0.0_f64, 5.0].into_iter().enumerate() {
        let plane = Plane {
            width: w,
            height: h,
            indices: vec![140; (w * h) as usize],
        };
        let levels = write_chart(&mut writer, i, plane, 256, &Samples::Gray8, None).unwrap();
        charts.push(ChartMeta {
            id: format!("s{i}"),
            name: format!("s{i}"),
            projection: ChartProjection::Equirectangular(Equirectangular {
                lat_ts_deg: 0.0,
                lat0_deg: 0.0,
                lon0_deg: 0.0,
                false_easting_m: 0.0,
                false_northing_m: 0.0,
                ellipsoid: Ellipsoid::MARS_IAU2015,
            }),
            origin_m: [west * degree_m, 3.0 * degree_m],
            pixel_size_m: [pixel_m, -pixel_m],
            tile_size: 256,
            samples: Samples::Gray8,
            transparent_index: None,
            bounds_deg: [west, -3.0, west + 5.0, 3.0],
            levels,
        });
    }
    let meta = PackMetadata {
        title: "seam".into(),
        attribution: String::new(),
        body: Body::mars(),
        provenance: serde_json::Value::Null,
        bounds_deg: [0.0, -3.0, 10.0, 3.0],
        min_zoom: 0,
        max_zoom: 10,
        charts,
    };
    writer.finish(&meta).unwrap();
    let mars = crate::projection::body::Body {
        radius_meters: 3_396_190.0,
        highest_ground_meters: 21_229.0,
        lowest_ground_meters: -8_200.0,
    };
    let view = View {
        projection: "vertical-perspective",
        centre: [5.0, 0.0],
        zoom: 8.0,
        pitch: 0.0,
        size: SIZE,
    };
    let rgba = render_on(&path, &view, mars);
    std::fs::remove_file(&path).ok();
    let row = SIZE / 2;
    for x in SIZE / 4..SIZE * 3 / 4 {
        let at = ((row * SIZE + x) * 4) as usize;
        assert_eq!(
            &rgba[at..at + 4],
            &[140, 140, 140, 255],
            "pixel {x} across the shared meridian"
        );
    }
}
