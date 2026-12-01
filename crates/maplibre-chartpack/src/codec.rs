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
    /// An empty tile in a chart that has no transparent value.
    #[error("tile marked absent in a chart without a transparent value")]
    AbsentWithoutTransparent,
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
#[cfg(all(feature = "encode", not(target_arch = "wasm32")))]
pub fn encode_tile(indices: &[u8], transparent: Option<u8>) -> Result<EncodedTile, CodecError> {
    let first = indices.first().copied().unwrap_or(0);
    if indices.iter().all(|&v| v == first) {
        let codec = if Some(first) == transparent {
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
    transparent: Option<u8>,
    out: &mut [u8],
) -> Result<(), CodecError> {
    match entry.codec {
        Codec::Absent => out.fill(transparent.ok_or(CodecError::AbsentWithoutTransparent)?),
        Codec::Fill => out.fill(entry.fill),
        Codec::ZstdIndices => {
            let got = zstd_decompress(payload, out)?;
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

#[cfg(not(target_arch = "wasm32"))]
fn zstd_decompress(payload: &[u8], out: &mut [u8]) -> Result<usize, CodecError> {
    zstd::bulk::decompress_to_buffer(payload, out).map_err(CodecError::Zstd)
}

#[cfg(target_arch = "wasm32")]
fn zstd_decompress(payload: &[u8], out: &mut [u8]) -> Result<usize, CodecError> {
    use ruzstd::io::Read;
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(payload)
        .map_err(|e| CodecError::Zstd(std::io::Error::other(e.to_string())))?;
    let mut filled = 0;
    while filled < out.len() {
        let Some(rest) = out.get_mut(filled..) else {
            break;
        };
        match decoder
            .read(rest)
            .map_err(|e| CodecError::Zstd(std::io::Error::other(e.to_string())))?
        {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// Expands palette indices to RGBA8 through a 256-entry lookup.
pub fn expand_rgba(indices: &[u8], palette: &[[u8; 4]; 256], out: &mut [u8]) {
    for (pixel, &index) in out.as_chunks_mut::<4>().0.iter_mut().zip(indices) {
        if let Some(colour) = palette.get(usize::from(index)) {
            *pixel = *colour;
        }
    }
}
