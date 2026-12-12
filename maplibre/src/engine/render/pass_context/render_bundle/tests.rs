use super::{
    hash_layer_run, is_bundle_eligible_item, BundleRecorder, CachedBundleEntry, RenderBundleCache,
    RenderBundleFrameBaseKey, RenderBundleGenerations, RenderBundleKey, RenderBundleTargetFormat,
};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    render::{
        pass_refs::HandleId,
        render_phase::{
            DrawState, LayerDrawKind, LayerItem, MaskGroup, ProjectionBinding, RenderCommand,
            RenderCommandResult,
        },
        tile_view_pattern::ShapeDrawData,
        tracked_pass::{PassStats, RenderStats, TrackedRenderPass},
    },
    style::StyleLayerId,
    tcs::{tiles::Tile, world::World},
};

struct NoopCmd;
impl RenderCommand<LayerItem> for NoopCmd {
    fn render<'w>(
        _world: &'w World,
        _item: &LayerItem,
        _pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        RenderCommandResult::Success
    }
}

fn sample_base_key(id_a: HandleId, id_b: HandleId, id_c: HandleId) -> RenderBundleFrameBaseKey {
    RenderBundleFrameBaseKey {
        target: RenderBundleTargetFormat {
            color_format: wgpu::TextureFormat::Rgba8Unorm,
            depth_stencil_format: wgpu::TextureFormat::Depth24PlusStencil8,
            sample_count: 1,
        },
        base_vertex: true,
        is_globe_active: false,
        projection_view_bg: id_a,
        projection_flat_bg: id_b,
        tvp_topology_gen: 1,
        tvp_buffer: id_c,
        pool_revision: 10,
        pool_eviction_gen: 2,
        pool_opacity_gen: 3,
        generations: RenderBundleGenerations {
            vector_pipelines: 1,
            line_dashes: 2,
            patterns: 3,
            extrusion_elevation: 4,
        },
    }
}

fn sample_layer_item(index: u32, draw_kind: LayerDrawKind, mask_group: MaskGroup) -> LayerItem {
    LayerItem {
        projection: ProjectionBinding::View,
        draw_function: &DrawState::<LayerItem, NoopCmd>::INSTANCE,
        index,
        generate_borders: false,
        style_layer: StyleLayerId::intern("roads"),
        entry_slot: 0,
        tile: Tile {
            coords: WorldTileCoords {
                x: 1,
                y: 2,
                z: ZoomLevel::new(4),
            },
        },
        source_shape: ShapeDrawData::default(),
        run: None,
        draw_kind,
        mask_group,
    }
}

#[tokio::test]
async fn cache_hits_on_steady_state_and_invalidates_on_any_key_change() {
    let instance = wgpu::Instance::default();
    let Ok(adapter) = instance
        .request_adapter(&wgpu::RequestAdapterOptions::default())
        .await
    else {
        return;
    };
    let Ok((device, _queue)) = adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await
    else {
        return;
    };
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 64,
        usage: wgpu::BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    let id = HandleId::of(&buf);
    let base = sample_base_key(id, id, id);
    let key = RenderBundleKey {
        base,
        run_items_digest: 42,
    };

    let mut cache = RenderBundleCache::new();
    cache.prepare_frame(base);
    assert!(cache.get(&key).is_none());
    assert_eq!(cache.misses(), 1);

    cache.insert(key, CachedBundleEntry::DirectOnly);
    assert_eq!(cache.len(), 1);
    assert!(matches!(
        cache.get(&key),
        Some(CachedBundleEntry::DirectOnly)
    ));
    assert_eq!(cache.hits(), 1);

    // Changing pool revision invalidates cached bundles.
    let mut pool_changed = base;
    pool_changed.pool_revision += 1;
    cache.prepare_frame(pool_changed);
    assert!(cache.is_empty());
    assert!(cache.get(&key).is_none());

    // Changing opacity generation, pipeline generation, sample count, or format invalidates.
    let mut opacity_changed = pool_changed;
    opacity_changed.pool_opacity_gen += 1;
    cache.insert(
        RenderBundleKey {
            base: pool_changed,
            run_items_digest: 42,
        },
        CachedBundleEntry::DirectOnly,
    );
    cache.prepare_frame(opacity_changed);
    assert!(cache.is_empty());

    let mut format_changed = opacity_changed;
    format_changed.target.sample_count = 4;
    cache.insert(
        RenderBundleKey {
            base: opacity_changed,
            run_items_digest: 42,
        },
        CachedBundleEntry::DirectOnly,
    );
    cache.prepare_frame(format_changed);
    assert!(cache.is_empty());

    let mut dash_changed = format_changed;
    dash_changed.generations.line_dashes += 1;
    cache.insert(
        RenderBundleKey {
            base: format_changed,
            run_items_digest: 42,
        },
        CachedBundleEntry::DirectOnly,
    );
    cache.prepare_frame(dash_changed);
    assert!(cache.is_empty());
}

fn create_test_pipeline(
    device: &wgpu::Device,
    target: RenderBundleTargetFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
             @fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }"
                .into(),
        ),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(target.color_format.into())],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: target.depth_stencil_format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_attachment_view(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

#[tokio::test]
async fn bundle_recorder_replays_draw_stats_and_aborts_on_mid_run_stencil_change() {
    let instance = wgpu::Instance::default();
    let Ok(adapter) = instance
        .request_adapter(&wgpu::RequestAdapterOptions::default())
        .await
    else {
        return;
    };
    let Ok((device, _queue)) = adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await
    else {
        return;
    };

    let target = RenderBundleTargetFormat {
        color_format: wgpu::TextureFormat::Rgba8Unorm,
        depth_stencil_format: wgpu::TextureFormat::Depth24PlusStencil8,
        sample_count: 1,
    };
    let pipeline = create_test_pipeline(&device, target);

    // Mid-run stencil reference change must abort bundle creation cleanly.
    let mut aborted_pass = TrackedRenderPass::new_bundle(BundleRecorder::new(&device, target));
    aborted_pass.set_pipeline(&pipeline);
    aborted_pass.set_stencil_reference(1);
    aborted_pass.draw(0..3, 0..1);
    aborted_pass.set_stencil_reference(2);
    aborted_pass.draw(0..3, 0..1);
    assert!(aborted_pass.finish_bundle().is_none());

    // Constant stencil reference succeeds and preserves exact draw-call stats on replay.
    let mut recorded_pass = TrackedRenderPass::new_bundle(BundleRecorder::new(&device, target));
    recorded_pass.set_pipeline(&pipeline);
    recorded_pass.draw(0..3, 0..1);
    recorded_pass.draw(0..3, 0..1);
    let finished = recorded_pass.finish_bundle();
    assert!(finished.is_some());
    let Some((stencil_ref, bundle, recorded_stats)) = finished else {
        return;
    };
    assert_eq!(stencil_ref, None);
    assert_eq!(recorded_stats.draws, 2);

    let color_view = create_attachment_view(&device, target.color_format);
    let depth_view = create_attachment_view(&device, target.depth_stencil_format);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let mut world = World::default();
    world.resources.insert(RenderStats::default());
    {
        let raw_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0),
                    store: wgpu::StoreOp::Discard,
                }),
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut tracked = TrackedRenderPass::new(raw_pass);
        tracked.execute_bundle(stencil_ref, &bundle, recorded_stats);
        assert_eq!(tracked.stats().draws, 2);
        tracked.finish(&world);
    }
    let stats = world
        .resources
        .get::<RenderStats>()
        .map(RenderStats::take)
        .unwrap_or(PassStats::default());
    assert_eq!(stats.draws, 2);
}

#[test]
fn eligibility_and_run_digest_distinguish_layer_items() {
    let fill = sample_layer_item(1, LayerDrawKind::VectorFill, MaskGroup::Unmasked);
    let line = sample_layer_item(2, LayerDrawKind::VectorLine, MaskGroup::Unmasked);
    let masked_fill = sample_layer_item(1, LayerDrawKind::VectorFill, MaskGroup::Vector);
    let other = sample_layer_item(0, LayerDrawKind::Other, MaskGroup::Unmasked);

    assert!(is_bundle_eligible_item(&fill));
    assert!(is_bundle_eligible_item(&line));
    assert!(!is_bundle_eligible_item(&masked_fill));
    assert!(!is_bundle_eligible_item(&other));

    let d1 = hash_layer_run(&[fill, line]);
    let mut modified = sample_layer_item(2, LayerDrawKind::VectorLine, MaskGroup::Unmasked);
    modified.entry_slot = 7;
    let d2 = hash_layer_run(&[
        sample_layer_item(1, LayerDrawKind::VectorFill, MaskGroup::Unmasked),
        modified,
    ]);
    assert_ne!(d1, d2);
}
