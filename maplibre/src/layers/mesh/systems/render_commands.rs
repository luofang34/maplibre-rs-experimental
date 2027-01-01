//! Render pass commands and batched layer-group drawing for 3D landmark meshes.

use std::ops::Range;

use super::resource_system::{IndirectDrawBuffer, LayerBroadcastKey, MeshIndirectBatch};
use crate::{
    mesh::{MeshBufferPool, MeshModePipelines, MeshPipeline},
    render::{
        eventually::Eventually,
        pass_refs::{DomainPassSlot, PassFrameRefs},
        projection::ProjectionGpuResources,
        render_phase::{
            LayerDrawKind, LayerItem, ProjectionBinding, RenderCommand, RenderCommandResult,
        },
        resource::{buffer_pool::IndexEntry, SlabBindCache},
        tile_view_pattern::WgpuTileViewPattern,
        tracked_pass::TrackedRenderPass,
    },
    tcs::world::World,
};

#[inline]
fn resolve_mesh_pipeline<'w>(
    refs: Option<&PassFrameRefs<'w>>,
    world: &'w World,
) -> Option<&'w MeshPipeline> {
    PassFrameRefs::resolve_slot(refs, DomainPassSlot::MeshPipeline, || {
        match world.resources.get::<Eventually<MeshPipeline>>() {
            Some(Eventually::Initialized(pipeline)) => Some(pipeline),
            _ => None,
        }
    })
}

fn select_pipeline(mode: &MeshModePipelines, kind: LayerDrawKind) -> Option<&wgpu::RenderPipeline> {
    match kind {
        LayerDrawKind::MeshOpaque => mode.opaque.as_ref(),
        LayerDrawKind::MeshDepth => mode.depth.as_ref(),
        LayerDrawKind::MeshColor => mode.color.as_ref(),
        _ => None,
    }
}

struct MeshGroupResources<'w> {
    world: &'w World,
    projection: &'w ProjectionGpuResources,
    pool: &'w MeshBufferPool,
    tile_view_pattern: &'w WgpuTileViewPattern,
    pipeline: &'w MeshPipeline,
    indirect: Option<&'w IndirectDrawBuffer>,
    whole: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum TvpBindState {
    Whole,
    Slice(Range<wgpu::BufferAddress>),
}

#[derive(Clone, PartialEq, Eq)]
enum MetaBindState {
    Broadcast(LayerBroadcastKey),
    PoolSlice(usize, Range<wgpu::BufferAddress>),
}

#[derive(Default)]
struct MeshGroupState {
    last_pipeline: Option<*const wgpu::RenderPipeline>,
    last_proj: Option<ProjectionBinding>,
    last_tvp: Option<TvpBindState>,
    last_meta: Option<MetaBindState>,
    stencil_zero_set: bool,
    slabs: SlabBindCache,
}

impl MeshGroupState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn bind_pipeline_and_proj<'w>(
        &mut self,
        pass: &mut TrackedRenderPass<'w>,
        pipeline: &'w wgpu::RenderPipeline,
        proj: ProjectionBinding,
        proj_res: &'w ProjectionGpuResources,
    ) {
        if !self
            .last_pipeline
            .is_some_and(|prev| std::ptr::eq(prev, pipeline))
        {
            pass.set_pipeline(pipeline);
            self.last_pipeline = Some(pipeline);
        }
        if self.last_proj != Some(proj) {
            pass.set_bind_group(0, proj_res.bind_group_for(proj), &[]);
            self.last_proj = Some(proj);
        }
    }

    fn bind_tvp_whole<'w>(
        &mut self,
        pass: &mut TrackedRenderPass<'w>,
        tvp: &'w WgpuTileViewPattern,
    ) {
        if self.last_tvp != Some(TvpBindState::Whole) {
            pass.set_vertex_buffer(1, tvp.buffer().slice(..));
            self.last_tvp = Some(TvpBindState::Whole);
        }
    }

    fn bind_tvp_slice<'w>(
        &mut self,
        pass: &mut TrackedRenderPass<'w>,
        tvp: &'w WgpuTileViewPattern,
        range: Range<wgpu::BufferAddress>,
    ) {
        if !matches!(&self.last_tvp, Some(TvpBindState::Slice(prev)) if *prev == range) {
            pass.set_vertex_buffer(1, tvp.buffer().slice(range.clone()));
            self.last_tvp = Some(TvpBindState::Slice(range));
        }
    }

    fn bind_meta_pool<'w>(
        &mut self,
        pass: &mut TrackedRenderPass<'w>,
        pool: &'w MeshBufferPool,
        entry: &IndexEntry,
    ) -> bool {
        let Some(buf) = pool.metadata_for(entry) else {
            return false;
        };
        let addr = std::ptr::from_ref(buf) as usize;
        let range = entry.layer_metadata_buffer_range();
        let state = MetaBindState::PoolSlice(addr, range.clone());
        if self.last_meta.as_ref() != Some(&state) {
            pass.set_vertex_buffer(2, buf.slice(range));
            self.last_meta = Some(state);
        }
        true
    }

    fn bind_meta_broadcast<'w>(
        &mut self,
        pass: &mut TrackedRenderPass<'w>,
        indirect: &'w IndirectDrawBuffer,
        key: LayerBroadcastKey,
    ) -> bool {
        let Some(buf) = indirect.broadcast_buffer(key) else {
            return false;
        };
        let state = MetaBindState::Broadcast(key);
        if self.last_meta.as_ref() != Some(&state) {
            pass.set_vertex_buffer(2, buf.slice(..));
            self.last_meta = Some(state);
        }
        true
    }
}

/// Batches a contiguous 3D mesh layer group (opaque single-pass or depth -> color -> clear).
pub(crate) fn try_draw_mesh_group<'w>(
    world: &'w World,
    group: &[LayerItem],
    pass: &mut TrackedRenderPass<'w>,
) -> bool {
    let (Some(projection), Some(pool), Some(tile_view_pattern), Some(pipeline)) = ({
        let refs = pass.as_ref().as_ref();
        (
            PassFrameRefs::resolve_projection(refs, world),
            PassFrameRefs::resolve_mesh_pool(refs, world),
            PassFrameRefs::resolve_tile_view_pattern(refs, world),
            resolve_mesh_pipeline(refs, world),
        )
    }) else {
        return true;
    };
    let res = MeshGroupResources {
        world,
        projection,
        pool,
        tile_view_pattern,
        pipeline,
        indirect: world.resources.get::<IndirectDrawBuffer>(),
        whole: pass.base_vertex(world),
    };
    let mut state = MeshGroupState::default();
    let mut batch_cursor = 0_usize;
    for sub in group.chunk_by(|a, b| a.draw_kind == b.draw_kind) {
        let Some(first) = sub.first() else {
            continue;
        };
        match first.draw_kind {
            LayerDrawKind::MeshOpaque | LayerDrawKind::MeshDepth | LayerDrawKind::MeshColor => {
                draw_mesh_subchunk(
                    &res,
                    sub,
                    first.draw_kind,
                    &mut batch_cursor,
                    &mut state,
                    pass,
                );
            }
            _ => {
                for item in sub {
                    item.draw_function.draw(pass, res.world, item);
                    state.reset();
                }
            }
        }
    }
    true
}

fn try_dispatch_indirect_batch<'w>(
    res: &MeshGroupResources<'w>,
    sub: &[LayerItem],
    kind: LayerDrawKind,
    batch: &MeshIndirectBatch,
    state: &mut MeshGroupState,
    pass: &mut TrackedRenderPass<'w>,
) -> bool {
    let Some(indirect) = res.indirect else {
        return false;
    };
    if !res.whole || sub.len() < batch.item_count || batch.item_count < 2 {
        return false;
    }
    let Some(items) = sub.get(..batch.item_count) else {
        return false;
    };
    let Some(first) = items.first() else {
        return false;
    };
    let globe = res.projection.is_globe_active(first.projection);
    let (Some(selected), Some(first_entry)) = (
        res.pipeline
            .for_globe(globe)
            .and_then(|mode| select_pipeline(mode, kind)),
        res.pool
            .as_ref()
            .resolve_entry(first.tile.coords, first.style_layer, first.entry_slot),
    ) else {
        return false;
    };
    if !batch_entries_compatible(res.pool, items, first, first_entry, batch) {
        return false;
    }
    state.bind_pipeline_and_proj(pass, selected, first.projection, res.projection);
    let Some(_) = res
        .pool
        .bind_layer_cached(pass, first_entry, (Some(3), true), &mut state.slabs)
    else {
        return false;
    };
    if let Some(key) = batch.broadcast_key {
        if !state.bind_meta_broadcast(pass, indirect, key) {
            return false;
        }
        state.bind_tvp_whole(pass, res.tile_view_pattern);
    } else {
        let Some(tvp_range) = first.source_shape.buffer_range() else {
            return false;
        };
        state.bind_tvp_slice(pass, res.tile_view_pattern, tvp_range);
        if !state.bind_meta_pool(pass, res.pool, first_entry) {
            return false;
        }
    }
    pass.multi_draw_indexed_indirect(&indirect.buffer, batch.indirect_offset, batch.args_count);
    true
}

fn batch_entries_compatible(
    pool: &MeshBufferPool,
    items: &[LayerItem],
    first: &LayerItem,
    first_entry: &IndexEntry,
    batch: &MeshIndirectBatch,
) -> bool {
    let whole_ok = |e: &IndexEntry| {
        !e.is_uniform_feature_metadata()
            && !e.is_dual_feature_metadata()
            && !e.feature_metadata_buffer_range().is_empty()
    };
    if !whole_ok(first_entry) {
        return false;
    }
    let entry_buffers = |e: &IndexEntry| {
        Some((
            pool.vertices_for(e)?,
            pool.indices_for(e)?,
            pool.metadata_for(e)?,
        ))
    };
    let Some((v_ref, i_ref, m_ref)) = entry_buffers(first_entry) else {
        return false;
    };
    let m_off = first_entry.layer_metadata_buffer_range().start;
    let i_u16 = first_entry.is_u16_indices();
    let first_inst = first.source_shape.instance_index();
    for item in items {
        if item.style_layer != batch.style_layer
            || item.draw_kind != batch.draw_kind
            || item.projection != first.projection
        {
            return false;
        }
        let Some(entry) =
            pool.as_ref()
                .resolve_entry(item.tile.coords, item.style_layer, item.entry_slot)
        else {
            return false;
        };
        let Some((v_cur, i_cur, m_cur)) = entry_buffers(entry) else {
            return false;
        };
        if !whole_ok(entry)
            || !std::ptr::eq(v_cur, v_ref)
            || !std::ptr::eq(i_cur, i_ref)
            || !std::ptr::eq(m_cur, m_ref)
            || entry.layer_metadata_buffer_range().start != m_off
            || entry.is_u16_indices() != i_u16
            || entry.indices_range().is_empty()
        {
            return false;
        }
        if batch.broadcast_key.is_none() && item.source_shape.instance_index() != first_inst {
            return false;
        }
    }
    true
}

fn draw_mesh_subchunk<'w>(
    res: &MeshGroupResources<'w>,
    sub: &[LayerItem],
    kind: LayerDrawKind,
    batch_cursor: &mut usize,
    state: &mut MeshGroupState,
    pass: &mut TrackedRenderPass<'w>,
) {
    if kind == LayerDrawKind::MeshColor && !state.stencil_zero_set {
        pass.set_stencil_reference(0);
        state.stencil_zero_set = true;
    }
    if matches!(kind, LayerDrawKind::MeshOpaque | LayerDrawKind::MeshColor) {
        let shadow = pass
            .as_ref()
            .as_ref()
            .and_then(PassFrameRefs::shadow_resources)
            .or_else(|| crate::render::pass_refs::initialized(res.world));
        let Some(shadow) = shadow else {
            return;
        };
        pass.set_bind_group(1, shadow.empty_bind_group(), &[]);
        pass.set_bind_group(2, shadow.receiver_bind_group(), &[]);
    }
    let mut i = 0_usize;
    while let Some(item) = sub.get(i) {
        if let Some(indirect) = res.indirect
            && let Some(pos) = indirect
                .batches
                .get(*batch_cursor..)
                .and_then(|s| {
                    s.iter()
                        .position(|b| b.style_layer == item.style_layer && b.draw_kind == kind)
                })
                .map(|rel| *batch_cursor + rel)
            && let Some(batch) = indirect.batches.get(pos)
            && let Some(tail) = sub.get(i..)
            && try_dispatch_indirect_batch(res, tail, kind, batch, state, pass)
        {
            *batch_cursor = pos + 1;
            i += batch.item_count;
            continue;
        }
        draw_single_mesh_item(res, item, kind, state, pass);
        i += 1;
    }
}

fn draw_single_mesh_item<'w>(
    res: &MeshGroupResources<'w>,
    item: &LayerItem,
    kind: LayerDrawKind,
    state: &mut MeshGroupState,
    pass: &mut TrackedRenderPass<'w>,
) {
    let globe = res.projection.is_globe_active(item.projection);
    let Some(mode) = res.pipeline.for_globe(globe) else {
        return;
    };
    let Some(selected) = select_pipeline(mode, kind) else {
        return;
    };
    let Some(entry) =
        res.pool
            .as_ref()
            .resolve_entry(item.tile.coords, item.style_layer, item.entry_slot)
    else {
        return;
    };
    let usable = entry.indices_range().len() as u32;
    if usable == 0 {
        return;
    }
    let Some(tvp_range) = item.source_shape.buffer_range() else {
        return;
    };
    state.bind_pipeline_and_proj(pass, selected, item.projection, res.projection);
    let Some((first, base_vertex)) =
        res.pool
            .bind_layer_cached(pass, entry, (Some(3), res.whole), &mut state.slabs)
    else {
        return;
    };
    state.bind_tvp_slice(pass, res.tile_view_pattern, tvp_range);
    if !state.bind_meta_pool(pass, res.pool, entry) {
        return;
    }
    let (start, end) = match item.run {
        Some(run) if run.end != u32::MAX => (run.start.min(usable), run.end.min(usable)),
        _ => (0, usable),
    };
    if start < end {
        pass.draw_indexed(first + start..first + end, base_vertex, 0..1);
    }
}

/// Draws a single opaque 3D landmark mesh tile item.
pub(crate) struct DrawMeshOpaque;
impl RenderCommand<LayerItem> for DrawMeshOpaque {
    fn render<'w>(
        world: &'w World,
        item: &LayerItem,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        if try_draw_mesh_group(world, std::slice::from_ref(item), pass) {
            RenderCommandResult::Success
        } else {
            RenderCommandResult::Failure
        }
    }
}

/// Draws a translucent 3D landmark mesh tile item into the reversed-Z depth buffer only.
pub(crate) struct DrawMeshDepth;
impl RenderCommand<LayerItem> for DrawMeshDepth {
    fn render<'w>(
        world: &'w World,
        item: &LayerItem,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        if try_draw_mesh_group(world, std::slice::from_ref(item), pass) {
            RenderCommandResult::Success
        } else {
            RenderCommandResult::Failure
        }
    }
}

/// Draws a translucent 3D landmark mesh tile item at its nearest depth, shaded once per pixel.
pub(crate) struct DrawMeshColor;
impl RenderCommand<LayerItem> for DrawMeshColor {
    fn render<'w>(
        world: &'w World,
        item: &LayerItem,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        if try_draw_mesh_group(world, std::slice::from_ref(item), pass) {
            RenderCommandResult::Success
        } else {
            RenderCommandResult::Failure
        }
    }
}

/// Clears stencil bit 7 (`STENCIL_MARK`) after a translucent 3D mesh layer finishes drawing.
pub(crate) struct DrawMeshStencilClear;
impl RenderCommand<LayerItem> for DrawMeshStencilClear {
    fn render<'w>(
        world: &'w World,
        _item: &LayerItem,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(pipeline) = resolve_mesh_pipeline(pass.as_ref().as_ref(), world) else {
            return RenderCommandResult::Failure;
        };
        let Some(clear_mark) = pipeline.clear_mark.as_ref() else {
            return RenderCommandResult::Failure;
        };
        pass.set_pipeline(clear_mark);
        pass.draw(0..3, 0..1);
        RenderCommandResult::Success
    }
}
