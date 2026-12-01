//! Command-line options of `chartpack-build`.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};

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

/// Parsed command line.
pub struct Options {
    pub(crate) zip: PathBuf,
    pub(crate) body: Option<maplibre_chartpack::format::Body>,
    pub(crate) profile: Option<Profile>,
    pub(crate) out: Option<PathBuf>,
    pub(crate) split_dir: Option<PathBuf>,
    pub(crate) title: String,
    pub(crate) attribution: String,
    pub(crate) provenance: Option<PathBuf>,
    pub(crate) overrides: Option<PathBuf>,
    pub(crate) review: Option<PathBuf>,
    pub(crate) only: Vec<String>,
    pub(crate) crops: Vec<(String, [u32; 4])>,
    pub(crate) probes: Vec<(String, [u32; 4])>,
    pub(crate) detect_only: bool,
    pub(crate) tile_size: u32,
}

impl Options {
    pub(crate) fn provenance(&self) -> Option<&PathBuf> {
        self.provenance.as_ref()
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    pub(crate) fn body(&self) -> Option<&maplibre_chartpack::format::Body> {
        self.body.as_ref()
    }
}

/// Parses `chartpack-build` arguments (without the program name).
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Options> {
    let mut o = Options {
        zip: PathBuf::new(),
        body: None,
        profile: None,
        out: None,
        split_dir: None,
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
            "--split-dir" => o.split_dir = Some(value()?.into()),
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
    if o.out.is_none() && o.split_dir.is_none() && !o.detect_only {
        bail!("--out or --split-dir is required unless --detect-only");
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
