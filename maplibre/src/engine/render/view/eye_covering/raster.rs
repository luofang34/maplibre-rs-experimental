//! Raster source coverings for projections and layers that read raster or DEM tiles.

use super::{FrameLodHistory, RasterCoverings};
use crate::{
    coords::{WorldTileCoords, ZoomLevel, TILE_SIZE},
    io::tile_sources::{raster_source_layer_indices, RasterSourceId, RASTER_LAYER_TYPES},
    render::{
        error::ProjectionStateError,
        projection::{covering_region_with_history, CoveringRequest},
        view_state::{ViewState, ViewStatePadding},
    },
    style::{source::Source, Style},
    tcs::world::World,
};

/// The tiles each raster source used by a visible layer covers, following that source's tile
/// size, rounding and zoom range through the same covering as the view.
pub fn raster_source_regions(
    style: &Style,
    view_state: &ViewState,
    world: &World,
    padding: ViewStatePadding,
) -> Result<RasterCoverings, ProjectionStateError> {
    if !style.cached_has_any_raster_type(&RASTER_LAYER_TYPES) {
        return Ok(Vec::new());
    }
    let zoom = view_state.zoom().value();
    let style_zoom = view_state.style_zoom().value();
    let mut regions = Vec::new();
    for (source_name, layer_indices) in raster_source_layer_indices(style).iter() {
        if !any_layer_visible(style, layer_indices, style_zoom) {
            continue;
        }
        let source = RasterSourceId::new(source_name.clone());
        let request = raster_request_for_source(style, &source, zoom, style_zoom);
        let tiles = covering_tiles_for_source(style, view_state, world, &source, request, padding)?;
        regions.push((source, tiles));
    }
    Ok(regions)
}

fn any_layer_visible(style: &Style, layer_indices: &[usize], style_zoom: f64) -> bool {
    layer_indices
        .iter()
        .filter_map(|&idx| style.layers.get(idx))
        .any(|layer| layer.is_visible_at(style_zoom))
}

fn raster_request_for_source(
    style: &Style,
    source: &RasterSourceId,
    zoom: f64,
    style_zoom: f64,
) -> CoveringRequest {
    let definition = source.name().and_then(|name| style.sources.get(name));
    let mut request = raster_covering_request(zoom, definition);
    if !request.zoom_range.serves(request.level) && style_zoom > zoom {
        request.level = raster_covering_request(style_zoom, definition).level;
    }
    request
}

fn covering_tiles_for_source(
    style: &Style,
    view_state: &ViewState,
    world: &World,
    source: &RasterSourceId,
    request: CoveringRequest,
    padding: ViewStatePadding,
) -> Result<Vec<WorldTileCoords>, ProjectionStateError> {
    let history = world
        .resources
        .get::<FrameLodHistory>()
        .and_then(|history| history.raster.get(source));
    let tiles: Vec<_> =
        covering_region_with_history(style, view_state, world, request, padding, history)?
            .map_or_else(Vec::new, |region| {
                region
                    .iter()
                    .filter(|coords| coords.build_quad_key().is_some())
                    .collect()
            });
    Ok(tiles)
}

/// Orders `tiles` from nearest to the camera center outward so stalled request budgets fill
/// central viewport tiles before edge quadrants.
pub(crate) fn sort_tiles_center_out(tiles: &mut [WorldTileCoords], view_state: &ViewState) {
    if tiles.len() <= 1 {
        return;
    }
    let scale_z0 = view_state.zoom().scale_to_zoom_level(ZoomLevel::new(0)) / TILE_SIZE;
    let pos = view_state.camera().position();
    let cam_x = (pos.x * scale_z0).rem_euclid(1.0);
    let cam_y = pos.y * scale_z0;
    tiles.sort_by(|a, b| {
        let dist = |c: WorldTileCoords| {
            let inv_n = 1.0_f64 / f64::from(1_u32 << u8::from(c.z).min(24));
            let tx = (f64::from(c.x) + 0.5) * inv_n;
            let ty = (f64::from(c.y) + 0.5) * inv_n;
            let raw_dx = (tx - cam_x).rem_euclid(1.0);
            let dx = raw_dx.min(1.0 - raw_dx);
            let dy = ty - cam_y;
            dx * dx + dy * dy
        };
        dist(*a).total_cmp(&dist(*b))
    });
}

fn raster_covering_request(zoom: f64, source: Option<&Source>) -> CoveringRequest {
    let (tile_size, minzoom, maxzoom) = match source {
        Some(Source::Raster(source)) => (
            source.tile_size.map_or(TILE_SIZE, f64::from),
            source.minzoom,
            source.maxzoom,
        ),
        Some(Source::RasterDem(source)) => (
            f64::from(source.tile_size()),
            source.minzoom,
            source.maxzoom,
        ),
        _ => (TILE_SIZE, None, None),
    };
    CoveringRequest::raster_source(zoom, tile_size, minzoom, maxzoom)
}

#[cfg(test)]
mod tests {
    use super::sort_tiles_center_out;
    use crate::{
        coords::{LatLon, WorldCoords, WorldTileCoords, Zoom, ZoomLevel},
        render::view_state::ViewState,
        window::PhysicalSize,
    };

    #[test]
    fn sort_tiles_center_out_orders_camera_tile_first() {
        let zoom = Zoom::new(3.0);
        let center_tile = WorldTileCoords::from((5, 3, ZoomLevel::new(3)));
        let edge_tile = WorldTileCoords::from((7, 1, ZoomLevel::new(3)));
        let view_state = ViewState::new(
            PhysicalSize::new(512, 512).expect("valid"),
            WorldCoords::from_lat_lon(LatLon::new(44.0, 88.0), zoom),
            zoom,
            cgmath::Deg(0.0),
            cgmath::Deg(45.0),
        );
        let mut tiles = vec![edge_tile, center_tile];
        sort_tiles_center_out(&mut tiles, &view_state);
        assert_eq!(tiles[0], center_tile);
    }
}
