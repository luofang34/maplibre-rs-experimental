//! Headless GPU verification of shared paged symbol atlas deduplication, eviction, format
//! separation, and dynamic uniform pool growth.
#![cfg_attr(test, allow(clippy::expect_used))]

use std::{rc::Rc, sync::Arc};

use crate::{
    context::MapContext,
    coords::{WorldCoords, WorldTileCoords, Zoom},
    map::RenderPlugin,
    plugin::Plugin,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        memory_budget::FrameUploads,
        resource::OverAlignedVertexBuffer,
        shaders::GpuSymbolQuad,
        view_state::ViewState,
    },
    schedule::{Schedule, Stage},
    sdf::{
        assets::{AtlasBuilder, SymbolAtlas},
        textures::{SymbolTextures, TextureContext},
        upload_system::{replacements, upload_symbol_layer, SymbolStyleIndex},
        SdfPlugin, SymbolBufferPool, SymbolLayerData, SymbolLayersDataComponent, SymbolPipeline,
    },
    style::Style,
    tcs::world::World,
    vector::{DefaultVectorTransferables, VectorPlugin},
};

async fn create_context(style: Style) -> MapContext {
    let (kernel, mut renderer) = crate::headless::create_headless_renderer(16, 16, None)
        .await
        .expect("renderer");
    let mut world = World::default();
    let mut schedule = Schedule::default();
    let plugins: Vec<Box<dyn Plugin<crate::headless::environment::HeadlessEnvironment>>> = vec![
        Box::new(RenderPlugin),
        Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
        Box::new(SdfPlugin::<DefaultVectorTransferables>::default()),
    ];
    let kernel = Rc::new(kernel);
    for plugin in plugins {
        plugin
            .build(&mut schedule, kernel.clone(), &mut world, &mut renderer)
            .expect("plugin");
    }
    let mut context = MapContext {
        renderer,
        world,
        style,
        view_state: ViewState::new(
            crate::window::PhysicalSize::new(16, 16).expect("size"),
            WorldCoords::from((256.0, 256.0)),
            Zoom::new(2.0),
            cgmath::Deg(0.0),
            cgmath::Rad(0.0),
        ),
    };
    schedule.run(&mut context).expect("prepare resources");
    context
}

fn tile_rgba_atlas(shared_count: u8, unique_seed: u8) -> (Arc<SymbolAtlas>, [u32; 4]) {
    let mut builder = AtlasBuilder::new();
    let mut first_rect = [0; 4];
    for idx in 0..shared_count {
        let mut pixels = vec![0_u8; 16 * 16 * 4];
        for (px_i, chunk) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *chunk = [idx, (px_i as u8).wrapping_add(idx), 0x80, 0xff];
        }
        let rect = builder.pack(16, 16, &pixels).expect("shared pack");
        if idx == 0 {
            first_rect = rect;
        }
    }
    for u in 0..2_u8 {
        let mut pixels = vec![0_u8; 16 * 16 * 4];
        for (px_i, chunk) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *chunk = [unique_seed, u.wrapping_mul(37), px_i as u8, 0xff];
        }
        let _ = builder.pack(16, 16, &pixels).expect("unique pack");
    }
    (builder.finish(), first_rect)
}

fn make_layer(
    coords: WorldTileCoords,
    style_layer_id: &str,
    atlas: Arc<SymbolAtlas>,
    rect: [u32; 4],
) -> SymbolLayerData {
    let quad = GpuSymbolQuad::from_corners(
        [2048, 2048],
        [[0, 0], [32, 0], [32, 32], [0, 32]],
        [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]],
        1,
        0.0,
        0.0,
    );
    SymbolLayerData {
        coords,
        source_layer: "places".into(),
        style_layer_id: style_layer_id.into(),
        atlas: Some(atlas),
        buffer: OverAlignedVertexBuffer::from_symbol_quads(vec![quad]),
        features: Vec::new(),
    }
}

fn upload_tiles(context: &mut MapContext, coords: &[WorldTileCoords]) {
    let Some((Initialized(pool), textures, Initialized(pipeline))) =
        context.world.resources.query_mut::<(
            &mut Eventually<SymbolBufferPool>,
            &mut SymbolTextures,
            &Eventually<SymbolPipeline>,
        )>()
    else {
        panic!("missing GPU resources");
    };
    let mut symbol_style = SymbolStyleIndex::default();
    symbol_style.sync(&context.style);
    for chunk in coords.chunks(4) {
        upload_symbol_layer(
            pool,
            textures,
            &TextureContext {
                device: &context.renderer.device,
                queue: &context.renderer.queue,
                atlas_layout: pipeline.atlas_layout(),
            },
            &mut context.world.tiles,
            (&context.style, &symbol_style, chunk, 2.0),
            &mut FrameUploads::default(),
        );
    }
}

#[tokio::test]
async fn shared_symbol_atlas_deduplicates_16_tiles_onto_one_page_and_releases_on_eviction() {
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {},
        "layers": [{
            "id": "label",
            "type": "symbol",
            "source-layer": "places",
            "layout": {"text-field": "X"}
        }]
    }))
    .expect("style");
    let mut context = create_context(style).await;
    let mut all_coords = Vec::new();
    let mut unshared_atlas_bytes = 0usize;
    for y in 0..4_u32 {
        for x in 0..4_u32 {
            let coords = WorldTileCoords::from((x as i32, y as i32, 2_u8.into()));
            let (atlas, rect) = tile_rgba_atlas(24, (y * 4 + x + 1) as u8);
            unshared_atlas_bytes +=
                (atlas.size[0] as usize) * (atlas.size[1] as usize) * atlas.bytes_per_pixel();
            context
                .world
                .tiles
                .spawn_mut(coords)
                .expect("tile")
                .insert(SymbolLayersDataComponent::default());
            replacements::accept_symbols(
                &mut context.world,
                make_layer(coords, "label", atlas, rect),
            );
            all_coords.push(coords);
        }
    }

    upload_tiles(&mut context, &all_coords);
    let textures = context
        .world
        .resources
        .get::<SymbolTextures>()
        .expect("textures");
    let first_offset = textures
        .binding(all_coords[0], "label")
        .expect("first binding")
        .uniform_offset;
    for &coords in &all_coords {
        let b = textures.binding(coords, "label").expect("binding");
        assert_eq!(
            b.uniform_offset, first_offset,
            "all tiles share one layer uniform slot"
        );
    }
    println!(
        "shared_atlas_16_tiles: unshared_bytes={unshared_atlas_bytes} shared_page_bytes={} pages={} bind_groups={} leases={} live_bins={}",
        textures.gpu_texture_bytes(),
        textures.page_count(),
        textures.bind_group_count(),
        textures.atlas_count(),
        textures.live_bin_count(),
    );
    assert_eq!(textures.atlas_count(), 16);
    assert_eq!(textures.page_count(), 1);
    assert_eq!(textures.bind_group_count(), 1);
    assert_eq!(textures.live_bin_count(), 56);

    for &coords in &all_coords[..8] {
        context.world.tiles.remove(coords);
    }
    let style_clone = context.style.clone();
    let Some(textures) = context.world.resources.get_mut::<SymbolTextures>() else {
        panic!("missing textures");
    };
    textures.retain(&context.world.tiles, &style_clone);
    assert_eq!(textures.atlas_count(), 8);
    assert_eq!(textures.page_count(), 1);
    assert_eq!(textures.live_bin_count(), 40);

    for &coords in &all_coords[8..] {
        context.world.tiles.remove(coords);
    }
    let Some(textures) = context.world.resources.get_mut::<SymbolTextures>() else {
        panic!("missing textures");
    };
    textures.retain(&context.world.tiles, &style_clone);
    assert_eq!(textures.atlas_count(), 0);
    assert_eq!(textures.live_bin_count(), 0);
    assert_eq!(textures.page_count(), 0);
    assert_eq!(textures.gpu_texture_bytes(), 0);
}

#[tokio::test]
async fn shared_symbol_atlas_separates_r8_and_rgba_pages_and_grows_uniform_pool() {
    let layer_count = 36usize;
    let layers: Vec<serde_json::Value> = (0..layer_count)
        .map(|i| {
            serde_json::json!({
                "id": format!("sym-{i}"),
                "type": "symbol",
                "source-layer": "places",
                "layout": {"text-field": "X"},
                "paint": {"text-opacity": (i as f32 + 1.0) / (layer_count as f32)}
            })
        })
        .collect();
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {},
        "layers": layers
    }))
    .expect("style");
    let mut context = create_context(style).await;
    let c0 = WorldTileCoords::from((0, 0, 2_u8.into()));
    let c1 = WorldTileCoords::from((1, 0, 2_u8.into()));
    context
        .world
        .tiles
        .spawn_mut(c0)
        .expect("tile 0")
        .insert(SymbolLayersDataComponent::default());
    context
        .world
        .tiles
        .spawn_mut(c1)
        .expect("tile 1")
        .insert(SymbolLayersDataComponent::default());

    let mut r8_builder = AtlasBuilder::new();
    r8_builder
        .glyph_range(
            "Open Sans Regular",
            include_bytes!("../../../../../../../../data/0-255.pbf"),
        )
        .expect("bundled glyphs");
    let r8_atlas = r8_builder.finish();
    assert!(r8_atlas.alpha_only);
    let (rgba_atlas, rgba_rect) = tile_rgba_atlas(2, 9);
    assert!(!rgba_atlas.alpha_only);

    for i in 0..layer_count {
        let id = format!("sym-{i}");
        let (coords, atlas, rect) = if i % 2 == 0 {
            (c0, r8_atlas.clone(), [1, 1, 8, 8])
        } else {
            (c1, rgba_atlas.clone(), rgba_rect)
        };
        replacements::accept_symbols(&mut context.world, make_layer(coords, &id, atlas, rect));
    }

    upload_tiles(&mut context, &[c0, c1]);
    let textures = context
        .world
        .resources
        .get::<SymbolTextures>()
        .expect("textures");
    assert_eq!(textures.page_count(), 2);
    assert_eq!(textures.bind_group_count(), 2);
    for i in 0..layer_count {
        let id = format!("sym-{i}");
        let coords = if i % 2 == 0 { c0 } else { c1 };
        assert!(textures.binding(coords, &id).is_some(), "missing {id}");
    }
    let _poll = context
        .renderer
        .device
        .poll(wgpu::PollType::wait_indefinitely());
}

fn tile_street_map_atlas(unique_seed: u8) -> (Arc<SymbolAtlas>, [u32; 4]) {
    let mut builder = AtlasBuilder::new();
    builder
        .glyph_range(
            "Open Sans Regular",
            include_bytes!("../../../../../../../../data/0-255.pbf"),
        )
        .expect("bundled glyphs");
    let mut first_rect = [0; 4];
    for idx in 0..2_u8 {
        let mut pixels = vec![0_u8; 32 * 32 * 4];
        for (px_i, chunk) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *chunk = [idx.wrapping_mul(91), (px_i % 255) as u8, 0xc0, 0xff];
        }
        let rect = builder.pack(32, 32, &pixels).expect("shared icon");
        if idx == 0 {
            first_rect = rect;
        }
    }
    for u in 0..2_u8 {
        let mut pixels = vec![0_u8; 16 * 16 * 4];
        for (px_i, chunk) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *chunk = [unique_seed, u.wrapping_mul(43), px_i as u8, 0xff];
        }
        let _ = builder.pack(16, 16, &pixels).expect("unique icon");
    }
    (builder.finish(), first_rect)
}

#[tokio::test]
async fn shared_symbol_atlas_16_street_map_tiles_reduce_vram() {
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {},
        "layers": [{
            "id": "label",
            "type": "symbol",
            "source-layer": "places",
            "layout": {"text-field": "X"}
        }]
    }))
    .expect("style");
    let mut context = create_context(style).await;
    let mut all_coords = Vec::new();
    let mut unshared_atlas_bytes = 0usize;
    for y in 0..4_u32 {
        for x in 0..4_u32 {
            let coords = WorldTileCoords::from((x as i32, y as i32, 2_u8.into()));
            let (atlas, rect) = tile_street_map_atlas((y * 4 + x + 1) as u8);
            unshared_atlas_bytes +=
                (atlas.size[0] as usize) * (atlas.size[1] as usize) * atlas.bytes_per_pixel();
            context
                .world
                .tiles
                .spawn_mut(coords)
                .expect("tile")
                .insert(SymbolLayersDataComponent::default());
            replacements::accept_symbols(
                &mut context.world,
                make_layer(coords, "label", atlas, rect),
            );
            all_coords.push(coords);
        }
    }
    let _ = context.renderer.queue.take_written_bytes();
    upload_tiles(&mut context, &all_coords);
    let written_bytes = context.renderer.queue.take_written_bytes();
    let textures = context
        .world
        .resources
        .get::<SymbolTextures>()
        .expect("textures");
    println!(
        "shared_atlas_16_street_map: unshared_bytes={unshared_atlas_bytes} shared_page_bytes={} queue_written_bytes={written_bytes} pages={} bind_groups={} leases={} live_bins={}",
        textures.gpu_texture_bytes(),
        textures.page_count(),
        textures.bind_group_count(),
        textures.atlas_count(),
        textures.live_bin_count(),
    );
    assert_eq!(textures.page_count(), 1);
    assert_eq!(textures.bind_group_count(), 1);
    assert_eq!(textures.atlas_count(), 16);
    assert!(
        textures.gpu_texture_bytes() < unshared_atlas_bytes,
        "expected shared page VRAM ({}) < unshared sum ({unshared_atlas_bytes})",
        textures.gpu_texture_bytes()
    );
}
