//! The on-disk layout of a chart pack.
//!
//! ```text
//! [header: 64 bytes][tile payloads ...][metadata: JSON][index: 16-byte entries]
//! ```
//!
//! The header names the metadata and index ranges, so a reader needs one range request for the
//! header, one for metadata plus index, and one per tile. Index entries are grouped per chart and
//! level in row-major order; [`LevelMeta::first_entry`] locates a level's block. Identical tile
//! payloads are stored once and shared by several entries.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::projection::ChartProjection;

/// File magic.
pub const MAGIC: [u8; 8] = *b"MLCHART1";
/// Format revision this crate writes and reads.
pub const FORMAT_VERSION: u32 = 2;
/// Size of the fixed header.
pub const HEADER_BYTES: u64 = 64;
/// Size of one index entry.
pub const ENTRY_BYTES: u64 = 16;

/// A pack could not be parsed.
#[derive(Debug, Error)]
pub enum FormatError {
    /// The magic bytes are wrong.
    #[error("not a chart pack (bad magic)")]
    BadMagic,
    /// The pack was written by an incompatible format revision.
    #[error("unsupported chart pack format version {0}")]
    Version(u32),
    /// A section is shorter than its declared length.
    #[error("truncated {0}")]
    Truncated(&'static str),
    /// The metadata JSON is malformed.
    #[error("invalid chart pack metadata")]
    Metadata(#[source] serde_json::Error),
    /// A tile payload could not be decoded.
    #[error("cannot decode tile {chart}/{level}/{col}/{row}: {reason}")]
    Tile {
        /// Chart index.
        chart: usize,
        /// Pyramid level.
        level: usize,
        /// Tile column.
        col: u32,
        /// Tile row.
        row: u32,
        /// Why.
        reason: String,
    },
}

/// The fixed-size header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Format revision.
    pub version: u32,
    /// Absolute offset of the metadata JSON.
    pub metadata_offset: u64,
    /// Length of the metadata JSON.
    pub metadata_len: u64,
    /// Absolute offset of the index table.
    pub index_offset: u64,
    /// Length of the index table.
    pub index_len: u64,
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

impl Header {
    /// Parses the first [`HEADER_BYTES`] of a pack.
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        if bytes.get(..8) != Some(&MAGIC[..]) {
            return Err(FormatError::BadMagic);
        }
        let field = |at| read_u64(bytes, at).ok_or(FormatError::Truncated("header"));
        let version = read_u32(bytes, 8).ok_or(FormatError::Truncated("header"))?;
        if version != FORMAT_VERSION {
            return Err(FormatError::Version(version));
        }
        Ok(Self {
            version,
            metadata_offset: field(16)?,
            metadata_len: field(24)?,
            index_offset: field(32)?,
            index_len: field(40)?,
        })
    }

    /// Serialises the header into its fixed 64 bytes.
    pub fn to_bytes(&self) -> [u8; HEADER_BYTES as usize] {
        let mut out = [0u8; HEADER_BYTES as usize];
        let fields: [(usize, &[u8]); 6] = [
            (0, &MAGIC),
            (8, &self.version.to_le_bytes()),
            (16, &self.metadata_offset.to_le_bytes()),
            (24, &self.metadata_len.to_le_bytes()),
            (32, &self.index_offset.to_le_bytes()),
            (40, &self.index_len.to_le_bytes()),
        ];
        for (at, value) in fields {
            if let Some(slot) = out.get_mut(at..at + value.len()) {
                slot.copy_from_slice(value);
            }
        }
        out
    }

    /// The metadata and index are written back to back, so one range covers both.
    pub fn tail_range(&self) -> (u64, u64) {
        (self.metadata_offset, self.metadata_len + self.index_len)
    }
}

/// How one tile's payload is coded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    /// The tile lies wholly outside the chart's map area; there is no payload.
    Absent = 0,
    /// Every pixel is [`IndexEntry::fill`]; there is no payload.
    Fill = 1,
    /// A zstd frame of `tile_size²` palette indices in row-major order.
    ZstdIndices = 2,
}

impl Codec {
    fn from_byte(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Absent),
            1 => Some(Self::Fill),
            2 => Some(Self::ZstdIndices),
            _ => None,
        }
    }
}

/// Where one tile lives and how it is coded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    /// Absolute offset of the payload.
    pub offset: u64,
    /// Payload length in bytes.
    pub len: u32,
    /// Payload codec.
    pub codec: Codec,
    /// The palette index of a [`Codec::Fill`] tile.
    pub fill: u8,
}

impl IndexEntry {
    /// An entry with no payload.
    pub const ABSENT: Self = Self {
        offset: 0,
        len: 0,
        codec: Codec::Absent,
        fill: 0,
    };

    /// Parses entry `i` of an index table.
    pub fn parse(table: &[u8], i: u64) -> Result<Self, FormatError> {
        let at = usize::try_from(i * ENTRY_BYTES).map_err(|_| FormatError::Truncated("index"))?;
        let bytes = table
            .get(at..at + ENTRY_BYTES as usize)
            .ok_or(FormatError::Truncated("index"))?;
        let offset = read_u64(bytes, 0).ok_or(FormatError::Truncated("index"))?;
        let len = read_u32(bytes, 8).ok_or(FormatError::Truncated("index"))?;
        let codec = bytes
            .get(12)
            .copied()
            .and_then(Codec::from_byte)
            .ok_or(FormatError::Truncated("index codec"))?;
        let fill = bytes.get(13).copied().unwrap_or(0);
        Ok(Self {
            offset,
            len,
            codec,
            fill,
        })
    }

    /// Serialises the entry into its 16 bytes.
    pub fn to_bytes(&self) -> [u8; ENTRY_BYTES as usize] {
        let mut out = [0u8; ENTRY_BYTES as usize];
        out[..8].copy_from_slice(&self.offset.to_le_bytes());
        out[8..12].copy_from_slice(&self.len.to_le_bytes());
        out[12] = self.codec as u8;
        out[13] = self.fill;
        out
    }
}

/// One level of a chart's tile pyramid; level `k` is the full grid reduced by `2^k`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LevelMeta {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Tile columns.
    pub cols: u32,
    /// Tile rows.
    pub rows: u32,
    /// Index of this level's first entry in the index table.
    pub first_entry: u64,
}

/// What a stored sample means.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Samples {
    /// Indices into a colour table (paper charts).
    Palette {
        /// RGBA colour per index.
        colours: Vec<[u8; 4]>,
    },
    /// Grey levels 0..=255 (planetary image mosaics, shaded relief).
    Gray8,
}

impl Samples {
    /// Opaque RGBA colour of every sample value.
    pub fn colours(&self) -> [[u8; 4]; 256] {
        match self {
            Self::Palette { colours } => {
                let mut table = [[0, 0, 0, 255]; 256];
                for (slot, colour) in table.iter_mut().zip(colours) {
                    *slot = *colour;
                }
                table
            }
            Self::Gray8 => std::array::from_fn(|i| {
                let v = u8::try_from(i).unwrap_or(u8::MAX);
                [v, v, v, 255]
            }),
        }
    }
}

/// The body a pack maps. Every chart's ellipsoid must belong to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Body {
    /// Body name, for example `"Earth"`, `"Moon"` or `"Mars"`.
    pub name: String,
    /// NAIF/IAU body identifier: 399 Earth, 301 Moon, 499 Mars.
    pub naif_id: u32,
    /// Mean radius in metres, which renderers compare with their globe's.
    pub mean_radius_m: f64,
}

impl Body {
    /// Earth (IUGG mean radius).
    pub fn earth() -> Self {
        Self {
            name: "Earth".into(),
            naif_id: 399,
            mean_radius_m: 6_371_008.8,
        }
    }

    /// The Moon (IAU 2015).
    pub fn moon() -> Self {
        Self {
            name: "Moon".into(),
            naif_id: 301,
            mean_radius_m: 1_737_400.0,
        }
    }

    /// Mars (IAU 2015).
    pub fn mars() -> Self {
        Self {
            name: "Mars".into(),
            naif_id: 499,
            mean_radius_m: 3_396_190.0,
        }
    }

    /// Whether `ellipsoid` plausibly belongs to this body (axes within 1 % of its mean radius).
    pub fn admits(&self, ellipsoid: &crate::projection::Ellipsoid) -> bool {
        let close = |axis: f64| (axis / self.mean_radius_m - 1.0).abs() < 0.01;
        close(ellipsoid.semi_major_m) && close(ellipsoid.semi_minor_m)
    }
}

/// One chart sheet: its grid, projection, samples and pyramid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChartMeta {
    /// Stable identifier, for example `"new-york"`.
    pub id: String,
    /// Published name, for example `"New York"`.
    pub name: String,
    /// The projection the grid is defined in.
    pub projection: ChartProjection,
    /// Projected coordinates of the outer corner of pixel (0, 0), metres.
    pub origin_m: [f64; 2],
    /// Pixel size along x and y in metres; y is negative for north-up grids.
    pub pixel_size_m: [f64; 2],
    /// Edge length of a square tile in pixels.
    pub tile_size: u32,
    /// What sample values mean.
    pub samples: Samples,
    /// The sample value marking pixels outside the map area, if the sheet has any.
    pub transparent_index: Option<u8>,
    /// `[west, south, east, north]` of the map area in degrees; east may exceed 180.
    pub bounds_deg: [f64; 4],
    /// Levels from full resolution down.
    pub levels: Vec<LevelMeta>,
}

impl ChartMeta {
    /// RGBA colour of every sample value, with the transparent value cleared.
    pub fn colours(&self) -> [[u8; 4]; 256] {
        let mut table = self.samples.colours();
        if let Some(slot) = self
            .transparent_index
            .and_then(|i| table.get_mut(usize::from(i)))
        {
            *slot = [0, 0, 0, 0];
        }
        table
    }

    /// Value that fills pixels a tile has beyond the sheet's edge.
    pub fn padding(&self) -> u8 {
        self.transparent_index.unwrap_or(0)
    }
}

/// Everything in a pack except tile payloads and the index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackMetadata {
    /// Human-readable title.
    pub title: String,
    /// Attribution string for map credits.
    pub attribution: String,
    /// The body every chart maps.
    pub body: Body,
    /// Free-form provenance: product, edition dates, upstream digests.
    pub provenance: serde_json::Value,
    /// Union of all charts' bounds, `[west, south, east, north]`.
    pub bounds_deg: [f64; 4],
    /// Lowest Web Mercator zoom worth rendering.
    pub min_zoom: u8,
    /// Zoom at which the finest chart reaches its native resolution.
    pub max_zoom: u8,
    /// The charts, in drawing order (later charts draw over earlier ones).
    pub charts: Vec<ChartMeta>,
}

impl PackMetadata {
    /// Parses the metadata JSON.
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        serde_json::from_slice(bytes).map_err(FormatError::Metadata)
    }
}

/// Key of one stored tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    /// Chart index into [`PackMetadata::charts`].
    pub chart: u32,
    /// Pyramid level.
    pub level: u8,
    /// Tile column.
    pub col: u32,
    /// Tile row.
    pub row: u32,
}

impl TileKey {
    /// Index-table position of this tile, if it exists.
    pub fn entry_index(&self, meta: &PackMetadata) -> Option<u64> {
        let chart = meta.charts.get(self.chart as usize)?;
        let level = chart.levels.get(usize::from(self.level))?;
        if self.col >= level.cols || self.row >= level.rows {
            return None;
        }
        Some(level.first_entry + u64::from(self.row) * u64::from(level.cols) + u64::from(self.col))
    }
}
