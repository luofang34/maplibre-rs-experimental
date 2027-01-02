//! Builds the two DEM pipelines once the renderer is up.

use crate::{
    context::MapContext,
    hillshade::resources::HillshadeResources,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        projection::ProjectionGpuResources,
        resource::{RenderPipeline, TilePipeline},
        shaders::{DemShader, DemShading, Shader},
        RenderResources, Renderer,
    },
    schedule::system::{SystemError, SystemResult},
};

/// Bind group layout of the per-layer uniforms, shared by both pipelines.
fn uniform_layout() -> Vec<wgpu::BindGroupLayoutEntry> {
    vec![wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }]
}

#[derive(Default)]
struct HillshadeStyleCache {
    rev: Option<u64>,
    has_dem_layers: bool,
    active_key: Option<(u64, u64)>,
    has_active_dem_layers: bool,
}

pub fn resource_system(
    MapContext {
        world,
        style,
        view_state,
        renderer:
            Renderer {
                device,
                resources: RenderResources { surface, .. },
                settings,
                ..
            },
        ..
    }: &mut MapContext,
) -> SystemResult {
    let style_rev = style.revision();
    let style_zoom = view_state.style_zoom().value();
    let load_complete = crate::render::frame_signals::initial_load_complete(world);
    let (has_dem_layers, has_active_dem_layers) = {
        let cache = world.resources.get_or_init_mut::<HillshadeStyleCache>();
        let has_any = if cache.rev == Some(style_rev) {
            cache.has_dem_layers
        } else {
            let has = style
                .layers
                .iter()
                .any(|layer| !layer.is_hidden() && super::dem_layer_kind(&layer.type_).is_some());
            cache.rev = Some(style_rev);
            cache.has_dem_layers = has;
            cache.active_key = None;
            has
        };
        let active_key = (style_rev, style_zoom.to_bits());
        let has_active = if !has_any {
            false
        } else if cache.active_key == Some(active_key) {
            cache.has_active_dem_layers
        } else {
            let active = style.layers.iter().any(|layer| {
                !layer.is_hidden()
                    && super::dem_layer_kind(&layer.type_).is_some()
                    && layer.is_visible_at(style_zoom)
            });
            cache.active_key = Some(active_key);
            cache.has_active_dem_layers = active;
            active
        };
        (has_any, has_active)
    };
    let has_dem_tiles = !world
        .tiles
        .pyramid_of::<crate::terrain::DemLayersComponent>()
        .is_empty();
    let should_init = if load_complete {
        has_dem_layers
    } else {
        has_active_dem_layers || has_dem_tiles
    };
    let Some((hillshade_resources, Initialized(projection_resources))) =
        world.resources.query_mut::<(
            &mut Eventually<HillshadeResources>,
            &mut Eventually<ProjectionGpuResources>,
        )>()
    else {
        return Err(SystemError::Dependencies);
    };
    if matches!(hillshade_resources, Eventually::Uninitialized) && !should_init {
        return Ok(());
    }

    hillshade_resources.initialize(|| {
        let build = |name: &'static str, shading: DemShading| {
            let shader = DemShader {
                format: surface.surface_format(),
                shading,
            };
            let mut descriptor = TilePipeline::new(
                name.into(),
                *settings,
                shader.describe_vertex(),
                shader.describe_fragment(),
                crate::render::resource::TilePipelineOptions {
                    depth_stencil_enabled: true,
                    update_stencil: false,
                    debug_stencil: false,
                    wireframe: false,
                    multisampling: surface.is_multisampling_supported(settings.msaa),
                    textured: true,
                },
            )
            .describe_render_pipeline();
            if let Some(state) = &mut descriptor.depth_stencil {
                // Shaded colours are translucent: like a raster tile, a DEM tile draws only
                // inside its own mask and inverts what it passes, so where a child covers its
                // parent the pixel is shaded once, as GL JS shades it.
                state.stencil.front.pass_op = wgpu::StencilOperation::Invert;
                state.stencil.back.pass_op = wgpu::StencilOperation::Invert;
            }
            // The raster flag gives group 1 the tile texture; the layer uniforms follow.
            descriptor
                .layout
                .get_or_insert_with(Vec::new)
                .push(uniform_layout());
            descriptor.initialize_with_prefix_layouts(device, &[projection_resources.as_ref()])
        };
        HillshadeResources::new(
            build("hillshade_pipeline", DemShading::Hillshade),
            build("color_relief_pipeline", DemShading::ColorRelief),
        )
    });
    Ok(())
}
