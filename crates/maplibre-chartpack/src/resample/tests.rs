use std::io::Cursor;

use super::*;
use crate::{
    format::{Body, ChartMeta, PackMetadata, Samples, TileKey},
    projection::{ChartProjection, Ellipsoid, LambertConformalConic, PolarStereographic},
    pyramid::{write_chart, Plane},
    reader::PackReader,
    writer::PackWriter,
};

const T: u32 = 64;
const CLEAR: u8 = 0;

/// Distinct opaque colour per index, so a sampled colour identifies its source index.
fn palette() -> Vec<[u8; 4]> {
    (0..=255u8)
        .map(|i| [i, 255 - i, i.wrapping_mul(7), 255])
        .collect()
}

/// Blocks of 16 px, each a distinct index in 1..=250, with a 10 px transparent collar.
fn block_plane(width: u32, height: u32) -> Plane {
    let mut indices = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let collar = x < 10 || y < 10 || x >= width - 10 || y >= height - 10;
            indices.push(if collar {
                CLEAR
            } else {
                1 + ((x / 16 + (y / 16) * 7) % 250) as u8
            });
        }
    }
    Plane {
        width,
        height,
        indices,
    }
}

struct Source {
    projection: ChartProjection,
    origin_m: [f64; 2],
    pixel_m: f64,
    plane: Plane,
    bounds_deg: [f64; 4],
}

fn pack(sources: Vec<Source>) -> PackReader<Cursor<Vec<u8>>> {
    let mut writer = PackWriter::new(Cursor::new(Vec::new())).unwrap();
    let mut charts = Vec::new();
    for (i, s) in sources.into_iter().enumerate() {
        let levels = write_chart(
            &mut writer,
            i,
            s.plane,
            T,
            &Samples::Palette { colours: palette() },
            Some(CLEAR),
        )
        .unwrap();
        charts.push(ChartMeta {
            id: format!("c{i}"),
            name: format!("Chart {i}"),
            projection: s.projection,
            origin_m: s.origin_m,
            pixel_size_m: [s.pixel_m, -s.pixel_m],
            tile_size: T,
            samples: Samples::Palette { colours: palette() },
            transparent_index: Some(CLEAR),
            bounds_deg: s.bounds_deg,
            levels,
        });
    }
    let meta = PackMetadata {
        title: "test".into(),
        attribution: String::new(),
        body: Body::earth(),
        provenance: serde_json::Value::Null,
        bounds_deg: [-180.0, -85.0, 180.0, 85.0],
        min_zoom: 0,
        max_zoom: 12,
        charts,
    };
    let bytes = writer.finish(&meta).unwrap().into_inner();
    PackReader::open(Cursor::new(bytes)).unwrap()
}

fn render_tile(reader: &mut PackReader<Cursor<Vec<u8>>>, tile: OutputTile) -> Option<Vec<u8>> {
    let meta = reader.metadata().clone();
    let plans = plan(&meta, &tile);
    let mut tiles = DecodedTiles::new();
    for p in &plans {
        for key in p.tiles() {
            tiles.insert(key, reader.tile(key).unwrap());
        }
    }
    render(&meta, &tile, &plans, &tiles)
}

/// Checks output pixels whose source sample lies well inside one 16 px block of chart 0.
fn assert_samples_match(
    rendered: &[u8],
    tile: OutputTile,
    source: (&ChartProjection, [f64; 2], f64, &Plane),
) -> usize {
    let (projection, origin, pixel_m, plane) = source;
    let colours = palette();
    let mut checked = 0;
    for py in (0..tile.size).step_by(7) {
        for px in (0..tile.size).step_by(7) {
            let (lon, lat) = tile.lon_lat(f64::from(px) + 0.5, f64::from(py) + 0.5);
            let (x, y) = projection.forward(lon, lat);
            let (sx, sy) = ((x - origin[0]) / pixel_m, (origin[1] - y) / pixel_m);
            let (fx, fy) = (sx.rem_euclid(16.0), sy.rem_euclid(16.0));
            if !(2.0..14.0).contains(&fx) || !(2.0..14.0).contains(&fy) || sx < 0.0 || sy < 0.0 {
                continue;
            }
            let (ix, iy) = (sx as u32, sy as u32);
            if ix >= plane.width || iy >= plane.height {
                continue;
            }
            let index = plane.indices[(iy * plane.width + ix) as usize];
            if index == CLEAR || (fx - 8.0).abs() > 5.0 {
                continue;
            }
            let at = ((py * tile.size + px) * 4) as usize;
            assert_eq!(
                &rendered[at..at + 4],
                &colours[index as usize][..],
                "pixel {px},{py}"
            );
            checked += 1;
        }
    }
    checked
}

#[test]
fn stored_tiles_round_trip_exactly() {
    let plane = block_plane(300, 200);
    let lcc = ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
        lat0_deg: 42.0,
        lon0_deg: -73.0,
        lat1_deg: 46.0,
        lat2_deg: 41.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::GRS80,
    });
    let mut reader = pack(vec![Source {
        projection: lcc,
        origin_m: [0.0, 0.0],
        pixel_m: 40.0,
        plane: plane.clone(),
        bounds_deg: [-74.0, 40.0, -72.0, 43.0],
    }]);
    let tiles = crate::pyramid::cut_tiles(&plane, T, crate::pyramid::Padding::Value(CLEAR));
    let cols = plane.width.div_ceil(T);
    for (i, expected) in tiles.iter().enumerate() {
        let key = TileKey {
            chart: 0,
            level: 0,
            col: i as u32 % cols,
            row: i as u32 / cols,
        };
        assert_eq!(&reader.tile(key).unwrap()[..], &expected[..]);
    }
    assert!(reader.metadata().charts[0].levels.len() >= 3);
}

#[test]
fn lambert_chart_resamples_to_the_projected_source_pixel() {
    let projection = ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
        lat0_deg: 42.0,
        lon0_deg: -73.0,
        lat1_deg: 46.0,
        lat2_deg: 41.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::GRS80,
    });
    let (x0, y0) = projection.forward(-73.2, 42.2);
    let plane = block_plane(640, 640);
    let mut reader = pack(vec![Source {
        projection,
        origin_m: [x0, y0],
        pixel_m: 20.0,
        plane: plane.clone(),
        bounds_deg: [-73.3, 42.0, -72.9, 42.3],
    }]);
    let tile = OutputTile {
        z: 14,
        x: 4865,
        y: 6074,
        size: 256,
    };
    let rendered = render_tile(&mut reader, tile).expect("tile covered");
    let checked = assert_samples_match(&rendered, tile, (&projection, [x0, y0], 20.0, &plane));
    assert!(checked > 100, "only {checked} pixels checked");
}

fn polar_chart() -> (ChartProjection, [f64; 2], Plane) {
    let projection = ChartProjection::PolarStereographic(PolarStereographic {
        lat_ts_deg: 70.0,
        scale_factor: 1.0,
        lon0_deg: -45.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::WGS84,
    });
    (
        projection,
        [-1_200_000.0, 1_200_000.0],
        block_plane(800, 800),
    )
}

#[test]
fn polar_stereographic_chart_renders_on_both_sides_of_the_antimeridian() {
    let (projection, origin, plane) = polar_chart();
    let mut reader = pack(vec![Source {
        projection,
        origin_m: origin,
        pixel_m: 3000.0,
        plane: plane.clone(),
        bounds_deg: [-180.0, 78.0, 180.0, 90.0],
    }]);
    for x in [0, 7] {
        let tile = OutputTile {
            z: 3,
            x,
            y: 0,
            size: 256,
        };
        let rendered = render_tile(&mut reader, tile).expect("polar tile covered");
        let checked = assert_samples_match(&rendered, tile, (&projection, origin, 3000.0, &plane));
        assert!(checked > 20, "tile x={x}: only {checked} pixels checked");
    }
}

#[test]
fn collars_are_transparent_and_reveal_the_chart_beneath() {
    let (projection, origin, plane) = polar_chart();
    let mut under = plane.clone();
    under.indices.iter_mut().for_each(|v| *v = 251);
    let mut reader = pack(vec![
        Source {
            projection,
            origin_m: origin,
            pixel_m: 3000.0,
            plane: under,
            bounds_deg: [-180.0, 78.0, 180.0, 90.0],
        },
        Source {
            projection,
            origin_m: origin,
            pixel_m: 3000.0,
            plane,
            bounds_deg: [-180.0, 78.0, 180.0, 90.0],
        },
    ]);
    let tile = OutputTile {
        z: 3,
        x: 2,
        y: 0,
        size: 256,
    };
    let rendered = render_tile(&mut reader, tile).expect("covered");
    let under_colour = palette()[251];
    let shows_under = rendered
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| *p == &under_colour[..])
        .count();
    assert!(
        shows_under > 0,
        "the collar of the top chart must reveal the chart beneath"
    );
}

#[test]
fn tiles_outside_every_chart_render_nothing() {
    let (projection, origin, plane) = polar_chart();
    let mut reader = pack(vec![Source {
        projection,
        origin_m: origin,
        pixel_m: 3000.0,
        plane,
        bounds_deg: [-180.0, 78.0, 180.0, 90.0],
    }]);
    assert!(render_tile(
        &mut reader,
        OutputTile {
            z: 3,
            x: 2,
            y: 4,
            size: 256
        }
    )
    .is_none());
}

/// A grey Mars mosaic sheet centred on 180°, 20° wide, with every grey level in use and no
/// transparent value: both sides of the antimeridian come out of it, in grey.
#[test]
fn grey_mars_sheet_across_the_antimeridian_without_transparency() {
    let projection = ChartProjection::Equirectangular(crate::projection::Equirectangular {
        lat_ts_deg: 0.0,
        lat0_deg: 0.0,
        lon0_deg: 180.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::MARS_IAU2015,
    });
    let degree_m = 3_396_190.0_f64.to_radians();
    let pixel_m = degree_m / 32.0;
    let (w, h) = (640u32, 320u32);
    let indices = (0..w * h)
        .map(|i| ((i % w) / 16 + (i / w) / 16 * 7) as u8)
        .collect();
    let plane = Plane {
        width: w,
        height: h,
        indices,
    };
    let origin = [-10.0 * degree_m, 5.0 * degree_m];
    let mut writer = PackWriter::new(Cursor::new(Vec::new())).unwrap();
    let levels = write_chart(&mut writer, 0, plane.clone(), T, &Samples::Gray8, None).unwrap();
    let meta = PackMetadata {
        title: "mars".into(),
        attribution: String::new(),
        body: Body::mars(),
        provenance: serde_json::Value::Null,
        bounds_deg: [170.0, -5.0, 190.0, 5.0],
        min_zoom: 0,
        max_zoom: 8,
        charts: vec![ChartMeta {
            id: "m".into(),
            name: "m".into(),
            projection,
            origin_m: origin,
            pixel_size_m: [pixel_m, -pixel_m],
            tile_size: T,
            samples: Samples::Gray8,
            transparent_index: None,
            bounds_deg: [170.0, -5.0, 190.0, 5.0],
            levels,
        }],
    };
    assert!(meta.body.admits(&Ellipsoid::MARS_IAU2015));
    let bytes = writer.finish(&meta).unwrap().into_inner();
    let mut reader = PackReader::open(Cursor::new(bytes)).unwrap();
    for x in [0u32, 63] {
        let tile = OutputTile {
            z: 6,
            x,
            y: 31,
            size: 256,
        };
        let rendered = render_tile(&mut reader, tile).expect("both sides of 180° are covered");
        let mut checked = 0;
        for py in (0..tile.size).step_by(9) {
            for px in (0..tile.size).step_by(9) {
                let (lon, lat) = tile.lon_lat(f64::from(px) + 0.5, f64::from(py) + 0.5);
                let (px_m, py_m) = meta.charts[0].projection.forward(lon, lat);
                let (sx, sy) = ((px_m - origin[0]) / pixel_m, (origin[1] - py_m) / pixel_m);
                let (fx, fy) = (sx.rem_euclid(16.0), sy.rem_euclid(16.0));
                if sx < 0.0
                    || sy < 0.0
                    || sx >= f64::from(w)
                    || sy >= f64::from(h)
                    || !(3.0..13.0).contains(&fx)
                    || !(3.0..13.0).contains(&fy)
                {
                    continue;
                }
                let grey = plane.indices[(sy as u32 * w + sx as u32) as usize];
                let at = ((py * tile.size + px) * 4) as usize;
                assert_eq!(
                    &rendered[at..at + 4],
                    &[grey, grey, grey, 255],
                    "tile {x} pixel {px},{py}"
                );
                checked += 1;
            }
        }
        assert!(checked > 30, "tile {x}: only {checked} checked");
    }
}

/// Two seamless grey sheets of a size that is no whole number of tiles, abutting on a meridian
/// that falls inside a tile: along their shared edge every rendered pixel keeps the sheets' grey,
/// with no dark or see-through seam.
#[test]
fn abutting_grey_sheets_meet_without_a_seam() {
    let degree_m = 3_396_190.0_f64.to_radians();
    let pixel_m = degree_m / 50.0;
    let (w, h) = (250u32, 300u32);
    let mut writer = PackWriter::new(Cursor::new(Vec::new())).unwrap();
    let mut charts = Vec::new();
    for (i, west) in [0.0_f64, 5.0].into_iter().enumerate() {
        let plane = Plane {
            width: w,
            height: h,
            indices: vec![140; (w * h) as usize],
        };
        let levels = write_chart(&mut writer, i, plane, T, &Samples::Gray8, None).unwrap();
        charts.push(ChartMeta {
            id: format!("s{i}"),
            name: format!("s{i}"),
            projection: ChartProjection::Equirectangular(crate::projection::Equirectangular {
                lat_ts_deg: 0.0,
                lat0_deg: 0.0,
                lon0_deg: 0.0,
                false_easting_m: 0.0,
                false_northing_m: 0.0,
                ellipsoid: Ellipsoid::MARS_IAU2015,
            }),
            origin_m: [west * degree_m, 3.0 * degree_m],
            pixel_size_m: [pixel_m, -pixel_m],
            tile_size: T,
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
    let bytes = writer.finish(&meta).unwrap().into_inner();
    let mut reader = PackReader::open(Cursor::new(bytes)).unwrap();
    let tile = OutputTile {
        z: 8,
        x: 131,
        y: 127,
        size: 256,
    };
    let (west, _) = tile.lon_lat(0.0, 0.0);
    let (east, _) = tile.lon_lat(256.0, 0.0);
    assert!(
        west < 5.0 && 5.0 < east,
        "tile must straddle the shared meridian"
    );
    let rendered = render_tile(&mut reader, tile).expect("covered");
    for px in rendered.as_chunks::<4>().0 {
        assert_eq!(px, &[140, 140, 140, 255], "seam pixel");
    }
}
