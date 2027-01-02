//! End-to-end headless GPU pixel tests for elevated lines (`heightMode: "absolute" | "ground"`,
//! `line-pitch-alignment`, `LineDepth`, and MLT v2 Z-axis).

use geo_types::{Coord, LineString};
use mlt_core::{
    encoder::{EncoderConfig, Network, Profile, WireVersion},
    HeightMode, PropKind, PropValue, TileLayer, ZAxis, ZStep,
};

use crate::{
    background::BackgroundPlugin,
    coords::{LatLon, WorldTileCoords, ZoomLevel, EXTENT},
    headless::{
        create_headless_renderer,
        map::{process_tile_layers_for_style, readback, HeadlessMap, ProcessedLayers},
        HeadlessPlugin,
    },
    io::source_client::geojson::index::GeoJsonIndex,
    map::{RenderPlugin, TerrainPlugin},
    projection::ProjectionType,
    style::{
        source::{GeoJsonHeightMode, GeoJsonSource},
        Style,
    },
    terrain::DefaultDemTransferables,
    vector::{DefaultVectorTransferables, VectorPlugin},
};

pub(super) type TestResult<T = ()> = Result<T, String>;

pub(super) const SIZE: u32 = 128;
const ZOOM: f64 = 15.0;
const SEA_LEVEL_DEM: image::Rgba<u8> = image::Rgba([128, 0, 0, 255]);

pub(super) fn tile_z15() -> WorldTileCoords {
    WorldTileCoords::from((16_384, 16_384, ZoomLevel::new(15)))
}

pub(super) fn tile_ll(coords: WorldTileCoords, tx: f64, ty: f64) -> [f64; 2] {
    let n = 2_f64.powi(i32::from(u8::from(coords.z)));
    let u = (f64::from(coords.x) + tx / EXTENT) / n;
    let v = (f64::from(coords.y) + ty / EXTENT) / n;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * v))
        .sinh()
        .atan()
        .to_degrees();
    [u * 360.0 - 180.0, lat]
}

pub(super) fn tile_center(coords: WorldTileCoords) -> LatLon {
    let [lon, lat] = tile_ll(coords, 2048.0, 2048.0);
    LatLon::new(lat, lon)
}

pub(super) fn dem_image(height_m: f64) -> image::RgbaImage {
    if height_m == 0.0 {
        return image::RgbaImage::from_pixel(2, 2, SEA_LEVEL_DEM);
    }
    let enc = ((height_m + 32_768.0) * 256.0)
        .round()
        .clamp(0.0, 16_777_215.0) as u32;
    image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([(enc >> 16) as u8, (enc >> 8) as u8, enc as u8, 255]),
    )
}

pub(super) fn base_style(
    center: LatLon,
    pitch: f64,
    light: Option<(f64, f64)>,
    exaggeration: f64,
    bg: &str,
    extra_layers: Vec<serde_json::Value>,
) -> TestResult<Style> {
    let mut layers = vec![serde_json::json!({
        "id": "bg", "type": "background", "paint": {"background-color": bg}
    })];
    layers.extend(extra_layers);
    let mut doc = serde_json::json!({
        "version": 8,
        "center": [center.longitude, center.latitude],
        "zoom": ZOOM,
        "pitch": pitch,
        "bearing": 0.0,
        "terrain": {"source": "dem", "exaggeration": exaggeration},
        "sources": {
            "dem": {"type": "raster-dem", "tiles": ["offline://dem/{z}/{x}/{y}.png"], "encoding": "terrarium"},
            "raised": {"type": "vector", "tiles": ["offline://raised/{z}/{x}/{y}.pbf"]},
            "pillars": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
        },
        "layers": layers
    });
    if let Some((az, polar)) = light {
        doc["light"] = serde_json::json!({"anchor": "map", "position": [1.5, az, polar]});
    }
    let mut style: Style = serde_json::from_value(doc).map_err(|e| e.to_string())?;
    for (idx, layer) in style.layers.iter_mut().enumerate() {
        layer.index = idx as u32;
    }
    Ok(style)
}

pub(super) async fn build_map(style: Style, dem_m: f64) -> TestResult<HeadlessMap> {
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
    let dem_img = dem_image(dem_m);
    map.load_dem_tiles(vec![
        (WorldTileCoords::default(), dem_img.clone()),
        (tile_z15(), dem_img),
    ])
    .map_err(|e| e.to_string())?;
    Ok(map)
}

pub(super) fn encode_mz3d(
    coords: WorldTileCoords,
    mode: GeoJsonHeightMode,
    points: &[[f64; 3]],
) -> TestResult<Vec<u8>> {
    let doc = serde_json::json!({
        "type": "FeatureCollection",
        "features": [{
            "type": "Feature",
            "id": 7,
            "properties": {"kind": "raised"},
            "geometry": {"type": "LineString", "coordinates": points}
        }]
    });
    let label = match mode {
        GeoJsonHeightMode::Ground => "ground",
        GeoJsonHeightMode::Absolute => "absolute",
    };
    let src: GeoJsonSource = serde_json::from_value(serde_json::json!({
        "data": {"type": "FeatureCollection", "features": []},
        "heightMode": label
    }))
    .map_err(|e| e.to_string())?;
    let index = GeoJsonIndex::from_value(&doc, &src).map_err(|e| e.to_string())?;
    index
        .tile_if_non_empty(coords)
        .ok_or_else(|| "empty mz3d tile".to_owned())
}

pub(super) fn upload_raw_tile_layers(
    map: &mut HeadlessMap,
    coords: WorldTileCoords,
    tile_bytes: &[u8],
    layer_ids: &[&str],
) -> TestResult {
    let style = map.context().style.clone();
    let mut combined = ProcessedLayers::default();
    for (idx, id) in layer_ids.iter().enumerate() {
        let layer = style
            .layers
            .iter()
            .find(|l| l.id == *id)
            .ok_or_else(|| format!("missing layer {id}"))?;
        let mut part = process_tile_layers_for_style(
            tile_bytes,
            &style,
            layer,
            coords,
            ProjectionType::Mercator,
            (None, 0),
        )
        .map_err(|e| e.to_string())?;
        combined.vector.append(&mut part.vector);
        if idx == 0 {
            combined.indexes.append(&mut part.indexes);
            combined.completed_tiles.append(&mut part.completed_tiles);
        }
    }
    map.render_tile(combined).map_err(|e| e.to_string())
}

fn count_color(px: &[u8], pred: impl Fn(u8, u8, u8) -> bool) -> usize {
    px.as_chunks::<4>()
        .0
        .iter()
        .filter(|p| pred(p[0], p[1], p[2]))
        .count()
}

pub(super) fn render_twice(map: &mut HeadlessMap) -> TestResult<Vec<u8>> {
    map.run_frame().map_err(|e| e.to_string())?;
    map.run_frame().map_err(|e| e.to_string())?;
    let texture = map.head_texture().ok_or("missing head texture")?;
    readback::read_blocking(map, texture, wgpu::TextureAspect::All).map_err(|e| e.to_string())
}

fn pillar_geojson(coords: WorldTileCoords, height_m: f64) -> serde_json::Value {
    let pt = |x, y| tile_ll(coords, x, y);
    serde_json::json!({
        "type": "FeatureCollection",
        "features": [{"type": "Feature", "properties": {"h": height_m}, "geometry": {
            "type": "Polygon",
            "coordinates": [[
                pt(1900.0, 1760.0), pt(2196.0, 1760.0),
                pt(2196.0, 2336.0), pt(1900.0, 2336.0), pt(1900.0, 1760.0)
            ]]
        }}]
    })
}

fn upload_pillar(map: &mut HeadlessMap, coords: WorldTileCoords, height_m: f64) -> TestResult {
    let under_layer = map.context().style.layers[3].clone();
    let processed = map
        .process_geojson(
            &pillar_geojson(coords, height_m),
            "pillars",
            vec![under_layer],
            coords,
            ProjectionType::Mercator,
        )
        .map_err(|e| e.to_string())?;
    map.render_tile(processed).map_err(|e| e.to_string())
}

async fn render_bridge_and_pillar(pillar_height_m: f64) -> TestResult<Vec<u8>> {
    let coords = tile_z15();
    let style = base_style(
        tile_center(coords),
        0.0,
        None,
        1.0,
        "#101010",
        vec![
            serde_json::json!({
                "id": "casing", "type": "line", "source": "raised",
                "layout": {"line-pitch-alignment": "map"},
                "paint": {"line-color": "#0000ff", "line-width": 20}
            }),
            serde_json::json!({
                "id": "deck", "type": "line", "source": "raised",
                "layout": {"line-pitch-alignment": "map"},
                "paint": {"line-color": "#00ff00", "line-width": 10}
            }),
            serde_json::json!({
                "id": "under", "type": "fill-extrusion", "source": "pillars",
                "paint": {"fill-extrusion-color": "#ff0000", "fill-extrusion-base": 0, "fill-extrusion-height": ["get", "h"]}
            }),
        ],
    )?;
    let mut map = build_map(style, 0.0).await?;
    let [w_lon, w_lat] = tile_ll(coords, 1600.0, 2048.0);
    let [e_lon, e_lat] = tile_ll(coords, 2500.0, 2048.0);
    let mz3d = encode_mz3d(
        coords,
        GeoJsonHeightMode::Absolute,
        &[[w_lon, w_lat, 120.0], [e_lon, e_lat, 120.0]],
    )?;
    upload_raw_tile_layers(&mut map, coords, &mz3d, &["casing", "deck"])?;
    upload_pillar(&mut map, coords, pillar_height_m)?;
    render_twice(&mut map)
}

#[test]
fn absolute_bridge_and_casing_occlude_later_fill_extrusion() -> TestResult {
    futures::executor::block_on(async {
        let px = render_bridge_and_pillar(80.0).await?;
        let green = count_color(&px, |r, g, b| g > 180 && r < 60 && b < 60);
        let blue = count_color(&px, |r, g, b| b > 180 && r < 60 && g < 60);
        let red = count_color(&px, |r, g, b| r > 180 && g < 60 && b < 60);
        assert!(
            green > 80 && blue > 40 && red > 40,
            "expected green deck and blue casing over shorter red extrusion: g={green} b={blue} r={red}"
        );
        let center = &px[(64 * SIZE as usize + 64) * 4..][..3];
        assert!(
            center[1] > 180 && center[0] < 60,
            "center deck pixel must occlude shorter extrusion via LineDepth, got {center:?}"
        );

        let px_tall = render_bridge_and_pillar(180.0).await?;
        let center_tall = &px_tall[(64 * SIZE as usize + 64) * 4..][..3];
        assert!(
            center_tall[0] > 180 && center_tall[1] < 60,
            "taller extrusion must occlude lower bridge, got {center_tall:?}"
        );
        Ok(())
    })
}

#[test]
fn ground_relative_line_stays_above_exaggerated_terrain_plateau() -> TestResult {
    futures::executor::block_on(async {
        let coords = tile_z15();
        let style = base_style(
            tile_center(coords),
            45.0,
            None,
            2.0,
            "#101010",
            vec![serde_json::json!({
                "id": "trail", "type": "line", "source": "raised",
                "layout": {"line-pitch-alignment": "map"},
                "paint": {"line-color": "#00ff00", "line-width": 10}
            })],
        )?;
        let mut map = build_map(style, 150.0).await?;
        let [w_lon, w_lat] = tile_ll(coords, 1600.0, 2048.0);
        let [e_lon, e_lat] = tile_ll(coords, 2500.0, 2048.0);
        let mz3d = encode_mz3d(
            coords,
            GeoJsonHeightMode::Ground,
            &[[w_lon, w_lat, 20.0], [e_lon, e_lat, 20.0]],
        )?;
        upload_raw_tile_layers(&mut map, coords, &mz3d, &["trail"])?;
        let px = render_twice(&mut map)?;
        let green = count_color(&px, |r, g, b| g > 180 && r < 60 && b < 60);
        assert!(
            green > 60,
            "ground-relative line buried beneath exaggerated terrain: green={green}"
        );
        Ok(())
    })
}

#[test]
fn viewport_aligned_vertical_climb_mast_with_dasharray_renders() -> TestResult {
    futures::executor::block_on(async {
        let coords = tile_z15();
        let style = base_style(
            tile_center(coords),
            55.0,
            None,
            1.0,
            "#101010",
            vec![serde_json::json!({
                "id": "mast", "type": "line", "source": "raised",
                "layout": {"line-pitch-alignment": "viewport"},
                "paint": {"line-color": "#00ff00", "line-width": 10, "line-dasharray": [2, 2]}
            })],
        )?;
        let mut map = build_map(style, 0.0).await?;
        let [lon, lat] = tile_ll(coords, 2048.0, 2048.0);
        let mz3d = encode_mz3d(
            coords,
            GeoJsonHeightMode::Absolute,
            &[[lon, lat, 0.0], [lon, lat, 120.0]],
        )?;
        upload_raw_tile_layers(&mut map, coords, &mz3d, &["mast"])?;
        let px = render_twice(&mut map)?;
        let green = count_color(&px, |r, g, b| g > 160 && r < 80 && b < 80);
        assert!(
            green > 15,
            "vertical climb mast collapsed to empty pixels: green={green}"
        );
        Ok(())
    })
}

fn encode_mixed_mlt_tile() -> TestResult<Vec<u8>> {
    let cfg = EncoderConfig::from_profile(Profile::Native(Network::Cellular4G))
        .with_wire_version(WireVersion::V02);
    let mut b3d = TileLayer::builder("corridors", 4096).map_err(|e| e.to_string())?;
    b3d.set_z_axis(ZAxis {
        step: ZStep::new(0).map_err(|e| e.to_string())?,
        mode: HeightMode::Absolute,
    })
    .map_err(|e| e.to_string())?;
    let mut f3 = b3d.feature(geo_types::Geometry::LineString(LineString::new(vec![
        Coord { x: 1600, y: 1850 },
        Coord { x: 2500, y: 1850 },
    ])));
    f3.id(Some(1)).z(vec![80, 80]).map_err(|e| e.to_string())?;
    f3.finish().map_err(|e| e.to_string())?;
    let mut bytes = b3d.finish().encode(cfg).map_err(|e| e.to_string())?;

    let mut b2d = TileLayer::builder("roads", 4096).map_err(|e| e.to_string())?;
    let kind = b2d
        .add_property("kind", PropKind::Str)
        .map_err(|e| e.to_string())?;
    let mut f2 = b2d.feature(geo_types::Geometry::LineString(LineString::new(vec![
        Coord { x: 1600, y: 2250 },
        Coord { x: 2500, y: 2250 },
    ])));
    f2.id(Some(2))
        .property(kind, PropValue::Str(Some("street".into())))
        .map_err(|e| e.to_string())?;
    f2.finish().map_err(|e| e.to_string())?;
    bytes.extend(b2d.finish().encode(cfg).map_err(|e| e.to_string())?);
    Ok(bytes)
}

#[test]
fn mlt_v2_mixed_2d_and_3d_lines_render_together() -> TestResult {
    futures::executor::block_on(async {
        let coords = tile_z15();
        let style = base_style(
            tile_center(coords),
            0.0,
            None,
            1.0,
            "#101010",
            vec![
                serde_json::json!({
                    "id": "roads", "type": "line", "source": "raised", "source-layer": "roads",
                    "paint": {"line-color": "#0000ff", "line-width": 8}
                }),
                serde_json::json!({
                    "id": "corridors", "type": "line", "source": "raised", "source-layer": "corridors",
                    "layout": {"line-pitch-alignment": "map"},
                    "paint": {"line-color": "#00ff00", "line-width": 8}
                }),
            ],
        )?;
        let bytes = encode_mixed_mlt_tile()?;
        let mut map = build_map(style, 0.0).await?;
        upload_raw_tile_layers(&mut map, coords, &bytes, &["roads", "corridors"])?;
        let px = render_twice(&mut map)?;
        let blue = count_color(&px, |r, g, b| b > 180 && r < 60 && g < 60);
        let green = count_color(&px, |r, g, b| g > 180 && r < 60 && b < 60);
        assert!(
            blue > 40 && green > 40,
            "expected both 2D blue and 3D green MLT v2 lines: blue={blue} green={green}"
        );
        Ok(())
    })
}

mod shadows_and_query;
