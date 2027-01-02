//! Each view draws into attachments of its own size and settings, also when another view was
//! just prepared for the same ones.

use super::*;

async fn plain_map() -> HeadlessMap {
    let style = serde_json::json!({"version": 8, "sources": {}, "layers": [
        {"id": "ground", "type": "background", "paint": {"background-color": "#334455"}}]});
    map_with(style, Vec::new()).await
}

const GROUND: [u8; 4] = [0x33, 0x44, 0x55, 255];

fn is_ground(map: &HeadlessMap, texture: Option<&wgpu::Texture>, edge: u32) -> bool {
    pixels(map, texture) == vec![GROUND; (edge * edge) as usize]
}

#[test]
fn two_slots_grow_to_the_same_size_together() {
    crate::headless::map::test_async::run_async(async {
        let mut map = plain_map().await;
        let eyes = [(); 2].map(|()| slot(&mut map, 64));
        let views = eyes.map(|eye| chart(eye, 2.0));
        draw(&mut map, 0, &views).expect("small frame");
        for eye in eyes {
            map.resize_view_slot(eye, square(128)).expect("slot");
        }
        draw(&mut map, 1, &views).expect("large frame");
        for eye in eyes {
            assert!(is_ground(&map, map.view_slot_color_texture(eye), 128));
        }
    })
}

#[test]
fn the_own_view_grows_to_the_size_of_a_slot() {
    crate::headless::map::test_async::run_async(async {
        let mut map = plain_map().await;
        map.run_frame().expect("small frame");
        let slot = slot(&mut map, 128);
        draw(&mut map, 0, &[chart(slot, 2.0)]).expect("slot frame");
        map.resize(square(128));
        map.run_frame().expect("large frame");
        assert!(is_ground(&map, map.head_texture(), 128));
    })
}

#[test]
fn a_slot_reads_its_depth_out_beside_an_equal_slot_that_does() {
    crate::headless::map::test_async::run_async(async {
        let mut map = plain_map().await;
        let eyes = [(); 2].map(|()| slot(&mut map, 64));
        map.set_view_slot_depth_readout(eyes[0], true)
            .expect("slot");
        let views = eyes.map(|eye| chart(eye, 2.0));
        draw(&mut map, 0, &views).expect("frame");
        map.set_view_slot_depth_readout(eyes[1], true)
            .expect("slot");
        draw(&mut map, 1, &views).expect("frame");
        assert_eq!(
            eyes.map(|eye| map.view_slot_depth_texture(eye).is_some()),
            [true; 2]
        );
    })
}
