#![cfg(all(feature = "headless", feature = "thread-safe-futures"))]

use super::*;
use crate::render::{
    shaders::{
        EmptyLayerMetadata, FillShaderFeatureMetadata, GpuShaderVertex, GpuSymbolQuad,
        ShaderLayerMetadata,
    },
    ShaderVertex,
};

#[tokio::test]
async fn gpu_pool_uses_u16_indices_and_spills_gt_65k_buckets_to_u32_without_dropping() {
    use crate::{headless::create_headless_renderer, vector::VectorBufferPool};

    let (_, renderer) = create_headless_renderer(32, 32, None)
        .await
        .expect("renderer");
    let mut pool = VectorBufferPool::from_device(&renderer.device)
        .with_decoupled_feature_metadata()
        .with_shared_layer_metadata();

    let small_coords = WorldTileCoords::from((0, 0, 13_u8.into()));
    let small_geom =
        OverAlignedVertexBuffer::from_iters(vec![ShaderVertex::default(); 100], [0_u32, 1, 2], 3);
    pool.replace_layer_geometry_layer_uniform_shared_unless(
        &renderer.queue,
        small_coords,
        UniformLayerUpload {
            style_layer: std::sync::Arc::new(style_layer("building")),
            geometry: &small_geom,
            layer_metadata: ShaderLayerMetadata::new(0.0, 1.0, [0.0; 2]),
            uniform_feature: FillShaderFeatureMetadata::default(),
            records: 100,
        },
        None,
        |_| false,
    )
    .expect("small bucket uploads into u16 index slab");

    let small_entry = &pool.index().get_layers(small_coords).expect("small")[0];
    assert!(small_entry.is_u16_indices());
    assert_eq!(
        (small_entry.vertices_buffer_range().end - small_entry.vertices_buffer_range().start)
            as usize,
        100 * std::mem::size_of::<GpuShaderVertex>()
    );
    assert_eq!(
        small_entry.indices_buffer_range().end - small_entry.indices_buffer_range().start,
        8,
        "3 u16 indices pad to 4 u16s (8 B) for COPY_BUFFER_ALIGNMENT"
    );
    assert!(
        pool.index_native_slabs.is_empty(),
        "no u32 fallback index slab allocated when all buckets fit u16"
    );
    assert!(
        pool.feature_slabs.is_empty()
            && pool
                .vertex_slabs
                .iter()
                .flatten()
                .all(|s| s.paired_fm.is_none()),
        "uniform layer-metadata uploads allocate zero feature_metadata buffers"
    );

    // Dense Tokyo z14 building bucket with 70,000 vertices (> 65,536) must automatically use u32!
    let dense_coords = WorldTileCoords::from((1, 0, 14_u8.into()));
    let dense_geom = OverAlignedVertexBuffer::from_iters(
        vec![ShaderVertex::default(); 70_000],
        [0_u32, 65_535, 69_999],
        3,
    );
    pool.replace_layer_geometry_layer_uniform_shared_unless(
        &renderer.queue,
        dense_coords,
        UniformLayerUpload {
            style_layer: std::sync::Arc::new(style_layer("building")),
            geometry: &dense_geom,
            layer_metadata: ShaderLayerMetadata::new(0.0, 1.0, [0.0; 2]),
            uniform_feature: FillShaderFeatureMetadata::default(),
            records: 70_000,
        },
        None,
        |_| false,
    )
    .expect("dense >65k vertex bucket falls back to u32 index slab cleanly");

    let dense_entry = &pool.index().get_layers(dense_coords).expect("dense")[0];
    assert!(!dense_entry.is_u16_indices());
    assert_eq!(dense_entry.usable_indices, 3);
    assert_eq!(
        pool.index_native_slabs.iter().flatten().count(),
        1,
        "exactly one on-demand u32 slab allocated for >65k bucket"
    );
}

#[cfg(all(feature = "headless", feature = "thread-safe-futures"))]
#[tokio::test]
async fn symbol_pool_with_empty_layer_metadata_allocates_zero_layer_and_standalone_fm_slabs() {
    use crate::{headless::create_headless_renderer, sdf::SymbolBufferPool};

    let (_, renderer) = create_headless_renderer(32, 32, None)
        .await
        .expect("renderer");
    let mut sym_pool = SymbolBufferPool::from_device(&renderer.device);
    let coords = WorldTileCoords::from((0, 0, 10_u8.into()));
    let geom = OverAlignedVertexBuffer::from_vecs(vec![GpuSymbolQuad::default(); 2], Vec::new(), 2);
    sym_pool
        .replace_layer_geometry_unless(
            &renderer.queue,
            coords,
            LayerGeometryUpload {
                style_layer: std::sync::Arc::new(style_layer("place-label")),
                geometry: &geom,
                layer_metadata: EmptyLayerMetadata([0; 0]),
                feature_metadata: &[],
            },
            |_| false,
        )
        .expect("symbol upload");

    let entry = &sym_pool.index().get_layers(coords).expect("sym")[0];
    assert!(entry.indices_buffer_range().is_empty());
    assert!(sym_pool.layer_slabs.is_empty());
    assert!(sym_pool.feature_slabs.is_empty());
    assert!(sym_pool.index_u16_slabs.is_empty());
    assert!(sym_pool.index_native_slabs.is_empty());
}

#[tokio::test]
async fn gpu_pool_packs_uniform_fill_into_4_byte_compact_vertices_with_zero_feature_slab() {
    use crate::{headless::create_headless_renderer, vector::VectorBufferPool};

    let (_, renderer) = create_headless_renderer(32, 32, None)
        .await
        .expect("renderer");
    let mut pool = VectorBufferPool::from_device(&renderer.device)
        .with_decoupled_feature_metadata()
        .with_shared_layer_metadata();

    let coords = WorldTileCoords::from((0, 0, 10_u8.into()));
    let geom = OverAlignedVertexBuffer::from_iters(
        vec![ShaderVertex::new([128.0, -32768.0], [0.0, 0.0]); 100],
        [0_u32, 1, 2],
        3,
    );
    let mut fill_layer = style_layer("water");
    fill_layer.type_ = "fill".into();
    pool.replace_layer_geometry_layer_uniform_shared_unless(
        &renderer.queue,
        coords,
        UniformLayerUpload {
            style_layer: std::sync::Arc::new(fill_layer),
            geometry: &geom,
            layer_metadata: ShaderLayerMetadata::new(0.0, 1.0, [0.0; 2]),
            uniform_feature: FillShaderFeatureMetadata::default(),
            records: 100,
        },
        None,
        |_| false,
    )
    .expect("compact fill upload");

    let entry = &pool.index().get_layers(coords).expect("water")[0];
    assert!(entry.is_compact_fill());
    assert_eq!(
        (entry.vertices_buffer_range().end - entry.vertices_buffer_range().start) as usize,
        100 * 4
    );
    assert!(entry.feature_metadata_buffer_range().is_empty());
    assert!(pool.feature_slabs.is_empty());
}

#[tokio::test]
async fn gpu_pool_packs_uniform_outlined_fill_into_8_byte_compact_vertices_with_zero_feature_slab()
{
    use crate::{headless::create_headless_renderer, vector::VectorBufferPool};

    let (_, renderer) = create_headless_renderer(32, 32, None)
        .await
        .expect("renderer");
    let mut pool = VectorBufferPool::from_device(&renderer.device)
        .with_decoupled_feature_metadata()
        .with_shared_layer_metadata();

    let coords = WorldTileCoords::from((0, 0, 10_u8.into()));
    let mut verts = vec![ShaderVertex::new([128.0, 256.0], [0.0, 0.0]); 50];
    verts.extend(vec![ShaderVertex::new([128.0, 256.0], [1.5, -1.5]); 50]);
    let geom = OverAlignedVertexBuffer::from_iters(verts, [0_u32, 1, 2], 3);
    let mut fill_layer = style_layer("building");
    fill_layer.type_ = "fill".into();
    pool.replace_layer_geometry_layer_uniform_shared_unless(
        &renderer.queue,
        coords,
        UniformLayerUpload {
            style_layer: std::sync::Arc::new(fill_layer),
            geometry: &geom,
            layer_metadata: ShaderLayerMetadata::new(0.0, 1.0, [0.0; 2]),
            uniform_feature: FillShaderFeatureMetadata::default(),
            records: 100,
        },
        None,
        |_| false,
    )
    .expect("compact outlined fill upload");

    let entry = &pool.index().get_layers(coords).expect("building")[0];
    assert_eq!(
        entry.compact_format(),
        crate::render::shaders::CompactVertexFormat::OutlinedFill
    );
    assert_eq!(
        (entry.vertices_buffer_range().end - entry.vertices_buffer_range().start) as usize,
        100 * 8
    );
    assert!(entry.feature_metadata_buffer_range().is_empty());
    assert!(pool.feature_slabs.is_empty());
}

fn circle_style_layer(id: &str) -> StyleLayer {
    serde_json::from_value(serde_json::json!({
        "id": id, "type": "circle", "source": "s", "source-layer": "place"
    }))
    .expect("valid circle style layer")
}

#[tokio::test]
async fn gpu_pool_packs_uniform_instanced_circles_into_4_bytes_per_circle() {
    use crate::{headless::create_headless_renderer, vector::VectorBufferPool};

    let (_, renderer) = create_headless_renderer(32, 32, None)
        .await
        .expect("renderer");
    let mut pool = VectorBufferPool::from_device(&renderer.device)
        .with_decoupled_feature_metadata()
        .with_shared_layer_metadata();

    let coords = WorldTileCoords::from((0, 0, 10_u8.into()));
    let verts: Vec<ShaderVertex> = (0..1_000)
        .map(|i| {
            let mut v = ShaderVertex::new([(i % 4096) as f32, ((i * 3) % 4096) as f32], [5.0, 1.0]);
            v.distance = -1.0;
            v
        })
        .collect();
    let geom = OverAlignedVertexBuffer::from_vecs(verts, Vec::new(), 1_000);
    let circle_layer = circle_style_layer("poi-dots");
    pool.replace_layer_geometry_layer_uniform_shared_unless(
        &renderer.queue,
        coords,
        UniformLayerUpload {
            style_layer: std::sync::Arc::new(circle_layer),
            geometry: &geom,
            layer_metadata: ShaderLayerMetadata::new(0.0, 1.0, [0.0; 2]),
            uniform_feature: FillShaderFeatureMetadata::default(),
            records: 1_000,
        },
        None,
        |_| false,
    )
    .expect("uniform compact circle upload");

    let entry = &pool.index().get_layers(coords).expect("poi-dots")[0];
    assert!(entry.is_compact_circle());
    assert_eq!(
        entry.vertices_buffer_range().end - entry.vertices_buffer_range().start,
        4_000
    );
    assert!(entry.indices_buffer_range().is_empty());
    assert!(entry.feature_metadata_buffer_range().is_empty());
    assert_eq!(entry.indices_range().len(), 1_000);
}

#[tokio::test]
async fn gpu_pool_packs_per_feature_circles_into_8_bytes_and_elevated_into_16_bytes() {
    use crate::{headless::create_headless_renderer, vector::VectorBufferPool};

    let (_, renderer) = create_headless_renderer(32, 32, None)
        .await
        .expect("renderer");
    let mut pool = VectorBufferPool::from_device(&renderer.device)
        .with_decoupled_feature_metadata()
        .with_shared_layer_metadata();

    let layer_arc = std::sync::Arc::new(circle_style_layer("poi-colored"));

    let flat_coords = WorldTileCoords::from((0, 0, 10_u8.into()));
    let flat_verts: Vec<ShaderVertex> = (0..1_000)
        .map(|i| {
            let mut v = ShaderVertex::new([(i % 4096) as f32, ((i * 5) % 4096) as f32], [5.0, 0.0]);
            v.distance = -1.0;
            v
        })
        .collect();
    let flat_geom = OverAlignedVertexBuffer::from_vecs(flat_verts, Vec::new(), 1_000);
    let fm = vec![FillShaderFeatureMetadata::default(); 1_000];
    pool.replace_layer_geometry_unless(
        &renderer.queue,
        flat_coords,
        LayerGeometryUpload {
            style_layer: layer_arc.clone(),
            geometry: &flat_geom,
            layer_metadata: ShaderLayerMetadata::new(0.0, 1.0, [0.0; 2]),
            feature_metadata: &fm,
        },
        |_| false,
    )
    .expect("per-feature compact circle upload");

    let flat_entry = &pool.index().get_layers(flat_coords).expect("flat")[0];
    assert!(flat_entry.is_compact_circle());
    assert_eq!(
        flat_entry.vertices_buffer_range().end - flat_entry.vertices_buffer_range().start,
        4_000
    );
    assert_eq!(
        flat_entry.feature_metadata_buffer_range().end
            - flat_entry.feature_metadata_buffer_range().start,
        4_000
    );
    assert!(flat_entry.indices_buffer_range().is_empty());

    let elev_coords = WorldTileCoords::from((1, 0, 10_u8.into()));
    let elev_verts: Vec<ShaderVertex> = (0..100)
        .map(|i| {
            let mut v = ShaderVertex::new([i as f32, i as f32], [5.0, 0.0]);
            v.elevation = 120.0;
            v
        })
        .collect();
    let elev_geom = OverAlignedVertexBuffer::from_vecs(elev_verts, Vec::new(), 100);
    let elev_fm = vec![FillShaderFeatureMetadata::default(); 100];
    pool.replace_layer_geometry_unless(
        &renderer.queue,
        elev_coords,
        LayerGeometryUpload {
            style_layer: layer_arc,
            geometry: &elev_geom,
            layer_metadata: ShaderLayerMetadata::new(0.0, 1.0, [0.0; 2]),
            feature_metadata: &elev_fm,
        },
        |_| false,
    )
    .expect("elevated standard circle upload");

    let elev_entry = &pool.index().get_layers(elev_coords).expect("elev")[0];
    assert_eq!(
        elev_entry.compact_format(),
        crate::render::shaders::CompactVertexFormat::Standard
    );
    assert_eq!(
        elev_entry.vertices_buffer_range().end - elev_entry.vertices_buffer_range().start,
        1_600
    );
    assert!(elev_entry.indices_buffer_range().is_empty());
}
