//! Raster tiles fade out of the view that left them behind and of no other.

use super::*;
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    headless::HeadlessPlugin,
    io::tile_sources::RasterSourceId,
    raster::{
        cross_fade::RasterCrossFade, AvailableRasterLayerData, DefaultRasterTransferables,
        RasterPlugin,
    },
};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

/// The edge of a slot that one tile fills at the zoom of that tile.
const EDGE: u32 = 512;

/// Pictures that are red at zoom 1 and green at zooms 2 and 3.
async fn picture_map() -> HeadlessMap {
    let style = serde_json::json!({"version": 8, "sources": {
        "pictures": {"type": "raster", "tileSize": 512, "minzoom": 0, "maxzoom": 3,
            "tiles": ["https://unused.invalid/{z}/{x}/{y}"]}},
        "layers": [{"id": "pictures", "type": "raster", "source": "pictures"}]});
    let mut map = map_with(
        style,
        vec![
            Box::new(RasterPlugin::<DefaultRasterTransferables>::default()),
            Box::new(
                HeadlessPlugin::new(false)
                    .preserve_tile_sources()
                    .retain_supplied_tiles(),
            ),
        ],
    )
    .await;
    let tiles = (1..=3).flat_map(tiles_of_zoom).map(|coords| {
        let color = if coords.z == ZoomLevel::from(1) {
            RED
        } else {
            GREEN
        };
        AvailableRasterLayerData {
            coords,
            source: RasterSourceId::new(Some("pictures".into())),
            image: image::RgbaImage::from_pixel(8, 8, image::Rgba(color)),
        }
    });
    map.render_source_frames(Default::default(), tiles.collect(), 1)
        .expect("tiles");
    map
}

fn tiles_of_zoom(z: u8) -> impl Iterator<Item = WorldTileCoords> {
    let edge = 1_i32 << z;
    (0..edge).flat_map(move |x| {
        (0..edge).map(move |y| WorldTileCoords {
            x,
            y,
            z: ZoomLevel::from(z),
        })
    })
}

fn reds(map: &HeadlessMap, texture: Option<&wgpu::Texture>) -> usize {
    pixels(map, texture)
        .iter()
        .filter(|color| **color == RED)
        .count()
}

fn whole(edge: u32) -> usize {
    (edge * edge) as usize
}

#[test]
fn a_wide_slot_shows_none_of_the_tiles_of_a_closer_one() {
    crate::headless::map::test_async::run_async(async {
        let mut map = picture_map().await;
        let [close, wide] = [(); 2].map(|()| slot(&mut map, EDGE));
        for frame in 0..40 {
            draw(&mut map, frame, &[chart(close, 3.0), chart(wide, 1.0)]).expect("frame");
        }
        let wide_reds = reds(&map, map.view_slot_color_texture(wide));
        let at_rest = !map.needs_redraw();
        assert_eq!((wide_reds, at_rest), (whole(EDGE), true));
    })
}

#[test]
fn a_fade_the_host_sets_shows_in_the_own_view_only() {
    crate::headless::map::test_async::run_async(async {
        let mut map = picture_map().await;
        map.jump_to(crate::render::view_state::CameraOptions {
            zoom: Some(1.0),
            ..Default::default()
        })
        .expect("camera");
        let slot = slot(&mut map, EDGE);
        let mut fade = RasterCrossFade::default();
        fade.insert("pictures", tiles_of_zoom(2).collect(), 1.0);
        map.set_raster_cross_fade(fade);

        draw(&mut map, 0, &[chart(slot, 1.0)]).expect("slot frame");
        map.run_frame().expect("own frame");

        let slot_reds = reds(&map, map.view_slot_color_texture(slot));
        let own_reds = reds(&map, map.head_texture());
        assert_eq!((slot_reds, own_reds), (whole(EDGE), 0));
    })
}
