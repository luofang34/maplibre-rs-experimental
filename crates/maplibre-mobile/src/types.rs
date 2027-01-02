//! UniFFI-exported value records and error enum for [`crate::MapController`].

use maplibre_ffi::{CameraState, FfiError, MapEngineConfig};
use thiserror::Error;

/// Root projection mode exported to Swift 6 and Kotlin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MapProjection {
    /// Flat Web Mercator map at every zoom level.
    Mercator,
    /// Globe preset blending smoothly to Mercator at high zoom.
    Globe,
    /// Pure vertical-perspective globe at every zoom level.
    VerticalPerspective,
}

impl From<MapProjection> for maplibre_ffi::MapProjection {
    fn from(value: MapProjection) -> Self {
        match value {
            MapProjection::Mercator => Self::Mercator,
            MapProjection::Globe => Self::Globe,
            MapProjection::VerticalPerspective => Self::VerticalPerspective,
        }
    }
}

/// Initial configuration passed when constructing a [`crate::MapController`].
#[derive(Clone, Debug, uniffi::Record)]
pub struct MapConfig {
    /// Physical render target width in pixels (must be > 0).
    pub width: u32,
    /// Physical render target height in pixels (must be > 0).
    pub height: u32,
    /// Physical-to-logical display scale (`<= 0.0` defaults to `1.0`).
    pub pixel_ratio: f64,
    /// Optional on-disk HTTP tile cache directory.
    pub cache_dir: Option<String>,
    /// Maximum camera pitch in degrees (`<= 0.0` uses default `60.0`).
    pub max_pitch_deg: f64,
}

impl From<MapConfig> for MapEngineConfig {
    fn from(value: MapConfig) -> Self {
        Self {
            width: value.width,
            height: value.height,
            pixel_ratio: value.pixel_ratio,
            cache_dir: value.cache_dir,
            max_pitch_deg: value.max_pitch_deg,
        }
    }
}

/// Physical viewport dimensions in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ViewportSize {
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
}

/// Camera pose in geographic degrees and continuous MapLibre zoom.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct CameraPose {
    /// Center latitude in degrees.
    pub latitude: f64,
    /// Center longitude in degrees.
    pub longitude: f64,
    /// Continuous zoom level.
    pub zoom: f64,
    /// Clockwise bearing from north in degrees.
    pub bearing_deg: f64,
    /// Pitch away from nadir in degrees.
    pub pitch_deg: f64,
}

impl From<CameraState> for CameraPose {
    fn from(value: CameraState) -> Self {
        Self {
            latitude: value.latitude,
            longitude: value.longitude,
            zoom: value.zoom,
            bearing_deg: value.bearing_deg,
            pitch_deg: value.pitch_deg,
        }
    }
}

impl From<CameraPose> for CameraState {
    fn from(value: CameraPose) -> Self {
        Self {
            latitude: value.latitude,
            longitude: value.longitude,
            zoom: value.zoom,
            bearing_deg: value.bearing_deg,
            pitch_deg: value.pitch_deg,
        }
    }
}

/// Geographic coordinate in WGS84 degrees.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct GeoPoint {
    /// Latitude in degrees.
    pub latitude: f64,
    /// Longitude in degrees.
    pub longitude: f64,
}

/// Raycasted 3D ground anchor on the globe or loaded DEM terrain surface.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct GroundAnchor {
    /// Anchor latitude in degrees.
    pub latitude: f64,
    /// Anchor longitude in degrees.
    pub longitude: f64,
    /// Anchor ground elevation in meters.
    pub elevation_meters: f64,
}

/// Geographic bounding box in WGS84 degrees.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct GeoBounds {
    /// Southern latitude bound in degrees.
    pub south: f64,
    /// Western longitude bound in degrees.
    pub west: f64,
    /// Northern latitude bound in degrees.
    pub north: f64,
    /// Eastern longitude bound in degrees.
    pub east: f64,
}

/// Logical-pixel viewport edge insets used by `fit_bounds`.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct EdgePadding {
    /// Top inset in logical pixels.
    pub top: f64,
    /// Right inset in logical pixels.
    pub right: f64,
    /// Bottom inset in logical pixels.
    pub bottom: f64,
    /// Left inset in logical pixels.
    pub left: f64,
}

/// Error returned across the UniFFI mobile SDK boundary.
#[derive(Debug, Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum MobileMapError {
    /// Engine creation or operation failed.
    #[error("{message}")]
    Engine {
        /// Human-readable diagnostic message.
        message: String,
    },
}

impl From<FfiError> for MobileMapError {
    fn from(error: FfiError) -> Self {
        Self::Engine {
            message: error.to_string(),
        }
    }
}
