use std::io::Cursor;

use maplibre_chartpack::{
    format::{Body, ChartMeta, PackMetadata, Samples},
    projection::{ChartProjection, Ellipsoid, PolarStereographic},
    pyramid::{write_chart, Plane},
    writer::PackWriter,
};

use super::*;
use crate::io::{formats::pmtiles::tests::ArchiveServer, source_client::ResourceKind};

const PACK: &str = "https://charts.invalid/arctic.chartpack";

/// One polar stereographic chart of 1000 km around the North Pole: blocks of distinct opaque
/// indices with a transparent collar.
fn polar_pack() -> Vec<u8> {
    let (w, h) = (800u32, 800u32);
    let indices = (0..h)
        .flat_map(|y| {
            (0..w).map(move |x| {
                if x < 10 || y < 10 || x >= w - 10 || y >= h - 10 {
                    0
                } else {
                    1 + ((x / 16 + (y / 16) * 7) % 250) as u8
                }
            })
        })
        .collect();
    let palette: Vec<[u8; 4]> = (0..=255u8).map(|i| [i, 255 - i, 40, 255]).collect();
    let mut writer = PackWriter::new(Cursor::new(Vec::new())).unwrap();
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
        title: "Arctic".into(),
        attribution: "test".into(),
        body: Body::earth(),
        provenance: serde_json::Value::Null,
        bounds_deg: [-180.0, 78.0, 180.0, 90.0],
        min_zoom: 0,
        max_zoom: 6,
        charts: vec![ChartMeta {
            id: "arctic".into(),
            name: "Arctic".into(),
            projection: ChartProjection::PolarStereographic(PolarStereographic {
                lat_ts_deg: 70.0,
                scale_factor: 1.0,
                lon0_deg: -45.0,
                false_easting_m: 0.0,
                false_northing_m: 0.0,
                ellipsoid: Ellipsoid::WGS84,
            }),
            origin_m: [-1_200_000.0, 1_200_000.0],
            pixel_size_m: [3000.0, -3000.0],
            tile_size: 256,
            samples: Samples::Palette { colours: palette },
            transparent_index: Some(0),
            bounds_deg: [-180.0, 78.0, 180.0, 90.0],
            levels,
        }],
    };
    writer.finish(&meta).unwrap().into_inner()
}

fn fetch(reader: &ChartpackReader, server: &ArchiveServer, url: &str) -> Vec<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let request = ChartpackUrl::parse(url).unwrap();
    let base = HttpRequest::new(url, ResourceKind::Unknown);
    runtime
        .block_on(reader.fetch_with_context(server, &base, NetworkStatus::Online, request))
        .unwrap()
}

#[test]
fn urls_name_a_pack_or_one_of_its_tiles() {
    assert_eq!(ChartpackUrl::parse("https://a.invalid/1/2/3"), None);
    assert_eq!(
        ChartpackUrl::parse("chartpack://file:///charts/s.chartpack"),
        Some(ChartpackUrl::Archive("file:///charts/s.chartpack".into()))
    );
    assert_eq!(
        ChartpackUrl::parse("chartpack://file:///charts/s.chartpack/4/5/6"),
        Some(ChartpackUrl::Tile {
            archive: "file:///charts/s.chartpack".into(),
            z: 4,
            x: 5,
            y: 6
        })
    );
}

#[test]
fn tile_json_points_back_at_the_pack() {
    let server = ArchiveServer::new(polar_pack());
    let reader = ChartpackReader::default();
    let json: serde_json::Value =
        serde_json::from_slice(&fetch(&reader, &server, &format!("chartpack://{PACK}"))).unwrap();
    assert_eq!(
        json["tiles"][0],
        format!("chartpack://{PACK}/{{z}}/{{x}}/{{y}}")
    );
    assert_eq!(json["tileSize"], TILE_PIXELS);
    assert_eq!(json["bounds"][3], 85.0511);
}

#[test]
fn polar_tiles_render_as_raw_rgba_and_reuse_decoded_tiles() {
    let server = ArchiveServer::new(polar_pack());
    let reader = ChartpackReader::default();
    let body = fetch(&reader, &server, &format!("chartpack://{PACK}/3/7/0"));
    let image = crate::io::raw_rgba::decode(&body).expect("raw body");
    assert_eq!(image.dimensions(), (TILE_PIXELS, TILE_PIXELS));
    let opaque = image.pixels().filter(|p| p.0[3] == 255).count();
    assert!(
        opaque > 1000,
        "only {opaque} opaque pixels across the antimeridian"
    );
    let ranges_after_first = server.ranges.lock().unwrap().len();
    let again = fetch(&reader, &server, &format!("chartpack://{PACK}/3/7/0"));
    assert_eq!(again, body);
    assert_eq!(server.ranges.lock().unwrap().len(), ranges_after_first);
}

#[test]
fn tiles_outside_every_chart_have_an_empty_body() {
    let server = ArchiveServer::new(polar_pack());
    let reader = ChartpackReader::default();
    assert!(fetch(&reader, &server, &format!("chartpack://{PACK}/3/2/4")).is_empty());
}

/// With `CHARTPACK_EXPORT_PMTILES=<file>`, opens a `chartpack-export` archive through the
/// PMTiles reader every `pmtiles://` source uses and decodes one tile per zoom; without it this
/// does nothing.
#[test]
fn exported_pmtiles_open_as_an_ordinary_raster_source_when_requested() {
    let Some(path) = std::env::var_os("CHARTPACK_EXPORT_PMTILES") else {
        return;
    };
    use crate::io::pmtiles::{PmtilesReader, PmtilesUrl};
    let server = ArchiveServer::new(std::fs::read(path).unwrap());
    let reader = PmtilesReader::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let archive = "https://charts.invalid/export.pmtiles";
    let json = runtime
        .block_on(reader.fetch(&server, archive, PmtilesUrl::Archive(archive.into())))
        .unwrap();
    let tile_json: serde_json::Value = serde_json::from_slice(&json).unwrap();
    let (min, max) = (
        tile_json["minzoom"].as_u64().unwrap() as u8,
        tile_json["maxzoom"].as_u64().unwrap() as u8,
    );
    let bounds: Vec<f64> = tile_json["bounds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let mut decoded = 0;
    for z in min..=max {
        let n = f64::from(1u32 << z);
        let lon = (bounds[0] + bounds[2]) / 2.0;
        let lat = ((bounds[1] + bounds[3]) / 2.0).to_radians();
        let x = ((lon + 180.0) / 360.0 * n) as u32;
        let y = ((1.0 - lat.tan().asinh() / std::f64::consts::PI) / 2.0 * n) as u32;
        let Ok(bytes) = runtime.block_on(reader.fetch(
            &server,
            archive,
            PmtilesUrl::Tile {
                archive: archive.into(),
                z,
                x,
                y,
            },
        )) else {
            continue;
        };
        let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert!(
            image.pixels().any(|p| p.0[3] == 255),
            "z{z} tile has no opaque pixel"
        );
        decoded += 1;
    }
    assert!(decoded >= 3, "only {decoded} zooms decoded");
}
