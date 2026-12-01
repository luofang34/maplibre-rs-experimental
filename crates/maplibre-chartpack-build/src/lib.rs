//! Builds chart packs from published GeoTIFF chart sheets: reads palette or grey GeoTIFFs,
//! prepares each sheet for its product profile (collar, legends, insets), and writes either one
//! pack or one pack per sheet with a catalogue. The `chartpack-build` binary is a thin front end;
//! publishers depend on this library at a fixed revision to pin every dependency.

mod build;
mod catalogue;
mod collar;
mod error;
mod geotiff;
pub mod options;
mod sheet;

pub use build::run;
pub use error::{BuildError, GeoTiffError};
pub use options::{Options, Profile};
