//! Views over the same terrain tile drape it in the detail that each of them shows.

use super::*;
use crate::terrain::{queue_system::TerrainEyeFrame, resources::TerrainResources};

/// The middle of a tile of level 11, all that a view of 64 pixels shows from there.
const MID_TILE: LatLon = LatLon {
    latitude: 41.836_827_9,
    longitude: -0.966_796_875,
};

/// The edges in pixels of the drapes that the last of two still views over [`MID_TILE`] shows
/// in its final image.
async fn last_drape_edges(zooms: [f64; 2]) -> Vec<Option<u32>> {
    let tiles = LateTiles::with_detailed_imagery();
    let (map, first) = flying_map(&tiles, None).await;
    let mut host = Host::new(map, first, tiles, zooms.len());
    for slot in &host.slots {
        let size = PhysicalSize::new(64, 64).expect("size");
        host.map.resize_view_slot(*slot, size).expect("slot");
    }
    let views = zooms.map(|zoom| SlotView::Camera {
        center: MID_TILE,
        zoom: Zoom::new(zoom),
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    });
    host.rest(&views).await;
    let resources = &host.map.world().resources;
    let Some(Eventually::Initialized(terrain)) = resources.get::<Eventually<TerrainResources>>()
    else {
        panic!("terrain resources");
    };
    let ground = resources.get::<TerrainEyeFrame>().expect("ground");
    let tiles = ground.0.iter().map(|(coords, _)| *coords);
    tiles.map(|coords| terrain.drape_edge_px(coords)).collect()
}

#[test]
fn still_views_of_the_same_tile_drape_it_in_their_own_detail() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        // The tile spans about 560 pixels of the far view and 1150 of the near one.
        let [far, near] = [11.0, 11.9];
        assert_eq!(last_drape_edges([near, far]).await, [Some(512)]);
        assert_eq!(last_drape_edges([far, near]).await, [Some(1024)]);
    })
}
