//! Shadow atlas preparation system and single-pass 2-cascade [`Node`].

use std::sync::atomic::Ordering;

use bytemuck::Pod;
use rustc_hash::FxHashSet;

mod lines;

use super::{
    cascade::{
        build_cache_key, compute_cascade_plan, compute_sunward_caster_tiles, hash_caster_tiles,
        tile_meta_if_in_range, CascadePlan, ShadowCacheKey, ShadowOrigin,
    },
    pipelines::ShadowPipelines,
    LineShadowDashHook, ShadowCasterTiles, ShadowConfig, ShadowFrameState, ShadowResources,
    TerrainShadowCasterHook, TileCasterMeta,
};
use crate::{
    context::MapContext,
    coords::WorldTileCoords,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        graph::{Node, RenderContext},
        memory_budget::MemoryBudget,
        pass_refs::{initialized, MeshPoolRef, VectorPoolRef},
        render_phase::UNSET_ENTRY_SLOT,
        resource::{buffer_pool::IndexEntry, BufferPool, Queue},
        shaders::{FillShaderFeatureMetadata, GpuShaderVertex, MeshVertex, PoolVertex},
        tile_view_pattern::WgpuTileViewPattern,
        RenderResources, ResolvedFrameLighting,
    },
    schedule::system::SystemResult,
    style::StyleLayerId,
    tcs::world::World,
};

const MAX_CASTER_DRAWS: usize = 512;

/// One indexed draw recorded from a vector or mesh pool during `SHADOW_PASS`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShadowCasterDraw {
    pub(crate) coords: WorldTileCoords,
    pub(crate) style_layer: StyleLayerId,
    pub(crate) compact: bool,
    pub(crate) uniform_fm: bool,
    pub(crate) meta_index: u32,
}

/// CPU-side caster draw list prepared in `Queue` for `SHADOW_PASS`.
#[derive(Clone, Debug, Default)]
pub(crate) struct ShadowDrawList {
    pub(crate) extrusions: Vec<ShadowCasterDraw>,
    pub(crate) meshes: Vec<ShadowCasterDraw>,
    pub(crate) lines: Vec<ShadowCasterDraw>,
}

/// Prepares shadow uniforms, sunward caster tile requests, cache keys, and caster draw lists.
pub(crate) fn shadow_prepare_system(ctx: &mut MapContext) -> SystemResult {
    let config = ctx
        .world
        .resources
        .get::<ShadowConfig>()
        .copied()
        .unwrap_or_default();
    let lighting =
        ResolvedFrameLighting::from_world_or_resolve(&ctx.world, &ctx.style, &ctx.view_state);
    if !config.enabled {
        prepare_disabled(ctx, lighting.terrain_sun_dir, config.ambient_floor);
    } else if lighting.shadows_suppressed_by_sun {
        prepare_disabled(ctx, lighting.local_sun_dir, config.ambient_floor);
    } else {
        prepare_enabled(ctx, config, &lighting);
    }
    Ok(())
}

fn prepare_disabled(ctx: &mut MapContext, sun_dir: [f32; 3], ambient_floor: f32) {
    let shadow = ctx
        .world
        .resources
        .get_or_init_mut::<Eventually<ShadowResources>>()
        .initialize(|| ShadowResources::new(&ctx.renderer.device, &ctx.renderer.queue));
    shadow.sync_disabled(&ctx.renderer.queue, sun_dir, ambient_floor);
    if let Some(tiles) = ctx.world.resources.get_mut::<ShadowCasterTiles>() {
        tiles.0.clear();
    } else {
        ctx.world.resources.insert(ShadowCasterTiles::default());
    }
    ctx.world.resources.insert(ShadowFrameState::disabled());
}

fn prepare_enabled(ctx: &mut MapContext, config: ShadowConfig, lighting: &ResolvedFrameLighting) {
    let atlas_height =
        config.effective_atlas_height(ctx.renderer.device.limits().max_texture_dimension_2d);
    let plan = compute_cascade_plan(
        &ctx.world,
        &ctx.style,
        &ctx.view_state,
        lighting,
        config,
        atlas_height,
    );
    let visible = collect_visible_tiles(&ctx.world);
    let memory_tight = ctx
        .world
        .resources
        .get::<MemoryBudget>()
        .is_some_and(MemoryBudget::is_tight);
    let casters = compute_sunward_caster_tiles(
        true,
        plan.sun_dir,
        &visible,
        f64::from(config.max_distance_m),
        plan.origin.meters_per_merc,
        memory_tight,
    );
    let caster_hash = hash_caster_tiles(&casters);
    ctx.world
        .resources
        .insert(ShadowCasterTiles(casters.clone()));
    let key = build_cache_key(
        &ctx.world,
        ctx.style.revision(),
        ctx.view_state.zoom().value(),
        (atlas_height, config.max_distance_m),
        &plan,
        caster_hash,
    );
    let cache_hit = sync_shadow_uniforms(ctx, atlas_height, key, &plan);
    let draws = if cache_hit {
        ShadowDrawList::default()
    } else {
        prepare_caster_draws(ctx, &plan, &visible, &casters, config.max_distance_m)
    };
    ctx.world.resources.insert(ShadowFrameState {
        enabled: true,
        render_needed: !cache_hit,
        atlas_height,
        cache_key: Some(key),
        draws,
    });
}

fn sync_shadow_uniforms(
    ctx: &mut MapContext,
    atlas_height: u32,
    key: ShadowCacheKey,
    plan: &CascadePlan,
) -> bool {
    let terrain_hook = ctx
        .world
        .resources
        .get::<TerrainShadowCasterHook>()
        .copied();
    let line_hook = ctx.world.resources.get::<LineShadowDashHook>().copied();
    let shadow = ctx
        .world
        .resources
        .get_or_init_mut::<Eventually<ShadowResources>>()
        .initialize(|| ShadowResources::new(&ctx.renderer.device, &ctx.renderer.queue));
    let was_enabled = shadow.last_enabled.swap(true, Ordering::Relaxed);
    let resized = shadow.ensure_enabled_resources(
        &ctx.renderer.device,
        &ctx.renderer.queue,
        atlas_height,
        terrain_hook.as_ref(),
        line_hook.as_ref(),
    );
    if !was_enabled || resized {
        clear_cached_key(shadow);
    }
    let cache_hit = shadow
        .last_cache_key
        .lock()
        .ok()
        .is_some_and(|guard| *guard == Some(key));
    shadow.upload_uniforms(&ctx.renderer.queue, &plan.uniforms, &plan.casters);
    cache_hit
}

fn prepare_caster_draws(
    ctx: &mut MapContext,
    plan: &CascadePlan,
    visible: &[WorldTileCoords],
    casters: &[WorldTileCoords],
    max_distance_m: f32,
) -> ShadowDrawList {
    let (list, metas) = collect_caster_draws(
        &ctx.world,
        plan.origin,
        ctx.view_state.style_zoom().value(),
        f64::from(max_distance_m),
        visible,
        casters,
    );
    if !metas.is_empty() {
        let shadow = ctx
            .world
            .resources
            .get_or_init_mut::<Eventually<ShadowResources>>()
            .initialize(|| ShadowResources::new(&ctx.renderer.device, &ctx.renderer.queue));
        shadow.upload_caster_metas(&ctx.renderer.device, &ctx.renderer.queue, &metas);
    }
    list
}

fn clear_cached_key(shadow: &ShadowResources) {
    if let Ok(mut guard) = shadow.last_cache_key.lock() {
        *guard = None;
    }
}

/// Render graph node executing the 2-cascade depth atlas pass before `MAIN_PASS`.
#[derive(Default)]
pub(crate) struct ShadowPassNode;

impl Node for ShadowPassNode {
    fn writes_custom_scene_depth(&self) -> bool {
        false
    }

    fn has_active_work(&self, _resources: &RenderResources, world: &World) -> bool {
        world
            .resources
            .get::<ShadowFrameState>()
            .is_some_and(|state| state.enabled && state.render_needed)
    }

    fn run(&self, render_context: &mut RenderContext, _resources: &RenderResources, world: &World) {
        let Some(Initialized(shadow)) = world.resources.get::<Eventually<ShadowResources>>() else {
            return;
        };
        let Some(frame) = world.resources.get::<ShadowFrameState>() else {
            shadow.executed_last_frame.store(false, Ordering::Relaxed);
            return;
        };
        let Some(key) = frame
            .cache_key
            .filter(|_| frame.enabled && frame.render_needed)
        else {
            shadow.executed_last_frame.store(false, Ordering::Relaxed);
            return;
        };
        let same_key = shadow
            .last_cache_key
            .lock()
            .ok()
            .is_some_and(|guard| *guard == Some(key));
        let (Some(pipelines), Some(atlas_view)) =
            (shadow.pipelines.as_ref(), shadow.atlas_view.as_ref())
        else {
            shadow.executed_last_frame.store(false, Ordering::Relaxed);
            return;
        };
        if same_key {
            shadow.executed_last_frame.store(false, Ordering::Relaxed);
            return;
        }
        record_shadow_pass(render_context, shadow, pipelines, atlas_view, frame, world);
        if let Ok(mut guard) = shadow.last_cache_key.lock() {
            *guard = Some(key);
        }
        shadow.executed_last_frame.store(true, Ordering::Relaxed);
    }
}

fn record_shadow_pass<'w>(
    render_context: &mut RenderContext<'_>,
    shadow: &'w ShadowResources,
    pipelines: &'w ShadowPipelines,
    atlas_view: &'w wgpu::TextureView,
    frame: &'w ShadowFrameState,
    world: &'w World,
) {
    let terrain_hook = world.resources.get::<TerrainShadowCasterHook>().copied();
    let vector_pool = initialized::<VectorPoolRef>(world);
    let mesh_pool = initialized::<MeshPoolRef>(world);
    let h = frame.atlas_height;
    let mut pass = render_context
        .command_encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: cfg!(debug_assertions).then_some("shadow_pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: atlas_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    let ext_stride = std::mem::size_of::<GpuShaderVertex>() as u64;
    let mesh_stride = std::mem::size_of::<MeshVertex>() as u64;
    for (cascade_idx, caster_bg) in shadow.caster_bind_groups.iter().enumerate() {
        let x = (cascade_idx as u32).saturating_mul(h);
        pass.set_viewport(x as f32, 0.0, h as f32, h as f32, 0.0, 1.0);
        pass.set_scissor_rect(x, 0, h, h);
        pass.set_bind_group(0, caster_bg, &[]);
        if let (Some(hook), Some(terrain_pipeline)) = (terrain_hook, pipelines.terrain.as_ref()) {
            (hook.draw)(&mut pass, terrain_pipeline, world);
        }
        if let (Some(pool), Some(meta_buf)) = (vector_pool, shadow.caster_meta_buffer.as_ref()) {
            draw_pool_casters(&mut pass, pool, meta_buf, &frame.draws.extrusions, |d| {
                if d.compact {
                    (&pipelines.extrusion_compact, 8, None)
                } else if d.uniform_fm {
                    (&pipelines.extrusion_std_uniform, ext_stride, None)
                } else {
                    (&pipelines.extrusion_std, ext_stride, Some(3))
                }
            });
        }
        if let (Some(pool), Some(meta_buf)) = (mesh_pool, shadow.caster_meta_buffer.as_ref()) {
            draw_pool_casters(&mut pass, pool, meta_buf, &frame.draws.meshes, |d| {
                let p = if d.uniform_fm {
                    &pipelines.mesh_std_uniform
                } else {
                    &pipelines.mesh_std
                };
                (p, mesh_stride, (!d.uniform_fm).then_some(3))
            });
        }
        if let Some(meta_buf) = shadow.caster_meta_buffer.as_ref() {
            lines::draw_line_casters(&mut pass, world, pipelines, meta_buf, &frame.draws.lines);
        }
    }
}

fn draw_pool_casters<'w, Q: Queue<wgpu::Buffer>, V: PoolVertex, I: Pod, TM: Pod, FM: Pod>(
    pass: &mut wgpu::RenderPass<'w>,
    pool: &'w BufferPool<Q, wgpu::Buffer, V, I, TM, FM>,
    meta_buf: &'w wgpu::Buffer,
    draws: &[ShadowCasterDraw],
    select: impl Fn(&ShadowCasterDraw) -> (&'w wgpu::RenderPipeline, u64, Option<u32>),
) {
    let meta_stride = std::mem::size_of::<TileCasterMeta>() as u64;
    for draw in draws {
        let Some(entry) =
            pool.as_ref()
                .resolve_entry(draw.coords, draw.style_layer, UNSET_ENTRY_SLOT)
        else {
            continue;
        };
        if entry.indices_range().is_empty() {
            continue;
        }
        let Some(meta_slab) = pool.metadata_for(entry) else {
            continue;
        };
        let (pipeline, vtx_stride, feature_slot) = select(draw);
        pass.set_pipeline(pipeline);
        let off = u64::from(draw.meta_index) * meta_stride;
        pass.set_vertex_buffer(1, meta_buf.slice(off..off + meta_stride));
        let meta_range = entry.layer_metadata_buffer_range();
        pass.set_vertex_buffer(2, meta_slab.slice(meta_range));
        bind_and_draw_indexed(pass, pool, entry, vtx_stride, feature_slot);
    }
}

fn bind_and_draw_indexed<'w, Q: Queue<wgpu::Buffer>, V: PoolVertex, I: Pod, TM: Pod, FM: Pod>(
    pass: &mut wgpu::RenderPass<'w>,
    pool: &'w BufferPool<Q, wgpu::Buffer, V, I, TM, FM>,
    entry: &IndexEntry,
    vtx_stride: u64,
    feature_slot: Option<u32>,
) {
    let (Some(idx_buf), Some(vtx_buf)) = (pool.indices_for(entry), pool.vertices_for(entry)) else {
        return;
    };
    let fm_buf = if feature_slot.is_some() {
        let Some(buf) = pool.feature_metadata_for(entry) else {
            return;
        };
        Some(buf)
    } else {
        None
    };
    let fmt = if entry.is_u16_indices() {
        wgpu::IndexFormat::Uint16
    } else {
        crate::render::INDEX_FORMAT
    };
    let idx_range = entry.indices_buffer_range();
    pass.set_index_buffer(idx_buf.slice(idx_range), fmt);
    let vtx_range = entry.vertices_buffer_range();
    let fm_range = entry.feature_metadata_buffer_range();
    if let Some(chunks) = entry.u16_chunks() {
        let fm_stride = std::mem::size_of::<FillShaderFeatureMetadata>() as u64;
        for (vtx_off, local) in chunks {
            let v0 = vtx_range
                .start
                .saturating_add(u64::from(*vtx_off) * vtx_stride);
            pass.set_vertex_buffer(0, vtx_buf.slice(v0..vtx_range.end));
            if let (Some(slot), Some(buf)) = (feature_slot, fm_buf) {
                let f0 = fm_range
                    .start
                    .saturating_add(u64::from(*vtx_off) * fm_stride);
                pass.set_vertex_buffer(slot, buf.slice(f0..fm_range.end));
            }
            pass.draw_indexed(local.start..local.end, 0, 0..1);
        }
    } else {
        pass.set_vertex_buffer(0, vtx_buf.slice(vtx_range));
        if let (Some(slot), Some(buf)) = (feature_slot, fm_buf) {
            pass.set_vertex_buffer(slot, buf.slice(fm_range));
        }
        pass.draw_indexed(0..entry.indices_range().len() as u32, 0, 0..1);
    }
}

fn collect_visible_tiles(world: &World) -> Vec<WorldTileCoords> {
    let mut set = FxHashSet::default();
    if let Some(tvp) = initialized::<WgpuTileViewPattern>(world) {
        set.extend(tvp.iter().map(|t| t.coords()));
    }
    if let Some(hook) = world.resources.get::<TerrainShadowCasterHook>() {
        (hook.extend_visible_tiles)(world, &mut set);
    }
    let mut tiles: Vec<WorldTileCoords> = set.into_iter().collect();
    tiles.sort_unstable();
    tiles
}

fn collect_caster_draws(
    world: &World,
    origin: ShadowOrigin,
    style_zoom: f64,
    max_distance_m: f64,
    visible: &[WorldTileCoords],
    casters: &[WorldTileCoords],
) -> (ShadowDrawList, Vec<TileCasterMeta>) {
    let mut keep: FxHashSet<WorldTileCoords> = visible.iter().copied().collect();
    keep.extend(casters.iter().copied());
    let mut list = ShadowDrawList::default();
    let mut metas = Vec::new();
    let range_m = max_distance_m * 1.5;
    if let Some(pool) = initialized::<VectorPoolRef>(world) {
        collect_pool_draws(
            pool.as_ref().iter().flatten(),
            ("fill-extrusion", true),
            (origin, style_zoom, range_m),
            &keep,
            (&mut metas, &mut list.extrusions),
        );
        lines::collect_line_casters(
            pool.as_ref().iter().flatten(),
            (origin, style_zoom, range_m),
            &keep,
            (&mut metas, &mut list.lines),
        );
    }
    if let Some(pool) = initialized::<MeshPoolRef>(world) {
        collect_pool_draws(
            pool.as_ref().iter().flatten(),
            ("mesh", false),
            (origin, style_zoom, range_m),
            &keep,
            (&mut metas, &mut list.meshes),
        );
    }
    (list, metas)
}

fn collect_pool_draws<'a>(
    entries: impl Iterator<Item = &'a IndexEntry>,
    (layer_type, allow_compact): (&str, bool),
    (origin, style_zoom, range_m): (ShadowOrigin, f64, f64),
    keep: &FxHashSet<WorldTileCoords>,
    (metas, out): (&mut Vec<TileCasterMeta>, &mut Vec<ShadowCasterDraw>),
) {
    for entry in entries {
        if metas.len() >= MAX_CASTER_DRAWS {
            return;
        }
        if entry.style_layer.is_hidden()
            || entry.style_layer.type_ != layer_type
            || entry.indices_range().is_empty()
        {
            continue;
        }
        let Some(meta) = tile_meta_if_in_range(entry.coords, origin, style_zoom, range_m, keep)
        else {
            continue;
        };
        let meta_index = metas.len() as u32;
        metas.push(meta);
        out.push(ShadowCasterDraw {
            coords: entry.coords,
            style_layer: entry.style_layer_id,
            compact: allow_compact && entry.is_compact_extrusion(),
            uniform_fm: entry.is_uniform_feature_metadata(),
            meta_index,
        });
    }
}
