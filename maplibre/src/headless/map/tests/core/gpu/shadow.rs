//! Deterministic offline headless GPU pixel tests for 2-cascade directional shadows.

use std::ops::Range;

use cgmath::Point2;

use crate::{
    background::BackgroundPlugin,
    coords::{LatLon, WorldCoords, WorldTileCoords, Zoom, ZoomLevel},
    headless::{
        create_headless_renderer,
        map::{readback, HeadlessMap},
        HeadlessPlugin,
    },
    map::{RenderPlugin, TerrainPlugin},
    projection::ProjectionType,
    render::shadow::ShadowConfig,
    style::Style,
    terrain::DefaultDemTransferables,
    vector::{DefaultVectorTransferables, VectorPlugin},
};

type TestResult<T = ()> = Result<T, String>;

const SIZE: u32 = 128;
const ZOOM: f64 = 15.0;
const EQUATOR_CIRCUMFERENCE_M: f64 = 40_075_016.685_578_5;
const SEA_LEVEL_DEM: image::Rgba<u8> = image::Rgba([128, 0, 0, 255]);
const TOWER_BOUNDS: [f64; 4] = [1992.0, 1992.0, 2104.0, 2104.0];
const SHADOW_CFG: ShadowConfig = ShadowConfig {
    enabled: true,
    strength: 0.75,
    resolution: 1024,
    max_distance_m: 1200.0,
    ambient_floor: 0.25,
};
const LOW_EAST_LIGHT: (f64, f64) = (270.0, 72.0);
const LOW_WEST_LIGHT: (f64, f64) = (90.0, 72.0);
const HIGH_NOON_LIGHT: (f64, f64) = (270.0, 5.0);

fn tile_z15(x: i32) -> WorldTileCoords {
    WorldTileCoords::from((x, 16_384, ZoomLevel::new(15)))
}

fn tile_point_lat_lon(coords: WorldTileCoords, tx: f64, ty: f64) -> LatLon {
    let n = 2_f64.powi(i32::from(u8::from(coords.z)));
    let u = (f64::from(coords.x) + tx / 4096.0) / n;
    let v = (f64::from(coords.y) + ty / 4096.0) / n;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * v))
        .sinh()
        .atan()
        .to_degrees();
    LatLon::new(lat, u * 360.0 - 180.0)
}

fn terrarium_rgba(height_m: f64) -> image::Rgba<u8> {
    let enc = ((height_m + 32_768.0) * 256.0)
        .round()
        .clamp(0.0, 16_777_215.0) as u32;
    image::Rgba([(enc >> 16) as u8, (enc >> 8) as u8, enc as u8, 255])
}

fn flat_dem_img() -> image::RgbaImage {
    image::RgbaImage::from_pixel(2, 2, SEA_LEVEL_DEM)
}

fn ridge_dem_tile(coords: WorldTileCoords, dim: u32) -> image::RgbaImage {
    let (peak_d_m, half_width_m, peak_height_m) = (25.0, 50.0, 45.0);
    let scale = 2_f64.powi(i32::from(u8::from(coords.z)));
    image::RgbaImage::from_fn(dim, dim, |px, _py| {
        let merc_x = (f64::from(coords.x) + f64::from(px) / f64::from(dim)) / scale;
        let offset = (merc_x - 0.5) * EQUATOR_CIRCUMFERENCE_M - peak_d_m;
        let h = if offset.abs() < half_width_m {
            peak_height_m * 0.5 * (1.0 + (std::f64::consts::PI * offset / half_width_m).cos())
        } else {
            0.0
        };
        terrarium_rgba(h)
    })
}

fn light_json((azimuth_deg, polar_deg): (f64, f64)) -> serde_json::Value {
    serde_json::json!({ "anchor": "map", "position": [1.5, azimuth_deg, polar_deg] })
}

fn scene_style(center: LatLon, light: (f64, f64), with_extrusion: bool) -> TestResult<Style> {
    let mut layers = vec![serde_json::json!({
        "id": "bg", "type": "background", "paint": {"background-color": "#e0e0e0"}
    })];
    let mut sources = serde_json::json!({
        "dem": {"type": "raster-dem", "tiles": ["offline://dem/{z}/{x}/{y}.png"],
                "encoding": "terrarium"}
    });
    if with_extrusion {
        sources["buildings"] = serde_json::json!({
            "type": "geojson", "data": {"type": "FeatureCollection", "features": []}
        });
        layers.push(serde_json::json!({
            "id": "towers", "type": "fill-extrusion", "source": "buildings",
            "paint": {"fill-extrusion-color": "#2266cc",
                      "fill-extrusion-height": ["get", "height"], "fill-extrusion-base": 0}
        }));
    }
    let mut style: Style = serde_json::from_value(serde_json::json!({
        "version": 8, "center": [center.longitude, center.latitude], "zoom": ZOOM,
        "pitch": 0.0, "bearing": 0.0, "light": light_json(light), "sources": sources,
        "terrain": {"source": "dem"}, "layers": layers
    }))
    .map_err(|e| e.to_string())?;
    for (idx, layer) in style.layers.iter_mut().enumerate() {
        layer.index = idx as u32;
    }
    Ok(style)
}

fn extrusion_box_geojson(
    coords: WorldTileCoords,
    [x0, y0, x1, y1]: [f64; 4],
    height_m: f64,
) -> serde_json::Value {
    let pt = |tx: f64, ty: f64| {
        let ll = tile_point_lat_lon(coords, tx, ty);
        [ll.longitude, ll.latitude]
    };
    serde_json::json!({
        "type": "FeatureCollection",
        "features": [{"type": "Feature", "properties": {"height": height_m},
            "geometry": {"type": "Polygon", "coordinates": [[
                pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1), pt(x0, y0)
            ]]}}]
    })
}

async fn build_shadow_map(
    style: Style,
    dem_tiles: Vec<(WorldTileCoords, image::RgbaImage)>,
    retain_supplied: bool,
) -> TestResult<HeadlessMap> {
    let (kernel, renderer) = create_headless_renderer(SIZE, SIZE, None)
        .await
        .map_err(|e| e.to_string())?;
    let mut headless = HeadlessPlugin::new(false).preserve_tile_sources();
    if retain_supplied {
        headless = headless.retain_supplied_tiles();
    }
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            Box::new(TerrainPlugin::<DefaultDemTransferables>::default()),
            Box::new(headless),
        ],
    )
    .map_err(|e| e.to_string())?;
    map.load_dem_tiles(dem_tiles).map_err(|e| e.to_string())?;
    Ok(map)
}

fn upload_extrusion_tile(
    map: &mut HeadlessMap,
    coords: WorldTileCoords,
    bounds: [f64; 4],
    height_m: f64,
) -> TestResult {
    let layers = map
        .context()
        .style
        .layers
        .iter()
        .filter(|l| l.type_ == "fill-extrusion")
        .cloned()
        .collect();
    let geojson = extrusion_box_geojson(coords, bounds, height_m);
    let processed = map
        .process_geojson(
            &geojson,
            "buildings",
            layers,
            coords,
            ProjectionType::Mercator,
        )
        .map_err(|e| e.to_string())?;
    map.render_tile(processed).map_err(|e| e.to_string())
}

async fn build_tower_map(light: (f64, f64)) -> TestResult<HeadlessMap> {
    let coords = tile_z15(16_384);
    let style = scene_style(tile_point_lat_lon(coords, 2048.0, 2048.0), light, true)?;
    let dem = vec![
        (WorldTileCoords::default(), flat_dem_img()),
        (coords, flat_dem_img()),
    ];
    let mut map = build_shadow_map(style, dem, false).await?;
    upload_extrusion_tile(&mut map, coords, TOWER_BOUNDS, 45.0)?;
    Ok(map)
}

fn set_light(map: &mut HeadlessMap, spec: (f64, f64)) -> TestResult {
    let mut next = map.context().style.clone();
    next.light = Some(serde_json::from_value(light_json(spec)).map_err(|e| e.to_string())?);
    let _diff = map.set_style(next);
    Ok(())
}

fn run_frame(map: &mut HeadlessMap) -> TestResult {
    map.run_frame().map_err(|e| e.to_string())
}

fn read_pixels(map: &HeadlessMap) -> TestResult<Vec<u8>> {
    let texture = map.head_texture().ok_or("missing head texture")?;
    readback::read_blocking(map, texture, wgpu::TextureAspect::All).map_err(|e| e.to_string())
}

fn pixel_luma(pixels: &[u8], x: usize, y: usize) -> Option<f64> {
    let off = (y * SIZE as usize + x) * 4;
    let &[r, g, b] = pixels.get(off..off + 3)? else {
        return None;
    };
    Some((f64::from(r) + f64::from(g) + f64::from(b)) / 3.0)
}

fn mean_luma(pixels: &[u8], xs: Range<usize>, ys: Range<usize>) -> TestResult<f64> {
    let (mut sum, mut count) = (0.0_f64, 0_usize);
    for y in ys {
        for x in xs.clone() {
            sum += pixel_luma(pixels, x, y).ok_or_else(|| format!("oob ({x}, {y})"))?;
            count += 1;
        }
    }
    if count == 0 {
        return Err("empty region".to_owned());
    }
    Ok(sum / count as f64)
}

fn count_dark_pixels(pixels: &[u8], xs: Range<usize>, ys: Range<usize>, max_luma: f64) -> usize {
    ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
        .filter(|&(x, y)| pixel_luma(pixels, x, y).is_some_and(|l| l < max_luma))
        .count()
}

fn count_diff_pixels(a: &[u8], b: &[u8], min_diff: u8) -> usize {
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .filter(|(pa, pb)| {
            pa.iter()
                .zip(pb.iter())
                .any(|(c, d)| c.abs_diff(*d) >= min_diff)
        })
        .count()
}

fn render_tower_for_light(map: &mut HeadlessMap, light: (f64, f64)) -> TestResult<Vec<u8>> {
    set_light(map, light)?;
    run_frame(map)?;
    run_frame(map)?;
    read_pixels(map)
}

#[test]
fn shadow_direction_follows_sun_azimuth_and_elevation() -> TestResult {
    futures::executor::block_on(async {
        let mut map = build_tower_map(LOW_EAST_LIGHT).await?;
        map.set_shadow_config(SHADOW_CFG);

        let east_sun = render_tower_for_light(&mut map, LOW_EAST_LIGHT)?;
        let (w_east, e_east) = (
            mean_luma(&east_sun, 14..46, 60..68)?,
            mean_luma(&east_sun, 82..114, 60..68)?,
        );
        assert!(
            e_east - w_east > 50.0,
            "east sun: w={w_east:.1} e={e_east:.1}"
        );
        assert!(count_dark_pixels(&east_sun, 14..46, 60..68, 160.0) > 150);

        let west_sun = render_tower_for_light(&mut map, LOW_WEST_LIGHT)?;
        let (w_west, e_west) = (
            mean_luma(&west_sun, 14..46, 60..68)?,
            mean_luma(&west_sun, 82..114, 60..68)?,
        );
        assert!(
            w_west - e_west > 50.0,
            "west sun: w={w_west:.1} e={e_west:.1}"
        );
        assert!(count_dark_pixels(&west_sun, 82..114, 60..68, 160.0) > 150);

        let noon = render_tower_for_light(&mut map, HIGH_NOON_LIGHT)?;
        let noon_w = mean_luma(&noon, 14..46, 60..68)?;
        let noon_dark = count_dark_pixels(&noon, 14..46, 60..68, 160.0)
            + count_dark_pixels(&noon, 82..114, 60..68, 160.0);
        assert!(
            noon_w > w_east + 50.0 && noon_dark < 20,
            "noon: w={noon_w:.1} d={noon_dark}"
        );
        Ok(())
    })
}

#[test]
fn skirtless_terrain_self_shadow_has_no_seam_bar() -> TestResult {
    futures::executor::block_on(async {
        let (west_dem, east_dem) = (
            WorldTileCoords::from((4_095, 4_096, ZoomLevel::new(13))),
            WorldTileCoords::from((4_096, 4_096, ZoomLevel::new(13))),
        );
        let style = scene_style(
            tile_point_lat_lon(tile_z15(16_384), 0.0, 2048.0),
            (90.0, 70.0),
            false,
        )?;
        let dem = vec![
            (WorldTileCoords::default(), flat_dem_img()),
            (west_dem, ridge_dem_tile(west_dem, 512)),
            (east_dem, ridge_dem_tile(east_dem, 512)),
        ];
        let mut map = build_shadow_map(style, dem, false).await?;
        map.set_shadow_config(SHADOW_CFG);
        run_frame(&mut map)?;
        let exec_f1 = map.shadow_pass_executed_last_frame();
        run_frame(&mut map)?;
        let exec_f2 = map.shadow_pass_executed_last_frame();
        let px = read_pixels(&map)?;
        let diag = ridge_diag(&map, &px, west_dem, east_dem, (exec_f1, exec_f2));

        let lit = mean_luma(&px, 54..70, 24..104)?;
        let valley = mean_luma(&px, 86..114, 24..104)?;
        assert!(
            lit - valley > 40.0,
            "valley: lit={lit:.1} valley={valley:.1} {diag}"
        );

        let seam = mean_luma(&px, 63..66, 24..104)?;
        let ref_luma = mean_luma(&px, 57..61, 24..104)?.min(mean_luma(&px, 68..71, 24..104)?);
        assert!(
            seam > ref_luma - 18.0,
            "seam bar: seam={seam:.1} ref={ref_luma:.1}"
        );

        let mut max_step = 0.0_f64;
        for x in 54..69 {
            let step =
                (mean_luma(&px, x + 1..x + 2, 24..104)? - mean_luma(&px, x..x + 1, 24..104)?).abs();
            max_step = max_step.max(step);
        }
        assert!(max_step < 20.0, "acne striping: max_step={max_step:.1}");
        Ok(())
    })
}

fn ridge_diag(
    map: &HeadlessMap,
    px: &[u8],
    w_dem: WorldTileCoords,
    e_dem: WorldTileCoords,
    exec: (bool, bool),
) -> String {
    use crate::{
        render::eventually::Eventually::{self, Initialized},
        terrain::resources::TerrainResources,
    };
    let info = match map.world().resources.get::<Eventually<TerrainResources>>() {
        Some(Initialized(t)) => format!(
            "dem={} draw={} rev=({:?},{:?})",
            t.dem_texture_count(),
            t.draw_count(),
            t.dem_revision(w_dem),
            t.dem_revision(e_dem),
        ),
        _ => "terrain=uninit".to_owned(),
    };
    let dark = count_dark_pixels(px, 0..SIZE as usize, 0..SIZE as usize, 200.0);
    format!("exec={exec:?} {info} dark={dark}")
}

#[test]
fn static_shadow_cache_reuses_depth_and_invalidates_on_sun_change() -> TestResult {
    futures::executor::block_on(async {
        let mut map = build_tower_map(LOW_EAST_LIGHT).await?;
        map.set_shadow_config(SHADOW_CFG);

        run_frame(&mut map)?;
        assert!(
            map.shadow_pass_executed_last_frame(),
            "frame 1 must run shadow pass"
        );
        let frame1 = read_pixels(&map)?;

        run_frame(&mut map)?;
        assert!(
            !map.shadow_pass_executed_last_frame(),
            "frame 2 must reuse cache"
        );
        assert_eq!(
            frame1,
            read_pixels(&map)?,
            "cached frame must match frame 1"
        );

        set_light(&mut map, LOW_WEST_LIGHT)?;
        run_frame(&mut map)?;
        assert!(
            map.shadow_pass_executed_last_frame(),
            "sun change must invalidate cache"
        );
        assert!(count_diff_pixels(&frame1, &read_pixels(&map)?, 20) > 100);
        Ok(())
    })
}

#[test]
fn sunward_offscreen_caster_projects_shadow_into_viewport() -> TestResult {
    futures::executor::block_on(async {
        let (west, east) = (tile_z15(16_383), tile_z15(16_384));
        let style = scene_style(
            tile_point_lat_lon(west, 3900.0, 2048.0),
            LOW_WEST_LIGHT,
            true,
        )?;
        let dem = vec![
            (WorldTileCoords::default(), flat_dem_img()),
            (west, flat_dem_img()),
            (east, flat_dem_img()),
        ];
        let mut map = build_shadow_map(style, dem, true).await?;
        upload_extrusion_tile(&mut map, west, [3700.0, 1600.0, 4040.0, 2496.0], 75.0)?;

        let east_pos =
            WorldCoords::from_lat_lon(tile_point_lat_lon(east, 576.0, 2048.0), Zoom::new(ZOOM));
        map.view_state_mut()
            .camera_mut()
            .move_to(Point2::new(east_pos.x, east_pos.y));
        map.set_shadows_enabled(false);
        run_frame(&mut map)?;
        run_frame(&mut map)?;
        let baseline = read_pixels(&map)?;

        map.set_shadow_config(SHADOW_CFG);
        run_frame(&mut map)?;
        run_frame(&mut map)?;
        let shadowed = read_pixels(&map)?;

        let base_edge = mean_luma(&baseline, 4..48, 32..96)?;
        let shadow_edge = mean_luma(&shadowed, 4..48, 32..96)?;
        let shadow_far = mean_luma(&shadowed, 104..124, 32..96)?;
        assert!(
            base_edge - shadow_edge > 50.0,
            "edge: base={base_edge:.1} sh={shadow_edge:.1}"
        );
        assert!(
            shadow_far - shadow_edge > 50.0,
            "far: edge={shadow_edge:.1} far={shadow_far:.1}"
        );
        Ok(())
    })
}

#[test]
fn disabled_shadows_skip_pass_and_preserve_baseline_pixels() -> TestResult {
    futures::executor::block_on(async {
        let mut map = build_tower_map(LOW_EAST_LIGHT).await?;

        run_frame(&mut map)?;
        assert!(
            !map.shadow_pass_executed_last_frame(),
            "default disabled skips pass"
        );
        let default_px = read_pixels(&map)?;

        map.set_shadows_enabled(false);
        run_frame(&mut map)?;
        assert!(
            !map.shadow_pass_executed_last_frame(),
            "explicit disabled skips pass"
        );
        let disabled_px = read_pixels(&map)?;
        assert_eq!(
            default_px, disabled_px,
            "disabled pixels must match default"
        );

        let west_luma = mean_luma(&disabled_px, 14..46, 60..68)?;
        let east_luma = mean_luma(&disabled_px, 82..114, 60..68)?;
        assert!(
            (west_luma - east_luma).abs() < 2.0,
            "uneven ground: {west_luma:.1}/{east_luma:.1}"
        );
        Ok(())
    })
}
