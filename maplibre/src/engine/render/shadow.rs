//! 2-cascade sun-aligned directional shadow atlas resources and configuration.

use std::{
    num::NonZeroU64,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use bytemuck_derive::{Pod, Zeroable};

use crate::{
    coords::WorldTileCoords,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        pass_refs::{DomainPassSlot, PassFrameRefs},
        resource::create_bind_group_layout_cached,
        upload_queue::UploadQueue,
    },
    tcs::world::World,
};

mod cascade;
mod layouts;
mod pass;
mod pipelines;
mod terrain_hook;

pub(crate) use cascade::ShadowCacheKey;
pub(crate) use pass::{shadow_prepare_system, ShadowDrawList, ShadowPassNode};
use pipelines::ShadowPipelines;
#[cfg(test)]
pub(crate) use pipelines::{extrusion_shadow_wgsl, mesh_shadow_wgsl, terrain_shadow_wgsl};
pub(crate) use terrain_hook::TerrainShadowCasterHook;

/// Render graph node name for the directional shadow atlas pass.
pub const SHADOW_PASS: &str = "shadow_pass";
/// Unskirted terrain grid index count (`128 * 128 * 6`), omitting edge skirts and polar caps.
pub const TERRAIN_UNSKIRTED_INDEX_COUNT: u32 = 98_304;
/// Upper bound on offscreen sunward caster tiles requested and pinned per frame.
pub const MAX_SUNWARD_CASTER_TILES: usize = 16;

const DEFAULT_ATLAS_HEIGHT: u32 = if cfg!(target_arch = "wasm32") {
    1024
} else {
    2048
};

/// Host configuration for 2-cascade directional terrain, extrusion, and mesh shadows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowConfig {
    /// Enables the shadow atlas pass and receiver sampling when `true`.
    pub enabled: bool,
    /// Shadow darkening strength in `[0.0, 1.0]`.
    pub strength: f32,
    /// Per-cascade square edge resolution; `0` picks `1024` on wasm32 and `2048` on native.
    pub resolution: u32,
    /// Outer cascade radius in metres from the camera center.
    pub max_distance_m: f32,
    /// Minimum ambient floor multiplier kept in fully shadowed regions.
    pub ambient_floor: f32,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            strength: 0.65,
            resolution: 0,
            max_distance_m: 1600.0,
            ambient_floor: 0.25,
        }
    }
}

impl ShadowConfig {
    /// Resolves the per-cascade square height, clamped to `[512, 4096]` and device width limits.
    pub(crate) fn effective_atlas_height(&self, max_texture_dimension_2d: u32) -> u32 {
        let requested = if self.resolution == 0 {
            DEFAULT_ATLAS_HEIGHT
        } else {
            self.resolution.clamp(512, 4096)
        };
        let device_cap = (max_texture_dimension_2d / 2).max(1);
        requested.min(device_cap)
    }
}

/// GPU `@group(2) @binding(0)` uniform block matching `shadow.wgsl.part` (`224` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ShadowUniforms {
    /// Cascade view-projection matrices transforming `(world_pos_m, 1.0)` into NDC (`z in [0, 1]`).
    pub cascade_vp: [[[f32; 4]; 4]; 2],
    /// Atlas UV rectangles `[min_u, min_v, max_u, max_v]` for cascade 0 (left) and 1 (right).
    pub atlas_rects: [[f32; 4]; 2],
    /// `[c0_far_m, c1_far_m, blend_band_m, enabled_strength]`.
    pub cascade_splits: [f32; 4],
    /// `[texel_u, texel_v, rpdb_max_bias, pcf_radius]`.
    pub params: [f32; 4],
    /// `[dx, dy, dz, ambient_floor]` pointing toward the sun in local map axes.
    pub sun_dir: [f32; 4],
    /// `[ox, oy, meters_per_merc, globe_flag]` anchoring local metre space at camera center.
    pub shadow_origin_merc: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<ShadowUniforms>() == 224);

/// Per-cascade vertex uniform block bound at `@group(0) @binding(0)` during `SHADOW_PASS`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct ShadowCasterUniforms {
    pub(crate) cascade_vp: [[f32; 4]; 4],
    pub(crate) shadow_origin_merc: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<ShadowCasterUniforms>() == 80);

/// Per-tile instance metadata supplied at vertex buffer slot 1 during `SHADOW_PASS`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct TileCasterMeta {
    pub(crate) tile_merc: [f32; 4],
    pub(crate) zoom_factor: f32,
    pub(crate) _pad: [f32; 3],
}

const _: () = assert!(std::mem::size_of::<TileCasterMeta>() == 32);

/// Offscreen sunward tile coordinates requested and pinned while shadows are enabled.
#[derive(Clone, Debug, Default)]
pub(crate) struct ShadowCasterTiles(pub(crate) Vec<WorldTileCoords>);

/// Per-frame prepared CPU state consumed by [`ShadowPassNode`].
#[derive(Clone, Debug, Default)]
pub(crate) struct ShadowFrameState {
    pub(crate) enabled: bool,
    pub(crate) render_needed: bool,
    pub(crate) atlas_height: u32,
    pub(crate) cache_key: Option<ShadowCacheKey>,
    pub(crate) draws: ShadowDrawList,
}

impl ShadowFrameState {
    pub(crate) fn disabled() -> Self {
        Self::default()
    }
}

/// GPU textures, uniform buffers, bind groups, and lazy pipelines for directional shadows.
pub(crate) struct ShadowResources {
    receiver_layout: wgpu::BindGroupLayout,
    empty_bind_group: wgpu::BindGroup,
    caster_layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    caster_buffers: [wgpu::Buffer; 2],
    caster_bind_groups: [wgpu::BindGroup; 2],
    sampler: wgpu::Sampler,
    _dummy_texture: wgpu::Texture,
    _dummy_view: wgpu::TextureView,
    receiver_bind_group: wgpu::BindGroup,
    _atlas_texture: Option<wgpu::Texture>,
    atlas_view: Option<wgpu::TextureView>,
    atlas_height: u32,
    pipelines: Option<ShadowPipelines>,
    caster_meta_buffer: Option<wgpu::Buffer>,
    caster_meta_capacity: usize,
    last_cache_key: Mutex<Option<ShadowCacheKey>>,
    last_disabled_sun: Mutex<Option<([f32; 3], f32)>>,
    last_enabled: AtomicBool,
    executed_last_frame: AtomicBool,
}

impl ShadowResources {
    /// Returns the three `@group(2)` receiver layout entries (uniform, depth texture, sampler).
    pub(crate) fn receiver_bind_group_layout_entries() -> [wgpu::BindGroupLayoutEntry; 3] {
        [
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<ShadowUniforms>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
        ]
    }

    /// Returns the cached `@group(2)` shadow receiver bind group layout.
    pub(crate) fn create_receiver_bind_group_layout(
        device: &wgpu::Device,
    ) -> wgpu::BindGroupLayout {
        create_bind_group_layout_cached(
            device,
            Some("shadow receiver group2"),
            &Self::receiver_bind_group_layout_entries(),
        )
    }

    /// Returns the cached empty bind group layout used to pad `@group(1)` on plain pipelines.
    pub(crate) fn create_empty_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        create_bind_group_layout_cached(device, Some("shadow empty group1"), &[])
    }

    /// Initializes disabled-state GPU resources using a 1×1 dummy `Depth32Float` texture.
    pub(crate) fn new(device: &wgpu::Device, queue: &UploadQueue) -> Self {
        let receiver_layout = Self::create_receiver_bind_group_layout(device);
        let empty_layout = Self::create_empty_bind_group_layout(device);
        let empty_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow empty bind group"),
            layout: &empty_layout,
            entries: &[],
        });
        let caster_layout = pipelines::create_caster_bind_group_layout(device);
        let disabled = cascade::disabled_uniforms();
        let uniform_buffer = queue.create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("shadow uniforms"),
                contents: bytemuck::bytes_of(&disabled),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let zero_caster = ShadowCasterUniforms {
            cascade_vp: [[0.0; 4]; 4],
            shadow_origin_merc: [0.0; 4],
        };
        let c0 = create_caster_pair(device, queue, &caster_layout, "shadow c0", &zero_caster);
        let c1 = create_caster_pair(device, queue, &caster_layout, "shadow c1", &zero_caster);
        let caster_buffers = [c0.0, c1.0];
        let caster_bind_groups = [c0.1, c1.1];
        let sampler = pipelines::create_shadow_sampler(device);
        let (_dummy_texture, _dummy_view) =
            create_depth_texture(device, queue, 1, 1, "shadow dummy");
        let receiver_bind_group = create_receiver_bind_group(
            device,
            &receiver_layout,
            &uniform_buffer,
            &_dummy_view,
            &sampler,
        );
        Self {
            receiver_layout,
            empty_bind_group,
            caster_layout,
            uniform_buffer,
            caster_buffers,
            caster_bind_groups,
            sampler,
            _dummy_texture,
            _dummy_view,
            receiver_bind_group,
            _atlas_texture: None,
            atlas_view: None,
            atlas_height: 0,
            pipelines: None,
            caster_meta_buffer: None,
            caster_meta_capacity: 0,
            last_cache_key: Mutex::new(None),
            last_disabled_sun: Mutex::new(None),
            last_enabled: AtomicBool::new(false),
            executed_last_frame: AtomicBool::new(false),
        }
    }

    pub(crate) fn receiver_bind_group(&self) -> &wgpu::BindGroup {
        &self.receiver_bind_group
    }

    pub(crate) fn empty_bind_group(&self) -> &wgpu::BindGroup {
        &self.empty_bind_group
    }

    pub(crate) fn executed_last_frame(&self) -> bool {
        self.executed_last_frame.load(Ordering::Relaxed)
    }

    pub(crate) fn populate_pass_refs<'w>(world: &'w World, refs: &mut PassFrameRefs<'w>) {
        if let Some(Initialized(shadow)) = world.resources.get::<Eventually<Self>>() {
            refs.set_slot(DomainPassSlot::ShadowResources, Some(shadow));
        }
    }

    pub(crate) fn sync_disabled(&self, queue: &UploadQueue, sun_dir: [f32; 3], ambient_floor: f32) {
        let was_enabled = self.last_enabled.swap(false, Ordering::Relaxed);
        let key = Some((sun_dir, ambient_floor.clamp(0.0, 1.0)));
        let changed = self
            .last_disabled_sun
            .lock()
            .ok()
            .is_none_or(|guard| *guard != key);
        if was_enabled || changed {
            let disabled = cascade::disabled_uniforms_with_sun(sun_dir, ambient_floor);
            queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&disabled));
            if let Ok(mut guard) = self.last_disabled_sun.lock() {
                *guard = key;
            }
            if was_enabled && let Ok(mut guard) = self.last_cache_key.lock() {
                *guard = None;
            }
        }
        self.executed_last_frame.store(false, Ordering::Relaxed);
    }

    pub(crate) fn upload_uniforms(
        &self,
        queue: &UploadQueue,
        uniforms: &ShadowUniforms,
        casters: &[ShadowCasterUniforms; 2],
    ) {
        if let Ok(mut guard) = self.last_disabled_sun.lock() {
            *guard = None;
        }
        let [c0, c1] = casters;
        let [b0, b1] = &self.caster_buffers;
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(uniforms));
        queue.write_buffer(b0, 0, bytemuck::bytes_of(c0));
        queue.write_buffer(b1, 0, bytemuck::bytes_of(c1));
    }

    pub(crate) fn upload_caster_metas(
        &mut self,
        device: &wgpu::Device,
        queue: &UploadQueue,
        metas: &[TileCasterMeta],
    ) {
        if metas.len() > self.caster_meta_capacity {
            let new_cap = metas.len().next_power_of_two().max(64);
            let size = (new_cap * std::mem::size_of::<TileCasterMeta>()) as u64;
            self.caster_meta_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shadow caster tile metas"),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.caster_meta_capacity = new_cap;
        }
        if let Some(buf) = self.caster_meta_buffer.as_ref() {
            queue.write_buffer(buf, 0, bytemuck::cast_slice(metas));
        }
    }

    pub(crate) fn ensure_enabled_resources(
        &mut self,
        device: &wgpu::Device,
        queue: &UploadQueue,
        atlas_height: u32,
        terrain_hook: Option<&TerrainShadowCasterHook>,
    ) -> bool {
        let pipelines = self.pipelines.get_or_insert_with(|| {
            let entries = terrain_hook.map(|hook| (hook.bind_group_layout_entries)());
            ShadowPipelines::new(device, &self.caster_layout, entries.as_deref())
        });
        if pipelines.terrain.is_none()
            && let Some(hook) = terrain_hook
        {
            let entries = (hook.bind_group_layout_entries)();
            pipelines.ensure_terrain_pipeline(device, &self.caster_layout, &entries);
        }
        if self.atlas_height == atlas_height && self.atlas_view.is_some() {
            return false;
        }
        let (tex, view) = create_depth_texture(
            device,
            queue,
            atlas_height.saturating_mul(2),
            atlas_height,
            "shadow atlas",
        );
        self.receiver_bind_group = create_receiver_bind_group(
            device,
            &self.receiver_layout,
            &self.uniform_buffer,
            &view,
            &self.sampler,
        );
        self._atlas_texture = Some(tex);
        self.atlas_view = Some(view);
        self.atlas_height = atlas_height;
        true
    }
}

fn create_caster_pair(
    device: &wgpu::Device,
    queue: &UploadQueue,
    layout: &wgpu::BindGroupLayout,
    label: &'static str,
    data: &ShadowCasterUniforms,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = queue.create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::bytes_of(data),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        },
    );
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });
    (buffer, bg)
}

fn create_receiver_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buffer: &wgpu::Buffer,
    atlas_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("shadow receiver bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn create_depth_texture(
    device: &wgpu::Device,
    queue: &UploadQueue,
    width: u32,
    height: u32,
    label: &'static str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("shadow depth init clear"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    }));
    queue.submit(std::iter::once(encoder.finish()));
    (texture, view)
}
