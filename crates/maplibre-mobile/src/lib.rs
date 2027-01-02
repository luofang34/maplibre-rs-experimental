//! UniFFI mobile SDK crate exposing [`MapController`] for Swift 6 (`MapLibreKit`) and Kotlin.

#![deny(missing_docs)]

mod controller;
mod image_provider;
mod types;

pub use controller::MapController;
pub use image_provider::{MobileImageProvider, ProvidedImageOutcome, ProvidedSpriteImage};
pub use types::{
    CameraPose, EdgePadding, GeoBounds, GeoPoint, MapConfig, MapProjection, MobileMapError,
    ViewportSize,
};

uniffi::setup_scaffolding!();
