//! Zero-copy Android `ANativeWindow` presenter blitting `head_texture()` directly onto a
//! `SurfaceView` swapchain via `wgpu` (`Vulkan` / `GLES`) with zero CPU pixel readback.

use super::MapEngine;
use crate::types::FfiError;

#[cfg(target_os = "android")]
mod impl_android {
    use std::{ffi::c_void, ptr::NonNull};

    use maplibre::headless::map::HeadlessMap;
    use raw_window_handle::{
        AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    use wgpu::CurrentSurfaceTexture;

    use super::FfiError;

    const BLIT_WGSL: &str = r#"
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx << 1u) & 2u);
    let y = f32(idx & 2u);
    out.uv = vec2<f32>(x, y);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return out;
}

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(src_tex, src_samp, in.uv);
}
"#;

    pub(in crate::engine) struct AndroidSurfacePresenter {
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        pipeline: wgpu::RenderPipeline,
        bind_group_layout: wgpu::BindGroupLayout,
        sampler: wgpu::Sampler,
    }

    impl AndroidSurfacePresenter {
        #[expect(
            unsafe_code,
            reason = "Wrapping an Android ANativeWindow pointer into wgpu::Surface requires create_surface_unsafe"
        )]
        pub(super) fn attach(
            map: &HeadlessMap,
            native_window_ptr: u64,
            width: u32,
            height: u32,
        ) -> Result<Self, FfiError> {
            let Some(non_null) = NonNull::new(native_window_ptr as usize as *mut c_void) else {
                return Err(FfiError::Frame("null ANativeWindow pointer".to_owned()));
            };
            let renderer = &map.context().renderer;
            let window_handle = RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(non_null));
            let display_handle = RawDisplayHandle::Android(AndroidDisplayHandle::new());
            // SAFETY: Caller guarantees `native_window_ptr` is a valid retained ANativeWindow
            // that stays alive until `detach_android_surface` is called.
            let surface = unsafe {
                renderer
                    .instance
                    .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                        raw_display_handle: Some(display_handle),
                        raw_window_handle: window_handle,
                    })
            }
            .map_err(|err| FfiError::Frame(err.to_string()))?;

            let caps = surface.get_capabilities(&renderer.adapter);
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| !f.is_srgb())
                .or_else(|| caps.formats.first().copied())
                .unwrap_or(wgpu::TextureFormat::Rgba8Unorm);
            let max_dim = renderer.device.limits().max_texture_dimension_2d.max(1);
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                color_space: wgpu::SurfaceColorSpace::default(),
                width: width.clamp(1, max_dim),
                height: height.clamp(1, max_dim),
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode: caps
                    .alpha_modes
                    .first()
                    .copied()
                    .unwrap_or(wgpu::CompositeAlphaMode::Auto),
                view_formats: Vec::new(),
            };
            surface.configure(&renderer.device, &config);

            let (pipeline, bind_group_layout, sampler) =
                build_blit_pipeline(&renderer.device, format);
            Ok(Self {
                surface,
                config,
                pipeline,
                bind_group_layout,
                sampler,
            })
        }

        /// The next texture to draw on. A surface whose configuration no longer fits is configured
        /// again once; without a texture the frame is skipped.
        fn acquire_frame(&self, device: &wgpu::Device) -> Option<wgpu::SurfaceTexture> {
            let acquired = match self.surface.get_current_texture() {
                CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                    self.surface.configure(device, &self.config);
                    self.surface.get_current_texture()
                }
                acquired => acquired,
            };
            match acquired {
                CurrentSurfaceTexture::Success(frame)
                | CurrentSurfaceTexture::Suboptimal(frame) => Some(frame),
                _ => None,
            }
        }

        pub(super) fn present_head_texture(&mut self, map: &HeadlessMap) -> Result<bool, FfiError> {
            let Some(src) = map.head_texture() else {
                return Ok(false);
            };
            let renderer = &map.context().renderer;
            let Some(frame) = self.acquire_frame(&renderer.device) else {
                return Ok(false);
            };
            let src_view = src.create_view(&wgpu::TextureViewDescriptor::default());
            let dst_view = frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = renderer
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("android-blit-bg"),
                    layout: &self.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&src_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                });
            let mut encoder =
                renderer
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("android-blit-encoder"),
                    });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("android-blit-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &dst_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            renderer.queue.submit(std::iter::once(encoder.finish()));
            renderer.queue.present(frame);
            Ok(true)
        }
    }

    fn build_blit_pipeline(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout, wgpu::Sampler) {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("android-blit-shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("android-blit-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("android-blit-layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("android-blit-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        (pipeline, bgl, sampler)
    }
}

#[cfg(target_os = "android")]
pub(super) type PresenterSlot = Option<impl_android::AndroidSurfacePresenter>;

#[cfg(target_os = "android")]
pub(super) fn new_presenter_cell() -> std::sync::Arc<std::sync::Mutex<PresenterSlot>> {
    std::sync::Arc::new(std::sync::Mutex::new(None))
}

#[cfg(not(target_os = "android"))]
pub(super) type PresenterSlot = ();

#[cfg(not(target_os = "android"))]
pub(super) fn new_presenter_cell() -> std::sync::Arc<std::sync::Mutex<PresenterSlot>> {
    std::sync::Arc::new(std::sync::Mutex::new(()))
}

impl MapEngine {
    /// Attaches an Android `ANativeWindow` pointer for zero-copy GPU swapchain presentation.
    #[cfg(target_os = "android")]
    pub fn attach_android_surface(
        &self,
        native_window_ptr: u64,
        width: u32,
        height: u32,
        pixel_ratio: f64,
    ) -> Result<(), FfiError> {
        use std::sync::atomic::Ordering;

        use maplibre::window::PhysicalSize;

        let Some(size) = PhysicalSize::new(width, height) else {
            return Err(FfiError::InvalidSize { width, height });
        };
        if !pixel_ratio.is_finite() {
            return Err(FfiError::InvalidNumber("pixel_ratio"));
        }
        let ratio = if pixel_ratio > 0.0 { pixel_ratio } else { 1.0 };
        let presenter = std::sync::Arc::clone(&self.android_surface);
        let packed = std::sync::Arc::clone(&self.packed_size);
        self.runtime.handle().call_blocking(move |map| {
            map.set_pixel_ratio(ratio);
            map.resize(size);
            packed.store(super::pack_size(width, height), Ordering::Release);
            let attached = impl_android::AndroidSurfacePresenter::attach(
                map,
                native_window_ptr,
                width,
                height,
            )?;
            let mut slot = presenter
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = Some(attached);
            Ok::<(), FfiError>(())
        })??;
        Ok(())
    }

    /// Returns an error on non-Android targets.
    #[cfg(not(target_os = "android"))]
    pub fn attach_android_surface(
        &self,
        _native_window_ptr: u64,
        _width: u32,
        _height: u32,
        _pixel_ratio: f64,
    ) -> Result<(), FfiError> {
        Err(FfiError::Frame(
            "android surface presentation unavailable on non-android target".to_owned(),
        ))
    }

    /// Detaches any currently attached Android `ANativeWindow` surface before destruction.
    #[cfg(target_os = "android")]
    pub fn detach_android_surface(&self) -> Result<(), FfiError> {
        let presenter = std::sync::Arc::clone(&self.android_surface);
        self.runtime.handle().call_blocking(move |_map| {
            let mut slot = presenter
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = None;
        })?;
        Ok(())
    }

    /// No-op on non-Android targets.
    #[cfg(not(target_os = "android"))]
    pub fn detach_android_surface(&self) -> Result<(), FfiError> {
        Ok(())
    }

    /// Advances one live frame and blits `head_texture()` onto the attached Android swapchain.
    #[cfg(target_os = "android")]
    pub fn render_android_surface_frame(&self, dt_seconds: f64) -> Result<bool, FfiError> {
        if !dt_seconds.is_finite() || dt_seconds < 0.0 {
            return Err(FfiError::InvalidNumber("dt_seconds"));
        }
        let dt = std::time::Duration::from_secs_f64(dt_seconds.min(0.25));
        let presenter = std::sync::Arc::clone(&self.android_surface);
        self.runtime.handle().call_blocking(move |map| {
            map.frame_input_mut().advance(dt);
            map.run_frame()?;
            let mut slot = presenter
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(ref mut surface) = *slot else {
                return Ok(false);
            };
            surface.present_head_texture(map)
        })?
    }

    /// Returns `Ok(false)` on non-Android targets.
    #[cfg(not(target_os = "android"))]
    pub fn render_android_surface_frame(&self, _dt_seconds: f64) -> Result<bool, FfiError> {
        Ok(false)
    }
}
