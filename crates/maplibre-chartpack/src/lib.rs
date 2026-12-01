//! Chart archives that keep every chart sheet on its own published grid.
//!
//! A chart pack stores palette-indexed tiles of each chart in the chart's native projection,
//! compressed losslessly, together with that projection, the chart's palette and a transparent
//! index for collars and legends. Readers resample the tiles into whatever grid a renderer asks
//! for, so the stored data never depends on Web Mercator and stays valid near the poles.
//!
//! Decoding runs everywhere, WebAssembly included (through a pure-Rust zstd decoder there);
//! encoding and writing packs need the `encode` feature on a native target.

pub mod codec;
pub mod format;
pub mod math;
pub mod order;
pub mod projection;
#[cfg(all(feature = "encode", not(target_arch = "wasm32")))]
pub mod pyramid;
pub mod reader;
pub mod resample;
#[cfg(all(feature = "encode", not(target_arch = "wasm32")))]
pub mod writer;
