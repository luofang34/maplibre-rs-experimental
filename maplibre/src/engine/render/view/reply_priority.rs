//! Which finished tiles a frame takes in first.

use crate::{
    io::apc::{AsyncProcedureCall, OffscreenKernel},
    render::{
        eventually::Eventually, memory_budget::FrameUploads, tile_view_pattern::WgpuTileViewPattern,
    },
    tcs::world::World,
};

/// Puts the results of the tiles in view first. Natively it also ends the unlimited intake of
/// the initial load once the camera has moved; the browser decides that itself.
pub(crate) fn sync_reply_priority<K: OffscreenKernel>(
    apc: &impl AsyncProcedureCall<K>,
    world: &World,
) {
    if !cfg!(test) && !cfg!(target_arch = "wasm32") {
        let post_boot = world
            .resources
            .get::<FrameUploads>()
            .is_some_and(FrameUploads::is_post_boot);
        if post_boot {
            apc.set_boot_unthrottled(false);
        }
    }
    if let Some(Eventually::Initialized(pattern)) =
        world.resources.get::<Eventually<WgpuTileViewPattern>>()
    {
        apc.set_viewport_priority(pattern.topology_generation(), &|visible| {
            for tile in pattern.iter() {
                visible.insert(tile.coords());
                tile.render(|shape| {
                    visible.insert(shape.coords());
                });
            }
        });
    }
}
