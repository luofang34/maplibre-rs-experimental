//! `chartpack-build`: turns a zip of 8-bit palette or grey GeoTIFF sheets into one chart pack.
//!
//! ```text
//! chartpack-build --zip Sectional.zip --out vfr_sectional.chartpack --body earth
//!     --profile faa-sectional --title T --attribution A
//!     [--provenance p.json] [--overrides o.json] [--review dir] [--only "New York,Denver"]
//!     [--detect-only]
//! ```

mod build;
mod collar;
mod geotiff;
mod sheet;

use std::path::PathBuf;

use anyhow::{bail, Context, Result};

/// Parsed command line.
/// How sheets of a product are prepared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// FAA paper charts: neatline detection, reviewed overrides and an edge trim clear the
    /// collar, legends and insets.
    FaaSectional,
    /// Seamless mosaics cut into sheets: every pixel is map; GDAL nodata, if declared, is the
    /// only transparent value.
    Mosaic,
}

pub struct Options {
    zip: PathBuf,
    body: Option<maplibre_chartpack::format::Body>,
    profile: Option<Profile>,
    out: Option<PathBuf>,
    title: String,
    attribution: String,
    provenance: Option<PathBuf>,
    overrides: Option<PathBuf>,
    review: Option<PathBuf>,
    only: Vec<String>,
    crops: Vec<(String, [u32; 4])>,
    probes: Vec<(String, [u32; 4])>,
    detect_only: bool,
    tile_size: u32,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Options> {
    let mut o = Options {
        zip: PathBuf::new(),
        body: None,
        profile: None,
        out: None,
        title: String::from("Chart pack"),
        attribution: String::new(),
        provenance: None,
        overrides: None,
        review: None,
        only: Vec::new(),
        crops: Vec::new(),
        probes: Vec::new(),
        detect_only: false,
        tile_size: 512,
    };
    while let Some(flag) = args.next() {
        let mut value = || args.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--zip" => o.zip = value()?.into(),
            "--body" => {
                o.body = Some(match value()?.as_str() {
                    "earth" => maplibre_chartpack::format::Body::earth(),
                    "moon" => maplibre_chartpack::format::Body::moon(),
                    "mars" => maplibre_chartpack::format::Body::mars(),
                    other => bail!("unknown body {other}; expected earth, moon or mars"),
                })
            }
            "--profile" => {
                o.profile = Some(match value()?.as_str() {
                    "faa-sectional" => Profile::FaaSectional,
                    "mosaic" => Profile::Mosaic,
                    other => bail!("unknown profile {other}; expected faa-sectional or mosaic"),
                })
            }
            "--out" => o.out = Some(value()?.into()),
            "--title" => o.title = value()?,
            "--attribution" => o.attribution = value()?,
            "--provenance" => o.provenance = Some(value()?.into()),
            "--overrides" => o.overrides = Some(value()?.into()),
            "--review" => o.review = Some(value()?.into()),
            "--only" => o.only = value()?.split(',').map(|s| s.trim().to_owned()).collect(),
            "--tile-size" => o.tile_size = value()?.parse()?,
            "--crop" => o.crops.push(parse_crop(&value()?)?),
            "--probe" => o.probes.push(parse_crop(&format!("{},0,0", value()?))?),
            "--detect-only" => o.detect_only = true,
            other => bail!("unknown argument {other}"),
        }
    }
    if o.zip.as_os_str().is_empty() {
        bail!("--zip is required");
    }
    if o.body.is_none() || o.profile.is_none() {
        bail!("--body and --profile are required");
    }
    if o.out.is_none() && !o.detect_only {
        bail!("--out is required unless --detect-only");
    }
    Ok(o)
}

/// `"Name@x,y,w,h"`.
fn parse_crop(spec: &str) -> Result<(String, [u32; 4])> {
    let (name, rect) = spec.split_once('@').context("--crop takes Name@x,y,w,h")?;
    let v: Vec<u32> = rect.split(',').map(str::parse).collect::<Result<_, _>>()?;
    let [x, y, w, h] =
        <[u32; 4]>::try_from(v).map_err(|_| anyhow::anyhow!("--crop needs four numbers"))?;
    Ok((name.to_owned(), [x, y, w, h]))
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_max_level(if std::env::var_os("CHARTPACK_DEBUG").is_some() {
            tracing::Level::DEBUG
        } else {
            tracing::Level::INFO
        })
        .init();
    let options = parse(std::env::args().skip(1))?;
    build::run(&options)
}
