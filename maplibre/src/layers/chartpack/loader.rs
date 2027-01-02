//! Background reading and decoding of stored chart tiles from a local pack file.
//!
//! Worker threads read tile payloads with positioned reads and decompress them to palette
//! indices, so the render thread only uploads one byte per pixel.

use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    path::Path,
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc, Condvar, Mutex,
    },
};

use maplibre_chartpack::{
    codec::decode_tile,
    format::{Header, IndexEntry, PackMetadata, TileKey, ENTRY_BYTES, HEADER_BYTES},
};
use thiserror::Error;

/// Worker threads decoding tiles.
/// Upper bound on decoding threads; the platform's parallelism less one bounds it further.
const MAX_WORKERS: usize = 4;

/// A pack could not be opened.
#[derive(Debug, Error)]
pub enum OpenError {
    /// The file could not be read.
    #[error("cannot read chart pack {path}")]
    Io {
        /// Pack path.
        path: String,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// The packs map different bodies, or none was given.
    #[error("chart packs must map one body: {0}")]
    Bodies(String),
    /// The file is not a valid pack.
    #[error("invalid chart pack {path}")]
    Format {
        /// Pack path.
        path: String,
        /// Cause.
        #[source]
        source: maplibre_chartpack::format::FormatError,
    },
}

/// A decoded tile: `tile_size²` palette indices, row-major.
pub(super) struct LoadedTile {
    pub(super) key: TileKey,
    pub(super) indices: Vec<u8>,
}

/// One opened pack file: its metadata and index in memory, payloads read on demand.
struct PackFile {
    file: File,
    meta: PackMetadata,
    index: Vec<u8>,
}

/// Every pack the layer draws, with each merged chart's file and chart there.
struct Shared {
    files: Vec<PackFile>,
    place: Vec<(usize, u32)>,
}

/// Tiles waiting to be decoded, in priority order, those being decoded, those decoded but not
/// yet drained by the layer, and those that could not be read. The layer replaces the waiting
/// list every frame with what the view still lacks, so work for views already left behind is
/// dropped rather than done first; tiles in any other state are never queued again, so a tile
/// is decoded once and an unreadable one is tried once.
#[derive(Default)]
pub(super) struct WorkQueue {
    state: Mutex<QueueState>,
    changed: Condvar,
    progress: Arc<super::LoadProgress>,
}

#[derive(Default)]
struct QueueState {
    todo: VecDeque<TileKey>,
    in_flight: HashSet<TileKey>,
    delivered: HashSet<TileKey>,
    failed: HashSet<TileKey>,
    closed: bool,
}

impl WorkQueue {
    fn with_progress(progress: Arc<super::LoadProgress>) -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            progress,
        }
    }

    fn replace(&self, keys: Vec<TileKey>) {
        let mut state = crate::util::sync::lock_unpoisoned(&self.state);
        let todo: VecDeque<TileKey> = keys
            .into_iter()
            .filter(|k| {
                !state.in_flight.contains(k)
                    && !state.delivered.contains(k)
                    && !state.failed.contains(k)
            })
            .collect();
        state.todo = todo;
        self.changed.notify_all();
    }

    fn next(&self) -> Option<TileKey> {
        let mut state = crate::util::sync::lock_unpoisoned(&self.state);
        loop {
            if state.closed {
                return None;
            }
            if let Some(key) = state.todo.pop_front() {
                state.in_flight.insert(key);
                return Some(key);
            }
            state = match self.changed.wait(state) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }

    fn done(&self, key: TileKey, read: bool) {
        let mut state = crate::util::sync::lock_unpoisoned(&self.state);
        state.in_flight.remove(&key);
        if read {
            state.delivered.insert(key);
        } else {
            state.failed.insert(key);
        }
        self.progress.set_delivered(state.delivered.len());
        self.changed.notify_all();
    }

    fn drained(&self, keys: &[TileKey]) {
        let mut state = crate::util::sync::lock_unpoisoned(&self.state);
        for key in keys {
            state.delivered.remove(key);
        }
        self.progress.set_delivered(state.delivered.len());
    }

    /// Whether `key` could not be read; such a tile is never pending.
    pub(super) fn failed(&self, key: &TileKey) -> bool {
        crate::util::sync::lock_unpoisoned(&self.state)
            .failed
            .contains(key)
    }

    fn close(&self) {
        crate::util::sync::lock_unpoisoned(&self.state).closed = true;
        self.changed.notify_all();
    }

    /// Blocks until nothing waits or is being decoded, or `timeout` passes; `true` when idle.
    pub(super) fn wait_idle(&self, timeout: std::time::Duration) -> bool {
        let guard = crate::util::sync::lock_unpoisoned(&self.state);
        let busy = |s: &mut QueueState| !s.todo.is_empty() || !s.in_flight.is_empty();
        match self.changed.wait_timeout_while(guard, timeout, busy) {
            Ok((mut state, _)) => !busy(&mut state),
            Err(poisoned) => !busy(&mut poisoned.into_inner().0),
        }
    }
}

/// Requests go to the workers; finished tiles come back through [`Loader::drain`].
pub(super) struct Loader {
    pub(super) queue: Arc<WorkQueue>,
    results: Mutex<Receiver<LoadedTile>>,
    pub(super) meta: Arc<PackMetadata>,
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.queue.close();
    }
}

fn read_at(file: &File, offset: u64, len: u64) -> std::io::Result<Vec<u8>> {
    let len = usize::try_from(len).map_err(std::io::Error::other)?;
    let mut buf = vec![0u8; len];
    crate::util::positioned_read::read_exact_at(file, &mut buf, offset)?;
    Ok(buf)
}

impl Shared {
    fn load(&self, key: TileKey) -> Option<LoadedTile> {
        let &(f, local) = self.place.get(key.chart as usize)?;
        let pack = self.files.get(f)?;
        let local_key = TileKey {
            chart: local,
            ..key
        };
        let chart = pack.meta.charts.get(local as usize)?;
        let at = local_key.entry_index(&pack.meta)?;
        if (at + 1) * ENTRY_BYTES > pack.index.len() as u64 {
            return None;
        }
        let entry = IndexEntry::parse(&pack.index, at).ok()?;
        let payload = if entry.len == 0 {
            Vec::new()
        } else {
            read_at(&pack.file, entry.offset, u64::from(entry.len)).ok()?
        };
        let side = chart.tile_size as usize;
        let mut indices = vec![0u8; side * side];
        decode_tile(&entry, &payload, chart.transparent_index, &mut indices).ok()?;
        Some(LoadedTile { key, indices })
    }
}

fn open_file(path: &Path) -> Result<PackFile, OpenError> {
    let name = path.display().to_string();
    let io = |source| OpenError::Io {
        path: name.clone(),
        source,
    };
    let format = |source| OpenError::Format {
        path: name.clone(),
        source,
    };
    let file = File::open(path).map_err(io)?;
    let header = Header::parse(&read_at(&file, 0, HEADER_BYTES).map_err(io)?).map_err(format)?;
    let (offset, len) = header.tail_range();
    let tail = read_at(&file, offset, len).map_err(io)?;
    let split = usize::try_from(header.metadata_len).unwrap_or(usize::MAX);
    let Some((json, index)) = tail.split_at_checked(split) else {
        return Err(format(maplibre_chartpack::format::FormatError::Truncated(
            "metadata",
        )));
    };
    Ok(PackFile {
        file,
        meta: PackMetadata::parse(json).map_err(format)?,
        index: index.to_vec(),
    })
}

/// The charts of all `files` as one pack, in file order; every file must map the same body.
fn merge(files: &[PackFile]) -> Result<(PackMetadata, Vec<(usize, u32)>), OpenError> {
    let first = files
        .first()
        .ok_or_else(|| OpenError::Bodies("no pack given".into()))?;
    let mut merged = first.meta.clone();
    merged.charts.clear();
    let mut place = Vec::new();
    for (f, pack) in files.iter().enumerate() {
        if pack.meta.body != first.meta.body {
            return Err(OpenError::Bodies(format!(
                "{} and {}",
                first.meta.body.name, pack.meta.body.name
            )));
        }
        let [w, s, e, n] = pack.meta.bounds_deg;
        let b = &mut merged.bounds_deg;
        *b = [b[0].min(w), b[1].min(s), b[2].max(e), b[3].max(n)];
        merged.max_zoom = merged.max_zoom.max(pack.meta.max_zoom);
        for (c, chart) in pack.meta.charts.iter().enumerate() {
            place.push((f, u32::try_from(c).unwrap_or(u32::MAX)));
            merged.charts.push(chart.clone());
        }
    }
    Ok((merged, place))
}

impl Loader {
    /// Opens the packs at `paths` as one set and starts decoding workers.
    pub(super) fn open(
        paths: &[&Path],
        progress: Arc<super::LoadProgress>,
    ) -> Result<Self, OpenError> {
        let files = paths
            .iter()
            .map(|p| open_file(p))
            .collect::<Result<Vec<_>, _>>()?;
        let (meta, place) = merge(&files)?;
        let meta = Arc::new(meta);
        let shared = Arc::new(Shared { files, place });
        let (result_tx, result_rx) = channel::<LoadedTile>();
        let queue = Arc::new(WorkQueue::with_progress(progress));
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get().saturating_sub(1))
            .clamp(1, MAX_WORKERS);
        for worker in 0..workers {
            spawn_worker(worker, shared.clone(), queue.clone(), result_tx.clone());
        }
        Ok(Self {
            queue,
            results: Mutex::new(result_rx),
            meta,
        })
    }

    /// Replaces the decoding queue with `keys`, most urgent first; keys already being decoded
    /// are skipped.
    pub(super) fn want(&self, keys: Vec<TileKey>) {
        self.queue.replace(keys);
    }

    /// Tiles finished since the last call.
    pub(super) fn drain(&self) -> Vec<LoadedTile> {
        let done: Vec<LoadedTile> = crate::util::sync::lock_unpoisoned(&self.results)
            .try_iter()
            .collect();
        let keys: Vec<TileKey> = done.iter().map(|t| t.key).collect();
        self.queue.drained(&keys);
        done
    }
}

fn spawn_worker(
    worker: usize,
    shared: Arc<Shared>,
    queue: Arc<WorkQueue>,
    results: Sender<LoadedTile>,
) {
    let spawned = std::thread::Builder::new()
        .name(format!("chartpack-tiles-{worker}"))
        .spawn(move || {
            while let Some(key) = queue.next() {
                let (read, delivered) = match shared.load(key) {
                    Some(tile) => (true, results.send(tile).is_ok()),
                    None => {
                        tracing::warn!(?key, "chart tile could not be read");
                        (false, true)
                    }
                };
                queue.done(key, read);
                if !delivered {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "cannot start chart tile worker");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_queue_replace_skips_in_flight_delivered_and_failed() {
        let queue = WorkQueue::default();
        let k_inflight = TileKey {
            chart: 0,
            level: 0,
            col: 0,
            row: 0,
        };
        let k_delivered = TileKey {
            chart: 0,
            level: 0,
            col: 1,
            row: 0,
        };
        let k_failed = TileKey {
            chart: 0,
            level: 0,
            col: 2,
            row: 0,
        };
        let k_fresh = TileKey {
            chart: 0,
            level: 0,
            col: 3,
            row: 0,
        };

        queue.replace(vec![k_inflight, k_delivered, k_failed]);
        assert_eq!(queue.next(), Some(k_inflight));
        assert_eq!(queue.next(), Some(k_delivered));
        queue.done(k_delivered, true);
        assert_eq!(queue.next(), Some(k_failed));
        queue.done(k_failed, false);

        // Re-requesting all four must only enqueue k_fresh.
        queue.replace(vec![k_inflight, k_delivered, k_failed, k_fresh]);
        assert_eq!(queue.next(), Some(k_fresh));
    }

    #[test]
    fn load_progress_has_ready_work_tracks_delivered_and_drained_tiles() {
        let progress = Arc::new(super::super::LoadProgress::default());
        let queue = WorkQueue::with_progress(progress.clone());
        let key = TileKey {
            chart: 0,
            level: 0,
            col: 0,
            row: 0,
        };
        assert!(!progress.has_ready_work());

        queue.replace(vec![key]);
        assert_eq!(queue.next(), Some(key));
        assert!(
            !progress.has_ready_work(),
            "in-flight background decode alone must not spin render loop"
        );

        queue.done(key, true);
        assert!(
            progress.has_ready_work(),
            "delivered tile waiting to drain must report ready work"
        );

        queue.drained(&[key]);
        assert!(
            !progress.has_ready_work(),
            "draining all delivered tiles clears ready work"
        );
    }
}
