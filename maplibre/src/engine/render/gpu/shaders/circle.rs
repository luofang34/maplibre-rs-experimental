//! Instanced circle shader descriptors and [`CircleDrawUniform`] dynamic uniform layout.

use std::num::NonZeroU64;

use bytemuck_derive::{Pod, Zeroable};

use super::{f32_to_f16_bits, FillShaderFeatureMetadata, Shader};
use crate::render::resource::{FragmentState, VertexBufferLayout, VertexState};

/// Per-`(tile, circle_layer)` dynamic uniform record bound at `@group(1) @binding(0)`.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CircleDrawUniform {
    /// Tile-to-clip matrix for flat/hybrid projection.
    pub transform: [[f32; 4]; 4],
    /// `[origin_x, origin_y, size, 0.0]` Mercator placement of the source tile.
    pub tile_mercator_coords: [f32; 4],
    /// `[zoom_factor, viewport_width, viewport_height, grid_mode (0.0 flat, 1.0 3x3 globe)]`.
    pub view_params: [f32; 4],
    /// Layer stroke RGBA colour.
    pub stroke_color: [f32; 4],
    /// `[fill_opacity, stroke_opacity, blur, layer_radius]`.
    pub circle_params: [f32; 4],
    /// `[scale_with_map, pitch_with_map, translate_x, translate_y]`.
    pub circle_flags: [f32; 4],
    /// Layer uniform fill RGBA colour (used when feature metadata slot 1 is omitted).
    pub uniform_color: [f32; 4],
    /// `[layer_stroke_width, 0.0, 0.0, 0.0]`.
    pub layer_sizes: [f32; 4],
}

const _: () = {
    assert!(std::mem::size_of::<CircleDrawUniform>() == 176);
    assert!(std::mem::size_of::<CircleDrawUniform>().is_multiple_of(16));
};

impl CircleDrawUniform {
    /// Returns the `@group(1)` bind group layout entry for dynamic circle draw uniforms.
    pub fn bind_group_layout_entries() -> [wgpu::BindGroupLayoutEntry; 1] {
        [wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: NonZeroU64::new(std::mem::size_of::<Self>() as u64),
            },
            count: None,
        }]
    }
}

#[inline]
fn pack_f16_radii_bits(r0_bits: u32, r1_bits: u32) -> FillShaderFeatureMetadata {
    let packed = r0_bits | (r1_bits << 16);
    let non_zero = if packed == 0 { 0x8000_0000 } else { packed };
    FillShaderFeatureMetadata {
        color: non_zero.to_le_bytes(),
    }
}

/// Packs `[radius, radius_next]` in screen pixels into the second 4-byte `FillShaderFeatureMetadata`
/// slot of [`CircleDynamicRadiusShader`].
///
/// Uses `0x8000_0000` (`(0.0, -0.0)` in IEEE-754 binary16) when both radii round to zero so
/// `dyn_radius_packed != 0u` still distinguishes a dynamic zero radius from static `CircleShader`.
#[inline]
pub fn pack_dynamic_circle_radii(radius: f32, radius_next: f32) -> FillShaderFeatureMetadata {
    let r0 = u32::from(f32_to_f16_bits(radius.max(0.0)));
    let r1 = u32::from(f32_to_f16_bits(radius_next.max(0.0)));
    pack_f16_radii_bits(r0, r1)
}

/// Packs identical `[radius, radius]` screen-pixel radii with a single f16 conversion.
#[inline]
pub fn pack_dynamic_circle_radius_uniform(radius: f32) -> FillShaderFeatureMetadata {
    let half = u32::from(f32_to_f16_bits(radius.max(0.0)));
    pack_f16_radii_bits(half, half)
}

const CIRCLE_VERTEX_PARTS: &[&str] = &[
    super::parts::PROJECTION_WGSL,
    include_str!(concat!(
        env!("OUT_DIR"),
        "/wgsl/engine/render/gpu/shaders/circle.vertex.wgsl"
    )),
];

fn circle_standard_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: 16,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: wgpu::vertex_attr_array![
            0 => Sint16x2,
            1 => Uint32,
            10 => Uint32x2
        ]
        .to_vec(),
    }
}

fn circle_compact_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: 4,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: wgpu::vertex_attr_array![0 => Sint16x2].to_vec(),
    }
}

fn circle_feature_layout(
    stride_slots: u64,
    attributes: Vec<wgpu::VertexAttribute>,
) -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: stride_slots * std::mem::size_of::<FillShaderFeatureMetadata>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes,
    }
}

fn circle_vertex_state(entry_point: &'static str, buffers: Vec<VertexBufferLayout>) -> VertexState {
    VertexState {
        source: crate::render::resource::ShaderSource::Parts(CIRCLE_VERTEX_PARTS),
        entry_point,
        buffers,
    }
}

fn circle_alpha_blend() -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

/// The circle layer shader pair; the fragment output matches `format`.
pub struct CircleShader {
    /// Colour format of the render target the circles draw into.
    pub format: wgpu::TextureFormat,
}

impl CircleShader {
    /// Standard 16-byte instanced circle vertex state (per-instance fill when `!uniform`).
    pub fn describe_vertex_standard(&self, uniform: bool) -> VertexState {
        if uniform {
            circle_vertex_state("main_uniform", vec![circle_standard_vertex_layout()])
        } else {
            circle_vertex_state(
                "main",
                vec![
                    circle_standard_vertex_layout(),
                    circle_feature_layout(1, wgpu::vertex_attr_array![8 => Unorm8x4].to_vec()),
                ],
            )
        }
    }

    /// Compact 4-byte instanced circle vertex state (per-instance fill when `!uniform`).
    pub fn describe_vertex_compact(&self, uniform: bool) -> VertexState {
        if uniform {
            circle_vertex_state("main_compact_uniform", vec![circle_compact_vertex_layout()])
        } else {
            circle_vertex_state(
                "main_compact",
                vec![
                    circle_compact_vertex_layout(),
                    circle_feature_layout(1, wgpu::vertex_attr_array![8 => Unorm8x4].to_vec()),
                ],
            )
        }
    }
}

impl Shader for CircleShader {
    fn describe_vertex(&self) -> VertexState {
        self.describe_vertex_standard(false)
    }

    fn describe_fragment(&self) -> FragmentState {
        FragmentState {
            source: crate::render::resource::ShaderSource::Static(include_str!(concat!(
                env!("OUT_DIR"),
                "/wgsl/engine/render/gpu/shaders/circle.fragment.wgsl"
            ))),
            entry_point: "main",
            targets: vec![Some(wgpu::ColorTargetState {
                format: self.format,
                blend: Some(circle_alpha_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }
    }
}

/// Circle shader variant whose Slot 1 carries both per-instance fill (`@location(8)`) and
/// per-instance stroke (`@location(3)`) colours (`8 B` stride).
pub struct CircleFeatureStrokeShader {
    /// Colour format of the render target the circles draw into.
    pub format: wgpu::TextureFormat,
}

impl CircleFeatureStrokeShader {
    /// Compact 4-byte vertex variant with per-instance fill and stroke colours.
    pub fn describe_vertex_compact(&self) -> VertexState {
        circle_vertex_state(
            "main_compact_feature_stroke",
            vec![
                circle_compact_vertex_layout(),
                circle_feature_layout(
                    2,
                    wgpu::vertex_attr_array![8 => Unorm8x4, 3 => Unorm8x4].to_vec(),
                ),
            ],
        )
    }
}

impl Shader for CircleFeatureStrokeShader {
    fn describe_vertex(&self) -> VertexState {
        circle_vertex_state(
            "main_feature_stroke",
            vec![
                circle_standard_vertex_layout(),
                circle_feature_layout(
                    2,
                    wgpu::vertex_attr_array![8 => Unorm8x4, 3 => Unorm8x4].to_vec(),
                ),
            ],
        )
    }

    fn describe_fragment(&self) -> FragmentState {
        CircleShader {
            format: self.format,
        }
        .describe_fragment()
    }
}

/// Circle shader variant whose Slot 1 carries per-instance fill (`@location(8)`) and packed
/// `[radius_f16, radius_next_f16]` (`@location(15)`, `8 B` stride) for in-place GeoJSON updates.
pub struct CircleDynamicRadiusShader {
    /// Colour format of the render target the circles draw into.
    pub format: wgpu::TextureFormat,
}

impl CircleDynamicRadiusShader {
    /// Compact 4-byte vertex variant with per-instance fill and packed dynamic radii.
    pub fn describe_vertex_compact(&self) -> VertexState {
        circle_vertex_state(
            "main_compact_dynamic_radius",
            vec![
                circle_compact_vertex_layout(),
                circle_feature_layout(
                    2,
                    wgpu::vertex_attr_array![8 => Unorm8x4, 15 => Uint32].to_vec(),
                ),
            ],
        )
    }
}

impl Shader for CircleDynamicRadiusShader {
    fn describe_vertex(&self) -> VertexState {
        circle_vertex_state(
            "main_dynamic_radius",
            vec![
                circle_standard_vertex_layout(),
                circle_feature_layout(
                    2,
                    wgpu::vertex_attr_array![8 => Unorm8x4, 15 => Uint32].to_vec(),
                ),
            ],
        )
    }

    fn describe_fragment(&self) -> FragmentState {
        CircleShader {
            format: self.format,
        }
        .describe_fragment()
    }
}
