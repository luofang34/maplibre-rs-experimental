//! Raster source coverings for projections and layers that read raster or DEM tiles.

use super::{FrameLodHistory, RasterCoverings};
use crate::{
    coords::{WorldTileCoords, TILE_SIZE},
    io::tile_sources::{raster_source_layer_indices, RasterSourceId, RASTER_LAYER_TYPES},
    projection::lod_history::LodHistory,
    render::{
        error::ProjectionStateError,
        projection::{covering_region_with_history, CoveringRequest},
        view_state::{ViewState, ViewStatePadding},
    },
    style::{source::Source, Style},
    tcs::world::World,
};

type RasterRegionMemoKey = (
    crate::coords::ZoomLevel,
    u64,
    crate::projection::globe::covering_tiles::ZoomRounding,
    crate::projection::globe::covering_tiles::SourceZoomRange,
    bool,
);
/// The regions already selected for other sources, with the history each was selected with.
type RasterRegionMemo<'a> = Vec<(
    RasterRegionMemoKey,
    Option<&'a LodHistory>,
    Option<crate::coords::ViewRegion>,
)>;

/// When active on [`World::resources`], raster coverings promote their zoom level to the finest
/// resident source tiles so small reference render targets still use high-detail supplied data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReferenceDetailMode(pub(crate) bool);

/// Hooks populated by domain plugins so [`ReferenceDetailMode`] can query finest resident
/// zoom levels without inverting the `engine -> world/layers` module boundary.
#[derive(Clone, Copy, Default)]
pub(crate) struct ResidentDetailHooks {
    pub(crate) terrain_finest_zoom: Option<fn(&World) -> Option<u8>>,
    pub(crate) raster_finest_zoom: Option<fn(&World, &RasterSourceId) -> Option<u8>>,
}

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
    let mut memo = RasterRegionMemo::new();
    let histories = world.resources.get::<FrameLodHistory>();
    let reference_detail = world
        .resources
        .get::<ReferenceDetailMode>()
        .is_some_and(|mode| mode.0);
    let pixel_ratio = world
        .resources
        .get::<crate::render::view_state::DisplayPixelRatio>()
        .map_or(1.0_f64, |r| f64::from(r.0))
        .clamp(1.0, 2.0);
    for (source_name, layer_indices) in raster_source_layer_indices(style).iter() {
        if !any_layer_visible(style, layer_indices, style_zoom) {
            continue;
        }
        let source = RasterSourceId::new(source_name.clone());
        let mut request =
            raster_request_for_source(style, &source, view_state, zoom, style_zoom, pixel_ratio);
        if reference_detail {
            promote_to_resident_detail(&mut request, &source, world);
        }
        let tiles = covering_tiles_for_source(
            style,
            view_state,
            world,
            &source,
            (request, padding),
            (histories.and_then(|h| h.raster.get(&source)), &mut memo),
        )?;
        regions.push((source, tiles));
    }
    Ok(regions)
}

/// The finest zoom with resident tiles among the raster sources `style` uses, or `0`.
fn finest_resident_raster_zoom(style: &Style, world: &World) -> u8 {
    let Some(query) = world
        .resources
        .get::<ResidentDetailHooks>()
        .and_then(|hooks| hooks.raster_finest_zoom)
    else {
        return 0;
    };
    raster_source_layer_indices(style)
        .iter()
        .filter_map(|(name, _)| query(world, &RasterSourceId::new(name.clone())))
        .max()
        .unwrap_or(0)
}

pub(crate) fn promote_terrain_to_resident_detail(
    request: &mut CoveringRequest,
    style: &Style,
    world: &World,
) {
    if !world
        .resources
        .get::<ReferenceDetailMode>()
        .is_some_and(|mode| mode.0)
    {
        return;
    }
    let finest = world
        .resources
        .get::<ResidentDetailHooks>()
        .and_then(|hooks| hooks.terrain_finest_zoom)
        .and_then(|query| query(world))
        .unwrap_or(0)
        .max(finest_resident_raster_zoom(style, world));
    let level = request
        .zoom_range
        .cap(crate::coords::ZoomLevel::new(finest));
    if u8::from(level) > u8::from(request.level) {
        request.level = level;
        request.requested_zoom = f64::from(u8::from(level));
    }
}

fn promote_to_resident_detail(
    request: &mut CoveringRequest,
    source: &RasterSourceId,
    world: &World,
) {
    let resident = world
        .resources
        .get::<ResidentDetailHooks>()
        .and_then(|hooks| hooks.raster_finest_zoom)
        .and_then(|query| query(world, source));
    if let Some(finest) = resident {
        let level = crate::coords::ZoomLevel::new(finest);
        if finest > u8::from(request.level) && request.zoom_range.serves(level) {
            request.level = level;
            request.requested_zoom = f64::from(finest);
        }
    }
}

fn any_layer_visible(style: &Style, layer_indices: &[usize], style_zoom: f64) -> bool {
    layer_indices
        .iter()
        .filter_map(|&idx| style.layers.get(idx))
        .any(|layer| layer.is_visible_at(style_zoom))
}

fn nadir_raster_zoom_bias(
    view_state: &ViewState,
    source: Option<&Source>,
    pixel_ratio: f64,
) -> f64 {
    let is_hi_dpi_raster = matches!(source, Some(Source::Raster(s)) if s.tile_size.is_some_and(|ts| ts <= 128))
        || (pixel_ratio > 1.0 && matches!(source, Some(Source::Image(_))));
    if !is_hi_dpi_raster {
        return 0.0;
    }
    let pitch_deg = view_state
        .pose_view()
        .map_or_else(
            || view_state.camera().get_pitch().0.to_degrees(),
            |p| p.pitch_degrees,
        )
        .abs();
    nadir_zoom_bias_for_pitch(pitch_deg)
}

fn nadir_zoom_bias_for_pitch(pitch_deg: f64) -> f64 {
    ((30.0 - pitch_deg) / 20.0).clamp(0.0, 1.0) * 0.28
}

fn raster_request_for_source(
    style: &Style,
    source: &RasterSourceId,
    view_state: &ViewState,
    zoom: f64,
    style_zoom: f64,
    pixel_ratio: f64,
) -> CoveringRequest {
    let definition = source.name().and_then(|name| style.sources.get(name));
    let bias = nadir_raster_zoom_bias(view_state, definition, pixel_ratio);
    let mut request = raster_covering_request(zoom + bias, definition, pixel_ratio);
    if !request.zoom_range.serves(request.level) && style_zoom > zoom {
        request.level = raster_covering_request(style_zoom + bias, definition, pixel_ratio).level;
    }
    request
}

fn source_bounds(style: &Style, source: &RasterSourceId) -> Option<(f64, f64, f64, f64)> {
    match source.name().and_then(|name| style.sources.get(name)) {
        Some(Source::Raster(source)) => source.bounds,
        Some(Source::RasterDem(source)) => source.bounds,
        Some(Source::Image(image)) => image_bounds(image),
        _ => None,
    }
}

fn image_bounds(image: &crate::style::source::ImageSource) -> Option<(f64, f64, f64, f64)> {
    let longitudes = image.coordinates.map(|[longitude, _]| longitude);
    let latitudes = image.coordinates.map(|[_, latitude]| latitude);
    let fold = |values: [f64; 4]| {
        values
            .into_iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), value| {
                (lo.min(value), hi.max(value))
            })
    };
    let ((west, east), (south, north)) = (fold(longitudes), fold(latitudes));
    (west >= -180.0 && east <= 180.0).then_some((west, south, east, north))
}

fn covering_tiles_for_source<'a>(
    style: &Style,
    view_state: &ViewState,
    world: &World,
    source: &RasterSourceId,
    (request, padding): (CoveringRequest, ViewStatePadding),
    (history, memo): (Option<&'a LodHistory>, &mut RasterRegionMemo<'a>),
) -> Result<Vec<WorldTileCoords>, ProjectionStateError> {
    let bounds = source_bounds(style, source);
    let key = (
        request.level,
        request.requested_zoom.to_bits(),
        request.rounding,
        request.zoom_range,
        request.is_raster && style.terrain.is_some(),
    );
    let selected = memo
        .iter()
        .find(|(settings, with, _)| *settings == key && *with == history);
    let region = if let Some((_, _, region)) = selected {
        region.as_ref()
    } else {
        let region =
            covering_region_with_history(style, view_state, world, request, padding, history)?;
        memo.push((key, history, region));
        memo.last().and_then(|(_, _, region)| region.as_ref())
    };
    let tiles: Vec<_> = region.map_or_else(Vec::new, |region| {
        region
            .iter()
            .filter(|coords| {
                coords.build_quad_key().is_some()
                    && bounds.is_none_or(|b| crate::io::tile_sources::tile_in_bounds(*coords, b))
            })
            .collect()
    });
    Ok(tiles)
}

fn raster_covering_request(
    zoom: f64,
    source: Option<&Source>,
    pixel_ratio: f64,
) -> CoveringRequest {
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
        Some(Source::Image(_)) => (TILE_SIZE / pixel_ratio.clamp(1.0, 2.0), None, None),
        _ => (TILE_SIZE, None, None),
    };
    CoveringRequest::raster_source(zoom, tile_size, minzoom, maxzoom)
}

#[cfg(test)]
mod tests {
    use super::{covering_tiles_for_source, nadir_zoom_bias_for_pitch, raster_covering_request};
    use crate::{
        coords::WorldTileCoords,
        io::tile_sources::RasterSourceId,
        projection::lod_history::LodHistory,
        render::view_state::ViewStatePadding,
        style::source::{ImageSource, Source},
        tcs::world::World,
    };

    #[test]
    fn sources_with_equal_settings_and_history_share_one_selection() {
        let (style, view) = crate::render::projection::sea_eye();
        let world = World::default();
        let request = raster_covering_request(view.zoom().value(), None, 1.0);
        let drawn = [WorldTileCoords::default()];
        let [north, south] = [(); 2].map(|()| LodHistory::new(&drawn));
        let mut memo = Vec::new();
        let mut select = |name: &str, history| {
            let source = RasterSourceId::new(Some(name.to_owned()));
            let settings = (request, ViewStatePadding::Loose);
            let memo_of_frame = (Some(history), &mut memo);
            let tiles =
                covering_tiles_for_source(&style, &view, &world, &source, settings, memo_of_frame);
            (tiles.unwrap_or_default(), memo.len())
        };
        let (tiles, selections) = select("north", &north);
        assert!(!tiles.is_empty());
        assert_eq!(selections, 1);
        let (shared, selections) = select("south", &south);
        assert!(shared == tiles);
        assert_eq!(
            selections, 1,
            "the second source takes the tiles of the first"
        );
        let (_, selections) = select("undrawn", &LodHistory::default());
        assert_eq!(selections, 2, "another history may select other tiles");
    }

    #[test]
    fn nadir_zoom_bias_tapers_smoothly_to_zero_at_steep_pitch() {
        assert!((nadir_zoom_bias_for_pitch(0.0) - 0.28).abs() < 1e-9);
        assert!((nadir_zoom_bias_for_pitch(10.0) - 0.28).abs() < 1e-9);
        assert!((nadir_zoom_bias_for_pitch(20.0) - 0.14).abs() < 1e-9);
        assert!((nadir_zoom_bias_for_pitch(30.0) - 0.0).abs() < 1e-9);
        assert!((nadir_zoom_bias_for_pitch(81.5) - 0.0).abs() < 1e-9);
    }

    #[test]
    fn image_source_requests_256px_retina_covering_level() {
        let img = Source::Image(ImageSource {
            url: "https://example.invalid/plate.png".to_owned(),
            coordinates: [
                [-122.0, 45.0],
                [-121.0, 45.0],
                [-121.0, 44.0],
                [-122.0, 44.0],
            ],
            generation: 1,
        });
        assert_eq!(
            u8::from(raster_covering_request(10.0, Some(&img), 1.0).level),
            10
        );
        assert_eq!(
            u8::from(raster_covering_request(10.0, Some(&img), 2.0).level),
            11
        );
    }
}
