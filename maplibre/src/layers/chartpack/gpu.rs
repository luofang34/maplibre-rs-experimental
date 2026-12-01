//! GPU resources of the chart layer: one pipeline, a frame uniform, a premultiplied palette per
//! chart, and per-tile palette-index textures, meshes and anchors.

use bytemuck_derive::{Pod, Zeroable};
use cgmath::{Matrix4, Vector4};
use maplibre_chartpack::{codec::lookup_table, format::PackMetadata};

use super::mesh::{indices, TileMesh, Vertex};
use crate::{custom_layer::CustomLayerContext, render::upload_queue::UploadQueue};

/// View-wide values for one frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct FrameUniform {
    pub(super) mercator: [[f32; 4]; 4],
    pub(super) globe: [[f32; 4]; 4],
    pub(super) plane: [f32; 4],
    pub(super) params: [f32; 4],
}

/// Per-tile anchors, recomputed each frame in `f64`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct TileUniform {
    mercator_anchor: [f32; 4],
    globe_anchor: [f32; 4],
    plane_anchor: [f32; 4],
}

/// Pipeline and shared buffers, rebuilt when the target format or sample count changes.
pub(super) struct Gpu {
    pipeline: wgpu::RenderPipeline,
    tile_layout: wgpu::BindGroupLayout,
    frame_buffer: wgpu::Buffer,
    frame_group: wgpu::BindGroup,
    /// Premultiplied palette of each chart, 256 `vec4<f32>` entries.
    palettes: Vec<wgpu::Buffer>,
    index_buffer: wgpu::Buffer,
    index_count: u32,
}

/// A stored tile resident on the GPU.
pub(super) struct GpuTile {
    _texture: wgpu::Texture,
    group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    vertices: wgpu::Buffer,
    sphere_centre: [f64; 3],
    mercator_centre: [f64; 2],
    pub(super) last_used: u64,
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn layouts(device: &wgpu::Device) -> (wgpu::BindGroupLayout, wgpu::BindGroupLayout) {
    let both = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
    let frame = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("chartpack frame"),
        entries: &[uniform_entry(0, both)],
    });
    let tile = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("chartpack tile"),
        entries: &[
            uniform_entry(0, wgpu::ShaderStages::VERTEX),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            uniform_entry(2, wgpu::ShaderStages::FRAGMENT),
        ],
    });
    (frame, tile)
}

fn pipeline(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 2],
    color_format: wgpu::TextureFormat,
    depth: wgpu::DepthStencilState,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("chartpack"),
        bind_group_layouts: &[Some(layouts[0]), Some(layouts[1])],
        immediate_size: 0,
    });
    let module = crate::render::resource::create_shader_module_from_wgsl(
        device,
        Some("chartpack"),
        include_str!(concat!(
            env!("OUT_DIR"),
            "/wgsl/layers/chartpack/chart.wgsl"
        )),
    );
    let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x2];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("chartpack"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: color_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(depth),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}

impl Gpu {
    /// Builds the pipeline for the pass described by `ctx` and uploads the palettes of `meta`.
    pub(super) fn new(ctx: &CustomLayerContext<'_>, meta: &PackMetadata) -> Self {
        let device = ctx.device;
        let (frame_layout, tile_layout) = layouts(device);
        let pipeline = pipeline(
            device,
            [&frame_layout, &tile_layout],
            ctx.color_format,
            ctx.painter_depth_stencil_state(),
            ctx.sample_count,
        );
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("chartpack frame"),
            size: std::mem::size_of::<FrameUniform>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("chartpack frame"),
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buffer.as_entire_binding(),
            }],
        });
        let palettes = meta
            .charts
            .iter()
            .map(|chart| {
                let lut = lookup_table(&chart.palette, chart.transparent_index);
                let colours: Vec<[f32; 4]> = lut
                    .iter()
                    .map(|[r, g, b, a]| {
                        let alpha = f32::from(*a) / 255.0;
                        [
                            f32::from(*r) / 255.0 * alpha,
                            f32::from(*g) / 255.0 * alpha,
                            f32::from(*b) / 255.0 * alpha,
                            alpha,
                        ]
                    })
                    .collect();
                ctx.queue.create_buffer_init(
                    device,
                    &wgpu::util::BufferInitDescriptor {
                        label: Some("chartpack palette"),
                        contents: bytemuck::cast_slice(&colours),
                        usage: wgpu::BufferUsages::UNIFORM,
                    },
                )
            })
            .collect();
        let index_data = indices();
        let index_buffer = ctx.queue.create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("chartpack indices"),
                contents: bytemuck::cast_slice(&index_data),
                usage: wgpu::BufferUsages::INDEX,
            },
        );
        Self {
            pipeline,
            tile_layout,
            frame_buffer,
            frame_group,
            palettes,
            index_buffer,
            index_count: u32::try_from(index_data.len()).unwrap_or(0),
        }
    }

    /// Uploads a decoded tile's palette indices and its mesh; `None` if the chart is unknown.
    pub(super) fn upload(
        &self,
        device: &wgpu::Device,
        queue: &UploadQueue,
        (chart, side): (usize, u32),
        indices: &[u8],
        mesh: TileMesh,
    ) -> Option<GpuTile> {
        let palette = self.palettes.get(chart)?;
        let size = wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("chartpack tile"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            indices,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side),
                rows_per_image: Some(side),
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("chartpack tile"),
            size: std::mem::size_of::<TileUniform>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("chartpack tile"),
            layout: &self.tile_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: palette.as_entire_binding(),
                },
            ],
        });
        let vertices = queue.create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("chartpack mesh"),
                contents: bytemuck::cast_slice(&mesh.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            },
        );
        Some(GpuTile {
            _texture: texture,
            group,
            uniform,
            vertices,
            sphere_centre: mesh.sphere_centre,
            mercator_centre: mesh.mercator_centre,
            last_used: 0,
        })
    }

    /// Writes the frame uniform and every drawn tile's anchors.
    pub(super) fn write_frame<'a>(
        &self,
        queue: &UploadQueue,
        ctx: &CustomLayerContext<'_>,
        opacity: f32,
        tiles: impl Iterator<Item = &'a GpuTile>,
    ) {
        let world_size = 512.0 * ctx.zoom.exp2();
        let view_proj = Matrix4::from(ctx.view_proj);
        let mercator = view_proj * Matrix4::from_nonuniform_scale(world_size, world_size, 1.0);
        let globe = Matrix4::from(ctx.projection.main_matrix.map(|c| c.map(f64::from)));
        let plane = ctx.projection.clipping_plane.map(f64::from);
        let frame = FrameUniform {
            mercator: to_f32(mercator),
            globe: to_f32(globe),
            plane: ctx.projection.clipping_plane,
            params: [ctx.projection.transition, opacity, 0.0, 0.0],
        };
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));
        for tile in tiles {
            let [mx, my] = tile.mercator_centre;
            let [sx, sy, sz] = tile.sphere_centre;
            let anchors = TileUniform {
                mercator_anchor: vec_f32(
                    view_proj * Vector4::new(mx * world_size, my * world_size, 0.0, 1.0),
                ),
                globe_anchor: vec_f32(globe * Vector4::new(sx, sy, sz, 1.0)),
                plane_anchor: [
                    (plane[0] * sx + plane[1] * sy + plane[2] * sz + plane[3]) as f32,
                    0.0,
                    0.0,
                    0.0,
                ],
            };
            queue.write_buffer(&tile.uniform, 0, bytemuck::bytes_of(&anchors));
        }
    }

    /// Records the draws of `tiles` in order.
    pub(super) fn draw<'pass>(
        &'pass self,
        pass: &mut wgpu::RenderPass<'pass>,
        tiles: impl Iterator<Item = &'pass GpuTile>,
    ) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.frame_group, &[]);
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
        for tile in tiles {
            pass.set_bind_group(1, &tile.group, &[]);
            pass.set_vertex_buffer(0, tile.vertices.slice(..));
            pass.draw_indexed(0..self.index_count, 0, 0..1);
        }
    }
}

fn to_f32(m: Matrix4<f64>) -> [[f32; 4]; 4] {
    let cols: [[f64; 4]; 4] = m.into();
    cols.map(|c| c.map(|v| v as f32))
}

fn vec_f32(v: Vector4<f64>) -> [f32; 4] {
    [v.x as f32, v.y as f32, v.z as f32, v.w as f32]
}
