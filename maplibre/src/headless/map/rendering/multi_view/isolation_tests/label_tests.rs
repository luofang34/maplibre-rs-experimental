//! Every view places its labels for itself, and the symbol buffer the views share holds what a
//! view placed whenever that view is drawn.

use geozero::mvt::{tile, Message, Tile};

use super::*;
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    headless::{map::process_tile_layers, HeadlessPlugin},
    io::tile_load::{self, RequestKind},
    render::view_state::CameraOptions,
    sdf::{
        query::{QueryGeometry, QueryOptions},
        SdfPlugin,
    },
    vector::{DefaultVectorTransferables, VectorPlugin},
};

/// Edge of a slot, as wide as a tile at the zoom of the tile.
const EDGE: u32 = 512;

/// Zooms at which the labels have room beside each other, and at which only one has.
const CLOSE: f64 = 12.0;
const WIDE: f64 = 11.0;

const AWAY: LatLon = LatLon {
    latitude: 10.0,
    longitude: 10.0,
};

/// The tile that holds every label.
fn labelled_tile() -> WorldTileCoords {
    WorldTileCoords::from((2048, 2048, ZoomLevel::new(12)))
}

/// A point for each of `places`, in units of the tile.
fn tile_of(places: &[(&str, [u32; 2])]) -> Vec<u8> {
    let name = |(name, _): &(&str, _)| tile::Value {
        string_value: Some((*name).to_owned()),
        ..Default::default()
    };
    let point = |(tag, (_, [x, y])): (u32, &(_, [u32; 2]))| tile::Feature {
        r#type: Some(1),
        geometry: vec![9, 2 * x, 2 * y],
        tags: vec![0, tag],
        ..Default::default()
    };
    Tile {
        layers: vec![tile::Layer {
            name: "places".into(),
            version: 2,
            extent: Some(4096),
            keys: vec!["name".into()],
            values: places.iter().map(name).collect(),
            features: (0..).zip(places).map(point).collect(),
        }],
    }
    .encode_to_vec()
}

/// A map that has drawn one frame of its own view, at [`CLOSE`], with a label for each of
/// `places`.
async fn labelled_map(places: &[(&str, [u32; 2])]) -> HeadlessMap {
    let style = serde_json::json!({"version": 8, "center": [0, 0], "zoom": CLOSE, "sources": {
        "map": {"type": "vector", "maxzoom": 12, "tiles": ["https://unused.invalid/{z}/{x}/{y}"]}},
        "layers": [
            {"id": "ground", "type": "background", "paint": {"background-color": "#334455"}},
            {"id": "label", "type": "symbol", "source": "map", "source-layer": "places",
                "layout": {"text-field": "{name}", "text-size": 28},
                "paint": {"text-color": "#ff0000"}}]});
    let mut map = map_with(
        style,
        vec![
            Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            Box::new(SdfPlugin::<DefaultVectorTransferables>::default()),
            Box::new(
                HeadlessPlugin::new(false)
                    .preserve_tile_sources()
                    .retain_supplied_tiles(),
            ),
        ],
    )
    .await;
    let label = map.map_context.style.layers[1].clone();
    let layers = process_tile_layers(
        &tile_of(places),
        &label,
        labelled_tile(),
        Default::default(),
    )
    .expect("label tile");
    map.render_source_frames(layers, Vec::new(), 1)
        .expect("own frame");
    map
}

/// The own view sees only the second place, which has no room beside the first in a wide view.
const PLACES: [(&str, [u32; 2]); 2] = [("Nile", [690, 130]), ("Here", [130, 130])];

/// Draws `views` from frame `first` until every label has faded.
fn settle(map: &mut HeadlessMap, first: u32, views: &[ViewSlotEntry]) {
    for frame in first..first + 60 {
        draw(map, frame, views).expect("frame");
    }
    assert!(!map.needs_redraw(), "the views come to rest");
}

fn picture(map: &HeadlessMap, view: &ViewSlotEntry) -> Vec<[u8; 4]> {
    pixels(map, map.view_slot_color_texture(view.slot))
}

fn reds(picture: &[[u8; 4]]) -> usize {
    picture
        .iter()
        .filter(|color| color[0] > 150 && color[1] < 100 && color[2] < 100)
        .count()
}

/// What a view at each of `zooms` shows at rest when they are the views of one map.
async fn together<const N: usize>(zooms: [f64; N]) -> [Vec<[u8; 4]>; N] {
    let mut map = labelled_map(&PLACES).await;
    let views = zooms.map(|zoom| chart(slot(&mut map, EDGE), zoom));
    settle(&mut map, 0, &views);
    views.map(|view| picture(&map, &view))
}

#[test]
fn a_view_shows_the_labels_it_shows_alone() {
    crate::headless::map::test_async::run_async(async {
        let [close] = together([CLOSE]).await;
        let [wide] = together([WIDE]).await;
        assert!(reds(&wide) > 200 && reds(&close) > reds(&wide) * 3 / 2);

        for zooms in [[CLOSE, WIDE], [WIDE, CLOSE]] {
            let shown = together(zooms).await;
            let alone = zooms.map(|zoom| if zoom == CLOSE { &close } else { &wide });
            assert_eq!(
                shown.each_ref().map(|picture| reds(picture)),
                alone.map(|picture| reds(picture)),
                "red pixels at the zooms {zooms:?}"
            );
            assert!(shown.each_ref() == alone, "the pictures at {zooms:?}");
        }
    })
}

#[test]
fn a_second_eye_shows_the_labels_of_the_first_after_another_view_drew() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        let [left, between, right] = [(); 3].map(|()| slot(&mut map, EDGE));
        let views = [
            chart(left, CLOSE),
            chart(between, WIDE),
            ViewSlotEntry {
                policy: CoveringPolicy::StereoReuse(left),
                ..chart(right, CLOSE)
            },
        ];
        settle(&mut map, 0, &views[..1]);
        let alone = picture(&map, &views[0]);
        settle(&mut map, 60, &views);
        let [left, _, right] = views.map(|view| picture(&map, &view));
        assert_eq!([&left, &right].map(|eye| reds(eye)), [reds(&alone); 2]);
        assert!(
            left == alone && right == alone,
            "both eyes look from one place"
        );
    })
}

#[test]
fn a_still_view_keeps_its_labels_while_the_view_beside_it_moves() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        let [still, moving] = [(); 2].map(|()| slot(&mut map, EDGE));
        let still = chart(still, CLOSE);
        settle(&mut map, 0, &[still]);
        let alone = picture(&map, &still);

        for step in 0..20 {
            let moving = chart(moving, WIDE + f64::from(step) * 0.1);
            let frame = 60 + step * 2;
            draw(&mut map, frame, &[moving]).expect("frame without the still view");
            draw(&mut map, frame + 1, &[still, moving]).expect("frame");
            assert!(picture(&map, &still) == alone, "in step {step}");
        }
    })
}

/// The strongest red of `picture`: 255 in a label that is shown in full, 51 on bare ground.
fn strongest_red(picture: &[[u8; 4]]) -> u8 {
    picture.iter().map(|color| color[0]).max().unwrap_or(0)
}

#[test]
fn a_slot_added_after_the_first_load_fades_its_labels_in() {
    crate::headless::map::test_async::run_async(async {
        for still_loading in [false, true] {
            let mut map = labelled_map(&PLACES).await;
            let (tile, kind) = (labelled_tile(), RequestKind::Vector);
            tile_load::issued(map.world_mut(), tile, kind);
            tile_load::landed(map.world_mut(), tile, kind, false);
            let first = chart(slot(&mut map, EDGE), CLOSE);
            draw(&mut map, 0, &[first]).expect("frame");
            assert_eq!(strongest_red(&picture(&map, &first)), 255, "the first load");
            settle(&mut map, 1, &[first]);

            let later = chart(slot(&mut map, EDGE), CLOSE);
            if still_loading {
                tile_load::issued(map.world_mut(), tile, kind);
            }
            for frame in 61..70 {
                draw(&mut map, frame, &[first, later]).expect("frame");
            }
            let red = strongest_red(&picture(&map, &later));
            assert!(
                (80..200).contains(&red),
                "{red}, still loading: {still_loading}"
            );
            tile_load::landed(map.world_mut(), tile, kind, false);
            settle(&mut map, 70, &[first, later]);
            assert!(picture(&map, &later) == picture(&map, &first));
        }
    })
}

fn own_frame(map: &mut HeadlessMap) {
    map.frame_input_mut().advance(Duration::from_millis(16));
    map.run_frame().expect("own frame");
}

/// `slot` with a camera far from every label.
fn away(slot: ViewSlotId) -> ViewSlotEntry {
    ViewSlotEntry {
        view: SlotView::Camera {
            center: AWAY,
            zoom: Zoom::new(CLOSE),
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        },
        ..chart(slot, CLOSE)
    }
}

/// The texts a query of the whole own view finds.
fn own_labels(map: &HeadlessMap) -> Vec<String> {
    let edge = f64::from(OWN);
    let screen = QueryGeometry::Box {
        min: [0.0; 2],
        max: [edge; 2],
    };
    map.query_rendered_symbols_in(screen, &QueryOptions::default())
        .expect("query")
        .into_iter()
        .map(|symbol| symbol.text)
        .collect()
}

#[test]
fn a_query_of_the_own_view_finds_its_labels_after_frames_of_slots() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        assert_eq!(own_labels(&map), ["Here"]);
        let elsewhere = away(slot(&mut map, EDGE));
        settle(&mut map, 1, &[elsewhere]);
        assert_eq!(own_labels(&map), ["Here"]);

        fail(&mut map, 61, elsewhere);
        assert_eq!(own_labels(&map), ["Here"]);
    })
}

#[test]
fn the_own_view_shows_its_labels_again_after_frames_of_slots() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        for _ in 0..60 {
            own_frame(&mut map);
        }
        let before = pixels(&map, map.head_texture());
        assert!(reds(&before) > 100);

        let wide = chart(slot(&mut map, EDGE), WIDE);
        settle(&mut map, 61, &[wide]);
        own_frame(&mut map);
        assert!(pixels(&map, map.head_texture()) == before);
    })
}

#[test]
fn a_slot_keeps_its_labels_when_the_map_reduces_its_memory_use() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        map.jump_to(CameraOptions {
            center: Some(AWAY),
            ..Default::default()
        })
        .expect("camera");
        own_frame(&mut map);
        let views = [
            chart(slot(&mut map, EDGE), CLOSE),
            away(slot(&mut map, EDGE)),
        ];
        settle(&mut map, 2, &views);
        let before = picture(&map, &views[0]);
        assert!(reds(&before) > 200);

        map.reduce_memory_use();
        settle(&mut map, 62, &views);
        assert!(picture(&map, &views[0]) == before);

        map.remove_view_slot(views[0].slot);
        map.reduce_memory_use();
        assert!(!map.world().tiles.exists(labelled_tile()));
    })
}

/// How many views of `map` hold symbol tiles.
fn placed_views(map: &HeadlessMap) -> usize {
    crate::sdf::covering::of_every_view(map.world()).len()
}

#[test]
fn a_removed_slot_takes_its_labels_along() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        let views = [CLOSE, WIDE].map(|zoom| chart(slot(&mut map, EDGE), zoom));
        settle(&mut map, 0, &views);
        let before = picture(&map, &views[0]);
        assert_eq!(placed_views(&map), 3, "the own view and two slots");

        // The uniforms of the slot's tiles wait to be written when its frame fails.
        fail(&mut map, 60, chart(views[1].slot, CLOSE));
        assert!(map.remove_view_slot(views[1].slot));
        assert_eq!(placed_views(&map), 2);
        settle(&mut map, 61, &views[..1]);
        assert!(picture(&map, &views[0]) == before);
    })
}

/// Boxes that leave no room for a label in a view of any size.
fn everywhere() -> Vec<[f64; 4]> {
    vec![[0.0, 0.0, 4096.0, 4096.0]]
}

#[test]
fn obstacles_over_the_own_view_leave_the_labels_of_a_slot_alone() {
    crate::headless::map::test_async::run_async(async {
        let [alone] = together([CLOSE]).await;
        let mut map = labelled_map(&PLACES).await;
        map.set_label_obstacles(everywhere());
        own_frame(&mut map);
        assert!(own_labels(&map).is_empty());

        let view = chart(slot(&mut map, EDGE), CLOSE);
        settle(&mut map, 2, &[view]);
        assert!(picture(&map, &view) == alone);
        own_frame(&mut map);
        assert!(own_labels(&map).is_empty());
    })
}

#[test]
fn obstacles_over_a_slot_hide_the_labels_of_that_slot_alone() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        let views = [CLOSE, CLOSE].map(|zoom| chart(slot(&mut map, EDGE), zoom));
        settle(&mut map, 0, &views);
        let [covered, free] = views.map(|view| picture(&map, &view));
        assert!(reds(&covered) > 200);

        let cover = |map: &mut HeadlessMap, first, boxes: Vec<_>| {
            map.set_view_slot_label_obstacles(views[0].slot, boxes.clone())
                .expect("slot");
            assert!(map.needs_redraw(), "labels have to make way");
            settle(map, first, &views);
            map.set_view_slot_label_obstacles(views[0].slot, boxes)
                .expect("slot");
            assert!(!map.needs_redraw(), "the same boxes change nothing");
            views.map(|view| picture(map, &view))
        };
        let shown = cover(&mut map, 60, everywhere());
        assert_eq!(reds(&shown[0]), 0);
        assert!(shown[1] == free, "the slot beside it");
        own_frame(&mut map);
        assert_eq!(own_labels(&map), ["Here"]);
        assert!(cover(&mut map, 130, Vec::new()) == [covered, free]);

        map.remove_view_slot(views[0].slot);
        assert!(matches!(
            map.set_view_slot_label_obstacles(views[0].slot, everywhere()),
            Err(MultiViewError::UnknownSlot { slot }) if slot == views[0].slot
        ));
    })
}

#[test]
fn a_second_eye_heeds_the_obstacles_of_the_first() {
    crate::headless::map::test_async::run_async(async {
        let mut map = labelled_map(&PLACES).await;
        let [left, right] = [(); 2].map(|()| slot(&mut map, EDGE));
        let eyes = [
            chart(left, CLOSE),
            ViewSlotEntry {
                policy: CoveringPolicy::StereoReuse(left),
                ..chart(right, CLOSE)
            },
        ];
        let mut first = 0;
        for (covered, hidden) in [(right, false), (left, true)] {
            map.set_view_slot_label_obstacles(covered, everywhere())
                .expect("slot");
            settle(&mut map, first, &eyes);
            first += 60;
            let shown = eyes.map(|eye| reds(&picture(&map, &eye)) == 0);
            assert_eq!(shown, [hidden; 2], "with obstacles over {covered:?}");
        }
    })
}
