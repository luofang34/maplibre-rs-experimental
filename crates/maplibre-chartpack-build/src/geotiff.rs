//! Reading 8-bit palette or grey GeoTIFF sheets: samples, colour table and georeferencing.

use std::io::Cursor;

use maplibre_chartpack::{
    format::Samples,
    projection::{
        ChartProjection, Ellipsoid, Equirectangular, LambertConformalConic, PolarStereographic,
    },
    pyramid::Plane,
};
use tiff::{
    decoder::{Decoder, Limits},
    tags::Tag,
};

use crate::error::GeoTiffError;

type Result<T> = std::result::Result<T, GeoTiffError>;

fn malformed(reason: &str) -> GeoTiffError {
    GeoTiffError::Malformed(reason.to_owned())
}

/// One chart sheet as published.
pub struct SourceChart {
    /// Sample plane.
    pub plane: Plane,
    /// What the samples mean.
    pub samples: Samples,
    /// The GDAL nodata value, if the sheet declares one.
    pub nodata: Option<u8>,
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
        let count = usize::from(
            *directory
                .get(3)
                .ok_or_else(|| malformed("short GeoKeyDirectory"))?,
        );
        let (mut shorts, mut doubles) = (Vec::new(), Vec::new());
        for k in 0..count {
            let entry = directory
                .get(4 + 4 * k..8 + 4 * k)
                .ok_or_else(|| malformed("truncated GeoKeyDirectory"))?;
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
        self.double(id).ok_or_else(|| GeoTiffError::MissingGeoKey {
            name: name.to_owned(),
            id,
        })
    }
}

const PHOTOMETRIC_PALETTE: u32 = 3;
const CT_LAMBERT_2SP: u16 = 8;
const CT_POLAR_STEREOGRAPHIC: u16 = 15;
const CT_EQUIRECTANGULAR: u16 = 17;
const PHOTOMETRIC_MIN_IS_BLACK: u32 = 1;
/// GDAL's nodata tag, an ASCII number.
const TAG_GDAL_NODATA: u16 = 42113;

/// The ellipsoid the GeoKeys name; there is no default, so a sheet never silently lands on Earth.
fn ellipsoid(keys: &GeoKeys) -> Result<Ellipsoid> {
    let a = keys.need(2057, "GeogSemiMajorAxis")?;
    match (keys.double(2058), keys.double(2059)) {
        (Some(b), _) => Ok(Ellipsoid {
            semi_major_m: a,
            semi_minor_m: b,
        }),
        (None, Some(0.0)) => Ok(Ellipsoid::sphere(a)),
        (None, Some(inverse_f)) => Ok(Ellipsoid::from_inverse_flattening(a, inverse_f)),
        (None, None) => Err(malformed(
            "GeoKeys give a semi-major axis but neither semi-minor axis nor flattening",
        )),
    }
}

fn projection(keys: &GeoKeys) -> Result<ChartProjection> {
    let ellipsoid = ellipsoid(keys)?;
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
        Some(CT_EQUIRECTANGULAR) => Ok(ChartProjection::Equirectangular(Equirectangular {
            lat_ts_deg: keys.double(3078).unwrap_or(0.0),
            lat0_deg: keys
                .double(3089)
                .or_else(|| keys.double(3081))
                .unwrap_or(0.0),
            lon0_deg: keys
                .double(3088)
                .or_else(|| keys.double(3080))
                .unwrap_or(0.0),
            false_easting_m: either(3082, 3086),
            false_northing_m: either(3083, 3087),
            ellipsoid,
        })),
        Some(CT_POLAR_STEREOGRAPHIC) => {
            Ok(ChartProjection::PolarStereographic(PolarStereographic {
                lat_ts_deg: keys
                    .double(3081)
                    .or_else(|| keys.double(3078))
                    .ok_or_else(|| {
                        malformed("polar stereographic latitude of true scale missing")
                    })?,
                scale_factor: keys.double(3092).unwrap_or(1.0),
                lon0_deg: keys
                    .double(3095)
                    .or_else(|| keys.double(3080))
                    .unwrap_or(0.0),
                false_easting_m: either(3082, 3086),
                false_northing_m: either(3083, 3087),
                ellipsoid,
            }))
        }
        other => Err(GeoTiffError::Unsupported(format!(
            "unsupported coordinate transformation {other:?}"
        ))),
    }
}

/// The sample model of the sheet: its colour table, or grey levels.
fn samples(decoder: &mut Decoder<Cursor<&[u8]>>) -> Result<Samples> {
    let photometric = decoder.get_tag_u32(Tag::PhotometricInterpretation)?;
    let bits = decoder.get_tag_u32_vec(Tag::BitsPerSample)?;
    if bits != [8] {
        return Err(GeoTiffError::Unsupported(format!(
            "sheet is not single-band 8-bit (bits {bits:?}); convert it with gdal_translate first"
        )));
    }
    match photometric {
        PHOTOMETRIC_PALETTE => {
            let colour_map = decoder.get_tag_u16_vec(Tag::ColorMap)?;
            let entries = colour_map.len() / 3;
            let colours = (0..256)
                .map(|i| {
                    let channel = |c: usize| {
                        colour_map
                            .get(c * entries + i)
                            .map_or(0, |v| (v >> 8) as u8)
                    };
                    [channel(0), channel(1), channel(2), 255]
                })
                .collect();
            Ok(Samples::Palette { colours })
        }
        PHOTOMETRIC_MIN_IS_BLACK => Ok(Samples::Gray8),
        other => Err(GeoTiffError::Unsupported(format!(
            "photometric interpretation {other} is neither palette nor grey"
        ))),
    }
}

/// Decodes an 8-bit palette or grey GeoTIFF.
pub fn read(bytes: Vec<u8>) -> Result<SourceChart> {
    let mut decoder = Decoder::new(Cursor::new(bytes.as_slice()))?.with_limits(Limits::unlimited());
    let samples = samples(&mut decoder)?;
    let (width, height) = decoder.dimensions()?;
    let nodata = decoder
        .get_tag_ascii_string(Tag::Unknown(TAG_GDAL_NODATA))
        .ok()
        .and_then(|text| text.trim().trim_end_matches('\0').parse::<f64>().ok())
        .and_then(|v| (v.fract() == 0.0 && (0.0..=255.0).contains(&v)).then_some(v as u8));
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
        return Err(malformed("missing tiepoint or pixel scale"));
    };
    if keys.short(1025) == Some(2) {
        return Err(GeoTiffError::Unsupported(
            "RasterPixelIsPoint georeferencing is not supported".to_owned(),
        ));
    }
    let indices = read_strips(&mut decoder, &bytes, width, height)?;
    Ok(SourceChart {
        plane: Plane {
            width,
            height,
            indices,
        },
        samples,
        nodata,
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
        return Err(GeoTiffError::Unsupported(format!(
            "TIFF predictor {predictor} is not supported for palette charts"
        )));
    }
    if decoder.find_tag(Tag::TileWidth)?.is_some() {
        return Err(GeoTiffError::Unsupported(
            "tiled palette TIFFs are not supported".to_owned(),
        ));
    }
    let offsets = decoder.get_tag_u64_vec(Tag::StripOffsets)?;
    let counts = decoder.get_tag_u64_vec(Tag::StripByteCounts)?;
    let total = width as usize * height as usize;
    let rows_per_strip = decoder.get_tag_u32(Tag::RowsPerStrip).unwrap_or(height);
    let strip_bytes = width as usize * rows_per_strip as usize;
    let mut out = Vec::with_capacity(total);
    for (&offset, &count) in offsets.iter().zip(&counts) {
        let outside = || malformed("strip outside the file");
        let start = usize::try_from(offset).map_err(|_| outside())?;
        let len = usize::try_from(count).map_err(|_| outside())?;
        let strip = file.get(start..start + len).ok_or_else(outside)?;
        let compression = u16::try_from(compression).map_err(|_| {
            GeoTiffError::Unsupported(format!("TIFF compression {compression} is not supported"))
        })?;
        match compression {
            COMPRESSION_NONE => out.extend_from_slice(strip),
            COMPRESSION_LZW => decode_lzw_strip(strip, strip_bytes, &mut out)?,
            other => {
                return Err(GeoTiffError::Unsupported(format!(
                    "TIFF compression {other} is not supported"
                )))
            }
        }
    }
    if out.len() < total {
        return Err(GeoTiffError::Malformed(format!(
            "strips hold {} pixels, image has {total}",
            out.len()
        )));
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
            Err(source) => return Err(GeoTiffError::Lzw { written, source }),
        }
    }
    out.truncate(written);
    Ok(())
}
