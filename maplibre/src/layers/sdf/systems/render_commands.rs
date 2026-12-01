use smallvec::SmallVec;

use crate::{
    render::{
        pass_refs::{initialized, DomainPassSlot, PassFrameRefs},
        projection::ProjectionGpuResources,
        render_phase::{
            ProjectionBinding, RenderCommand, RenderCommandResult, TranslucentItem,
            UNSET_ENTRY_SLOT,
        },
        resource::{IndexEntry, SlabBindCache},
        tracked_pass::TrackedRenderPass,
    },
    sdf::{textures::SymbolTextures, SymbolBufferPool, SymbolModePipelines, SymbolPipeline},
    tcs::world::World,
};

struct SymbolPassResources<'w> {
    mode: &'w SymbolModePipelines,
    projection: &'w ProjectionGpuResources,
    depth: &'w crate::sdf::depth::SymbolDepth,
    pool: &'w SymbolBufferPool,
    covering: &'w crate::sdf::covering::SymbolCovering,
    textures: &'w SymbolTextures,
}

fn resolve_symbol_resources<'w>(
    pass: &TrackedRenderPass<'w>,
    world: &'w World,
) -> Option<SymbolPassResources<'w>> {
    let refs = pass.as_ref().as_ref();
    let symbol_pipeline = PassFrameRefs::resolve_slot::<SymbolPipeline>(
        refs,
        DomainPassSlot::SymbolPipeline,
        || initialized(world),
    )?;
    let projection = PassFrameRefs::resolve_projection(refs, world)?;
    let depth = PassFrameRefs::resolve_slot::<crate::sdf::depth::SymbolDepth>(
        refs,
        DomainPassSlot::SymbolDepth,
        || initialized(world),
    )?;
    let pool = PassFrameRefs::resolve_symbol_pool(refs, world)?;
    let covering = PassFrameRefs::resolve_slot::<crate::sdf::covering::SymbolCovering>(
        refs,
        DomainPassSlot::SymbolCovering,
        || {
            world
                .resources
                .get::<crate::sdf::covering::SymbolCovering>()
        },
    )?;
    let textures = PassFrameRefs::resolve_slot::<SymbolTextures>(
        refs,
        DomainPassSlot::SymbolTextures,
        || world.resources.get::<SymbolTextures>(),
    )?;
    let mode = symbol_pipeline.for_globe(projection.is_globe_active(ProjectionBinding::View))?;
    Some(SymbolPassResources {
        mode,
        projection,
        depth,
        pool,
        covering,
        textures,
    })
}

fn resolve_symbol_instances<'w>(
    pass: &mut TrackedRenderPass<'w>,
    covering: &'w crate::sdf::covering::SymbolCovering,
    item: &TranslucentItem,
    whole: bool,
) -> Option<std::ops::Range<u32>> {
    if whole {
        let tile_instance = item.source_shape.instance_index()?;
        pass.set_vertex_buffer(1, covering.buffer.slice(..));
        Some(tile_instance..tile_instance + 1)
    } else {
        let range = item.source_shape.buffer_range()?;
        pass.set_vertex_buffer(1, covering.buffer.slice(range));
        Some(0..1)
    }
}

fn resolve_grouped_symbol_instances<'w>(
    pass: &mut TrackedRenderPass<'w>,
    covering: &'w crate::sdf::covering::SymbolCovering,
    item: &TranslucentItem,
    whole: bool,
) -> Option<std::ops::Range<u32>> {
    if whole {
        let tile_instance = item.source_shape.instance_index()?;
        Some(tile_instance..tile_instance + 1)
    } else {
        let range = item.source_shape.buffer_range()?;
        pass.set_vertex_buffer(1, covering.buffer.slice(range));
        Some(0..1)
    }
}

struct DeferredSymbolFill<'a, 'w> {
    item: &'a TranslucentItem,
    entry: &'w IndexEntry,
    bind_group: &'w wgpu::BindGroup,
}

fn draw_symbol_halo_pass<'a, 'w>(
    res: &SymbolPassResources<'w>,
    items: &'a [TranslucentItem],
    pass: &mut TrackedRenderPass<'w>,
    whole: bool,
    slabs: &mut SlabBindCache,
    deferred: &mut SmallVec<[DeferredSymbolFill<'a, 'w>; 16]>,
) {
    let mut last_pipeline: Option<*const wgpu::RenderPipeline> = None;
    for item in items {
        let Some(entry) =
            res.pool
                .as_ref()
                .resolve_entry(item.tile.coords, item.style_layer, item.entry_slot)
        else {
            continue;
        };
        let Some(binding) = res
            .textures
            .binding_by_id(item.tile.coords, item.style_layer)
        else {
            continue;
        };
        if entry.indices_buffer_range().is_empty() {
            tracing::error!("Tried to draw a vector tile without any vertices");
            continue;
        }
        let pipeline = if binding.separate_halo {
            if res.mode.fill.is_none() {
                continue;
            }
            let Some(halo) = res.mode.halo.as_ref() else {
                continue;
            };
            halo
        } else {
            let Some(combined) = res.mode.combined.as_ref() else {
                continue;
            };
            combined
        };
        let Some(instances) = resolve_grouped_symbol_instances(pass, res.covering, item, whole)
        else {
            continue;
        };
        if binding.separate_halo {
            deferred.push(DeferredSymbolFill {
                item,
                entry,
                bind_group: &binding.group,
            });
        }
        if !last_pipeline.is_some_and(|prev| std::ptr::eq(prev, pipeline)) {
            pass.set_pipeline(pipeline);
            last_pipeline = Some(pipeline);
        }
        pass.set_bind_group(1, &binding.group, &[]);
        let (first_idx, base_vertex) =
            res.pool
                .bind_layer_cached(pass, entry, (Some(2), whole), slabs);
        pass.draw_indexed(
            first_idx..first_idx + entry.indices_range().len() as u32,
            base_vertex,
            instances,
        );
    }
}

fn draw_symbol_fill_pass<'w>(
    res: &SymbolPassResources<'w>,
    deferred: &[DeferredSymbolFill<'_, 'w>],
    pass: &mut TrackedRenderPass<'w>,
    whole: bool,
    slabs: &mut SlabBindCache,
) {
    let Some(fill) = res.mode.fill.as_ref() else {
        return;
    };
    pass.set_pipeline(fill);
    for entry_fill in deferred {
        let Some(instances) =
            resolve_grouped_symbol_instances(pass, res.covering, entry_fill.item, whole)
        else {
            continue;
        };
        pass.set_bind_group(1, entry_fill.bind_group, &[]);
        let (first_idx, base_vertex) =
            res.pool
                .bind_layer_cached(pass, entry_fill.entry, (Some(2), whole), slabs);
        pass.draw_indexed(
            first_idx..first_idx + entry_fill.entry.indices_range().len() as u32,
            base_vertex,
            instances,
        );
    }
}

/// Batches contiguous same-layer symbol items so all glyph halos draw before any fill across tiles.
pub(crate) fn try_draw_symbol_group<'w>(
    world: &'w World,
    items: &[TranslucentItem],
    pass: &mut TrackedRenderPass<'w>,
) -> bool {
    let Some(first) = items.first() else {
        return false;
    };
    if first.entry_slot == UNSET_ENTRY_SLOT || items.len() <= 1 {
        return false;
    }
    let Some(res) = resolve_symbol_resources(pass, world) else {
        return false;
    };
    let whole = pass.base_vertex(world);
    pass.set_bind_group(
        0,
        res.projection.bind_group_for(ProjectionBinding::View),
        &[],
    );
    res.depth.bind(pass, 2);
    if whole {
        pass.set_vertex_buffer(1, res.covering.buffer.slice(..));
    }
    let mut slabs = SlabBindCache::default();
    let mut deferred = SmallVec::new();
    draw_symbol_halo_pass(&res, items, pass, whole, &mut slabs, &mut deferred);
    if !deferred.is_empty() {
        draw_symbol_fill_pass(&res, &deferred, pass, whole, &mut slabs);
    }
    true
}

fn draw_indices<'w>(
    pass: &mut TrackedRenderPass<'w>,
    pipeline: &'w SymbolModePipelines,
    (indices, base_vertex, instances): (std::ops::Range<u32>, i32, std::ops::Range<u32>),
    separate_halo: bool,
) -> RenderCommandResult {
    if separate_halo {
        let (Some(halo), Some(fill)) = (&pipeline.halo, &pipeline.fill) else {
            return RenderCommandResult::Failure;
        };
        // All halos must precede fills so an adjacent glyph cannot cover a finished stroke.
        pass.set_pipeline(halo);
        pass.draw_indexed(indices.clone(), base_vertex, instances.clone());
        pass.set_pipeline(fill);
        pass.draw_indexed(indices, base_vertex, instances);
    } else {
        let Some(combined) = &pipeline.combined else {
            return RenderCommandResult::Failure;
        };
        pass.set_pipeline(combined);
        pass.draw_indexed(indices, base_vertex, instances);
    }
    RenderCommandResult::Success
}

/// Fused symbol render command binding projection, depth, atlas texture, and drawing indices in
/// one resource query.
pub struct DrawSymbols;

impl RenderCommand<TranslucentItem> for DrawSymbols {
    fn render<'w>(
        world: &'w World,
        item: &TranslucentItem,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(res) = resolve_symbol_resources(pass, world) else {
            return RenderCommandResult::Failure;
        };
        let Some(entry) =
            res.pool
                .as_ref()
                .resolve_entry(item.tile.coords, item.style_layer, item.entry_slot)
        else {
            return RenderCommandResult::Failure;
        };
        let Some(binding) = res
            .textures
            .binding_by_id(item.tile.coords, item.style_layer)
        else {
            return RenderCommandResult::Failure;
        };
        if entry.indices_buffer_range().is_empty() {
            tracing::error!("Tried to draw a vector tile without any vertices");
            return RenderCommandResult::Failure;
        }
        let whole = pass.base_vertex(world);
        let Some(instances) = resolve_symbol_instances(pass, res.covering, item, whole) else {
            return RenderCommandResult::Failure;
        };
        pass.set_bind_group(
            0,
            res.projection.bind_group_for(ProjectionBinding::View),
            &[],
        );
        pass.set_bind_group(1, &binding.group, &[]);
        res.depth.bind(pass, 2);
        let (first, base_vertex) = res.pool.bind_layer(pass, entry, (Some(2), whole));
        draw_indices(
            pass,
            res.mode,
            (
                first..first + entry.indices_range().len() as u32,
                base_vertex,
                instances,
            ),
            binding.separate_halo,
        )
    }
}
