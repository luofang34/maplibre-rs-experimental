//! Steady-state [`wgpu::RenderBundle`] cache for invariant main-pass vector draw runs.
//!
//! During pan/zoom/tilt frames where visible tile topology, buffer-pool allocations, pipelines,
//! bind groups, and layer items remain unchanged (only uniform buffers are updated in-place via
//! `queue.write_buffer`), replaying a cached [`wgpu::RenderBundle`] skips redundant CPU and WebGPU
//! command encoding while keeping [`PassStats`] draw-call telemetry exact.

#![deny(missing_docs)]

use std::{
    hash::{Hash, Hasher},
    ops::Range,
};

use rustc_hash::FxHasher;

use crate::render::{
    pass_refs::HandleId,
    render_phase::{LayerDrawKind, LayerItem, MaskGroup},
    tracked_pass::PassStats,
};

/// Whether the active GPU backend supports [`wgpu::RenderBundleEncoder`] caching.
///
/// Disabled on WebGL2 (`wgpu::Backend::Gl`) and enabled on WebGPU and native backends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderBundleSupport(pub bool);

/// Monotonic generations of external GPU bind groups and pipelines that invalidate cached
/// [`RenderBundleCache`] entries when mutated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RenderBundleGenerations {
    /// Bumped when vector pipelines are created or replaced.
    pub vector_pipelines: u64,
    /// Bumped when line-dash bind groups are created, replaced, or removed.
    pub line_dashes: u64,
    /// Bumped when fill/extrusion pattern bind groups or pipelines change.
    pub patterns: u64,
    /// Bumped when extrusion elevation bind groups change.
    pub extrusion_elevation: u64,
}

/// Target attachment format and sample count encoded into a [`wgpu::RenderBundle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderBundleTargetFormat {
    /// Main-pass color attachment format.
    pub color_format: wgpu::TextureFormat,
    /// Main-pass depth-stencil attachment format.
    pub depth_stencil_format: wgpu::TextureFormat,
    /// Multisample count (`1` when single-sampled).
    pub sample_count: u32,
}

/// Frame-wide invariants shared by all cached render bundles in the main pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderBundleFrameBaseKey {
    /// Attachment formats and sample count.
    pub target: RenderBundleTargetFormat,
    /// Whether `base_vertex` indexed draws are enabled.
    pub base_vertex: bool,
    /// Whether globe projection is active for the view.
    pub is_globe_active: bool,
    /// Identity of the view projection bind group.
    pub(in crate::engine::render) projection_view_bg: HandleId,
    /// Identity of the flat projection bind group.
    pub(in crate::engine::render) projection_flat_bg: HandleId,
    /// Tile-view-pattern topology generation.
    pub tvp_topology_gen: u64,
    /// Identity of the tile-view-pattern instance vertex buffer.
    pub(in crate::engine::render) tvp_buffer: HandleId,
    /// Vector buffer-pool structural revision.
    pub pool_revision: u64,
    /// Vector buffer-pool eviction generation.
    pub pool_eviction_gen: u64,
    /// Vector buffer-pool layer opacity-classification generation.
    pub pool_opacity_gen: u64,
    /// External pipeline and bind-group generations.
    pub generations: RenderBundleGenerations,
}

/// Full cache key identifying one contiguous vector draw run inside the main pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderBundleKey {
    /// Frame-wide invariants.
    pub base: RenderBundleFrameBaseKey,
    /// Deterministic digest of the [`LayerItem`] sequence in this draw run.
    pub run_items_digest: u64,
}

/// Cached outcome for a single [`RenderBundleKey`].
pub enum CachedBundleEntry {
    /// Recorded render bundle ready to replay with its pre-bundle stencil ref and stats.
    Bundle {
        /// Optional stencil reference required before replaying `bundle`.
        stencil_reference: Option<u32>,
        /// Pre-encoded GPU command bundle.
        bundle: wgpu::RenderBundle,
        /// Exact draw and state-change counts captured during recording.
        stats: PassStats,
    },
    /// Run used pass-only commands (e.g. mid-run stencil changes or raw pass access) and should
    /// draw directly without re-attempting bundle recording while the key matches.
    DirectOnly,
}

const MAX_CACHED_RUNS_PER_FRAME: usize = 8;

/// World-owned mutex wrapper around [`RenderBundleCache`] for the main render pass.
///
/// Storing the cache in [`World::resources`](crate::tcs::world::World::resources) keeps
/// [`MainPassNode`](crate::render::main_pass::MainPassNode) stateless and `Send + Sync` on
/// `wasm32`, where [`wgpu::RenderBundle`] wraps `!Send` WebGPU handles.
#[derive(Default)]
pub struct MainPassBundleCache(pub std::sync::Mutex<RenderBundleCache>);

/// Per-pass cache of steady-state [`wgpu::RenderBundle`]s invalidated on any frame-base change.
#[derive(Default)]
pub struct RenderBundleCache {
    active_base: Option<RenderBundleFrameBaseKey>,
    entries: Vec<(u64, CachedBundleEntry)>,
    hits: u64,
    misses: u64,
}

impl RenderBundleCache {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensures the cache matches `base`, dropping all stale cached bundles on mismatch so
    /// old GPU buffer and bind-group references are released immediately.
    pub fn prepare_frame(&mut self, base: RenderBundleFrameBaseKey) {
        if self.active_base != Some(base) {
            self.entries.clear();
            self.active_base = Some(base);
        }
    }

    /// Looks up a cached entry for `key`, updating hit/miss counters.
    pub fn get(&mut self, key: &RenderBundleKey) -> Option<&CachedBundleEntry> {
        if self.active_base != Some(key.base) {
            self.misses = self.misses.wrapping_add(1);
            return None;
        }
        if let Some(pos) = self
            .entries
            .iter()
            .position(|(digest, _)| *digest == key.run_items_digest)
        {
            self.hits = self.hits.wrapping_add(1);
            return self.entries.get(pos).map(|(_, entry)| entry);
        }
        self.misses = self.misses.wrapping_add(1);
        None
    }

    /// Stores `entry` under `key`, evicting stale entries if the frame base changed or capacity is
    /// reached.
    pub fn insert(&mut self, key: RenderBundleKey, entry: CachedBundleEntry) {
        self.prepare_frame(key.base);
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|(digest, _)| *digest == key.run_items_digest)
        {
            existing.1 = entry;
            return;
        }
        if self.entries.len() >= MAX_CACHED_RUNS_PER_FRAME {
            self.entries.clear();
        }
        self.entries.push((key.run_items_digest, entry));
    }

    /// Clears all cached bundles and resets the active frame base.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.active_base = None;
    }

    /// Number of entries currently retained for the active frame base.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no entries are currently retained.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Cumulative cache hits recorded by [`Self::get`].
    pub fn hits(&self) -> u64 {
        self.hits
    }

    /// Cumulative cache misses recorded by [`Self::get`].
    pub fn misses(&self) -> u64 {
        self.misses
    }
}

/// Records render commands into a [`wgpu::RenderBundleEncoder`] while detecting pass-only state
/// transitions that require falling back to direct pass encoding.
pub(crate) struct BundleRecorder<'w> {
    encoder: wgpu::RenderBundleEncoder<'w>,
    stencil_reference: Option<u32>,
    has_draws: bool,
    aborted: bool,
}

impl<'w> BundleRecorder<'w> {
    /// Starts a new render bundle encoder matching `target`.
    pub(crate) fn new(device: &'w wgpu::Device, target: RenderBundleTargetFormat) -> Self {
        let color_formats = [Some(target.color_format)];
        let encoder = device.create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
            label: cfg!(debug_assertions).then_some("main_pass_vector_bundle"),
            color_formats: &color_formats,
            depth_stencil: Some(wgpu::RenderBundleDepthStencil {
                format: target.depth_stencil_format,
                depth_read_only: false,
                stencil_read_only: false,
            }),
            sample_count: target.sample_count,
            multiview: None,
        });
        Self {
            encoder,
            stencil_reference: None,
            has_draws: false,
            aborted: false,
        }
    }

    #[inline]
    pub(crate) fn set_pipeline(&mut self, pipeline: &'w wgpu::RenderPipeline) {
        if !self.aborted {
            self.encoder.set_pipeline(pipeline);
        }
    }

    #[inline]
    pub(crate) fn set_bind_group(
        &mut self,
        index: u32,
        bind_group: &wgpu::BindGroup,
        offsets: &[wgpu::DynamicOffset],
    ) {
        if !self.aborted {
            self.encoder.set_bind_group(index, bind_group, offsets);
        }
    }

    #[inline]
    pub(crate) fn set_vertex_buffer(&mut self, slot: u32, slice: wgpu::BufferSlice<'w>) {
        if !self.aborted {
            self.encoder.set_vertex_buffer(slot, slice);
        }
    }

    #[inline]
    pub(crate) fn set_index_buffer(
        &mut self,
        slice: wgpu::BufferSlice<'w>,
        format: wgpu::IndexFormat,
    ) {
        if !self.aborted {
            self.encoder.set_index_buffer(slice, format);
        }
    }

    #[inline]
    pub(crate) fn set_stencil_reference(&mut self, reference: u32) {
        if self.aborted {
            return;
        }
        if self.has_draws && self.stencil_reference != Some(reference) {
            self.aborted = true;
            return;
        }
        self.stencil_reference = Some(reference);
    }

    #[inline]
    pub(crate) fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
        if !self.aborted {
            self.has_draws = true;
            self.encoder.draw(vertices, instances);
        }
    }

    #[inline]
    pub(crate) fn draw_indexed(
        &mut self,
        indices: Range<u32>,
        base_vertex: i32,
        instances: Range<u32>,
    ) {
        if !self.aborted {
            self.has_draws = true;
            self.encoder.draw_indexed(indices, base_vertex, instances);
        }
    }

    #[inline]
    pub(crate) fn draw_indirect(
        &mut self,
        indirect_buffer: &'w wgpu::Buffer,
        indirect_offset: wgpu::BufferAddress,
    ) {
        if !self.aborted {
            self.has_draws = true;
            self.encoder.draw_indirect(indirect_buffer, indirect_offset);
        }
    }

    #[inline]
    pub(crate) fn draw_indexed_indirect(
        &mut self,
        indirect_buffer: &'w wgpu::Buffer,
        indirect_offset: wgpu::BufferAddress,
    ) {
        if !self.aborted {
            self.has_draws = true;
            self.encoder
                .draw_indexed_indirect(indirect_buffer, indirect_offset);
        }
    }

    #[inline]
    pub(crate) fn abort(&mut self) {
        self.aborted = true;
    }

    /// Finishes the bundle if at least one draw was recorded without aborting.
    pub(crate) fn finish(self) -> Option<(Option<u32>, wgpu::RenderBundle)> {
        if self.aborted || !self.has_draws {
            return None;
        }
        let bundle = self
            .encoder
            .finish(&wgpu::RenderBundleDescriptor { label: None });
        Some((self.stencil_reference, bundle))
    }
}

/// Returns `true` when `item` belongs to an unmasked 2D vector fill/line draw that is safe to
/// record into a shared main-pass [`wgpu::RenderBundle`].
#[inline]
pub(crate) fn is_bundle_eligible_item(item: &LayerItem) -> bool {
    item.mask_group == MaskGroup::Unmasked
        && matches!(
            item.draw_kind,
            LayerDrawKind::VectorFill | LayerDrawKind::VectorLine
        )
}

/// Computes a deterministic digest of every draw-relevant field in a contiguous [`LayerItem`] run.
pub(crate) fn hash_layer_run(items: &[LayerItem]) -> u64 {
    let mut hasher = FxHasher::default();
    items.len().hash(&mut hasher);
    for item in items {
        item.index.hash(&mut hasher);
        item.style_layer.hash(&mut hasher);
        item.entry_slot.hash(&mut hasher);
        item.tile.coords.hash(&mut hasher);
        (item.draw_kind as u8).hash(&mut hasher);
        (item.mask_group as u8).hash(&mut hasher);
        (item.projection as u8).hash(&mut hasher);
        item.generate_borders.hash(&mut hasher);
        item.run
            .map(|r| (r.key.to_bits(), r.start, r.end))
            .hash(&mut hasher);
        item.source_shape.buffer_range().hash(&mut hasher);
        item.source_shape.stencil_reference().hash(&mut hasher);
        item.source_shape.instance_index().hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests;
