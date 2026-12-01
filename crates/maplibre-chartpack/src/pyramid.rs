//! Building a chart's tile pyramid from its full-resolution index plane.
//!
//! Level 0 is the published raster, stored exactly. Each further level halves the grid by
//! averaging 2×2 blocks: grey levels directly, palette colours in RGB and then mapped back to the
//! nearest palette colour, so overview levels decode exactly like level 0. A reduced pixel is
//! transparent when at least half of its block is.

use std::io::{Seek, Write};

use crate::{
    codec::{encode_tile, CodecError, EncodedTile},
    format::{LevelMeta, Samples},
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
    fn new(palette: &[[u8; 4]], transparent: Option<u8>) -> Self {
        let candidates: Vec<(u8, [i32; 3])> = palette
            .iter()
            .enumerate()
            .filter(|&(i, _)| Some(i) != transparent.map(usize::from))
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
                        .map_or(0, |(i, _)| *i);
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

/// Halves `plane`, keeping its sample model.
pub fn reduce(plane: &Plane, samples: &Samples, transparent: Option<u8>) -> Plane {
    let colours = samples.colours();
    let quantiser =
        matches!(samples, Samples::Palette { .. }).then(|| Quantiser::new(&colours, transparent));
    let width = plane.width.div_ceil(2);
    let height = plane.height.div_ceil(2);
    let (sw, sh) = (plane.width as usize, plane.height as usize);
    let mut indices = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let (mut sum, mut opaque, mut total) = ([0u32; 3], 0u32, 0u32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (sx, sy) = (2 * x + dx, 2 * y + dy);
                let Some(&index) = (sx < sw && sy < sh)
                    .then(|| plane.indices.get(sy * sw + sx))
                    .flatten()
                else {
                    continue;
                };
                total += 1;
                if Some(index) == transparent {
                    continue;
                }
                if let Some(c) = colours.get(usize::from(index)) {
                    opaque += 1;
                    for (s, v) in sum.iter_mut().zip(c) {
                        *s += u32::from(*v);
                    }
                }
            }
            let mean = sum.map(|s| (s + opaque / 2) / opaque.max(1));
            indices.push(match (transparent, quantiser.as_ref()) {
                (Some(clear), _) if opaque * 2 < total || opaque == 0 => clear,
                (_, Some(quantiser)) => quantiser.nearest(mean),
                (clear, None) => {
                    let grey = u8::try_from(mean[0]).unwrap_or(u8::MAX);
                    match clear {
                        Some(c) if grey == c => c.checked_add(1).unwrap_or(c - 1),
                        _ => grey,
                    }
                }
            });
        }
    }
    Plane {
        width,
        height,
        indices,
    }
}

/// How tiles at the sheet's right and bottom edges are filled beyond the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Padding {
    /// With this value (the transparent value of sheets that have one).
    Value(u8),
    /// By repeating the sheet's edge pixels, so filtering at a seamless sheet's edge sees no
    /// foreign value.
    Replicate,
}

impl Padding {
    /// The padding a sheet with `transparent` uses.
    pub fn for_sheet(transparent: Option<u8>) -> Self {
        transparent.map_or(Self::Replicate, Self::Value)
    }
}

/// Cuts `plane` into `tile_size²` tiles in row-major order, filling beyond its edges by `padding`.
pub fn cut_tiles(plane: &Plane, tile_size: u32, padding: Padding) -> Vec<Vec<u8>> {
    let t = tile_size as usize;
    let (w, h) = (plane.width as usize, plane.height as usize);
    let (cols, rows) = (w.div_ceil(t), h.div_ceil(t));
    let mut tiles = Vec::with_capacity(cols * rows);
    for row in 0..rows {
        for col in 0..cols {
            let fill = match padding {
                Padding::Value(v) => v,
                Padding::Replicate => 0,
            };
            let mut tile = vec![fill; t * t];
            let rows_in = t.min(h.saturating_sub(row * t));
            let x_len = t.min(w - col * t);
            for y in 0..rows_in {
                let src = (row * t + y) * w + col * t;
                if let (Some(dst), Some(line)) = (
                    tile.get_mut(y * t..y * t + x_len),
                    plane.indices.get(src..src + x_len),
                ) {
                    dst.copy_from_slice(line);
                }
            }
            if padding == Padding::Replicate {
                replicate_edges(&mut tile, t, x_len, rows_in);
            }
            tiles.push(tile);
        }
    }
    tiles
}

/// Repeats the last real column rightwards and the last real row downwards.
fn replicate_edges(tile: &mut [u8], t: usize, x_len: usize, rows_in: usize) {
    if x_len == 0 || rows_in == 0 {
        return;
    }
    for line in tile.chunks_exact_mut(t).take(rows_in) {
        if let Some(&edge) = line.get(x_len - 1) {
            line.iter_mut().skip(x_len).for_each(|v| *v = edge);
        }
    }
    let last = (rows_in - 1) * t;
    let Some(source) = tile.get(last..last + t).map(<[u8]>::to_vec) else {
        return;
    };
    for line in tile.chunks_exact_mut(t).skip(rows_in) {
        line.copy_from_slice(&source);
    }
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
    transparent: Option<u8>,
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

fn encode_and_verify(
    tiles: &[Vec<u8>],
    transparent: Option<u8>,
) -> Result<Vec<EncodedTile>, PyramidError> {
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
    samples: &Samples,
    transparent: Option<u8>,
) -> Result<Vec<LevelMeta>, PyramidError> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let mut levels = Vec::new();
    let mut current = plane;
    loop {
        let tiles = encode_tiles(
            &cut_tiles(&current, tile_size, Padding::for_sheet(transparent)),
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
        current = reduce(&current, samples, transparent);
    }
}
