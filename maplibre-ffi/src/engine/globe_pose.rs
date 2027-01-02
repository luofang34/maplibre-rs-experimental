//! Singularity-free `SO(3)` free-globe camera navigation, ground-anchored pan/zoom, north-locked
//! orbit, and smooth snap ramps ported from `apple/visionos` into shared safe Rust.

mod pan;
mod zoom;

use cgmath::{Deg, InnerSpace, Matrix3, Point2, Quaternion, Rad, Vector3};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    projection::{
        globe::{camera::GlobeCameraState, lat_lon_to_unit_sphere},
        ProjectionType,
    },
    render::view_state::{CameraOptions, GlobePose, NavigationMode},
};

use super::MapEngine;
use crate::types::FfiError;

const MERCATOR_LAT_LIMIT: f64 = 85.051_128_779_806_59;
const INNER_DISK_HORIZON_FRAC: f64 = 0.90;

fn is_globe_projection(map: &HeadlessMap) -> bool {
    if map.view_state().navigation_mode() == NavigationMode::FreeGlobe
        || map.view_state().globe_pose().is_some()
    {
        return true;
    }
    matches!(
        map.context()
            .style
            .projection
            .as_ref()
            .map(|p| &p.projection_type),
        Some(ProjectionType::Globe | ProjectionType::VerticalPerspective)
    )
}

fn try_enter_free_globe(map: &mut HeadlessMap) -> bool {
    if !matches!(
        map.context()
            .style
            .projection
            .as_ref()
            .map(|p| &p.projection_type),
        Some(ProjectionType::VerticalPerspective)
    ) {
        return false;
    }
    map.clear_external_view();
    map.set_navigation_mode(NavigationMode::FreeGlobe).is_ok()
        && map.view_state().globe_pose().is_some()
}

fn shortest_signed_angle_deg(from: f64, to: f64) -> f64 {
    (to - from + 540.0).rem_euclid(360.0) - 180.0
}

fn wrap_bearing_deg(raw: f64) -> f64 {
    (raw + 180.0).rem_euclid(360.0) - 180.0
}

fn inside_inner_disk(camera: &GlobeCameraState, px: Point2<f64>) -> bool {
    let origin = camera.camera_position();
    let distance = origin.magnitude();
    if distance <= 1.0 {
        return camera.is_point_on_map_surface(px);
    }
    let up = origin / distance;
    let Some(dir) = camera.ray_direction_from_pixel(px) else {
        return false;
    };
    let forward = -dir.dot(up);
    let lateral = dir + up * forward;
    let lateral_len = lateral.magnitude();
    if lateral_len < 1e-12 {
        return forward > 0.0;
    }
    let angle = lateral_len.atan2(forward);
    let horizon_angle = (1.0 / distance).asin();
    angle < horizon_angle * INNER_DISK_HORIZON_FRAC
}

fn apply_so3_turn(map: &mut HeadlessMap, from_unit: Vector3<f64>, to_unit: Vector3<f64>) -> bool {
    let Some(pose) = map.view_state().globe_pose() else {
        return false;
    };
    let from_n = from_unit.magnitude2();
    let to_n = to_unit.magnitude2();
    if from_n < 1e-24 || to_n < 1e-24 {
        return false;
    }
    let from = from_unit / from_n.sqrt();
    let to = to_unit / to_n.sqrt();
    if (from - to).magnitude2() < 1e-24 {
        return true;
    }
    let turn = Quaternion::from_arc(from, to, None);
    let target = (turn * Vector3::from(pose.target)).normalize();
    let orient = Quaternion::new(
        pose.orientation[0],
        pose.orientation[1],
        pose.orientation[2],
        pose.orientation[3],
    );
    let next_orient = (orient * turn.conjugate()).normalize();
    let next_pose = GlobePose {
        target: target.into(),
        target_elevation_meters: pose.target_elevation_meters,
        orientation: [
            next_orient.s,
            next_orient.v.x,
            next_orient.v.y,
            next_orient.v.z,
        ],
        distance_meters: pose.distance_meters,
    };
    map.restore_globe_pose(next_pose).is_ok()
}

fn pose_from_north_locked_center(
    center: LatLon,
    pitch_deg: f64,
    roll_deg: f64,
    distance_meters: f64,
    target_elevation_meters: f64,
) -> GlobePose {
    let clamped = LatLon::new(
        center
            .latitude
            .clamp(-MERCATOR_LAT_LIMIT, MERCATOR_LAT_LIMIT),
        center.longitude,
    );
    let rot = Matrix3::from_angle_z(Deg(roll_deg))
        * Matrix3::from_angle_x(Deg(-pitch_deg))
        * Matrix3::from_angle_x(Deg(clamped.latitude))
        * Matrix3::from_angle_y(Deg(-clamped.longitude));
    let q = Quaternion::from(rot).normalize();
    GlobePose {
        target: lat_lon_to_unit_sphere(clamped).into(),
        target_elevation_meters,
        orientation: [q.s, q.v.x, q.v.y, q.v.z],
        distance_meters,
    }
}

fn orbit_globe_impl(
    map: &mut HeadlessMap,
    delta_bearing_deg: f64,
    delta_pitch_deg: f64,
    max_pitch_deg: f64,
    north_locked: bool,
) -> Result<(), FfiError> {
    let max_pitch = max_pitch_deg.clamp(0.0, 89.0);
    if !try_enter_free_globe(map) {
        let view = map.view_state();
        let cur_bearing = Deg::from(view.camera().get_bearing()).0;
        let cur_pitch = Deg::from(view.camera().get_pitch()).0;
        let next_bearing = if north_locked {
            0.0
        } else {
            wrap_bearing_deg(cur_bearing + delta_bearing_deg)
        };
        let next_pitch = (cur_pitch + delta_pitch_deg).clamp(0.0, max_pitch);
        return map
            .jump_to(CameraOptions {
                bearing: Some(Deg(next_bearing)),
                pitch: Some(Deg(next_pitch)),
                ..CameraOptions::default()
            })
            .map(|_| ())
            .map_err(FfiError::from);
    }
    let (Some(pose), Some(pv)) = (map.view_state().globe_pose(), map.view_state().pose_view())
    else {
        return Ok(());
    };
    let target_pitch = (pv.pitch_degrees + delta_pitch_deg).clamp(0.0, max_pitch);
    if north_locked {
        let aligned = pose_from_north_locked_center(
            pv.center,
            target_pitch,
            pv.roll_degrees,
            pose.distance_meters,
            pose.target_elevation_meters,
        );
        map.restore_globe_pose(aligned).ok();
    } else {
        let actual_dp = target_pitch - pv.pitch_degrees;
        map.orbit_globe_pose(
            pose,
            Rad(delta_bearing_deg.to_radians()),
            Rad(actual_dp.to_radians()),
        )
        .ok();
    }
    Ok(())
}

impl MapEngine {
    /// Raycasts logical screen pixel `(x_px, y_px)` onto the globe or loaded DEM ground surface,
    /// returning `(latitude, longitude, elevation_meters)` when intersecting the map surface.
    pub fn screen_to_ground(
        &self,
        x_px: f64,
        y_px: f64,
    ) -> Result<Option<(f64, f64, f64)>, FfiError> {
        if !x_px.is_finite() || !y_px.is_finite() {
            return Err(FfiError::InvalidNumber("screen_to_ground"));
        }
        Ok(self.runtime.handle().call_blocking(move |map| {
            if !is_globe_projection(map) {
                return map
                    .context()
                    .unproject_pixel([x_px, y_px])
                    .map(|ll| (ll.latitude, ll.longitude, 0.0));
            }
            let view_state = map.view_state();
            let camera = maplibre::render::projection::globe_camera_for_view(view_state).ok()?;
            let px = Point2::new(x_px, y_px);
            if !camera.is_point_on_map_surface(px) {
                return None;
            }
            let base_elev = view_state.center_elevation();
            let loc0 = camera
                .screen_point_to_location_at(px, base_elev)
                .or_else(|| camera.screen_point_to_location(px))?;
            if let Some(dem) = map.context().loaded_ground_cached(loc0) {
                let refined = camera.screen_point_to_location_at(px, dem).unwrap_or(loc0);
                Some((refined.latitude, refined.longitude, dem))
            } else {
                Some((loc0.latitude, loc0.longitude, base_elev))
            }
        })?)
    }

    /// Pans the map with singularity-free `SO(3)` ground-anchor tracking and optional north lock.
    /// Returns whether the original ground anchor stayed locked under the pointer.
    #[expect(
        clippy::too_many_arguments,
        reason = "Matches the cross-platform ground-anchored globe pan signature"
    )]
    pub fn pan_globe(
        &self,
        anchor: Option<(f64, f64, f64)>,
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
        north_locked: bool,
        started_on_globe: bool,
    ) -> Result<bool, FfiError> {
        if ![from_x, from_y, to_x, to_y].iter().all(|v| v.is_finite()) {
            return Err(FfiError::InvalidNumber("pan_globe"));
        }
        let anchor_ll = match anchor {
            Some((lat, lon, elev)) => {
                if !lat.is_finite() || !lon.is_finite() || !elev.is_finite() {
                    return Err(FfiError::InvalidNumber("pan_globe.anchor"));
                }
                Some((LatLon::new(lat, lon), elev))
            }
            None => None,
        };
        let from_px = Point2::new(from_x, from_y);
        let to_px = Point2::new(to_x, to_y);
        self.runtime.handle().call_blocking(move |map| {
            if try_enter_free_globe(map) {
                Ok(pan::pan_globe_impl(
                    map,
                    anchor_ll,
                    from_px,
                    to_px,
                    north_locked,
                    started_on_globe,
                ))
            } else {
                pan::pan_mercator_impl(map, anchor_ll, from_px, to_px, north_locked)
            }
        })?
    }

    /// Zooms by `scale_factor` anchored around logical pixel `(anchor_x, anchor_y)`, preserving
    /// north lock when requested.
    #[expect(
        clippy::too_many_arguments,
        reason = "Matches the cross-platform anchored globe zoom signature"
    )]
    pub fn zoom_globe(
        &self,
        anchor_x: f64,
        anchor_y: f64,
        scale_factor: f64,
        min_zoom: f64,
        max_zoom: f64,
        max_pitch_deg: f64,
        north_locked: bool,
    ) -> Result<(), FfiError> {
        if ![
            anchor_x,
            anchor_y,
            scale_factor,
            min_zoom,
            max_zoom,
            max_pitch_deg,
        ]
        .iter()
        .all(|v| v.is_finite())
        {
            return Err(FfiError::InvalidNumber("zoom_globe"));
        }
        let pixel = Point2::new(anchor_x, anchor_y);
        self.runtime.handle().call_blocking(move |map| {
            if try_enter_free_globe(map) {
                zoom::zoom_globe_impl(
                    map,
                    pixel,
                    scale_factor,
                    (min_zoom, max_zoom),
                    max_pitch_deg,
                    north_locked,
                );
                Ok(())
            } else {
                zoom::zoom_mercator_impl(
                    map,
                    pixel,
                    scale_factor,
                    (min_zoom, max_zoom),
                    max_pitch_deg,
                    north_locked,
                )
            }
        })??;
        Ok(())
    }

    /// Orbits bearing/pitch around the live `SO(3)` target without pole singularity, holding true
    /// north when `north_locked` is enabled.
    pub fn orbit_globe(
        &self,
        delta_bearing_deg: f64,
        delta_pitch_deg: f64,
        max_pitch_deg: f64,
        north_locked: bool,
    ) -> Result<(), FfiError> {
        if ![delta_bearing_deg, delta_pitch_deg, max_pitch_deg]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(FfiError::InvalidNumber("orbit_globe"));
        }
        self.runtime.handle().call_blocking(move |map| {
            orbit_globe_impl(
                map,
                delta_bearing_deg,
                delta_pitch_deg,
                max_pitch_deg,
                north_locked,
            )
        })??;
        Ok(())
    }

    /// Smoothly steps camera bearing and/or pitch toward target angles by `fraction` in `[0, 1]`.
    #[expect(
        clippy::too_many_arguments,
        reason = "Matches the cross-platform bearing/pitch snap ramp signature"
    )]
    pub fn snap_globe_toward(
        &self,
        snap_bearing: bool,
        target_bearing_deg: f64,
        snap_pitch: bool,
        target_pitch_deg: f64,
        fraction: f64,
        max_pitch_deg: f64,
        lock_north: bool,
    ) -> Result<(), FfiError> {
        if ![
            target_bearing_deg,
            target_pitch_deg,
            fraction,
            max_pitch_deg,
        ]
        .iter()
        .all(|v| v.is_finite())
        {
            return Err(FfiError::InvalidNumber("snap_globe_toward"));
        }
        let frac = fraction.clamp(0.0, 1.0);
        let max_pitch = max_pitch_deg.clamp(0.0, 89.0);
        self.runtime.handle().call_blocking(move |map| {
            let cur = super::camera::read_camera_state(map);
            let db = if snap_bearing {
                shortest_signed_angle_deg(cur.bearing_deg, target_bearing_deg) * frac
            } else {
                0.0
            };
            let dp = if snap_pitch {
                (target_pitch_deg.clamp(0.0, max_pitch) - cur.pitch_deg) * frac
            } else {
                0.0
            };
            let exact_lock = lock_north && snap_bearing && frac >= 1.0;
            orbit_globe_impl(map, db, dp, max_pitch, exact_lock)
        })??;
        Ok(())
    }
}
