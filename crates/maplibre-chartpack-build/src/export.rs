//! `chartpack-export`: renders a chart pack into a Web Mercator raster PMTiles archive that any
//! MapLibre (GL JS, Native, maplibre-rs) or GIS client reads as an ordinary raster source.
//!
//! ```text
//! chartpack-export --pack p.chartpack --out p.pmtiles --zooms 0-12
//!     [--bbox west,south,east,north] [--format webp|png] [--tile-size 512]
//! ```
//!
//! Web Mercator cannot show latitudes beyond about ±85.05°; polar sheets reach MapLibre clients
//! only up to there, while the chart pack itself keeps them whole.

use std::{fs::File, io::BufReader, path::PathBuf};

use maplibre_chartpack::{
    format::PackMetadata,
    math::Portable,
    reader::{PackReader, ReadError},
    resample::{plan, render, DecodedTiles, OutputTile},
};
use pmtiles::{Compression, PmTilesWriter, TileCoord, TileType};
use tracing::info;

const MERCATOR_LIMIT: f64 = 85.051_128_779_806_59;

/// Why an export step failed.
#[derive(Debug, thiserror::Error)]
enum ExportError {
    /// The command line is incomplete or malformed.
    #[error("{0}")]
    Usage(String),
    /// An option value does not parse as the number it should be.
    #[error("{flag} takes numbers, got {value:?}")]
    Number {
        /// The option.
        flag: &'static str,
        /// The text given.
        value: String,
        /// Why it does not parse.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// A stored tile of the pack cannot be read.
    #[error("reading the pack's tiles for output tile {z}/{x}/{y}")]
    Pack {
        /// Output tile zoom.
        z: u8,
        /// Output tile column.
        x: u32,
        /// Output tile row.
        y: u32,
        /// The reader failure.
        #[source]
        source: ReadError,
    },
    /// An output tile cannot be encoded as WebP.
    #[error("encoding a WebP tile")]
    Webp(#[source] image_webp::EncodingError),
    /// An output tile cannot be encoded as PNG.
    #[error("encoding a PNG tile")]
    Png(#[source] png::EncodingError),
}

fn usage(message: impl Into<String>) -> ExportError {
    ExportError::Usage(message.into())
}

/// Parses `value` of `flag` as a number.
fn number<T>(flag: &'static str, value: &str) -> Result<T, ExportError>
where
    T: std::str::FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    value.parse().map_err(|e: T::Err| ExportError::Number {
        flag,
        value: value.to_owned(),
        source: Box::new(e),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Webp,
    Png,
}

struct Options {
    pack: PathBuf,
    out: PathBuf,
    zooms: (u8, u8),
    bbox: Option<[f64; 4]>,
    format: Format,
    tile_size: u32,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, ExportError> {
    let (mut pack, mut out, mut zooms, mut bbox) = (None, None, None, None);
    let (mut format, mut tile_size) = (Format::Webp, 512);
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| usage(format!("{flag} needs a value")))
        };
        match flag.as_str() {
            "--pack" => pack = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--zooms" => {
                let text = value()?;
                let (a, b) = text
                    .split_once('-')
                    .ok_or_else(|| usage("--zooms takes MIN-MAX"))?;
                zooms = Some((number("--zooms", a)?, number("--zooms", b)?));
            }
            "--bbox" => {
                let v: Vec<f64> = value()?
                    .split(',')
                    .map(|n| number("--bbox", n))
                    .collect::<Result<_, _>>()?;
                bbox =
                    Some(<[f64; 4]>::try_from(v).map_err(|_| usage("--bbox needs four numbers"))?);
            }
            "--format" => {
                format = match value()?.as_str() {
                    "webp" => Format::Webp,
                    "png" => Format::Png,
                    other => return Err(usage(format!("unknown format {other}"))),
                }
            }
            "--tile-size" => tile_size = number("--tile-size", &value()?)?,
            other => return Err(usage(format!("unknown argument {other}"))),
        }
    }
    Ok(Options {
        pack: pack.ok_or_else(|| usage("--pack is required"))?,
        out: out.ok_or_else(|| usage("--out is required"))?,
        zooms: zooms.ok_or_else(|| usage("--zooms is required"))?,
        bbox,
        format,
        tile_size,
    })
}

fn encode(rgba: &[u8], size: u32, format: Format) -> Result<Vec<u8>, ExportError> {
    let mut out = Vec::new();
    match format {
        Format::Webp => image_webp::WebPEncoder::new(&mut out)
            .encode(rgba, size, size, image_webp::ColorType::Rgba8)
            .map_err(ExportError::Webp)?,
        Format::Png => {
            let mut encoder = png::Encoder::new(&mut out, size, size);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_compression(png::Compression::High);
            encoder
                .write_header()
                .map_err(ExportError::Png)?
                .write_image_data(rgba)
                .map_err(ExportError::Png)?;
        }
    }
    Ok(out)
}

/// Inclusive tile range of `bbox` at zoom `z`.
fn tile_range(bbox: [f64; 4], z: u8) -> [u32; 4] {
    let n = f64::from(1u32 << z);
    let max = (1u32 << z) - 1;
    let x = |lon: f64| (((lon + 180.0) / 360.0 * n).floor().max(0.0) as u32).min(max);
    let y = |lat: f64| {
        let lat = lat.clamp(-MERCATOR_LIMIT, MERCATOR_LIMIT).to_radians();
        (((1.0 - lat.ptan().pasinh() / std::f64::consts::PI) / 2.0 * n)
            .floor()
            .max(0.0) as u32)
            .min(max)
    };
    [x(bbox[0]), y(bbox[3]), x(bbox[2]), y(bbox[1])]
}

/// Renders one output tile, decoding the stored tiles it needs (and keeping them for neighbours).
fn render_one(
    reader: &mut PackReader<BufReader<File>>,
    cache: &mut DecodedTiles,
    tile: OutputTile,
) -> Result<Option<Vec<u8>>, ExportError> {
    let meta = reader.metadata().clone();
    let plans = plan(&meta, &tile);
    for p in &plans {
        for key in p.tiles() {
            if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(key) {
                slot.insert(reader.tile(key).map_err(|source| ExportError::Pack {
                    z: tile.z,
                    x: tile.x,
                    y: tile.y,
                    source,
                })?);
            }
        }
    }
    Ok(render(&meta, &tile, &plans, cache))
}

fn metadata_json(meta: &PackMetadata, options: &Options) -> String {
    serde_json::json!({
        "name": meta.title,
        "attribution": meta.attribution,
        "type": "overlay",
        "format": if options.format == Format::Webp { "webp" } else { "png" },
        "tileSize": options.tile_size,
        "chartpack": {
            "body": meta.body,
            "note": "Rendered from a chart pack; Web Mercator stops at ±85.05° latitude.",
        },
    })
    .to_string()
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    let options = parse(std::env::args().skip(1))?;
    let mut reader = PackReader::open(BufReader::new(File::open(&options.pack)?))?;
    let meta = reader.metadata().clone();
    let bbox = options.bbox.unwrap_or(meta.bounds_deg);
    let mut tiles = Vec::new();
    for z in options.zooms.0..=options.zooms.1 {
        let mut cache = DecodedTiles::new();
        let [x0, y0, x1, y1] = tile_range(bbox, z);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let tile = OutputTile {
                    z,
                    x,
                    y,
                    size: options.tile_size,
                };
                if let Some(rgba) = render_one(&mut reader, &mut cache, tile)? {
                    tiles.push((
                        TileCoord::new(z, x, y)?,
                        encode(&rgba, options.tile_size, options.format)?,
                    ));
                }
            }
            if cache.len() > 512 {
                cache.clear();
            }
        }
        info!(z, tiles = tiles.len(), "zoom rendered");
    }
    tiles.sort_by_key(|(coord, _)| pmtiles::TileId::from(*coord).value());
    let tile_type = if options.format == Format::Webp {
        TileType::Webp
    } else {
        TileType::Png
    };
    let [w, s, e, n] = bbox;
    let mut writer = PmTilesWriter::new(tile_type)
        .internal_compression(Compression::Gzip)
        .tile_compression(Compression::None)
        .min_zoom(options.zooms.0)
        .max_zoom(options.zooms.1)
        .bounds(
            w.max(-180.0),
            s.max(-MERCATOR_LIMIT),
            e.min(180.0),
            n.min(MERCATOR_LIMIT),
        )
        .center(
            ((w + e) / 2.0).clamp(-180.0, 180.0),
            ((s + n) / 2.0).clamp(-85.0, 85.0),
        )
        .center_zoom(options.zooms.0)
        .metadata(&metadata_json(&meta, &options))
        .create(File::create(&options.out)?)?;
    let count = tiles.len();
    for (coord, data) in tiles {
        writer.add_tile(coord, &data)?;
    }
    writer.finalize()?;
    info!(count, path = %options.out.display(), "PMTiles written");
    Ok(())
}
