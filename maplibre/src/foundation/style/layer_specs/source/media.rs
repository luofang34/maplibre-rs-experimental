//! Media source specifications (`video`, `canvas`, and host-supplied RGBA frames).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::fresh_generation;

/// Straight-alpha RGBA frame pixels pushed by the host for a [`VideoSource`] or [`CanvasSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFrame {
    /// Width of the frame in pixels (`> 0`).
    pub width: u32,
    /// Height of the frame in pixels (`> 0`).
    pub height: u32,
    /// Straight-alpha RGBA8 bytes (`width * height * 4`).
    pub rgba: Arc<[u8]>,
}

/// A video placed on the map by the longitude and latitude of its four corners.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct VideoSource {
    /// Candidate video URLs in preference order from the style document.
    #[serde(default)]
    pub urls: Vec<String>,
    /// `[longitude, latitude]` of the top-left, top-right, bottom-right and bottom-left corners.
    pub coordinates: [[f64; 2]; 4],
    /// Latest RGBA frame pushed by the host; skipped when serializing the style document.
    #[serde(skip)]
    pub frame: Option<MediaFrame>,
    /// Identifies the current frame and corner placement.
    #[serde(skip, default = "fresh_generation")]
    pub generation: u64,
}

fn default_animate() -> bool {
    true
}

/// A host-drawn canvas placed on the map by the longitude and latitude of its four corners.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CanvasSource {
    /// Optional DOM or host canvas identifier from the style document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<String>,
    /// `[longitude, latitude]` of the top-left, top-right, bottom-right and bottom-left corners.
    pub coordinates: [[f64; 2]; 4],
    /// Whether the canvas animates continuously (`true` when omitted per the MapLibre Style Spec).
    #[serde(default = "default_animate")]
    pub animate: bool,
    /// Latest RGBA frame pushed by the host; skipped when serializing the style document.
    #[serde(skip)]
    pub frame: Option<MediaFrame>,
    /// Identifies the current frame and corner placement.
    #[serde(skip, default = "fresh_generation")]
    pub generation: u64,
}
