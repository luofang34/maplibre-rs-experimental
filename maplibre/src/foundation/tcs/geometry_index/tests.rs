#![allow(clippy::expect_used, clippy::panic)]

use geozero::{mvt::tile, GeozeroDatasource};

use super::IndexProcessor;

mod processing;
mod spatial;

fn zigzag(value: i64) -> u32 {
    ((value << 1) ^ (value >> 63)) as u32
}

/// A multi-point feature followed by a line, as a place layer next to a road layer would be.
fn multipoint_then_line() -> tile::Layer {
    let move_to_two = (2 << 3) | 1;
    let move_to_one = (1 << 3) | 1;
    let line_to_one = (1 << 3) | 2;
    tile::Layer {
        version: 2,
        name: "mixed".to_string(),
        features: vec![
            tile::Feature {
                id: Some(1),
                tags: Vec::new(),
                r#type: Some(tile::GeomType::Point as i32),
                geometry: vec![move_to_two, zigzag(10), zigzag(10), zigzag(5), zigzag(5)],
            },
            tile::Feature {
                id: Some(2),
                tags: Vec::new(),
                r#type: Some(tile::GeomType::Linestring as i32),
                geometry: vec![
                    move_to_one,
                    zigzag(0),
                    zigzag(0),
                    line_to_one,
                    zigzag(100),
                    zigzag(100),
                ],
            },
        ],
        extent: Some(4096),
        ..Default::default()
    }
}

#[test]
fn a_multipoint_feature_does_not_swallow_the_geometry_after_it() {
    let mut index = IndexProcessor::new();
    multipoint_then_line()
        .process(&mut index)
        .expect("the layer processes");

    let parts: Vec<_> = index
        .get_geometries()
        .into_iter()
        .map(|part| {
            let kind = match part.exact {
                super::ExactGeometry::Point(_) => "point",
                super::ExactGeometry::LineString(_) => "line",
                super::ExactGeometry::LineString3d(_) => "line3d",
                super::ExactGeometry::Polygon(_) => "polygon",
                super::ExactGeometry::Mesh(_) => "mesh",
            };
            (kind, part.id, part.feature_index)
        })
        .collect();
    assert_eq!(
        parts,
        [("point", None, 0), ("point", None, 0), ("line", None, 1)],
        "each point of the multi-point is a part of the first feature, and the line follows"
    );
}

#[test]
fn a_bare_geometry_is_indexed_once_committed() {
    let mut index = IndexProcessor::new();
    geozero::geojson::GeoJson(r#"{"type": "Point", "coordinates": [5, 6]}"#)
        .process(&mut index)
        .expect("the geometry processes");
    index.commit_bare_geometry();

    let parts = index.get_geometries();
    assert_eq!(parts.len(), 1);
    assert!(matches!(parts[0].exact, super::ExactGeometry::Point(point) if point.x() == 5.0));
}

#[test]
fn indexed_line3d_round_trips_wire_clip_and_rescale() {
    let meta = super::FeatureMeta {
        properties: crate::style::expression::empty_feature_properties().clone(),
        source_layer: std::sync::Arc::from("routes"),
        id: Some(7),
        feature_index: 0,
    };
    let line3d = super::IndexedLine3d::new(
        geo_types::LineString::from(vec![(0.0, 10.0), (200.0, 10.0)]),
        vec![100.0_f32, 300.0_f32].into_boxed_slice(),
        true,
    )
    .expect("line3d created");
    let geom = super::IndexedGeometry::from_linestring_3d(line3d, meta).expect("indexed line3d");
    let tile_index = super::TileIndex::Linear { list: vec![geom] };
    let wire = super::wire::WireTileIndex::from_tile_index(&tile_index);
    let super::TileIndex::Linear { list: decoded } = wire.into_tile_index() else {
        panic!("expected linear index");
    };
    assert_eq!(decoded.len(), 1);
    let super::ExactGeometry::LineString3d(ref l3) = decoded[0].exact else {
        panic!("expected LineString3d");
    };
    assert!(l3.ground_relative);
    assert_eq!(l3.heights.as_ref(), &[100.0, 300.0]);
    let clipped = l3.clipped_runs(geo_types::Rect::new(
        geo_types::Coord { x: 50.0, y: 0.0 },
        geo_types::Coord { x: 150.0, y: 20.0 },
    ));
    assert_eq!(clipped.len(), 1);
    assert!((clipped[0].heights[0] - 150.0).abs() < 1e-3);
    assert!((clipped[0].heights[1] - 250.0).abs() < 1e-3);
    let scaled = l3.rescaled(2.0, [10.0, 5.0]);
    assert_eq!(scaled.coords.0[0].x, -10.0);
    assert_eq!(scaled.coords.0[1].x, 390.0);
    assert_eq!(scaled.heights.as_ref(), &[100.0, 300.0]);
}
