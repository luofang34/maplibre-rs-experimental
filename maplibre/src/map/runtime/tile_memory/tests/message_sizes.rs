//! A worker's message counts for what its tile is charged once the payload is stored.

use super::*;
use crate::{
    io::{
        apc::{IntoMessage, Message},
        geometry_index::TileIndex,
    },
    render::{
        shaders::{FillShaderFeatureMetadata, MeshVertex},
        ShaderVertex,
    },
    vector::transferables::{
        DefaultLayerIndexed, DefaultLayerMissing, DefaultLayerTessellated, DefaultTileTessellated,
        LayerIndexed as _, LayerMissing as _, LayerTessellated as _, TileTessellated as _,
    },
};

const COORDS: WorldTileCoords = WorldTileCoords {
    x: 1,
    y: 2,
    z: ZoomLevel::new(3),
};

fn bytes(message: impl IntoMessage) -> usize {
    let message: Message = message.into();
    message.bytes().expect("the sender notes the size")
}

/// Bytes charged to a tile that holds nothing but `component`.
fn charged(component: impl crate::tcs::tiles::TileComponent) -> usize {
    let mut world = World::default();
    world
        .tiles
        .spawn_mut(COORDS)
        .expect("tile")
        .insert(component);
    tile_bytes(&world.tiles, COORDS)
}

fn mvt_layer() -> geozero::mvt::tile::Layer {
    geozero::mvt::tile::Layer {
        version: 2,
        name: "layer".into(),
        ..Default::default()
    }
}

#[test]
fn a_vector_layer_counts_for_what_its_tile_is_charged() {
    let build = || {
        let mut geometry = lyon::tessellation::VertexBuffers::new();
        geometry.vertices = vec![ShaderVertex::default(); 300];
        geometry.indices = (0..300).collect();
        DefaultLayerTessellated::build_from(
            COORDS,
            geometry.into(),
            vec![100; 3],
            vec![[1.0; 4]; 3],
            vec![0.5; 3],
            mvt_layer(),
            "fill".into(),
        )
    };
    let noted = bytes(build());
    assert!(
        noted >= 300 * size_of::<ShaderVertex>() + 300 * 4 + 3 * (4 + 16 + 4),
        "{noted}"
    );
    let stored = VectorLayerBucketComponent {
        layers: vec![VectorLayerBucket::AvailableLayer(build().to_bucket())],
        ..Default::default()
    };
    assert_eq!(noted, charged(stored));
}

#[test]
fn a_symbol_layer_counts_for_what_its_tile_is_charged_besides_the_shared_atlas() {
    use crate::sdf::{DefaultSymbolLayerTessellated, SymbolLayerTessellated as _};

    let atlas = Arc::new(SymbolAtlas {
        pixels: vec![0; 64],
        size: [4, 4],
        ..Default::default()
    });
    let build = || {
        DefaultSymbolLayerTessellated::build_from(
            COORDS,
            OverAlignedVertexBuffer::from_symbol_quads(vec![GpuSymbolQuad::default(); 40]),
            Vec::new(),
            Some(atlas.clone()),
            mvt_layer(),
            "label".into(),
        )
    };
    let noted = bytes(build());
    assert!(noted >= 40 * size_of::<GpuSymbolQuad>(), "{noted}");
    let stored = SymbolLayersDataComponent {
        layers: vec![build().to_bucket()],
        ..Default::default()
    };
    assert_eq!(noted + atlas.approximate_bytes(), charged(stored));
}

#[test]
fn a_mesh_layer_counts_for_what_its_tile_is_charged() {
    use crate::mesh::{
        DefaultMeshLayerTessellated, MeshHeightMode, MeshLayerPayload, MeshLayerTessellated as _,
    };

    let build = || {
        let mut geometry = lyon::tessellation::VertexBuffers::new();
        geometry.vertices = vec![MeshVertex::default(); 90];
        geometry.indices = (0..90).collect();
        DefaultMeshLayerTessellated::build_from(MeshLayerPayload {
            coords: COORDS,
            source_layer: "landmarks".into(),
            style_layer_id: "mesh".into(),
            height_mode: MeshHeightMode::Absolute,
            buffer: geometry.into(),
            vertex_colors: vec![FillShaderFeatureMetadata::default(); 90],
            features: Vec::new(),
            clusters: Vec::new(),
            tile_bounds_3d: ([0.0; 3], [0.0; 3]),
        })
    };
    let noted = bytes(build());
    assert!(noted >= 90 * size_of::<MeshVertex>() + 90 * 4, "{noted}");
    let stored = MeshLayerBucketComponent {
        layers: vec![build().to_bucket()],
        ..Default::default()
    };
    assert_eq!(noted, charged(stored));
}

#[cfg(feature = "raster")]
#[test]
fn an_image_counts_for_its_pixels() {
    use crate::raster::{DefaultRasterTransferables, LayerRaster as _, RasterTransferables};

    type Payload = <DefaultRasterTransferables as RasterTransferables>::LayerRaster;

    let build = || Payload::build_from(COORDS, "raster".into(), image::RgbaImage::new(256, 256));
    let noted = bytes(build());
    assert_eq!(noted, 256 * 256 * 4);
    let stored = RasterLayersDataComponent {
        layers: vec![RasterLayerData::Available(build().to_layer())],
    };
    assert_eq!(noted, charged(stored));
}

#[test]
fn heights_count_for_their_samples_and_the_image_sent_along() {
    use crate::terrain::{
        transferables::{DefaultLayerDem, LayerDem as _},
        DemTile, LoadedDem,
    };

    let image = Arc::new(image::RgbaImage::new(64, 64));
    let tile = Arc::new(DemTile::from_image(&image, [1.0; 4]).expect("heights"));
    let noted = bytes(DefaultLayerDem::build_from_cached_dem(
        COORDS,
        tile.clone(),
        1.0,
        image,
    ));
    let stored = DemTileComponent::Loaded(LoadedDem::from_shared(tile));
    assert_eq!(noted, charged(stored) + 64 * 64 * 4);
}

#[test]
fn a_query_index_counts_for_what_its_tile_is_charged() {
    use crate::io::geometry_index::{FeatureMeta, IndexedGeometry};

    let index = || TileIndex::Linear {
        list: vec![
            IndexedGeometry::from_point(
                geo_types::point!(x: 0.0_f64, y: 0.0_f64),
                FeatureMeta {
                    properties: Arc::default(),
                    source_layer: Arc::from("parks"),
                    id: Some(1),
                    feature_index: 0,
                },
            )
            .expect("point");
            5
        ],
    };
    let noted = bytes(DefaultLayerIndexed::build_from(COORDS, None, index()));
    assert!(noted > 0);
    let mut world = World::default();
    let _ = world.tiles.spawn_mut(COORDS).expect("tile");
    world
        .tiles
        .geometry_index
        .index_tile(&COORDS, None, index());
    assert_eq!(noted, tile_bytes(&world.tiles, COORDS));
}

#[test]
fn messages_without_a_payload_count_for_nothing() {
    assert_eq!(bytes(DefaultTileTessellated::build_from(COORDS)), 0);
    assert_eq!(
        bytes(DefaultLayerMissing::build_from(COORDS, "layer".into())),
        0
    );
}
