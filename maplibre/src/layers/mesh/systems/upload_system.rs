//! Uploads 3D landmark mesh buckets to [`MeshBufferPool`] and re-grounds `Ground` meshes on DEM updates.

mod pool_sync;
#[cfg(test)]
mod tests;

use std::{fmt::Debug, mem, sync::Arc, time::Duration};

use pool_sync::{
    current_style_and_view_keys, mesh_layer_metadata, sync_pool_style_layers,
    update_pool_layer_metadata, GenericMeshPool, MeshStyleKey, MeshUploadState, MeshViewKey,
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    context::MapContext,
    coords::WorldTileCoords,
    io::{tile_sources::TileKind, vector_tile::MeshHeightMode},
    mesh::{
        elevation::{apply_ground_offsets_into, sample_tile_ground_meters},
        style_has_mesh_layers, AvailableMeshLayerBucket, MeshBufferPool, MeshLayerBucketComponent,
    },
    render::{
        eventually::{Eventually, Eventually::Initialized},
        frame_signals::defer_uploads,
        memory_budget::{FrameUploads, UploadKind},
        resource::{AllocationError, LayerGeometryUpload, OverAlignedVertexBuffer, Queue},
        shaders::{FillShaderFeatureMetadata, MeshVertex},
        tile_view_pattern::WgpuTileViewPattern,
    },
    schedule::system::SystemResult,
    style::{layer::StyleLayer, Style},
    tcs::tiles::Tiles,
    terrain::{
        dem_lookup::DemLookup,
        source::{dem_source, DemSource},
    },
};

type OffsetKey = (bool, WorldTileCoords, usize);
type OffsetMap = FxHashMap<OffsetKey, Vec<f32>>;
type SyncKeys<'a> = (MeshStyleKey, MeshViewKey, u64, u64, Option<&'a DemSource>);
type RunKeys<'a> = (MeshStyleKey, MeshViewKey, u64, Option<&'a DemSource>);
type MeshState<'a> = (&'a FxHashSet<WorldTileCoords>, &'a mut MeshUploadState);

struct Pass<'a, Q: Queue<B>, B: Debug> {
    pool: &'a mut GenericMeshPool<Q, B>,
    queue: &'a Q,
    layers: &'a FxHashMap<String, Arc<StyleLayer>>,
    meta: (MeshViewKey, (u64, u64), u64),
    protected: &'a FxHashSet<WorldTileCoords>,
    offsets: &'a OffsetMap,
    scratch: &'a mut Vec<MeshVertex>,
    frame: Option<&'a mut FrameUploads>,
    timing: (instant::Instant, Option<Duration>),
    any: bool,
    deferred: bool,
}

impl<Q: Queue<B>, B: Debug> Pass<'_, Q, B> {
    fn stop(&mut self, bytes: Option<usize>) -> bool {
        let Some(f) = self.frame.as_deref() else {
            return false;
        };
        let timed = self.any && self.timing.1.is_some_and(|l| self.timing.0.elapsed() >= l);
        let hit = timed
            || bytes.map_or_else(
                || f.geometry_tiles_exhausted_for(false),
                |b| !f.can_take(UploadKind::Geometry, b),
            );
        self.deferred |= hit;
        hit
    }

    fn take(&mut self, bytes: usize) {
        self.any = true;
        if let Some(f) = self.frame.as_deref_mut() {
            let _ = f.take(UploadKind::Geometry, bytes);
        }
    }

    fn process_tile(&mut self, tiles: &mut Tiles, coords: WorldTileCoords) -> bool {
        let Some(comp) = tiles.query_mut::<&mut MeshLayerBucketComponent>(coords) else {
            return true;
        };
        let (mut ok, mut did) = self.process_committed(comp, coords);
        if !self.deferred {
            let (pok, pdid) = self.process_pending(comp, coords);
            ok &= pok;
            did |= pdid;
        }
        if did && let Some(f) = self.frame.as_deref_mut() {
            f.count_geometry_tile();
        }
        if ok && !self.deferred && comp.pending_replacements.is_empty() {
            (comp.uploaded_stamp, comp.dem_epoch) = (Some(self.meta.1), self.meta.2);
        }
        ok && !self.deferred
    }

    fn try_upload(
        &mut self,
        b: &mut AvailableMeshLayerBucket,
        sl: &Arc<StyleLayer>,
        key: OffsetKey,
        replace: bool,
    ) -> Option<bool> {
        let bytes = bucket_bytes(b);
        if self.deferred || self.stop(Some(bytes)) {
            return None;
        }
        let ok = self.upload_or_replace(b, sl, self.offsets.get(&key).map(Vec::as_slice), replace);
        if ok {
            self.take(bytes);
            b.release_cpu_geometry_if_absolute();
        }
        Some(ok)
    }

    fn process_pending(
        &mut self,
        comp: &mut MeshLayerBucketComponent,
        coords: WorldTileCoords,
    ) -> (bool, bool) {
        if comp.pending_replacements.is_empty() {
            return (true, false);
        }
        let (mut rem, mut all_ok, mut did) = (Vec::new(), true, false);
        for (idx, mut b) in mem::take(&mut comp.pending_replacements)
            .into_iter()
            .enumerate()
        {
            if !b.buffer.has_drawable_geometry() {
                self.pool.remove_layer(coords, &b.style_layer_id);
                comp.commit_replacement(b);
                continue;
            }
            let Some(sl) = self.layers.get(&b.style_layer_id).cloned() else {
                self.pool.remove_layer(coords, &b.style_layer_id);
                comp.layers.retain(|l| l.style_layer_id != b.style_layer_id);
                continue;
            };
            match self.try_upload(&mut b, &sl, (false, coords, idx), true) {
                Some(true) => {
                    did = true;
                    comp.commit_replacement(b);
                }
                _ => {
                    rem.push(b);
                    all_ok = false;
                }
            }
        }
        comp.pending_replacements = rem;
        (all_ok, did)
    }

    fn process_committed(
        &mut self,
        comp: &mut MeshLayerBucketComponent,
        coords: WorldTileCoords,
    ) -> (bool, bool) {
        let (mut all_ok, mut any_empty, mut did) = (true, false, false);
        for (idx, b) in comp.layers.iter_mut().enumerate() {
            if comp
                .pending_replacements
                .iter()
                .any(|r| r.style_layer_id == b.style_layer_id)
            {
                continue;
            }
            if !b.buffer.has_drawable_geometry() {
                self.pool.remove_layer(coords, &b.style_layer_id);
                any_empty = true;
                continue;
            }
            let Some(sl) = self.layers.get(&b.style_layer_id).cloned() else {
                continue;
            };
            let key = (true, coords, idx);
            if self.pool.has_layer(coords, &b.style_layer_id) {
                if b.height_mode == MeshHeightMode::Ground && comp.dem_epoch != self.meta.2 {
                    let vb = b.buffer.vertices.len() * mem::size_of::<MeshVertex>();
                    if self.stop(Some(vb)) {
                        all_ok = false;
                        break;
                    }
                    apply_ground_offsets_into(
                        b,
                        self.offsets.get(&key).map(Vec::as_slice),
                        self.scratch,
                    );
                    if let Some(e) = self
                        .pool
                        .as_ref()
                        .get_layers(coords)
                        .and_then(|es| es.iter().find(|e| e.style_layer.id == b.style_layer_id))
                    {
                        self.pool.update_vertices(self.queue, e, self.scratch);
                        self.take(vb);
                        did = true;
                    }
                }
                continue;
            }
            if b.cpu_released {
                comp.evicted_after_release = true;
                continue;
            }
            match self.try_upload(b, &sl, key, false) {
                Some(true) => did = true,
                Some(false) => all_ok = false,
                None => {
                    all_ok = false;
                    break;
                }
            }
        }
        if any_empty {
            comp.layers.retain(|b| b.buffer.has_drawable_geometry());
        }
        (all_ok, did)
    }

    fn upload_or_replace(
        &mut self,
        b: &mut AvailableMeshLayerBucket,
        sl: &Arc<StyleLayer>,
        offs: Option<&[f32]>,
        replace: bool,
    ) -> bool {
        let meta = mesh_layer_metadata(sl, b.coords.z, self.meta.0);
        let elevated = (b.height_mode == MeshHeightMode::Ground && offs.is_some()).then(|| {
            apply_ground_offsets_into(b, offs, self.scratch);
            OverAlignedVertexBuffer::from_vecs(
                mem::take(self.scratch),
                mem::take(&mut b.buffer.indices),
                b.buffer.usable_indices,
            )
        });
        let geometry = elevated.as_ref().unwrap_or(&b.buffer);
        let make = || LayerGeometryUpload {
            style_layer: Arc::clone(sl),
            geometry,
            layer_metadata: meta,
            feature_metadata: &b.vertex_colors,
        };
        let (pool, q, pr) = (&mut *self.pool, self.queue, self.protected);
        let res = if replace {
            match pool.replace_layer_geometry_unless(q, b.coords, make(), |c| pr.contains(&c)) {
                Err(AllocationError::Capacity { .. })
                    if pool.has_layer(b.coords, &b.style_layer_id) =>
                {
                    pool.remove_layer(b.coords, &b.style_layer_id);
                    pool.allocate_layer_geometry_unless(q, b.coords, make(), |c| pr.contains(&c))
                }
                other => other,
            }
        } else {
            pool.allocate_layer_geometry_unless(q, b.coords, make(), |c| pr.contains(&c))
        };
        if let Some(mut buf) = elevated {
            b.buffer.indices = mem::take(&mut buf.buffer.indices);
            *self.scratch = mem::take(&mut buf.buffer.vertices);
        }
        if let Err(err) = res {
            tracing::debug!(coords = %b.coords, layer = %b.style_layer_id, ?err, "mesh upload deferred");
            return false;
        }
        true
    }
}

pub(crate) fn upload_system(
    MapContext {
        world,
        style,
        view_state,
        renderer,
        ..
    }: &mut MapContext,
) -> SystemResult {
    if renderer.settings.buffer_pools.is_empty() {
        return Ok(());
    }
    let has_mesh = style_has_mesh_layers(style);
    let mut state = world
        .resources
        .remove::<MeshUploadState>()
        .unwrap_or_default();
    let Some(mut pool_res) = world.resources.remove::<Eventually<MeshBufferPool>>() else {
        world.resources.insert(state);
        return Ok(());
    };
    let had_budget = world.resources.exists::<FrameUploads>();
    let mut uploads = world.resources.remove::<FrameUploads>().unwrap_or_default();
    let mut deferred = false;
    if let Initialized(pool) = &mut pool_res
        && (has_mesh || pool.as_ref().iter().next().is_some())
    {
        let (sk, vk) = current_style_and_view_keys(style, view_state);
        let (de, me, cfg) = (
            crate::terrain::dem_arrival_epoch(world),
            crate::tcs::tile_epochs::mesh_arrival_epoch(world),
            dem_source(style),
        );
        let mut prot = FxHashSet::default();
        if let Some(Initialized(tvp)) = world.resources.get::<Eventually<WgpuTileViewPattern>>() {
            for v in tvp.iter() {
                v.render_kind(TileKind::Vector, |s| {
                    let _ = prot.insert(s.coords());
                });
            }
        }
        deferred = sync_inner(
            &mut world.tiles,
            pool,
            &renderer.queue,
            style,
            (sk, vk, me, de, cfg.as_ref()),
            (&prot, &mut state),
            Some(&mut uploads),
        );
    }
    if had_budget {
        world.resources.insert(uploads);
    }
    world.resources.insert(pool_res);
    world.resources.insert(state);
    if deferred {
        defer_uploads(world);
    }
    Ok(())
}

#[cfg(test)]
fn sync_pool_and_upload_tiles<Q: Queue<B>, B: Debug>(
    tiles: &mut Tiles,
    pool: &mut GenericMeshPool<Q, B>,
    queue: &Q,
    style: &Style,
    keys: SyncKeys<'_>,
    state: MeshState<'_>,
) {
    let _ = sync_inner(tiles, pool, queue, style, keys, state, None);
}

fn sync_inner<Q: Queue<B>, B: Debug>(
    tiles: &mut Tiles,
    pool: &mut GenericMeshPool<Q, B>,
    queue: &Q,
    style: &Style,
    (sk, vk, me, de, cfg): SyncKeys<'_>,
    (prot, state): MeshState<'_>,
    frame: Option<&mut FrameUploads>,
) -> bool {
    let (sc, vc) = (
        state.last_style_key != Some(sk),
        state.last_view_key != Some(vk),
    );
    if sc || vc {
        let layers = state.style_layers(style);
        if sc {
            sync_pool_style_layers(pool, layers);
        }
        update_pool_layer_metadata(pool, queue, layers, vk);
        (state.last_style_key, state.last_view_key) = (Some(sk), Some(vk));
    }
    let wk = (sk.style_rev, me, de, pool.eviction_generation());
    if state.last_work_key == Some(wk) {
        return false;
    }
    let _ = state.style_layers(style);
    let (done, deferred) = run_inner(tiles, pool, queue, (sk, vk, de, cfg), (prot, state), frame);
    state.last_work_key = (done && !deferred).then_some(wk);
    deferred
}

#[cfg(test)]
fn run_mesh_uploads<Q: Queue<B>, B: Debug>(
    tiles: &mut Tiles,
    pool: &mut GenericMeshPool<Q, B>,
    queue: &Q,
    keys: RunKeys<'_>,
    state: MeshState<'_>,
) -> bool {
    run_inner(tiles, pool, queue, keys, state, None).0
}

fn run_inner<Q: Queue<B>, B: Debug>(
    tiles: &mut Tiles,
    pool: &mut GenericMeshPool<Q, B>,
    queue: &Q,
    (sk, view_key, dem_epoch, dem_cfg): RunKeys<'_>,
    (protected, state): MeshState<'_>,
    frame: Option<&mut FrameUploads>,
) -> (bool, bool) {
    let stamp = (sk.style_rev, pool.eviction_generation());
    let mut work: Vec<_> = tiles
        .pyramid_of::<MeshLayerBucketComponent>()
        .coords_coarse_to_fine()
        .filter_map(|coords| {
            let c = tiles.query::<&MeshLayerBucketComponent>(coords)?;
            let g = c
                .layers
                .iter()
                .chain(&c.pending_replacements)
                .any(|b| b.height_mode == MeshHeightMode::Ground);
            (c.uploaded_stamp != Some(stamp)
                || !c.pending_replacements.is_empty()
                || (g && c.dem_epoch != dem_epoch))
                .then_some((coords, g))
        })
        .collect();
    if work.is_empty() {
        return (true, false);
    }
    work.sort_by_key(|&(c, _)| !protected.contains(&c));
    let offsets = if work.iter().any(|&(_, g)| g) {
        sample_offsets(tiles, dem_cfg, &work)
    } else {
        FxHashMap::default()
    };
    let limit = frame
        .as_deref()
        .and_then(FrameUploads::vector_upload_time_budget);
    let mut scratch = mem::take(&mut state.elevated_scratch);
    let mut pass = Pass {
        pool,
        queue,
        layers: state.cached_style_layers(),
        meta: (view_key, stamp, dem_epoch),
        protected,
        offsets: &offsets,
        scratch: &mut scratch,
        frame,
        timing: (instant::Instant::now(), limit),
        any: false,
        deferred: false,
    };
    let mut all_done = true;
    for (coords, _) in work {
        if pass.stop(None) || pass.deferred {
            all_done = false;
            break;
        }
        all_done &= pass.process_tile(tiles, coords);
    }
    let deferred = pass.deferred;
    state.elevated_scratch = scratch;
    (all_done, deferred)
}

fn sample_offsets(
    tiles: &Tiles,
    dem_cfg: Option<&DemSource>,
    work: &[(WorldTileCoords, bool)],
) -> OffsetMap {
    let (mut out, Some(cfg)) = (FxHashMap::default(), dem_cfg) else {
        return FxHashMap::default();
    };
    let lookup = DemLookup::build(tiles, cfg);
    for &(coords, has_g) in work {
        let Some(c) = has_g
            .then(|| tiles.query::<&MeshLayerBucketComponent>(coords))
            .flatten()
        else {
            continue;
        };
        for (k, b) in c
            .layers
            .iter()
            .enumerate()
            .map(|(i, b)| ((true, coords, i), b))
            .chain(
                c.pending_replacements
                    .iter()
                    .enumerate()
                    .map(|(i, b)| ((false, coords, i), b)),
            )
            .filter(|(_, b)| b.height_mode == MeshHeightMode::Ground)
        {
            out.insert(
                k,
                b.features
                    .iter()
                    .map(|s| sample_tile_ground_meters(b.coords, s.bbox_center, Some(&lookup)))
                    .collect(),
            );
        }
    }
    out
}

fn bucket_bytes(b: &AvailableMeshLayerBucket) -> usize {
    b.buffer.vertices.len() * mem::size_of::<MeshVertex>()
        + b.buffer.indices.len() * mem::size_of::<u32>()
        + b.vertex_colors.len() * mem::size_of::<FillShaderFeatureMetadata>()
}
