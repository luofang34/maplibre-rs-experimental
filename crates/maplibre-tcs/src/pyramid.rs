//! Hierarchical tile pyramid with `O(1)` zoom-level bitmasks and contiguous Morton subtrees.
//!
//! Modeled after `maplibre-native` `TilePyramid` and `maplibre-gl-js` `SourceCache`, adapted to
//! Rust with per-zoom-level MSB-first 64-bit Morton [`BTreeMap`]s and a 32-bit `zoom_mask`.
//! Because standard Morton interleaving places every descendant of `(x, y, z)` at level `z + d`
//! inside one exact contiguous key range `[base ..= base | ((1 << 2d) - 1)]`, ancestor walks skip
//! empty levels in `O(1)` via bit-scans and descendant subtree checks avoid probing `4^d` missing
//! child coordinates.

mod cover;

use std::collections::BTreeMap;

pub use cover::PyramidCover;
use maplibre_coords::{WorldTileCoords, MAX_ZOOM, ZOOM_BOUNDS};

/// Interleaves 32-bit `x` (even bits) and `y` (odd bits) MSB-first into a 64-bit Morton key.
#[inline]
pub const fn morton_xy(x: u32, y: u32) -> u64 {
    (spread_bits_32(y) << 1) | spread_bits_32(x)
}

/// De-interleaves a 64-bit Morton key produced by [`morton_xy`] back into `(x, y)`.
#[inline]
pub const fn unmorton_xy(code: u64) -> (u32, u32) {
    (compact_bits_32(code), compact_bits_32(code >> 1))
}

#[inline]
const fn spread_bits_32(v: u32) -> u64 {
    let mut x = v as u64;
    x = (x | (x << 16)) & 0x0000_FFFF_0000_FFFF;
    x = (x | (x << 8)) & 0x00FF_00FF_00FF_00FF;
    x = (x | (x << 4)) & 0x0F0F_0F0F_0F0F_0F0F;
    x = (x | (x << 2)) & 0x3333_3333_3333_3333;
    x = (x | (x << 1)) & 0x5555_5555_5555_5555;
    x
}

#[inline]
const fn compact_bits_32(mut x: u64) -> u32 {
    x &= 0x5555_5555_5555_5555;
    x = (x | (x >> 1)) & 0x3333_3333_3333_3333;
    x = (x | (x >> 2)) & 0x0F0F_0F0F_0F0F_0F0F;
    x = (x | (x >> 4)) & 0x00FF_00FF_00FF_00FF;
    x = (x | (x >> 8)) & 0x0000_FFFF_0000_FFFF;
    x = (x | (x >> 16)) & 0x0000_0000_FFFF_FFFF;
    x as u32
}

#[inline]
pub(crate) fn canonical_key(coords: WorldTileCoords) -> Option<(usize, u64)> {
    let z = usize::from(u8::from(coords.z));
    let bounds = *ZOOM_BOUNDS.get(z)?;
    if coords.x < 0 || coords.y < 0 {
        return None;
    }
    let x = coords.x as u32;
    let y = coords.y as u32;
    if x >= bounds || y >= bounds {
        return None;
    }
    Some((z, morton_xy(x, y)))
}

#[derive(Clone, Debug)]
pub(crate) struct PyramidEntry<T> {
    pub(crate) coords: WorldTileCoords,
    pub(crate) value: T,
    pub(crate) last_touched: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct PyramidIndex {
    pub(crate) levels: [BTreeMap<u64, u32>; MAX_ZOOM],
    pub(crate) zoom_mask: u32,
    pub(crate) len: usize,
    pub(crate) clock: u64,
}

impl PyramidIndex {
    pub(crate) const fn new() -> Self {
        Self {
            levels: [const { BTreeMap::new() }; MAX_ZOOM],
            zoom_mask: 0,
            len: 0,
            clock: 0,
        }
    }

    #[inline]
    pub(crate) fn contains(&self, coords: WorldTileCoords) -> bool {
        self.slot(coords).is_some()
    }

    #[inline]
    pub(crate) fn slot(&self, coords: WorldTileCoords) -> Option<u32> {
        let (z, code) = canonical_key(coords)?;
        if (self.zoom_mask & (1_u32 << z)) == 0 {
            return None;
        }
        self.levels.get(z)?.get(&code).copied()
    }

    #[inline]
    pub(crate) fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    pub(crate) fn insert_new_slot(&mut self, coords: WorldTileCoords, slot: u32) -> Option<u64> {
        let (z, code) = canonical_key(coords)?;
        let level = self.levels.get_mut(z)?;
        self.clock = self.clock.wrapping_add(1);
        let touched = self.clock;
        if level.insert(code, slot).is_none() {
            self.len += 1;
        }
        self.zoom_mask |= 1_u32 << z;
        Some(touched)
    }

    pub(crate) fn remove_slot(&mut self, coords: WorldTileCoords) -> Option<u32> {
        let (z, code) = canonical_key(coords)?;
        if (self.zoom_mask & (1_u32 << z)) == 0 {
            return None;
        }
        let level = self.levels.get_mut(z)?;
        let slot = level.remove(&code)?;
        self.len -= 1;
        if level.is_empty() {
            self.zoom_mask &= !(1_u32 << z);
        }
        Some(slot)
    }

    pub(crate) fn clear(&mut self) {
        let mut mask = self.zoom_mask;
        while mask != 0 {
            let z = mask.trailing_zeros() as usize;
            if let Some(level) = self.levels.get_mut(z) {
                level.clear();
            }
            mask &= mask - 1;
        }
        self.zoom_mask = 0;
        self.len = 0;
    }

    pub(crate) fn slots_coarse_to_fine(&self) -> impl Iterator<Item = u32> + '_ {
        PopulatedLevels::new(self.zoom_mask)
            .filter_map(move |z| self.levels.get(z))
            .flat_map(|level| level.values().copied())
    }
}

/// Multi-zoom tile pyramid indexed by per-level MSB-first Morton codes.
#[derive(Clone, Debug)]
pub struct TilePyramid<T> {
    pub(crate) index: PyramidIndex,
    pub(crate) entries: Vec<Option<PyramidEntry<T>>>,
    pub(crate) free: Vec<u32>,
}

impl<T> Default for TilePyramid<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> TilePyramid<T> {
    /// Creates an empty pyramid with zero heap allocations.
    pub const fn new() -> Self {
        Self {
            index: PyramidIndex::new(),
            entries: Vec::new(),
            free: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn entry_at(&self, slot: u32) -> Option<&PyramidEntry<T>> {
        self.entries.get(slot as usize).and_then(Option::as_ref)
    }

    /// Number of canonical tiles currently stored across all zoom levels.
    #[inline]
    pub const fn len(&self) -> usize {
        self.index.len
    }

    /// Whether the pyramid holds no tiles.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.index.len == 0
    }

    /// Bitmask of populated zoom levels (`bit z == 1` iff level `z` is non-empty).
    #[inline]
    pub const fn zoom_mask(&self) -> u32 {
        self.index.zoom_mask
    }

    /// Coarsest populated zoom level in `O(1)`, or `None` when empty.
    #[inline]
    pub const fn min_zoom(&self) -> Option<u8> {
        if self.index.zoom_mask == 0 {
            None
        } else {
            Some(self.index.zoom_mask.trailing_zeros() as u8)
        }
    }

    /// Finest populated zoom level in `O(1)`, or `None` when empty.
    #[inline]
    pub const fn max_zoom(&self) -> Option<u8> {
        if self.index.zoom_mask == 0 {
            None
        } else {
            Some((31 - self.index.zoom_mask.leading_zeros()) as u8)
        }
    }

    /// Whether a canonical tile at `coords` is present.
    #[inline]
    pub fn contains(&self, coords: WorldTileCoords) -> bool {
        self.index.contains(coords)
    }

    /// Borrows the value stored at canonical `coords`.
    #[inline]
    pub fn get(&self, coords: WorldTileCoords) -> Option<&T> {
        let slot = self.index.slot(coords)?;
        self.entry_at(slot).map(|entry| &entry.value)
    }

    /// Mutably borrows the value stored at canonical `coords`.
    #[inline]
    pub fn get_mut(&mut self, coords: WorldTileCoords) -> Option<&mut T> {
        let slot = self.index.slot(coords)?;
        self.entries
            .get_mut(slot as usize)
            .and_then(Option::as_mut)
            .map(|entry| &mut entry.value)
    }

    /// Inserts or replaces `value` at canonical `coords`, returning any previous value.
    /// Out-of-grid coordinates are ignored and return `None`.
    pub fn insert(&mut self, coords: WorldTileCoords, value: T) -> Option<T> {
        canonical_key(coords)?;
        if let Some(slot) = self.index.slot(coords) {
            let touched = self.index.next_tick();
            let cell = self.entries.get_mut(slot as usize)?;
            let previous = cell.replace(PyramidEntry {
                coords,
                value,
                last_touched: touched,
            });
            return previous.map(|entry| entry.value);
        }
        let slot = if let Some(reused) = self.free.pop() {
            reused
        } else {
            let next = u32::try_from(self.entries.len()).ok()?;
            self.entries.push(None);
            next
        };
        let touched = self.index.insert_new_slot(coords, slot)?;
        if let Some(cell) = self.entries.get_mut(slot as usize) {
            *cell = Some(PyramidEntry {
                coords,
                value,
                last_touched: touched,
            });
        }
        None
    }

    /// Removes the tile at canonical `coords`, clearing its zoom bit when the level empties.
    pub fn remove(&mut self, coords: WorldTileCoords) -> Option<T> {
        let slot = self.index.remove_slot(coords)?;
        let removed = self.entries.get_mut(slot as usize)?.take()?;
        self.free.push(slot);
        Some(removed.value)
    }

    /// Clears every populated zoom level.
    pub fn clear(&mut self) {
        self.index.clear();
        self.entries.clear();
        self.free.clear();
    }

    /// Marks `coords` as recently used; returns `true` when the tile was present.
    pub fn touch(&mut self, coords: WorldTileCoords) -> bool {
        let Some(slot) = self.index.slot(coords) else {
            return false;
        };
        let next_clock = self.index.next_tick();
        if let Some(entry) = self.entries.get_mut(slot as usize).and_then(Option::as_mut) {
            entry.last_touched = next_clock;
            true
        } else {
            false
        }
    }

    /// Evicts least-recently-touched unprotected entries until at most `max_entries` unprotected
    /// entries remain, returning the evicted `(coords, value)` pairs.
    pub fn evict_lru(
        &mut self,
        max_entries: usize,
        mut is_protected: impl FnMut(WorldTileCoords, &T) -> bool,
    ) -> Vec<(WorldTileCoords, T)> {
        if self.index.len <= max_entries {
            return Vec::new();
        }
        let mut candidates: Vec<(u64, WorldTileCoords)> = self
            .index
            .slots_coarse_to_fine()
            .filter_map(|slot| self.entry_at(slot))
            .filter(|entry| !is_protected(entry.coords, &entry.value))
            .map(|entry| (entry.last_touched, entry.coords))
            .collect();
        if candidates.len() <= max_entries {
            return Vec::new();
        }
        candidates.sort_unstable_by_key(|(tick, _)| *tick);
        let to_remove = candidates.len() - max_entries;
        candidates
            .into_iter()
            .take(to_remove)
            .filter_map(|(_, coords)| self.remove(coords).map(|val| (coords, val)))
            .collect()
    }

    /// Iterates `(coords, &value)` from coarsest zoom to finest zoom in Morton spatial order,
    /// visiting only populated zoom levels without intermediate allocation or sorting.
    pub fn iter_coarse_to_fine(&self) -> impl Iterator<Item = (WorldTileCoords, &T)> + '_ {
        self.index
            .slots_coarse_to_fine()
            .filter_map(|slot| self.entry_at(slot))
            .map(|entry| (entry.coords, &entry.value))
    }

    /// Iterates `coords` from coarsest zoom to finest zoom in Morton spatial order.
    pub fn coords_coarse_to_fine(&self) -> impl Iterator<Item = WorldTileCoords> + '_ {
        self.index
            .slots_coarse_to_fine()
            .filter_map(|slot| self.entry_at(slot))
            .map(|entry| entry.coords)
    }

    /// Iterates shared references to every stored value in coarse-to-fine Morton order.
    pub fn values(&self) -> impl Iterator<Item = &T> + '_ {
        self.index
            .slots_coarse_to_fine()
            .filter_map(|slot| self.entry_at(slot))
            .map(|entry| &entry.value)
    }

    /// Iterates mutable references to every stored value in unspecified slot order.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> + '_ {
        self.entries
            .iter_mut()
            .filter_map(|slot| slot.as_mut().map(|e| &mut e.value))
    }
}

pub(crate) struct PopulatedLevels {
    mask: u32,
}

impl PopulatedLevels {
    #[inline]
    pub(crate) const fn new(mask: u32) -> Self {
        Self { mask }
    }
}

impl Iterator for PopulatedLevels {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.mask == 0 {
            return None;
        }
        let z = self.mask.trailing_zeros() as usize;
        self.mask &= self.mask - 1;
        Some(z)
    }
}

#[cfg(test)]
mod tests;
