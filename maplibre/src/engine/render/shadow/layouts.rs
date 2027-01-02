//! Vertex buffer layouts for depth-only shadow caster pipelines.

use crate::render::{
    resource::VertexBufferLayout,
    shaders::{
        attribute, ExtrusionLayerMetadata, FillShaderFeatureMetadata, GpuShaderVertex,
        MeshLayerMetadata, MeshVertex, TerrainVertex,
    },
    shadow::TileCasterMeta,
};

pub(super) fn terrain_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: std::mem::size_of::<TerrainVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: vec![
            attribute(0, wgpu::VertexFormat::Sint16x2, 0),
            attribute(
                wgpu::VertexFormat::Sint16x2.size(),
                wgpu::VertexFormat::Uint16x2,
                1,
            ),
        ],
    }
}

pub(super) fn caster_tile_meta_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: std::mem::size_of::<TileCasterMeta>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: vec![
            attribute(
                std::mem::offset_of!(TileCasterMeta, tile_merc) as u64,
                wgpu::VertexFormat::Float32x4,
                2,
            ),
            attribute(
                std::mem::offset_of!(TileCasterMeta, zoom_factor) as u64,
                wgpu::VertexFormat::Float32,
                9,
            ),
        ],
    }
}

pub(super) fn std_extrusion_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: std::mem::size_of::<GpuShaderVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: wgpu::vertex_attr_array![
            0 => Sint16x2,
            1 => Uint32,
            10 => Uint32x2
        ]
        .to_vec(),
    }
}

pub(super) fn compact_extrusion_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: 8,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: wgpu::vertex_attr_array![
            0 => Sint16x2,
            1 => Uint32
        ]
        .to_vec(),
    }
}

pub(super) fn extrusion_layer_layout(include_uniform_color: bool) -> VertexBufferLayout {
    let mut attributes = vec![
        attribute(
            std::mem::offset_of!(ExtrusionLayerMetadata, translate) as u64,
            wgpu::VertexFormat::Float32x2,
            15,
        ),
        attribute(
            std::mem::offset_of!(ExtrusionLayerMetadata, light_color) as u64,
            wgpu::VertexFormat::Float32x4,
            12,
        ),
        attribute(
            std::mem::offset_of!(ExtrusionLayerMetadata, shading_params) as u64,
            wgpu::VertexFormat::Float32x4,
            13,
        ),
        attribute(
            std::mem::offset_of!(ExtrusionLayerMetadata, light_position) as u64,
            wgpu::VertexFormat::Float32x4,
            14,
        ),
    ];
    if include_uniform_color {
        attributes.push(attribute(
            std::mem::offset_of!(ExtrusionLayerMetadata, uniform_color) as u64,
            wgpu::VertexFormat::Float32x4,
            8,
        ));
    }
    VertexBufferLayout {
        array_stride: std::mem::size_of::<ExtrusionLayerMetadata>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes,
    }
}

pub(super) fn mesh_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: std::mem::size_of::<MeshVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: vec![
            attribute(
                std::mem::offset_of!(MeshVertex, position) as u64,
                wgpu::VertexFormat::Float32x2,
                0,
            ),
            attribute(
                std::mem::offset_of!(MeshVertex, elevation) as u64,
                wgpu::VertexFormat::Float32,
                1,
            ),
        ],
    }
}

pub(super) fn mesh_layer_layout(include_uniform_color: bool) -> VertexBufferLayout {
    let mut attributes = vec![
        attribute(
            std::mem::offset_of!(MeshLayerMetadata, translate) as u64,
            wgpu::VertexFormat::Float32x2,
            15,
        ),
        attribute(
            std::mem::offset_of!(MeshLayerMetadata, light_color) as u64,
            wgpu::VertexFormat::Float32x4,
            12,
        ),
    ];
    if include_uniform_color {
        attributes.push(attribute(
            std::mem::offset_of!(MeshLayerMetadata, uniform_color) as u64,
            wgpu::VertexFormat::Float32x4,
            8,
        ));
    }
    VertexBufferLayout {
        array_stride: std::mem::size_of::<MeshLayerMetadata>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes,
    }
}

pub(super) fn feature_color_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: std::mem::size_of::<FillShaderFeatureMetadata>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: vec![attribute(0, wgpu::VertexFormat::Unorm8x4, 8)],
    }
}

pub(super) fn caster_line_tile_meta_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: std::mem::size_of::<TileCasterMeta>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: vec![
            attribute(
                std::mem::offset_of!(TileCasterMeta, tile_merc) as u64,
                wgpu::VertexFormat::Float32x4,
                2,
            ),
            attribute(
                std::mem::offset_of!(TileCasterMeta, line_units_per_px) as u64,
                wgpu::VertexFormat::Float32,
                11,
            ),
        ],
    }
}

pub(super) fn line_layer_layout(include_uniform_color: bool) -> VertexBufferLayout {
    use crate::render::shaders::LineLayerMetadata;
    let mut attributes = vec![
        attribute(
            std::mem::offset_of!(LineLayerMetadata, line_width) as u64,
            wgpu::VertexFormat::Float32,
            13,
        ),
        attribute(
            std::mem::offset_of!(LineLayerMetadata, translate) as u64,
            wgpu::VertexFormat::Float32x2,
            15,
        ),
        attribute(
            std::mem::offset_of!(LineLayerMetadata, line_params) as u64,
            wgpu::VertexFormat::Float32x4,
            3,
        ),
    ];
    if include_uniform_color {
        attributes.push(attribute(
            std::mem::offset_of!(LineLayerMetadata, uniform_color) as u64,
            wgpu::VertexFormat::Float32x4,
            8,
        ));
    }
    VertexBufferLayout {
        array_stride: std::mem::size_of::<LineLayerMetadata>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes,
    }
}
