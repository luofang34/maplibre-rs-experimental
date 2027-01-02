//! Each view draws the items it queued and none of another view's.

use super::*;
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    debug::DebugPlugin,
    vector::{DefaultVectorTransferables, VectorLayerBucketComponent, VectorPlugin},
};

/// White at a quarter of its opacity over black.
async fn veiled_map() -> HeadlessMap {
    let style = serde_json::json!({"version": 8, "sources": {}, "layers": [
        {"id": "base", "type": "background", "paint": {"background-color": "#000000"}},
        {"id": "veil", "type": "background",
            "paint": {"background-color": "#ffffff", "background-opacity": 0.25}}]});
    map_with(style, Vec::new()).await
}

/// What the veil leaves when it is blended once; twice makes 112 and three times 148.
const VEILED_ONCE: [u8; 4] = [64, 64, 64, 255];

fn slot_pixel(map: &HeadlessMap, slot: ViewSlotId) -> [u8; 4] {
    pixels(map, map.view_slot_color_texture(slot))[0]
}

#[test]
fn a_half_transparent_layer_is_blended_once_in_every_slot() {
    crate::headless::map::test_async::run_async(async {
        let mut map = veiled_map().await;
        let [left, right, chart_slot] = [(); 3].map(|()| slot(&mut map, 64));
        let views = [
            chart(left, 2.0),
            ViewSlotEntry {
                policy: CoveringPolicy::StereoReuse(left),
                ..chart(right, 2.0)
            },
            chart(chart_slot, 2.0),
        ];
        for frame in 0..2 {
            draw(&mut map, frame, &views).expect("frame");
            assert_eq!(
                [left, right, chart_slot].map(|slot| slot_pixel(&map, slot)),
                [VEILED_ONCE; 3]
            );
        }
    })
}

#[test]
fn the_items_of_a_slot_that_failed_are_not_drawn_by_the_next_frame() {
    crate::headless::map::test_async::run_async(async {
        let mut map = veiled_map().await;
        let slot = slot(&mut map, 64);
        let view = chart(slot, 2.0);

        fail(&mut map, 0, view);
        draw(&mut map, 1, &[view]).expect("slot frame");
        let in_the_slot = slot_pixel(&map, slot);
        fail(&mut map, 2, view);
        map.run_frame().expect("own frame");
        let in_the_own_view = pixels(&map, map.head_texture())[0];

        assert_eq!([in_the_slot, in_the_own_view], [VEILED_ONCE; 2]);
    })
}

#[test]
fn every_slot_outlines_its_tiles_once() {
    crate::headless::map::test_async::run_async(async {
        let style = serde_json::json!({"version": 8, "sources": {}, "layers": []});
        let mut map = map_with(
            style,
            vec![
                Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
                Box::new(DebugPlugin),
            ],
        )
        .await;
        map.world_mut()
            .tiles
            .spawn_mut(WorldTileCoords::from((0, 0, ZoomLevel::new(0))))
            .expect("tile")
            .insert(VectorLayerBucketComponent {
                done: true,
                ..Default::default()
            });
        let slots = [(); 3].map(|()| chart(slot(&mut map, 64), 0.0));
        let mut draws = |views: &[ViewSlotEntry]| {
            map.take_render_stats();
            draw(&mut map, 0, views).expect("frame");
            map.take_render_stats().draws
        };
        let alone = draws(&slots[..1]);
        assert!(alone > 0, "a tile with data is outlined");
        assert_eq!(draws(&slots), 3 * alone);
    })
}
