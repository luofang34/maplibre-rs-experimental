//! Tile payload coding: palette indices, losslessly compressed.
//!
//! Palette indices compress well with a general-purpose LZ coder and expand to RGBA through a
//! 256-entry lookup, which keeps decoding far cheaper than PNG, JPEG, WebP or JPEG XL on chart
//! imagery of the same size.

use crate::format::{Codec, IndexEntry};

/// zstd level used for tiles; encoding cost is paid once per publication.
pub const ZSTD_LEVEL: i32 = 19;

/// A tile could not be decoded.
#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    /// The zstd frame is corrupt.
    #[error("corrupt zstd tile payload")]
    Zstd(#[source] std::io::Error),
    /// The decoded size does not match the tile size.
    #[error("tile decoded to {got} bytes, expected {expected}")]
    Size {
        /// Bytes produced.
        got: usize,
        /// Bytes expected.
        expected: usize,
    },
}

/// One tile ready to store: its codec, fill value and payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedTile {
    /// Codec.
    pub codec: Codec,
    /// Fill index for [`Codec::Fill`].
    pub fill: u8,
    /// Payload bytes (empty unless [`Codec::ZstdIndices`]).
    pub payload: Vec<u8>,
}

/// Encodes a tile of `tile_size²` indices, picking the cheapest codec.
pub fn encode_tile(indices: &[u8], transparent: u8) -> Result<EncodedTile, CodecError> {
    let first = indices.first().copied().unwrap_or(transparent);
    if indices.iter().all(|&v| v == first) {
        let codec = if first == transparent {
            Codec::Absent
        } else {
            Codec::Fill
        };
        return Ok(EncodedTile {
            codec,
            fill: first,
            payload: Vec::new(),
        });
    }
    let payload = zstd::bulk::compress(indices, ZSTD_LEVEL).map_err(CodecError::Zstd)?;
    Ok(EncodedTile {
        codec: Codec::ZstdIndices,
        fill: 0,
        payload,
    })
}

/// Decodes a tile's indices into `out`, which must hold `tile_size²` bytes.
pub fn decode_tile(
    entry: &IndexEntry,
    payload: &[u8],
    transparent: u8,
    out: &mut [u8],
) -> Result<(), CodecError> {
    match entry.codec {
        Codec::Absent => out.fill(transparent),
        Codec::Fill => out.fill(entry.fill),
        Codec::ZstdIndices => {
            let got = zstd::bulk::decompress_to_buffer(payload, out).map_err(CodecError::Zstd)?;
            if got != out.len() {
                return Err(CodecError::Size {
                    got,
                    expected: out.len(),
                });
            }
        }
    }
    Ok(())
}

/// Expands palette indices to RGBA8 through a 256-entry lookup.
pub fn expand_rgba(indices: &[u8], palette: &[[u8; 4]; 256], out: &mut [u8]) {
    for (pixel, &index) in out.as_chunks_mut::<4>().0.iter_mut().zip(indices) {
        if let Some(colour) = palette.get(usize::from(index)) {
            *pixel = *colour;
        }
    }
}

/// A full 256-entry palette with the transparent index cleared to alpha 0.
pub fn lookup_table(palette: &[[u8; 4]], transparent: u8) -> [[u8; 4]; 256] {
    let mut table = [[0u8; 4]; 256];
    for (slot, colour) in table.iter_mut().zip(palette) {
        *slot = *colour;
    }
    if let Some(slot) = table.get_mut(usize::from(transparent)) {
        *slot = [0, 0, 0, 0];
    }
    table
}
