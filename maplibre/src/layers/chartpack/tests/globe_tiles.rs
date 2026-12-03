//! Globe tile selection: limb, backside culling and zoom-out stand-ins.

use super::*;

fn write_lambert_pack_at(name: &str, lon0: f64, lat0: f64, half_span_m: f64) -> PathBuf {
    let projection = ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
        lat0_deg: lat0,
        lon0_deg: lon0,
        lat1_deg: lat0 - 2.0,
        lat2_deg: lat0 + 2.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::GRS80,
    });
    let (w, h) = (512u32, 512u32);
    let indices = vec![7; (w * h) as usize];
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
        None,
    )
    .unwrap();
    let pixel_m = (2.0 * half_span_m) / f64::from(w);
    let deg_lat = (half_span_m / 6_378_137.0).to_degrees() * 1.25;
    let deg_lon = deg_lat / lat0.to_radians().cos().max(0.2);
    let bounds = [
        lon0 - deg_lon,
        lat0 - deg_lat,
        lon0 + deg_lon,
        lat0 + deg_lat,
    ];
    let meta = PackMetadata {
        title: "limb".into(),
        attribution: String::new(),
        body: Body::earth(),
        provenance: serde_json::Value::Null,
        bounds_deg: bounds,
        min_zoom: 0,
        max_zoom: 12,
        charts: vec![ChartMeta {
            id: "limb".into(),
            name: "limb".into(),
            projection,
            origin_m: [-half_span_m, half_span_m],
            pixel_size_m: [pixel_m, -pixel_m],
            tile_size: 256,
            samples: Samples::Palette { colours: palette },
            transparent_index: None,
            bounds_deg: bounds,
            levels,
        }],
    };
    writer.finish(&meta).unwrap();
    path
}

#[test]
fn globe_limb_chart_is_visible_to_the_horizon() {
    let path = write_lambert_pack_at("chartpack-limb-vis", -95.0, 38.0, 600_000.0);
    let view = View {
        projection: "vertical-perspective",
        centre: [-30.0, 38.0],
        zoom: 0.4,
        pitch: 0.0,
        size: 256,
    };
    let rgba = render(&path, &view);
    std::fs::remove_file(&path).ok();
    let lit = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 150 && px[1] < 80 && px[2] < 80)
        .count();
    assert!(
        lit > 20,
        "chart near the visible globe limb must render (lit={lit})"
    );
}

#[test]
fn globe_backside_chart_is_culled() {
    let path = write_lambert_pack_at("chartpack-limb-back", -95.0, 38.0, 300_000.0);
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [85.0, -38.0],
        "zoom": 1.0,
        "pitch": 0.0,
        "projection": { "type": "vertical-perspective" },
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
        .block_on(create_headless_renderer(128, 128, None))
        .unwrap();
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![Box::new(RenderPlugin), Box::new(BackgroundPlugin)],
    )
    .unwrap();
    let layer = ChartpackLayer::open("chart", &[&path]).unwrap();
    let progress = layer.load_progress();
    map.register_custom_layer(layer);
    map.run_frame().unwrap();
    std::fs::remove_file(&path).ok();
    assert_eq!(
        progress.wanted(),
        0,
        "chart on the back hemisphere must stay culled"
    );
}

#[test]
fn zoom_out_stand_in_falls_back_to_resident_children_and_eviction_pins_overview() {
    use maplibre_chartpack::format::{ChartMeta, LevelMeta, PackMetadata, Samples};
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
            projection: ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
                lat0_deg: 40.0,
                lon0_deg: -74.0,
                lat1_deg: 38.0,
                lat2_deg: 42.0,
                false_easting_m: 0.0,
                false_northing_m: 0.0,
                ellipsoid: Ellipsoid::GRS80,
            }),
            origin_m: [-100_000.0, 100_000.0],
            pixel_size_m: [100.0, -100.0],
            tile_size: 256,
            samples: Samples::Gray8,
            transparent_index: Some(0),
            bounds_deg: [-75.2, 39.1, -72.8, 40.9],
            levels: vec![
                LevelMeta {
                    width: 1024,
                    height: 1024,
                    cols: 4,
                    rows: 4,
                    first_entry: 0,
                },
                LevelMeta {
                    width: 512,
                    height: 512,
                    cols: 2,
                    rows: 2,
                    first_entry: 16,
                },
                LevelMeta {
                    width: 256,
                    height: 256,
                    cols: 1,
                    rows: 1,
                    first_entry: 20,
                },
            ],
        }],
    };
    let mut resident = HashSet::new();
    for row in 0..2 {
        for col in 0..2 {
            resident.insert(TileKey {
                chart: 0,
                level: 0,
                col,
                row,
            });
        }
    }
    let is_resident = |k: TileKey| resident.contains(&k);
    let wanted = TileKey {
        chart: 0,
        level: 1,
        col: 0,
        row: 0,
    };
    let mut draws = Vec::new();
    let mut seen = HashSet::new();
    collect_stand_ins_with(&meta, &is_resident, wanted, 1.0, &mut draws, &mut seen);
    assert_eq!(
        draws.len(),
        4,
        "zooming out before parent decode finishes must keep resident children instead of flashing black"
    );

    let overview = TileKey {
        chart: 0,
        level: 2,
        col: 0,
        row: 0,
    };
    let fine_a = TileKey {
        chart: 0,
        level: 0,
        col: 0,
        row: 0,
    };
    let fine_b = TileKey {
        chart: 0,
        level: 0,
        col: 1,
        row: 0,
    };
    let evicted = select_eviction_keys(
        &meta,
        [(overview, 1), (fine_a, 2), (fine_b, 3)].into_iter(),
        10,
        1,
    );
    assert!(
        !evicted.contains(&overview),
        "coarsest overview tile must stay pinned during LRU eviction"
    );
    assert_eq!(evicted, vec![fine_a, fine_b]);
}
