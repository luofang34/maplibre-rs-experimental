//! Collected shader stages validated across MSL, SPIR-V, and GLSL ES 300.

use super::super::{
    fill_extrusion::ExtrusionPass, mesh::MeshPass, texture::DemShading, AtmosphereShader,
    BackgroundPatternShader, BackgroundShader, CircleDynamicRadiusShader,
    CircleFeatureStrokeShader, CircleShader, ElevatedLineShader, FillExtrusionCompactShader,
    FillExtrusionShader, FillPatternShader, FillShader, FlatTileMaskShader,
    GlobeBackgroundPatternShader, GlobeBackgroundShader, HeatmapCompositeShader,
    HeatmapDensityShader, LineShader, MeshShader, PlainLineShader, RasterShader, Shader, SkyShader,
    StencilClearShader, SymbolShader, TerrainLineShader, TerrainShader, TileMaskShader,
};

/// A stage's WGSL and its entry point.
pub(super) type Stage = (&'static str, String, &'static str);

fn surface_shaders(format: wgpu::TextureFormat) -> Vec<(&'static str, Box<dyn Shader>)> {
    vec![
        ("terrain", Box::new(TerrainShader { format })),
        ("background", Box::new(BackgroundShader { format })),
        (
            "background pattern",
            Box::new(BackgroundPatternShader { format }),
        ),
        (
            "globe background",
            Box::new(GlobeBackgroundShader { format }),
        ),
        (
            "globe background pattern",
            Box::new(GlobeBackgroundPatternShader { format }),
        ),
        ("sky", Box::new(SkyShader { format })),
        ("atmosphere", Box::new(AtmosphereShader { format })),
        #[cfg(feature = "experimental")]
        (
            "globe daylight",
            Box::new(crate::background::daylight::GlobeDaylightShader { format }),
        ),
        ("heatmap density", Box::new(HeatmapDensityShader)),
        (
            "heatmap composite",
            Box::new(HeatmapCompositeShader { format }),
        ),
        ("fill", Box::new(FillShader { format })),
        ("fill pattern", Box::new(FillPatternShader { format })),
        ("symbol", Box::new(SymbolShader { format })),
        ("tile mask flat", Box::new(FlatTileMaskShader { format })),
        (
            "tile mask",
            Box::new(TileMaskShader {
                format,
                draw_colors: false,
                debug_lines: false,
            }),
        ),
        (
            "tile debug",
            Box::new(TileMaskShader {
                format,
                draw_colors: true,
                debug_lines: true,
            }),
        ),
        ("raster", Box::new(RasterShader { format })),
    ]
}

fn overlay_shaders(format: wgpu::TextureFormat) -> Vec<(&'static str, Box<dyn Shader>)> {
    vec![
        (
            "hillshade",
            Box::new(crate::render::shaders::DemShader {
                format,
                shading: DemShading::Hillshade,
            }),
        ),
        (
            "colour relief",
            Box::new(crate::render::shaders::DemShader {
                format,
                shading: DemShading::ColorRelief,
            }),
        ),
        (
            "line",
            Box::new(LineShader {
                format,
                clipped: false,
            }),
        ),
        (
            "line clipped",
            Box::new(LineShader {
                format,
                clipped: true,
            }),
        ),
        (
            "plain line flat",
            Box::new(PlainLineShader {
                format,
                globe: false,
                clipped: false,
            }),
        ),
        (
            "plain line flat clipped",
            Box::new(PlainLineShader {
                format,
                globe: false,
                clipped: true,
            }),
        ),
        (
            "plain line globe",
            Box::new(PlainLineShader {
                format,
                globe: true,
                clipped: false,
            }),
        ),
        ("terrain line", Box::new(TerrainLineShader { format })),
        (
            "elevated line",
            Box::new(ElevatedLineShader {
                format,
                depth_only: false,
            }),
        ),
        (
            "elevated line depth",
            Box::new(ElevatedLineShader {
                format,
                depth_only: true,
            }),
        ),
        ("stencil clear", Box::new(StencilClearShader { format })),
        ("circle", Box::new(CircleShader { format })),
        (
            "circle feature stroke",
            Box::new(CircleFeatureStrokeShader { format }),
        ),
        (
            "circle dynamic radius",
            Box::new(CircleDynamicRadiusShader { format }),
        ),
    ]
}

fn core_shaders(format: wgpu::TextureFormat) -> Vec<(&'static str, Box<dyn Shader>)> {
    let mut shaders = surface_shaders(format);
    shaders.extend(overlay_shaders(format));
    shaders
}

fn push_variant_stages(format: wgpu::TextureFormat, stages: &mut Vec<Stage>) {
    let fill_shader = FillShader { format };
    for (name, vertex) in [
        ("fill flat", fill_shader.describe_vertex_for_globe(false)),
        (
            "fill uniform flat",
            fill_shader.describe_vertex_uniform_for_globe(false),
        ),
        (
            "fill uniform globe",
            fill_shader.describe_vertex_uniform_for_globe(true),
        ),
        (
            "fill compact flat",
            fill_shader.describe_vertex_compact(false),
        ),
        (
            "fill compact globe",
            fill_shader.describe_vertex_compact(true),
        ),
        (
            "fill compact outlined flat",
            fill_shader.describe_vertex_compact_outlined(false),
        ),
        (
            "fill compact outlined globe",
            fill_shader.describe_vertex_compact_outlined(true),
        ),
    ] {
        stages.push((
            name,
            vertex.source.to_wgsl().into_owned(),
            vertex.entry_point,
        ));
    }
    let opaque_fill_f = fill_shader.describe_fragment_opaque();
    stages.push((
        "fill opaque",
        opaque_fill_f.source.to_wgsl().into_owned(),
        opaque_fill_f.entry_point,
    ));
    for (name, opaque) in [("fill clipped", false), ("fill opaque clipped", true)] {
        let clipped_fill_f = fill_shader.describe_fragment_clipped(opaque);
        stages.push((
            name,
            clipped_fill_f.source.to_wgsl().into_owned(),
            clipped_fill_f.entry_point,
        ));
    }
    let circle_shader = CircleShader { format };
    let circle_stroke = CircleFeatureStrokeShader { format };
    let circle_dynamic = CircleDynamicRadiusShader { format };
    for (name, vertex) in [
        (
            "circle uniform",
            circle_shader.describe_vertex_standard(true),
        ),
        (
            "circle compact",
            circle_shader.describe_vertex_compact(false),
        ),
        (
            "circle compact uniform",
            circle_shader.describe_vertex_compact(true),
        ),
        (
            "circle feature stroke compact",
            circle_stroke.describe_vertex_compact(),
        ),
        (
            "circle dynamic radius compact",
            circle_dynamic.describe_vertex_compact(),
        ),
    ] {
        stages.push((
            name,
            vertex.source.to_wgsl().into_owned(),
            vertex.entry_point,
        ));
    }
    let symbol_shader = SymbolShader { format };
    let flat_symbol_v = symbol_shader.describe_vertex_for_globe(false);
    stages.push((
        "symbol flat",
        flat_symbol_v.source.to_wgsl().into_owned(),
        flat_symbol_v.entry_point,
    ));
    let symbol_f = symbol_shader.describe_fragment();
    stages.push((
        "symbol flat",
        symbol_f.source.to_wgsl().into_owned(),
        symbol_f.entry_point,
    ));
    for (name, pass) in [
        ("fill extrusion flat depth", ExtrusionPass::Depth),
        ("fill extrusion flat color", ExtrusionPass::Color),
        (
            "fill extrusion flat elevation",
            ExtrusionPass::ElevationColor,
        ),
    ] {
        let shader = FillExtrusionShader { format, pass };
        let vertex = shader.describe_vertex_for_globe(false);
        stages.push((
            name,
            vertex.source.to_wgsl().into_owned(),
            vertex.entry_point,
        ));
        let fragment = shader.describe_fragment_for_globe(false);
        stages.push((
            name,
            fragment.source.to_wgsl().into_owned(),
            fragment.entry_point,
        ));
        if pass != ExtrusionPass::ElevationColor {
            let whole = shader.describe_whole_tile_fragment();
            stages.push((name, whole.source.to_wgsl().into_owned(), whole.entry_point));
        }
    }
    for (name, pass, globe) in [
        ("fill extrusion compact depth", ExtrusionPass::Depth, true),
        (
            "fill extrusion compact flat depth",
            ExtrusionPass::Depth,
            false,
        ),
        ("fill extrusion compact color", ExtrusionPass::Color, true),
        (
            "fill extrusion compact flat color",
            ExtrusionPass::Color,
            false,
        ),
        (
            "fill extrusion compact translucent back",
            ExtrusionPass::TranslucentBack,
            true,
        ),
        (
            "fill extrusion compact translucent front",
            ExtrusionPass::TranslucentFront,
            true,
        ),
        (
            "fill extrusion compact translucent pattern back",
            ExtrusionPass::TranslucentPatternBack,
            true,
        ),
        (
            "fill extrusion compact translucent pattern front",
            ExtrusionPass::TranslucentPatternFront,
            true,
        ),
    ] {
        let shader = FillExtrusionCompactShader { format, pass };
        let vertex = shader.describe_vertex_for_globe(globe);
        stages.push((
            name,
            vertex.source.to_wgsl().into_owned(),
            vertex.entry_point,
        ));
    }
    for (name, pass) in [
        ("mesh opaque flat", MeshPass::Opaque),
        ("mesh depth flat", MeshPass::Depth),
        ("mesh color flat", MeshPass::Color),
    ] {
        let mesh_shader = MeshShader { format, pass };
        let vertex = mesh_shader.describe_vertex_for_globe(false);
        stages.push((
            name,
            vertex.source.to_wgsl().into_owned(),
            vertex.entry_point,
        ));
        let fragment = mesh_shader.describe_fragment_for_globe(false);
        stages.push((
            name,
            fragment.source.to_wgsl().into_owned(),
            fragment.entry_point,
        ));
    }
}

fn push_standalone_stages(stages: &mut Vec<Stage>) {
    for (name, source) in [
        (
            "depth copy",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/depth_copy.vertex.wgsl"
            )),
        ),
        (
            "depth copy",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/depth_copy.fragment.wgsl"
            )),
        ),
        (
            "depth copy",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/depth_copy_multisampled.fragment.wgsl"
            )),
        ),
        (
            "mipmap",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/mipmap.vertex.wgsl"
            )),
        ),
        (
            "mipmap",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/mipmap.fragment.wgsl"
            )),
        ),
        (
            "overlay",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/overlay.wgsl"
            )),
        ),
        (
            "depth probe",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/depth_probe.wgsl"
            )),
        ),
        (
            "depth probe",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/depth_probe_multisampled.wgsl"
            )),
        ),
        (
            "layer composite",
            include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/layer_composite.wgsl"
            )),
        ),
    ] {
        stages.push((name, source.to_owned(), ""));
    }
    push_shadow_and_daylight_stages(stages);
}

fn push_shadow_and_daylight_stages(stages: &mut Vec<Stage>) {
    for (name, source) in [
        (
            "shadow terrain",
            crate::render::shadow::terrain_shadow_wgsl(),
        ),
        (
            "shadow extrusion",
            crate::render::shadow::extrusion_shadow_wgsl(),
        ),
        ("shadow mesh", crate::render::shadow::mesh_shadow_wgsl()),
        ("shadow line", crate::render::shadow::line_shadow_wgsl()),
    ] {
        stages.push((name, source.to_wgsl().into_owned(), ""));
    }
    #[cfg(not(feature = "experimental"))]
    for (name, source) in [
        (
            "globe daylight vertex",
            crate::render::resource::ShaderSource::Static(include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/globe_daylight.vertex.wgsl"
            ))),
        ),
        (
            "globe daylight fragment",
            crate::render::resource::ShaderSource::Parts(&[
                crate::render::shaders::parts::DAYLIGHT_WGSL,
                include_str!(concat!(
                    env!("OUT_DIR"),
                    "/wgsl/engine/render/gpu/shaders/globe_daylight.fragment.wgsl"
                )),
            ]),
        ),
    ] {
        stages.push((name, source.to_wgsl().into_owned(), ""));
    }
}

pub(super) fn stages() -> Vec<Stage> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let extrusions = [
        ExtrusionPass::Depth,
        ExtrusionPass::Color,
        ExtrusionPass::ElevationColor,
        ExtrusionPass::PatternColor,
        ExtrusionPass::TranslucentBack,
        ExtrusionPass::TranslucentFront,
        ExtrusionPass::TranslucentPatternBack,
        ExtrusionPass::TranslucentPatternFront,
    ]
    .map(|pass| -> (&'static str, Box<dyn Shader>) {
        (
            "fill extrusion",
            Box::new(FillExtrusionShader { format, pass }),
        )
    });
    let meshes = [MeshPass::Opaque, MeshPass::Depth, MeshPass::Color].map(
        |pass| -> (&'static str, Box<dyn Shader>) {
            ("mesh", Box::new(MeshShader { format, pass }))
        },
    );
    let mut stages = Vec::new();
    for (name, shader) in core_shaders(format)
        .into_iter()
        .chain(extrusions)
        .chain(meshes)
    {
        let vertex = shader.describe_vertex();
        stages.push((
            name,
            vertex.source.to_wgsl().into_owned(),
            vertex.entry_point,
        ));
        let fragment = shader.describe_fragment();
        stages.push((
            name,
            fragment.source.to_wgsl().into_owned(),
            fragment.entry_point,
        ));
    }
    push_variant_stages(format, &mut stages);
    push_standalone_stages(&mut stages);
    stages
}
