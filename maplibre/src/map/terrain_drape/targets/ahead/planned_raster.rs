//! The raster tiles the requests of a frame of several views were planned with, handed on to
//! the drapes drawn ahead of each view.

use rustc_hash::FxHashMap;

use crate::{
    render::eye_covering::{terrain_index_key, CurrentViewSlot, RasterCoverings, ViewSlotId},
    tcs::world::World,
};

/// The raster tiles of each view, with the [`terrain_index_key`] they were chosen under.
#[derive(Default)]
pub(crate) struct PlannedRaster(FxHashMap<ViewSlotId, (RasterCoverings, (u64, u64, usize))>);

impl PlannedRaster {
    /// Keeps the tiles chosen for the requests of `slot`.
    pub(crate) fn keep(world: &mut World, slot: ViewSlotId, regions: RasterCoverings) {
        let terrain_key = terrain_index_key(world);
        let planned = world.resources.get_or_init_mut::<Self>();
        planned.0.insert(slot, (regions, terrain_key));
    }

    /// Hands over the tiles kept for the view being drawn, unless terrain that arrived since
    /// may have changed them.
    pub(crate) fn take_for_current_slot(world: &mut World) -> Option<RasterCoverings> {
        let slot = world.resources.get::<CurrentViewSlot>()?.0?;
        let terrain_key = terrain_index_key(world);
        let planned = &mut world.resources.get_mut::<Self>()?.0;
        if planned.get(&slot)?.1 != terrain_key {
            return None;
        }
        planned.remove(&slot).map(|(regions, _)| regions)
    }

    /// Whether the tiles kept for `slot` were not handed over yet.
    #[cfg(all(test, feature = "headless", feature = "experimental"))]
    pub(crate) fn holds(&self, slot: ViewSlotId) -> bool {
        self.0.contains_key(&slot)
    }
}
