//! The state one view places its labels from.

use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    controller::PlacementController, policy::draw_sort::DrawSort, signatures, sliced,
    temporal::PlacementHistory, upload_diff, upload_flush::DepthOcclusionState,
};
use crate::{coords::WorldTileCoords, style::StyleLayerId};

pub(super) type ViewSignature = (cgmath::Matrix4<f64>, (f64, f64));

/// What one view has placed and how its labels fade, apart from every other view of the map.
#[derive(Default)]
pub(super) struct ViewPlacement {
    pub(super) controller: PlacementController,
    pub(super) active_epoch: Option<sliced::ActiveEpoch>,
    /// View the last committed placement epoch ran for.
    pub(super) placed_view: Option<ViewSignature>,
    /// View seen on the immediately preceding frame, used to detect single-step XR movement.
    pub(super) last_frame_view: Option<ViewSignature>,
    pub(super) last_content_signature: Option<u64>,
    pub(super) last_vis_hash: Option<u64>,
    pub(super) last_terrain_signature: Option<u64>,
    pub(super) last_external_view: Option<bool>,
    pub(super) last_pool_revision: u64,
    pub(super) last_trim_epoch: u64,
    pub(super) history: PlacementHistory,
    pub(super) depth_occlusion: DepthOcclusionState,
    pub(super) uploaded:
        FxHashMap<(WorldTileCoords, StyleLayerId), upload_diff::CachedBucketMetadata>,
    /// This view's records that other views replaced in the symbol buffer since it was drawn.
    #[cfg(feature = "headless")]
    pub(super) replaced: Vec<super::temporal::records::ReplacedRecords>,
    pub(super) draw_sort: DrawSort,
    /// Persistent scratch set of currently visible covering tile coordinates.
    pub(super) seen: FxHashSet<WorldTileCoords>,
    pub(super) seen_version: Option<u64>,
    pub(super) sig_cache: signatures::SignatureCache,
    /// Revision of the host's label obstacles the last placement kept clear.
    pub(super) obstacles: u64,
}
