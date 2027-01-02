//! How large the drapes of a view are, and how many of them a frame draws.

use crate::{
    coords::{TileCoords, WorldTileCoords},
    render::{
        eventually::{Eventually, Eventually::Initialized},
        eye_covering::{DrapeView, MultiViewExtractCovering},
        projection::covering::eye_detail,
        view_state::ViewState,
    },
    style::Style,
    tcs::world::World,
    terrain::{
        drape_targets::TargetSpec,
        queue_system::{steady_cache, DrapeBudget},
        resources::{TerrainResources, TileDetail},
    },
};

#[derive(Default)]
struct DrapeSizeScratch {
    tiles: Vec<WorldTileCoords>,
    details: Vec<TileDetail>,
    prev_edges: Vec<Option<u32>>,
    edges: Vec<u32>,
    large: Vec<(f64, usize)>,
    last_tiles: Vec<WorldTileCoords>,
    last_view: DrapeView,
    last_drape_size: u32,
    last_pixel_ratio_bits: u32,
    last_steep_pitch: bool,
    has_populated: bool,
}

fn orbiting_screen_lod(
    style: &Style,
    view_state: &ViewState,
    world: &World,
    pixel_ratio: f64,
) -> Option<crate::projection::globe::covering_tiles::lod::LodContext> {
    use crate::projection::globe::covering_tiles::lod::LodContext;
    if !view_state.has_valid_perspective() {
        return None;
    }
    let resolved =
        crate::render::resolved_view::ResolvedFrameView::get_or_resolve(world, style, view_state)
            .ok()?;
    if let Some(camera) = resolved.globe_camera() {
        let half_fov = (0.5 * camera.field_of_view_degrees()).to_radians();
        let tan_half = half_fov.tan();
        if !tan_half.is_finite() || tan_half <= f64::EPSILON {
            return None;
        }
        let focal_px = 0.5 * resolved.viewport_size.1 * pixel_ratio / tan_half;
        return Some(LodContext::screen_resolution_focal(
            camera,
            focal_px,
            0.0,
            resolved.center_elevation,
        ));
    }
    let world_size = resolved.world_size;
    if !world_size.is_finite() || world_size <= f64::EPSILON {
        return None;
    }
    let eye = resolved.eye_position;
    let height_px =
        ((eye.z - resolved.center_elevation).abs() * resolved.pixels_per_meter).max(1.0);
    let focal_px = resolved.camera_to_center_distance * pixel_ratio;
    Some(
        LodContext::from_eye(
            cgmath::Point2::new(eye.x / world_size, eye.y / world_size),
            height_px / world_size,
            focal_px,
        )
        .planar(),
    )
}

fn recompute_tile_details(
    specs: &[TargetSpec],
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
    scratch: &mut DrapeSizeScratch,
    (pixel_ratio, camera_moved, steep_pitch): (f64, bool, bool),
) -> bool {
    scratch.tiles.clear();
    scratch.details.clear();
    let placed = eye_detail::on_screen(style, view_state, world);
    let is_placed = placed.is_some();
    let screen = placed.or_else(|| orbiting_screen_lod(style, view_state, world, pixel_ratio));
    if let Some(screen) = screen {
        for spec in specs {
            let Some((tile, wrap)) = spec.coords.wrapped() else {
                continue;
            };
            let tile = TileCoords::from((tile.x as u32, tile.y as u32, tile.z));
            scratch.tiles.push(spec.coords);
            scratch.details.push(TileDetail {
                screen_px: screen.shifted(f64::from(wrap)).pixels_across(tile),
                source_px: imagery_px(spec, world),
            });
        }
    }
    let flags = (!is_placed && camera_moved, !is_placed && steep_pitch);
    if let Some(Initialized(terrain)) = world.resources.get_mut::<Eventually<TerrainResources>>() {
        terrain.set_tile_details_with_scratch(
            &scratch.tiles,
            &scratch.details,
            (&mut scratch.prev_edges, &mut scratch.edges),
            &mut scratch.large,
            flags,
        );
    }
    is_placed
}

/// Sizes each tile's drape by the physical pixels it covers on screen for both placed eyes and
/// standard orbiting cameras. Returns whether drapes are held to 1024 pixels during motion or
/// steep pitch on orbiting cameras.
pub(super) fn follow_view(
    specs: &[TargetSpec],
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
    camera_moved: bool,
) -> bool {
    let is_placed_eye = view_state.pose_view().is_some() || view_state.has_external_view();
    let steep_pitch = is_steep_pitch(view_state);
    let pixel_ratio = world
        .resources
        .get::<crate::sdf::provided::DisplayPixelRatio>()
        .map_or(1.0_f64, |r| f64::from(r.0))
        .clamp(1.0, 4.0);
    let pixel_ratio_bits = (pixel_ratio as f32).to_bits();
    let drape_size = match world.resources.get::<Eventually<TerrainResources>>() {
        Some(Initialized(terrain)) => terrain.drape_size(),
        _ => 0,
    };
    let view = world
        .resources
        .get::<DrapeView>()
        .copied()
        .unwrap_or_default();
    let mut scratch = std::mem::take(world.resources.get_or_init_mut::<DrapeSizeScratch>());
    let still_cache_hit = !camera_moved
        && !is_placed_eye
        && scratch.has_populated
        && scratch.last_view == view
        && scratch.last_drape_size == drape_size
        && scratch.last_pixel_ratio_bits == pixel_ratio_bits
        && scratch.last_steep_pitch == steep_pitch
        && scratch.last_tiles.len() == specs.len()
        && scratch
            .last_tiles
            .iter()
            .zip(specs.iter())
            .all(|(&prev, spec)| prev == spec.coords);
    let is_placed = if still_cache_hit {
        false
    } else {
        let placed = recompute_tile_details(
            specs,
            style,
            view_state,
            world,
            &mut scratch,
            (pixel_ratio, camera_moved, steep_pitch),
        );
        scratch.last_tiles.clear();
        scratch
            .last_tiles
            .extend(specs.iter().map(|spec| spec.coords));
        scratch.last_view = view;
        scratch.last_drape_size = drape_size;
        scratch.last_pixel_ratio_bits = pixel_ratio_bits;
        scratch.last_steep_pitch = steep_pitch;
        scratch.has_populated = true;
        placed
    };
    *world.resources.get_or_init_mut::<DrapeSizeScratch>() = scratch;
    let capped = world
        .resources
        .get_or_init_mut::<steady_cache::DrapeHiResCooldown>()
        .update(camera_moved, steep_pitch, instant::Instant::now());
    capped && !is_placed
}

/// Pixels the finest imagery of a drape has along the tile's edge, or `None` when vector layers
/// are drawn into it too.
fn imagery_px(spec: &TargetSpec, world: &World) -> Option<f64> {
    if spec
        .shapes
        .iter()
        .any(|shape| !shape.vector_layers.is_empty())
    {
        return None;
    }
    let level = i32::from(u8::from(spec.coords.z));
    let finest = spec
        .shapes
        .iter()
        .flat_map(|shape| shape.raster_layers.iter().map(move |layer| (shape, layer)))
        .map(|(shape, (layer, _, _))| {
            f64::from(source_tile_px(world, layer, shape.source))
                * 2_f64.powi(i32::from(u8::from(shape.source.z)) - level)
        })
        .fold(0.0, f64::max);
    Some(finest)
}

/// Edge of an uploaded raster tile in pixels, or of a large one while it is not known.
fn source_tile_px(world: &World, layer: &str, coords: WorldTileCoords) -> u32 {
    #[cfg(feature = "raster")]
    if let Some(Initialized(raster)) = world
        .resources
        .get::<Eventually<crate::raster::resource::RasterResources>>()
        && let Some(edge_px) = raster.texture_edge_px(layer, coords)
    {
        return edge_px;
    }
    #[cfg(not(feature = "raster"))]
    let _ = (world, layer, coords);
    512
}

fn is_steep_pitch(view_state: &ViewState) -> bool {
    let pitch_deg = view_state.pose_view().map_or_else(
        || view_state.camera().get_pitch().0.to_degrees(),
        |pose| pose.pitch_degrees,
    );
    pitch_deg.abs() >= 25.0
}

/// The drapes a view draws in a frame, and the most it draws when tiles would be blank without
/// them.
pub(super) fn frame_budget(
    world: &World,
    view_state: &ViewState,
    camera_moved: bool,
) -> (usize, usize) {
    let budget = world
        .resources
        .get::<DrapeBudget>()
        .copied()
        .unwrap_or_default();
    let limit = if view_state.has_external_view() {
        budget.per_eye_frame
    } else {
        budget.per_frame
    };
    // A settled view of low pitch takes few, so progressive 2048px upgrades do not burst together.
    let pace = if camera_moved || is_steep_pitch(view_state) {
        limit
    } else {
        limit.min(2)
    };
    // The drapes of a still view take the time of a view that moves in the same frame.
    let frame_moves = camera_moved
        || world
            .resources
            .get::<MultiViewExtractCovering>()
            .is_some_and(|views| views.camera_moved);
    if !frame_moves {
        return (pace, limit);
    }
    let moving_pace = if cfg!(target_arch = "wasm32") && !view_state.has_external_view() {
        pace.min(2)
    } else {
        pace
    };
    let fitting = world
        .resources
        .get::<crate::terrain::drape_timing::DrapeCost>()
        .copied()
        .unwrap_or_default()
        .drapes_within(budget.moving_time, moving_pace);
    (fitting, limit)
}

#[cfg(test)]
mod tests {
    use cgmath::Deg;

    use super::*;
    use crate::{
        coords::{WorldCoords, Zoom, ZoomLevel},
        window::PhysicalSize,
    };

    #[test]
    fn orbiting_screen_lod_scales_with_pixel_ratio_and_perspective_depth() {
        let zoom = 12.0;
        let world_size = 512.0 * 2.0_f64.powf(zoom);
        let center_x = 0.5 * world_size;
        let center_y = 0.5 * world_size;
        let size = PhysicalSize::new(1024, 768);
        assert!(size.is_some());
        let Some(size) = size else { return };
        let mut view = ViewState::new(
            size,
            WorldCoords::from((center_x, center_y)),
            Zoom::new(zoom),
            Deg(0.0),
            Deg(36.0),
        );
        view.resize(size.to_logical(1.0));
        let style = Style::default();
        let world = World::default();
        let tile = TileCoords::from((2048, 2048, ZoomLevel::new(12)));

        let lod_1x = orbiting_screen_lod(&style, &view, &world, 1.0);
        let lod_2x = orbiting_screen_lod(&style, &view, &world, 2.0);
        assert!(lod_1x.is_some() && lod_2x.is_some());
        let (Some(lod_1x), Some(lod_2x)) = (lod_1x, lod_2x) else {
            return;
        };
        let px_1x = lod_1x.pixels_across(tile);
        let px_2x = lod_2x.pixels_across(tile);
        assert!((px_1x - 512.0).abs() < 1e-2, "px_1x={px_1x}");
        assert!((px_2x - 1024.0).abs() < 1e-2, "px_2x={px_2x}");

        view.camera_mut().set_pitch(Deg(60.0));
        let pitched = orbiting_screen_lod(&style, &view, &world, 1.0);
        assert!(pitched.is_some());
        let Some(pitched) = pitched else { return };
        let far_tile = TileCoords::from((2048, 2035, ZoomLevel::new(12)));
        assert!(pitched.pixels_across(far_tile) < pitched.pixels_across(tile));
    }
}
