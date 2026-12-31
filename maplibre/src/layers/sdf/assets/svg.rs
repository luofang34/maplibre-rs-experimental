//! Pure-Rust, panic-free SVG icon rasterizer and [`StyleImageProvider`] registry.

mod parse;
mod path;
mod raster;
mod style;
mod types;

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

pub use raster::{rasterize_svg, SvgSpriteOptions};
use rustc_hash::FxHashMap;
pub use types::SvgError;

use crate::{
    io::source_client::{
        ImageProviderError, ImageRequest, ImageResolution, ProvideFuture, ProvidedImage,
        StyleImageProvider,
    },
    style::StyleImage,
};

/// Alias for [`rasterize_svg`] returning a [`StyleImage`] ready for `Style::add_image`.
pub fn style_image_from_svg(
    svg: &str,
    pixel_ratio: f32,
    opts: &SvgSpriteOptions,
) -> Result<StyleImage, SvgError> {
    rasterize_svg(svg, pixel_ratio, opts)
}

#[derive(Clone)]
struct Entry {
    svg: String,
    opts: SvgSpriteOptions,
}

/// Thread-safe in-memory [`StyleImageProvider`] that rasterizes registered SVGs per DPR.
#[derive(Default)]
pub struct SvgSpriteProvider {
    entries: Mutex<FxHashMap<String, Entry>>,
    generation: AtomicU64,
}

impl SvgSpriteProvider {
    /// Creates an empty SVG sprite provider.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces the SVG document served for `id`, bumping [`Self::generation`].
    pub fn insert(&self, id: impl Into<String>, svg: impl Into<String>, opts: SvgSpriteOptions) {
        let mut map = crate::util::sync::lock_unpoisoned(&self.entries);
        map.insert(
            id.into(),
            Entry {
                svg: svg.into(),
                opts,
            },
        );
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Removes `id` if present, bumping [`Self::generation`] when removed.
    pub fn remove(&self, id: &str) -> bool {
        let removed = crate::util::sync::lock_unpoisoned(&self.entries)
            .remove(id)
            .is_some();
        if removed {
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
        removed
    }

    /// Removes all registered SVGs, bumping [`Self::generation`] if any existed.
    pub fn clear(&self) {
        let mut map = crate::util::sync::lock_unpoisoned(&self.entries);
        if !map.is_empty() {
            map.clear();
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Returns the number of registered SVG icons.
    pub fn len(&self) -> usize {
        crate::util::sync::lock_unpoisoned(&self.entries).len()
    }

    /// Returns whether no SVG icons are registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the current monotonic generation counter as a numeric value.
    pub fn generation_number(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }
}

impl StyleImageProvider for SvgSpriteProvider {
    fn generation(&self) -> String {
        self.generation.load(Ordering::Relaxed).to_string()
    }

    fn provide(&self, request: ImageRequest) -> ProvideFuture<'_> {
        let entry = crate::util::sync::lock_unpoisoned(&self.entries)
            .get(&request.id)
            .cloned();
        Box::pin(async move {
            let Some(entry) = entry else {
                return Ok(ImageResolution::Absent);
            };
            let image = rasterize_svg(&entry.svg, request.pixel_ratio, &entry.opts)
                .map_err(|err| ImageProviderError::Failed(err.to_string()))?;
            Ok(ImageResolution::Image(ProvidedImage {
                sdf: entry.opts.sdf,
                stretch: entry.opts.stretch.clone(),
                image,
                anchor: None,
            }))
        })
    }
}

#[cfg(test)]
mod tests;
