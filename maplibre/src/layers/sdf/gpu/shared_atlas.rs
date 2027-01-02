//! Shared paged symbol texture atlas with refcounted per-tile leases and UV remapping.

use std::borrow::Cow;

use super::{
    paint::SymbolUniforms,
    shelf_packer::{merge_dirty_strips, BinSlot, DirtyStrip, PageAllocator},
    textures::TextureContext,
};
use crate::sdf::assets::{hash_atlas_rect, AtlasPackedEntry, SymbolAtlas};

mod lease;
use lease::RemapRect;
pub(crate) use lease::TileAtlasLease;

const DEFAULT_PAGE_DIM: u32 = 1024;

#[derive(Clone, Copy)]
struct ResidentBin {
    slot: BinSlot,
    refcount: u32,
}

struct AtlasPage {
    id: u32,
    alpha_only: bool,
    size: [u32; 2],
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    allocator: PageAllocator,
    bins: rustc_hash::FxHashMap<[u64; 2], ResidentBin>,
}

impl Drop for AtlasPage {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

fn create_page_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    uniform_buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("symbol shared atlas page"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: uniform_buffer,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<SymbolUniforms>() as u64),
                }),
            },
        ],
    })
}

fn resolve_entries<'a>(atlas: &'a SymbolAtlas, pixels: &[u8]) -> Cow<'a, [AtlasPackedEntry]> {
    if !atlas.packed_entries.is_empty() {
        return Cow::Borrowed(&atlas.packed_entries);
    }
    let [w, h] = atlas.size;
    if w == 0 || h == 0 {
        return Cow::Owned(Vec::new());
    }
    let rect = [
        0,
        0,
        w.min(u32::from(u16::MAX)) as u16,
        h.min(u32::from(u16::MAX)) as u16,
    ];
    Cow::Owned(vec![AtlasPackedEntry {
        content_hash: hash_atlas_rect(pixels, w, atlas.bytes_per_pixel(), atlas.alpha_only, rect),
        rect,
    }])
}

fn missing_outer_dims(
    existing_bins: Option<&rustc_hash::FxHashMap<[u64; 2], ResidentBin>>,
    entries: &[AtlasPackedEntry],
) -> (usize, Vec<(u16, u16)>) {
    let mut seen = rustc_hash::FxHashSet::default();
    let mut hits = 0usize;
    let mut missing = Vec::new();
    for entry in entries {
        if !seen.insert(entry.content_hash) {
            continue;
        }
        if existing_bins.is_some_and(|bins| bins.contains_key(&entry.content_hash)) {
            hits = hits.saturating_add(1);
        } else {
            missing.push((
                entry.rect[2].saturating_add(2),
                entry.rect[3].saturating_add(2),
            ));
        }
    }
    (hits, missing)
}

fn choose_page_size(device: &wgpu::Device, unique_dims: &[(u16, u16)]) -> [u32; 2] {
    let max_dim = device
        .limits()
        .max_texture_dimension_2d
        .min(u32::from(u16::MAX));
    let (mut max_w, mut max_h) = (0_u32, 0_u32);
    for &(w, h) in unique_dims {
        max_w = max_w.max(u32::from(w));
        max_h = max_h.max(u32::from(h));
    }
    let mut page_w = DEFAULT_PAGE_DIM.max(max_w.next_power_of_two()).min(max_dim);
    let mut page_h = DEFAULT_PAGE_DIM.max(max_h.next_power_of_two()).min(max_dim);
    while !PageAllocator::new(page_w as u16, page_h as u16).can_fit_all(unique_dims) {
        if page_h < max_dim {
            page_h = (page_h.saturating_mul(2)).min(max_dim);
        } else if page_w < max_dim {
            page_w = (page_w.saturating_mul(2)).min(max_dim);
        } else {
            break;
        }
    }
    [page_w, page_h]
}

fn copy_bin_into_strip(
    strip_buf: &mut [u8],
    strip: DirtyStrip,
    strip_stride: usize,
    pixel_bytes: &[u8],
    atlas_stride: usize,
    bpp: usize,
    (slot, [sx, sy, sw, sh]): (BinSlot, [u16; 4]),
) {
    let row_bytes = usize::from(sw).saturating_mul(bpp);
    let dst_x = usize::from(slot.outer_x.saturating_sub(strip.x)) + 1;
    let dst_y_base = usize::from(slot.outer_y.saturating_sub(strip.y)) + 1;
    for row in 0..usize::from(sh) {
        let src_start = (usize::from(sy) + row)
            .saturating_mul(atlas_stride)
            .saturating_add(usize::from(sx).saturating_mul(bpp));
        let dst_start = (dst_y_base + row)
            .saturating_mul(strip_stride)
            .saturating_add(dst_x.saturating_mul(bpp));
        if let (Some(src), Some(dst)) = (
            pixel_bytes.get(src_start..src_start + row_bytes),
            strip_buf.get_mut(dst_start..dst_start + row_bytes),
        ) {
            dst.copy_from_slice(src);
        }
    }
}

fn upload_dirty_strips(
    gpu: &TextureContext<'_>,
    texture: &wgpu::Texture,
    atlas: &SymbolAtlas,
    pixel_bytes: &[u8],
    newly_allocated: &mut [(BinSlot, [u16; 4])],
) -> usize {
    if newly_allocated.is_empty() {
        return 0;
    }
    let bpp = atlas.bytes_per_pixel();
    let atlas_stride = (atlas.size[0] as usize).saturating_mul(bpp);
    let strips: Vec<DirtyStrip> = merge_dirty_strips(newly_allocated);
    let mut uploaded_bytes = 0usize;
    for strip in strips {
        let strip_stride = usize::from(strip.width).saturating_mul(bpp);
        let mut strip_buf = vec![0_u8; strip_stride.saturating_mul(usize::from(strip.height))];
        if let Some(group) = newly_allocated.get(strip.bin_range_start..strip.bin_range_end) {
            for &item in group {
                copy_bin_into_strip(
                    &mut strip_buf,
                    strip,
                    strip_stride,
                    pixel_bytes,
                    atlas_stride,
                    bpp,
                    item,
                );
            }
        }
        uploaded_bytes = uploaded_bytes.saturating_add(strip_buf.len());
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: u32::from(strip.x),
                    y: u32::from(strip.y),
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &strip_buf,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(u32::from(strip.width) * bpp as u32),
                rows_per_image: Some(u32::from(strip.height)),
            },
            wgpu::Extent3d {
                width: u32::from(strip.width),
                height: u32::from(strip.height),
                depth_or_array_layers: 1,
            },
        );
    }
    uploaded_bytes
}

/// Manages compatible-format (`R8Unorm` / `Rgba8Unorm`) shared GPU atlas pages with refcounted
/// content-addressed bins.
#[derive(Default)]
pub(crate) struct SharedSymbolAtlas {
    next_page_id: u32,
    pages: Vec<AtlasPage>,
}

impl SharedSymbolAtlas {
    fn find_best_page(&self, alpha_only: bool, entries: &[AtlasPackedEntry]) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (idx, page) in self.pages.iter().enumerate() {
            if page.alpha_only != alpha_only {
                continue;
            }
            let (hits, missing) = missing_outer_dims(Some(&page.bins), entries);
            if page.allocator.can_fit_all(&missing)
                && best.is_none_or(|(_, best_hits)| hits > best_hits)
            {
                best = Some((idx, hits));
            }
        }
        best.map(|(idx, _)| idx)
    }

    fn create_page(
        &mut self,
        gpu: &TextureContext<'_>,
        sampler: &wgpu::Sampler,
        uniform_buffer: &wgpu::Buffer,
        alpha_only: bool,
        entries: &[AtlasPackedEntry],
    ) -> usize {
        let (_, unique_dims) = missing_outer_dims(None, entries);
        let size = choose_page_size(gpu.device, &unique_dims);
        let format = if alpha_only {
            wgpu::TextureFormat::R8Unorm
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("symbol shared atlas"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind_group =
            create_page_bind_group(gpu.device, gpu.atlas_layout, &view, sampler, uniform_buffer);
        let id = self.next_page_id;
        self.next_page_id = self.next_page_id.wrapping_add(1);
        self.pages.push(AtlasPage {
            id,
            alpha_only,
            size,
            texture,
            view,
            bind_group,
            allocator: PageAllocator::new(size[0] as u16, size[1] as u16),
            bins: rustc_hash::FxHashMap::default(),
        });
        self.pages.len().saturating_sub(1)
    }

    /// Estimates uncached byte uploads required to lease `atlas`.
    pub(crate) fn estimate_upload_bytes(&self, atlas: &SymbolAtlas) -> usize {
        if !atlas.has_pixels() {
            return 0;
        }
        let bpp = atlas.bytes_per_pixel();
        if atlas.packed_entries.is_empty() {
            return (atlas.size[0].saturating_add(2) as usize)
                .saturating_mul(atlas.size[1].saturating_add(2) as usize)
                .saturating_mul(bpp);
        }
        let missing = if let Some(idx) =
            self.find_best_page(atlas.alpha_only, &atlas.packed_entries)
            && let Some(page) = self.pages.get(idx)
        {
            missing_outer_dims(Some(&page.bins), &atlas.packed_entries).1
        } else {
            missing_outer_dims(None, &atlas.packed_entries).1
        };
        missing
            .into_iter()
            .map(|(ow, oh)| {
                usize::from(ow)
                    .saturating_mul(usize::from(oh))
                    .saturating_mul(bpp)
            })
            .sum()
    }

    /// Acquires a single-page lease for all entries in `atlas`, uploading only uncached bins.
    pub(crate) fn acquire_lease(
        &mut self,
        gpu: &TextureContext<'_>,
        sampler: &wgpu::Sampler,
        uniform_buffer: &wgpu::Buffer,
        atlas: &SymbolAtlas,
    ) -> (TileAtlasLease, usize) {
        let pixel_bytes = atlas.take_pixels_for_gpu();
        let entries = resolve_entries(atlas, &pixel_bytes);
        let page_idx = self
            .find_best_page(atlas.alpha_only, &entries)
            .unwrap_or_else(|| {
                self.create_page(gpu, sampler, uniform_buffer, atlas.alpha_only, &entries)
            });
        let Some(page) = self.pages.get_mut(page_idx) else {
            return (TileAtlasLease::empty([DEFAULT_PAGE_DIM; 2]), 0);
        };
        let mut leased_keys = Vec::with_capacity(entries.len());
        let mut exact_rects = rustc_hash::FxHashMap::default();
        let mut remap_entries = Vec::with_capacity(entries.len());
        let mut newly_allocated = Vec::new();
        for entry in entries.iter() {
            let slot = if let Some(bin) = page.bins.get_mut(&entry.content_hash) {
                bin.refcount = bin.refcount.saturating_add(1);
                bin.slot
            } else {
                let outer_w = entry.rect[2].saturating_add(2);
                let outer_h = entry.rect[3].saturating_add(2);
                let Some(slot) = page.allocator.allocate(outer_w, outer_h) else {
                    tracing::error!(
                        outer_w,
                        outer_h,
                        "shared symbol atlas page full after dry-run"
                    );
                    continue;
                };
                page.bins
                    .insert(entry.content_hash, ResidentBin { slot, refcount: 1 });
                newly_allocated.push((slot, entry.rect));
                slot
            };
            let dst_origin = slot.inner_origin();
            leased_keys.push(entry.content_hash);
            exact_rects.insert(entry.rect, dst_origin);
            remap_entries.push(RemapRect {
                src: entry.rect,
                dst_origin,
            });
        }
        let uploaded_bytes = upload_dirty_strips(
            gpu,
            &page.texture,
            atlas,
            &pixel_bytes,
            &mut newly_allocated,
        );
        (
            TileAtlasLease::new(page.id, page.size, leased_keys, exact_rects, remap_entries),
            uploaded_bytes,
        )
    }

    /// Decrements refcounts for every entry held by `lease` and destroys empty pages immediately.
    pub(crate) fn release_lease(&mut self, lease: TileAtlasLease) {
        let Some(pos) = self.pages.iter().position(|page| page.id == lease.page_id) else {
            return;
        };
        let empty = if let Some(page) = self.pages.get_mut(pos) {
            for key in lease.leased_keys {
                let remove = if let Some(bin) = page.bins.get_mut(&key) {
                    bin.refcount = bin.refcount.saturating_sub(1);
                    bin.refcount == 0
                } else {
                    false
                };
                if remove && let Some(bin) = page.bins.remove(&key) {
                    page.allocator.free(bin.slot);
                }
            }
            page.bins.is_empty()
        } else {
            false
        };
        if empty {
            self.pages.remove(pos);
        }
    }

    /// Rebuilds every live page's bind group after the uniform pool buffer grows.
    pub(crate) fn rebuild_bind_groups(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        uniform_buffer: &wgpu::Buffer,
    ) {
        for page in &mut self.pages {
            page.bind_group =
                create_page_bind_group(device, layout, &page.view, sampler, uniform_buffer);
        }
    }

    /// Returns the bind group for `page_id`.
    #[inline]
    pub(crate) fn bind_group(&self, page_id: u32) -> Option<&wgpu::BindGroup> {
        self.pages
            .iter()
            .find(|page| page.id == page_id)
            .map(|page| &page.bind_group)
    }

    /// Destroys all resident atlas pages.
    pub(crate) fn clear(&mut self) {
        self.pages.clear();
    }

    #[cfg(all(test, feature = "headless"))]
    pub(crate) fn page_count(&self) -> usize {
        self.pages.len()
    }

    #[cfg(all(test, feature = "headless"))]
    pub(crate) fn live_bin_count(&self) -> usize {
        self.pages.iter().map(|page| page.bins.len()).sum()
    }

    #[cfg(all(test, feature = "headless"))]
    pub(crate) fn gpu_texture_bytes(&self) -> usize {
        self.pages
            .iter()
            .map(|page| {
                let bpp = if page.alpha_only { 1usize } else { 4usize };
                (page.size[0] as usize)
                    .saturating_mul(page.size[1] as usize)
                    .saturating_mul(bpp)
            })
            .sum()
    }

    #[cfg(all(test, feature = "headless"))]
    pub(crate) fn bind_group_count(&self) -> usize {
        self.pages.len()
    }
}
