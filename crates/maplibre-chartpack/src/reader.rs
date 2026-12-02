//! Synchronous reading of chart packs from any seekable source.

use std::{
    io::{Read, Seek, SeekFrom},
    sync::Arc,
};

use crate::{
    codec::{decode_tile, CodecError},
    format::{FormatError, Header, IndexEntry, PackMetadata, TileKey, ENTRY_BYTES, HEADER_BYTES},
};

/// Reading failed.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The source failed.
    #[error("chart pack I/O failed")]
    Io(#[from] std::io::Error),
    /// The pack is malformed.
    #[error(transparent)]
    Format(#[from] FormatError),
    /// A tile is corrupt.
    #[error("tile {0:?} is corrupt")]
    Tile(TileKey, #[source] CodecError),
    /// The key names no stored tile.
    #[error("no tile {0:?} in the pack")]
    NoSuchTile(TileKey),
}

/// An open pack: header, metadata and index in memory, tiles read on demand.
pub struct PackReader<R: Read + Seek> {
    source: R,
    metadata: PackMetadata,
    index: Vec<u8>,
}

fn read_range<R: Read + Seek>(source: &mut R, offset: u64, len: u64) -> Result<Vec<u8>, ReadError> {
    source.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; usize::try_from(len).map_err(|_| FormatError::Truncated("range"))?];
    source.read_exact(&mut buf)?;
    Ok(buf)
}

impl<R: Read + Seek> PackReader<R> {
    /// Opens a pack, reading its header, metadata and index.
    pub fn open(mut source: R) -> Result<Self, ReadError> {
        let header = Header::parse(&read_range(&mut source, 0, HEADER_BYTES)?)?;
        let (offset, len) = header.tail_range();
        let tail = read_range(&mut source, offset, len)?;
        let split =
            usize::try_from(header.metadata_len).map_err(|_| FormatError::Truncated("metadata"))?;
        let (json, index) = tail
            .split_at_checked(split)
            .ok_or(FormatError::Truncated("metadata"))?;
        Ok(Self {
            source,
            metadata: PackMetadata::parse(json)?,
            index: index.to_vec(),
        })
    }

    /// Parsed metadata describing the charts and tile levels inside the pack.
    #[inline]
    pub fn metadata(&self) -> &PackMetadata {
        &self.metadata
    }

    /// Computes resampling plans covering `tile` from charts stored in this pack.
    pub fn plan(&self, tile: &crate::resample::OutputTile) -> Vec<crate::resample::ChartPlan> {
        crate::resample::plan(&self.metadata, tile)
    }

    /// Renders `tile` from decoded source tiles according to `plans`.
    pub fn render(
        &self,
        tile: &crate::resample::OutputTile,
        plans: &[crate::resample::ChartPlan],
        tiles: &crate::resample::DecodedTiles,
    ) -> Option<Vec<u8>> {
        crate::resample::render(&self.metadata, tile, plans, tiles)
    }

    /// Index entry of `key`.
    pub fn entry(&self, key: TileKey) -> Result<IndexEntry, ReadError> {
        let i = key
            .entry_index(&self.metadata)
            .ok_or(ReadError::NoSuchTile(key))?;
        if (i + 1) * ENTRY_BYTES > self.index.len() as u64 {
            return Err(ReadError::NoSuchTile(key));
        }
        Ok(IndexEntry::parse(&self.index, i)?)
    }

    /// Decoded palette indices of `key`, `tile_size²` bytes.
    pub fn tile(&mut self, key: TileKey) -> Result<Arc<[u8]>, ReadError> {
        let entry = self.entry(key)?;
        let chart = self
            .metadata
            .charts
            .get(key.chart as usize)
            .ok_or(ReadError::NoSuchTile(key))?;
        let side = chart.tile_size as usize;
        let transparent = chart.transparent_index;
        let payload = read_range(&mut self.source, entry.offset, u64::from(entry.len))?;
        let mut out = vec![0u8; side * side];
        decode_tile(&entry, &payload, transparent, &mut out)
            .map_err(|e| ReadError::Tile(key, e))?;
        Ok(out.into())
    }
}
