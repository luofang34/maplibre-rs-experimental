//! Charts of other bodies: sheets drawn on their own globe, and refused on another.

use super::*;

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
