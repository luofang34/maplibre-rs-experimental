//! UniFFI mobile SDK crate exposing [`MapController`] for Swift 6 (`MapLibreKit`) and Kotlin.

#![deny(missing_docs)]

#[cfg(target_os = "android")]
mod android_jni;
mod controller;
mod image_provider;
mod types;

pub use controller::MapController;
pub use image_provider::{MobileImageProvider, ProvidedImageOutcome, ProvidedSpriteImage};
pub use types::{
    CameraPose, CompassHeadingInfo, EdgePadding, GeoBounds, GeoPoint, MapConfig, MapProjection,
    MobileMapError, MotionStepOutcome, NorthLockConfig, ViewportSize,
};

uniffi::setup_scaffolding!();
