//! Background reading and decoding of stored chart tiles from a local pack file.
//!
//! Worker threads read tile payloads with positioned reads, decode the palette indices and expand
//! them to premultiplied RGBA, so the render thread only uploads finished pixels.

use std::{
    collections::HashSet,
    fs::File,
    os::unix::fs::FileExt,
    path::Path,
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc, Condvar, Mutex,
    },
};

use maplibre_chartpack::{
    codec::{decode_tile, lookup_table},
    format::{Header, IndexEntry, PackMetadata, TileKey, ENTRY_BYTES, HEADER_BYTES},
};
use thiserror::Error;

/// Worker threads decoding tiles.
const WORKERS: usize = 2;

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

/// A decoded tile as premultiplied RGBA8, `tile_size²` pixels.
pub(super) struct LoadedTile {
    pub(super) key: TileKey,
    pub(super) rgba: Vec<u8>,
}

struct Shared {
    file: File,
    meta: Arc<PackMetadata>,
    index: Vec<u8>,
    luts: Vec<[[u8; 4]; 256]>,
}

/// Requests not yet answered, with a signal for when the count reaches zero.
#[derive(Default)]
pub(super) struct Outstanding {
    count: Mutex<usize>,
    idle: Condvar,
}

impl Outstanding {
    fn add(&self) {
        *crate::util::sync::lock_unpoisoned(&self.count) += 1;
    }

    fn finish(&self) {
        let mut count = crate::util::sync::lock_unpoisoned(&self.count);
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.idle.notify_all();
        }
    }

    /// Blocks until every request has been answered or `timeout` passes; `true` when idle.
    pub(super) fn wait_idle(&self, timeout: std::time::Duration) -> bool {
        let guard = crate::util::sync::lock_unpoisoned(&self.count);
        match self
            .idle
            .wait_timeout_while(guard, timeout, |count| *count > 0)
        {
            Ok((count, _)) => *count == 0,
            Err(poisoned) => *poisoned.into_inner().0 == 0,
        }
    }
}

/// Requests go to the workers; finished tiles come back through [`Loader::drain`].
pub(super) struct Loader {
    pub(super) outstanding: Arc<Outstanding>,
    requests: Mutex<Sender<TileKey>>,
    results: Mutex<Receiver<LoadedTile>>,
    pending: Mutex<HashSet<TileKey>>,
    pub(super) meta: Arc<PackMetadata>,
}

fn read_at(file: &File, offset: u64, len: u64) -> std::io::Result<Vec<u8>> {
    let len = usize::try_from(len).map_err(std::io::Error::other)?;
    let mut buf = vec![0u8; len];
    file.read_exact_at(&mut buf, offset)?;
    Ok(buf)
}

fn premultiply(lut: [[u8; 4]; 256]) -> [[u8; 4]; 256] {
    lut.map(|[r, g, b, a]| {
        let scale = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
        [scale(r), scale(g), scale(b), a]
    })
}

impl Shared {
    fn load(&self, key: TileKey) -> Option<LoadedTile> {
        let chart = self.meta.charts.get(key.chart as usize)?;
        let at = key.entry_index(&self.meta)?;
        if (at + 1) * ENTRY_BYTES > self.index.len() as u64 {
            return None;
        }
        let entry = IndexEntry::parse(&self.index, at).ok()?;
        let payload = if entry.len == 0 {
            Vec::new()
        } else {
            read_at(&self.file, entry.offset, u64::from(entry.len)).ok()?
        };
        let side = chart.tile_size as usize;
        let mut indices = vec![0u8; side * side];
        decode_tile(&entry, &payload, chart.transparent_index, &mut indices).ok()?;
        let lut = self.luts.get(key.chart as usize)?;
        let mut rgba = vec![0u8; side * side * 4];
        maplibre_chartpack::codec::expand_rgba(&indices, lut, &mut rgba);
        Some(LoadedTile { key, rgba })
    }
}

impl Loader {
    /// Opens the pack at `path` and starts its workers.
    pub(super) fn open(path: &Path) -> Result<Self, OpenError> {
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
        let header =
            Header::parse(&read_at(&file, 0, HEADER_BYTES).map_err(io)?).map_err(format)?;
        let (offset, len) = header.tail_range();
        let tail = read_at(&file, offset, len).map_err(io)?;
        let split = usize::try_from(header.metadata_len).unwrap_or(usize::MAX);
        let Some((json, index)) = tail.split_at_checked(split) else {
            return Err(format(maplibre_chartpack::format::FormatError::Truncated(
                "metadata",
            )));
        };
        let meta = Arc::new(PackMetadata::parse(json).map_err(format)?);
        let luts = meta
            .charts
            .iter()
            .map(|c| premultiply(lookup_table(&c.palette, c.transparent_index)))
            .collect();
        let shared = Arc::new(Shared {
            file,
            meta: meta.clone(),
            index: index.to_vec(),
            luts,
        });
        let (request_tx, request_rx) = channel::<TileKey>();
        let (result_tx, result_rx) = channel::<LoadedTile>();
        let request_rx = Arc::new(Mutex::new(request_rx));
        let outstanding = Arc::new(Outstanding::default());
        for worker in 0..WORKERS {
            let channels = (request_rx.clone(), result_tx.clone(), outstanding.clone());
            spawn_worker(worker, shared.clone(), channels);
        }
        Ok(Self {
            outstanding,
            requests: Mutex::new(request_tx),
            results: Mutex::new(result_rx),
            pending: Mutex::default(),
            meta,
        })
    }

    /// Queues `key` unless it is already queued.
    pub(super) fn request(&self, key: TileKey) {
        if crate::util::sync::lock_unpoisoned(&self.pending).insert(key) {
            self.outstanding.add();
            let sent = crate::util::sync::lock_unpoisoned(&self.requests).send(key);
            if sent.is_err() {
                tracing::error!(?key, "chart tile workers have stopped");
            }
        }
    }

    /// Tiles finished since the last call.
    pub(super) fn drain(&self) -> Vec<LoadedTile> {
        let done: Vec<LoadedTile> = crate::util::sync::lock_unpoisoned(&self.results)
            .try_iter()
            .collect();
        let mut pending = crate::util::sync::lock_unpoisoned(&self.pending);
        for tile in &done {
            pending.remove(&tile.key);
        }
        done
    }
}

/// A worker's request queue, result channel and outstanding-request count.
type WorkerChannels = (
    Arc<Mutex<Receiver<TileKey>>>,
    Sender<LoadedTile>,
    Arc<Outstanding>,
);

fn spawn_worker(
    worker: usize,
    shared: Arc<Shared>,
    (requests, results, outstanding): WorkerChannels,
) {
    let spawned = std::thread::Builder::new()
        .name(format!("chartpack-tiles-{worker}"))
        .spawn(move || loop {
            let next = crate::util::sync::lock_unpoisoned(&requests).recv();
            let Ok(key) = next else { return };
            let delivered = match shared.load(key) {
                Some(tile) => results.send(tile).is_ok(),
                None => {
                    tracing::warn!(?key, "chart tile could not be read");
                    true
                }
            };
            outstanding.finish();
            if !delivered {
                return;
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "cannot start chart tile worker");
    }
}
