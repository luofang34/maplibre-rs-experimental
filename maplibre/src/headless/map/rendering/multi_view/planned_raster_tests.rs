//! The satellite tiles planned for a view slot before it is drawn.
#![allow(clippy::expect_used)]

use std::time::Duration;

use super::{
    streaming_tests::{flying_map, LateTiles},
    *,
};
use crate::{
    coords::{LatLon, Zoom},
    map::terrain_drape::targets::PlannedRaster,
    render::eye_covering::SharedCovering,
};

const FRAMES: u64 = 160;

/// A frame of a camera over the Ebro valley that zooms slowly in and out of a level of detail.
fn swaying_frame(slot: ViewSlotId, frame: u64, pitch_deg: f64) -> MultiViewFrame {
    let sway = (frame as f64 / FRAMES as f64 * std::f64::consts::TAU).sin();
    MultiViewFrame {
        timestamp: Duration::from_millis(frame * 25),
        opaque_environment: true,
        request_overscan: 1.22,
        slots: vec![ViewSlotEntry {
            slot,
            view: SlotView::Camera {
                center: LatLon::new(41.66, -1.0 + frame as f64 * 1.0e-4),
                zoom: Zoom::new(11.0 + 0.6 * sway),
                bearing_deg: 30.0,
                pitch_deg,
            },
            policy: CoveringPolicy::Independent,
        }],
    }
}

/// Draws the frame and lets the tiles due by then arrive.
async fn draw(map: &mut HeadlessMap, tiles: &LateTiles, frame: MultiViewFrame) {
    map.run_multi_view_frame(frame).expect("frame");
    tiles.advance();
    for _ in 0..16 {
        crate::headless::map::test_async::yield_once().await;
    }
}

#[test]
fn a_slot_requests_every_satellite_tile_it_draws() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        for pitch_deg in [0.0, 50.0] {
            let tiles = LateTiles::default();
            let (mut map, slot) = flying_map(&tiles, None).await;
            let mut drawn = 0;
            for frame in 0..FRAMES {
                draw(&mut map, &tiles, swaying_frame(slot, frame, pitch_deg)).await;
                let requested = &map.slot_ref(slot).expect("slot").last_wanted_raster;
                let covering = map.world().resources.get::<SharedCovering>();
                let selected = covering.expect("covering").as_ref().iter();
                let of_sources: Vec<_> = selected.flat_map(|(_, tiles)| tiles).collect();
                let missing: Vec<_> = of_sources
                    .iter()
                    .filter(|tile| !requested.contains(tile))
                    .collect();
                assert!(
                    missing.is_empty(),
                    "drawn at {pitch_deg} degrees in frame {frame} without a request: {missing:?}"
                );
                drawn += of_sources.len();
            }
            assert!(drawn > 0, "satellite tiles are drawn");
        }
    })
}

#[test]
fn the_drapes_ahead_of_each_slot_take_the_tiles_of_its_requests() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let tiles = LateTiles::default();
        let (mut map, near) = flying_map(&tiles, None).await;
        let far = map.register_view_slot(ViewSlotConfig {
            size: crate::window::PhysicalSize::new(320, 240).expect("size"),
            depth_readout: false,
        });
        let mut taken = [0; 2];
        for frame in 0..FRAMES {
            let mut both = swaying_frame(near, frame, 0.0);
            both.slots.extend(swaying_frame(far, frame + 40, 0.0).slots);
            draw(&mut map, &tiles, both).await;
            let planned = map.world().resources.get::<PlannedRaster>();
            let planned = planned.expect("tiles planned in the frame");
            for (taken, slot) in taken.iter_mut().zip([near, far]) {
                *taken += usize::from(!planned.holds(slot));
            }
        }
        assert!(
            taken.iter().all(|taken| *taken > FRAMES as usize / 2),
            "the two slots took their planned tiles in {taken:?} of {FRAMES} frames"
        );
    })
}
