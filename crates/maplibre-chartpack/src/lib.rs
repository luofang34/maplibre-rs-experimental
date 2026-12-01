//! Chart archives that keep every chart sheet on its own published grid.
//!
//! A chart pack stores palette-indexed tiles of each chart in the chart's native projection,
//! compressed losslessly, together with that projection, the chart's palette and a transparent
//! index for collars and legends. Readers resample the tiles into whatever grid a renderer asks
//! for, so the stored data never depends on Web Mercator and stays valid near the poles.

pub mod codec;
pub mod format;
pub mod projection;
pub mod pyramid;
pub mod reader;
pub mod resample;
pub mod writer;
