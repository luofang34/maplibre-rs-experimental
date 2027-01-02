//! Every production shader translates to MSL and SPIR-V, so a native render node can take the
//! same WGSL through naga instead of a second copy of the shader.

mod stages;

use stages::stages;

use super::ShaderTileMetadata;

fn validated(name: &str, source: &str) -> (naga::Module, naga::valid::ModuleInfo) {
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|error| panic!("{name}: {}", error.emit_to_string(source)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    // The build checks each file with the parts that it includes, and this text is the one the
    // engine joins itself.
    maplibre_build_tools::wgsl::check_derivatives(&module, source)
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    (module, info)
}

#[test]
fn every_shader_translates_to_msl_and_spirv() {
    for (name, source, entry) in stages() {
        let (module, info) = validated(name, &source);
        let entries: Vec<_> = module
            .entry_points
            .iter()
            .filter(|point| entry.is_empty() || point.name == entry)
            .collect();
        assert!(!entries.is_empty(), "{name}: no entry point {entry}");
        naga::back::msl::write_string(
            &module,
            &info,
            // Invariant positions need MSL 2.1; every Apple GPU a native node targets has more.
            &naga::back::msl::Options {
                lang_version: (2, 4),
                ..naga::back::msl::Options::default()
            },
            &naga::back::msl::PipelineOptions::default(),
        )
        .unwrap_or_else(|error| panic!("{name}: MSL {error:?}"));
        naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None)
            .unwrap_or_else(|error| panic!("{name}: SPIR-V {error:?}"));
    }
}

#[test]
fn every_webgl2_shader_translates_to_glsl_es300() {
    let options = naga::back::glsl::Options {
        version: naga::back::glsl::Version::Embedded {
            version: 300,
            is_webgl: true,
        },
        writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
        ..naga::back::glsl::Options::default()
    };
    for (name, source, entry) in stages() {
        // Compute/multisampled depth shaders are WebGPU/native-only; WebGL2 runs 1x MSAA.
        if source.contains("texture_multisampled_2d")
            || source.contains("texture_depth_multisampled_2d")
            || source.contains("@compute")
        {
            continue;
        }
        let (module, info) = validated(name, &source);
        for point in module
            .entry_points
            .iter()
            .filter(|point| entry.is_empty() || point.name == entry)
        {
            let pipeline_options = naga::back::glsl::PipelineOptions {
                shader_stage: point.stage,
                entry_point: point.name.clone(),
                multiview: None,
            };
            let mut glsl = String::new();
            let mut writer = naga::back::glsl::Writer::new(
                &mut glsl,
                &module,
                &info,
                &options,
                &pipeline_options,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .unwrap_or_else(|error| panic!("{name} ({}): GLSL ES 300 init {error:?}", point.name));
            writer
                .write()
                .unwrap_or_else(|error| panic!("{name} ({}): GLSL ES 300 {error:?}", point.name));
            assert!(!glsl.is_empty(), "{name}: empty GLSL ES 300 output");
        }
    }
}

#[test]
fn every_shader_spirv_roundtrips_with_strict_capabilities() {
    let spv_out = naga::back::spv::Options {
        flags: naga::back::spv::WriterFlags::LABEL_VARYINGS
            | naga::back::spv::WriterFlags::CLAMP_FRAG_DEPTH,
        ..naga::back::spv::Options::default()
    };
    let spv_in = naga::front::spv::Options {
        adjust_coordinate_space: false,
        strict_capabilities: true,
        block_ctx_dump_prefix: None,
    };
    for (name, source, _) in stages() {
        let (module, info) = validated(name, &source);
        let words = naga::back::spv::write_vec(&module, &info, &spv_out, None)
            .unwrap_or_else(|error| panic!("{name}: SPIR-V encode {error:?}"));
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let decoded = naga::front::spv::parse_u8_slice(&bytes, &spv_in)
            .unwrap_or_else(|error| panic!("{name}: SPIR-V decode {error:?}"));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&decoded)
        .unwrap_or_else(|error| panic!("{name}: SPIR-V validate {error:?}"));
    }
}

#[test]
fn every_shader_file_is_part_of_a_pipeline() {
    let stages = stages();
    let directory =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/engine/render/gpu/shaders");
    for entry in std::fs::read_dir(&directory).expect("shader directory") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("wgsl") {
            continue;
        }
        // The build directory is absent where a test archive runs, so minify the checkout's copy.
        let source = std::fs::read_to_string(&path).expect("shader source");
        let minified = maplibre_build_tools::wgsl::minify_wgsl(&source);
        assert!(
            stages
                .iter()
                .any(|(_, source, _)| source.contains(minified.trim())),
            "{} is not part of any pipeline this test translates",
            path.display()
        );
    }
}

#[test]
fn shader_tile_metadata_and_globe_mesh_vertex_satisfy_mobile_vulkan_alignments() {
    use std::mem::{offset_of, size_of};

    use crate::render::tile_mesh::GpuTileMeshVertex;

    assert_eq!(size_of::<ShaderTileMetadata>(), 160);
    assert_eq!(size_of::<ShaderTileMetadata>() % 16, 0);
    assert_eq!(offset_of!(ShaderTileMetadata, transform) % 16, 0);
    assert_eq!(offset_of!(ShaderTileMetadata, tile_mercator_coords) % 16, 0);
    assert_eq!(offset_of!(ShaderTileMetadata, clip_region) % 16, 0);
    assert_eq!(offset_of!(ShaderTileMetadata, viewport_width) % 8, 0);
    assert_eq!(
        offset_of!(ShaderTileMetadata, viewport_height),
        offset_of!(ShaderTileMetadata, viewport_width) + 4
    );
    assert_eq!(offset_of!(ShaderTileMetadata, line_width_scale) % 8, 0);
    assert_eq!(
        offset_of!(ShaderTileMetadata, line_units_per_pixel),
        offset_of!(ShaderTileMetadata, line_width_scale) + 4
    );
    assert_eq!(
        offset_of!(ShaderTileMetadata, globe_drape_transition),
        offset_of!(ShaderTileMetadata, line_units_per_pixel) + 4
    );
    assert_eq!(offset_of!(ShaderTileMetadata, zoom_factor) % 4, 0);
    assert_eq!(offset_of!(ShaderTileMetadata, clip_antimeridian) % 4, 0);
    assert_eq!(offset_of!(ShaderTileMetadata, tile_mask_0) % 16, 0);
    assert_eq!(offset_of!(ShaderTileMetadata, tile_mask_1) % 16, 0);

    // GlobeTileMesh vertices use 8-byte Float32x2 positions (32-bit aligned).
    assert_eq!(size_of::<GpuTileMeshVertex>(), 8);
    let mesh_layout = GpuTileMeshVertex::vertex_buffer_layout();
    assert_eq!(mesh_layout.array_stride, 8);
    assert_eq!(
        mesh_layout.attributes[0].format,
        wgpu::VertexFormat::Float32x2
    );
    assert_eq!(mesh_layout.attributes[0].offset, 0);
}

#[test]
fn domain_layer_metadata_records_preserve_abi_alignment_and_roundtrip() {
    use std::mem::{offset_of, size_of};

    use super::{
        CircleLayerMetadata, ExtrusionLayerMetadata, FillLayerMetadata, HeatmapLayerMetadata,
        LineLayerMetadata, MeshLayerMetadata, ShaderLayerMetadata,
    };

    assert_eq!(size_of::<ShaderLayerMetadata>(), 80);
    assert_eq!(size_of::<FillLayerMetadata>(), 80);
    assert_eq!(size_of::<LineLayerMetadata>(), 80);
    assert_eq!(size_of::<HeatmapLayerMetadata>(), 80);
    assert_eq!(size_of::<CircleLayerMetadata>(), 80);
    assert_eq!(size_of::<ExtrusionLayerMetadata>(), 80);
    assert_eq!(size_of::<MeshLayerMetadata>(), 80);
    assert_eq!(
        offset_of!(FillLayerMetadata, uniform_color) as u64,
        ShaderLayerMetadata::UNIFORM_COLOR_OFFSET
    );
    assert_eq!(
        offset_of!(ExtrusionLayerMetadata, uniform_color) as u64,
        ShaderLayerMetadata::UNIFORM_COLOR_OFFSET
    );
    assert_eq!(
        offset_of!(ExtrusionLayerMetadata, translate),
        offset_of!(ExtrusionLayerMetadata, ao_params) + 8
    );

    let ext = ExtrusionLayerMetadata {
        ao_params: [0.5, 4.0],
        translate: [1.5, -2.5],
        light_color: [0.9, 0.8, 0.7, 1.0],
        shading_params: [0.75, 1.0, 0.4, 1.5],
        light_position: [0.2, 0.4, 0.9, 1.25],
        uniform_color: [0.1, 0.2, 0.3, 1.0],
    };
    let packed = ShaderLayerMetadata::from(ext);
    assert_eq!(packed.as_extrusion(), ext);

    let mesh = MeshLayerMetadata::from_light_and_paint(
        crate::style::light::ExtrusionLight {
            color: [0.8, 0.9, 1.0],
            intensity: 0.6,
            position: [0.0, 0.5, 0.866],
        },
        [2.0, 3.0],
        0.85,
        true,
    );
    assert_eq!(mesh.light_color, [0.8, 0.9, 1.0, 0.0]);
    assert_eq!(mesh.shading_params, [0.85, 0.0, 0.6, 0.0]);
    assert_eq!(mesh.light_position, [0.0, 0.5, 0.866, 0.0]);
}
