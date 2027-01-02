//! Extruded polygon shader: the vector buffer layout with the extrusion slots exposed.

use super::{
    attribute, ExtrusionLayerMetadata, FillShaderFeatureMetadata, GpuShaderVertex, Shader,
    ShaderTileMetadata,
};
use crate::render::resource::{FragmentState, VertexBufferLayout, VertexState};

/// Which pass of an extrusion a pipeline draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtrusionPass {
    /// Depth only, so the colour pass shades just the nearest surface of the layer.
    Depth,
    /// Lit colour where the depth pass left its nearest surface, once per pixel.
    Color,
    /// Lit colour interpolated from per-fragment `["elevation"]` stops.
    ElevationColor,
    /// The colour pass with an image in place of the colour.
    PatternColor,
    /// Back-facing shell of a translucent 3D volume, depth-tested without writing depth.
    TranslucentBack,
    /// Front-facing shell of a translucent 3D volume, depth-tested without writing depth.
    TranslucentFront,
    /// Back-facing shell of a patterned translucent 3D volume.
    TranslucentPatternBack,
    /// Front-facing shell of a patterned translucent 3D volume.
    TranslucentPatternFront,
}

/// Fullscreen 3-vertex triangle pass clearing bit 7 (`STENCIL_MARK`) without re-transforming tile geometry.
pub struct StencilClearShader {
    /// Format of the color attachment used by the render pipeline.
    pub format: wgpu::TextureFormat,
}

impl Shader for StencilClearShader {
    fn describe_vertex(&self) -> VertexState {
        VertexState {
            source: crate::render::resource::ShaderSource::Static(include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/stencil_clear.vertex.wgsl"
            ))),
            entry_point: "main",
            buffers: Vec::new(),
        }
    }

    fn describe_fragment(&self) -> FragmentState {
        FragmentState {
            source: crate::render::resource::ShaderSource::Parts(&[
                super::parts::SHADOW_WGSL,
                super::parts::FILL_EXTRUSION_FRAGMENT_WGSL,
            ]),
            entry_point: "depth_flat",
            targets: vec![Some(wgpu::ColorTargetState {
                format: self.format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::empty(),
            })],
        }
    }
}

/// Walls and roofs lit by the root light, with premultiplied-alpha output.
pub struct FillExtrusionShader {
    /// Format of the color attachment used by the render pipeline.
    pub format: wgpu::TextureFormat,
    /// Whether colour is written.
    pub pass: ExtrusionPass,
}

fn extrusion_globe_vertex_source() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Parts(&[
        super::parts::PROJECTION_WGSL,
        super::parts::FILL_EXTRUSION_COMMON_WGSL,
        include_str!(concat!(
            env!("OUT_DIR"),
            "/wgsl/engine/render/gpu/shaders/fill_extrusion.vertex.wgsl"
        )),
    ])
}

fn extrusion_flat_vertex_source() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Parts(&[
        super::parts::FILL_EXTRUSION_COMMON_WGSL,
        include_str!(concat!(
            env!("OUT_DIR"),
            "/wgsl/engine/render/gpu/shaders/fill_extrusion_flat.vertex.wgsl"
        )),
    ])
}

fn extrusion_pattern_vertex_source() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Parts(&[
        super::parts::PROJECTION_WGSL,
        super::parts::FILL_EXTRUSION_COMMON_WGSL,
        include_str!(concat!(
            env!("OUT_DIR"),
            "/wgsl/engine/render/gpu/shaders/fill_extrusion_pattern.vertex.wgsl"
        )),
    ])
}

fn extrusion_elevation_vertex_source() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Parts(&[
        super::parts::PROJECTION_WGSL,
        super::parts::FILL_EXTRUSION_COMMON_WGSL,
        include_str!(concat!(
            env!("OUT_DIR"),
            "/wgsl/engine/render/gpu/shaders/fill_extrusion_elevation.vertex.wgsl"
        )),
    ])
}

fn extrusion_translucent_pattern_vertex_source() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Parts(&[
        super::parts::PROJECTION_WGSL,
        super::parts::FILL_EXTRUSION_COMMON_WGSL,
        include_str!(concat!(
            env!("OUT_DIR"),
            "/wgsl/engine/render/gpu/shaders/fill_extrusion_translucent_pattern.vertex.wgsl"
        )),
    ])
}

fn standard_vertex_stage(
    pass: ExtrusionPass,
    globe: bool,
) -> (crate::render::resource::ShaderSource, &'static str) {
    match (pass, globe) {
        (ExtrusionPass::Depth, true) => (extrusion_globe_vertex_source(), "depth_main"),
        (ExtrusionPass::Depth, false) => (extrusion_flat_vertex_source(), "flat_depth_main"),
        (ExtrusionPass::Color, true) => (extrusion_globe_vertex_source(), "main"),
        (ExtrusionPass::Color, false) => (extrusion_flat_vertex_source(), "flat_main"),
        (ExtrusionPass::ElevationColor, true) => {
            (extrusion_elevation_vertex_source(), "elevation_main")
        }
        (ExtrusionPass::ElevationColor, false) => {
            (extrusion_elevation_vertex_source(), "flat_elevation_main")
        }
        (ExtrusionPass::PatternColor, _) => (extrusion_pattern_vertex_source(), "pattern_main"),
        (ExtrusionPass::TranslucentBack, _) => {
            (extrusion_globe_vertex_source(), "translucent_back_main")
        }
        (ExtrusionPass::TranslucentFront, _) => {
            (extrusion_globe_vertex_source(), "translucent_front_main")
        }
        (ExtrusionPass::TranslucentPatternBack, _) => (
            extrusion_translucent_pattern_vertex_source(),
            "translucent_pattern_back_main",
        ),
        (ExtrusionPass::TranslucentPatternFront, _) => (
            extrusion_translucent_pattern_vertex_source(),
            "translucent_pattern_front_main",
        ),
    }
}

fn compact_vertex_stage(
    pass: ExtrusionPass,
    globe: bool,
) -> (crate::render::resource::ShaderSource, &'static str) {
    match (pass, globe) {
        (ExtrusionPass::Depth, true) => (extrusion_globe_vertex_source(), "compact_depth_main"),
        (ExtrusionPass::Depth, false) => {
            (extrusion_flat_vertex_source(), "flat_compact_depth_main")
        }
        (
            ExtrusionPass::Color | ExtrusionPass::ElevationColor | ExtrusionPass::PatternColor,
            true,
        ) => (extrusion_globe_vertex_source(), "compact_main"),
        (
            ExtrusionPass::Color | ExtrusionPass::ElevationColor | ExtrusionPass::PatternColor,
            false,
        ) => (extrusion_flat_vertex_source(), "flat_compact_main"),
        (ExtrusionPass::TranslucentBack, _) => (
            extrusion_globe_vertex_source(),
            "compact_translucent_back_main",
        ),
        (ExtrusionPass::TranslucentFront, _) => (
            extrusion_globe_vertex_source(),
            "compact_translucent_front_main",
        ),
        (ExtrusionPass::TranslucentPatternBack, _) => (
            extrusion_translucent_pattern_vertex_source(),
            "compact_translucent_pattern_back_main",
        ),
        (ExtrusionPass::TranslucentPatternFront, _) => (
            extrusion_translucent_pattern_vertex_source(),
            "compact_translucent_pattern_front_main",
        ),
    }
}

fn extrusion_layer_layout(include_uniform_color: bool) -> VertexBufferLayout {
    let mut attributes = vec![
        attribute(
            std::mem::offset_of!(ExtrusionLayerMetadata, ao_params) as u64,
            wgpu::VertexFormat::Float32x2,
            11,
        ),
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

fn extrusion_flat_tile_layout() -> VertexBufferLayout {
    let mut layout = ShaderTileMetadata::basic_layout();
    layout.attributes.push(attribute(
        std::mem::offset_of!(ShaderTileMetadata, tile_mask_0) as u64,
        wgpu::VertexFormat::Uint32x4,
        3,
    ));
    layout.attributes.push(attribute(
        std::mem::offset_of!(ShaderTileMetadata, tile_mask_1) as u64,
        wgpu::VertexFormat::Uint32x4,
        11,
    ));
    layout
}

fn extrusion_flat_layer_layout(include_uniform_color: bool) -> VertexBufferLayout {
    let mut attributes = vec![
        attribute(
            std::mem::offset_of!(ExtrusionLayerMetadata, ao_params) as u64,
            wgpu::VertexFormat::Float32x4,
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

/// Compact 8-byte vertex layout for uniform-height/base extruded polygons (`FillExtrusionCompactShader`).
pub struct FillExtrusionCompactShader {
    /// Format of the color attachment used by the render pipeline.
    pub format: wgpu::TextureFormat,
    /// Which pass of an extrusion the pipeline draws.
    pub pass: ExtrusionPass,
}

fn extrusion_fragment_entry(pass: ExtrusionPass, globe: bool) -> &'static str {
    match pass {
        ExtrusionPass::PatternColor => "pattern_main",
        ExtrusionPass::Depth => {
            if globe {
                "depth_globe"
            } else {
                "depth_flat_masked"
            }
        }
        ExtrusionPass::TranslucentBack | ExtrusionPass::TranslucentFront => "translucent_main",
        ExtrusionPass::TranslucentPatternBack | ExtrusionPass::TranslucentPatternFront => "main",
        ExtrusionPass::Color | ExtrusionPass::ElevationColor => {
            if globe {
                "main"
            } else {
                "main_flat"
            }
        }
    }
}

fn extrusion_vertex_layout() -> VertexBufferLayout {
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

fn extrusion_feature_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: std::mem::size_of::<FillShaderFeatureMetadata>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: vec![attribute(0, wgpu::VertexFormat::Unorm8x4, 8)],
    }
}

fn extrusion_compact_vertex_layout() -> VertexBufferLayout {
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

impl FillExtrusionShader {
    /// Selects either the flat zero-globe vertex entry points or the globe-aware variants.
    pub fn describe_vertex_for_globe(&self, globe: bool) -> VertexState {
        let (source, entry_point) = standard_vertex_stage(self.pass, globe);
        let flat_masked =
            !globe && matches!(self.pass, ExtrusionPass::Depth | ExtrusionPass::Color);
        let (tile_layout, layer_layout) = if flat_masked {
            (
                extrusion_flat_tile_layout(),
                extrusion_flat_layer_layout(false),
            )
        } else {
            (
                ShaderTileMetadata::basic_layout(),
                extrusion_layer_layout(false),
            )
        };
        VertexState {
            source,
            entry_point,
            buffers: vec![
                extrusion_vertex_layout(),
                tile_layout,
                layer_layout,
                extrusion_feature_layout(),
            ],
        }
    }

    /// Selects the flat fragment entry points, which clip to the tile's bitmask, or the globe ones.
    pub fn describe_fragment_for_globe(&self, globe: bool) -> FragmentState {
        let source = match self.pass {
            ExtrusionPass::ElevationColor => {
                crate::render::resource::ShaderSource::Static(include_str!(concat!(
                    env!("OUT_DIR"),
                    "/wgsl/engine/render/gpu/shaders/fill_extrusion_elevation.fragment.wgsl"
                )))
            }
            ExtrusionPass::TranslucentPatternBack | ExtrusionPass::TranslucentPatternFront => {
                crate::render::resource::ShaderSource::Static(include_str!(concat!(
                    env!("OUT_DIR"),
                    "/wgsl/engine/render/gpu/shaders/fill_extrusion_translucent_pattern.fragment.wgsl"
                )))
            }
            _ => crate::render::resource::ShaderSource::Parts(&[
                super::parts::SHADOW_WGSL,
                super::parts::FILL_EXTRUSION_FRAGMENT_WGSL,
            ]),
        };
        FragmentState {
            source,
            entry_point: extrusion_fragment_entry(self.pass, globe),
            targets: vec![Some(wgpu::ColorTargetState {
                format: self.format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: match self.pass {
                    ExtrusionPass::Depth => wgpu::ColorWrites::empty(),
                    ExtrusionPass::Color
                    | ExtrusionPass::ElevationColor
                    | ExtrusionPass::PatternColor
                    | ExtrusionPass::TranslucentBack
                    | ExtrusionPass::TranslucentFront
                    | ExtrusionPass::TranslucentPatternBack
                    | ExtrusionPass::TranslucentPatternFront => wgpu::ColorWrites::ALL,
                },
            })],
        }
    }

    /// Fragment stage of a depth or colour pass over a flat tile that no finer tile covers: it
    /// has no clip test, so hidden surfaces are rejected before shading.
    pub(crate) fn describe_whole_tile_fragment(&self) -> FragmentState {
        FragmentState {
            entry_point: if self.pass == ExtrusionPass::Depth {
                "depth_flat"
            } else {
                "main_whole"
            },
            ..self.describe_fragment_for_globe(false)
        }
    }
}

impl Shader for FillExtrusionShader {
    fn describe_vertex(&self) -> VertexState {
        self.describe_vertex_for_globe(true)
    }

    fn describe_fragment(&self) -> FragmentState {
        self.describe_fragment_for_globe(true)
    }
}

impl FillExtrusionCompactShader {
    /// Selects either the flat zero-globe vertex entry points or the globe-aware variants.
    pub fn describe_vertex_for_globe(&self, globe: bool) -> VertexState {
        let (source, entry_point) = compact_vertex_stage(self.pass, globe);
        let flat_masked =
            !globe && matches!(self.pass, ExtrusionPass::Depth | ExtrusionPass::Color);
        let (tile_layout, layer_layout) = if flat_masked {
            (
                extrusion_flat_tile_layout(),
                extrusion_flat_layer_layout(false),
            )
        } else {
            (
                ShaderTileMetadata::basic_layout(),
                extrusion_layer_layout(false),
            )
        };
        VertexState {
            source,
            entry_point,
            buffers: vec![
                extrusion_compact_vertex_layout(),
                tile_layout,
                layer_layout,
                extrusion_feature_layout(),
            ],
        }
    }

    /// Selects the flat fragment entry points, which clip to the tile's bitmask, or the globe ones.
    pub fn describe_fragment_for_globe(&self, globe: bool) -> FragmentState {
        FillExtrusionShader {
            format: self.format,
            pass: self.pass,
        }
        .describe_fragment_for_globe(globe)
    }
}

impl Shader for FillExtrusionCompactShader {
    fn describe_vertex(&self) -> VertexState {
        self.describe_vertex_for_globe(true)
    }

    fn describe_fragment(&self) -> FragmentState {
        self.describe_fragment_for_globe(true)
    }
}
