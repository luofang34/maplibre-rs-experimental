//! Tilted-camera, load-latency and opt-in real-pack review tests of the chart layer.

use std::time::Duration;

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
        let started = std::time::Instant::now();
        let mut frames = 0;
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
                started.elapsed() < Duration::from_secs(30),
                "{lat},{lon}: still {} pending",
                progress.pending()
            );
        }
        println!(
            "jump to {lat},{lon} z{zoom} pitch {pitch}: sharp after {frames} frames, {:?}",
            started.elapsed()
        );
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
    let started = std::time::Instant::now();
    let mut frames = 0;
    loop {
        map.run_frame().unwrap();
        frames += 1;
        if frames > 1 && progress.pending() == 0 {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "still {} tiles pending",
            progress.pending()
        );
    }
    println!("settled after {frames} frames, {:?}", started.elapsed());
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
    let chart = reader.metadata.charts.first().unwrap();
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
