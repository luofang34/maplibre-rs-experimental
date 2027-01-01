//! Singularity-free `SO(3)` free-globe camera ABI (`GlobePose` pan, pinch, orbit, and render).

use cgmath::{Deg, InnerSpace, Matrix3, Point2, Quaternion, Rad, Vector3};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    projection::globe::{
        camera::GlobeCameraState,
        interaction::{pan_camera_by_pixels, pan_surface_location},
        lat_lon_to_unit_sphere, scale, unit_sphere_to_lat_lon,
    },
    render::view_state::{GlobePose, NavigationMode, ViewState},
};

use super::*;

const MERCATOR_LAT_LIMIT: f64 = 85.051_128_779_806_59;
const INNER_DISK_HORIZON_FRAC: f64 = 0.90;

/// Singularity-free `SO(3)` free-globe camera pose shared across the C ABI.
/// Mirrors `MaplibreVisionOSGlobePose` in `maplibre_visionos.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaplibreVisionOSGlobePose {
    pub target_x: f64,
    pub target_y: f64,
    pub target_z: f64,
    pub target_elevation_meters: f64,
    pub orient_w: f64,
    pub orient_x: f64,
    pub orient_y: f64,
    pub orient_z: f64,
    pub distance_meters: f64,
    pub center_lat: f64,
    pub center_lon: f64,
    pub style_zoom: f64,
    pub pitch_deg: f64,
    pub bearing_deg: f64,
    pub equatorial_zoom: f64,
}

impl MaplibreVisionOSGlobePose {
    pub(super) fn to_globe_pose(self) -> GlobePose {
        GlobePose {
            target: [self.target_x, self.target_y, self.target_z],
            target_elevation_meters: self.target_elevation_meters,
            orientation: [self.orient_w, self.orient_x, self.orient_y, self.orient_z],
            distance_meters: self.distance_meters,
        }
    }

    pub(crate) fn exact_eq(&self, other: &Self) -> bool {
        let eq = |a: f64, b: f64| super::norm_f64_bits(a) == super::norm_f64_bits(b);
        eq(self.target_x, other.target_x)
            && eq(self.target_y, other.target_y)
            && eq(self.target_z, other.target_z)
            && eq(self.target_elevation_meters, other.target_elevation_meters)
            && eq(self.orient_w, other.orient_w)
            && eq(self.orient_x, other.orient_x)
            && eq(self.orient_y, other.orient_y)
            && eq(self.orient_z, other.orient_z)
            && eq(self.distance_meters, other.distance_meters)
    }
}

pub(super) fn export_pose(view_state: &ViewState) -> Option<MaplibreVisionOSGlobePose> {
    let pose = view_state.globe_pose()?;
    let pv = view_state.pose_view()?;
    let equatorial_zoom = scale::style_zoom(pv.radius_pixels, 0.0);
    Some(MaplibreVisionOSGlobePose {
        target_x: pose.target[0],
        target_y: pose.target[1],
        target_z: pose.target[2],
        target_elevation_meters: pose.target_elevation_meters,
        orient_w: pose.orientation[0],
        orient_x: pose.orientation[1],
        orient_y: pose.orientation[2],
        orient_z: pose.orientation[3],
        distance_meters: pose.distance_meters,
        center_lat: pv.center.latitude,
        center_lon: pv.center.longitude,
        style_zoom: pv.style_zoom,
        pitch_deg: pv.pitch_degrees,
        bearing_deg: pv.bearing_degrees,
        equatorial_zoom,
    })
}

pub(super) fn ensure_free_globe(map: &mut HeadlessMap) {
    map.clear_external_view();
    map.set_navigation_mode(NavigationMode::FreeGlobe).ok();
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

fn try_anchor_pan_free(
    map: &mut HeadlessMap,
    anchor: LatLon,
    anchor_elev_m: f64,
    to_px: Point2<f64>,
) -> bool {
    let Ok(init_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        return false;
    };
    if !inside_inner_disk(&init_cam, to_px) || init_cam.is_location_occluded(anchor) {
        return false;
    }
    let Some(saved) = map.view_state().globe_pose() else {
        return false;
    };
    let anchor_unit = lat_lon_to_unit_sphere(anchor);
    for _ in 0..6 {
        let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
            break;
        };
        if cam.is_location_occluded(anchor) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let projected = cam.location_to_screen(anchor, anchor_elev_m);
        if (projected.x - to_px.x).hypot(projected.y - to_px.y) < 0.05 {
            break;
        }
        let Some(under) = cam
            .screen_point_to_location_at(to_px, anchor_elev_m)
            .or_else(|| cam.screen_point_to_location(to_px))
        else {
            map.restore_globe_pose(saved).ok();
            return false;
        };
        if !apply_so3_turn(map, lat_lon_to_unit_sphere(under), anchor_unit) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
    }
    let Ok(end_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        map.restore_globe_pose(saved).ok();
        return false;
    };
    let end_px = end_cam.location_to_screen(anchor, anchor_elev_m);
    if end_cam.is_location_occluded(anchor) || (end_px.x - to_px.x).hypot(end_px.y - to_px.y) > 4.0
    {
        map.restore_globe_pose(saved).ok();
        return false;
    }
    true
}

fn try_anchor_pan_north_locked(
    map: &mut HeadlessMap,
    anchor: LatLon,
    anchor_elev_m: f64,
    to_px: Point2<f64>,
    (saved_dist, saved_elev, saved_pitch, saved_roll): (f64, f64, f64, f64),
) -> bool {
    let Ok(init_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        return false;
    };
    let Some(init_pv) = map.view_state().pose_view() else {
        return false;
    };
    if init_pv.center.latitude.abs() >= 72.0
        || !inside_inner_disk(&init_cam, to_px)
        || init_cam.is_location_occluded(anchor)
    {
        return false;
    }
    let Some(saved) = map.view_state().globe_pose() else {
        return false;
    };
    let anchor_unit = lat_lon_to_unit_sphere(anchor);
    for _ in 0..6 {
        let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
            break;
        };
        if cam.is_location_occluded(anchor) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let projected = cam.location_to_screen(anchor, anchor_elev_m);
        if (projected.x - to_px.x).hypot(projected.y - to_px.y) < 0.05 {
            break;
        }
        let Some(under) = cam
            .screen_point_to_location_at(to_px, anchor_elev_m)
            .or_else(|| cam.screen_point_to_location(to_px))
        else {
            map.restore_globe_pose(saved).ok();
            return false;
        };
        if !apply_so3_turn(map, lat_lon_to_unit_sphere(under), anchor_unit) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let Some(next_pv) = map.view_state().pose_view() else {
            map.restore_globe_pose(saved).ok();
            return false;
        };
        let bearing_jump = next_pv.bearing_degrees.rem_euclid(360.0);
        if next_pv.center.latitude.abs() >= 72.0 || (90.0..=270.0).contains(&bearing_jump) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let aligned = pose_from_north_locked_center(
            next_pv.center,
            saved_pitch,
            saved_roll,
            saved_dist,
            saved_elev,
        );
        if map.restore_globe_pose(aligned).is_err() {
            map.restore_globe_pose(saved).ok();
            return false;
        }
    }
    let Ok(end_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        map.restore_globe_pose(saved).ok();
        return false;
    };
    let end_px = end_cam.location_to_screen(anchor, anchor_elev_m);
    if end_cam.is_location_occluded(anchor) || (end_px.x - to_px.x).hypot(end_px.y - to_px.y) > 4.0
    {
        map.restore_globe_pose(saved).ok();
        return false;
    }
    true
}

/// `anchor` is the ground point held under the finger and its elevation in metres, when the
/// drag started on one.
pub(super) fn pan_globe_impl(
    map: &mut HeadlessMap,
    anchor: Option<(LatLon, f64)>,
    from_px: Point2<f64>,
    to_px: Point2<f64>,
    north_locked: bool,
    started_on_globe: bool,
) -> Option<(MaplibreVisionOSGlobePose, bool)> {
    ensure_free_globe(map);
    if !north_locked {
        if let Some((anchor, anchor_elev_m)) = anchor
            && try_anchor_pan_free(map, anchor, anchor_elev_m, to_px)
        {
            return export_pose(map.view_state()).map(|p| (p, true));
        }
        let cam = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;
        let ok = if started_on_globe {
            let (Some(grabbed), Some(under)) = (
                pan_surface_location(&cam, from_px),
                pan_surface_location(&cam, to_px),
            ) else {
                return None;
            };
            apply_so3_turn(
                map,
                lat_lon_to_unit_sphere(under),
                lat_lon_to_unit_sphere(grabbed),
            )
        } else {
            let center_px =
                cam.location_to_screen(cam.center(), map.view_state().center_elevation());
            let target_px = center_px + (to_px - from_px);
            let (Some(grabbed), Some(under)) = (
                pan_surface_location(&cam, center_px),
                pan_surface_location(&cam, target_px),
            ) else {
                return None;
            };
            apply_so3_turn(
                map,
                lat_lon_to_unit_sphere(under),
                lat_lon_to_unit_sphere(grabbed),
            )
        };
        return ok
            .then(|| export_pose(map.view_state()).map(|p| (p, false)))
            .flatten();
    }

    let saved_pose = map.view_state().globe_pose()?;
    let saved_pv = map.view_state().pose_view()?;
    let locked_params = (
        saved_pose.distance_meters,
        saved_pose.target_elevation_meters,
        saved_pv.pitch_degrees,
        saved_pv.roll_degrees,
    );
    if let Some((anchor, anchor_elev_m)) = anchor
        && try_anchor_pan_north_locked(map, anchor, anchor_elev_m, to_px, locked_params)
    {
        return export_pose(map.view_state()).map(|p| (p, true));
    }
    let cam = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;
    let center_px = cam.location_to_screen(cam.center(), map.view_state().center_elevation());
    let update = pan_camera_by_pixels(&cam, to_px, center_px, to_px - from_px)?;
    let next = pose_from_north_locked_center(
        update.center,
        saved_pv.pitch_degrees,
        saved_pv.roll_degrees,
        saved_pose.distance_meters,
        saved_pose.target_elevation_meters,
    );
    map.restore_globe_pose(next).ok()?;
    export_pose(map.view_state()).map(|p| (p, false))
}

pub(super) fn orbit_globe_impl(
    map: &mut HeadlessMap,
    delta_bearing_deg: f64,
    delta_pitch_deg: f64,
    max_pitch_deg: f64,
) -> Option<MaplibreVisionOSGlobePose> {
    ensure_free_globe(map);
    let pose = map.view_state().globe_pose()?;
    let pv = map.view_state().pose_view()?;
    let max_pitch = max_pitch_deg.clamp(0.0, 89.0);
    let target_pitch = (pv.pitch_degrees + delta_pitch_deg).clamp(0.0, max_pitch);
    let actual_dp = target_pitch - pv.pitch_degrees;
    map.orbit_globe_pose(
        pose,
        Rad(delta_bearing_deg.to_radians()),
        Rad(actual_dp.to_radians()),
    )
    .ok()?;
    let _ = unit_sphere_to_lat_lon;
    export_pose(map.view_state())
}

mod ffi;
mod zoom;
pub use ffi::*;
pub(super) use zoom::zoom_globe_impl;

#[cfg(test)]
pub(super) mod tests;
