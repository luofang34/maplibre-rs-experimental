//! Reading palette GeoTIFF chart sheets: indices, colour table and georeferencing.

use std::io::Cursor;

use anyhow::{bail, Context, Result};
use maplibre_chartpack::{
    projection::{ChartProjection, Ellipsoid, LambertConformalConic, PolarStereographic},
    pyramid::Plane,
};
use tiff::{
    decoder::{Decoder, Limits},
    tags::Tag,
};

/// One chart sheet as published.
pub struct SourceChart {
    /// Index plane.
    pub plane: Plane,
    /// RGBA palette, 256 entries.
    pub palette: Vec<[u8; 4]>,
    /// Grid projection.
    pub projection: ChartProjection,
    /// Projected outer corner of pixel (0, 0).
    pub origin_m: [f64; 2],
    /// Pixel size; y negative for north-up.
    pub pixel_size_m: [f64; 2],
}

/// GeoKey values by key id.
struct GeoKeys {
    shorts: Vec<(u16, u16)>,
    doubles: Vec<(u16, f64)>,
}

impl GeoKeys {
    fn parse(directory: &[u16], params: &[f64]) -> Result<Self> {
        let count = usize::from(*directory.get(3).context("short GeoKeyDirectory")?);
        let (mut shorts, mut doubles) = (Vec::new(), Vec::new());
        for k in 0..count {
            let entry = directory
                .get(4 + 4 * k..8 + 4 * k)
                .context("truncated GeoKeyDirectory")?;
            let &[id, location, _count, value] = entry else {
                continue;
            };
            match location {
                0 => shorts.push((id, value)),
                34736 => {
                    if let Some(v) = params.get(usize::from(value)) {
                        doubles.push((id, *v));
                    }
                }
                _ => {}
            }
        }
        Ok(Self { shorts, doubles })
    }

    fn short(&self, id: u16) -> Option<u16> {
        self.shorts.iter().find(|(k, _)| *k == id).map(|(_, v)| *v)
    }

    fn double(&self, id: u16) -> Option<f64> {
        self.doubles.iter().find(|(k, _)| *k == id).map(|(_, v)| *v)
    }

    fn need(&self, id: u16, name: &str) -> Result<f64> {
        self.double(id)
            .with_context(|| format!("GeoKey {name} ({id}) missing"))
    }
}

const PHOTOMETRIC_PALETTE: u32 = 3;
const CT_LAMBERT_2SP: u16 = 8;
const CT_POLAR_STEREOGRAPHIC: u16 = 15;

fn projection(keys: &GeoKeys) -> Result<ChartProjection> {
    let ellipsoid = Ellipsoid {
        semi_major_m: keys.double(2057).unwrap_or(Ellipsoid::GRS80.semi_major_m),
        inverse_flattening: keys
            .double(2059)
            .unwrap_or(Ellipsoid::GRS80.inverse_flattening),
    };
    let either = |a: u16, b: u16| keys.double(a).or_else(|| keys.double(b)).unwrap_or(0.0);
    match keys.short(3075) {
        Some(CT_LAMBERT_2SP) => Ok(ChartProjection::LambertConformalConic2Sp(
            LambertConformalConic {
                lat0_deg: keys.need(3085, "ProjFalseOriginLat")?,
                lon0_deg: keys.need(3084, "ProjFalseOriginLong")?,
                lat1_deg: keys.need(3078, "ProjStdParallel1")?,
                lat2_deg: keys.need(3079, "ProjStdParallel2")?,
                false_easting_m: either(3086, 3082),
                false_northing_m: either(3087, 3083),
                ellipsoid,
            },
        )),
        Some(CT_POLAR_STEREOGRAPHIC) => {
            Ok(ChartProjection::PolarStereographic(PolarStereographic {
                lat_ts_deg: keys
                    .double(3081)
                    .or_else(|| keys.double(3078))
                    .context("polar stereographic latitude of true scale missing")?,
                lon0_deg: keys
                    .double(3095)
                    .or_else(|| keys.double(3080))
                    .unwrap_or(0.0),
                false_easting_m: either(3082, 3086),
                false_northing_m: either(3083, 3087),
                ellipsoid,
            }))
        }
        other => bail!("unsupported coordinate transformation {other:?}"),
    }
}

/// Decodes a palette GeoTIFF.
pub fn read(bytes: Vec<u8>) -> Result<SourceChart> {
    let mut decoder = Decoder::new(Cursor::new(bytes.as_slice()))?.with_limits(Limits::unlimited());
    let photometric = decoder.get_tag_u32(Tag::PhotometricInterpretation)?;
    let bits = decoder.get_tag_u32_vec(Tag::BitsPerSample)?;
    if photometric != PHOTOMETRIC_PALETTE || bits != [8] {
        bail!("chart is not an 8-bit palette image (photometric {photometric}, bits {bits:?})");
    }
    let (width, height) = decoder.dimensions()?;
    let colour_map = decoder.get_tag_u16_vec(Tag::ColorMap)?;
    let entries = colour_map.len() / 3;
    let palette = (0..256)
        .map(|i| {
            let channel = |c: usize| {
                colour_map
                    .get(c * entries + i)
                    .map_or(0, |v| (v >> 8) as u8)
            };
            [channel(0), channel(1), channel(2), 255]
        })
        .collect();
    let scale = decoder.get_tag_f64_vec(Tag::ModelPixelScaleTag)?;
    let tie = decoder.get_tag_f64_vec(Tag::ModelTiepointTag)?;
    let directory = decoder.get_tag_u16_vec(Tag::GeoKeyDirectoryTag)?;
    let params = decoder
        .get_tag_f64_vec(Tag::GeoDoubleParamsTag)
        .unwrap_or_default();
    let keys = GeoKeys::parse(&directory, &params)?;
    let (Some(&sx), Some(&sy), Some(&[i, j, _, x, y, _])) = (
        scale.first(),
        scale.get(1),
        tie.get(..6).and_then(|t| <&[f64; 6]>::try_from(t).ok()),
    ) else {
        bail!("missing tiepoint or pixel scale");
    };
    if keys.short(1025) == Some(2) {
        bail!("RasterPixelIsPoint georeferencing is not supported");
    }
    let indices = read_strips(&mut decoder, &bytes, width, height)?;
    Ok(SourceChart {
        plane: Plane {
            width,
            height,
            indices,
        },
        palette,
        projection: projection(&keys)?,
        origin_m: [x - i * sx, y + j * sy],
        pixel_size_m: [sx, -sy],
    })
}

const COMPRESSION_NONE: u16 = 1;
const COMPRESSION_LZW: u16 = 5;

/// Reads 8-bit palette strips directly: `tiff` exposes the tags but not palette pixel decoding.
fn read_strips(
    decoder: &mut Decoder<Cursor<&[u8]>>,
    file: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    let compression = decoder.get_tag_u32(Tag::Compression).unwrap_or(1);
    let predictor = decoder.get_tag_u32(Tag::Predictor).unwrap_or(1);
    if predictor != 1 {
        bail!("TIFF predictor {predictor} is not supported for palette charts");
    }
    if decoder.find_tag(Tag::TileWidth)?.is_some() {
        bail!("tiled palette TIFFs are not supported");
    }
    let offsets = decoder.get_tag_u64_vec(Tag::StripOffsets)?;
    let counts = decoder.get_tag_u64_vec(Tag::StripByteCounts)?;
    let total = width as usize * height as usize;
    let rows_per_strip = decoder.get_tag_u32(Tag::RowsPerStrip).unwrap_or(height);
    let strip_bytes = width as usize * rows_per_strip as usize;
    let mut out = Vec::with_capacity(total);
    for (&offset, &count) in offsets.iter().zip(&counts) {
        let start = usize::try_from(offset)?;
        let strip = file
            .get(start..start + usize::try_from(count)?)
            .context("strip outside the file")?;
        match u16::try_from(compression)? {
            COMPRESSION_NONE => out.extend_from_slice(strip),
            COMPRESSION_LZW => decode_lzw_strip(strip, strip_bytes, &mut out)?,
            other => bail!("TIFF compression {other} is not supported"),
        }
    }
    if out.len() < total {
        bail!("strips hold {} pixels, image has {total}", out.len());
    }
    out.truncate(total);
    Ok(out)
}

/// Decodes one LZW strip into `out`, stopping at its end-of-information code like libtiff, so
/// padding after it is ignored.
fn decode_lzw_strip(strip: &[u8], expected: usize, out: &mut Vec<u8>) -> Result<()> {
    let mut lzw = weezl::decode::Decoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8);
    let start = out.len();
    out.resize(start + expected, 0);
    let (mut read, mut written) = (0, start);
    while let (Some(input), Some(output)) = (strip.get(read..), out.get_mut(written..)) {
        let result = lzw.decode_bytes(input, output);
        read += result.consumed_in;
        written += result.consumed_out;
        match result.status {
            Ok(weezl::LzwStatus::Done) => break,
            Ok(weezl::LzwStatus::NoProgress) => break,
            Ok(weezl::LzwStatus::Ok) => {
                if written >= out.len() {
                    break;
                }
            }
            Err(e) => bail!("corrupt LZW strip after {written} bytes: {e}"),
        }
    }
    out.truncate(written);
    Ok(())
}
