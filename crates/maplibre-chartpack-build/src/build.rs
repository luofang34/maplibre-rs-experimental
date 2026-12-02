//! The build: read each sheet, cut its collar, write its pyramid, then verify the whole pack.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, BufWriter, Read},
    path::Path,
};

use maplibre_chartpack::{
    format::{ChartMeta, PackMetadata, Samples, TileKey},
    math::Portable,
    pyramid::{cut_tiles, write_chart, Padding},
    reader::PackReader,
    writer::PackWriter,
};
use tracing::{info, warn};

use crate::{
    collar::{clear_collar, detect_box, footprint, opaque_bounds, Override},
    error::BuildError,
    geotiff::{self, SourceChart},
    options::{Options, Profile},
};

pub fn slug(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Sheet name from a zip entry such as `"New York SEC.tif"`.
fn sheet_name(entry: &str) -> Option<String> {
    let stem = entry.rsplit('/').next()?.strip_suffix(".tif")?;
    Some(
        stem.trim_end_matches(" SEC")
            .trim_end_matches(" TAC")
            .trim()
            .to_owned(),
    )
}

/// An index the sheet never uses, or the rarest one merged into its nearest colour.
fn choose_transparent(chart: &mut SourceChart) -> u8 {
    let palette = chart.samples.colours();
    let mut counts = [0u64; 256];
    for &v in &chart.plane.indices {
        if let Some(c) = counts.get_mut(usize::from(v)) {
            *c += 1;
        }
    }
    if let Some(unused) = (0..=255u8)
        .rev()
        .find(|&i| counts.get(usize::from(i)) == Some(&0))
    {
        return unused;
    }
    let rarest = (0..=255u8)
        .min_by_key(|&i| counts.get(usize::from(i)).copied())
        .unwrap_or(255);
    let colour = palette.get(usize::from(rarest)).copied().unwrap_or([0; 4]);
    let nearest = (0..=255u8)
        .filter(|&i| i != rarest)
        .min_by_key(|&i| {
            let c = palette.get(usize::from(i)).copied().unwrap_or([0; 4]);
            c.iter()
                .zip(colour)
                .take(3)
                .map(|(a, b)| (i32::from(*a) - i32::from(b)).pow(2))
                .sum::<i32>()
        })
        .unwrap_or(0);
    warn!(
        rarest,
        nearest,
        pixels = counts.get(usize::from(rarest)),
        "sheet uses all 256 indices; merging rarest"
    );
    chart
        .plane
        .indices
        .iter_mut()
        .filter(|v| **v == rarest)
        .for_each(|v| *v = nearest);
    rarest
}

fn native_zoom(chart: &SourceChart, bounds: [f64; 4]) -> u8 {
    let lat = ((bounds[1] + bounds[3]) / 2.0).to_radians();
    let metres_per_px_z0 = 2.0 * std::f64::consts::PI * 6_378_137.0 / 256.0 * lat.pcos();
    let zoom = (metres_per_px_z0 / chart.pixel_size_m[0].abs())
        .plog2()
        .ceil();
    zoom.clamp(0.0, 22.0) as u8
}

type Result<T> = std::result::Result<T, BuildError>;

fn load_overrides(options: &Options) -> Result<HashMap<String, Override>> {
    let Some(path) = &options.overrides else {
        return Ok(HashMap::new());
    };
    crate::options::read_json(path)
}

/// Writes requested full-resolution crops and logs requested pixel probes for review.
fn inspect(options: &Options, name: &str, chart: &SourceChart) -> Result<()> {
    for (_, window) in options.crops.iter().filter(|(n, _)| n == name) {
        let dir = options.review.clone().unwrap_or_default();
        let file = dir.join(format!(
            "crop-{}-{}-{}.png",
            slug(name),
            window[0],
            window[1]
        ));
        crate::sheet::write_crop(&file, &chart.plane, &chart.samples.colours(), *window)?;
    }
    for (_, [x, y, _, _]) in options.probes.iter().filter(|(n, _)| n == name) {
        let (lon, lat) = crate::collar::pixel_lon_lat(chart, f64::from(*x), f64::from(*y));
        info!(%name, x, y, lon, lat, "probe");
    }
    Ok(())
}

/// Prepares a sheet for its product profile; returns its transparent value and map bounds.
fn prepare(
    options: &Options,
    overrides: &HashMap<String, Override>,
    name: &str,
    chart: &mut SourceChart,
) -> Result<(Option<u8>, [f64; 4])> {
    let (transparent, bounds) = match options.profile {
        Some(Profile::FaaSectional) => {
            if !matches!(chart.samples, Samples::Palette { .. }) {
                return Err(BuildError::sheet(
                    name,
                    "the faa-sectional profile needs a palette sheet",
                ));
            }
            let (t, b) = cut_collar(overrides, name, chart)?;
            (Some(t), b)
        }
        _ => match chart.nodata {
            Some(t) => (
                Some(t),
                opaque_bounds(chart, t).ok_or_else(|| BuildError::sheet(name, "all nodata"))?,
            ),
            None => (None, footprint(chart)),
        },
    };
    info!(%name, ?transparent, ?bounds, "sheet prepared");
    if let Some(dir) = &options.review {
        let path = dir.join(format!("{}.png", slug(name)));
        crate::sheet::write_review(
            &path,
            &chart.plane,
            &chart.samples.colours(),
            transparent,
            900,
        )?;
    }
    Ok((transparent, bounds))
}

/// Clears an FAA sheet's collar, legends and insets; returns the transparent index and bounds.
fn cut_collar(
    overrides: &HashMap<String, Override>,
    name: &str,
    chart: &mut SourceChart,
) -> Result<(u8, [f64; 4])> {
    let transparent = choose_transparent(chart);
    let fix = overrides.get(name).cloned().unwrap_or_default();
    let area = fix.area(name, || detect_box(name, chart))?;
    let cleared = clear_collar(chart, &area, transparent)
        + fix.apply_pixel_masks(chart, transparent)
        + crate::collar::trim_sheet_edges(chart, transparent);
    let bounds = opaque_bounds(chart, transparent)
        .ok_or_else(|| BuildError::sheet(name, "no map area left"))?;
    let share = cleared as f64 / chart.plane.indices.len() as f64;
    info!(%name, ?area, ?bounds, cleared_share = format!("{share:.3}"), "map area");
    Ok((transparent, bounds))
}

/// Refuses sheets the format cannot place correctly: another body's ellipsoid, an ellipsoidal
/// non-Earth grid, or a sheet too wide for one mesh.
fn check_sheet(options: &Options, name: &str, chart: &SourceChart) -> Result<()> {
    let body = options.body.as_ref().ok_or_else(body_required)?;
    let ellipsoid = chart.projection.ellipsoid();
    if body.naif_id != 399 && ellipsoid.semi_major_m != ellipsoid.semi_minor_m {
        return Err(BuildError::sheet(
            name,
            format!(
                "an ellipsoidal {} grid is ambiguous between planetocentric and planetographic \
                 latitude; reproject it to the IAU sphere first",
                body.name
            ),
        ));
    }
    let span = crate::collar::footprint(chart);
    if span[2] - span[0] >= 180.0 {
        return Err(BuildError::sheet(
            name,
            format!(
                "spans {:.0}° of longitude; cut it into sheets under 180° wide first",
                span[2] - span[0]
            ),
        ));
    }
    if !body.admits(&chart.projection.ellipsoid()) {
        return Err(BuildError::sheet(
            name,
            format!(
                "its ellipsoid {:?} does not belong to {}",
                chart.projection.ellipsoid(),
                body.name
            ),
        ));
    }
    Ok(())
}

fn body_required() -> BuildError {
    BuildError::Usage("--body is required".to_owned())
}

type Zip = zip::ZipArchive<BufReader<File>>;

/// Opens the source zip.
fn open_zip(path: &Path) -> Result<Zip> {
    let file = File::open(path).map_err(BuildError::io("opening", path))?;
    zip::ZipArchive::new(BufReader::new(file)).map_err(|source| BuildError::ZipArchive {
        path: path.to_owned(),
        source,
    })
}

/// Reads and decodes the sheet in zip entry `entry`.
fn read_sheet(zip: &mut Zip, entry: &str) -> Result<SourceChart> {
    let zip_error = |source| BuildError::ZipEntry {
        entry: entry.to_owned(),
        source,
    };
    let mut bytes = Vec::new();
    zip.by_name(entry)
        .map_err(zip_error)?
        .read_to_end(&mut bytes)
        .map_err(|e| zip_error(zip::result::ZipError::Io(e)))?;
    geotiff::read(bytes).map_err(|source| BuildError::GeoTiff {
        entry: entry.to_owned(),
        source,
    })
}

/// Starts a pack at `path`.
fn create_pack(path: &Path) -> Result<PackWriter<BufWriter<File>>> {
    let file = File::create(path).map_err(BuildError::io("creating", path))?;
    PackWriter::new(BufWriter::new(file)).map_err(|source| BuildError::PackWrite {
        path: path.to_owned(),
        source,
    })
}

/// Completes the pack at `path`.
fn finish_pack(
    writer: PackWriter<BufWriter<File>>,
    path: &Path,
    meta: &PackMetadata,
) -> Result<()> {
    writer
        .finish(meta)
        .map_err(|source| BuildError::PackWrite {
            path: path.to_owned(),
            source,
        })
        .map(drop)
}

/// Runs the build described by `options`.
pub fn run(options: &Options) -> Result<()> {
    let overrides = load_overrides(options)?;
    let mut zip = open_zip(&options.zip)?;
    let mut entries: Vec<(String, String)> = zip
        .file_names()
        .filter_map(|n| Some((sheet_name(n)?, n.to_owned())))
        .filter(|(name, _)| options.only.is_empty() || options.only.contains(name))
        .collect();
    entries.sort();
    if let Some(dir) = &options.review {
        std::fs::create_dir_all(dir).map_err(BuildError::io("creating", dir))?;
    }
    if let Some(dir) = &options.split_dir {
        std::fs::create_dir_all(dir).map_err(BuildError::io("creating", dir))?;
    }
    let mut single = match (&options.out, options.detect_only, &options.split_dir) {
        (Some(out), false, None) => Some(create_pack(out)?),
        _ => None,
    };
    let (mut charts, mut digests, mut catalogue) = (Vec::new(), Vec::new(), Vec::new());
    for (name, entry) in &entries {
        let mut chart = read_sheet(&mut zip, entry)?;
        inspect(options, name, &chart)?;
        check_sheet(options, name, &chart)?;
        let prepared = prepare(options, &overrides, name, &mut chart)?;
        if let Some(dir) = &options.split_dir {
            let path = dir.join(format!("{}.chartpack", slug(name)));
            let mut writer = create_pack(&path)?;
            let (zoom, meta, tile_digests) =
                encode_sheet(&mut writer, 0, options, name, chart, prepared)?;
            let sheet_meta = metadata(options, vec![(zoom, meta)])?;
            finish_pack(writer, &path, &sheet_meta)?;
            verify(&path, &[tile_digests])?;
            catalogue.push(crate::catalogue::entry(&path, &sheet_meta)?);
        } else if let Some(writer) = single.as_mut() {
            let (zoom, meta, tile_digests) =
                encode_sheet(writer, charts.len(), options, name, chart, prepared)?;
            digests.push(tile_digests);
            charts.push((zoom, meta));
        }
    }
    if let Some(dir) = &options.split_dir {
        return crate::catalogue::write(&dir.join("catalogue.json"), options, catalogue);
    }
    let (Some(writer), Some(out)) = (single, &options.out) else {
        return Ok(());
    };
    let metadata = metadata(options, charts)?;
    finish_pack(writer, out, &metadata)?;
    verify(out, &digests)
}

/// Writes one prepared sheet's pyramid; returns its native zoom, metadata and tile digests.
fn encode_sheet<W: std::io::Write + std::io::Seek>(
    writer: &mut PackWriter<W>,
    chart_index: usize,
    options: &Options,
    name: &str,
    chart: SourceChart,
    (transparent, bounds): (Option<u8>, [f64; 4]),
) -> Result<(u8, ChartMeta, Vec<u64>)> {
    let tile_digests: Vec<u64> = cut_tiles(
        &chart.plane,
        options.tile_size,
        Padding::for_sheet(transparent),
    )
    .iter()
    .map(|t| digest(t))
    .collect();
    let zoom = native_zoom(&chart, bounds);
    let levels = write_chart(
        writer,
        chart_index,
        chart.plane,
        options.tile_size,
        &chart.samples,
        transparent,
    )
    .map_err(|source| BuildError::Pyramid {
        name: name.to_owned(),
        source,
    })?;
    info!(%name, levels = levels.len(), stored_mb = writer.stored_bytes() / 1_000_000, "written");
    let meta = ChartMeta {
        id: slug(name),
        name: name.to_owned(),
        projection: chart.projection,
        origin_m: chart.origin_m,
        pixel_size_m: chart.pixel_size_m,
        tile_size: options.tile_size,
        samples: chart.samples,
        transparent_index: transparent,
        bounds_deg: bounds,
        levels,
    };
    Ok((zoom, meta, tile_digests))
}

fn metadata(options: &Options, charts: Vec<(u8, ChartMeta)>) -> Result<PackMetadata> {
    let provenance = options.provenance_json()?;
    let max_zoom = charts.iter().map(|(z, _)| *z).max().unwrap_or(12);
    let charts: Vec<ChartMeta> = charts.into_iter().map(|(_, c)| c).collect();
    let bounds = charts.iter().fold(
        [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ],
        |b, c| {
            let [w, s, e, n] = c.bounds_deg;
            [b[0].min(w), b[1].min(s), b[2].max(e), b[3].max(n)]
        },
    );
    Ok(PackMetadata {
        title: options.title.clone(),
        body: options.body.clone().ok_or_else(body_required)?,
        attribution: options.attribution.clone(),
        provenance,
        bounds_deg: bounds,
        min_zoom: 0,
        max_zoom,
        charts,
    })
}

fn digest(tile: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    tile.hash(&mut h);
    h.finish()
}

/// Reopens the pack and checks every full-resolution tile against what was encoded.
fn verify(out: &Path, digests: &[Vec<u64>]) -> Result<()> {
    let read_error = |source| BuildError::PackRead {
        path: out.to_owned(),
        source,
    };
    let check = |reason: String| BuildError::PackCheck {
        path: out.to_owned(),
        reason,
    };
    let file = File::open(out).map_err(BuildError::io("opening", out))?;
    let mut reader = PackReader::open(BufReader::new(file)).map_err(read_error)?;
    let charts = reader.metadata().charts.clone();
    let mut checked = 0usize;
    for (c, (chart, expected)) in charts.iter().zip(digests).enumerate() {
        let level = chart
            .levels
            .first()
            .ok_or_else(|| check(format!("chart {} without levels", chart.name)))?;
        let chart_index =
            u32::try_from(c).map_err(|_| check(format!("chart index {c} exceeds u32")))?;
        for (i, want) in expected.iter().enumerate() {
            let i = u32::try_from(i).map_err(|_| check(format!("tile index {i} exceeds u32")))?;
            let key = TileKey {
                chart: chart_index,
                level: 0,
                col: i % level.cols,
                row: i / level.cols,
            };
            if digest(&reader.tile(key).map_err(read_error)?) != *want {
                return Err(check(format!(
                    "tile {key:?} of {} does not match its source",
                    chart.name
                )));
            }
            checked += 1;
        }
    }
    info!(checked, path = %out.display(), "pack verified: every full-resolution tile matches its source");
    Ok(())
}
