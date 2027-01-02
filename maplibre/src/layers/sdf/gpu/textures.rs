//! Shared paged GPU symbol atlases and dynamically-offset paint uniform bindings.

use std::sync::Arc;

use super::{
    paint::SymbolUniforms,
    shared_atlas::{SharedSymbolAtlas, TileAtlasLease},
    uniform_pool::SymbolUniformPool,
};
use crate::{
    coords::WorldTileCoords,
    render::{shaders::GpuSymbolQuad, upload_queue::UploadQueue},
    sdf::{assets::SymbolAtlas, SymbolLayerData},
    style::layer::SymbolPaint,
};

pub(crate) struct DrawBinding {
    pub(crate) lease_identity: usize,
    pub(crate) page_id: u32,
    pub(crate) uniform_offset: u32,
    pub(crate) separate_halo: bool,
}

/// Borrowed GPU draw binding resolving a tile's shared atlas page bind group and dynamic offset.
pub(crate) struct ResolvedSymbolBinding<'a> {
    pub(crate) group: &'a wgpu::BindGroup,
    pub(crate) uniform_offset: u32,
    pub(crate) separate_halo: bool,
    #[cfg(all(test, feature = "headless"))]
    pub(crate) lease_identity: usize,
}

pub(crate) struct TextureContext<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a UploadQueue,
    pub atlas_layout: &'a wgpu::BindGroupLayout,
}

/// The symbol layers of one tile: those that are drawn, and those that wait for their upload.
#[derive(Clone, Copy)]
pub(in crate::layers::sdf) struct TileLabels<'a> {
    pub committed: &'a [SymbolLayerData],
    pub pending: &'a [SymbolLayerData],
}

impl<'a> TileLabels<'a> {
    fn of(tiles: &'a crate::tcs::tiles::Tiles, coords: WorldTileCoords) -> Option<Self> {
        let committed = tiles.query::<&crate::sdf::SymbolLayersDataComponent>(coords)?;
        let pending = tiles.query::<&crate::sdf::SymbolLayerReplacements>(coords);
        Some(Self {
            committed: &committed.layers,
            pending: pending.map_or(&[], |pending| &pending.symbols),
        })
    }

    /// Whether `layer` has labels to draw. A layer whose labels are gone has no atlas.
    fn draw(&self, layer: crate::style::StyleLayerId) -> bool {
        self.committed
            .iter()
            .any(|data| data.atlas.is_some() && data.style_layer_id == layer.as_str())
    }

    /// Whether a layer still has `source`, drawn with it already or not: the pixels of an atlas
    /// can be uploaded only once, so it has to stay for a layer that comes later.
    fn have(&self, source: &Arc<SymbolAtlas>) -> bool {
        self.committed.iter().chain(self.pending).any(|data| {
            data.atlas
                .as_ref()
                .is_some_and(|own| own.same_gpu_atlas(source))
        })
    }
}

#[derive(Default)]
pub(crate) struct SymbolTextures {
    shared_atlas: SharedSymbolAtlas,
    uniforms: SymbolUniformPool,
    active_leases: rustc_hash::FxHashMap<usize, TileAtlasLease>,
    tile_leases: rustc_hash::FxHashMap<(WorldTileCoords, usize), Arc<SymbolAtlas>>,
    bindings: rustc_hash::FxHashMap<(WorldTileCoords, crate::style::StyleLayerId), DrawBinding>,
    combined_count: usize,
    separate_count: usize,
    sampler: Option<wgpu::Sampler>,
    /// Tiles whose labels gained an atlas since the last drain.
    bound: Vec<WorldTileCoords>,
    last_retain_key: Option<(u64, usize, (u64, u64))>,
}

impl SymbolTextures {
    pub(in crate::layers::sdf) fn retain_if_needed(
        &mut self,
        tiles: &crate::tcs::tiles::Tiles,
        style: &crate::style::Style,
        eviction_epoch: (u64, u64),
    ) {
        let key = (style.revision(), tiles.len(), eviction_epoch);
        if self.last_retain_key == Some(key) {
            return;
        }
        self.last_retain_key = Some(key);
        self.retain(tiles, style);
    }

    /// Estimates uncached GPU upload bytes for `atlas` (`0` if already leased).
    pub(in crate::layers::sdf) fn estimate_upload_bytes(&self, atlas: &Arc<SymbolAtlas>) -> usize {
        if self.active_leases.contains_key(&atlas.gpu_identity()) {
            return 0;
        }
        self.shared_atlas.estimate_upload_bytes(atlas)
    }

    fn ensure_lease_entry(
        &mut self,
        gpu: &TextureContext<'_>,
        coords: WorldTileCoords,
        atlas: &Arc<SymbolAtlas>,
    ) -> (usize, u32, [u32; 2], usize) {
        let identity = atlas.gpu_identity();
        self.tile_leases
            .entry((coords, identity))
            .or_insert_with(|| Arc::clone(atlas));
        let mut uploaded = 0usize;
        if let Some(existing) = self.active_leases.get(&identity) {
            return (identity, existing.page_id, existing.page_size, 0);
        }
        let sampler = self.sampler.get_or_insert_with(|| {
            gpu.device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            })
        });
        let uniform_buf = self.uniforms.ensure_buffer(gpu.device);
        let (lease, bytes) = self
            .shared_atlas
            .acquire_lease(gpu, sampler, uniform_buf, atlas);
        let page_id = lease.page_id;
        let page_size = lease.page_size;
        uploaded = uploaded.saturating_add(bytes);
        self.active_leases.insert(identity, lease);
        (identity, page_id, page_size, uploaded)
    }

    /// Acquires or reuses the shared atlas lease for `atlas` and remaps `quads` in place from
    /// tile-local texels into shared-page texels. Returns bytes uploaded to the GPU.
    pub(in crate::layers::sdf) fn remap_quads_for_atlas(
        &mut self,
        gpu: &TextureContext<'_>,
        coords: WorldTileCoords,
        atlas: &Arc<SymbolAtlas>,
        quads: &mut [GpuSymbolQuad],
    ) -> usize {
        let (identity, _, _, uploaded) = self.ensure_lease_entry(gpu, coords, atlas);
        if let Some(lease) = self.active_leases.get(&identity) {
            lease.remap_quads(quads);
        }
        uploaded
    }

    /// Prepares the shared atlas lease and dynamic uniform slot for `(coords, layer)`.
    /// Returns the number of newly uploaded atlas bytes.
    pub(in crate::layers::sdf) fn prepare(
        &mut self,
        gpu: &TextureContext<'_>,
        key: (WorldTileCoords, crate::style::StyleLayerId),
        atlas: &Arc<SymbolAtlas>,
        paint: &SymbolPaint,
        zoom: f64,
    ) -> usize {
        let (identity, page_id, page_size, uploaded) = self.ensure_lease_entry(gpu, key.0, atlas);
        let uniforms = SymbolUniforms::new(paint, zoom, page_size);
        let separate_halo = uniforms.needs_separate_halo(paint, zoom);
        let (uniform_offset, recreated) =
            self.uniforms
                .upsert(gpu.device, gpu.queue, (key.1, page_size), uniforms);
        if recreated
            && let (Some(sampler), Some(uniform_buf)) =
                (self.sampler.as_ref(), self.uniforms.buffer())
        {
            self.shared_atlas.rebuild_bind_groups(
                gpu.device,
                gpu.atlas_layout,
                sampler,
                uniform_buf,
            );
        }
        if let Some(binding) = self.bindings.get_mut(&key)
            && binding.lease_identity == identity
            && binding.page_id == page_id
        {
            let was_separate = binding.separate_halo;
            binding.separate_halo = separate_halo;
            binding.uniform_offset = uniform_offset;
            self.update_halo_counters(was_separate, separate_halo);
            return uploaded;
        }
        if !self.bound.contains(&key.0) {
            self.bound.push(key.0);
        }
        let binding = DrawBinding {
            lease_identity: identity,
            page_id,
            uniform_offset,
            separate_halo,
        };
        if separate_halo {
            self.separate_count = self.separate_count.saturating_add(1);
        } else {
            self.combined_count = self.combined_count.saturating_add(1);
        }
        if let Some(old) = self.bindings.insert(key, binding) {
            if old.separate_halo {
                self.separate_count = self.separate_count.saturating_sub(1);
            } else {
                self.combined_count = self.combined_count.saturating_sub(1);
            }
        }
        uploaded
    }

    fn update_halo_counters(&mut self, was_separate: bool, now_separate: bool) {
        if was_separate && !now_separate {
            self.separate_count = self.separate_count.saturating_sub(1);
            self.combined_count = self.combined_count.saturating_add(1);
        } else if !was_separate && now_separate {
            self.combined_count = self.combined_count.saturating_sub(1);
            self.separate_count = self.separate_count.saturating_add(1);
        }
    }

    /// Emits readiness signals for tiles whose glyphs and icons became drawable since the last call.
    pub(crate) fn notify_bound(world: &mut crate::tcs::world::World) {
        let Some(bound) = world
            .resources
            .get_mut::<Self>()
            .map(|textures| std::mem::take(&mut textures.bound))
        else {
            return;
        };
        for coords in bound {
            crate::render::frame_signals::resource_ready(
                world,
                crate::render::frame_signals::ResourceReady::SymbolAtlas { coords },
            );
        }
    }

    /// Returns `(any_combined, any_separate_halo)` across currently prepared draw bindings.
    pub fn separate_halo_flags(&self) -> (bool, bool) {
        (self.combined_count > 0, self.separate_count > 0)
    }

    #[cfg(all(test, feature = "headless"))]
    pub fn binding(
        &self,
        coords: WorldTileCoords,
        layer: &str,
    ) -> Option<ResolvedSymbolBinding<'_>> {
        self.binding_by_id(coords, crate::style::StyleLayerId::intern(layer))
    }

    /// Number of active leased tile atlases retained on the GPU.
    #[cfg(all(test, feature = "headless"))]
    pub fn atlas_count(&self) -> usize {
        self.active_leases.len()
    }

    /// Number of resident shared GPU atlas texture pages.
    #[cfg(all(test, feature = "headless"))]
    pub fn page_count(&self) -> usize {
        self.shared_atlas.page_count()
    }

    /// Number of deduplicated live bins across all shared atlas pages.
    #[cfg(all(test, feature = "headless"))]
    pub fn live_bin_count(&self) -> usize {
        self.shared_atlas.live_bin_count()
    }

    /// Total texture VRAM bytes across all shared atlas pages.
    #[cfg(all(test, feature = "headless"))]
    pub fn gpu_texture_bytes(&self) -> usize {
        self.shared_atlas.gpu_texture_bytes()
    }

    /// Total atlas page bind groups currently alive.
    #[cfg(all(test, feature = "headless"))]
    pub fn bind_group_count(&self) -> usize {
        self.shared_atlas.bind_group_count()
    }

    #[inline]
    pub(crate) fn binding_by_id(
        &self,
        coords: WorldTileCoords,
        layer: crate::style::StyleLayerId,
    ) -> Option<ResolvedSymbolBinding<'_>> {
        let binding = self.bindings.get(&(coords, layer))?;
        let group = self.shared_atlas.bind_group(binding.page_id)?;
        Some(ResolvedSymbolBinding {
            group,
            uniform_offset: binding.uniform_offset,
            separate_halo: binding.separate_halo,
            #[cfg(all(test, feature = "headless"))]
            lease_identity: binding.lease_identity,
        })
    }

    pub fn clear(&mut self) {
        self.shared_atlas.clear();
        self.uniforms.clear();
        self.active_leases.clear();
        self.tile_leases.clear();
        self.bindings.clear();
        self.combined_count = 0;
        self.separate_count = 0;
        self.bound.clear();
        self.sampler = None;
        self.last_retain_key = None;
    }

    pub fn retain(&mut self, tiles: &crate::tcs::tiles::Tiles, style: &crate::style::Style) {
        let symbol_layers: rustc_hash::FxHashSet<crate::style::StyleLayerId> = style
            .layers
            .iter()
            .filter(|layer| layer.type_ == "symbol")
            .map(|layer| crate::style::StyleLayerId::intern(&layer.id))
            .collect();
        if symbol_layers.is_empty() {
            self.clear();
            return;
        }
        self.bindings.retain(|(coords, layer), _| {
            symbol_layers.contains(layer)
                && TileLabels::of(tiles, *coords).is_some_and(|labels| labels.draw(*layer))
        });
        self.tile_leases.retain(|(coords, _), source| {
            TileLabels::of(tiles, *coords).is_some_and(|labels| labels.have(source))
        });
        self.uniforms.retain_layers(&symbol_layers);
        self.forget_released();
    }

    /// Lets go what the tile at `coords` does not draw with any more: the bindings of layers
    /// whose labels are gone, and the atlas leases that none of its layers has.
    pub(in crate::layers::sdf) fn release_unused(
        &mut self,
        coords: WorldTileCoords,
        labels: TileLabels<'_>,
    ) {
        self.bindings
            .retain(|(tile, layer), _| *tile != coords || labels.draw(*layer));
        self.tile_leases
            .retain(|(tile, _), source| *tile != coords || labels.have(source));
        self.forget_released();
    }

    /// Releases any active shared-atlas leases no longer referenced by any tile or draw binding.
    fn forget_released(&mut self) {
        self.separate_count = self
            .bindings
            .values()
            .filter(|binding| binding.separate_halo)
            .count();
        self.combined_count = self.bindings.len().saturating_sub(self.separate_count);
        let mut live: rustc_hash::FxHashSet<usize> = self
            .tile_leases
            .keys()
            .map(|&(_, identity)| identity)
            .collect();
        for binding in self.bindings.values() {
            live.insert(binding.lease_identity);
        }
        let dropped: Vec<usize> = self
            .active_leases
            .keys()
            .copied()
            .filter(|identity| !live.contains(identity))
            .collect();
        for identity in dropped {
            if let Some(lease) = self.active_leases.remove(&identity) {
                self.shared_atlas.release_lease(lease);
            }
        }
    }
}
