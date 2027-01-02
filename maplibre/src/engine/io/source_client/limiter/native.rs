//! How many heavy tile decodes a native process runs at once.
//!
//! A tile takes many times its download size while it is being built, so the limit follows the
//! cores only up to a small number and falls while the host is short of memory.

use std::sync::{LazyLock, Mutex};

use crate::{tcs::memory_budget::MemoryPressure, util::sync::lock_unpoisoned};

/// The most decodes at once. Apple and Android get fewer: phones and headsets end a process that
/// takes too much memory, and a Mac is held to the same.
pub(super) const MOST_DECODES: usize = if cfg!(any(target_vendor = "apple", target_os = "android"))
{
    2
} else {
    4
};

/// The maps of the process whose host is short of memory. All maps share the slots, so the one
/// with the least memory left sets the limit.
static SHORT_OF_MEMORY: Mutex<MapsShortOfMemory> = Mutex::new(MapsShortOfMemory {
    low: 0,
    critical: 0,
});

struct MapsShortOfMemory {
    low: usize,
    critical: usize,
}

impl MapsShortOfMemory {
    fn tightest(&self) -> MemoryPressure {
        if self.critical > 0 {
            MemoryPressure::Critical
        } else if self.low > 0 {
            MemoryPressure::Low
        } else {
            MemoryPressure::Comfortable
        }
    }

    #[cfg(feature = "headless")]
    fn count(&mut self, pressure: MemoryPressure) -> Option<&mut usize> {
        match pressure {
            MemoryPressure::Comfortable => None,
            MemoryPressure::Low => Some(&mut self.low),
            MemoryPressure::Critical => Some(&mut self.critical),
        }
    }
}

/// What the host last said about the memory of one map. It counts for the limit until the map
/// is dropped.
#[cfg(feature = "headless")]
pub(crate) struct NotedPressure(MemoryPressure);

#[cfg(feature = "headless")]
impl Default for NotedPressure {
    fn default() -> Self {
        Self(MemoryPressure::Comfortable)
    }
}

#[cfg(feature = "headless")]
impl NotedPressure {
    /// Notes how much memory the host has left, which lowers or restores the limit.
    pub(crate) fn note(&mut self, pressure: MemoryPressure) {
        if pressure == self.0 {
            return;
        }
        {
            let mut maps = lock_unpoisoned(&SHORT_OF_MEMORY);
            if let Some(count) = maps.count(self.0) {
                *count = count.saturating_sub(1);
            }
            if let Some(count) = maps.count(pressure) {
                *count += 1;
            }
        }
        self.0 = pressure;
        super::wake_waiting_decodes();
    }
}

#[cfg(feature = "headless")]
impl Drop for NotedPressure {
    fn drop(&mut self) {
        self.note(MemoryPressure::Comfortable);
    }
}

pub(super) fn decode_limit(cores: usize, most: usize, pressure: MemoryPressure) -> usize {
    let comfortable = (cores / 2).clamp(1, most);
    match pressure {
        MemoryPressure::Comfortable => comfortable,
        MemoryPressure::Low => comfortable.div_ceil(2),
        MemoryPressure::Critical => 1,
    }
}

fn device_limit(pressure: MemoryPressure) -> usize {
    static CORES: LazyLock<usize> =
        LazyLock::new(|| std::thread::available_parallelism().map_or(1, usize::from));
    decode_limit(*CORES, MOST_DECODES, pressure)
}

/// Decodes that may run now.
pub(super) fn current_decode_limit() -> usize {
    device_limit(lock_unpoisoned(&SHORT_OF_MEMORY).tightest())
}

/// Decodes that may run while the host has memory to spare.
#[cfg(feature = "native-io")]
pub(crate) fn comfortable_decode_limit() -> usize {
    device_limit(MemoryPressure::Comfortable)
}

/// Waits until as many decodes as the device allows can run at once, and holds their slots.
#[cfg(all(test, feature = "native-io"))]
pub(crate) async fn acquire_every_slot() -> Vec<super::HeavyTileSlot> {
    let slots = (0..comfortable_decode_limit()).map(|_| super::acquire_heavy_tile_slot());
    futures::future::join_all(slots).await
}
