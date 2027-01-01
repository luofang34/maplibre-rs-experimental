//! Bounded cross-tile caches for shaped OpenType runs and rasterized SDF glyphs.

use std::{collections::VecDeque, hash::Hash, sync::Arc};

use rustc_hash::FxHashMap;

use super::{sdf::RasterizedGlyph, shaper::ShapedGlyph};

#[cfg(target_arch = "wasm32")]
const MAX_SHAPE_ENTRIES: usize = 1_024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_SHAPE_ENTRIES: usize = 4_096;

#[cfg(target_arch = "wasm32")]
const MAX_GLYPH_SDF_ENTRIES: usize = 1_024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_GLYPH_SDF_ENTRIES: usize = 4_096;

/// Hit and miss counters reported by [`ShapeCache`] and [`GlyphSdfCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontCacheStats {
    /// Total lookups served from cache.
    pub hits: u64,
    /// Total lookups that missed the cache.
    pub misses: u64,
}

type ShapedRunValue = Option<Arc<[ShapedGlyph]>>;
type ModeMaps = [FxHashMap<Arc<str>, ShapedRunValue>; 4];

/// Bounded FIFO cache for shaped text runs keyed by `(font_stack, vertical, allow_fallback, text)`.
pub(super) struct ShapeCache {
    entries: FxHashMap<Arc<str>, ModeMaps>,
    order: VecDeque<(Arc<str>, usize, Arc<str>)>,
    len: usize,
    #[cfg(any(test, feature = "font-shaping"))]
    max_entries: usize,
    stats: FontCacheStats,
}

impl Default for ShapeCache {
    fn default() -> Self {
        Self::with_capacity(MAX_SHAPE_ENTRIES)
    }
}

impl ShapeCache {
    pub(super) fn with_capacity(max_entries: usize) -> Self {
        let _ = max_entries;
        Self {
            entries: FxHashMap::default(),
            order: VecDeque::new(),
            len: 0,
            #[cfg(any(test, feature = "font-shaping"))]
            max_entries,
            stats: FontCacheStats::default(),
        }
    }

    #[cfg(any(test, feature = "font-shaping"))]
    pub(super) fn get(
        &mut self,
        font_stack: &str,
        vertical: bool,
        allow_system_fallback: bool,
        text: &str,
    ) -> Option<ShapedRunValue> {
        let mode = mode_index(vertical, allow_system_fallback);
        let hit = self
            .entries
            .get(font_stack)
            .and_then(|modes| modes.get(mode))
            .and_then(|texts| texts.get(text))
            .cloned();
        if hit.is_some() {
            self.stats.hits = self.stats.hits.saturating_add(1);
        } else {
            self.stats.misses = self.stats.misses.saturating_add(1);
        }
        hit
    }

    #[cfg(any(test, feature = "font-shaping"))]
    pub(super) fn insert(
        &mut self,
        font_stack: &str,
        vertical: bool,
        allow_system_fallback: bool,
        text: &str,
        value: ShapedRunValue,
    ) {
        if self.max_entries == 0 {
            return;
        }
        let mode = mode_index(vertical, allow_system_fallback);
        if let Some(existing) = self
            .entries
            .get_mut(font_stack)
            .and_then(|modes| modes.get_mut(mode))
            .and_then(|texts| texts.get_mut(text))
        {
            *existing = value;
            return;
        }
        while self.len >= self.max_entries {
            if !self.evict_oldest() {
                break;
            }
        }
        let stack_key = self
            .entries
            .get_key_value(font_stack)
            .map_or_else(|| Arc::<str>::from(font_stack), |(k, _)| Arc::clone(k));
        let text_key: Arc<str> = Arc::from(text);
        let modes = self.entries.entry(Arc::clone(&stack_key)).or_default();
        if let Some(texts) = modes.get_mut(mode) {
            texts.insert(Arc::clone(&text_key), value);
            self.order.push_back((stack_key, mode, text_key));
            self.len += 1;
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.len = 0;
    }

    pub(super) const fn stats(&self) -> FontCacheStats {
        self.stats
    }

    #[cfg(test)]
    pub(super) const fn len(&self) -> usize {
        self.len
    }

    #[cfg(any(test, feature = "font-shaping"))]
    fn evict_oldest(&mut self) -> bool {
        while let Some((stack_key, mode, text_key)) = self.order.pop_front() {
            let mut remove_stack = false;
            let mut removed = false;
            if let Some(modes) = self.entries.get_mut(&stack_key) {
                if let Some(texts) = modes.get_mut(mode) {
                    removed = texts.remove(&text_key).is_some();
                }
                if removed {
                    remove_stack = modes.iter().all(FxHashMap::is_empty);
                }
            }
            if removed {
                self.len = self.len.saturating_sub(1);
                if remove_stack {
                    self.entries.remove(&stack_key);
                }
                return true;
            }
        }
        false
    }
}

struct FifoMap<K, V> {
    map: FxHashMap<K, V>,
    order: VecDeque<K>,
    max_entries: usize,
}

impl<K: Copy + Eq + Hash, V: Clone> FifoMap<K, V> {
    fn with_capacity(max_entries: usize) -> Self {
        Self {
            map: FxHashMap::default(),
            order: VecDeque::new(),
            max_entries,
        }
    }

    fn get(&self, key: &K) -> Option<V> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: K, value: V) {
        if self.max_entries == 0 {
            return;
        }
        if let Some(slot) = self.map.get_mut(&key) {
            *slot = value;
            return;
        }
        while self.map.len() >= self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
        self.map.insert(key, value);
        self.order.push_back(key);
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

/// Bounded FIFO cache for rasterized 24px SDF bitmaps keyed by immutable `(face_id, glyph_id)`
/// and `(face_id, char)`.
pub(super) struct GlyphSdfCache {
    by_glyph_id: FifoMap<(u64, u32), Option<Arc<RasterizedGlyph>>>,
    by_char: FifoMap<(u64, char), Option<Arc<RasterizedGlyph>>>,
    stats: FontCacheStats,
}

impl Default for GlyphSdfCache {
    fn default() -> Self {
        Self {
            by_glyph_id: FifoMap::with_capacity(MAX_GLYPH_SDF_ENTRIES),
            by_char: FifoMap::with_capacity(MAX_GLYPH_SDF_ENTRIES),
            stats: FontCacheStats::default(),
        }
    }
}

impl GlyphSdfCache {
    pub(super) fn get_glyph(
        &mut self,
        face_id: u64,
        glyph_id: u32,
    ) -> Option<Option<Arc<RasterizedGlyph>>> {
        let hit = self.by_glyph_id.get(&(face_id, glyph_id));
        self.record(hit.is_some());
        hit
    }

    pub(super) fn insert_glyph(
        &mut self,
        face_id: u64,
        glyph_id: u32,
        value: Option<Arc<RasterizedGlyph>>,
    ) {
        self.by_glyph_id.insert((face_id, glyph_id), value);
    }

    pub(super) fn get_char(
        &mut self,
        face_id: u64,
        ch: char,
    ) -> Option<Option<Arc<RasterizedGlyph>>> {
        let hit = self.by_char.get(&(face_id, ch));
        self.record(hit.is_some());
        hit
    }

    pub(super) fn insert_char(
        &mut self,
        face_id: u64,
        ch: char,
        value: Option<Arc<RasterizedGlyph>>,
    ) {
        self.by_char.insert((face_id, ch), value);
    }

    pub(super) fn clear(&mut self) {
        self.by_glyph_id.clear();
        self.by_char.clear();
    }

    pub(super) const fn stats(&self) -> FontCacheStats {
        self.stats
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.by_glyph_id.len() + self.by_char.len()
    }

    fn record(&mut self, is_hit: bool) {
        if is_hit {
            self.stats.hits = self.stats.hits.saturating_add(1);
        } else {
            self.stats.misses = self.stats.misses.saturating_add(1);
        }
    }
}

/// Combined shaping and SDF rasterization caches owned by [`super::FontSystem`].
#[derive(Default)]
pub(super) struct FontCaches {
    pub(super) shape: ShapeCache,
    pub(super) sdf: GlyphSdfCache,
}

impl super::FontSystem {
    /// Returns hit/miss counters for the cross-tile shaped-run cache.
    pub fn shape_cache_stats(&self) -> FontCacheStats {
        self.caches.shape.stats()
    }

    /// Returns hit/miss counters for the cross-tile SDF glyph rasterization cache.
    pub fn glyph_sdf_cache_stats(&self) -> FontCacheStats {
        self.caches.sdf.stats()
    }

    /// Clears both the shaped-run cache and the SDF glyph rasterization cache.
    pub fn clear_caches(&mut self) {
        self.caches.shape.clear();
        self.caches.sdf.clear();
    }

    /// Rasterises OpenType `glyph_id` owned by `face_id`, sharing the cached SDF across tiles.
    pub fn rasterize_face_glyph_cached(
        &mut self,
        face_id: u64,
        glyph_id: u32,
    ) -> Option<Arc<RasterizedGlyph>> {
        if let Some(cached) = self.caches.sdf.get_glyph(face_id, glyph_id) {
            return cached;
        }
        let value = self
            .faces
            .get(&face_id)
            .and_then(|face| face.rasterize_glyph(glyph_id))
            .map(Arc::new);
        self.caches
            .sdf
            .insert_glyph(face_id, glyph_id, value.clone());
        value
    }

    /// Rasterises nominal `cmap` glyph `ch` owned by `face_id`, sharing the cached SDF across tiles.
    pub fn rasterize_face_char_cached(
        &mut self,
        face_id: u64,
        ch: char,
    ) -> Option<Arc<RasterizedGlyph>> {
        if let Some(cached) = self.caches.sdf.get_char(face_id, ch) {
            return cached;
        }
        let value = self
            .faces
            .get(&face_id)
            .and_then(|face| face.rasterize_char(ch))
            .map(Arc::new);
        self.caches.sdf.insert_char(face_id, ch, value.clone());
        value
    }

    /// Rasterises `ch` locally for `localIdeographFontFamily` or missing-glyph fallback, sharing
    /// cached face SDF bitmaps across tiles.
    pub fn rasterize_local_char_cached(
        &mut self,
        ideograph_family: Option<&str>,
        font_stack: &str,
        ch: char,
    ) -> Option<Arc<RasterizedGlyph>> {
        if super::system::is_non_renderable_char(ch) {
            return None;
        }
        if let Some((face_id, _)) = self.resolve_face_for_char(font_stack, ch, false) {
            if let Some(glyph) = self.rasterize_face_char_cached(face_id, ch) {
                return Some(glyph);
            }
        }
        let combined = super::system::build_local_fallback_stack(ideograph_family, font_stack);
        if let Some((face_id, _)) = self.resolve_face_for_char(&combined, ch, true) {
            if let Some(glyph) = self.rasterize_face_char_cached(face_id, ch) {
                return Some(glyph);
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            super::sdf::canvas2d::rasterize_canvas2d_char_sdf(ideograph_family, font_stack, ch)
                .map(Arc::new)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            None
        }
    }

    #[cfg(feature = "font-shaping")]
    pub(super) fn shape_text_cached(
        &mut self,
        font_stack: &str,
        text: &str,
        vertical: bool,
        allow_system_fallback: bool,
    ) -> Option<Vec<ShapedGlyph>> {
        if let Some(cached) =
            self.caches
                .shape
                .get(font_stack, vertical, allow_system_fallback, text)
        {
            return cached.map(|run| run.to_vec());
        }
        let shaped = if vertical {
            super::shaper::shape_text_runs_vertical(text, |ch| {
                self.resolve_hb_font_for_char(font_stack, ch, allow_system_fallback)
            })
        } else {
            super::shaper::shape_text_runs(text, |ch| {
                self.resolve_hb_font_for_char(font_stack, ch, allow_system_fallback)
            })
        };
        let cached: ShapedRunValue = shaped.as_deref().map(Arc::from);
        self.caches
            .shape
            .insert(font_stack, vertical, allow_system_fallback, text, cached);
        shaped
    }
}

#[cfg(any(test, feature = "font-shaping"))]
#[inline]
const fn mode_index(vertical: bool, allow_system_fallback: bool) -> usize {
    ((vertical as usize) << 1) | (allow_system_fallback as usize)
}
