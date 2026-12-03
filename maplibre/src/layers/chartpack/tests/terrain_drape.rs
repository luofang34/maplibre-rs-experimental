//! Tilted 3D terrain drape tests for `chartpack://` and `.chartset` raster sources.

use super::*;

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

    for frame in 0..400 {
        map.run_frame().unwrap();
        for _ in 0..8 {
            runtime.block_on(crate::headless::map::test_async::yield_once());
        }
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
    let manifest_path =
        std::env::temp_dir().join(format!("chartset-terrain-{}.chartset", std::process::id()));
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

    for frame in 0..400 {
        map.run_frame().unwrap();
        for _ in 0..8 {
            runtime.block_on(crate::headless::map::test_async::yield_once());
        }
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
