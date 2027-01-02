//! Gives up what placement keeps for tiles that are gone, and its spare memory on request.

use super::{temporal, CollisionSystem};
use crate::{render::eventually::Eventually, sdf::SymbolBufferPool, tcs::world::World};

impl CollisionSystem {
    pub(super) fn prune_evicted_uploads(&mut self, world: &World) {
        let Some(Eventually::Initialized(pool)) =
            world.resources.get::<Eventually<SymbolBufferPool>>()
        else {
            return;
        };
        let rev = pool.revision();
        if rev == self.view.last_pool_revision {
            return;
        }
        self.view.last_pool_revision = rev;
        let index = pool.as_ref();
        self.records.retain(|allocation| index.holds(allocation));
        self.view.uploaded.retain(|(coords, layer_id), _| {
            index
                .get_layers(*coords)
                .is_some_and(|entries| entries.iter().any(|e| e.style_layer_id == *layer_id))
        });
    }

    pub(super) fn apply_trim(&mut self, world: &World) {
        if let Some(rel) = temporal::take_trim(world, &mut self.view.last_trim_epoch) {
            self.view.last_pool_revision = self.view.last_pool_revision.wrapping_sub(1);
            self.prune_evicted_uploads(world);
            self.view.history.prune_offscreen(&self.view.seen, rel);
            if rel && self.view.active_epoch.is_none() {
                (self.grid_cache, self.view.draw_sort) = Default::default();
                (self.view.sig_cache, self.scratch) = Default::default();
                self.view.uploaded.shrink_to_fit();
                self.records.shrink_to_fit();
                self.view.seen.shrink_to_fit();
            }
        }
    }
}
