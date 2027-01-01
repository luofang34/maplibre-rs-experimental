//! Physical-distance pinch zoom implementation for free-globe `SO(3)` poses.

use cgmath::{InnerSpace, Point2, Rad};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    projection::globe::{camera::GlobeCameraState, lat_lon_to_unit_sphere, scale},
    render::view_state::GlobePose,
};

use super::{
    apply_so3_turn, ensure_free_globe, export_pose, pose_from_north_locked_center,
    MaplibreVisionOSGlobePose,
};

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
            let cur_p = pose_from_north_locked_center(
                npv.center,
                opv.pitch_degrees,
                opv.roll_degrees,
                next_dist,
                cur_p.target_elevation_meters,
            );
            map.restore_globe_pose(cur_p).ok();
        }
    }
    if let Ok(end_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state())
        && end_cam.is_location_occluded(anchor_loc)
        && let Some(prev) = before_pin
    {
        map.restore_globe_pose(prev).ok();
    }
}

pub(in super::super) fn zoom_globe_impl(
    map: &mut HeadlessMap,
    pixel: Point2<f64>,
    scale_factor: f64,
    (min_eq_zoom, max_eq_zoom): (f64, f64),
    max_pitch_deg: f64,
    north_locked: bool,
) -> Option<MaplibreVisionOSGlobePose> {
    ensure_free_globe(map);
    let pose = map.view_state().globe_pose()?;
    let pv = map.view_state().pose_view()?;
    let cam = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;
    let anchor_elev = map.view_state().center_elevation();
    let anchor = pick_zoom_anchor(&cam, pixel, anchor_elev);

    let vs = map.view_state();
    let camera_to_center = vs.height() * 0.5 / (vs.field_of_view().0 * 0.5).tan();
    let body_r = vs.body().radius_meters;
    let min_dist = camera_to_center / scale::radius_pixels(max_eq_zoom, 0.0) * body_r;
    let max_dist = camera_to_center / scale::radius_pixels(min_eq_zoom, 0.0) * body_r;
    let (lo_dist, hi_dist) = (min_dist.min(max_dist), min_dist.max(max_dist));
    let next_dist = (pose.distance_meters / scale_factor.max(1e-4)).clamp(lo_dist, hi_dist);

    let mut scaled_pose = GlobePose {
        distance_meters: next_dist,
        ..pose
    };
    if north_locked {
        let clamped_pitch = pv.pitch_degrees.min(max_pitch_deg.clamp(0.0, 89.0));
        scaled_pose = pose_from_north_locked_center(
            pv.center,
            clamped_pitch,
            pv.roll_degrees,
            next_dist,
            pose.target_elevation_meters,
        );
    }
    if map.restore_globe_pose(scaled_pose).is_err() {
        return export_pose(map.view_state());
    }
    if !north_locked && pv.pitch_degrees > max_pitch_deg.clamp(0.0, 89.0) {
        let dp = max_pitch_deg.clamp(0.0, 89.0) - pv.pitch_degrees;
        map.orbit_globe_pose(scaled_pose, Rad(0.0), Rad(dp.to_radians()))
            .ok();
    }
    if let Some(anchor_loc) = anchor
        && (!north_locked || pv.center.latitude.abs() < 84.5)
    {
        pin_zoom_anchor(map, anchor_loc, anchor_elev, pixel, next_dist, north_locked);
    }
    export_pose(map.view_state())
}
