//! Ground-anchored free-globe and north-locked panning helpers.

use cgmath::{Deg, Point2};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    projection::globe::{
        interaction::{pan_camera_by_pixels, pan_surface_location},
        lat_lon_to_unit_sphere,
    },
    render::view_state::CameraOptions,
};

use super::{
    apply_so3_turn, ensure_free_globe, inside_inner_disk, pose_from_north_locked_center,
    MERCATOR_LAT_LIMIT,
};
use crate::types::FfiError;

fn anchor_converged(map: &HeadlessMap, anchor: LatLon, elev_m: f64, to_px: Point2<f64>) -> bool {
    let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        return false;
    };
    let end_px = cam.location_to_screen(anchor, elev_m);
    !cam.is_location_occluded(anchor) && (end_px.x - to_px.x).hypot(end_px.y - to_px.y) <= 4.0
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
    if anchor_converged(map, anchor, anchor_elev_m, to_px) {
        true
    } else {
        map.restore_globe_pose(saved).ok();
        false
    }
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
    if anchor_converged(map, anchor, anchor_elev_m, to_px) {
        true
    } else {
        map.restore_globe_pose(saved).ok();
        false
    }
}

fn pan_globe_free_fallback(
    map: &mut HeadlessMap,
    from_px: Point2<f64>,
    to_px: Point2<f64>,
    started_on_globe: bool,
) -> bool {
    let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        return false;
    };
    let (p_from, p_to) = if started_on_globe {
        (from_px, to_px)
    } else {
        let center_px = cam.location_to_screen(cam.center(), map.view_state().center_elevation());
        (center_px, center_px + (to_px - from_px))
    };
    let (Some(grabbed), Some(under)) = (
        pan_surface_location(&cam, p_from),
        pan_surface_location(&cam, p_to),
    ) else {
        return false;
    };
    apply_so3_turn(
        map,
        lat_lon_to_unit_sphere(under),
        lat_lon_to_unit_sphere(grabbed),
    )
}

pub(super) fn pan_globe_impl(
    map: &mut HeadlessMap,
    anchor: Option<(LatLon, f64)>,
    from_px: Point2<f64>,
    to_px: Point2<f64>,
    north_locked: bool,
    started_on_globe: bool,
) -> bool {
    ensure_free_globe(map);
    if !north_locked {
        if let Some((anchor_ll, elev)) = anchor
            && try_anchor_pan_free(map, anchor_ll, elev, to_px)
        {
            return true;
        }
        let _ = pan_globe_free_fallback(map, from_px, to_px, started_on_globe);
        return false;
    }

    let (Some(saved_pose), Some(saved_pv)) =
        (map.view_state().globe_pose(), map.view_state().pose_view())
    else {
        return false;
    };
    let locked_params = (
        saved_pose.distance_meters,
        saved_pose.target_elevation_meters,
        saved_pv.pitch_degrees,
        saved_pv.roll_degrees,
    );
    if let Some((anchor_ll, elev)) = anchor
        && try_anchor_pan_north_locked(map, anchor_ll, elev, to_px, locked_params)
    {
        return true;
    }
    if let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) {
        let center_px = cam.location_to_screen(cam.center(), map.view_state().center_elevation());
        if let Some(update) = pan_camera_by_pixels(&cam, to_px, center_px, to_px - from_px) {
            let next = pose_from_north_locked_center(
                update.center,
                saved_pv.pitch_degrees,
                saved_pv.roll_degrees,
                saved_pose.distance_meters,
                saved_pose.target_elevation_meters,
            );
            map.restore_globe_pose(next).ok();
        }
    }
    false
}

pub(super) fn pan_mercator_impl(
    map: &mut HeadlessMap,
    anchor: Option<(LatLon, f64)>,
    from_px: Point2<f64>,
    to_px: Point2<f64>,
    north_locked: bool,
) -> Result<bool, FfiError> {
    let view = map.view_state();
    let cur_center = view.center_lat_lon();
    let zoom = view.zoom().value();
    let bearing_deg = if north_locked {
        0.0
    } else {
        Deg::from(view.camera().get_bearing()).0
    };
    let (next_center, anchor_held) = match anchor {
        Some((orig, _)) => match map.context().unproject_pixel([to_px.x, to_px.y]) {
            Some(dest) => {
                let dlat = orig.latitude - dest.latitude;
                let dlon = ((orig.longitude - dest.longitude) + 540.0).rem_euclid(360.0) - 180.0;
                (
                    LatLon::new(
                        (cur_center.latitude + dlat).clamp(-MERCATOR_LAT_LIMIT, MERCATOR_LAT_LIMIT),
                        (cur_center.longitude + dlon + 540.0).rem_euclid(360.0) - 180.0,
                    ),
                    true,
                )
            }
            None => (
                super::super::camera::pan_center_for_delta(
                    cur_center,
                    zoom,
                    bearing_deg,
                    to_px.x - from_px.x,
                    to_px.y - from_px.y,
                ),
                false,
            ),
        },
        None => (
            super::super::camera::pan_center_for_delta(
                cur_center,
                zoom,
                bearing_deg,
                to_px.x - from_px.x,
                to_px.y - from_px.y,
            ),
            false,
        ),
    };
    map.jump_to(CameraOptions {
        center: Some(next_center),
        bearing: north_locked.then_some(Deg(0.0)),
        ..CameraOptions::default()
    })
    .map_err(FfiError::from)?;
    Ok(anchor_held)
}
