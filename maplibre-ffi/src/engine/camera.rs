//! Camera flights, bounds fitting, incremental gestures, and screen unprojection for [`MapEngine`].

use std::time::Duration;

use cgmath::Deg;
use maplibre::{
    coords::LatLon,
    render::{
        camera::EdgeInsets,
        view_state::{CameraOptions, EdgePadding, FlightCurve, LatLonBounds, NavigationMode},
    },
};

use super::MapEngine;
use crate::types::{CameraState, FfiError, MapProjection};

const WORLD_TILE_PX: f64 = 512.0;
const MERCATOR_LAT_LIMIT: f64 = 85.051_128_78;

pub(super) fn read_camera_state(map: &maplibre::headless::map::HeadlessMap) -> CameraState {
    let view = map.view_state();
    if view.navigation_mode() == NavigationMode::FreeGlobe
        && let Some(pv) = view.pose_view()
    {
        return CameraState {
            latitude: pv.center.latitude,
            longitude: pv.center.longitude,
            zoom: pv.style_zoom,
            bearing_deg: pv.bearing_degrees,
            pitch_deg: pv.pitch_degrees,
        };
    }
    let center = view.center_lat_lon();
    let cam = view.camera();
    CameraState {
        latitude: center.latitude,
        longitude: center.longitude,
        zoom: view.zoom().value(),
        bearing_deg: Deg::from(cam.get_bearing()).0,
        pitch_deg: Deg::from(cam.get_pitch()).0,
    }
}

pub(super) fn pan_center_for_delta(
    center: LatLon,
    zoom: f64,
    bearing_deg: f64,
    dx_px: f64,
    dy_px: f64,
) -> LatLon {
    let world_px = WORLD_TILE_PX * zoom.exp2();
    let rad = bearing_deg.to_radians();
    let (sin_b, cos_b) = rad.sin_cos();
    let north_px = dy_px * cos_b + dx_px * sin_b;
    let east_px = -dx_px * cos_b + dy_px * sin_b;
    let merc = center.to_mercator();
    let mx = (merc.x + east_px / world_px).rem_euclid(1.0);
    let my = (merc.y + north_px / world_px).clamp(0.0, 1.0);
    let shifted = LatLon::from_mercator(cgmath::Point2::new(mx, my));
    let lat = shifted
        .latitude
        .clamp(-MERCATOR_LAT_LIMIT, MERCATOR_LAT_LIMIT);
    let lon = (shifted.longitude + 180.0).rem_euclid(360.0) - 180.0;
    LatLon::new(lat, lon)
}

impl MapEngine {
    /// Animates the camera smoothly to `camera` over `duration_ms` milliseconds.
    pub fn fly_to(&self, camera: CameraState, duration_ms: u32) -> Result<(), FfiError> {
        let options = camera.to_options()?;
        let curve = FlightCurve::ease(Duration::from_millis(u64::from(duration_ms)));
        self.runtime.handle().call_blocking(move |map| {
            let _ = map.fly_to(options, curve);
        })?;
        Ok(())
    }

    /// Cancels any active camera flight at the current camera pose.
    pub fn stop_flight(&self) -> Result<(), FfiError> {
        self.runtime.handle().call_blocking(|map| {
            map.stop_flight();
        })?;
        Ok(())
    }

    /// Fits the viewport to geographic bounds `[south, west, north, east]` with logical-pixel
    /// padding `[top, right, bottom, left]`.
    pub fn fit_bounds(
        &self,
        south: f64,
        west: f64,
        north: f64,
        east: f64,
        padding_px: [f64; 4],
    ) -> Result<(), FfiError> {
        if !south.is_finite() || !west.is_finite() || !north.is_finite() || !east.is_finite() {
            return Err(FfiError::InvalidNumber("bounds"));
        }
        if padding_px.iter().any(|p| !p.is_finite() || *p < 0.0) {
            return Err(FfiError::InvalidNumber("padding_px"));
        }
        let bounds = LatLonBounds::new(west, south, east, north);
        let padding = EdgePadding::new(padding_px[0], padding_px[1], padding_px[2], padding_px[3]);
        self.runtime.handle().call_blocking(move |map| {
            map.fit_bounds(bounds, padding)
                .map(|_| ())
                .map_err(FfiError::from)
        })??;
        Ok(())
    }

    /// Pans the map by logical pixel drag delta `(dx_px, dy_px)`.
    pub fn pan_by(&self, dx_px: f64, dy_px: f64) -> Result<(), FfiError> {
        if !dx_px.is_finite() || !dy_px.is_finite() {
            return Err(FfiError::InvalidNumber("pan_delta"));
        }
        self.runtime.handle().call_blocking(move |map| {
            let cur = read_camera_state(map);
            let next_center = pan_center_for_delta(
                LatLon::new(cur.latitude, cur.longitude),
                cur.zoom,
                cur.bearing_deg,
                dx_px,
                dy_px,
            );
            map.jump_to(CameraOptions {
                center: Some(next_center),
                ..CameraOptions::default()
            })
            .map_err(FfiError::from)
        })??;
        Ok(())
    }

    /// Switches the root map projection (`Mercator`, `Globe`, or `VerticalPerspective`) while
    /// preserving the current style sources and layers.
    pub fn set_projection(&self, projection: MapProjection) -> Result<(), FfiError> {
        let spec = projection.to_spec();
        self.runtime.handle().call_blocking(move |map| {
            if projection == MapProjection::Mercator {
                map.set_navigation_mode(NavigationMode::Constrained).ok();
            }
            drop(map.set_projection(Some(spec)));
        })?;
        Ok(())
    }

    /// Sets viewport padding in logical pixels, shifting the apparent camera center (for example,
    /// bottom-sheet clearance or bottom-third Course-Up driving view).
    pub fn set_padding(
        &self,
        top: f64,
        right: f64,
        bottom: f64,
        left: f64,
    ) -> Result<(), FfiError> {
        if ![top, right, bottom, left]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
        {
            return Err(FfiError::InvalidNumber("padding"));
        }
        self.runtime.handle().call_blocking(move |map| {
            map.set_padding(EdgeInsets {
                top,
                bottom,
                left,
                right,
            });
        })?;
        Ok(())
    }

    /// Drags the map so the surface point under `(from_x, from_y)` moves under `(to_x, to_y)`,
    /// handling free-globe, constrained globe, pitched Mercator, and off-limb drags cleanly.
    pub fn drag_screen(
        &self,
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
    ) -> Result<(), FfiError> {
        if ![from_x, from_y, to_x, to_y].iter().all(|v| v.is_finite()) {
            return Err(FfiError::InvalidNumber("drag_screen"));
        }
        self.runtime.handle().call_blocking(move |map| {
            if map.view_state().navigation_mode() == NavigationMode::FreeGlobe {
                let _ = map.drag_globe(
                    cgmath::Point2::new(from_x, from_y),
                    cgmath::Point2::new(to_x, to_y),
                );
                return Ok::<(), FfiError>(());
            }
            let cur = read_camera_state(map);
            let before = map.context().unproject_pixel([from_x, from_y]);
            let after = map.context().unproject_pixel([to_x, to_y]);
            let next_center = match (before, after) {
                (Some(orig), Some(dest)) => {
                    let dlat = orig.latitude - dest.latitude;
                    let dlon =
                        ((orig.longitude - dest.longitude) + 540.0).rem_euclid(360.0) - 180.0;
                    let lat = (cur.latitude + dlat).clamp(-MERCATOR_LAT_LIMIT, MERCATOR_LAT_LIMIT);
                    let lon = (cur.longitude + dlon + 540.0).rem_euclid(360.0) - 180.0;
                    LatLon::new(lat, lon)
                }
                _ => pan_center_for_delta(
                    LatLon::new(cur.latitude, cur.longitude),
                    cur.zoom,
                    cur.bearing_deg,
                    to_x - from_x,
                    to_y - from_y,
                ),
            };
            map.jump_to(CameraOptions {
                center: Some(next_center),
                ..CameraOptions::default()
            })
            .map_err(FfiError::from)
        })??;
        Ok(())
    }

    /// Zooms by `delta_zoom` while keeping the ground point under logical pixel `(anchor_x, anchor_y)`
    /// fixed when unprojection succeeds.
    pub fn zoom_by(&self, delta_zoom: f64, anchor_x: f64, anchor_y: f64) -> Result<(), FfiError> {
        if !delta_zoom.is_finite() || !anchor_x.is_finite() || !anchor_y.is_finite() {
            return Err(FfiError::InvalidNumber("zoom_by"));
        }
        self.runtime.handle().call_blocking(move |map| {
            if map.view_state().navigation_mode() == NavigationMode::FreeGlobe {
                let _ = map.zoom_globe(cgmath::Point2::new(anchor_x, anchor_y), delta_zoom);
                return Ok::<(), FfiError>(());
            }
            let cur = read_camera_state(map);
            let target_zoom = (cur.zoom + delta_zoom).clamp(0.0, 22.0);
            let before = map.context().unproject_pixel([anchor_x, anchor_y]);
            map.jump_to(CameraOptions {
                zoom: Some(target_zoom),
                ..CameraOptions::default()
            })
            .map_err(FfiError::from)?;
            if let (Some(orig), Some(after)) =
                (before, map.context().unproject_pixel([anchor_x, anchor_y]))
            {
                let cur_after = read_camera_state(map);
                let orig_m = orig.to_mercator();
                let after_m = after.to_mercator();
                let center_m = LatLon::new(cur_after.latitude, cur_after.longitude).to_mercator();
                let corrected = LatLon::from_mercator(cgmath::Point2::new(
                    (center_m.x + (orig_m.x - after_m.x)).rem_euclid(1.0),
                    (center_m.y + (orig_m.y - after_m.y)).clamp(0.0, 1.0),
                ));
                let lat = corrected
                    .latitude
                    .clamp(-MERCATOR_LAT_LIMIT, MERCATOR_LAT_LIMIT);
                let lon = (corrected.longitude + 180.0).rem_euclid(360.0) - 180.0;
                map.jump_to(CameraOptions {
                    center: Some(LatLon::new(lat, lon)),
                    ..CameraOptions::default()
                })
                .map_err(FfiError::from)?;
            }
            Ok::<(), FfiError>(())
        })??;
        Ok(())
    }

    /// Rotates camera bearing by `delta_bearing_deg` degrees clockwise.
    pub fn rotate_by(&self, delta_bearing_deg: f64) -> Result<(), FfiError> {
        if !delta_bearing_deg.is_finite() {
            return Err(FfiError::InvalidNumber("delta_bearing_deg"));
        }
        self.runtime.handle().call_blocking(move |map| {
            let cur = read_camera_state(map);
            let next = (cur.bearing_deg + delta_bearing_deg + 180.0).rem_euclid(360.0) - 180.0;
            map.jump_to(CameraOptions {
                bearing: Some(Deg(next)),
                ..CameraOptions::default()
            })
            .map_err(FfiError::from)
        })??;
        Ok(())
    }

    /// Adjusts camera pitch by `delta_pitch_deg` degrees.
    pub fn pitch_by(&self, delta_pitch_deg: f64) -> Result<(), FfiError> {
        if !delta_pitch_deg.is_finite() {
            return Err(FfiError::InvalidNumber("delta_pitch_deg"));
        }
        self.runtime.handle().call_blocking(move |map| {
            let cur = read_camera_state(map);
            let next = (cur.pitch_deg + delta_pitch_deg).clamp(0.0, 85.0);
            map.jump_to(CameraOptions {
                pitch: Some(Deg(next)),
                ..CameraOptions::default()
            })
            .map_err(FfiError::from)
        })??;
        Ok(())
    }

    /// Unprojects logical screen pixel `(x_px, y_px)` to geographic `(latitude, longitude)`.
    pub fn screen_to_lat_lon(&self, x_px: f64, y_px: f64) -> Result<Option<(f64, f64)>, FfiError> {
        if !x_px.is_finite() || !y_px.is_finite() {
            return Err(FfiError::InvalidNumber("screen_point"));
        }
        Ok(self.runtime.handle().call_blocking(move |map| {
            map.context()
                .unproject_pixel([x_px, y_px])
                .map(|ll| (ll.latitude, ll.longitude))
        })?)
    }
}
