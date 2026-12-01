//! Writing chart packs.
//!
//! Each level's payloads are laid out along a Hilbert curve over its tile grid, so tiles near each
//! other on the map sit near each other in the file and a view reads few contiguous ranges; the
//! index stays row-major for direct lookup. Identical payloads are stored once. The metadata and
//! index go after the payloads and the header is written last, so a pack is produced in one pass
//! without holding tile data in memory.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Seek, SeekFrom, Write},
};

use crate::{
    codec::EncodedTile,
    format::{Codec, Header, IndexEntry, LevelMeta, PackMetadata, FORMAT_VERSION, HEADER_BYTES},
};

/// Writing failed.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    /// The underlying writer failed.
    #[error("chart pack I/O failed")]
    Io(#[from] std::io::Error),
    /// Metadata could not be serialised.
    #[error("cannot serialise chart pack metadata")]
    Metadata(#[from] serde_json::Error),
    /// A level received the wrong number of tiles.
    #[error("level {level} of chart {chart} got {got} tiles, expected {expected}")]
    TileCount {
        /// Chart index.
        chart: usize,
        /// Level.
        level: usize,
        /// Tiles given.
        got: usize,
        /// Tiles expected.
        expected: usize,
    },
    /// A payload is larger than an index entry can describe.
    #[error("tile payload of {0} bytes is too large")]
    PayloadTooLarge(usize),
}

/// 128-bit content digest: two independently salted SipHash-1-3 passes, so payloads are compared
/// without keeping them in memory.
fn digest(payload: &[u8]) -> [u64; 2] {
    [0u8, 1u8].map(|salt| {
        let mut hasher = DefaultHasher::new();
        salt.hash(&mut hasher);
        payload.hash(&mut hasher);
        hasher.finish()
    })
}

/// Appends tiles and finishes a pack into any seekable writer.
pub struct PackWriter<W: Write + Seek> {
    out: W,
    position: u64,
    entries: Vec<IndexEntry>,
    dedup: HashMap<[u64; 2], (u64, u32)>,
    stored_bytes: u64,
}

impl<W: Write + Seek> PackWriter<W> {
    /// Starts a pack, reserving the header.
    pub fn new(mut out: W) -> Result<Self, WriteError> {
        out.write_all(&[0u8; HEADER_BYTES as usize])?;
        Ok(Self {
            out,
            position: HEADER_BYTES,
            entries: Vec::new(),
            dedup: HashMap::new(),
            stored_bytes: 0,
        })
    }

    /// Appends one level's tiles in row-major order and returns its [`LevelMeta`].
    pub fn add_level(
        &mut self,
        chart: usize,
        level: usize,
        size: [u32; 2],
        tile_size: u32,
        tiles: Vec<EncodedTile>,
    ) -> Result<LevelMeta, WriteError> {
        let cols = size[0].div_ceil(tile_size);
        let rows = size[1].div_ceil(tile_size);
        let expected = cols as usize * rows as usize;
        if tiles.len() != expected {
            return Err(WriteError::TileCount {
                chart,
                level,
                got: tiles.len(),
                expected,
            });
        }
        let first_entry = self.entries.len() as u64;
        let mut slots: Vec<Option<EncodedTile>> = tiles.into_iter().map(Some).collect();
        let mut entries = vec![IndexEntry::ABSENT; slots.len()];
        for at in crate::order::hilbert_order(cols, rows) {
            let (Some(slot), Some(entry)) = (slots.get_mut(at), entries.get_mut(at)) else {
                continue;
            };
            if let Some(tile) = slot.take() {
                *entry = self.store(tile)?;
            }
        }
        self.entries.extend(entries);
        Ok(LevelMeta {
            width: size[0],
            height: size[1],
            cols,
            rows,
            first_entry,
        })
    }

    fn store(&mut self, tile: EncodedTile) -> Result<IndexEntry, WriteError> {
        if tile.codec != Codec::ZstdIndices {
            return Ok(IndexEntry {
                codec: tile.codec,
                fill: tile.fill,
                ..IndexEntry::ABSENT
            });
        }
        let len = u32::try_from(tile.payload.len())
            .map_err(|_| WriteError::PayloadTooLarge(tile.payload.len()))?;
        let digest = digest(&tile.payload);
        let (offset, len) = match self.dedup.get(&digest) {
            Some(&found) => found,
            None => {
                let offset = self.position;
                self.out.write_all(&tile.payload)?;
                self.position += u64::from(len);
                self.stored_bytes += u64::from(len);
                self.dedup.insert(digest, (offset, len));
                (offset, len)
            }
        };
        Ok(IndexEntry {
            offset,
            len,
            codec: Codec::ZstdIndices,
            fill: 0,
        })
    }

    /// Bytes of unique tile payload written so far.
    pub fn stored_bytes(&self) -> u64 {
        self.stored_bytes
    }

    /// Writes metadata, index and header, returning the writer.
    pub fn finish(mut self, meta: &PackMetadata) -> Result<W, WriteError> {
        let json = serde_json::to_vec(meta)?;
        let metadata_offset = self.position;
        self.out.write_all(&json)?;
        let index_offset = metadata_offset + json.len() as u64;
        for entry in &self.entries {
            self.out.write_all(&entry.to_bytes())?;
        }
        let header = Header {
            version: FORMAT_VERSION,
            metadata_offset,
            metadata_len: json.len() as u64,
            index_offset,
            index_len: self.entries.len() as u64 * crate::format::ENTRY_BYTES,
        };
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&header.to_bytes())?;
        self.out.flush()?;
        Ok(self.out)
    }
}
