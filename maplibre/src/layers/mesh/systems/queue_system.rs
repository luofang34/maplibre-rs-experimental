//! Queues 3D landmark meshes with atomic HLOD switching, 3D culling, and indirect batching.

mod batch;

use std::ops::Range;

use batch::prepare_indirect_batches;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    hlod_cover::{
        evaluate_atomic_hlod, is_mesh_tile_ready, visible_cluster_runs, HlodScratch, MeshFrustum,
    },
    render_commands::{DrawMeshColor, DrawMeshDepth, DrawMeshOpaque, DrawMeshStencilClear},
    resource_system::IndirectDrawBuffer,
};
use crate::{
    context::MapContext,
    coords::WorldTileCoords,
    io::tile_sources::TileKind,
    mesh::{style_has_mesh_layers, MeshBufferPool, MeshLayerBucketComponent},
    render::{
        eventually::{Eventually, Eventually::Initialized},
        pass_refs::DrawCapabilities,
        render_phase::{
            DrawIndexedIndirectArgs, DrawState, LayerDrawKind, LayerItem, MaskGroup,
            ProjectionBinding, RenderPhase, SortedRun, UNSET_ENTRY_SLOT,
        },
        resource::buffer_pool::IndexEntry,
        tile_view_pattern::{ShapeDrawData, WgpuTileViewPattern},
    },
    schedule::system::SystemResult,
    style::{
        layer::{layer_translate_pixels, LayerPaint, StyleLayer},
        StyleLayerId,
    },
    tcs::tiles::{Tile, Tiles},
};

const PASS_KEY_DEPTH: f32 = 0.0;
const PASS_KEY_COLOR: f32 = 1.0;
const PASS_KEY_CLEAR: f32 = 2.0;

#[derive(Clone, Copy)]
struct CandidateMesh {
    wrap: i32,
    coords: WorldTileCoords,
    layer_index: u32,
    style_layer: StyleLayerId,
    entry_slot: u16,
    source_shape: ShapeDrawData,
    is_translucent: bool,
    v_buf_addr: usize,
    i_buf_addr: usize,
    index_u16: bool,
    meta_buf_addr: usize,
    meta_offset: u64,
    first_index: u32,
    base_vertex: i32,
    usable_indices: u32,
    can_whole_bind: bool,
}

#[derive(Clone, Copy)]
struct QueuedMeshDraw {
    cand: CandidateMesh,
    draw_kind: LayerDrawKind,
    run: Option<SortedRun>,
}

impl QueuedMeshDraw {
    #[inline]
    fn batch_key(&self) -> (u32, u8, usize, usize, bool, usize, u64, u8) {
        (
            self.cand.layer_index,
            draw_kind_rank(self.draw_kind),
            self.cand.v_buf_addr,
            self.cand.i_buf_addr,
            self.cand.index_u16,
            self.cand.meta_buf_addr,
            self.cand.meta_offset,
            u8::from(self.cand.coords.z),
        )
    }

    #[inline]
    fn clamped_index_range(&self) -> Range<u32> {
        let usable = self.cand.usable_indices;
        match self.run {
            Some(run) if run.end != u32::MAX => run.start.min(usable)..run.end.min(usable),
            _ => 0..usable,
        }
    }
}

/// Persistent scratch collections reused every frame to eliminate per-frame queue allocations.
#[derive(Default)]
pub(crate) struct MeshPhaseCache {
    view_targets: FxHashSet<(i32, WorldTileCoords)>,
    wrap_targets: FxHashMap<i32, Vec<WorldTileCoords>>,
    seen_candidates: FxHashSet<(i32, WorldTileCoords, u32)>,
    candidates: Vec<CandidateMesh>,
    active_coords: Vec<WorldTileCoords>,
    hlod: HlodScratch,
    cleared_layers: FxHashSet<StyleLayerId>,
    runs_scratch: Vec<Range<u32>>,
    draw_records: Vec<QueuedMeshDraw>,
    indirect_args: Vec<DrawIndexedIndirectArgs>,
}

impl MeshPhaseCache {
    fn clear(&mut self) {
        self.view_targets.clear();
        for list in self.wrap_targets.values_mut() {
            list.clear();
        }
        self.seen_candidates.clear();
        self.candidates.clear();
        self.active_coords.clear();
        self.hlod.clear();
        self.cleared_layers.clear();
        self.runs_scratch.clear();
        self.draw_records.clear();
        self.indirect_args.clear();
    }
}

pub(crate) fn queue_system(
    MapContext {
        style,
        view_state,
        world,
        renderer,
        ..
    }: &mut MapContext,
) -> SystemResult {
    if !style_has_mesh_layers(style) || renderer.settings.buffer_pools.is_empty() {
        return Ok(());
    }
    let mut cache = world
        .resources
        .remove::<MeshPhaseCache>()
        .unwrap_or_default();
    let mut indirect = world.resources.remove::<IndirectDrawBuffer>();
    let whole = world
        .resources
        .get::<DrawCapabilities>()
        .is_some_and(|caps| caps.base_vertex);
    let mesh_light =
        crate::render::ResolvedFrameLighting::from_world_or_resolve(world, style, view_state)
            .mesh_light();
    cache.clear();
    if let Some(ind) = indirect.as_mut() {
        ind.batches.clear();
    }
    if let Some((Initialized(tvp), Initialized(mesh_pool), layer_phase)) =
        world.resources.query_mut::<(
            &Eventually<WgpuTileViewPattern>,
            &Eventually<MeshBufferPool>,
            &mut RenderPhase<LayerItem>,
        )>()
    {
        let frustum = MeshFrustum::from_view(view_state, style);
        let style_zoom = view_state.style_zoom().value();
        let bearing = view_state.camera().get_bearing().0;
        collect_candidates(tvp, mesh_pool, style_zoom, &mut cache);
        build_draw_records(
            &world.tiles,
            mesh_pool,
            (style_zoom, bearing),
            frustum.as_ref(),
            &mut cache,
        );
        emit_sorted_phase_items(layer_phase, &mut cache);
        if let Some(ind) = indirect.as_mut()
            && whole
        {
            prepare_indirect_batches(
                (&renderer.device, &renderer.queue, mesh_light, view_state),
                mesh_pool,
                &cache.draw_records,
                &mut cache.indirect_args,
                ind,
            );
        }
    }
    if let Some(ind) = indirect {
        world.resources.insert(ind);
    }
    world.resources.insert(cache);
    Ok(())
}

fn collect_candidates(
    tvp: &WgpuTileViewPattern,
    pool: &MeshBufferPool,
    style_zoom: f64,
    cache: &mut MeshPhaseCache,
) {
    let pool_index = pool.as_ref();
    for view_tile in tvp.iter() {
        let target_coords = view_tile.coords();
        let target_z = u8::from(target_coords.z);
        view_tile.render_kind(TileKind::Vector, |shape| {
            cache.view_targets.insert((shape.wrap, target_coords));
            let coords = shape.coords();
            let Some(entries) = pool_index.get_layers(coords) else {
                return;
            };
            let source_shape = shape.draw_data();
            for (slot_idx, entry) in entries.iter().enumerate() {
                if !is_mesh_entry_visible(entry, style_zoom, target_z) {
                    continue;
                }
                let key = (shape.wrap, coords, entry.style_layer.index);
                if !cache.seen_candidates.insert(key) {
                    continue;
                }
                let (Some(v_buf), Some(i_buf), Some(m_buf)) = (
                    pool.vertices_for(entry),
                    pool.indices_for(entry),
                    pool.metadata_for(entry),
                ) else {
                    continue;
                };
                cache.candidates.push(CandidateMesh {
                    wrap: shape.wrap,
                    coords,
                    layer_index: entry.style_layer.index,
                    style_layer: entry.style_layer_id,
                    entry_slot: u16::try_from(slot_idx).unwrap_or(UNSET_ENTRY_SLOT),
                    source_shape,
                    is_translucent: mesh_entry_is_translucent(&entry.style_layer, style_zoom),
                    v_buf_addr: std::ptr::from_ref(v_buf) as usize,
                    i_buf_addr: std::ptr::from_ref(i_buf) as usize,
                    index_u16: entry.is_u16_indices(),
                    meta_buf_addr: std::ptr::from_ref(m_buf) as usize,
                    meta_offset: entry.layer_metadata_buffer_range().start,
                    first_index: entry.whole_buffer_indices().start,
                    base_vertex: entry.base_vertex(),
                    usable_indices: entry.indices_range().len() as u32,
                    can_whole_bind: !entry.is_uniform_feature_metadata()
                        && !entry.is_dual_feature_metadata()
                        && !entry.feature_metadata_buffer_range().is_empty(),
                });
            }
        });
    }
    for &(wrap, coords) in &cache.view_targets {
        cache.wrap_targets.entry(wrap).or_default().push(coords);
    }
}

fn build_draw_records(
    tiles: &Tiles,
    pool: &MeshBufferPool,
    (style_zoom, bearing): (f64, f64),
    frustum: Option<&MeshFrustum>,
    cache: &mut MeshPhaseCache,
) {
    if cache.candidates.is_empty() {
        return;
    }
    cache.candidates.sort_unstable_by_key(|c| {
        (
            c.layer_index,
            c.wrap,
            u8::from(c.coords.z),
            c.coords.y,
            c.coords.x,
        )
    });
    let pool_index = pool.as_ref();
    let mut start = 0_usize;
    while let Some(first) = cache.candidates.get(start).copied() {
        let mut end = start + 1;
        while cache
            .candidates
            .get(end)
            .is_some_and(|c| c.layer_index == first.layer_index && c.wrap == first.wrap)
        {
            end += 1;
        }
        process_layer_wrap_chunk(
            tiles,
            pool_index,
            (start, end),
            (style_zoom, bearing),
            frustum,
            cache,
        );
        start = end;
    }
    cache
        .draw_records
        .sort_unstable_by_key(QueuedMeshDraw::batch_key);
}

fn process_layer_wrap_chunk(
    tiles: &Tiles,
    pool_index: &crate::render::resource::buffer_pool::RingIndex,
    (start, end): (usize, usize),
    (style_zoom, bearing): (f64, f64),
    frustum: Option<&MeshFrustum>,
    cache: &mut MeshPhaseCache,
) {
    let Some(first) = cache.candidates.get(start).copied() else {
        return;
    };
    let Some(first_entry) =
        pool_index.resolve_entry(first.coords, first.style_layer, first.entry_slot)
    else {
        return;
    };
    let layer_id = first_entry.style_layer.id.as_str();
    let translate_px =
        layer_translate_pixels(first_entry.style_layer.paint.as_ref(), style_zoom, bearing);
    cache.active_coords.clear();
    if let Some(slice) = cache.candidates.get(start..end) {
        cache.active_coords.extend(slice.iter().map(|c| c.coords));
    }
    let targets = cache
        .wrap_targets
        .get(&first.wrap)
        .map_or(&[][..], Vec::as_slice);
    evaluate_atomic_hlod(
        &cache.active_coords,
        targets,
        |c| is_mesh_tile_ready(tiles, pool_index, c, layer_id),
        &mut cache.hlod,
    );
    let Some(slice) = cache.candidates.get(start..end) else {
        return;
    };
    for &cand in slice {
        if cache.hlod.retired.contains(&cand.coords)
            || cache.hlod.suppressed.contains(&cand.coords)
            || cand.usable_indices == 0
        {
            continue;
        }
        let px_to_tile = 8.0 * 2.0_f32.powf(f32::from(u8::from(cand.coords.z)) - style_zoom as f32);
        let tx = [
            (translate_px[0] as f32) * px_to_tile,
            (translate_px[1] as f32) * px_to_tile,
        ];
        let bucket = tiles
            .query::<&MeshLayerBucketComponent>(cand.coords)
            .and_then(|comp| comp.layers.iter().find(|b| b.style_layer_id == layer_id));
        let use_runs = if let Some(bucket) = bucket {
            if !visible_cluster_runs(
                bucket,
                cand.coords,
                cand.wrap,
                tx,
                frustum,
                &mut cache.runs_scratch,
            ) {
                continue;
            }
            !cache.runs_scratch.is_empty()
        } else {
            false
        };
        push_candidate_draws(cand, use_runs, &cache.runs_scratch, &mut cache.draw_records);
    }
}

fn push_candidate_draws(
    cand: CandidateMesh,
    use_runs: bool,
    runs: &[Range<u32>],
    out: &mut Vec<QueuedMeshDraw>,
) {
    let mut push = |kind, key, start, end| {
        out.push(QueuedMeshDraw {
            cand,
            draw_kind: kind,
            run: Some(SortedRun { key, start, end }),
        });
    };
    // Emit uniform SortedRun keys so PhaseSort preserves slab-locality order across mixed tiles.
    if !cand.is_translucent {
        if use_runs {
            for r in runs {
                push(LayerDrawKind::MeshOpaque, 0.0, r.start, r.end);
            }
        } else {
            push(LayerDrawKind::MeshOpaque, 0.0, 0, u32::MAX);
        }
    } else if use_runs {
        for r in runs {
            push(LayerDrawKind::MeshDepth, PASS_KEY_DEPTH, r.start, r.end);
            push(LayerDrawKind::MeshColor, PASS_KEY_COLOR, r.start, r.end);
        }
    } else {
        push(LayerDrawKind::MeshDepth, PASS_KEY_DEPTH, 0, u32::MAX);
        push(LayerDrawKind::MeshColor, PASS_KEY_COLOR, 0, u32::MAX);
    }
}

fn emit_sorted_phase_items(phase: &mut RenderPhase<LayerItem>, cache: &mut MeshPhaseCache) {
    for rec in &cache.draw_records {
        let draw_fn: &'static dyn crate::render::render_phase::Draw<LayerItem> = match rec.draw_kind
        {
            LayerDrawKind::MeshOpaque => &DrawState::<LayerItem, DrawMeshOpaque>::INSTANCE,
            LayerDrawKind::MeshDepth => &DrawState::<LayerItem, DrawMeshDepth>::INSTANCE,
            LayerDrawKind::MeshColor => &DrawState::<LayerItem, DrawMeshColor>::INSTANCE,
            _ => continue,
        };
        phase.add(LayerItem {
            projection: ProjectionBinding::View,
            draw_function: draw_fn,
            index: rec.cand.layer_index,
            generate_borders: false,
            style_layer: rec.cand.style_layer,
            entry_slot: rec.cand.entry_slot,
            tile: Tile {
                coords: rec.cand.coords,
            },
            source_shape: rec.cand.source_shape,
            mask_group: MaskGroup::Unmasked,
            draw_kind: rec.draw_kind,
            run: rec.run,
        });
        if rec.cand.is_translucent
            && rec.draw_kind == LayerDrawKind::MeshColor
            && cache.cleared_layers.insert(rec.cand.style_layer)
        {
            phase.add(LayerItem {
                projection: ProjectionBinding::View,
                draw_function: &DrawState::<LayerItem, DrawMeshStencilClear>::INSTANCE,
                index: rec.cand.layer_index,
                generate_borders: false,
                style_layer: rec.cand.style_layer,
                entry_slot: UNSET_ENTRY_SLOT,
                tile: Tile {
                    coords: rec.cand.coords,
                },
                source_shape: rec.cand.source_shape,
                mask_group: MaskGroup::Unmasked,
                draw_kind: LayerDrawKind::MeshStencilClear,
                run: Some(SortedRun {
                    key: PASS_KEY_CLEAR,
                    start: 0,
                    end: 0,
                }),
            });
        }
    }
}

#[inline]
fn draw_kind_rank(kind: LayerDrawKind) -> u8 {
    match kind {
        LayerDrawKind::MeshOpaque => 0,
        LayerDrawKind::MeshDepth => 1,
        LayerDrawKind::MeshColor => 2,
        _ => 3,
    }
}

fn is_mesh_entry_visible(entry: &IndexEntry, style_zoom: f64, target_z: u8) -> bool {
    if !entry
        .style_layer
        .is_visible_for_tile(style_zoom, u8::from(entry.coords.z), target_z)
    {
        return false;
    }
    match entry.style_layer.paint.as_ref() {
        Some(LayerPaint::Mesh(paint)) => {
            paint.has_per_feature_opacity() || paint.layer_opacity_at(style_zoom) > 0.0
        }
        _ => true,
    }
}

fn mesh_entry_is_translucent(layer: &StyleLayer, style_zoom: f64) -> bool {
    match layer.paint.as_ref() {
        Some(LayerPaint::Mesh(paint)) => {
            paint.has_per_feature_opacity() || paint.layer_opacity_at(style_zoom) < 0.999
        }
        _ => false,
    }
}
