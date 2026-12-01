//! Building a chart's tile pyramid from its full-resolution index plane.
//!
//! Level 0 is the published raster, stored exactly. Each further level halves the grid by
//! averaging 2×2 blocks in RGB and mapping the result back to the nearest palette colour, so
//! overview levels stay in the chart's palette and decode exactly like level 0. A reduced pixel
//! is transparent when at least half of its block is.

use std::io::{Seek, Write};

use crate::{
    codec::{encode_tile, CodecError, EncodedTile},
    format::LevelMeta,
    writer::{PackWriter, WriteError},
};

/// An index plane: width, height and row-major indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Row-major palette indices.
    pub indices: Vec<u8>,
}

/// Nearest-palette-colour lookup over a 32×32×32 RGB lattice.
struct Quantiser {
    table: Vec<u8>,
}

impl Quantiser {
    fn new(palette: &[[u8; 4]], transparent: u8) -> Self {
        let candidates: Vec<(u8, [i32; 3])> = palette
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != usize::from(transparent))
            .filter_map(|(i, c)| {
                Some((
                    u8::try_from(i).ok()?,
                    [c[0].into(), c[1].into(), c[2].into()],
                ))
            })
            .collect();
        let mut table = Vec::with_capacity(32 * 32 * 32);
        for r in 0..32i32 {
            for g in 0..32i32 {
                for b in 0..32i32 {
                    let p = [r * 8 + 4, g * 8 + 4, b * 8 + 4];
                    let best = candidates
                        .iter()
                        .min_by_key(|(_, c)| {
                            (0..3).fold(0, |acc, k| {
                                let d =
                                    p.get(k).copied().unwrap_or(0) - c.get(k).copied().unwrap_or(0);
                                acc + d * d
                            })
                        })
                        .map_or(transparent, |(i, _)| *i);
                    table.push(best);
                }
            }
        }
        Self { table }
    }

    fn nearest(&self, rgb: [u32; 3]) -> u8 {
        let at = ((rgb[0] >> 3) << 10 | (rgb[1] >> 3) << 5 | (rgb[2] >> 3)) as usize;
        self.table.get(at).copied().unwrap_or(0)
    }
}

/// Halves `plane`, keeping it in `palette`.
pub fn reduce(plane: &Plane, palette: &[[u8; 4]], transparent: u8) -> Plane {
    let quantiser = Quantiser::new(palette, transparent);
    let width = plane.width.div_ceil(2);
    let height = plane.height.div_ceil(2);
    let (sw, sh) = (plane.width as usize, plane.height as usize);
    let mut indices = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let (mut sum, mut opaque, mut total) = ([0u32; 3], 0u32, 0u32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (sx, sy) = (2 * x + dx, 2 * y + dy);
                if sx >= sw || sy >= sh {
                    continue;
                }
                total += 1;
                let index = plane
                    .indices
                    .get(sy * sw + sx)
                    .copied()
                    .unwrap_or(transparent);
                if index == transparent {
                    continue;
                }
                if let Some(c) = palette.get(usize::from(index)) {
                    opaque += 1;
                    for (s, v) in sum.iter_mut().zip(c) {
                        *s += u32::from(*v);
                    }
                }
            }
            indices.push(if opaque * 2 < total || opaque == 0 {
                transparent
            } else {
                quantiser.nearest(sum.map(|s| (s + opaque / 2) / opaque))
            });
        }
    }
    Plane {
        width,
        height,
        indices,
    }
}

/// Cuts `plane` into `tile_size²` tiles in row-major order, padding edges with `transparent`.
pub fn cut_tiles(plane: &Plane, tile_size: u32, transparent: u8) -> Vec<Vec<u8>> {
    let t = tile_size as usize;
    let (w, h) = (plane.width as usize, plane.height as usize);
    let (cols, rows) = (w.div_ceil(t), h.div_ceil(t));
    let mut tiles = Vec::with_capacity(cols * rows);
    for row in 0..rows {
        for col in 0..cols {
            let mut tile = vec![transparent; t * t];
            for y in 0..t.min(h.saturating_sub(row * t)) {
                let x_len = t.min(w - col * t);
                let src = (row * t + y) * w + col * t;
                if let (Some(dst), Some(line)) = (
                    tile.get_mut(y * t..y * t + x_len),
                    plane.indices.get(src..src + x_len),
                ) {
                    dst.copy_from_slice(line);
                }
            }
            tiles.push(tile);
        }
    }
    tiles
}

/// Encoding a chart failed.
#[derive(Debug, thiserror::Error)]
pub enum PyramidError {
    /// A tile could not be encoded.
    #[error(transparent)]
    Codec(#[from] CodecError),
    /// The pack writer failed.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// A tile did not decode back to its input.
    #[error("tile failed its lossless round-trip check")]
    RoundTrip,
    /// An encoding thread panicked.
    #[error("tile encoding thread failed")]
    WorkerFailed,
}

/// Encodes tiles on `threads` threads, checking that each decodes back to its input.
pub fn encode_tiles(
    tiles: &[Vec<u8>],
    transparent: u8,
    threads: usize,
) -> Result<Vec<EncodedTile>, PyramidError> {
    let chunk = tiles.len().div_ceil(threads.max(1)).max(1);
    let results: Vec<Result<Vec<EncodedTile>, PyramidError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = tiles
            .chunks(chunk)
            .map(|part| scope.spawn(move || encode_and_verify(part, transparent)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(Err(PyramidError::WorkerFailed)))
            .collect()
    });
    let mut out = Vec::with_capacity(tiles.len());
    for part in results {
        out.extend(part?);
    }
    Ok(out)
}

fn encode_and_verify(tiles: &[Vec<u8>], transparent: u8) -> Result<Vec<EncodedTile>, PyramidError> {
    let mut check = Vec::new();
    tiles
        .iter()
        .map(|tile| {
            let encoded = encode_tile(tile, transparent)?;
            let entry = crate::format::IndexEntry {
                codec: encoded.codec,
                fill: encoded.fill,
                ..crate::format::IndexEntry::ABSENT
            };
            check.resize(tile.len(), 0);
            crate::codec::decode_tile(&entry, &encoded.payload, transparent, &mut check)?;
            if check != *tile {
                return Err(PyramidError::RoundTrip);
            }
            Ok(encoded)
        })
        .collect()
}

/// Encodes `plane` and its reductions down to a single tile, returning the levels.
pub fn write_chart<W: Write + Seek>(
    writer: &mut PackWriter<W>,
    chart: usize,
    plane: Plane,
    tile_size: u32,
    palette: &[[u8; 4]],
    transparent: u8,
) -> Result<Vec<LevelMeta>, PyramidError> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let mut levels = Vec::new();
    let mut current = plane;
    loop {
        let tiles = encode_tiles(
            &cut_tiles(&current, tile_size, transparent),
            transparent,
            threads,
        )?;
        let level = writer.add_level(
            chart,
            levels.len(),
            [current.width, current.height],
            tile_size,
            tiles,
        )?;
        levels.push(level);
        if current.width <= tile_size && current.height <= tile_size {
            return Ok(levels);
        }
        current = reduce(&current, palette, transparent);
    }
}
