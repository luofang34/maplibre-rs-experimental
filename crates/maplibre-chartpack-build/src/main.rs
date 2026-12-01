//! `chartpack-build`: turns a zip of 8-bit palette or grey GeoTIFF sheets into one chart pack.
//!
//! ```text
//! chartpack-build --zip Sectional.zip --out vfr_sectional.chartpack --body earth
//!     --profile faa-sectional --title T --attribution A
//!     [--provenance p.json] [--overrides o.json] [--review dir] [--only "New York,Denver"]
//!     [--detect-only] [--split-dir dir]
//! ```
//!
//! `--split-dir` writes one pack per sheet plus `catalogue.json` listing each sheet's file,
//! size, SHA-256 and bounds, so clients can subscribe to and download sheets one by one.

use anyhow::Result;
use maplibre_chartpack_build::{options, run};

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_max_level(if std::env::var_os("CHARTPACK_DEBUG").is_some() {
            tracing::Level::DEBUG
        } else {
            tracing::Level::INFO
        })
        .init();
    let options = options::parse(std::env::args().skip(1))?;
    run(&options)?;
    Ok(())
}
