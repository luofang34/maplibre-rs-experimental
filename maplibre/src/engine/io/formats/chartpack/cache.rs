//! A bounded cache of decoded stored tiles, shared by every output tile that samples them.

use std::sync::{Arc, Mutex};

use maplibre_chartpack::format::TileKey;
use rustc_hash::FxHashMap;

/// Decoded stored tiles kept at once; 384 tiles of 512² indices is ~96 MiB ceiling.
const CAPACITY: usize = 384;

/// Decoded indices and the clock tick of their last use, keyed by pack URL and tile.
type Slots = FxHashMap<(String, TileKey), (Arc<[u8]>, u64)>;

#[derive(Default)]
struct Entries {
    map: Slots,
    clock: u64,
}

/// Least-recently-used decoded tiles keyed by pack URL and tile.
#[derive(Default)]
pub(super) struct DecodedCache {
    entries: Mutex<Entries>,
}

impl DecodedCache {
    pub(super) fn get(&self, archive: &str, key: TileKey) -> Option<Arc<[u8]>> {
        let mut guard = crate::util::sync::lock_unpoisoned(&self.entries);
        let entries = &mut *guard;
        entries.clock = entries.clock.wrapping_add(1);
        let clock = entries.clock;
        let found = entries.map.get_mut(&(archive.to_owned(), key))?;
        found.1 = clock;
        Some(found.0.clone())
    }

    pub(super) fn insert(&self, archive: &str, key: TileKey, tile: Arc<[u8]>) {
        let mut guard = crate::util::sync::lock_unpoisoned(&self.entries);
        let entries = &mut *guard;
        entries.clock = entries.clock.wrapping_add(1);
        let clock = entries.clock;
        if entries.map.len() >= CAPACITY {
            let oldest = entries
                .map
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                entries.map.remove(&oldest);
            }
        }
        entries.map.insert((archive.to_owned(), key), (tile, clock));
    }
}
