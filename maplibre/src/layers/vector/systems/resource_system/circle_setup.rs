//! Circle render pipeline construction separated from `setup.rs` for file-size limits.

use crate::{
    render::{
        eventually::Eventually,
        resource::{FeaturePipelinePair, RenderPipeline, TilePipeline, TilePipelineOptions},
        shaders::{self, Shader},
    },
    vector::CirclePipeline,
};

#[derive(Clone, Copy, Default)]
pub(super) struct CirclePipelineNeeds {
    pub(super) standard: bool,
    pub(super) compact: bool,
    pub(super) feature_stroke: bool,
    pub(super) compact_feature_stroke: bool,
    pub(super) dynamic_radius: bool,
    pub(super) compact_dynamic_radius: bool,
}

impl CirclePipelineNeeds {
    pub(super) fn any(self) -> bool {
        self.standard
            || self.compact
            || self.feature_stroke
            || self.compact_feature_stroke
            || self.dynamic_radius
            || self.compact_dynamic_radius
    }
}

pub(super) struct CircleSetup<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) settings: crate::render::settings::RendererSettings,
    pub(super) format: wgpu::TextureFormat,
    pub(super) multisampling: bool,
    pub(super) projection: &'a wgpu::BindGroupLayout,
    pub(super) circle_draw: &'a wgpu::BindGroupLayout,
}

impl CircleSetup<'_> {
    fn compile(
        &self,
        name: &'static str,
        vertex: crate::render::resource::VertexState,
        fragment: crate::render::resource::FragmentState,
    ) -> wgpu::RenderPipeline {
        let pipeline = TilePipeline::new(
            name.into(),
            self.settings,
            vertex,
            fragment,
            TilePipelineOptions {
                depth_stencil_enabled: true,
                update_stencil: false,
                debug_stencil: true,
                wireframe: false,
                multisampling: self.multisampling,
                textured: false,
            },
        );
        pipeline
            .describe_render_pipeline()
            .initialize_with_prefix_layouts(self.device, &[self.projection, self.circle_draw])
    }

    pub(super) fn initialize(
        &self,
        circle: &mut Eventually<CirclePipeline>,
        needs: CirclePipelineNeeds,
    ) {
        if !needs.any() {
            return;
        }
        let cp = circle.initialize(CirclePipeline::default);
        let shader = shaders::CircleShader {
            format: self.format,
        };
        if needs.standard {
            cp.standard.get_or_insert_with(|| FeaturePipelinePair {
                per_vertex: self.compile(
                    "circle_pipeline",
                    shader.describe_vertex_standard(false),
                    shader.describe_fragment(),
                ),
                uniform: self.compile(
                    "circle_uniform_pipeline",
                    shader.describe_vertex_standard(true),
                    shader.describe_fragment(),
                ),
            });
        }
        if needs.compact {
            cp.compact.get_or_insert_with(|| FeaturePipelinePair {
                per_vertex: self.compile(
                    "circle_compact_pipeline",
                    shader.describe_vertex_compact(false),
                    shader.describe_fragment(),
                ),
                uniform: self.compile(
                    "circle_compact_uniform_pipeline",
                    shader.describe_vertex_compact(true),
                    shader.describe_fragment(),
                ),
            });
        }
        let stroke = shaders::CircleFeatureStrokeShader {
            format: self.format,
        };
        if needs.feature_stroke {
            cp.feature_stroke.get_or_insert_with(|| {
                self.compile(
                    "circle_feature_stroke_pipeline",
                    stroke.describe_vertex(),
                    stroke.describe_fragment(),
                )
            });
        }
        if needs.compact_feature_stroke {
            cp.compact_feature_stroke.get_or_insert_with(|| {
                self.compile(
                    "circle_compact_feature_stroke_pipeline",
                    stroke.describe_vertex_compact(),
                    stroke.describe_fragment(),
                )
            });
        }
        let dynamic = shaders::CircleDynamicRadiusShader {
            format: self.format,
        };
        if needs.dynamic_radius {
            cp.dynamic_radius.get_or_insert_with(|| {
                self.compile(
                    "circle_dynamic_radius_pipeline",
                    dynamic.describe_vertex(),
                    dynamic.describe_fragment(),
                )
            });
        }
        if needs.compact_dynamic_radius {
            cp.compact_dynamic_radius.get_or_insert_with(|| {
                self.compile(
                    "circle_compact_dynamic_radius_pipeline",
                    dynamic.describe_vertex_compact(),
                    dynamic.describe_fragment(),
                )
            });
        }
    }
}
