//! Lazily creates 3D landmark mesh render pipelines and the [`MeshBufferPool`].

use std::mem::size_of;

use rustc_hash::FxHashMap;

use crate::{
    context::MapContext,
    coords::ZoomLevel,
    mesh::{style_has_mesh_layers, MeshBufferPool, MeshModePipelines, MeshPipeline},
    render::{
        eventually::{Eventually, Eventually::Initialized},
        pass_refs::DrawCapabilities,
        projection::ProjectionGpuResources,
        render_phase::{DrawIndexedIndirectArgs, LayerDrawKind},
        resource::{BufferPool, RenderPipeline, TilePipeline, TilePipelineOptions},
        shaders::{MeshPass, MeshShader, Shader, ShaderLayerMetadata, StencilClearShader},
        STENCIL_MARK,
    },
    schedule::system::{SystemError, SystemResult},
    style::{
        layer::{layer_translate_pixels, LayerPaint, StyleLayer},
        light::{ExtrusionLight, LightSpecification},
        Style, StyleLayerId,
    },
};

const INITIAL_INDIRECT_ARGS_CAPACITY: usize = 64;
pub(super) const MAX_BROADCAST_SLOTS: usize = 2048;

/// Key identifying a shared Slot-2 broadcast buffer holding one repeated `ShaderLayerMetadata`.
pub(super) type LayerBroadcastKey = (StyleLayerId, u8);

struct BroadcastSlot {
    buffer: wgpu::Buffer,
    capacity: usize,
    last_meta: [u8; size_of::<ShaderLayerMetadata>()],
}

/// Planned `multi_draw_indexed_indirect` batch spanning consecutive compatible `LayerItem`s.
#[derive(Clone, Copy, Debug)]
pub(super) struct MeshIndirectBatch {
    pub(super) style_layer: StyleLayerId,
    pub(super) draw_kind: LayerDrawKind,
    pub(super) item_count: usize,
    pub(super) indirect_offset: wgpu::BufferAddress,
    pub(super) args_count: u32,
    pub(super) broadcast_key: Option<LayerBroadcastKey>,
}

/// Per-frame staging buffer and Slot-2 broadcast cache for batched indirect mesh draws.
pub(crate) struct IndirectDrawBuffer {
    pub(super) buffer: wgpu::Buffer,
    capacity_args: usize,
    broadcast: FxHashMap<LayerBroadcastKey, BroadcastSlot>,
    pub(super) batches: Vec<MeshIndirectBatch>,
}

impl IndirectDrawBuffer {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = create_indirect_buffer(device, INITIAL_INDIRECT_ARGS_CAPACITY);
        Self {
            buffer,
            capacity_args: INITIAL_INDIRECT_ARGS_CAPACITY,
            broadcast: FxHashMap::default(),
            batches: Vec::new(),
        }
    }

    pub(super) fn upload_args(
        &mut self,
        device: &wgpu::Device,
        queue: &crate::render::upload_queue::UploadQueue,
        args: &[DrawIndexedIndirectArgs],
    ) {
        if args.is_empty() {
            return;
        }
        if args.len() > self.capacity_args {
            let next_cap = args
                .len()
                .next_power_of_two()
                .max(INITIAL_INDIRECT_ARGS_CAPACITY);
            self.buffer = create_indirect_buffer(device, next_cap);
            self.capacity_args = next_cap;
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(args));
    }

    pub(super) fn ensure_broadcast_buffer(
        &mut self,
        device: &wgpu::Device,
        queue: &crate::render::upload_queue::UploadQueue,
        key: LayerBroadcastKey,
        meta: &ShaderLayerMetadata,
        needed_slots: usize,
    ) -> bool {
        if needed_slots == 0 || needed_slots > MAX_BROADCAST_SLOTS {
            return false;
        }
        let meta_bytes = bytemuck::bytes_of(meta);
        let Ok(meta_arr) = <[u8; size_of::<ShaderLayerMetadata>()]>::try_from(meta_bytes) else {
            return false;
        };
        let needs_alloc = self
            .broadcast
            .get(&key)
            .is_none_or(|slot| slot.capacity < needed_slots);
        if needs_alloc {
            let capacity = needed_slots.next_power_of_two().min(MAX_BROADCAST_SLOTS);
            let byte_size = (capacity * size_of::<ShaderLayerMetadata>()) as u64;
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mesh_layer_meta_broadcast"),
                size: byte_size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut repeated = Vec::with_capacity(capacity);
            repeated.resize(capacity, *meta);
            queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&repeated));
            self.broadcast.insert(
                key,
                BroadcastSlot {
                    buffer,
                    capacity,
                    last_meta: meta_arr,
                },
            );
            return true;
        }
        if let Some(slot) = self.broadcast.get_mut(&key)
            && slot.last_meta != meta_arr
        {
            let mut repeated = Vec::with_capacity(slot.capacity);
            repeated.resize(slot.capacity, *meta);
            queue.write_buffer(&slot.buffer, 0, bytemuck::cast_slice(&repeated));
            slot.last_meta = meta_arr;
        }
        true
    }

    #[inline]
    pub(super) fn broadcast_buffer(&self, key: LayerBroadcastKey) -> Option<&wgpu::Buffer> {
        self.broadcast.get(&key).map(|slot| &slot.buffer)
    }
}

fn create_indirect_buffer(device: &wgpu::Device, cap_args: usize) -> wgpu::Buffer {
    let bytes = (cap_args.max(1) * size_of::<DrawIndexedIndirectArgs>()) as u64;
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mesh_indirect_draw_buffer"),
        size: bytes.next_multiple_of(16),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::INDIRECT,
        mapped_at_creation: false,
    })
}

/// Evaluates `ShaderLayerMetadata` matching `upload_system::pool_sync::mesh_layer_metadata`.
pub(super) fn eval_mesh_layer_metadata(
    style: &Style,
    style_layer: &StyleLayer,
    tile_zoom: ZoomLevel,
    view_state: &crate::render::view_state::ViewState,
) -> ShaderLayerMetadata {
    let zoom = (view_state.style_zoom().level() * 256.0).round() / 256.0;
    let bearing = ((view_state.camera().get_bearing().0.to_degrees() * 4.0).round() * 0.25)
        .to_radians() as f32;
    let light: ExtrusionLight = style
        .light
        .as_ref()
        .map_or_else(
            || {
                LightSpecification::default()
                    .extrusion_light(view_state.style_zoom().value(), f64::from(bearing))
            },
            |l| l.extrusion_light(view_state.style_zoom().value(), f64::from(bearing)),
        )
        .unwrap_or_default();
    let translate_px = layer_translate_pixels(
        style_layer.paint.as_ref(),
        f64::from(zoom),
        f64::from(bearing),
    );
    let px_to_tile = 8.0 * 2.0_f32.powf(f32::from(u8::from(tile_zoom)) - zoom);
    let translate = [
        (translate_px[0] as f32) * px_to_tile,
        (translate_px[1] as f32) * px_to_tile,
    ];
    let mut meta = ShaderLayerMetadata::new(style_layer.index as f32, 1.0, translate);
    let (opacity, per_feature_opacity) = match style_layer.paint.as_ref() {
        Some(LayerPaint::Mesh(mesh_paint)) => {
            let per_feat = mesh_paint.has_per_feature_opacity();
            let op = if per_feat {
                1.0
            } else {
                mesh_paint.layer_opacity_at(f64::from(zoom))
            };
            (op, per_feat)
        }
        _ => (1.0, false),
    };
    let light_a = if per_feature_opacity { 0.0 } else { 1.0 };
    meta.stroke_color = [light.color[0], light.color[1], light.color[2], light_a];
    meta.circle_params = [opacity, 0.0, light.intensity, 0.0];
    meta.circle_flags = [light.position[0], light.position[1], light.position[2], 0.0];
    meta
}

pub(crate) fn resource_system(
    MapContext {
        world,
        style,
        view_state,
        renderer,
        ..
    }: &mut MapContext,
) -> SystemResult {
    let has_mesh_layers = style_has_mesh_layers(style);
    if !has_mesh_layers {
        if let Some(pool) = world.resources.get_mut::<Eventually<MeshBufferPool>>() {
            pool.initialize(|| create_mesh_buffer_pool(renderer));
        }
        return Ok(());
    }

    let style_zoom = view_state.style_zoom().value();
    let globe = style.uses_globe_at(style_zoom);
    let needs_translucent = style.layers.iter().any(|layer| {
        !layer.is_hidden()
            && layer.type_ == "mesh"
            && match layer.paint.as_ref() {
                Some(LayerPaint::Mesh(paint)) => {
                    paint.has_per_feature_opacity() || paint.layer_opacity_at(style_zoom) < 0.999
                }
                _ => false,
            }
    });

    if !world.resources.exists::<IndirectDrawBuffer>()
        && world
            .resources
            .get::<DrawCapabilities>()
            .is_some_and(|caps| caps.supports_indirect_batching(true))
    {
        world
            .resources
            .insert(IndirectDrawBuffer::new(&renderer.device));
    }

    let Some((mesh_pool, mesh_pipeline, Initialized(projection))) = world.resources.query_mut::<(
        &mut Eventually<MeshBufferPool>,
        &mut Eventually<MeshPipeline>,
        &Eventually<ProjectionGpuResources>,
    )>() else {
        return Err(SystemError::Dependencies);
    };

    mesh_pool.initialize(|| create_mesh_buffer_pool(renderer));
    let pipeline = mesh_pipeline.initialize(MeshPipeline::default);
    ensure_mode_pipelines(pipeline, renderer, projection, needs_translucent, globe);
    Ok(())
}

fn ensure_mode_pipelines(
    pipeline: &mut MeshPipeline,
    renderer: &crate::render::Renderer,
    projection: &ProjectionGpuResources,
    needs_translucent: bool,
    globe: bool,
) {
    let surface = &renderer.resources.surface;
    let format = surface.surface_format();
    let msaa = surface.is_multisampling_supported(renderer.settings.msaa);
    if needs_translucent && pipeline.clear_mark.is_none() {
        pipeline.clear_mark = Some(create_clear_mark_pipeline(renderer, format, msaa));
    }
    let mode = pipeline
        .slot_mut(globe)
        .get_or_insert_with(MeshModePipelines::default);
    let make = |pass| create_mesh_pass_pipeline(renderer, projection, format, msaa, pass, globe);
    mode.opaque.get_or_insert_with(|| make(MeshPass::Opaque));
    if needs_translucent {
        mode.depth.get_or_insert_with(|| make(MeshPass::Depth));
        mode.color.get_or_insert_with(|| make(MeshPass::Color));
    }
}

fn create_mesh_buffer_pool(renderer: &crate::render::Renderer) -> MeshBufferPool {
    let pool = BufferPool::from_device_with_sizes(&renderer.device, renderer.settings.buffer_pools)
        .with_shared_layer_metadata();
    if cfg!(target_arch = "wasm32") {
        pool.with_page_limits(16 * 1024, 48 * 1024)
    } else {
        pool
    }
}

fn create_mesh_pass_pipeline(
    renderer: &crate::render::Renderer,
    projection: &ProjectionGpuResources,
    format: wgpu::TextureFormat,
    multisampling: bool,
    pass: MeshPass,
    globe: bool,
) -> wgpu::RenderPipeline {
    let shader = MeshShader { format, pass };
    let label = match (pass, globe) {
        (MeshPass::Opaque, true) => "mesh_opaque_globe_pipeline",
        (MeshPass::Opaque, false) => "mesh_opaque_flat_pipeline",
        (MeshPass::Depth, true) => "mesh_depth_globe_pipeline",
        (MeshPass::Depth, false) => "mesh_depth_flat_pipeline",
        (MeshPass::Color, true) => "mesh_color_globe_pipeline",
        (MeshPass::Color, false) => "mesh_color_flat_pipeline",
    };
    let mut descriptor = TilePipeline::new(
        label.into(),
        renderer.settings,
        shader.describe_vertex_for_globe(globe),
        shader.describe_fragment_for_globe(globe),
        TilePipelineOptions {
            depth_stencil_enabled: true,
            update_stencil: false,
            debug_stencil: true,
            wireframe: false,
            multisampling,
            textured: false,
        },
    )
    .with_depth_write()
    .describe_render_pipeline();
    descriptor.primitive.cull_mode = None;
    if let Some(state) = &mut descriptor.depth_stencil {
        state.depth_write_enabled = Some(matches!(pass, MeshPass::Opaque | MeshPass::Depth));
        state.depth_compare = Some(wgpu::CompareFunction::GreaterEqual);
        match pass {
            MeshPass::Opaque | MeshPass::Depth => {
                state.stencil.read_mask = 0;
                state.stencil.write_mask = 0;
            }
            MeshPass::Color => {
                let marked = wgpu::StencilFaceState {
                    compare: wgpu::CompareFunction::Equal,
                    fail_op: wgpu::StencilOperation::Keep,
                    depth_fail_op: wgpu::StencilOperation::Keep,
                    pass_op: wgpu::StencilOperation::Invert,
                };
                state.stencil.front = marked;
                state.stencil.back = marked;
                state.stencil.read_mask = STENCIL_MARK;
                state.stencil.write_mask = STENCIL_MARK;
            }
        }
    }
    match pass {
        MeshPass::Opaque | MeshPass::Color => {
            let empty = crate::render::shadow::ShadowResources::create_empty_bind_group_layout(
                &renderer.device,
            );
            let shadow = crate::render::shadow::ShadowResources::create_receiver_bind_group_layout(
                &renderer.device,
            );
            descriptor.initialize_with_prefix_layouts(
                &renderer.device,
                &[projection.as_ref(), &empty, &shadow],
            )
        }
        MeshPass::Depth => {
            descriptor.initialize_with_prefix_layouts(&renderer.device, &[projection.as_ref()])
        }
    }
}

fn create_clear_mark_pipeline(
    renderer: &crate::render::Renderer,
    format: wgpu::TextureFormat,
    multisampling: bool,
) -> wgpu::RenderPipeline {
    let shader = StencilClearShader { format };
    let mut descriptor = TilePipeline::new(
        "mesh_clear_mark_pipeline".into(),
        renderer.settings,
        shader.describe_vertex(),
        shader.describe_fragment(),
        TilePipelineOptions {
            depth_stencil_enabled: true,
            update_stencil: false,
            debug_stencil: true,
            wireframe: false,
            multisampling,
            textured: false,
        },
    )
    .with_depth_write()
    .describe_render_pipeline();
    descriptor.primitive.cull_mode = None;
    if let Some(state) = &mut descriptor.depth_stencil {
        state.depth_write_enabled = Some(false);
        state.depth_compare = Some(wgpu::CompareFunction::Always);
        let unmark = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Always,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Zero,
        };
        state.stencil.front = unmark;
        state.stencil.back = unmark;
        state.stencil.read_mask = STENCIL_MARK;
        state.stencil.write_mask = STENCIL_MARK;
    }
    descriptor.initialize_with_prefix_layouts(&renderer.device, &[])
}
