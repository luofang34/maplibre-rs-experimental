//! Physical-distance anchored pinch zoom for free-globe `SO(3)` and Mercator poses.

use cgmath::{Deg, InnerSpace, Point2, Rad};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    projection::globe::{camera::GlobeCameraState, lat_lon_to_unit_sphere, scale},
    render::view_state::{CameraOptions, GlobePose},
};

use super::{apply_so3_turn, pose_from_north_locked_center, MERCATOR_LAT_LIMIT};
use crate::types::FfiError;

fn pick_zoom_anchor(
    cam: &GlobeCameraState,
    pixel: Point2<f64>,
    anchor_elev: f64,
) -> Option<LatLon> {
    let origin = cam.camera_position();
    let dist_radii = origin.magnitude();
    let can_anchor = if dist_radii > 1.0 {
        let up = origin / dist_radii;
        cam.ray_direction_from_pixel(pixel).is_some_and(|dir| {
            let forward = -dir.dot(up);
            let lateral = (dir + up * forward).magnitude();
            lateral.atan2(forward) < (1.0 / dist_radii).asin() * 0.95
        })
    } else {
        true
    };
    can_anchor
        .then(|| {
            cam.screen_point_to_location_at(pixel, anchor_elev)
                .or_else(|| cam.screen_point_to_location(pixel))
        })
        .flatten()
}

fn pin_zoom_anchor(
    map: &mut HeadlessMap,
    anchor_loc: LatLon,
    anchor_elev: f64,
    pixel: Point2<f64>,
    next_dist: f64,
    north_locked: bool,
) {
    let anchor_unit = lat_lon_to_unit_sphere(anchor_loc);
    let before_pin = map.view_state().globe_pose();
    let post_pv = map.view_state().pose_view();
    for _ in 0..6 {
        let Ok(cur_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state())
        else {
            break;
        };
        let proj = cur_cam.location_to_screen(anchor_loc, anchor_elev);
        if (proj.x - pixel.x).hypot(proj.y - pixel.y) < 0.05 {
            break;
        }
        let Some(under) = cur_cam
            .screen_point_to_location_at(pixel, anchor_elev)
            .or_else(|| cur_cam.screen_point_to_location(pixel))
        else {
            break;
        };
        if !apply_so3_turn(map, lat_lon_to_unit_sphere(under), anchor_unit) {
            break;
        }
        if north_locked
            && let (Some(npv), Some(opv)) = (map.view_state().pose_view(), post_pv)
            && let Some(cur_p) = map.view_state().globe_pose()
        {
            let aligned = pose_from_north_locked_center(
                npv.center,
                opv.pitch_degrees,
                opv.roll_degrees,
                next_dist,
                cur_p.target_elevation_meters,
            );
            map.restore_globe_pose(aligned).ok();
        }
    }
    if let Ok(end_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state())
        && end_cam.is_location_occluded(anchor_loc)
        && let Some(prev) = before_pin
    {
        map.restore_globe_pose(prev).ok();
    }
}

pub(super) fn zoom_globe_impl(
    map: &mut HeadlessMap,
    pixel: Point2<f64>,
    scale_factor: f64,
    (min_zoom, max_zoom): (f64, f64),
    max_pitch_deg: f64,
    north_locked: bool,
) {
    let (Some(pose), Some(pv)) = (map.view_state().globe_pose(), map.view_state().pose_view())
    else {
        return;
    };
    let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        return;
    };
    let anchor_elev = map.view_state().center_elevation();
    let anchor = pick_zoom_anchor(&cam, pixel, anchor_elev);
    let vs = map.view_state();
    let camera_to_center = vs.height() * 0.5 / (vs.field_of_view().0 * 0.5).tan();
    let body_r = vs.body().radius_meters;
    let min_dist = camera_to_center / scale::radius_pixels(max_zoom, 0.0) * body_r;
    let max_dist = camera_to_center / scale::radius_pixels(min_zoom, 0.0) * body_r;
    let (lo_dist, hi_dist) = (min_dist.min(max_dist), min_dist.max(max_dist));
    let next_dist = (pose.distance_meters / scale_factor.max(1e-4)).clamp(lo_dist, hi_dist);
    let clamped_max_pitch = max_pitch_deg.clamp(0.0, 89.0);
    let scaled_pose = if north_locked {
        pose_from_north_locked_center(
            pv.center,
            pv.pitch_degrees.min(clamped_max_pitch),
            pv.roll_degrees,
            next_dist,
            pose.target_elevation_meters,
        )
    } else {
        GlobePose {
            distance_meters: next_dist,
            ..pose
        }
    };
    if map.restore_globe_pose(scaled_pose).is_err() {
        return;
    }
    if !north_locked && pv.pitch_degrees > clamped_max_pitch {
        let dp = clamped_max_pitch - pv.pitch_degrees;
        map.orbit_globe_pose(scaled_pose, Rad(0.0), Rad(dp.to_radians()))
            .ok();
    }
    if let Some(anchor_loc) = anchor
        && (!north_locked || pv.center.latitude.abs() < 84.5)
    {
        pin_zoom_anchor(map, anchor_loc, anchor_elev, pixel, next_dist, north_locked);
    }
}

pub(super) fn zoom_mercator_impl(
    map: &mut HeadlessMap,
    pixel: Point2<f64>,
    scale_factor: f64,
    (min_zoom, max_zoom): (f64, f64),
    max_pitch_deg: f64,
    north_locked: bool,
) -> Result<(), FfiError> {
    let view = map.view_state();
    let cur_zoom = view.zoom().value();
    let cur_pitch = Deg::from(view.camera().get_pitch()).0;
    let target_zoom = (cur_zoom + scale_factor.max(1e-4).log2()).clamp(min_zoom, max_zoom);
    let before = map.context().unproject_pixel([pixel.x, pixel.y]);
    map.jump_to(CameraOptions {
        zoom: Some(target_zoom),
        pitch: Some(Deg(cur_pitch.min(max_pitch_deg.clamp(0.0, 89.0)))),
        bearing: north_locked.then_some(Deg(0.0)),
        ..CameraOptions::default()
    })
    .map_err(FfiError::from)?;
    if let (Some(orig), Some(after)) = (before, map.context().unproject_pixel([pixel.x, pixel.y])) {
        let cur = map.view_state().center_lat_lon();
        let orig_m = orig.to_mercator();
        let after_m = after.to_mercator();
        let center_m = cur.to_mercator();
        let shifted = LatLon::from_mercator(Point2::new(
            (center_m.x + (orig_m.x - after_m.x)).rem_euclid(1.0),
            (center_m.y + (orig_m.y - after_m.y)).clamp(0.0, 1.0),
        ));
        map.jump_to(CameraOptions {
            center: Some(LatLon::new(
                shifted
                    .latitude
                    .clamp(-MERCATOR_LAT_LIMIT, MERCATOR_LAT_LIMIT),
                (shifted.longitude + 180.0).rem_euclid(360.0) - 180.0,
            )),
            bearing: north_locked.then_some(Deg(0.0)),
            ..CameraOptions::default()
        })
        .map_err(FfiError::from)?;
    }
    Ok(())
}
