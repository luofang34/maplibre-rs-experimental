//! Flushes queued per-bucket symbol metadata diffs to the GPU pool.

use std::collections::VecDeque;

use rustc_hash::FxHashMap;

use super::{temporal, upload_diff};
use crate::{
    coords::WorldTileCoords,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        render_phase::{RenderPhase, TranslucentItem},
        shaders::SDFShaderFeatureMetadata,
        upload_queue::UploadQueue,
    },
    sdf::SymbolBufferPool,
    style::StyleLayerId,
    tcs::world::World,
};

pub(super) fn sync_active_symbol_layers(
    world: &mut World,
    history: &temporal::PlacementHistory,
    uploaded: &FxHashMap<(WorldTileCoords, StyleLayerId), upload_diff::CachedBucketMetadata>,
) {
    let now_ms = history.effective_shader_time_ms();
    let fade_duration_ms = history.fade_duration_ms();
    if fade_duration_ms <= 0.0 {
        if let Some(active) = world
            .resources
            .get_mut::<crate::sdf::queue_system::ActiveSymbolLayers>()
        {
            active.clear();
        }
        return;
    }
    let active_ids = uploaded.iter().filter_map(|((_, layer_id), cached)| {
        cached
            .is_active_at(now_ms, fade_duration_ms)
            .then_some(*layer_id)
    });
    if let Some(existing) = world
        .resources
        .get_mut::<crate::sdf::queue_system::ActiveSymbolLayers>()
    {
        existing.sync_from_active(active_ids);
    } else {
        let mut created = crate::sdf::queue_system::ActiveSymbolLayers::default();
        created.sync_from_active(active_ids);
        world.resources.insert(created);
    }
}

pub(super) fn prune_inactive_symbol_draws(
    world: &mut World,
    history: &temporal::PlacementHistory,
    uploaded: &FxHashMap<(WorldTileCoords, StyleLayerId), upload_diff::CachedBucketMetadata>,
) {
    let has_symbol_items = world
        .resources
        .get::<RenderPhase<TranslucentItem>>()
        .is_some_and(|phase| {
            phase
                .into_iter()
                .any(|item| item.style_layer != StyleLayerId::ATMOSPHERE && item.index != u32::MAX)
        });
    if !has_symbol_items {
        return;
    }
    let now_ms = history.effective_shader_time_ms();
    let fade_duration_ms = history.fade_duration_ms();
    let Some((phase, Initialized(pool))) = world.resources.query_mut::<(
        &mut RenderPhase<TranslucentItem>,
        &Eventually<SymbolBufferPool>,
    )>() else {
        return;
    };
    phase.retain(|item| {
        if item.style_layer == StyleLayerId::ATMOSPHERE || item.index == u32::MAX {
            return true;
        }
        let Some(entry) =
            pool.as_ref()
                .resolve_entry(item.tile.coords, item.style_layer, item.entry_slot)
        else {
            return false;
        };
        uploaded
            .get(&(item.tile.coords, item.style_layer))
            .is_some_and(|cached| {
                cached.allocation_id == entry.allocation_id()
                    && cached.is_active_at(now_ms, fade_duration_ms)
            })
    });
}

pub(super) fn flush_reanchored_uploads(
    pool: &SymbolBufferPool,
    pending_uploads: &mut VecDeque<(StyleLayerId, WorldTileCoords, Vec<SDFShaderFeatureMetadata>)>,
    epoch_start_ms: f32,
    history: &mut super::temporal::PlacementHistory,
    queue: &UploadQueue,
    uploaded: &mut FxHashMap<(WorldTileCoords, StyleLayerId), upload_diff::CachedBucketMetadata>,
    scratch: &mut upload_diff::MetadataScratchPool,
) {
    let commit_ms = history.reanchor_epoch_ramps_to_commit(epoch_start_ms);
    reanchor_pending_uploads(
        pending_uploads,
        epoch_start_ms,
        commit_ms,
        history.fade_duration_ms(),
    );
    flush_pending_uploads(pool, pending_uploads, queue, uploaded, scratch);
}

pub(super) fn reanchor_pending_uploads(
    pending_uploads: &mut VecDeque<(StyleLayerId, WorldTileCoords, Vec<SDFShaderFeatureMetadata>)>,
    epoch_start_ms: f32,
    commit_ms: f32,
    fade_duration_ms: f32,
) {
    if fade_duration_ms <= 0.0 || commit_ms <= epoch_start_ms {
        return;
    }
    let threshold = (epoch_start_ms * 0.25).floor() * 4.0;
    for (_, _, metadata) in pending_uploads.iter_mut() {
        for quad in metadata.iter_mut() {
            if quad.is_fading_ramp() && quad.start_time_ms() >= threshold {
                quad.set_start_time_ms(commit_ms);
            }
        }
    }
}

pub(super) fn flush_pending_uploads(
    pool: &SymbolBufferPool,
    pending_uploads: &mut VecDeque<(StyleLayerId, WorldTileCoords, Vec<SDFShaderFeatureMetadata>)>,
    queue: &UploadQueue,
    uploaded: &mut FxHashMap<(WorldTileCoords, StyleLayerId), upload_diff::CachedBucketMetadata>,
    scratch: &mut upload_diff::MetadataScratchPool,
) {
    while let Some((layer_id, coords, metadata)) = pending_uploads.pop_front() {
        let Some(entry) = pool.as_ref().get_layers(coords).and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.style_layer_id == layer_id)
        }) else {
            scratch.recycle(metadata);
            continue;
        };
        let key = (coords, layer_id);
        let prev = uploaded.remove(&key);
        let next_cached = upload_diff::diff_and_upload_bucket_with_scratch(
            pool,
            queue,
            entry,
            prev.as_ref(),
            metadata,
            scratch,
        );
        if let Some(prev) = prev {
            scratch.recycle(prev.quads);
        }
        uploaded.insert(key, next_cached);
    }
}
