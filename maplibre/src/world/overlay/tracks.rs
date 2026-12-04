//! Non-tiled geodesic routes, orbital ground tracks, and waypoint markers rendered in
//! [`OVERLAY_PASS`](super::OVERLAY_PASS).
//!
//! Geometry is supplied directly in WGS-84 / body-fixed `f64` `(lat_deg, lon_deg, alt_m)`
//! coordinates without Web Mercator tiling, GeoJSON serialization, or MVT quantization. Polylines
//! interpolate across exact poles (`+/-90 deg`) and the antimeridian (`+/-180 deg`) via unit-sphere
//! SLERP, sample loaded DEM / drawn terrain heights when terrain-clamped, perform true spherical
//! limb visibility clipping for orbital tracks, and render below map labels in painter order without
//! invalidating terrain drapes.

mod project;
mod tessellate;

#[cfg(test)]
mod tests;

pub(crate) use project::{collect_track_meshes, TrackViewKey};
pub(crate) use tessellate::TrackMeshes;

/// How a track vertex's third coordinate (`alt_m`) is interpreted relative to the body surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AltitudeMode {
    /// Follow the drawn terrain height (`TerrainCoverageIndex` / DEM) when loaded, else datum `0.0`.
    #[default]
    ClampToGround,
    /// Clamp to mean spherical / ellipsoid datum (`0.0 m`).
    ClampToDatum,
    /// Height in metres above the mean body radius (e.g., `400_000.0` for LEO spacecraft).
    AbsoluteMeters,
}

/// How consecutive vertices along a [`TrackPolyline`] are connected on the body sphere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PathInterpolation {
    /// Adaptive great-circle SLERP arc on the unit sphere (handles exact poles & antimeridian).
    #[default]
    Geodesic,
    /// Pre-sampled vertices connected sequentially (ideal for SGP4/DOP853 ground tracks or KML).
    Piecewise,
}

/// A continuous polyline track in geographic coordinates rendered with screen-space width and
/// optional casing and arc-length dash pattern.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackPolyline {
    /// Caller-assigned stable identifier.
    pub id: u64,
    /// Ordered `[lat_deg, lon_deg, alt_m]` points along the path.
    pub points: Vec<[f64; 3]>,
    /// Altitude interpretation for each point.
    pub altitude_mode: AltitudeMode,
    /// Segment interpolation mode (`Geodesic` SLERP vs pre-sampled `Piecewise`).
    pub interpolation: PathInterpolation,
    /// Core RGBA color in `0..=1` straight alpha (premultiplied automatically during tessellation).
    pub color: [f32; 4],
    /// Outline casing RGBA color in `0..=1` straight alpha (`alpha == 0` disables casing).
    pub casing_color: [f32; 4],
    /// Core stroke width in logical display pixels.
    pub width_px: f32,
    /// Total casing width in logical display pixels (`<= width_px` or `casing_color[3] <= 0` skips).
    pub casing_width_px: f32,
    /// Screen-space dash lengths `[dash_px, gap_px]` (`dash_px <= 0` or `gap_px <= 0` draws solid).
    pub dash_px: [f32; 2],
    /// Initial dash phase offset in logical pixels.
    pub dash_phase_px: f32,
    /// Relative draw priority among polylines (higher draws on top).
    pub z_order: i32,
}

/// A circular waypoint / nadir / handle marker rendered above track polylines and below symbols.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackMarker {
    /// Caller-assigned stable identifier.
    pub id: u64,
    /// Geographic position `[lat_deg, lon_deg, alt_m]`.
    pub position: [f64; 3],
    /// Altitude interpretation.
    pub altitude_mode: AltitudeMode,
    /// Inner disc radius in logical display pixels.
    pub radius_px: f32,
    /// Inner disc RGBA color (straight alpha).
    pub fill_color: [f32; 4],
    /// Border stroke RGBA color (straight alpha).
    pub stroke_color: [f32; 4],
    /// Border stroke width in logical display pixels.
    pub stroke_width_px: f32,
    /// Optional outer ring radius in logical pixels (e.g., fly-over `◎` halo; `<= 0` omits).
    pub outer_ring_radius_px: f32,
    /// Relative draw priority among markers.
    pub z_order: i32,
}

/// Complete immutable snapshot of non-tiled geodesic polylines and markers for one frame/update.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackScene {
    /// Ordered polylines to draw.
    pub polylines: Vec<TrackPolyline>,
    /// Ordered markers to draw.
    pub markers: Vec<TrackMarker>,
}

impl TrackScene {
    /// Returns `true` when the scene contains no drawable polylines or markers.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.polylines.is_empty() && self.markers.is_empty()
    }
}

/// World resource holding the active [`TrackScene`] and its change revision.
#[derive(Debug, Default)]
pub struct HostTracks {
    scene: TrackScene,
    revision: u64,
}

impl HostTracks {
    /// Replaces the active track scene if it changed, returning whether a redraw is warranted.
    pub fn set(&mut self, scene: TrackScene) -> bool {
        if self.scene == scene {
            return false;
        }
        self.scene = scene;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Clears all polylines and markers, returning whether anything was previously non-empty.
    pub fn clear(&mut self) -> bool {
        if self.scene.is_empty() {
            return false;
        }
        self.scene = TrackScene::default();
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Active immutable track scene.
    #[inline]
    pub fn scene(&self) -> &TrackScene {
        &self.scene
    }

    /// Monotonic revision bumped strictly on meaningful changes to [`Self::scene`].
    #[inline]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
}
