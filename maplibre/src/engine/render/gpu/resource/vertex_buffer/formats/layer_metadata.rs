//! Strongly-typed per-domain GPU layer instance records eliminating cross-domain field aliasing.
//!
//! Vector pipelines (`fill`, `line`, `heatmap`, `circle`, `fill-extrusion`) share one homogeneous
//! 80-byte instance slot ([`ShaderLayerMetadata`]) inside [`crate::vector::VectorBufferPool`].
//! Each domain defines its own `#[repr(C)]` `Pod` record with explicit field names and verified
//! 16-byte vector / 8-byte pair alignment; 3D landmark meshes use [`MeshLayerMetadata`] directly
//! in [`crate::mesh::MeshBufferPool`].

use std::mem::{offset_of, size_of};

use bytemuck_derive::{Pod, Zeroable};

use super::{Vec2f32, Vec4f32};

/// Opaque 80-byte per-layer GPU instance slot stored inside [`crate::vector::VectorBufferPool`].
///
/// Construct via a domain-specific record ([`FillLayerMetadata`], [`LineLayerMetadata`],
/// [`HeatmapLayerMetadata`], [`CircleLayerMetadata`], or [`ExtrusionLayerMetadata`]) so no caller
/// aliases fields across unrelated layer domains.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct ShaderLayerMetadata {
    raw: [u32; 20],
}

impl ShaderLayerMetadata {
    /// Byte offset of `uniform_color` shared across every vector domain record (`64 B`).
    pub const UNIFORM_COLOR_OFFSET: u64 = 64;

    /// Neutral default record for layers without specialized paint metadata (and generic tests).
    #[inline]
    pub fn new(z_index: f32, line_width: f32, translate: Vec2f32) -> Self {
        Self::from(LineLayerMetadata {
            z_index,
            line_width,
            translate,
            _pad0: [-1.0, 0.0, 0.0, 1.0],
            line_params: [0.0; 4],
            _pad1: [0.0; 4],
            uniform_color: [0.0, 0.0, 0.0, 1.0],
        })
    }

    /// Reinterprets this slot as [`FillLayerMetadata`].
    #[inline]
    pub fn as_fill(self) -> FillLayerMetadata {
        bytemuck::cast(self)
    }

    /// Reinterprets this slot as [`LineLayerMetadata`].
    #[inline]
    pub fn as_line(self) -> LineLayerMetadata {
        bytemuck::cast(self)
    }

    /// Reinterprets this slot as [`HeatmapLayerMetadata`].
    #[inline]
    pub fn as_heatmap(self) -> HeatmapLayerMetadata {
        bytemuck::cast(self)
    }

    /// Reinterprets this slot as [`CircleLayerMetadata`].
    #[inline]
    pub fn as_circle(self) -> CircleLayerMetadata {
        bytemuck::cast(self)
    }

    /// Reinterprets this slot as [`ExtrusionLayerMetadata`].
    #[inline]
    pub fn as_extrusion(self) -> ExtrusionLayerMetadata {
        bytemuck::cast(self)
    }
}

/// Per-layer instance record for `fill` and `fill-pattern` pipelines (`80 B`, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct FillLayerMetadata {
    /// Style painter-order index.
    pub z_index: f32,
    /// Padding aligning `translate` to 8 bytes.
    #[doc(hidden)]
    pub _pad0: f32,
    /// Layer translation converted to tile units in map axes (`@location(15)`).
    pub translate: Vec2f32,
    /// Uniform fill outline RGBA colour (`@location(10)` on uniform/compact-outlined pipelines).
    pub outline_color: Vec4f32,
    /// Reserved vector slot keeping total record size `80 B`.
    #[doc(hidden)]
    pub _pad1: Vec4f32,
    /// Reserved vector slot keeping total record size `80 B`.
    #[doc(hidden)]
    pub _pad2: Vec4f32,
    /// Uniform fill RGBA colour (`@location(8)` on uniform pipelines).
    pub uniform_color: Vec4f32,
}

impl FillLayerMetadata {
    /// Creates fill metadata with default opaque outline sentinel (`[-1, 0, 0, 1]`).
    #[inline]
    pub fn new(z_index: f32, translate: Vec2f32) -> Self {
        Self {
            z_index,
            _pad0: 0.0,
            translate,
            outline_color: [-1.0, 0.0, 0.0, 1.0],
            _pad1: [0.0; 4],
            _pad2: [0.0; 4],
            uniform_color: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Returns `true` when both uniform fill and uniform outline colours have full opacity.
    #[inline]
    pub fn has_opaque_uniform_colors(&self) -> bool {
        self.uniform_color[3] >= 1.0 && self.outline_color[3] >= 1.0
    }
}

/// Per-layer instance record for `line` pipelines (`80 B`, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct LineLayerMetadata {
    /// Style painter-order index.
    pub z_index: f32,
    /// Evaluated line width in style pixels before per-tile drape scaling (`@location(13)`).
    pub line_width: f32,
    /// Layer translation converted to tile units in map axes (`@location(15)`).
    pub translate: Vec2f32,
    /// Reserved vector slot keeping `line_params` on a 16-byte boundary.
    #[doc(hidden)]
    pub _pad0: Vec4f32,
    /// `[line_offset, line_gap_width, line_blur, line_flags]` (`@location(3)`).
    pub line_params: Vec4f32,
    /// Reserved vector slot keeping total record size `80 B`.
    #[doc(hidden)]
    pub _pad1: Vec4f32,
    /// Uniform line RGBA colour (`@location(8)` on uniform pipelines).
    pub uniform_color: Vec4f32,
}

/// Per-layer instance record for `heatmap` density pipelines (`80 B`, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct HeatmapLayerMetadata {
    /// Style painter-order index.
    pub z_index: f32,
    /// Uniform kernel radius in pixels (`1.0` when radius varies per feature) (`@location(13)`).
    pub radius: f32,
    /// Layer translation converted to tile units in map axes.
    pub translate: Vec2f32,
    /// Reserved vector slot keeping `heatmap_params` on a 16-byte boundary.
    #[doc(hidden)]
    pub _pad0: Vec4f32,
    /// `[heatmap_intensity, 1.0, 0.0, 0.0]` (`@location(14)`).
    pub heatmap_params: Vec4f32,
    /// Reserved vector slot keeping total record size `80 B`.
    #[doc(hidden)]
    pub _pad1: Vec4f32,
    /// Uniform fallback colour slot (`@location(8)`).
    pub uniform_color: Vec4f32,
}

/// Per-layer instance record for `circle` pipelines (`80 B`, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct CircleLayerMetadata {
    /// Style painter-order index.
    pub z_index: f32,
    /// Padding aligning `translate` to 8 bytes.
    #[doc(hidden)]
    pub _pad0: f32,
    /// Layer translation converted to tile units in map axes.
    pub translate: Vec2f32,
    /// Circle stroke RGBA colour (`@location(3)`).
    pub stroke_color: Vec4f32,
    /// `[fill_opacity, stroke_opacity, blur]` (`@location(13)` as `Float32x4` with `zero_dyn_radius`).
    pub circle_params: [f32; 3],
    /// Zero sentinel (`0u32`, identical to `0.0f32`) bound at `@location(15)` when dynamic radius is off.
    pub zero_dyn_radius: u32,
    /// `[pitch_scale_map, pitch_alignment_map, translate_x, translate_y]` (`@location(14)`).
    pub circle_flags: Vec4f32,
    /// Uniform circle fill RGBA colour (`@location(8)` on uniform pipelines).
    pub uniform_color: Vec4f32,
}

/// Per-layer instance record for `fill-extrusion` and extrusion shadow pipelines (`80 B`, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct ExtrusionLayerMetadata {
    /// `[ambient_occlusion_intensity, ambient_occlusion_radius]` (`@location(11)`).
    pub ao_params: Vec2f32,
    /// Layer translation converted to tile units in map axes (`@location(15)`).
    pub translate: Vec2f32,
    /// `[light_r, light_g, light_b, opacity_mode]` (`@location(12)`).
    pub light_color: Vec4f32,
    /// `[layer_opacity, vertical_gradient, light_intensity, height_blend]` (`@location(13)`).
    pub shading_params: Vec4f32,
    /// `[light_dir_x, light_dir_y, light_dir_z, base_blend]` (`@location(14)`).
    pub light_position: Vec4f32,
    /// Uniform extrusion RGBA colour (`@location(8)` on uniform and compact pipelines).
    pub uniform_color: Vec4f32,
}

/// Per-layer instance record for 3D landmark `mesh` and mesh shadow pipelines (`80 B`, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct MeshLayerMetadata {
    /// Layer translation converted to tile units in map axes (`@location(15)`).
    pub translate: Vec2f32,
    /// Explicit padding aligning `light_color` to a 16-byte boundary.
    #[doc(hidden)]
    pub _pad0: [u32; 2],
    /// `[light_r, light_g, light_b, opacity_mode]` (`0.0` = per-feature, `1.0` = uniform) (`@location(12)`).
    pub light_color: Vec4f32,
    /// `[layer_opacity, 0.0, light_intensity, 0.0]` (`@location(13)`).
    pub shading_params: Vec4f32,
    /// `[light_dir_x, light_dir_y, light_dir_z, 0.0]` (`@location(14)`).
    pub light_position: Vec4f32,
    /// Uniform surface RGBA colour (`@location(8)` on uniform shadow-mesh pipelines).
    pub uniform_color: Vec4f32,
}

impl MeshLayerMetadata {
    /// Builds mesh layer metadata from resolved directional light, translation, and opacity mode.
    #[inline]
    pub fn from_light_and_paint(
        light: crate::style::light::ExtrusionLight,
        translate: Vec2f32,
        opacity: f32,
        per_feature_opacity: bool,
    ) -> Self {
        Self {
            translate,
            _pad0: [0; 2],
            light_color: [
                light.color[0],
                light.color[1],
                light.color[2],
                if per_feature_opacity { 0.0 } else { 1.0 },
            ],
            shading_params: [opacity, 0.0, light.intensity, 0.0],
            light_position: [light.position[0], light.position[1], light.position[2], 0.0],
            uniform_color: [0.0, 0.0, 0.0, 1.0],
        }
    }
}

impl From<FillLayerMetadata> for ShaderLayerMetadata {
    #[inline]
    fn from(meta: FillLayerMetadata) -> Self {
        bytemuck::cast(meta)
    }
}

impl From<LineLayerMetadata> for ShaderLayerMetadata {
    #[inline]
    fn from(meta: LineLayerMetadata) -> Self {
        bytemuck::cast(meta)
    }
}

impl From<HeatmapLayerMetadata> for ShaderLayerMetadata {
    #[inline]
    fn from(meta: HeatmapLayerMetadata) -> Self {
        bytemuck::cast(meta)
    }
}

impl From<CircleLayerMetadata> for ShaderLayerMetadata {
    #[inline]
    fn from(meta: CircleLayerMetadata) -> Self {
        bytemuck::cast(meta)
    }
}

impl From<ExtrusionLayerMetadata> for ShaderLayerMetadata {
    #[inline]
    fn from(meta: ExtrusionLayerMetadata) -> Self {
        bytemuck::cast(meta)
    }
}

// Compile-time GPU ABI layout & mobile Vulkan alignment invariants.
const _: () = {
    assert!(size_of::<ShaderLayerMetadata>() == 80);
    assert!(size_of::<ShaderLayerMetadata>().is_multiple_of(16));
    assert!(size_of::<FillLayerMetadata>() == 80);
    assert!(size_of::<LineLayerMetadata>() == 80);
    assert!(size_of::<HeatmapLayerMetadata>() == 80);
    assert!(size_of::<CircleLayerMetadata>() == 80);
    assert!(size_of::<ExtrusionLayerMetadata>() == 80);
    assert!(size_of::<MeshLayerMetadata>() == 80);

    assert!(offset_of!(FillLayerMetadata, uniform_color) == 64);
    assert!(offset_of!(LineLayerMetadata, uniform_color) == 64);
    assert!(offset_of!(HeatmapLayerMetadata, uniform_color) == 64);
    assert!(offset_of!(CircleLayerMetadata, uniform_color) == 64);
    assert!(offset_of!(ExtrusionLayerMetadata, uniform_color) == 64);
    assert!(offset_of!(MeshLayerMetadata, uniform_color) == 64);

    assert!(offset_of!(FillLayerMetadata, translate).is_multiple_of(8));
    assert!(offset_of!(FillLayerMetadata, outline_color).is_multiple_of(16));
    assert!(offset_of!(LineLayerMetadata, translate).is_multiple_of(8));
    assert!(offset_of!(LineLayerMetadata, line_params).is_multiple_of(16));
    assert!(offset_of!(HeatmapLayerMetadata, heatmap_params).is_multiple_of(16));
    assert!(offset_of!(CircleLayerMetadata, stroke_color).is_multiple_of(16));
    assert!(offset_of!(CircleLayerMetadata, circle_params).is_multiple_of(16));
    assert!(
        offset_of!(CircleLayerMetadata, zero_dyn_radius)
            == offset_of!(CircleLayerMetadata, circle_params) + 12
    );
    assert!(offset_of!(CircleLayerMetadata, circle_flags).is_multiple_of(16));
    assert!(offset_of!(ExtrusionLayerMetadata, ao_params).is_multiple_of(8));
    assert!(offset_of!(ExtrusionLayerMetadata, translate).is_multiple_of(8));
    assert!(offset_of!(ExtrusionLayerMetadata, light_color).is_multiple_of(16));
    assert!(offset_of!(ExtrusionLayerMetadata, shading_params).is_multiple_of(16));
    assert!(offset_of!(ExtrusionLayerMetadata, light_position).is_multiple_of(16));
    assert!(offset_of!(MeshLayerMetadata, translate).is_multiple_of(8));
    assert!(offset_of!(MeshLayerMetadata, light_color).is_multiple_of(16));
    assert!(offset_of!(MeshLayerMetadata, shading_params).is_multiple_of(16));
    assert!(offset_of!(MeshLayerMetadata, light_position).is_multiple_of(16));
};
