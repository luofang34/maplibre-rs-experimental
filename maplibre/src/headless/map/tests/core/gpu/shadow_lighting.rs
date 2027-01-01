//! Headless GPU tests verifying unified `ResolvedFrameLighting`:
//! smooth low-sun twilight fade, night shadow suppression, and host `SceneLighting`
//! parity between building diffuse shading and cast shadows.

use std::ops::Range;

use cgmath::Vector3;

use crate::{
    background::BackgroundPlugin,
    coords::{LatLon, WorldTileCoords, ZoomLevel},
    headless::{
        create_headless_renderer,
        map::{readback, HeadlessMap},
        HeadlessPlugin,
    },
    map::{RenderPlugin, TerrainPlugin},
    projection::ProjectionType,
    render::{shadow::ShadowConfig, SceneLighting},
    style::Style,
    terrain::DefaultDemTransferables,
    vector::{DefaultVectorTransferables, VectorPlugin},
};

type TestResult<T = ()> = Result<T, String>;

const SIZE: u32 = 128;
const ZOOM: f64 = 15.0;
const SEA_LEVEL_DEM: image::Rgba<u8> = image::Rgba([128, 0, 0, 255]);
const TOWER_BOUNDS: [f64; 4] = [1992.0, 1992.0, 2104.0, 2104.0];
const WIDE_WALL_BOUNDS: [f64; 4] = [1800.0, 1980.0, 2296.0, 2116.0];
const SHADOW_CFG: ShadowConfig = ShadowConfig {
    enabled: true,
    strength: 0.75,
    resolution: 1024,
    max_distance_m: 1200.0,
    ambient_floor: 0.25,
};

fn tile_z15_origin() -> WorldTileCoords {
    WorldTileCoords::from((16_384, 16_384, ZoomLevel::new(15)))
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

fn flat_dem_img() -> image::RgbaImage {
    image::RgbaImage::from_pixel(2, 2, SEA_LEVEL_DEM)
}

fn tower_style(center: LatLon, pitch: f64) -> TestResult<Style> {
    let mut style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [center.longitude, center.latitude],
        "zoom": ZOOM,
        "pitch": pitch,
        "bearing": 0.0,
        "sources": {
            "dem": {
                "type": "raster-dem",
                "tiles": ["offline://dem/{z}/{x}/{y}.png"],
                "encoding": "terrarium"
            },
            "buildings": {
                "type": "geojson",
                "data": {"type": "FeatureCollection", "features": []}
            }
        },
        "terrain": {"source": "dem"},
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#e0e0e0"}},
            {
                "id": "towers",
                "type": "fill-extrusion",
                "source": "buildings",
                "paint": {
                    "fill-extrusion-color": "#4488dd",
                    "fill-extrusion-height": ["get", "height"],
                    "fill-extrusion-base": 0
                }
            }
        ]
    }))
    .map_err(|e| e.to_string())?;
    for (idx, layer) in style.layers.iter_mut().enumerate() {
        layer.index = idx as u32;
    }
    Ok(style)
}

fn box_geojson(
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
        "features": [{
            "type": "Feature",
            "properties": {"height": height_m},
            "geometry": {
                "type": "Polygon",
                "coordinates": [[
                    pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1), pt(x0, y0)
                ]]
            }
        }]
    })
}

async fn build_tower_scene(pitch: f64, bounds: [f64; 4], height_m: f64) -> TestResult<HeadlessMap> {
    let coords = tile_z15_origin();
    let style = tower_style(tile_point_lat_lon(coords, 2048.0, 2048.0), pitch)?;
    let (kernel, renderer) = create_headless_renderer(SIZE, SIZE, None)
        .await
        .map_err(|e| e.to_string())?;
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            Box::new(TerrainPlugin::<DefaultDemTransferables>::default()),
            Box::new(HeadlessPlugin::new(false).preserve_tile_sources()),
        ],
    )
    .map_err(|e| e.to_string())?;
    map.load_dem_tiles(vec![
        (WorldTileCoords::default(), flat_dem_img()),
        (coords, flat_dem_img()),
    ])
    .map_err(|e| e.to_string())?;
    let layers = map
        .context()
        .style
        .layers
        .iter()
        .filter(|l| l.type_ == "fill-extrusion")
        .cloned()
        .collect();
    let processed = map
        .process_geojson(
            &box_geojson(coords, bounds, height_m),
            "buildings",
            layers,
            coords,
            ProjectionType::Mercator,
        )
        .map_err(|e| e.to_string())?;
    map.render_tile(processed).map_err(|e| e.to_string())?;
    Ok(map)
}

fn read_pixels(map: &HeadlessMap) -> TestResult<Vec<u8>> {
    let texture = map.head_texture().ok_or("missing head texture")?;
    readback::read_blocking(map, texture, wgpu::TextureAspect::All).map_err(|e| e.to_string())
}

fn mean_luma(pixels: &[u8], xs: Range<usize>, ys: Range<usize>) -> TestResult<f64> {
    let (mut sum, mut count) = (0.0_f64, 0_usize);
    for y in ys {
        for x in xs.clone() {
            let off = (y * SIZE as usize + x) * 4;
            let &[r, g, b] = pixels.get(off..off + 3).ok_or("oob")? else {
                return Err("oob".to_owned());
            };
            sum += (f64::from(r) + f64::from(g) + f64::from(b)) / 3.0;
            count += 1;
        }
    }
    if count == 0 {
        return Err("empty region".to_owned());
    }
    Ok(sum / count as f64)
}

/// Globe world sun direction for an east-azimuth sun at `elev_deg` above `0°N 0°E`.
fn east_sun_globe(elev_deg: f64) -> Vector3<f64> {
    let rad = elev_deg.to_radians();
    Vector3::new(rad.cos(), 0.0, rad.sin())
}

fn render_with_sun(map: &mut HeadlessMap, sun_globe: Vector3<f64>) -> TestResult<(Vec<u8>, bool)> {
    map.map_context.world.resources.insert(SceneLighting {
        sun_direction: Some(sun_globe),
        twilight: [
            (-6.0_f64).to_radians().sin() as f32,
            2.0_f64.to_radians().sin() as f32,
            0.35,
            1.0,
        ],
        ..Default::default()
    });
    map.run_frame().map_err(|e| e.to_string())?;
    let executed = map.shadow_pass_executed_last_frame();
    map.run_frame().map_err(|e| e.to_string())?;
    Ok((read_pixels(map)?, executed))
}

#[test]
fn low_sun_twilight_fade_and_night_shadow_suppression() -> TestResult {
    futures::executor::block_on(async {
        let mut map = build_tower_scene(0.0, TOWER_BOUNDS, 45.0).await?;
        map.set_shadow_config(SHADOW_CFG);

        let (day_px, day_exec) = render_with_sun(&mut map, east_sun_globe(15.0))?;
        assert!(day_exec, "15 deg sun must execute shadow pass");
        let day_drop = mean_luma(&day_px, 82..114, 60..68)? - mean_luma(&day_px, 14..46, 60..68)?;
        assert!(
            day_drop > 45.0,
            "15 deg shadow drop too weak: {day_drop:.1}"
        );

        let (twi_px, twi_exec) = render_with_sun(&mut map, east_sun_globe(4.0))?;
        assert!(
            twi_exec,
            "4 deg twilight sun must still execute shadow pass"
        );
        let twi_drop = mean_luma(&twi_px, 82..114, 60..68)? - mean_luma(&twi_px, 14..46, 60..68)?;
        assert!(
            twi_drop > 10.0 && twi_drop < day_drop - 10.0,
            "4 deg shadow must fade smoothly: day={day_drop:.1} twi={twi_drop:.1}"
        );

        let (above_old_px, _) = render_with_sun(&mut map, east_sun_globe(3.2))?;
        let (below_old_px, _) = render_with_sun(&mut map, east_sun_globe(2.5))?;
        let drop_3_2 =
            mean_luma(&above_old_px, 82..114, 60..68)? - mean_luma(&above_old_px, 14..46, 60..68)?;
        let drop_2_5 =
            mean_luma(&below_old_px, 82..114, 60..68)? - mean_luma(&below_old_px, 14..46, 60..68)?;
        assert!(
            drop_2_5 > 5.0 && (drop_3_2 - drop_2_5).abs() < 25.0,
            "must not hard-cut across dz==0.05: 3.2deg={drop_3_2:.1} 2.5deg={drop_2_5:.1}"
        );

        let (horizon_px, horizon_exec) = render_with_sun(&mut map, east_sun_globe(0.0))?;
        assert!(!horizon_exec, "0 deg horizon sun must skip shadow pass");
        let horizon_diff = (mean_luma(&horizon_px, 82..114, 60..68)?
            - mean_luma(&horizon_px, 14..46, 60..68)?)
        .abs();
        assert!(
            horizon_diff < 3.0,
            "0 deg must cast no shadow: {horizon_diff:.1}"
        );

        let (night_px, night_exec) = render_with_sun(&mut map, east_sun_globe(-5.0))?;
        assert!(!night_exec, "-5 deg night sun must skip shadow pass");
        let night_diff =
            (mean_luma(&night_px, 82..114, 60..68)? - mean_luma(&night_px, 14..46, 60..68)?).abs();
        assert!(
            night_diff < 3.0,
            "-5 deg night sun must not cast inverted shadows: {night_diff:.1}"
        );
        Ok(())
    })
}

#[test]
fn celestial_sun_aligns_building_diffuse_faces_with_cast_shadows() -> TestResult {
    futures::executor::block_on(async {
        let mut map = build_tower_scene(45.0, WIDE_WALL_BOUNDS, 60.0).await?;
        let elev = 20.0_f64.to_radians();
        // At 0N 0E: globe +y is North, -y is South, +z is Up.
        let south_sun = Vector3::new(0.0, -elev.cos(), elev.sin());
        let north_sun = Vector3::new(0.0, elev.cos(), elev.sin());

        // First verify pure diffuse wall shading follows SceneLighting with shadows disabled.
        map.set_shadows_enabled(false);
        let (south_diffuse, _) = render_with_sun(&mut map, south_sun)?;
        let (north_diffuse, _) = render_with_sun(&mut map, north_sun)?;
        let south_wall_lit = mean_luma(&south_diffuse, 44..84, 58..72)?;
        let south_wall_unlit = mean_luma(&north_diffuse, 44..84, 58..72)?;
        assert!(
            south_wall_lit - south_wall_unlit > 18.0,
            "south building wall must brighten under south celestial sun: lit={south_wall_lit:.1} unlit={south_wall_unlit:.1}"
        );

        // With shadows enabled, cast shadow flips north vs south in lockstep with diffuse faces.
        map.set_shadow_config(SHADOW_CFG);
        let (south_shadowed, _) = render_with_sun(&mut map, south_sun)?;
        let (north_shadowed, _) = render_with_sun(&mut map, north_sun)?;
        let ground_south_under_south_sun = mean_luma(&south_shadowed, 44..84, 88..112)?;
        let ground_south_under_north_sun = mean_luma(&north_shadowed, 44..84, 88..112)?;
        assert!(
            ground_south_under_south_sun - ground_south_under_north_sun > 35.0,
            "south ground must be lit under south sun and shadowed under north sun: s={ground_south_under_south_sun:.1} n={ground_south_under_north_sun:.1}"
        );
        Ok(())
    })
}
