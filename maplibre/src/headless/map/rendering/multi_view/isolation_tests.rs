//! A slot shows what its own view asks for, whatever the map drew before it, and leaves the
//! other views as they were.
#![allow(clippy::expect_used, clippy::panic)]

mod attachment_tests;
mod failure_tests;
mod label_tests;
mod motion_tests;
mod own_view_tests;
mod phase_tests;
#[cfg(feature = "raster")]
mod raster_fade_tests;

use std::time::Duration;

use super::*;
use crate::{
    background::BackgroundPlugin,
    context::MapContext,
    coords::{LatLon, Zoom},
    headless::{create_headless_renderer, environment::HeadlessEnvironment},
    map::RenderPlugin,
    plugin::Plugin,
    render::eye_covering::CurrentViewSlot,
    schedule::{
        system::{SystemError, SystemResult},
        RenderStageLabel,
    },
    window::PhysicalSize,
};

/// Edge of the map's own view in pixels.
const OWN: u32 = 64;

async fn map_with(
    style: serde_json::Value,
    more: Vec<Box<dyn Plugin<HeadlessEnvironment>>>,
) -> HeadlessMap {
    let (kernel, renderer) = create_headless_renderer(OWN, OWN, None)
        .await
        .expect("renderer");
    let mut plugins: Vec<Box<dyn Plugin<HeadlessEnvironment>>> =
        vec![Box::new(RenderPlugin), Box::new(BackgroundPlugin)];
    plugins.extend(more);
    let style = serde_json::from_value(style).expect("style");
    let mut map = HeadlessMap::new(style, renderer, kernel, plugins).expect("map");
    map.schedule
        .add_system_to_stage(RenderStageLabel::PhaseSort, fail_while_broken)
        .expect("stage");
    map
}

/// While the world holds it, its slot fails between queueing its items and drawing them.
struct Broken(ViewSlotId);

fn fail_while_broken(MapContext { world, .. }: &mut MapContext) -> SystemResult {
    let drawn = world.resources.get::<CurrentViewSlot>();
    match world.resources.get::<Broken>() {
        Some(broken) if drawn == Some(&CurrentViewSlot(Some(broken.0))) => Err(SystemError::Setup),
        _ => Ok(()),
    }
}

fn square(edge: u32) -> PhysicalSize {
    PhysicalSize::new(edge, edge).expect("size")
}

fn slot(map: &mut HeadlessMap, edge: u32) -> ViewSlotId {
    map.register_view_slot(ViewSlotConfig {
        size: square(edge),
        depth_readout: false,
    })
}

/// `slot` with a camera over the equator, looking straight down.
fn chart(slot: ViewSlotId, zoom: f64) -> ViewSlotEntry {
    ViewSlotEntry {
        slot,
        view: SlotView::Camera {
            center: LatLon::new(0.0, 0.0),
            zoom: Zoom::new(zoom),
            bearing_deg: 0.0,
            pitch_deg: 0.0,
        },
        policy: CoveringPolicy::Independent,
    }
}

/// Draws the frame of number `frame`, 16 ms after the one before it.
fn draw(map: &mut HeadlessMap, frame: u32, slots: &[ViewSlotEntry]) -> Result<(), MultiViewError> {
    map.run_multi_view_frame(MultiViewFrame {
        timestamp: Duration::from_millis(16) * frame,
        slots: slots.to_vec(),
        ..Default::default()
    })
}

/// Draws the frame of number `frame` with a slot that fails.
fn fail(map: &mut HeadlessMap, frame: u32, slot: ViewSlotEntry) {
    fail_after(map, frame, &[], slot);
}

/// Draws the frame of number `frame` with a slot that fails once those `before` it are drawn.
fn fail_after(map: &mut HeadlessMap, frame: u32, before: &[ViewSlotEntry], slot: ViewSlotEntry) {
    map.world_mut().resources.insert(Broken(slot.slot));
    assert!(matches!(
        draw(map, frame, &[before, &[slot]].concat()),
        Err(MultiViewError::SlotStage { slot: Some(failed), .. }) if failed == slot.slot
    ));
    map.world_mut().resources.remove::<Broken>();
}

fn pixels(map: &HeadlessMap, texture: Option<&wgpu::Texture>) -> Vec<[u8; 4]> {
    crate::headless::map::readback::read_blocking(
        map,
        texture.expect("texture"),
        wgpu::TextureAspect::All,
    )
    .expect("pixels")
    .as_chunks::<4>()
    .0
    .to_vec()
}
