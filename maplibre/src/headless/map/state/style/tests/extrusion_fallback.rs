//! Headless GPU tests of extruded polygons of a coarse tile that a finer tile partly covers.

use serde_json::json;

use super::bitmask_and_prewarm::{empty_vector_map, process_source, px, read_frame_rgba};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    style::Style,
};

const BLUE: [u8; 4] = [0, 0, 255, 255];

/// Draws a coarse tile with two buildings above blue, and a finer tile with one building that
/// covers the coarse tile's south-east quarter. Returns the pixels of the coarse tile's building
/// outside that quarter, of its building inside it, and of the finer tile's building.
async fn building_pixels(paint: &serde_json::Value, projection: &str) -> [[u8; 4]; 3] {
    let style: Style = serde_json::from_value(json!({
        "version": 8,
        "center": [0.010986328125, -0.010986327456],
        "zoom": 15.0,
        "projection": {"type": projection},
        "images": {"green": {"width": 1, "height": 1, "data": [0, 255, 0, 255]}},
        "sources": {
            "src": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}
        },
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#0000ff"}},
            {"id": "ext", "type": "fill-extrusion", "source": "src", "paint": paint}
        ]
    }))
    .expect("style");
    let tile_data = |coords: (i32, i32, u8), buildings: &[[f64; 4]]| {
        let features: Vec<_> = buildings
            .iter()
            .map(|[w, s, e, n]| {
                json!({"type": "Feature", "properties": {}, "geometry": {
                    "type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]}})
            })
            .collect();
        let geojson = json!({"type": "FeatureCollection", "features": features});
        let (x, y, z) = coords;
        let z = ZoomLevel::new(z);
        process_source(&style, "src", &geojson, WorldTileCoords { x, y, z })
    };
    let mut data = tile_data(
        (8192, 8192, 14),
        &[
            [0.0085, -0.0100, 0.0100, -0.0085],
            [0.0120, -0.0125, 0.0135, -0.0115],
        ],
    );
    let mut finer = tile_data((16385, 16385, 15), &[[0.0120, -0.0135, 0.0135, -0.0130]]);
    data.append(&mut finer);
    let mut map = empty_vector_map(style, 256, 256).await;
    map.render_frames_with_terrain(data, vec![], vec![], 6)
        .expect("frames");
    let pixels = read_frame_rgba(&map, 256, 256);
    [(47, 47), (210, 175), (210, 234)].map(|(x, y)| px(&pixels, 256, x, y))
}

/// Draws opaque buildings in the three colour passes: plain, with a picture, and by elevation.
fn assert_coarse_buildings_stay_out_of_the_finer_tile(projection: &str) {
    crate::headless::map::test_async::run_async(async {
        let by_elevation = json!([
            "interpolate",
            ["linear"],
            ["elevation"],
            0,
            "#00ff00",
            20,
            "#00ff00"
        ]);
        for paint in [
            json!({"fill-extrusion-color": "#00ff00", "fill-extrusion-height": 20}),
            json!({"fill-extrusion-pattern": "green", "fill-extrusion-height": 20}),
            json!({
                "fill-extrusion-color": by_elevation,
                "fill-extrusion-height": 20,
                "fill-extrusion-opacity": 0.6
            }),
        ] {
            let [outside, inside, finer] = building_pixels(&paint, projection).await;
            assert!(outside[1] > 150, "got {outside:?} for {paint}");
            assert_eq!(finer, outside, "finer tile, {paint}");
            assert_eq!(inside, BLUE, "area of the finer tile, {paint}");
        }
    })
}

#[test]
fn flat_buildings_of_a_coarse_tile_stay_out_of_the_area_of_a_finer_tile() {
    assert_coarse_buildings_stay_out_of_the_finer_tile("mercator");
}

#[test]
fn globe_buildings_of_a_coarse_tile_stay_out_of_the_area_of_a_finer_tile() {
    assert_coarse_buildings_stay_out_of_the_finer_tile("vertical-perspective");
}

/// Translucent volumes have no clip test. Where two tiles overlap, the coarse one draws whole and
/// the finer one waits, so that their volumes never blend over each other.
#[test]
fn translucent_volumes_of_a_coarse_tile_stand_in_for_those_of_a_finer_tile() {
    crate::headless::map::test_async::run_async(async {
        let mut paint = json!({
            "fill-extrusion-translucent": true,
            "fill-extrusion-color": "#00ff00",
            "fill-extrusion-height": 20,
            "fill-extrusion-opacity": 0.6
        });
        for pattern in [json!(null), json!("pattern:hex")] {
            paint["fill-extrusion-wall-pattern"] = pattern;
            let [outside, inside, finer] = building_pixels(&paint, "mercator").await;
            assert!(outside[1] > 100, "got {outside:?} for {paint}");
            assert_eq!(inside, outside, "{paint}");
            assert_eq!(finer, BLUE, "{paint}");
        }
    })
}
