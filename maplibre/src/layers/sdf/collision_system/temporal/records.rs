//! What the symbol buffer holds, which the views of a map share.

use rustc_hash::FxHashMap;

use super::upload_diff::MetadataScratchPool;
use crate::{
    coords::WorldTileCoords,
    render::{resource::IndexEntry, shaders::SDFShaderFeatureMetadata},
    style::StyleLayerId,
};

/// The view records are written for: a slot, or `None` for the map's own view.
#[cfg(feature = "headless")]
pub(in crate::layers::sdf::collision_system) type Writer =
    Option<crate::render::eye_covering::ViewSlotId>;

/// The one view of a map that is not offscreen.
#[cfg(not(feature = "headless"))]
#[derive(Clone, Copy, Default, PartialEq)]
pub(in crate::layers::sdf::collision_system) struct Writer;

/// The records of one bucket, one per quad, and the view that wrote them.
#[derive(Default)]
pub(super) struct BucketRecords {
    pub(super) quads: Vec<SDFShaderFeatureMetadata>,
    writer: Writer,
}

/// Records of one view that another view has replaced in the buffer.
#[cfg_attr(
    not(feature = "headless"),
    expect(dead_code, reason = "only an offscreen map has several views")
)]
pub(in crate::layers::sdf::collision_system) struct ReplacedRecords {
    pub(in crate::layers::sdf::collision_system) writer: Writer,
    pub(in crate::layers::sdf::collision_system) bucket: (WorldTileCoords, StyleLayerId),
    pub(in crate::layers::sdf::collision_system) allocation_id: u64,
    pub(in crate::layers::sdf::collision_system) quads: Vec<SDFShaderFeatureMetadata>,
}

/// The metadata the symbol buffer holds, by `IndexEntry::allocation_id()`; one for the map.
///
/// It lasts as long as the allocation, also while no view shows the tile, so new records are
/// compared with what the buffer really holds. An allocation without an entry is all zero.
#[derive(Default)]
pub(in crate::layers::sdf::collision_system) struct BufferRecords {
    buckets: FxHashMap<u64, BucketRecords>,
    /// The view whose labels are being placed.
    pub(in crate::layers::sdf::collision_system) writer: Writer,
    /// Records of the other views that this one has replaced.
    pub(in crate::layers::sdf::collision_system) replaced: Vec<ReplacedRecords>,
}

impl BufferRecords {
    pub(in crate::layers::sdf::collision_system) fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    pub(in crate::layers::sdf::collision_system) fn retain(
        &mut self,
        mut keep: impl FnMut(u64) -> bool,
    ) {
        self.buckets.retain(|&allocation_id, _| keep(allocation_id));
    }

    #[cfg(all(test, feature = "headless", feature = "thread-safe-futures"))]
    pub(in crate::layers::sdf::collision_system) fn allocations(
        &self,
    ) -> impl Iterator<Item = u64> + '_ {
        self.buckets.keys().copied()
    }

    pub(in crate::layers::sdf::collision_system) fn shrink_to_fit(&mut self) {
        self.buckets.shrink_to_fit();
    }

    /// The quads the current view wrote to an allocation that still holds them.
    pub(super) fn written_mut(
        &mut self,
        allocation_id: u64,
    ) -> Option<&mut Vec<SDFShaderFeatureMetadata>> {
        self.buckets
            .get_mut(&allocation_id)
            .filter(|records| records.writer == self.writer)
            .map(|records| &mut records.quads)
    }

    /// Takes the records of an allocation out, to compare new ones with them.
    pub(super) fn take(&mut self, allocation_id: u64) -> BucketRecords {
        self.buckets.remove(&allocation_id).unwrap_or_default()
    }

    pub(in crate::layers::sdf::collision_system) fn put(
        &mut self,
        allocation_id: u64,
        quads: Vec<SDFShaderFeatureMetadata>,
    ) {
        let writer = self.writer;
        self.buckets
            .insert(allocation_id, BucketRecords { quads, writer });
    }

    /// Gives up records the buffer no longer holds; those of another view are kept for it.
    pub(super) fn retire(
        &mut self,
        entry: &IndexEntry,
        old: BucketRecords,
        scratch: &mut MetadataScratchPool,
    ) {
        if old.writer == self.writer || old.quads.is_empty() {
            scratch.recycle(old.quads);
            return;
        }
        self.replaced.push(ReplacedRecords {
            writer: old.writer,
            bucket: (entry.coords, entry.style_layer_id),
            allocation_id: entry.allocation_id(),
            quads: old.quads,
        });
    }
}
