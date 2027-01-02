use cgmath::Deg;
use geo_types::LineString;
use image::{Rgba, RgbaImage};

use super::*;
use crate::{
    coords::{WorldCoords, WorldTileCoords, Zoom, ZoomLevel, EXTENT, TILE_SIZE},
    io::geometry_index::{IndexedGeometry, IndexedLine3d},
    render::{resolved_view::ResolvedFrameView, view_state::ViewState},
    style::{expression::FeatureProperties, layer::StyleLayer, Style},
    terrain::{coverage::TerrainCoverageIndex, DemTile, DemTileComponent, LoadedDem},
    window::PhysicalSize,
};

fn terrarium_tile(elevation_m: f64) -> DemTile {
    let encoded = elevation_m + 32768.0;
    let r = (encoded / 256.0).floor() as u8;
    let g = (encoded - f64::from(r) * 256.0).floor() as u8;
    let img = RgbaImage::from_pixel(16, 16, Rgba([r, g, 0, 255]));
    DemTile::from_image(&img, [256.0, 1.0, 1.0 / 256.0, 32768.0]).unwrap()
}

fn make_tile(coords: WorldTileCoords, zoom: f64) -> QueryTile {
    let scale = TILE_SIZE * 2.0_f64.powf(zoom - f64::from(u8::from(coords.z)));
    let world_per_unit = scale / EXTENT;
    QueryTile {
        coords,
        wrap: 0,
        local: [0.0, 0.0, EXTENT, EXTENT],
        units_per_pixel: 1.0 / world_per_unit,
        zoom_level: u8::from(coords.z),
        origin: [f64::from(coords.x) * scale, f64::from(coords.y) * scale],
        world_per_unit,
        footprint: None,
    }
}

#[test]
fn picks_elevated_line_at_projected_altitude_and_rejects_terrain_occlusion() {
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {
            "dem": {"type": "raster-dem", "tiles": ["https://dem.example/{z}/{x}/{y}.png"], "encoding": "terrarium"}
        },
        "terrain": {"source": "dem"},
        "layers": [{
            "id": "airway",
            "type": "line",
            "source": "lines",
            "paint": {"line-width": 8.0, "line-color": "#00ff00"}
        }]
    }))
    .unwrap();
    let zoom = 13.0;
    let coords = WorldTileCoords::from((4096, 4096, ZoomLevel::new(13)));
    let tile = make_tile(coords, zoom);
    let world_pt = [
        tile.origin[0] + 2048.0 * tile.world_per_unit,
        tile.origin[1] + 2048.0 * tile.world_per_unit,
    ];
    let view = ViewState::new(
        PhysicalSize::new(256, 256).unwrap(),
        WorldCoords::at_ground(world_pt[0], world_pt[1]),
        Zoom::new(zoom),
        Deg(60.0),
        Deg(45.0),
    );
    let resolved = ResolvedFrameView::resolve(&style, &view).unwrap();
    let elev_px = resolved
        .project_world_point(world_pt, 500.0)
        .unwrap()
        .window;
    let ground_px = resolved.project_world_point(world_pt, 0.0).unwrap().window;
    assert!((elev_px[1] - ground_px[1]).abs() > 20.0);

    let line3d = IndexedLine3d::new(
        LineString::from(vec![(0.0, 2048.0), (4096.0, 2048.0)]),
        vec![500.0, 500.0].into_boxed_slice(),
        false,
    )
    .unwrap();
    let geom = IndexedGeometry {
        source_layer: "lines".into(),
        id: Some(1),
        feature_index: 0,
        properties: std::sync::Arc::new(FeatureProperties::default()),
        exact: ExactGeometry::LineString3d(line3d),
        bounds: rstar::AABB::from_corners(
            geo_types::Point::new(0.0, 2048.0),
            geo_types::Point::new(4096.0, 2048.0),
        ),
    };
    let layer: StyleLayer = style.layers[0].clone();
    let candidate = Candidate::new(&layer, zoom, 0.0).unwrap();
    let world = crate::tcs::world::World::default();
    let occ = OcclusionContext {
        view_state: &view,
        world: &world,
        resolved: &resolved,
        terrain_index: None,
    };
    assert!(raised_line_depth(
        &geom,
        &tile,
        &candidate,
        ScreenQuery::Point(elev_px),
        occ,
        zoom
    )
    .is_some());
    assert!(raised_line_depth(
        &geom,
        &tile,
        &candidate,
        ScreenQuery::Point(ground_px),
        occ,
        zoom
    )
    .is_none());

    // A uniform 900 m terrain plateau covers and occludes the 500 m elevated line.
    let mut terrain_world = crate::tcs::world::World::default();
    let dem = LoadedDem::new(terrarium_tile(900.0));
    terrain_world
        .tiles
        .spawn_mut(WorldTileCoords::default())
        .unwrap()
        .insert(DemTileComponent::Loaded(dem));
    let dem_src = crate::terrain::source::dem_source(&style).unwrap();
    let terrain_index = TerrainCoverageIndex::build(
        vec![WorldTileCoords::default()],
        &terrain_world.tiles,
        &dem_src,
    );
    let occ_blocked = OcclusionContext {
        view_state: &view,
        world: &terrain_world,
        resolved: &resolved,
        terrain_index: Some(&terrain_index),
    };
    assert!(raised_line_depth(
        &geom,
        &tile,
        &candidate,
        ScreenQuery::Point(elev_px),
        occ_blocked,
        zoom,
    )
    .is_none());
}
