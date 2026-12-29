//! GPU atlases shared by layers and their evaluated draw uniforms.
use std::sync::{Arc, Weak};

use wgpu::util::TextureDataOrder;

use super::paint::SymbolUniforms;
use crate::{
    coords::WorldTileCoords,
    render::{resource::share_gpu, upload_queue::UploadQueue},
    sdf::{assets::SymbolAtlas, SymbolLayerData},
    style::layer::SymbolPaint,
};

struct TileAtlas {
    source: Arc<SymbolAtlas>,
    texture: wgpu::Texture,
}

impl Drop for TileAtlas {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

pub(crate) struct DrawBinding {
    atlas: Arc<TileAtlas>,
    pub group: wgpu::BindGroup,
    pub separate_halo: bool,
    buffer: wgpu::Buffer,
    uniforms: SymbolUniforms,
}

impl Drop for DrawBinding {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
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

    /// Whether a layer still has `atlas`, drawn with it already or not: the pixels of an atlas
    /// can be uploaded only once, so it has to stay for a layer that comes later.
    fn have(&self, atlas: &TileAtlas) -> bool {
        self.committed.iter().chain(self.pending).any(|data| {
            data.atlas
                .as_ref()
                .is_some_and(|own| own.same_gpu_atlas(&atlas.source))
        })
    }
}

#[derive(Default)]
pub(crate) struct SymbolTextures {
    atlases: rustc_hash::FxHashMap<usize, Weak<TileAtlas>>,
    tile_atlases: rustc_hash::FxHashMap<(WorldTileCoords, usize), Arc<TileAtlas>>,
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
    pub(in crate::layers::sdf) fn prepare(
        &mut self,
        gpu: &TextureContext<'_>,
        key: (WorldTileCoords, crate::style::StyleLayerId),
        atlas: &Arc<SymbolAtlas>,
        paint: &SymbolPaint,
        zoom: f64,
    ) {
        let uniforms =
            SymbolUniforms::new(paint, zoom, [atlas.dimensions().0, atlas.dimensions().1]);
        let separate_halo = uniforms.needs_separate_halo(paint, zoom);
        if let Some(binding) = self.bindings.get_mut(&key) {
            if binding.atlas.source.same_gpu_atlas(atlas) {
                if binding.separate_halo != separate_halo {
                    if binding.separate_halo {
                        self.separate_count = self.separate_count.saturating_sub(1);
                        self.combined_count = self.combined_count.saturating_add(1);
                    } else {
                        self.combined_count = self.combined_count.saturating_sub(1);
                        self.separate_count = self.separate_count.saturating_add(1);
                    }
                    binding.separate_halo = separate_halo;
                }
                if binding.uniforms != uniforms {
                    gpu.queue
                        .write_buffer(&binding.buffer, 0, bytemuck::bytes_of(&uniforms));
                    binding.uniforms = uniforms;
                }
                return;
            }
        }
        // Source atlases can share tile coordinates without sharing sprite or font pixels.
        let identity = atlas.gpu_identity();
        let texture = self
            .tile_atlases
            .get(&(key.0, identity))
            .filter(|cached| cached.source.same_gpu_atlas(atlas))
            .cloned()
            .or_else(|| {
                self.atlases
                    .get(&identity)
                    .and_then(Weak::upgrade)
                    .filter(|cached| cached.source.same_gpu_atlas(atlas))
            })
            .unwrap_or_else(|| {
                let texture = share_gpu(TileAtlas::new(gpu, atlas));
                self.atlases.insert(identity, Arc::downgrade(&texture));
                texture
            });
        self.tile_atlases
            .insert((key.0, identity), Arc::clone(&texture));
        if !self.bound.contains(&key.0) {
            self.bound.push(key.0);
        }
        let sampler = self.sampler.get_or_insert_with(|| {
            gpu.device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            })
        });
        let binding = DrawBinding::new(gpu, sampler, texture, uniforms, separate_halo);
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
            gpu.queue.cancel_staged_buffer(&old.buffer);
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
    pub fn binding(&self, coords: WorldTileCoords, layer: &str) -> Option<&DrawBinding> {
        self.binding_by_id(coords, crate::style::StyleLayerId::intern(layer))
    }

    /// How many atlases are on the GPU.
    #[cfg(all(test, feature = "headless"))]
    pub fn atlas_count(&self) -> usize {
        self.atlases
            .values()
            .filter(|atlas| atlas.strong_count() > 0)
            .count()
    }

    #[inline]
    pub(crate) fn binding_by_id(
        &self,
        coords: WorldTileCoords,
        layer: crate::style::StyleLayerId,
    ) -> Option<&DrawBinding> {
        self.bindings.get(&(coords, layer))
    }

    pub fn clear(&mut self) {
        self.atlases.clear();
        self.tile_atlases.clear();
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
        self.tile_atlases.retain(|(coords, _), atlas| {
            TileLabels::of(tiles, *coords).is_some_and(|labels| labels.have(atlas))
        });
        self.forget_released();
    }

    /// Lets go what the tile at `coords` does not draw with any more: the bindings of layers
    /// whose labels are gone, and the atlases that none of its layers has.
    pub(in crate::layers::sdf) fn release_unused(
        &mut self,
        queue: &UploadQueue,
        coords: WorldTileCoords,
        labels: TileLabels<'_>,
    ) {
        self.bindings.retain(|(tile, layer), binding| {
            let stays = *tile != coords || labels.draw(*layer);
            if !stays {
                queue.cancel_staged_buffer(&binding.buffer);
            }
            stays
        });
        self.tile_atlases
            .retain(|(tile, _), atlas| *tile != coords || labels.have(atlas));
        self.forget_released();
    }

    /// Brings the counts and the shared atlases in line with the bindings that are left.
    fn forget_released(&mut self) {
        self.separate_count = self
            .bindings
            .values()
            .filter(|binding| binding.separate_halo)
            .count();
        self.combined_count = self.bindings.len().saturating_sub(self.separate_count);
        self.atlases.retain(|_, atlas| atlas.strong_count() > 0);
    }
}

impl TileAtlas {
    fn new(gpu: &TextureContext<'_>, atlas: &Arc<SymbolAtlas>) -> Self {
        let pixel_bytes = atlas.take_pixels_for_gpu();
        let (atlas_w, atlas_h) = atlas.dimensions();
        let bpp = atlas.bytes_per_pixel();
        let format = if atlas.alpha_only {
            wgpu::TextureFormat::R8Unorm
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let expected_len = (atlas_w as usize)
            .saturating_mul(atlas_h as usize)
            .saturating_mul(bpp);
        let fallback_zeroes;
        let upload_slice: &[u8] = if pixel_bytes.len() == expected_len {
            &pixel_bytes
        } else {
            fallback_zeroes = vec![0_u8; expected_len];
            &fallback_zeroes
        };
        let texture = gpu.queue.create_texture_with_data(
            gpu.device,
            &wgpu::TextureDescriptor {
                label: Some("symbol atlas"),
                size: wgpu::Extent3d {
                    width: atlas_w,
                    height: atlas_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            TextureDataOrder::LayerMajor,
            upload_slice,
        );
        Self {
            source: atlas.clone(),
            texture,
        }
    }
}

impl DrawBinding {
    fn new(
        gpu: &TextureContext<'_>,
        sampler: &wgpu::Sampler,
        atlas: Arc<TileAtlas>,
        uniforms: SymbolUniforms,
        separate_halo: bool,
    ) -> Self {
        let buffer = gpu.queue.create_buffer_init(
            gpu.device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("symbol paint"),
                contents: bytemuck::bytes_of(&uniforms),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let view = atlas.texture.create_view(&Default::default());
        let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("symbol atlas and paint"),
            layout: gpu.atlas_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
            ],
        });
        Self {
            atlas,
            group,
            separate_halo,
            buffer,
            uniforms,
        }
    }
}
