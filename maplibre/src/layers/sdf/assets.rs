//! Font and sprite pixels packed into a tile's shared symbol atlas.
use std::sync::Arc;

use rustc_hash::FxHashMap as HashMap;
use serde::{Deserialize, Serialize};

mod builder;
mod cache;
mod load;
mod packing;
mod sprite;
#[cfg(feature = "svg-sprites")]
pub mod svg;
pub mod wire;
pub(crate) use builder::AtlasBuilder;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use load::spawn_style_symbol_prefetch;
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
pub(crate) use load::PrefetchPlan;
pub(crate) use load::{
    fetch_symbol_asset_inputs, load_symbol_assets_awaiting_from_tile, pack_symbol_assets,
    symbol_requests_from_tile,
};
pub use load::{
    load_symbol_assets, spawn_worker_symbol_prefetch, SymbolAssetConfig, SymbolAssetError,
};
pub(crate) use packing::hash_atlas_rect;

pub(crate) use crate::io::source_client::image_providers::Resolved;
pub use crate::io::source_client::{
    image_providers::{IconStretch, TextFit},
    AssetCache, AssetFailure, ImageProviderError, ImageProviderStats, ImageProviders, ImageRequest,
    ImageResolution, ProvideFuture, ProvidedImage, ProviderLimits, StyleImageProvider,
};

/// Pre-fetches decoded sprites and `0-255` glyph ranges for a style on multithreaded `wasm32`.
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
pub fn spawn_wasm_style_prefetch<K: crate::io::apc::OffscreenKernel>(
    style: &crate::style::Style,
    config: crate::io::apc::OffscreenKernelConfig,
) {
    let plan = PrefetchPlan::from_style(style, config.pixel_ratio);
    if !plan.is_empty() {
        wasm_bindgen_futures::spawn_local(async move {
            let kernel = K::create(config);
            let client = kernel.source_client();
            plan.execute_decoded_wasm(&client).await;
        });
    }
}

/// Coordinates and metrics of a glyph or sprite in the atlas.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AtlasEntry {
    /// Pixel rectangle x, y, width, height.
    pub rect: [u32; 4],
    /// Left bearing, top bearing, advance, pixel ratio. An icon has no bearings or advance;
    /// its first two are instead the offset, in image pixels, from its centre to the point
    /// placed where its centre would be.
    pub metrics: [f32; 4],
    /// Zero for text SDF, one for RGBA icons, two for SDF icons.
    pub kind: u32,
    /// How an icon stretches around its text, from the sprite's `stretchX`, `stretchY`,
    /// `content` and `textFit*` fields; `None` for glyphs and plain icons.
    #[serde(default)]
    pub stretch: Option<Box<IconStretch>>,
}

/// Content-addressed rectangle inside a packed [`SymbolAtlas`], used by the shared GPU atlas
/// to deduplicate identical glyphs and sprite icons across tiles and workers.
#[repr(C)]
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    bytemuck_derive::Pod,
    bytemuck_derive::Zeroable,
)]
pub struct AtlasPackedEntry {
    /// Two independent 64-bit hashes over `(alpha_only, width, height, rect_pixels)`.
    pub content_hash: [u64; 2],
    /// Inner pixel rectangle `[x, y, width, height]` inside this atlas (excluding the 1px border).
    pub rect: [u16; 4],
}

impl AtlasPackedEntry {
    /// Serializes this entry into 24 little-endian bytes for wire transport.
    pub const fn to_le_bytes(self) -> [u8; 24] {
        let h0 = self.content_hash[0].to_le_bytes();
        let h1 = self.content_hash[1].to_le_bytes();
        let x = self.rect[0].to_le_bytes();
        let y = self.rect[1].to_le_bytes();
        let w = self.rect[2].to_le_bytes();
        let h = self.rect[3].to_le_bytes();
        [
            h0[0], h0[1], h0[2], h0[3], h0[4], h0[5], h0[6], h0[7], h1[0], h1[1], h1[2], h1[3],
            h1[4], h1[5], h1[6], h1[7], x[0], x[1], y[0], y[1], w[0], w[1], h[0], h[1],
        ]
    }

    /// Decodes an entry from 24 little-endian bytes.
    pub const fn from_le_bytes(b: [u8; 24]) -> Self {
        Self {
            content_hash: [
                u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
                u64::from_le_bytes([b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]),
            ],
            rect: [
                u16::from_le_bytes([b[16], b[17]]),
                u16::from_le_bytes([b[18], b[19]]),
                u16::from_le_bytes([b[20], b[21]]),
                u16::from_le_bytes([b[22], b[23]]),
            ],
        }
    }
}

/// Immutable atlas shared by all symbol layers of a tile.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct SymbolAtlas {
    /// RGBA or single-channel SDF pixels (4 bytes/pixel unless [`Self::alpha_only`] is set).
    pub pixels: Vec<u8>,
    /// True when the atlas contains only single-channel (`R8Unorm`) glyph SDF texels.
    #[serde(default)]
    pub alpha_only: bool,
    /// Per-entry content hashes and inner rectangles emitted by [`AtlasBuilder`].
    #[serde(default)]
    pub packed_entries: Arc<[AtlasPackedEntry]>,
    /// Transient RGBA staging buffer freed immediately after GPU texture upload.
    #[serde(skip)]
    pub gpu_staging: Option<Arc<std::sync::Mutex<Vec<u8>>>>,
    /// Texture dimensions.
    pub size: [u32; 2],
    /// Font stack and Unicode scalar to atlas entry.
    pub glyphs: HashMap<String, HashMap<u32, AtlasEntry>>,
    /// OpenType glyph IDs (`"<face_id>:<glyph_id>"`) packed for shaped runs (including unencoded
    /// ligature and Indic conjunct glyphs).
    #[serde(default)]
    pub face_glyphs: HashMap<String, AtlasEntry>,
    /// Pre-shaped OpenType glyph runs keyed by font stack and plain transformed label text.
    #[serde(default)]
    pub shaped_runs: HashMap<String, HashMap<String, Vec<crate::font::ShapedGlyph>>>,
    /// Pre-shaped vertical OpenType glyph runs (`Direction::TopToBottom` + `vert`/`vrt2`) keyed
    /// by font stack and plain transformed label text.
    #[serde(default)]
    pub vertical_shaped_runs: HashMap<String, HashMap<String, Vec<crate::font::ShapedGlyph>>>,
    /// Sprite names to atlas entries.
    pub icons: HashMap<String, AtlasEntry>,
}

impl crate::style::expression::ImageSet for SymbolAtlas {
    #[inline]
    fn contains_image(&self, name: &str) -> bool {
        self.icons.contains_key(name)
    }
}

impl SymbolAtlas {
    /// Returns the `(width, height)` pixel dimensions of the packed atlas texture.
    #[inline]
    pub fn dimensions(&self) -> (u32, u32) {
        (self.size[0], self.size[1])
    }

    /// Looks up a packed sprite icon entry by name.
    #[inline]
    pub(crate) fn icon(&self, name: &str) -> Option<&AtlasEntry> {
        if name.is_empty() {
            None
        } else {
            self.icons.get(name)
        }
    }

    /// Returns whether this atlas holds any packed sprite or host-provided icons.
    #[inline]
    pub(crate) fn has_icons(&self) -> bool {
        !self.icons.is_empty()
    }

    /// Resolves the glyph map for `font`, falling back to `fallback` or any populated font stack.
    #[inline]
    pub(crate) fn glyphs_for(
        &self,
        font: Option<&str>,
        fallback: &str,
    ) -> Option<&HashMap<u32, AtlasEntry>> {
        if let Some(name) = font
            && let Some(glyphs) = self.glyphs.get(name)
        {
            return Some(glyphs);
        }
        if let Some(glyphs) = self.glyphs.get(fallback) {
            return Some(glyphs);
        }
        self.glyphs.values().next()
    }

    /// Looks up a rasterized OpenType face-glyph entry by `"<face_id>:<glyph_id>"` key.
    #[inline]
    pub(crate) fn face_glyph(&self, key: &str) -> Option<&AtlasEntry> {
        if key.is_empty() {
            None
        } else {
            self.face_glyphs.get(key)
        }
    }

    /// Looks up a pre-shaped horizontal or vertical OpenType run by font stack and label text.
    #[inline]
    pub(crate) fn shaped_run(
        &self,
        font: &str,
        text: &str,
        vertical: bool,
    ) -> Option<&[crate::font::ShapedGlyph]> {
        let map = if vertical {
            &self.vertical_shaped_runs
        } else {
            &self.shaped_runs
        };
        map.get(font)?.get(text).map(Vec::as_slice)
    }

    /// Bytes per pixel in [`Self::pixels`] and GPU staging (`1` for `R8Unorm`, `4` for `Rgba8Unorm`).
    #[inline]
    pub fn bytes_per_pixel(&self) -> usize {
        if self.alpha_only {
            1
        } else {
            4
        }
    }

    /// Creates an atlas whose pixel bytes are staged for one-shot GPU upload on `wasm32`.
    #[cfg(target_arch = "wasm32")]
    pub fn with_wasm_staging(size: [u32; 2], pixels: Vec<u8>) -> Self {
        Self::with_wasm_staging_format(size, pixels, false)
    }

    /// Creates an atlas whose RGBA or `R8Unorm` bytes are staged for one-shot GPU upload on `wasm32`.
    #[cfg(target_arch = "wasm32")]
    pub fn with_wasm_staging_format(size: [u32; 2], pixels: Vec<u8>, alpha_only: bool) -> Self {
        Self::with_wasm_staging_manifest(size, pixels, alpha_only, Vec::new())
    }

    /// Creates a staged `wasm32` atlas carrying precomputed content-addressed entry metadata.
    #[cfg(target_arch = "wasm32")]
    pub fn with_wasm_staging_manifest(
        size: [u32; 2],
        pixels: Vec<u8>,
        alpha_only: bool,
        packed_entries: Vec<AtlasPackedEntry>,
    ) -> Self {
        Self {
            size,
            alpha_only,
            packed_entries: Arc::from(packed_entries),
            gpu_staging: Some(Arc::new(std::sync::Mutex::new(pixels))),
            ..Default::default()
        }
    }

    /// Returns `true` when this atlas still holds CPU or staged pixel bytes to upload.
    pub(crate) fn has_pixels(&self) -> bool {
        if !self.pixels.is_empty() {
            return true;
        }
        self.gpu_staging
            .as_ref()
            .is_some_and(|staging| !crate::util::sync::lock_unpoisoned(staging).is_empty())
    }

    /// Releases worker-only glyph and shaping lookup tables while preserving dimensions and icons.
    #[cfg(test)]
    pub(crate) fn release_tessellation_tables(&mut self) {
        self.glyphs = HashMap::default();
        self.face_glyphs = HashMap::default();
        self.shaped_runs = HashMap::default();
        self.vertical_shaped_runs = HashMap::default();
    }

    /// Returns a compact handle sharing only texture dimensions and one-shot GPU staging pixels,
    /// allowing worker glyph/icon/shaping tables to free immediately after tessellation.
    pub(crate) fn gpu_upload_handle(self: &Arc<Self>) -> Arc<Self> {
        #[cfg(not(test))]
        {
            if self.gpu_staging.is_none() {
                return Arc::clone(self);
            }
            Arc::new(Self {
                size: self.size,
                alpha_only: self.alpha_only,
                packed_entries: Arc::clone(&self.packed_entries),
                gpu_staging: self.gpu_staging.clone(),
                pixels: Vec::new(),
                ..Default::default()
            })
        }
        #[cfg(test)]
        {
            Arc::clone(self)
        }
    }

    /// Borrows the atlas's RGBA bytes for wire serialization without duplicating them.
    #[cfg(target_arch = "wasm32")]
    pub fn with_pixels<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        if !self.pixels.is_empty() {
            f(&self.pixels)
        } else if let Some(staging) = &self.gpu_staging {
            let guard = crate::util::sync::lock_unpoisoned(staging);
            f(&guard)
        } else {
            f(&[])
        }
    }

    /// Takes staged RGBA bytes (releasing CPU heap immediately once uploaded to GPU)
    /// or borrows `self.pixels`.
    pub(crate) fn take_pixels_for_gpu(&self) -> std::borrow::Cow<'_, [u8]> {
        if let Some(staging) = &self.gpu_staging {
            let taken = std::mem::take(&mut *crate::util::sync::lock_unpoisoned(staging));
            if !taken.is_empty() {
                return std::borrow::Cow::Owned(taken);
            }
        }
        std::borrow::Cow::Borrowed(&self.pixels)
    }

    /// Stable identity key shared across compact `gpu_upload_handle` clones.
    pub(crate) fn gpu_identity(self: &Arc<Self>) -> usize {
        self.gpu_staging
            .as_ref()
            .map_or(Arc::as_ptr(self) as usize, |s| Arc::as_ptr(s) as usize)
    }

    /// Returns `true` when `self` and `other` reference the same underlying atlas pixels/staging.
    pub(crate) fn same_gpu_atlas(self: &Arc<Self>, other: &Arc<Self>) -> bool {
        match (&self.gpu_staging, &other.gpu_staging) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => Arc::ptr_eq(self, other),
            _ => false,
        }
    }

    /// Estimated CPU storage, counting allocated pixel capacity and glyph metadata.
    pub fn approximate_bytes(&self) -> usize {
        let staged_cap = self
            .gpu_staging
            .as_ref()
            .map_or(0, |s| crate::util::sync::lock_unpoisoned(s).capacity());
        self.pixels.capacity()
            + staged_cap
            + self.packed_entries.len() * std::mem::size_of::<AtlasPackedEntry>()
            + self
                .glyphs
                .iter()
                .map(|(font, glyphs)| {
                    font.capacity()
                        + glyphs.capacity()
                            * (std::mem::size_of::<u32>() + std::mem::size_of::<AtlasEntry>())
                })
                .sum::<usize>()
            + self
                .face_glyphs
                .keys()
                .map(|key| key.capacity())
                .sum::<usize>()
            + self.face_glyphs.capacity()
                * (std::mem::size_of::<String>() + std::mem::size_of::<AtlasEntry>())
            + self
                .shaped_runs
                .iter()
                .map(|(font, runs)| {
                    font.capacity()
                        + runs
                            .iter()
                            .map(|(text, glyphs)| {
                                text.capacity()
                                    + glyphs.capacity()
                                        * std::mem::size_of::<crate::font::ShapedGlyph>()
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
            + self.icons.keys().map(|name| name.capacity()).sum::<usize>()
            + self.icons.capacity()
                * (std::mem::size_of::<String>() + std::mem::size_of::<AtlasEntry>())
    }
}

/// Bundled glyphs keep offline styles usable when no glyph URL is supplied.
pub fn fallback_atlas() -> Arc<SymbolAtlas> {
    let mut builder = AtlasBuilder::new();
    if let Err(error) = builder.glyph_range(
        "Open Sans Regular",
        include_bytes!("../../../../data/0-255.pbf"),
    ) {
        tracing::error!(%error, "bundled symbol glyphs are invalid");
    }
    builder.finish()
}

pub mod provided;

#[cfg(test)]
mod tests;
