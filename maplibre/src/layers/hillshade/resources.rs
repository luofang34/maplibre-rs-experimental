//! GPU resources of the DEM-shaded layers: the two pipelines and one uniform buffer per layer.

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
};

use bytemuck_derive::{Pod, Zeroable};

use crate::style::hillshade::{Illumination, MAX_LIGHTS, MAX_RAMP_STOPS};

/// Which shading a layer uses.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum DemLayerKind {
    /// A `hillshade` layer.
    Hillshade,
    /// A `color-relief` layer.
    ColorRelief,
}

/// Per-layer values of the hillshade shader; the layout mirrors the WGSL struct.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct HillshadeUniforms {
    /// DEM unpack vector of the source.
    pub unpack: [f32; 4],
    /// Premultiplied accent colour.
    pub accent: [f32; 4],
    /// Premultiplied shadow colour per light.
    pub shadows: [[f32; 4]; MAX_LIGHTS],
    /// Premultiplied highlight colour per light.
    pub highlights: [[f32; 4]; MAX_LIGHTS],
    /// Light altitudes in radians.
    pub altitudes: [f32; MAX_LIGHTS],
    /// Light azimuths in radians.
    pub azimuths: [f32; MAX_LIGHTS],
    /// Shading intensity.
    pub exaggeration: f32,
    /// Shading method code.
    pub method: u32,
    /// Number of lights in use.
    pub light_count: u32,
    /// Keeps the struct a multiple of sixteen bytes.
    pub padding: u32,
    /// `[curve_rate, curve_scale, clamp(exaggeration * 2.0, 0.0, 1.0), 0.0]` for standard hillshade.
    pub standard_curve: [f32; 4],
    /// `[-sin(az0), cos(az0), 0.0, 0.0]` primary light azimuth direction vector.
    pub azimuth_dir: [f32; 4],
}

const _: () = {
    assert!(std::mem::size_of::<HillshadeUniforms>().is_multiple_of(16));
};

/// Precomputes `(curve_rate, curve_scale)` for the standard hillshade exponential slope curve.
/// Returns `(0.0, 0.0)` at default exaggeration `0.5` where the slope curve is linear.
pub(crate) fn standard_slope_curve(exaggeration: f32) -> (f32, f32) {
    let base = 1.875_f64 - 1.75_f64 * f64::from(exaggeration).clamp(0.0, 1.0);
    let ln_base = base.ln();
    if ln_base.is_nan() || ln_base.abs() < 1e-3 {
        (0.0, 0.0)
    } else {
        let rate = base.log2() as f32;
        let scale =
            (std::f64::consts::FRAC_PI_2 / (ln_base * std::f64::consts::FRAC_PI_2).exp_m1()) as f32;
        (rate, scale)
    }
}

impl HillshadeUniforms {
    /// Packs a layer's lights, accent and method for the shader.
    pub fn new(
        unpack: [f32; 4],
        illumination: &Illumination,
        accent: [f32; 4],
        exaggeration: f32,
        method: u32,
    ) -> Self {
        let (curve_rate, curve_scale) = standard_slope_curve(exaggeration);
        let az0 = illumination.azimuths.first().copied().unwrap_or(0.0);
        let mut uniforms = Self {
            unpack,
            accent,
            shadows: [[0.0; 4]; MAX_LIGHTS],
            highlights: [[0.0; 4]; MAX_LIGHTS],
            altitudes: [0.0; MAX_LIGHTS],
            azimuths: [0.0; MAX_LIGHTS],
            exaggeration,
            method,
            light_count: illumination.azimuths.len().min(MAX_LIGHTS) as u32,
            padding: 0,
            standard_curve: [
                curve_rate,
                curve_scale,
                (exaggeration * 2.0).clamp(0.0, 1.0),
                0.0,
            ],
            azimuth_dir: [-az0.sin(), az0.cos(), 0.0, 0.0],
        };
        for (light, (((dst_s, dst_h), dst_alt), dst_az)) in uniforms
            .shadows
            .iter_mut()
            .zip(&mut uniforms.highlights)
            .zip(&mut uniforms.altitudes)
            .zip(&mut uniforms.azimuths)
            .enumerate()
            .take(uniforms.light_count as usize)
        {
            if let (Some(&s), Some(&h), Some(&alt), Some(&az)) = (
                illumination.shadows.get(light),
                illumination.highlights.get(light),
                illumination.altitudes.get(light),
                illumination.azimuths.get(light),
            ) {
                *dst_s = s;
                *dst_h = h;
                *dst_alt = alt;
                *dst_az = az;
            }
        }
        uniforms
    }

    /// Sets the resampling flag (`0` = linear slope blending, `1` = nearest-texel slope).
    pub fn with_nearest(mut self, nearest: bool) -> Self {
        self.padding = u32::from(nearest);
        self
    }
}

/// Sentinel keeping `color-relief` polar blending disabled when no [`PolarPoleElevations`](crate::terrain::PolarPoleElevations)
/// resource is configured on the world.
const UNSET_POLE_ELEVATION: f32 = -1.0e9;

/// Per-layer values of the colour relief shader; the layout mirrors the WGSL struct.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct ColorReliefUniforms {
    /// DEM unpack vector of the source.
    pub unpack: [f32; 4],
    /// Opacity of the relief.
    pub opacity: f32,
    /// Number of ramp stops in use.
    pub stop_count: u32,
    /// `[north_meters, south_meters]` polar elevations for closing globe polar caps, or
    /// `UNSET_POLE_ELEVATION` when unconfigured; also keeps the arrays 16-byte aligned.
    pub pole_elevations: [f32; 2],
    /// Stop elevations, four per vector.
    pub elevations: [[f32; 4]; MAX_RAMP_STOPS / 4],
    /// Premultiplied stop colours.
    pub colors: [[f32; 4]; MAX_RAMP_STOPS],
}

impl ColorReliefUniforms {
    /// Packs a layer's ramp for the shader.
    pub fn new(unpack: [f32; 4], opacity: f32, ramp: &[(f32, [f32; 4])]) -> Self {
        let mut uniforms = Self {
            unpack,
            opacity,
            stop_count: ramp.len().min(MAX_RAMP_STOPS) as u32,
            pole_elevations: [UNSET_POLE_ELEVATION; 2],
            elevations: [[0.0; 4]; MAX_RAMP_STOPS / 4],
            colors: [[0.0; 4]; MAX_RAMP_STOPS],
        };
        for (index, (elevation, color)) in ramp.iter().take(MAX_RAMP_STOPS).enumerate() {
            if let Some(slot) = uniforms
                .elevations
                .get_mut(index / 4)
                .and_then(|vec4| vec4.get_mut(index % 4))
            {
                *slot = *elevation;
            }
            if let Some(dst) = uniforms.colors.get_mut(index) {
                *dst = *color;
            }
        }
        uniforms
    }

    /// Supplies geographic north and south pole elevations for undraped globe polar caps.
    pub fn with_pole_elevations(mut self, poles: crate::terrain::PolarPoleElevations) -> Self {
        self.pole_elevations = [poles.north_meters, poles.south_meters];
        self
    }
}

struct LayerBinding {
    kind: DemLayerKind,
    nearest: bool,
    fingerprint: u64,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl Drop for LayerBinding {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

/// The pipelines of both layer kinds and the uniform buffer of every DEM-shaded layer.
pub struct HillshadeResources {
    hillshade_pipeline: wgpu::RenderPipeline,
    relief_pipeline: wgpu::RenderPipeline,
    layers: HashMap<String, LayerBinding>,
}

impl HillshadeResources {
    /// Wraps the two pipelines; both take the projection at group 0, the tile texture at
    /// group 1 and the layer's uniforms at group 2.
    pub fn new(
        hillshade_pipeline: wgpu::RenderPipeline,
        relief_pipeline: wgpu::RenderPipeline,
    ) -> Self {
        Self {
            hillshade_pipeline,
            relief_pipeline,
            layers: HashMap::new(),
        }
    }

    /// The pipeline drawing a layer kind.
    pub fn pipeline(&self, kind: DemLayerKind) -> &wgpu::RenderPipeline {
        match kind {
            DemLayerKind::Hillshade => &self.hillshade_pipeline,
            DemLayerKind::ColorRelief => &self.relief_pipeline,
        }
    }

    /// Writes a layer's uniforms with default linear DEM sampling.
    pub fn write_layer(
        &mut self,
        device: &wgpu::Device,
        queue: &crate::render::upload_queue::UploadQueue,
        layer_id: &str,
        kind: DemLayerKind,
        contents: &[u8],
    ) {
        self.write_layer_filtered(device, queue, layer_id, kind, false, contents);
    }

    /// Writes a layer's uniforms and records whether its DEM texture should be sampled nearest.
    pub fn write_layer_filtered(
        &mut self,
        device: &wgpu::Device,
        queue: &crate::render::upload_queue::UploadQueue,
        layer_id: &str,
        kind: DemLayerKind,
        nearest: bool,
        contents: &[u8],
    ) {
        let mut hasher = std::hash::DefaultHasher::new();
        kind.hash(&mut hasher);
        nearest.hash(&mut hasher);
        contents.hash(&mut hasher);
        let fingerprint = hasher.finish();
        let reusable = self.layers.get(layer_id).is_some_and(|binding| {
            binding.kind == kind && binding.buffer.size() == contents.len() as u64
        });
        if !reusable {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("DEM layer uniforms"),
                size: contents.len() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("DEM layer uniforms"),
                layout: &self.pipeline(kind).get_bind_group_layout(2),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.layers.insert(
                layer_id.to_string(),
                LayerBinding {
                    kind,
                    nearest,
                    fingerprint,
                    buffer,
                    bind_group,
                },
            );
        }
        if let Some(binding) = self.layers.get_mut(layer_id) {
            queue.write_buffer(&binding.buffer, 0, contents);
            binding.nearest = nearest;
            binding.fingerprint = fingerprint;
        }
    }

    /// Identity of the shader kind, resampling mode, and evaluated uniforms written for this layer.
    pub(crate) fn layer_fingerprint(&self, layer_id: &str) -> Option<u64> {
        self.layers.get(layer_id).map(|binding| binding.fingerprint)
    }

    /// Combined digest across all loaded DEM-shaded layer uniform bindings.
    pub(crate) fn fingerprint_all(&self) -> u64 {
        let mut hasher = rustc_hash::FxHasher::default();
        self.layers.len().hash(&mut hasher);
        let mut acc = 0_u64;
        for (id, binding) in &self.layers {
            let mut h = rustc_hash::FxHasher::default();
            id.hash(&mut h);
            binding.fingerprint.hash(&mut h);
            acc ^= h.finish();
        }
        acc.hash(&mut hasher);
        hasher.finish()
    }

    /// Whether `layer_id` requested `"nearest"` DEM resampling this frame.
    pub fn layer_nearest(&self, layer_id: &str) -> bool {
        self.layers
            .get(layer_id)
            .is_some_and(|binding| binding.nearest)
    }

    /// Kind and uniform bind group of a layer written this frame.
    pub fn layer(&self, layer_id: &str) -> Option<(DemLayerKind, &wgpu::BindGroup)> {
        self.layers
            .get(layer_id)
            .map(|binding| (binding.kind, &binding.bind_group))
    }

    /// Drops the buffers of layers the style no longer has.
    pub fn retain_layers(&mut self, layer_ids: &HashSet<&str>) {
        self.layers.retain(|id, _| layer_ids.contains(id.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{FRAC_PI_2, PI};

    use super::standard_slope_curve;

    fn half_minus_asin_over_pi(ax: f32) -> f32 {
        let p = ((-0.006_888_639 * ax + 0.024_822_189) * ax - 0.067_895_9) * ax + 0.5;
        (1.0 - ax).max(0.0).sqrt() * p
    }

    fn exact_scaled_slope(intensity: f64, slope: f64) -> f64 {
        let base = 1.875 - 1.75 * intensity;
        if (intensity - 0.5).abs() < 1e-12 {
            slope
        } else {
            ((base.powf(slope) - 1.0) / (base.powf(FRAC_PI_2) - 1.0)) * FRAC_PI_2
        }
    }

    #[test]
    fn algebraic_standard_hillshade_matches_trig_reference() {
        for exaggeration in [0.0, 0.1, 0.3, 0.5, 0.75, 1.0_f32] {
            let (curve_rate, curve_scale) = standard_slope_curve(exaggeration);
            for az_deg in [0.0, 45.0, 90.0, 180.0, 270.0, 335.0, -37.5_f64] {
                let az = az_deg.to_radians();
                let az_dir = [-(az as f32).sin(), (az as f32).cos()];
                for &(dx, dy) in &[
                    (0.0_f32, 0.0_f32),
                    (1e-4, 0.0),
                    (0.0, -1e-4),
                    (0.0, 1.0),
                    (0.0, -1.0),
                    (1.0, 0.0),
                    (-1.0, 0.0),
                    (0.3, 0.7),
                    (-1.5, 0.8),
                    (2.4, -3.1),
                    (4.0, -4.0),
                    (-0.02, -0.05),
                ] {
                    let slope_ref = (0.625 * f64::from(dx).hypot(f64::from(dy))).atan();
                    let scaled_ref = exact_scaled_slope(f64::from(exaggeration), slope_ref);
                    let cos_ref = scaled_ref.cos();
                    let sin_ref = scaled_ref.sin();
                    let aspect_ref = if dx != 0.0 {
                        f64::from(dy).atan2(-f64::from(dx))
                    } else if dy > 0.0 {
                        FRAC_PI_2
                    } else {
                        -FRAC_PI_2
                    };
                    let u = (aspect_ref + az + PI) / PI + 0.5;
                    let shade_ref = ((u - 2.0 * (u / 2.0).floor()) - 1.0).abs();

                    let sx = dx * 0.625;
                    let sy = dy * 0.625;
                    let s2 = sx * sx + sy * sy;
                    if s2 <= 0.0 {
                        assert!((1.0 - cos_ref).abs() < 1e-12 && sin_ref.abs() < 1e-12);
                        continue;
                    }
                    let inv_s = 1.0 / s2.sqrt();
                    let s_len = s2 * inv_s;
                    let mut cos_s = 1.0 / (1.0 + s2).sqrt();
                    let mut sin_s = s_len * cos_s;
                    if curve_rate != 0.0 {
                        let slope = (PI as f32) * (0.5 - half_minus_asin_over_pi(sin_s.min(1.0)));
                        let scaled = ((curve_rate * slope).exp2() - 1.0) * curve_scale;
                        cos_s = scaled.cos();
                        sin_s = scaled.sin();
                    }
                    let sin_phi = ((sx * az_dir[0] + sy * az_dir[1]) * inv_s).clamp(-1.0, 1.0);
                    let t = half_minus_asin_over_pi(sin_phi.abs());
                    let shade = if sin_phi < 0.0 { t } else { 1.0 - t };

                    assert!((f64::from(cos_s) - cos_ref).abs() < 2e-4, "cos mismatch");
                    assert!((f64::from(sin_s) - sin_ref).abs() < 2e-4, "sin mismatch");
                    assert!(
                        (f64::from(shade) - shade_ref).abs() < 2e-5,
                        "shade mismatch"
                    );
                }
            }
        }
    }
}
