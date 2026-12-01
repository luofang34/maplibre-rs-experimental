//! `chartpack-build`: turns a zip of palette GeoTIFF chart sheets into one chart pack.
//!
//! ```text
//! chartpack-build --zip Sectional.zip --out vfr_sectional.chartpack --title T --attribution A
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
pub struct Options {
    zip: PathBuf,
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
