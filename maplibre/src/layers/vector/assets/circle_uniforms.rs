//! Dynamic-offset GPU uniform buffer for 1-vertex instanced circle draws.

use std::num::NonZeroU64;

use rustc_hash::FxHashMap;

use crate::{
    context::MapContext,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        projection::ProjectionGpuResources,
        render_phase::{LayerDrawKind, LayerItem, RenderPhase},
        resource::create_bind_group_layout_cached,
        shaders::{CircleDrawUniform, ShaderTileMetadata},
        tile_view_pattern::WgpuTileViewPattern,
        upload_queue::UploadQueue,
    },
    schedule::system::SystemResult,
    style::{
        circle::{CirclePitchAlignment, CirclePitchScale},
        evaluated::EvaluatedLayer,
        layer::{LayerPaint, StyleLayer},
        paint_transitions::PaintTransitionState,
        Style, StyleLayerId,
    },
    vector::CirclePipeline,
};

struct OwnedUniformBuffer(wgpu::Buffer);

impl Drop for OwnedUniformBuffer {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

#[derive(Clone, Copy)]
struct EvaluatedCircleLayer {
    stroke_color: [f32; 4],
    circle_params: [f32; 4],
    scale_with_map: f32,
    pitch_with_map: f32,
    uniform_color: [f32; 4],
    stroke_width: f32,
    translate_pixels: [f32; 2],
}

impl EvaluatedCircleLayer {
    fn from_layer(
        layer: &StyleLayer,
        style_zoom: f64,
        bearing: f64,
        transitions: Option<&PaintTransitionState>,
    ) -> Self {
        let evaluated = EvaluatedLayer::evaluate(layer, style_zoom, bearing, transitions);
        let uniform_color = evaluated.uniform_color.unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let translate_pixels = evaluated.translate_px;
        match layer.paint.as_ref() {
            Some(LayerPaint::Circle(paint)) => Self {
                stroke_color: paint.stroke_color_at(style_zoom),
                circle_params: [
                    1.0,
                    paint.stroke_opacity_at(style_zoom),
                    paint.blur_at(style_zoom),
                    paint.radius_at(style_zoom),
                ],
                scale_with_map: f32::from(paint.circle_pitch_scale == CirclePitchScale::Map),
                pitch_with_map: f32::from(
                    paint.circle_pitch_alignment == CirclePitchAlignment::Map,
                ),
                uniform_color,
                stroke_width: paint.stroke_width_at(style_zoom),
                translate_pixels,
            },
            _ => Self {
                stroke_color: [0.0, 0.0, 0.0, 1.0],
                circle_params: [
                    1.0,
                    1.0,
                    0.0,
                    crate::style::circle::CirclePaint::DEFAULT_RADIUS,
                ],
                scale_with_map: 1.0,
                pitch_with_map: 0.0,
                uniform_color,
                stroke_width: 0.0,
                translate_pixels,
            },
        }
    }

    fn into_draw_uniform(
        self,
        tile_meta: &ShaderTileMetadata,
        tile_z: u8,
        style_zoom: f64,
        globe_active: bool,
    ) -> (CircleDrawUniform, bool) {
        let is_grid = globe_active && self.pitch_with_map > 0.5;
        let pixels_to_tile_units = 8.0 * 2.0_f64.powf(f64::from(tile_z) - style_zoom) as f32;
        let uniform = CircleDrawUniform {
            transform: tile_meta.transform,
            tile_mercator_coords: tile_meta.tile_mercator_coords,
            view_params: [
                tile_meta.zoom_factor,
                tile_meta.viewport_width,
                tile_meta.viewport_height,
                f32::from(is_grid),
            ],
            stroke_color: self.stroke_color,
            circle_params: self.circle_params,
            circle_flags: [
                self.scale_with_map,
                self.pitch_with_map,
                self.translate_pixels[0] * pixels_to_tile_units,
                self.translate_pixels[1] * pixels_to_tile_units,
            ],
            uniform_color: self.uniform_color,
            layer_sizes: [self.stroke_width, 0.0, 0.0, 0.0],
        };
        (uniform, is_grid)
    }
}

/// Manages one dynamic-offset uniform buffer containing [`CircleDrawUniform`] entries for all
/// queued `(tile_metadata_offset, circle_layer)` draws in the current frame.
pub(crate) struct CircleDrawUniforms {
    layout: wgpu::BindGroupLayout,
    buffer: Option<OwnedUniformBuffer>,
    bind_group: Option<wgpu::BindGroup>,
    slot_stride: u32,
    scratch: Vec<u8>,
    last_uploaded: Vec<u8>,
    slots: FxHashMap<(u64, StyleLayerId), (u32, bool)>,
    layer_eval_cache: FxHashMap<StyleLayerId, EvaluatedCircleLayer>,
}

impl CircleDrawUniforms {
    /// Creates an empty dynamic circle uniform store matching `device` alignment limits.
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let layout = create_bind_group_layout_cached(
            device,
            Some("circle_draw_layout"),
            &CircleDrawUniform::bind_group_layout_entries(),
        );
        let align = device.limits().min_uniform_buffer_offset_alignment.max(256);
        let slot_stride = (std::mem::size_of::<CircleDrawUniform>() as u32).next_multiple_of(align);
        Self {
            layout,
            buffer: None,
            bind_group: None,
            slot_stride,
            scratch: Vec::new(),
            last_uploaded: Vec::new(),
            slots: FxHashMap::default(),
            layer_eval_cache: FxHashMap::default(),
        }
    }

    /// Returns `(dynamic_byte_offset, is_globe_grid)` for a queued circle draw.
    #[inline]
    pub(crate) fn offset_and_grid(
        &self,
        tvp_byte_offset: u64,
        style_layer: StyleLayerId,
    ) -> Option<(u32, bool)> {
        self.slots.get(&(tvp_byte_offset, style_layer)).copied()
    }

    /// Borrows the `@group(1)` dynamic uniform bind group when populated.
    #[inline]
    pub(crate) fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.bind_group.as_ref()
    }

    fn upload_scratch(&mut self, device: &wgpu::Device, queue: &UploadQueue) {
        if self.scratch.is_empty() {
            return;
        }
        let required = self.scratch.len() as u64;
        let needs_alloc = self
            .buffer
            .as_ref()
            .is_none_or(|buf| buf.0.size() < required);
        if needs_alloc {
            let size = required
                .max(u64::from(self.slot_stride))
                .next_power_of_two();
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("circle draw uniforms"),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("circle draw uniform bind group"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &buffer,
                        offset: 0,
                        size: NonZeroU64::new(std::mem::size_of::<CircleDrawUniform>() as u64),
                    }),
                }],
            });
            if let Some(old) = self.buffer.replace(OwnedUniformBuffer(buffer)) {
                queue.cancel_staged_buffer(&old.0);
            }
            self.bind_group = Some(bind_group);
            self.last_uploaded.clear();
        }
        if self.last_uploaded != self.scratch {
            if let Some(buf) = self.buffer.as_ref() {
                queue.write_buffer(&buf.0, 0, &self.scratch);
            }
            self.last_uploaded.clear();
            self.last_uploaded.extend_from_slice(&self.scratch);
        }
    }
}

fn find_style_layer<'a>(style: &'a Style, item: &LayerItem) -> Option<&'a StyleLayer> {
    style
        .layers
        .get(item.index as usize)
        .filter(|l| l.layer_id() == item.style_layer)
        .or_else(|| {
            style
                .layers
                .iter()
                .find(|l| l.layer_id() == item.style_layer)
        })
}

fn pack_circle_uniforms(
    uniforms: &mut CircleDrawUniforms,
    tile_view_pattern: &WgpuTileViewPattern,
    projection: &ProjectionGpuResources,
    phase: &RenderPhase<LayerItem>,
    style: &Style,
    (style_zoom, bearing, transitions): (f64, f64, Option<&PaintTransitionState>),
) {
    let stride = uniforms.slot_stride as usize;
    let uniform_bytes = std::mem::size_of::<CircleDrawUniform>();
    uniforms.slots.clear();
    uniforms.layer_eval_cache.clear();
    uniforms.scratch.clear();
    let mut slot_index = 0_u32;
    for item in phase.as_ref() {
        if item.draw_kind != LayerDrawKind::VectorCircle {
            continue;
        }
        let Some(tvp_range) = item.source_shape.buffer_range() else {
            continue;
        };
        let key = (tvp_range.start, item.style_layer);
        if uniforms.slots.contains_key(&key) {
            continue;
        }
        let Some(tile_meta) = tile_view_pattern.metadata_at_byte_offset(tvp_range.start) else {
            continue;
        };
        let Some(layer) = find_style_layer(style, item) else {
            continue;
        };
        let eval = *uniforms
            .layer_eval_cache
            .entry(item.style_layer)
            .or_insert_with(|| {
                EvaluatedCircleLayer::from_layer(layer, style_zoom, bearing, transitions)
            });
        let globe_active = projection.is_globe_active(item.projection);
        let (draw_uniform, is_grid) = eval.into_draw_uniform(
            tile_meta,
            u8::from(item.source_shape.coords().z),
            style_zoom,
            globe_active,
        );
        let offset = slot_index.saturating_mul(uniforms.slot_stride);
        let start = offset as usize;
        uniforms.scratch.resize(start + stride, 0);
        if let Some(dst) = uniforms.scratch.get_mut(start..start + uniform_bytes) {
            dst.copy_from_slice(bytemuck::bytes_of(&draw_uniform));
        }
        uniforms.slots.insert(key, (offset, is_grid));
        slot_index = slot_index.saturating_add(1);
    }
}

/// Packs [`CircleDrawUniform`] records once per frame in `PhaseSort` for queued circle items.
pub(crate) fn prepare_circle_uniforms_system(
    MapContext {
        style,
        view_state,
        world,
        renderer,
        ..
    }: &mut MapContext,
) -> SystemResult {
    if !matches!(
        world.resources.get::<Eventually<CirclePipeline>>(),
        Some(Initialized(_))
    ) {
        return Ok(());
    }
    let has_circles = world
        .resources
        .get::<RenderPhase<LayerItem>>()
        .is_some_and(|phase| {
            phase
                .as_ref()
                .iter()
                .any(|item| item.draw_kind == LayerDrawKind::VectorCircle)
        });
    if !has_circles {
        if let Some(uniforms) = world.resources.get_mut::<CircleDrawUniforms>() {
            uniforms.slots.clear();
        }
        return Ok(());
    }
    if !world.resources.exists::<CircleDrawUniforms>() {
        world
            .resources
            .insert(CircleDrawUniforms::new(&renderer.device));
    }
    if !world.resources.exists::<PaintTransitionState>() {
        world.resources.get_or_init_mut::<PaintTransitionState>();
    }
    let style_zoom = view_state.style_zoom().value();
    let bearing = view_state.camera().get_bearing().0;
    let Some((
        Initialized(tile_view_pattern),
        Initialized(projection),
        phase,
        paint_transitions,
        uniforms,
    )) = world.resources.query_mut::<(
        &Eventually<WgpuTileViewPattern>,
        &Eventually<ProjectionGpuResources>,
        &RenderPhase<LayerItem>,
        &PaintTransitionState,
        &mut CircleDrawUniforms,
    )>()
    else {
        return Ok(());
    };
    let transitions = paint_transitions
        .has_active_or_recent()
        .then_some(paint_transitions);
    pack_circle_uniforms(
        uniforms,
        tile_view_pattern,
        projection,
        phase,
        style,
        (style_zoom, bearing, transitions),
    );
    uniforms.upload_scratch(&renderer.device, &renderer.queue);
    Ok(())
}
