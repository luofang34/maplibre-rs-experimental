//! Packed 40-byte per-quad GPU instance record shared by symbol tessellation and the GPU pipeline.

use std::f32::consts::TAU;

use bytemuck_derive::{Pod, Zeroable};

/// Packed 40-byte per-quad GPU instance record for instanced symbol rendering.
///
/// Replaces four 24-byte corner vertices (`96` B) plus six indices (`12` B) with
/// one 40-byte instance record paired 1:1 with a single 32-byte
/// [`SDFShaderFeatureMetadata`](super::formats::SDFShaderFeatureMetadata).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct GpuSymbolQuad {
    /// `[anchor_x, anchor_y, c0_x, c0_y]` (tile anchor and corner 0 offset in `1/32` px).
    pub a_anchor_c0: [i16; 4],
    /// `[c1_x, c1_y, c2_x, c2_y]` (corner 1 and corner 2 offsets in `1/32` px).
    pub a_c1_c2: [i16; 4],
    /// `[u0, v0, u1, v1]` (atlas texel rectangle).
    pub a_uv_rect: [u16; 4],
    /// `[c3_x_i16 | (c3_y_i16 << 16), px_off_x_i16 | (px_off_y_i16 << 16)]`.
    pub a_c3_px_off: [i32; 2],
    /// `[kind_rad_u16 | (angle_u16 << 16), height_f32_bits]`.
    pub a_meta_height: [u32; 2],
}

impl GpuSymbolQuad {
    /// Packs a symbol quad directly into its 40-byte GPU instance layout.
    #[inline]
    pub fn from_corners(
        anchor: [i32; 2],
        corners_q5: [[i32; 2]; 4],
        uv_rect: [u32; 4],
        kind: u32,
        height: f32,
        angle: f32,
    ) -> Self {
        let c3_packed: i32 = bytemuck::cast([
            clamp_sym_i16(corners_q5[3][0]),
            clamp_sym_i16(corners_q5[3][1]),
        ]);
        let meta = (kind & 3) | (u32::from(encode_sym_angle_u16(angle)) << 16);
        Self {
            a_anchor_c0: [
                clamp_sym_i16(anchor[0]),
                clamp_sym_i16(anchor[1]),
                clamp_sym_i16(corners_q5[0][0]),
                clamp_sym_i16(corners_q5[0][1]),
            ],
            a_c1_c2: [
                clamp_sym_i16(corners_q5[1][0]),
                clamp_sym_i16(corners_q5[1][1]),
                clamp_sym_i16(corners_q5[2][0]),
                clamp_sym_i16(corners_q5[2][1]),
            ],
            a_uv_rect: [
                clamp_sym_u16(uv_rect[0]),
                clamp_sym_u16(uv_rect[1]),
                clamp_sym_u16(uv_rect[2]),
                clamp_sym_u16(uv_rect[3]),
            ],
            a_c3_px_off: [c3_packed, 0],
            a_meta_height: [meta, height.to_bits()],
        }
    }

    /// Decodes the 2-bit symbol component kind (`0` text, `1` icon, `2` SDF icon, `3` inline image).
    #[inline]
    pub const fn kind(&self) -> u32 {
        self.a_meta_height[0] & 3
    }

    /// Stores the measured layout-space bounding radius (in `1/16` px up to `1023.9375` px).
    #[inline]
    pub fn set_radius(&mut self, radius: f64) {
        let kind = self.a_meta_height[0] & 3;
        let angle = self.a_meta_height[0] & 0xffff_0000;
        let rad = u32::from(quantize_sym_radius_q4(radius)) << 2;
        self.a_meta_height[0] = kind | rad | angle;
    }

    /// Stores the straight-layout glyph centre offset along a line in `1/32` layout pixels.
    #[inline]
    pub fn set_line_centre_q5(&mut self, centre_q5: i32) {
        self.a_c3_px_off[1] = pack_line_centre_in_word(self.a_c3_px_off[1], centre_q5);
    }

    /// Tile anchor `(x, y)` in tile units as `f32`.
    #[inline]
    pub fn anchor_xy(&self) -> [f32; 2] {
        [
            f32::from(self.a_anchor_c0[0]),
            f32::from(self.a_anchor_c0[1]),
        ]
    }

    /// Four quad corner offsets in `1/32` layout pixels.
    #[inline]
    pub fn corner_offsets_q5(&self) -> [[i16; 2]; 4] {
        let c3: [i16; 2] = bytemuck::cast(self.a_c3_px_off[0]);
        [
            [self.a_anchor_c0[2], self.a_anchor_c0[3]],
            [self.a_c1_c2[0], self.a_c1_c2[1]],
            [self.a_c1_c2[2], self.a_c1_c2[3]],
            c3,
        ]
    }

    /// Four quad corner offsets in layout pixels (`1/32`-pixel fixed point decoded).
    #[inline]
    pub fn corner_offsets_px(&self) -> [[f64; 2]; 4] {
        self.corner_offsets_q5()
            .map(|[x, y]| [f64::from(x) / 32.0, f64::from(y) / 32.0])
    }

    /// Height offset in metres above the ground anchor.
    #[inline]
    pub fn height(&self) -> f32 {
        f32::from_bits(self.a_meta_height[1])
    }

    /// Anchor map tangent angle in radians (`[0, 2π)`).
    #[inline]
    pub fn angle(&self) -> f32 {
        decode_sym_angle_rad((self.a_meta_height[0] >> 16) as u16)
    }

    /// Returns the packed atlas texel rectangle `[u0, v0, u1, v1]`.
    #[inline]
    pub const fn uv_rect(&self) -> [u16; 4] {
        self.a_uv_rect
    }

    /// Updates the packed atlas texel rectangle `[u0, v0, u1, v1]`.
    #[inline]
    pub fn set_uv_rect(&mut self, uv_rect: [u16; 4]) {
        self.a_uv_rect = uv_rect;
    }
}

/// Per-tile uniform payload (`96` bytes) bound with a dynamic offset at `@group(3) @binding(0)`
/// for instanced symbol draws.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SymbolTileUniform {
    /// Tile-to-clip transform matrix (`4x4` column-major `f32`).
    pub transform: [[f32; 4]; 4],
    /// Tile mercator origin and scale for globe surface projection.
    pub tile_mercator_coords: [f32; 4],
    /// `[viewport_width, viewport_height, zoom_factor, 0.0]`.
    pub viewport_and_zoom: [f32; 4],
}

#[inline]
fn clamp_sym_i16(v: i32) -> i16 {
    v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

#[inline]
fn clamp_sym_u16(v: u32) -> u16 {
    v.min(u32::from(u16::MAX)) as u16
}

#[inline]
fn encode_sym_angle_u16(angle: f32) -> u16 {
    if angle.is_finite() {
        ((angle.rem_euclid(TAU) * (65536.0 / TAU)).round() as u32 & 0xffff) as u16
    } else {
        0
    }
}

#[inline]
fn quantize_sym_radius_q4(radius: f64) -> u16 {
    (radius * 16.0).round().clamp(0.0, 16383.0) as u16
}

#[inline]
fn pack_line_centre_in_word(current_word: i32, centre_q5: i32) -> i32 {
    let cx = clamp_sym_i16(centre_q5) as u16 as u32;
    let cy = (current_word as u32) & 0xffff_0000;
    (cx | cy) as i32
}

#[inline]
fn decode_sym_angle_rad(angle_u16: u16) -> f32 {
    f32::from(angle_u16) * (TAU / 65536.0)
}
