//! Tilted-camera, load-latency and opt-in real-pack review tests of the chart layer.

use super::*;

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

/// With `CHARTPACK_TILT_PACK=<pack>` and `CHARTPACK_TILT_OUT=<dir>`, renders the app's tilted
/// free-globe views of a real pack for review; without them it does nothing.
#[test]
fn tilted_views_of_a_real_pack_when_requested() {
    let (Some(pack), Some(dir)) = (
        std::env::var_os("CHARTPACK_TILT_PACK"),
        std::env::var_os("CHARTPACK_TILT_OUT"),
    ) else {
        return;
    };
    for (name, zoom, pitch, bearing) in [
        ("z9-p0", 9.0, 0.0, 0.0),
        ("z9-p60", 9.0, 60.0, 30.0),
        ("z9-p82", 9.0, 82.0, 30.0),
        ("z11-p82", 11.0, 82.0, 200.0),
        ("z7-p70", 7.0, 70.0, 0.0),
    ] {
        ORBIT.with(|o| o.set(Some(Orbit { pitch, bearing })));
        let view = View {
            projection: "vertical-perspective",
            centre: [-73.9, 40.75],
            zoom,
            pitch,
            size: 1024,
        };
        let rgba = render(std::path::Path::new(&pack), &view);
        image::save_buffer(
            std::path::Path::new(&dir).join(format!("{name}.png")),
            &rgba,
            1024,
            1024,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
    ORBIT.with(|o| o.set(None));
}

/// With `CHARTPACK_TILT_PACK=<pack>`, measures on a real pack at the iPad Pro 13" framebuffer
/// how many frames each jump takes to show only full-resolution tiles; without it does nothing.
#[test]
fn real_pack_jumps_at_ipad_size_when_requested() {
    let Some(pack) = std::env::var_os("CHARTPACK_TILT_PACK") else {
        return;
    };
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8, "center": [-73.9, 40.75], "zoom": 9.0,
        "projection": { "type": "vertical-perspective" }, "sources": {},
        "layers": [{ "id": "chart", "type": "custom" }]
    }))
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer(2752, 2064, None))
        .unwrap();
    let mut map = HeadlessMap::new(style, renderer, kernel, vec![Box::new(RenderPlugin)]).unwrap();
    let layer = ChartpackLayer::open("chart", &[std::path::Path::new(&pack)]).unwrap();
    let progress = layer.load_progress();
    map.register_custom_layer(layer);
    map.set_navigation_mode(crate::render::view_state::NavigationMode::FreeGlobe)
        .unwrap();
    for (lat, lon, zoom, pitch, bearing) in [
        (40.75, -73.9, 9.0, 0.0, 0.0),
        (39.7, -104.9, 10.0, 0.0, 0.0),
        (39.7, -104.9, 10.0, 70.0, 40.0),
        (64.8, -147.7, 8.0, 82.0, 200.0),
        (21.3, -157.9, 11.0, 30.0, 90.0),
    ] {
        map.jump_to(crate::render::view_state::CameraOptions {
            center: Some(crate::coords::LatLon::new(lat, lon)),
            zoom: Some(zoom),
            pitch: Some(cgmath::Deg(pitch)),
            bearing: Some(cgmath::Deg(bearing)),
            ..Default::default()
        })
        .unwrap();
        const MAX_JUMP_FRAMES: u32 = 3000;
        let mut frames: u32 = 0;
        loop {
            map.run_frame().unwrap();
            frames += 1;
            if frames % 20 == 0 {
                println!(
                    "  frame {frames}: wanted {} pending {}",
                    progress.wanted(),
                    progress.pending()
                );
            }
            if frames > 1 && progress.pending() == 0 {
                break;
            }
            assert!(
                frames < MAX_JUMP_FRAMES,
                "{lat},{lon}: still {} pending after {frames} frames",
                progress.pending()
            );
        }
        println!("jump to {lat},{lon} z{zoom} pitch {pitch}: sharp after {frames} frames");
    }
}

/// Frames until the layer reports no tile pending, drawing as fast as frames come and never
/// waiting for the decoders.
fn frames_until_settled(path: &std::path::Path) -> u32 {
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8, "center": [-74.0, 40.0], "zoom": 9.0,
        "projection": { "type": "vertical-perspective" }, "sources": {},
        "layers": [{ "id": "chart", "type": "custom" }]
    }))
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer(1024, 768, None))
        .unwrap();
    let mut map = HeadlessMap::new(style, renderer, kernel, vec![Box::new(RenderPlugin)]).unwrap();
    let layer = ChartpackLayer::open("chart", &[path]).unwrap();
    let progress = layer.load_progress();
    map.register_custom_layer(layer);
    const MAX_SETTLE_FRAMES: u32 = 600;
    let mut frames = 0;
    loop {
        map.run_frame().unwrap();
        frames += 1;
        if frames > 1 && progress.pending() == 0 {
            break;
        }
        assert!(
            frames < MAX_SETTLE_FRAMES,
            "still {} tiles pending after {frames} frames",
            progress.pending()
        );
    }
    println!("settled after {frames} frames");
    frames
}

/// After a jump, every tile the view wants is on the GPU (no coarse stand-ins) within a few
/// frames.
#[test]
fn a_new_view_is_sharp_within_a_few_frames() {
    let path = write_pack("chartpack-latency");
    let frames = frames_until_settled(&path);
    std::fs::remove_file(&path).ok();
    assert!(frames <= 30, "took {frames} frames");
}

/// Tiles whose payloads cannot be decoded are tried once and then stop counting as pending, so
/// a host that draws while tiles are pending goes idle.
#[test]
fn unreadable_tiles_do_not_stay_pending() {
    use std::io::{Seek, SeekFrom, Write};
    let path = write_pack("chartpack-unreadable");
    let reader = maplibre_chartpack::reader::PackReader::open(std::io::BufReader::new(
        std::fs::File::open(&path).unwrap(),
    ))
    .unwrap();
    let chart = reader.metadata().charts.first().unwrap();
    let level = chart.levels.first().unwrap();
    let (start, end) = (0..level.rows)
        .flat_map(|row| (0..level.cols).map(move |col| (col, row)))
        .filter_map(|(col, row)| {
            let entry = reader
                .entry(TileKey {
                    chart: 0,
                    level: 0,
                    col,
                    row,
                })
                .ok()?;
            (entry.len > 0).then_some((entry.offset, entry.offset + u64::from(entry.len)))
        })
        .fold((u64::MAX, 0), |(a, b), (s, e)| (a.min(s), b.max(e)));
    drop(reader);
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(start)).unwrap();
    file.write_all(&vec![0xA5; (end - start) as usize]).unwrap();
    drop(file);
    let frames = frames_until_settled(&path);
    std::fs::remove_file(&path).ok();
    assert!(frames <= 60, "took {frames} frames");
}

/// The app's free-globe camera, tilted and turned: the chart still covers the view centre.
#[test]
fn chart_draws_in_a_tilted_free_globe_view() {
    let path = write_pack("chartpack-tilt");
    let mut failures = Vec::new();
    for (zoom, pitch, bearing) in [
        (8.0, 0.0, 0.0),
        (8.0, 45.0, 30.0),
        (9.0, 65.0, 120.0),
        (10.0, 75.0, 300.0),
    ] {
        ORBIT.with(|o| o.set(Some(Orbit { pitch, bearing })));
        let view = View {
            projection: "vertical-perspective",
            centre: [-74.0, 40.0],
            zoom,
            pitch,
            size: SIZE,
        };
        let rgba = render(&path, &view);
        let at = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
        let lit = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[..3] == COLOUR[..3])
            .count();
        if rgba[at..at + 4] != COLOUR[..] {
            failures.push(format!(
                "z{zoom} pitch {pitch} bearing {bearing}: centre {:?}, {lit} chart pixels",
                &rgba[at..at + 4]
            ));
        }
    }
    ORBIT.with(|o| o.set(None));
    std::fs::remove_file(&path).ok();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Tilted 3D terrain with both a covering `chartpack://` source and an out-of-bounds
/// `chartpack://` source (which returns empty tiles at the view center): empty raster tiles
/// must not block terrain drape readiness, and the covering chart must render at pitch 55°.
#[test]
fn tilted_terrain_drape_with_near_and_distant_chartpack_sources_draws_chart() {
    let near_path = write_pack("chartpack-terrain-near");
    let far_path = write_polar_pack("chartpack-terrain-far");
    let dem_path =
        std::env::temp_dir().join(format!("chartpack-terrain-dem-{}.png", std::process::id()));
    image::RgbaImage::from_pixel(16, 16, image::Rgba([128, 0, 0, 255]))
        .save(&dem_path)
        .unwrap();

    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [-74.0, 40.0],
        "zoom": 9.0,
        "pitch": 55.0,
        "projection": { "type": "vertical-perspective" },
        "terrain": { "source": "dem", "exaggeration": 1 },
        "sources": {
            "dem": {
                "type": "raster-dem",
                "tiles": [format!("file://{}", dem_path.display())],
                "tileSize": 16,
                "encoding": "terrarium",
                "minzoom": 0,
                "maxzoom": 12
            },
            "cp_far": {
                "type": "raster",
                "url": format!("chartpack://file://{}", far_path.display()),
                "tileSize": 512
            },
            "cp_near": {
                "type": "raster",
                "url": format!("chartpack://file://{}", near_path.display()),
                "tileSize": 512
            }
        },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "#000000" } },
            { "id": "cp-far", "type": "raster", "source": "cp_far", "paint": { "raster-fade-duration": 0 } },
            { "id": "cp-near", "type": "raster", "source": "cp_near", "paint": { "raster-fade-duration": 0 } }
        ]
    }))
    .unwrap();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer(SIZE, SIZE, None))
        .unwrap();
    let mut style = style;
    runtime.block_on(crate::io::tile_json::resolve_tile_json_sources(
        &mut style,
        kernel.source_client(),
    ));
    for name in ["cp_near", "cp_far"] {
        let has_tiles = matches!(
            style.sources.get(name),
            Some(crate::style::source::Source::Raster(r)) if r.tiles.is_some()
        );
        assert!(has_tiles, "{name} TileJSON must resolve to tiles");
    }
    let _runtime = runtime.enter();
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(crate::raster::RasterPlugin::<
                crate::raster::DefaultRasterTransferables,
            >::default()),
            Box::new(crate::map::TerrainPlugin::<
                crate::terrain::DefaultDemTransferables,
            >::default()),
        ],
    )
    .unwrap();
    map.set_navigation_mode(crate::render::view_state::NavigationMode::FreeGlobe)
        .unwrap();
    map.jump_to(crate::render::view_state::CameraOptions {
        center: Some(crate::coords::LatLon::new(40.0, -74.0)),
        zoom: Some(9.0),
        pitch: Some(cgmath::Deg(55.0)),
        bearing: Some(cgmath::Deg(25.0)),
        ..Default::default()
    })
    .unwrap();

    for frame in 0..80 {
        map.run_frame().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        if frame >= 3 && !map.needs_redraw() && map.pending_drapes() == 0 {
            break;
        }
    }
    map.run_frame().unwrap();

    let mut readback = FrameReadback::new(&map, SIZE, SIZE);
    let mut rgba = vec![0_u8; readback.frame_len(PixelLayout::Rgba8)];
    readback
        .read_into_blocking(
            &map,
            map.head_texture().unwrap(),
            PixelLayout::Rgba8,
            &mut rgba,
        )
        .unwrap();

    std::fs::remove_file(&near_path).ok();
    std::fs::remove_file(&far_path).ok();
    std::fs::remove_file(&dem_path).ok();

    let lit = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| {
            p[0].abs_diff(COLOUR[0]) <= 12
                && p[1].abs_diff(COLOUR[1]) <= 12
                && p[2].abs_diff(COLOUR[2]) <= 12
        })
        .count();
    let non_black = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 0 || p[1] > 0 || p[2] > 0)
        .count();
    let at = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    assert!(
        lit > 200,
        "tilted terrain drape must render covering chartpack even alongside empty far chartpack (centre {:?}, lit {lit}, non_black {non_black}, needs_redraw {}, pending_drapes {})",
        &rgba[at..at + 4],
        map.needs_redraw(),
        map.pending_drapes()
    );
}

#[test]
fn tilted_terrain_drape_with_chartset_draws_merged_pack() {
    let near_path = write_pack("chartset-terrain-near");
    let far_path = write_polar_pack("chartset-terrain-far");
    let manifest_path = std::env::temp_dir().join(format!(
        "chartset-terrain-{}.chartset",
        std::process::id()
    ));
    let manifest = serde_json::json!({
        "packs": [
            format!("file://{}", far_path.display()),
            format!("file://{}", near_path.display()),
        ]
    });
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let dem_path =
        std::env::temp_dir().join(format!("chartset-terrain-dem-{}.png", std::process::id()));
    image::RgbaImage::from_pixel(16, 16, image::Rgba([128, 0, 0, 255]))
        .save(&dem_path)
        .unwrap();

    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [-74.0, 40.0],
        "zoom": 9.0,
        "pitch": 55.0,
        "projection": { "type": "vertical-perspective" },
        "terrain": { "source": "dem", "exaggeration": 1 },
        "sources": {
            "dem": {
                "type": "raster-dem",
                "tiles": [format!("file://{}", dem_path.display())],
                "tileSize": 16,
                "encoding": "terrarium",
                "minzoom": 0,
                "maxzoom": 12
            },
            "cp_set": {
                "type": "raster",
                "url": format!("chartpack://file://{}", manifest_path.display()),
                "tileSize": 512
            }
        },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "#000000" } },
            { "id": "cp-set", "type": "raster", "source": "cp_set", "paint": { "raster-fade-duration": 0 } }
        ]
    }))
    .unwrap();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer(SIZE, SIZE, None))
        .unwrap();
    let mut style = style;
    runtime.block_on(crate::io::tile_json::resolve_tile_json_sources(
        &mut style,
        kernel.source_client(),
    ));
    let _runtime = runtime.enter();
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(crate::raster::RasterPlugin::<
                crate::raster::DefaultRasterTransferables,
            >::default()),
            Box::new(crate::map::TerrainPlugin::<
                crate::terrain::DefaultDemTransferables,
            >::default()),
        ],
    )
    .unwrap();
    map.set_navigation_mode(crate::render::view_state::NavigationMode::FreeGlobe)
        .unwrap();
    map.jump_to(crate::render::view_state::CameraOptions {
        center: Some(crate::coords::LatLon::new(40.0, -74.0)),
        zoom: Some(9.0),
        pitch: Some(cgmath::Deg(55.0)),
        bearing: Some(cgmath::Deg(25.0)),
        ..Default::default()
    })
    .unwrap();

    for frame in 0..80 {
        map.run_frame().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        if frame >= 3 && !map.needs_redraw() && map.pending_drapes() == 0 {
            break;
        }
    }
    map.run_frame().unwrap();

    let mut readback = FrameReadback::new(&map, SIZE, SIZE);
    let mut rgba = vec![0_u8; readback.frame_len(PixelLayout::Rgba8)];
    readback
        .read_into_blocking(
            &map,
            map.head_texture().unwrap(),
            PixelLayout::Rgba8,
            &mut rgba,
        )
        .unwrap();

    std::fs::remove_file(&near_path).ok();
    std::fs::remove_file(&far_path).ok();
    std::fs::remove_file(&manifest_path).ok();
    std::fs::remove_file(&dem_path).ok();

    let lit = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| {
            p[0].abs_diff(COLOUR[0]) <= 12
                && p[1].abs_diff(COLOUR[1]) <= 12
                && p[2].abs_diff(COLOUR[2]) <= 12
        })
        .count();
    assert!(
        lit > 200,
        "tilted terrain drape must render .chartset manifest (lit {lit})"
    );
}
