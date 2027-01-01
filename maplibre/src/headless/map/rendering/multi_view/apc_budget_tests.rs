//! Regression tests for post-boot APC reply budget reset across multi-view frames.

use std::time::Duration;

use super::*;
use crate::{
    coords::{LatLon, WorldTileCoords, Zoom, ZoomLevel},
    headless::create_headless_renderer_with_settings,
    io::{
        apc::{budget::DEFAULT_MAX_ATTEMPTS_PER_FRAME, AsyncProcedureCall as _, IntoMessage},
        tile_retry::{self, RequestKind},
    },
    map::RenderPlugin,
    render::settings::{BufferPoolSizes, Msaa, RendererSettings},
    style::Style,
    vector::{
        transferables::{DefaultTileTessellated, TileTessellated as _},
        DefaultVectorTransferables, VectorLayerBucketComponent, VectorPlugin,
    },
    window::PhysicalSize,
};

fn stage_vector_completions(
    map: &mut HeadlessMap,
    count: usize,
) -> Result<Vec<WorldTileCoords>, String> {
    let mut coords_list = Vec::with_capacity(count);
    for idx in 0..count {
        let coords = WorldTileCoords::from((idx as i32, 0, ZoomLevel::new(5)));
        let attempt = tile_retry::next_attempt(map.world_mut());
        let Some(mut tile) = map.world_mut().tiles.spawn_mut(coords) else {
            return Err(format!("invalid tile coords {coords}"));
        };
        tile.insert(VectorLayerBucketComponent::default());
        tile_retry::started(map.world_mut(), coords, RequestKind::Vector, attempt, None);
        let msg =
            IntoMessage::into(DefaultTileTessellated::build_from(coords)).with_attempt(attempt);
        map.kernel
            .apc()
            .channel
            .0
            .send(msg)
            .map_err(|err| err.to_string())?;
        coords_list.push(coords);
    }
    Ok(coords_list)
}

fn completed_tile_count(map: &HeadlessMap, coords_list: &[WorldTileCoords]) -> usize {
    coords_list
        .iter()
        .filter(|&&coords| {
            map.world()
                .tiles
                .query::<&VectorLayerBucketComponent>(coords)
                .is_some_and(|bucket| bucket.done)
        })
        .count()
}

fn single_slot_frame(slot: ViewSlotId, step: u64) -> MultiViewFrame {
    MultiViewFrame {
        timestamp: Duration::from_millis((step + 1) * 16),
        opaque_environment: true,
        request_overscan: 1.0,
        slots: vec![ViewSlotEntry {
            slot,
            view: SlotView::Camera {
                center: LatLon::new(47.0, 8.0),
                zoom: Zoom::new(4.0),
                bearing_deg: 0.0,
                pitch_deg: 0.0,
            },
            policy: CoveringPolicy::Independent,
        }],
    }
}

#[test]
fn run_multi_view_frame_resumes_deferred_post_boot_apc_replies() -> Result<(), String> {
    crate::headless::map::test_async::run_async(async {
        let settings = RendererSettings {
            msaa: Msaa { samples: 1 },
            buffer_pools: BufferPoolSizes::EMPTY,
            symbol_pools: BufferPoolSizes::EMPTY,
            ..RendererSettings::default()
        };
        let (kernel, renderer) = create_headless_renderer_with_settings(64, 64, None, settings)
            .await
            .map_err(|err| err.to_string())?;
        let mut map = HeadlessMap::new(
            Style::empty(),
            renderer,
            kernel,
            vec![
                Box::new(RenderPlugin),
                Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            ],
        )
        .map_err(|err| err.to_string())?;
        let size = PhysicalSize::new(64, 64).ok_or_else(|| "nonzero slot size".to_owned())?;
        let slot = map.register_view_slot(ViewSlotConfig {
            size,
            depth_readout: false,
        });

        // Explicitly enable post-boot APC throttling regardless of `cfg!(test)`.
        map.kernel.apc().set_boot_unthrottled(false);
        let total = DEFAULT_MAX_ATTEMPTS_PER_FRAME * 2 + 3;
        let coords = stage_vector_completions(&mut map, total)?;

        map.run_multi_view_frame(single_slot_frame(slot, 0))
            .map_err(|err| err.to_string())?;
        assert_eq!(
            completed_tile_count(&map, &coords),
            DEFAULT_MAX_ATTEMPTS_PER_FRAME
        );
        assert!(!map.kernel.apc().batch_open());
        assert!(map.needs_redraw());
        assert!(map.has_ready_work());
        assert!(
            !map.kernel.apc().batch_open(),
            "read-only signal queries must not reopen batch_open"
        );

        map.run_multi_view_frame(single_slot_frame(slot, 1))
            .map_err(|err| err.to_string())?;
        assert_eq!(
            completed_tile_count(&map, &coords),
            DEFAULT_MAX_ATTEMPTS_PER_FRAME * 2
        );
        assert!(!map.kernel.apc().batch_open());

        map.run_multi_view_frame(single_slot_frame(slot, 2))
            .map_err(|err| err.to_string())?;
        assert_eq!(completed_tile_count(&map, &coords), total);
        assert!(!map.kernel.apc().has_pending_arrivals());
        Ok(())
    })
}
