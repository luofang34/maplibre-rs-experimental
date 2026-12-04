use super::*;

#[test]
fn whole_globe_zoom_out_clamp_to_ground_ignores_coarse_terrain_chord_sag() {
    use crate::{
        coords::{WorldTileCoords, ZoomLevel},
        io::source_type::{RasterSource, SourceType},
        style::source::TileAddressingScheme,
        terrain::{
            coverage::TerrainCoverageIndex, dem::DemTile, source::DemSource, DemTileComponent,
            LoadedDem,
        },
    };
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "projection": { "type": "vertical-perspective" },
        "terrain": { "source": "dem", "exaggeration": 1.0 },
        "sources": { "dem": { "type": "raster-dem", "tiles": ["https://d/{z}/{x}/{y}.png"], "tileSize": 256 } },
        "layers": [{ "id": "bg", "type": "background", "paint": { "background-color": "#05070b" } }]
    }))
    .expect("style");
    let unpack = [256.0, 1.0, 1.0 / 256.0, 32768.0];
    let flat = image::RgbaImage::from_pixel(4, 4, image::Rgba([128, 0, 0, 255]));
    let dem = DemTile::from_image(&flat, unpack).expect("dem");
    let mut world = World::default();
    let root = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(0),
    };
    world
        .tiles
        .spawn_mut(root)
        .expect("root")
        .insert(DemTileComponent::Loaded(LoadedDem::new(dem)));
    let dem_source = DemSource {
        name: "dem".to_string(),
        source: SourceType::Raster(RasterSource::from_template(
            "https://d/{z}/{x}/{y}.png",
            TileAddressingScheme::XYZ,
        )),
        tile_size: 256,
        unpack,
        minzoom: 0,
        maxzoom: 12,
        exaggeration: 1.0,
    };
    let rendered = [
        WorldTileCoords {
            x: 0,
            y: 0,
            z: ZoomLevel::new(1),
        },
        WorldTileCoords {
            x: 1,
            y: 0,
            z: ZoomLevel::new(1),
        },
    ];
    world.resources.insert(TerrainCoverageIndex::build(
        rendered,
        &world.tiles,
        &dem_source,
    ));

    let view = globe_view(LatLon::new(39.0, -98.0), 1.5, 0.0, (1024, 768));
    let mut tracks = HostTracks::default();
    let kewr = [40.6895, -74.1745, 0.0];
    let ksfo = [37.6213, -122.3790, 0.0];
    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 1,
            points: vec![kewr, ksfo],
            altitude_mode: AltitudeMode::ClampToGround,
            interpolation: PathInterpolation::Geodesic,
            color: [1.0, 0.25, 1.0, 1.0],
            casing_color: [0.0; 4],
            width_px: 4.0,
            casing_width_px: 0.0,
            dash_px: [0.0; 2],
            dash_phase_px: 0.0,
            z_order: 10,
        }],
        markers: vec![
            TrackMarker {
                id: 2,
                position: kewr,
                altitude_mode: AltitudeMode::ClampToGround,
                radius_px: 6.0,
                fill_color: [1.0; 4],
                stroke_color: [0.0; 4],
                stroke_width_px: 0.0,
                outer_ring_radius_px: 0.0,
                z_order: 20,
            },
            TrackMarker {
                id: 3,
                position: ksfo,
                altitude_mode: AltitudeMode::ClampToGround,
                radius_px: 6.0,
                fill_color: [1.0; 4],
                stroke_color: [0.0; 4],
                stroke_width_px: 0.0,
                outer_ring_radius_px: 0.0,
                z_order: 20,
            },
        ],
    });
    let meshes = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(1024, 768).expect("size"),
    );
    let span = |m: &TrackMeshes| {
        m.visible
            .vertices
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v.position[0]), hi.max(v.position[0]))
            })
    };
    let (ground_min_x, ground_max_x) = span(&meshes);
    assert!(
        ground_min_x < 420.0 && ground_max_x > 600.0 && (ground_max_x - ground_min_x) > 190.0,
        "expected unbroken KSFO..KEWR arc + endpoints, got x={ground_min_x}..{ground_max_x}"
    );
}

#[test]
fn steep_tilt_mountain_terrain_route_baseline_drapes_and_occludes_behind_ridges() {
    use crate::{
        coords::{WorldTileCoords, ZoomLevel},
        io::source_type::{RasterSource, SourceType},
        style::source::TileAddressingScheme,
        terrain::{
            coverage::TerrainCoverageIndex, dem::DemTile, source::DemSource, DemTileComponent,
            LoadedDem,
        },
    };
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "projection": { "type": "vertical-perspective" },
        "terrain": { "source": "dem", "exaggeration": 1.0 },
        "sources": { "dem": { "type": "raster-dem", "tiles": ["https://d/{z}/{x}/{y}.png"], "tileSize": 512 } },
        "layers": [{ "id": "bg", "type": "background", "paint": { "background-color": "#131a24" } }]
    }))
    .expect("style");
    let unpack = [256.0, 1.0, 1.0 / 256.0, 32768.0];
    // Sonora Pass mountain relief (~2,500 m base elevation).
    let elevated = image::RgbaImage::from_pixel(4, 4, image::Rgba([137, 196, 0, 255]));
    let dem = DemTile::from_image(&elevated, unpack).expect("dem");
    let mut world = World::default();
    let root = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(0),
    };
    world
        .tiles
        .spawn_mut(root)
        .expect("root")
        .insert(DemTileComponent::Loaded(LoadedDem::new(dem)));
    let dem_source = DemSource {
        name: "dem".to_string(),
        source: SourceType::Raster(RasterSource::from_template(
            "https://d/{z}/{x}/{y}.png",
            TileAddressingScheme::XYZ,
        )),
        tile_size: 512,
        unpack,
        minzoom: 0,
        maxzoom: 12,
        exaggeration: 1.0,
    };
    let rendered = [
        WorldTileCoords {
            x: 171,
            y: 393,
            z: ZoomLevel::new(10),
        },
        WorldTileCoords {
            x: 171,
            y: 392,
            z: ZoomLevel::new(10),
        },
    ];
    world.resources.insert(TerrainCoverageIndex::build(
        rendered,
        &world.tiles,
        &dem_source,
    ));

    let view = globe_view(LatLon::new(38.33, -119.63), 12.0, 82.0, (2420, 1668));
    let mut tracks = HostTracks::default();
    let kewr = [40.6895, -74.1745, 0.0];
    let ksfo = [37.6213, -122.3790, 0.0];
    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 1,
            points: vec![kewr, ksfo],
            altitude_mode: AltitudeMode::ClampToGround,
            interpolation: PathInterpolation::Geodesic,
            color: [1.0, 0.25, 1.0, 1.0],
            casing_color: [0.0; 4],
            width_px: 4.0,
            casing_width_px: 0.0,
            dash_px: [0.0; 2],
            dash_phase_px: 0.0,
            z_order: 10,
        }],
        markers: Vec::new(),
    });
    let meshes = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(2420, 1668).expect("size"),
    );
    assert!(
        !meshes.visible.vertices.is_empty(),
        "steep-tilt Sonora Pass terrain route must remain draped and visible"
    );
    let min_z = meshes
        .visible
        .vertices
        .iter()
        .map(|v| v.depth)
        .fold(f32::INFINITY, f32::min);
    assert!(
        min_z.is_finite() && min_z > 0.0,
        "terrain-draped route vertices must have finite reversed-Z depth > 0 for ridge occlusion, got {min_z}"
    );
}
