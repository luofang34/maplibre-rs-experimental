//! Shadow caster WGSL exports, [`Shader`] implementations, and depth-only pipeline compilation.

use super::layouts::{
    caster_tile_meta_layout, compact_extrusion_vertex_layout, extrusion_layer_layout,
    feature_color_layout, mesh_layer_layout, mesh_vertex_layout, std_extrusion_vertex_layout,
    terrain_vertex_layout,
};
use crate::render::{
    resource::{
        create_bind_group_layout_cached, create_shader_module_from_wgsl, FragmentState, VertexState,
    },
    shaders::Shader,
    shadow::ShadowCasterUniforms,
};

const SHADOW_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_DEPTH_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 2,
    slope_scale: 1.5,
    clamp: 0.0,
};

/// Returns the minified WGSL source for terrain shadow casting.
pub(crate) fn terrain_shadow_wgsl() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Parts(&[
        crate::render::shaders::parts::TERRAIN_SURFACE_WGSL,
        include_str!(concat!(
            env!("OUT_DIR"),
            "/wgsl/engine/render/gpu/shaders/shadow_terrain.vertex.wgsl"
        )),
    ])
}

/// Returns the minified WGSL source for standard and compact extrusion shadow casting.
pub(crate) fn extrusion_shadow_wgsl() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Static(include_str!(concat!(
        env!("OUT_DIR"),
        "/wgsl/engine/render/gpu/shaders/shadow_extrusion.vertex.wgsl"
    )))
}

/// Returns the minified WGSL source for 3D landmark mesh shadow casting.
pub(crate) fn mesh_shadow_wgsl() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Static(include_str!(concat!(
        env!("OUT_DIR"),
        "/wgsl/engine/render/gpu/shaders/shadow_mesh.vertex.wgsl"
    )))
}

/// Returns the minified WGSL source for map-aligned elevated line shadow casting.
pub(crate) fn line_shadow_wgsl() -> crate::render::resource::ShaderSource {
    crate::render::resource::ShaderSource::Static(include_str!(concat!(
        env!("OUT_DIR"),
        "/wgsl/engine/render/gpu/shaders/shadow_line.vertex.wgsl"
    )))
}

/// Shader description for unskirted terrain shadow casting.
pub(crate) struct ShadowTerrainShader;

impl Shader for ShadowTerrainShader {
    fn describe_vertex(&self) -> VertexState {
        VertexState {
            source: terrain_shadow_wgsl(),
            entry_point: "main",
            buffers: vec![terrain_vertex_layout()],
        }
    }

    fn describe_fragment(&self) -> FragmentState {
        FragmentState {
            source: terrain_shadow_wgsl(),
            entry_point: "depth_fragment",
            targets: Vec::new(),
        }
    }
}

/// Shader description for standard or compact `fill-extrusion` shadow casting.
pub(crate) struct ShadowExtrusionShader {
    /// Uses 8-byte compact extrusion vertices when `true`.
    pub(crate) compact: bool,
    /// Reads feature color from layer metadata slot 2 when `true`.
    pub(crate) uniform_feature_metadata: bool,
}

impl Shader for ShadowExtrusionShader {
    fn describe_vertex(&self) -> VertexState {
        let (entry_point, buffers) = if self.compact {
            (
                "compact_main",
                vec![
                    compact_extrusion_vertex_layout(),
                    caster_tile_meta_layout(),
                    extrusion_layer_layout(false),
                ],
            )
        } else {
            let mut buffers = vec![
                std_extrusion_vertex_layout(),
                caster_tile_meta_layout(),
                extrusion_layer_layout(self.uniform_feature_metadata),
            ];
            if !self.uniform_feature_metadata {
                buffers.push(feature_color_layout());
            }
            ("main", buffers)
        };
        VertexState {
            source: extrusion_shadow_wgsl(),
            entry_point,
            buffers,
        }
    }

    fn describe_fragment(&self) -> FragmentState {
        FragmentState {
            source: extrusion_shadow_wgsl(),
            entry_point: "depth_fragment",
            targets: Vec::new(),
        }
    }
}

/// Shader description for 3D landmark mesh shadow casting.
pub(crate) struct ShadowMeshShader {
    /// Reads feature color from layer metadata slot 2 when `true`.
    pub(crate) uniform_feature_metadata: bool,
}

impl Shader for ShadowMeshShader {
    fn describe_vertex(&self) -> VertexState {
        let mut buffers = vec![
            mesh_vertex_layout(),
            caster_tile_meta_layout(),
            mesh_layer_layout(self.uniform_feature_metadata),
        ];
        if !self.uniform_feature_metadata {
            buffers.push(feature_color_layout());
        }
        VertexState {
            source: mesh_shadow_wgsl(),
            entry_point: "main",
            buffers,
        }
    }

    fn describe_fragment(&self) -> FragmentState {
        FragmentState {
            source: mesh_shadow_wgsl(),
            entry_point: "depth_fragment",
            targets: Vec::new(),
        }
    }
}

/// Shader description for map-aligned elevated line shadow casting.
pub(crate) struct ShadowLineShader {
    /// Reads feature color from layer metadata slot 2 when `true`.
    pub(crate) uniform_feature_metadata: bool,
}

impl Shader for ShadowLineShader {
    fn describe_vertex(&self) -> VertexState {
        let mut buffers = vec![
            std_extrusion_vertex_layout(),
            super::layouts::caster_line_tile_meta_layout(),
            super::layouts::line_layer_layout(self.uniform_feature_metadata),
        ];
        if !self.uniform_feature_metadata {
            buffers.push(feature_color_layout());
        }
        VertexState {
            source: line_shadow_wgsl(),
            entry_point: "main",
            buffers,
        }
    }

    fn describe_fragment(&self) -> FragmentState {
        FragmentState {
            source: line_shadow_wgsl(),
            entry_point: "depth_fragment",
            targets: Vec::new(),
        }
    }
}

/// Compiled depth-only pipelines used inside `SHADOW_PASS`.
pub(crate) struct ShadowPipelines {
    pub(crate) terrain: Option<wgpu::RenderPipeline>,
    pub(crate) extrusion_std: wgpu::RenderPipeline,
    pub(crate) extrusion_std_uniform: wgpu::RenderPipeline,
    pub(crate) extrusion_compact: wgpu::RenderPipeline,
    pub(crate) mesh_std: wgpu::RenderPipeline,
    pub(crate) mesh_std_uniform: wgpu::RenderPipeline,
    pub(crate) line_std: Option<wgpu::RenderPipeline>,
    pub(crate) line_std_uniform: Option<wgpu::RenderPipeline>,
}

impl ShadowPipelines {
    pub(crate) fn new(
        device: &wgpu::Device,
        caster_layout: &wgpu::BindGroupLayout,
        terrain_entries: Option<&[wgpu::BindGroupLayoutEntry]>,
    ) -> Self {
        let terrain =
            terrain_entries.map(|entries| build_terrain_pipeline(device, caster_layout, entries));
        let caster_only_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow caster pipeline layout"),
            bind_group_layouts: &[Some(caster_layout)],
            immediate_size: 0,
        });
        let ext_mod = create_shader_module_from_wgsl(
            device,
            Some("shadow_extrusion"),
            extrusion_shadow_wgsl(),
        );
        let mesh_mod =
            create_shader_module_from_wgsl(device, Some("shadow_mesh"), mesh_shadow_wgsl());
        let (extrusion_std, extrusion_std_uniform, extrusion_compact) =
            build_extrusion_pipelines(device, &caster_only_layout, &ext_mod);
        let (mesh_std, mesh_std_uniform) =
            build_mesh_pipelines(device, &caster_only_layout, &mesh_mod);
        Self {
            terrain,
            extrusion_std,
            extrusion_std_uniform,
            extrusion_compact,
            mesh_std,
            mesh_std_uniform,
            line_std: None,
            line_std_uniform: None,
        }
    }

    pub(crate) fn ensure_terrain_pipeline(
        &mut self,
        device: &wgpu::Device,
        caster_layout: &wgpu::BindGroupLayout,
        terrain_entries: &[wgpu::BindGroupLayoutEntry],
    ) {
        if self.terrain.is_none() {
            self.terrain = Some(build_terrain_pipeline(
                device,
                caster_layout,
                terrain_entries,
            ));
        }
    }

    pub(crate) fn ensure_line_pipelines(
        &mut self,
        device: &wgpu::Device,
        caster_layout: &wgpu::BindGroupLayout,
        dash_entries: &[wgpu::BindGroupLayoutEntry],
    ) {
        if self.line_std.is_some() && self.line_std_uniform.is_some() {
            return;
        }
        let dash_group1 =
            create_bind_group_layout_cached(device, Some("line dash layout"), dash_entries);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow line pipeline layout"),
            bind_group_layouts: &[Some(caster_layout), Some(&dash_group1)],
            immediate_size: 0,
        });
        let module =
            create_shader_module_from_wgsl(device, Some("shadow_line"), line_shadow_wgsl());
        let std_vtx = ShadowLineShader {
            uniform_feature_metadata: false,
        }
        .describe_vertex();
        let uni_vtx = ShadowLineShader {
            uniform_feature_metadata: true,
        }
        .describe_vertex();
        self.line_std = Some(build_depth_pipeline(
            device,
            "shadow_line_std_pipeline",
            &layout,
            &module,
            &std_vtx,
        ));
        self.line_std_uniform = Some(build_depth_pipeline(
            device,
            "shadow_line_std_uniform_pipeline",
            &layout,
            &module,
            &uni_vtx,
        ));
    }
}

fn build_terrain_pipeline(
    device: &wgpu::Device,
    caster_layout: &wgpu::BindGroupLayout,
    terrain_entries: &[wgpu::BindGroupLayoutEntry],
) -> wgpu::RenderPipeline {
    let terrain_group1 =
        create_bind_group_layout_cached(device, Some("shadow terrain group1"), terrain_entries);
    let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow terrain pipeline layout"),
        bind_group_layouts: &[Some(caster_layout), Some(&terrain_group1)],
        immediate_size: 0,
    });
    let terrain_mod =
        create_shader_module_from_wgsl(device, Some("shadow_terrain"), terrain_shadow_wgsl());
    build_depth_pipeline(
        device,
        "shadow_terrain_pipeline",
        &terrain_layout,
        &terrain_mod,
        &ShadowTerrainShader.describe_vertex(),
    )
}

fn build_extrusion_pipelines(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
) {
    let make = |label, compact, uniform_feature_metadata| {
        let vtx = ShadowExtrusionShader {
            compact,
            uniform_feature_metadata,
        }
        .describe_vertex();
        build_depth_pipeline(device, label, layout, module, &vtx)
    };
    (
        make("shadow_extrusion_std_pipeline", false, false),
        make("shadow_extrusion_std_uniform_pipeline", false, true),
        make("shadow_extrusion_compact_pipeline", true, false),
    )
}

fn build_mesh_pipelines(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
) -> (wgpu::RenderPipeline, wgpu::RenderPipeline) {
    let make = |label, uniform_feature_metadata| {
        let vtx = ShadowMeshShader {
            uniform_feature_metadata,
        }
        .describe_vertex();
        build_depth_pipeline(device, label, layout, module, &vtx)
    };
    (
        make("shadow_mesh_std_pipeline", false),
        make("shadow_mesh_std_uniform_pipeline", true),
    )
}

pub(crate) fn create_caster_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    create_bind_group_layout_cached(
        device,
        Some("shadow caster group0"),
        &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: std::num::NonZeroU64::new(
                    std::mem::size_of::<ShadowCasterUniforms>() as u64,
                ),
            },
            count: None,
        }],
    )
}

fn build_depth_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    vertex: &VertexState,
) -> wgpu::RenderPipeline {
    let buffers: Vec<Option<wgpu::VertexBufferLayout<'_>>> = vertex
        .buffers
        .iter()
        .map(|buf| {
            Some(wgpu::VertexBufferLayout {
                array_stride: buf.array_stride,
                step_mode: buf.step_mode,
                attributes: &buf.attributes,
            })
        })
        .collect();
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vertex.entry_point),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &buffers,
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("depth_fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: SHADOW_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: SHADOW_DEPTH_BIAS,
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(super) fn create_shadow_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("shadow comparison sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}
