//! A raster source pointed at other tiles shows its old ones until the new ones are there.

use image::ImageEncoder;

use super::{
    fixture::{Fixture, Kind},
    source::Response,
};
use crate::{
    coords::{WorldTileCoords, Zoom, ZoomLevel},
    raster::{RasterLayerData, RasterLayersDataComponent, RasterSourceId},
    style::{
        mutation::StyleMutationError,
        source::{Source, VectorSource},
    },
};

fn plain(rgba: [u8; 4]) -> Response {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&rgba, 1, 1, image::ExtendedColorType::Rgba8)
        .expect("PNG");
    Response::Bytes(bytes)
}

fn source(value: serde_json::Value) -> VectorSource {
    match serde_json::from_value(value).expect("source") {
        Source::Raster(source) => source,
        other => panic!("raster source, not {other:?}"),
    }
}

fn colour(test: &Fixture, coords: WorldTileCoords) -> Option<[u8; 4]> {
    let source = RasterSourceId::from("source");
    test.context
        .world
        .tiles
        .query::<&RasterLayersDataComponent>(coords)?
        .layers
        .iter()
        .find_map(|layer| match layer {
            RasterLayerData::Available(data) if data.source == source => {
                Some(data.image.get_pixel(0, 0).0)
            }
            _ => None,
        })
}

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

#[tokio::test]
async fn the_old_picture_stays_until_the_new_tiles_come_and_no_other_source_is_asked() {
    let mut test = Fixture::new(Kind::Raster, true).await;
    let whole = WorldTileCoords::default();
    test.source.set(plain(RED));
    test.frame(0);
    test.receive().await;
    assert_eq!(colour(&test, whole), Some(RED));
    let others = test.source.requests_for("/healthy/");

    test.source.set(plain(GREEN));
    let tiles = format!("{}/unstable/next/{{z}}/{{x}}/{{y}}", test.source.url);
    test.context
        .mutate_style(|style| {
            style.set_raster_source(
                "source",
                source(serde_json::json!({"type": "raster", "tiles": [tiles], "maxzoom": 0})),
            )
        })
        .expect("new tiles");
    assert_eq!(colour(&test, whole), Some(RED), "nothing is dropped");
    test.frame(1);
    assert_eq!(
        colour(&test, whole),
        Some(RED),
        "the picture stays while the new one is fetched"
    );
    test.receive().await;

    assert_eq!(colour(&test, whole), Some(GREEN));
    assert!(test.source.requested("/unstable/next/0/0/0"));
    assert_eq!(
        test.source.requests_for("/healthy/"),
        others,
        "the other source is not asked again"
    );
}

#[tokio::test]
async fn new_bounds_ask_for_the_tiles_they_reach_and_clear_the_rest_at_once() {
    let tile = |x| WorldTileCoords {
        x,
        y: 0,
        z: ZoomLevel::from(1),
    };
    let mut test = Fixture::new(Kind::Raster, false).await;
    let tiles = format!("{}/unstable/{{z}}/{{x}}/{{y}}", test.source.url);
    let half = |west: f64, east: f64| {
        serde_json::json!({"type": "raster", "tiles": [tiles.clone()], "maxzoom": 1,
            "bounds": [west, -85.0, east, 85.0]})
    };
    test.context
        .style
        .set_raster_source("source", source(half(-180.0, -1.0)))
        .expect("the western half");
    test.context.view_state.update_zoom(Zoom::new(1.0));
    test.source.set(plain(RED));
    test.frame(0);
    test.receive().await;
    assert_eq!(colour(&test, tile(0)), Some(RED));
    assert_eq!(colour(&test, tile(1)), None);

    let east = source(half(1.0, 180.0));
    test.context
        .mutate_style(|style| style.set_raster_source("source", east))
        .expect("the eastern half");
    assert_eq!(colour(&test, tile(0)), None, "the west is clear at once");
    test.frame(1);
    test.receive().await;
    assert_eq!(colour(&test, tile(1)), Some(RED), "the east is fetched");
}

#[tokio::test]
async fn only_a_raster_source_with_tiles_can_replace_one() {
    let mut test = Fixture::new(Kind::Raster, false).await;
    test.context.style = serde_json::from_value(serde_json::json!({"version": 8,
        "sources": {
            "tiles": {"type": "raster", "tiles": ["offline://{z}/{x}/{y}"]},
            "roads": {"type": "vector", "tiles": ["offline://{z}/{x}/{y}"]}},
        "layers": []}))
    .expect("style");
    let next = source(serde_json::json!({"type": "raster", "tiles": ["next://{z}/{x}/{y}"]}));
    let mut set = |name: &str, source| {
        test.context
            .mutate_style(|style| style.set_raster_source(name, source))
    };
    assert!(matches!(
        set("roads", next.clone()),
        Err(StyleMutationError::NotARasterSource { .. })
    ));
    assert!(matches!(
        set("nothing", next.clone()),
        Err(StyleMutationError::UnknownSource { .. })
    ));
    let unread = source(serde_json::json!({"type": "raster", "url": "offline://tiles.json"}));
    assert!(matches!(
        set("tiles", unread),
        Err(StyleMutationError::TileJsonNotSupported { .. })
    ));
    set("tiles", next).expect("tiles");
}
