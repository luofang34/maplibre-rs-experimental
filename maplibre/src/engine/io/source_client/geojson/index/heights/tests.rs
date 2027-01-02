use serde_json::json;

use super::super::GeoJsonIndex;
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    io::vector_tile::raised_3d::{decode_raised_3d, is_raised_3d},
    style::source::{GeoJsonHeightMode, GeoJsonSource},
};

fn source_with_mode(mode: GeoJsonHeightMode) -> GeoJsonSource {
    let label = match mode {
        GeoJsonHeightMode::Ground => "ground",
        GeoJsonHeightMode::Absolute => "absolute",
    };
    serde_json::from_value(json!({
        "data": {"type": "FeatureCollection", "features": []},
        "heightMode": label
    }))
    .expect("geojson source")
}

#[test]
fn parses_3d_z_records_height_bounds_and_encodes_mz3d_tile() {
    let doc = json!({
        "type": "FeatureCollection",
        "features": [{
            "type": "Feature",
            "id": 7,
            "properties": {"kind": "mast"},
            "geometry": {
                "type": "LineString",
                "coordinates": [
                    [0.01, 0.01, 50.0],
                    [0.01, 0.01, 450.0],
                    [0.05, 0.01, 450.0]
                ]
            }
        }]
    });
    let index = GeoJsonIndex::from_value(&doc, &source_with_mode(GeoJsonHeightMode::Absolute))
        .expect("geojson 3d index");
    let (lo, hi) = index.height_bounds().expect("height bounds");
    assert!((lo - 50.0).abs() < 1e-4);
    assert!((hi - 450.0).abs() < 1e-4);

    // Tile z12 (2048, 2047) spans lon [0, 0.0879], lat [0, 0.0879].
    let tile_bytes = index.tile(WorldTileCoords::from((2048, 2047, ZoomLevel::new(12))));
    assert!(is_raised_3d(&tile_bytes));
    let decoded = decode_raised_3d(&tile_bytes).expect("decode mz3d");
    assert_eq!(decoded.features_3d.len(), 1);
    let line = &decoded.features_3d[0];
    assert!(!line.parts.is_empty());
    // Vertical climb endpoint (50 m -> 450 m) must survive simplification even at coarse zoom.
    let z_min = line.parts[0]
        .iter()
        .map(|p| p[2])
        .fold(f32::INFINITY, f32::min);
    let z_max = line.parts[0]
        .iter()
        .map(|p| p[2])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!((z_min - 50.0).abs() < 0.5, "lost climb base: {z_min}");
    assert!((z_max - 450.0).abs() < 0.5, "lost climb top: {z_max}");

    let coarse_bytes = index.tile(WorldTileCoords::from((1, 0, ZoomLevel::new(1))));
    assert!(is_raised_3d(&coarse_bytes));
    let coarse = decode_raised_3d(&coarse_bytes).expect("decode coarse mz3d");
    let coarse_pts = &coarse.features_3d[0].parts[0];
    assert!(coarse_pts.len() >= 2, "climb segment collapsed at z1");
    let c_max = coarse_pts
        .iter()
        .map(|p| p[2])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (c_max - 450.0).abs() < 0.5,
        "coarse climb lost peak: {c_max}"
    );
}
