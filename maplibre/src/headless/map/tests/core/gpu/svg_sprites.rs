//! Offline headless GPU pixel test rendering color and SDF-tinted SVG icons via `SvgSpriteProvider`.

use std::{sync::Arc, time::Duration};

use crate::{
    background::BackgroundPlugin,
    headless::{
        create_headless_renderer_with_loader,
        map::{test_async, HeadlessMap},
    },
    io::{
        resource_loader::SharedLoader,
        source_client::{HttpClient, SourceFetchError},
    },
    map::RenderPlugin,
    plugin::Plugin,
    sdf::{
        svg::{SvgSpriteOptions, SvgSpriteProvider},
        SdfPlugin,
    },
    style::Style,
    vector::{DefaultVectorTransferables, VectorPlugin},
};

const SIZE: u32 = 256;

const GREEN_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">
  <circle cx="16" cy="16" r="13" fill="#00ff00"/>
</svg>"##;

const SDF_CIRCLE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">
  <circle cx="16" cy="16" r="10" fill="black"/>
</svg>"##;

#[derive(Clone, Default)]
struct NoopHttp;

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait::async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait::async_trait)]
impl HttpClient for NoopHttp {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        Err(SourceFetchError::not_found(url))
    }
}

fn test_style() -> Result<Style, String> {
    serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [0.0, 0.0],
        "zoom": 12,
        "sources": {
            "icons": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [
                        {
                            "type": "Feature",
                            "properties": { "name": "color" },
                            "geometry": { "type": "Point", "coordinates": [-0.008, 0.0] }
                        },
                        {
                            "type": "Feature",
                            "properties": { "name": "tinted" },
                            "geometry": { "type": "Point", "coordinates": [0.008, 0.0] }
                        }
                    ]
                }
            }
        },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "#102030" } },
            {
                "id": "color-svg",
                "type": "symbol",
                "source": "icons",
                "filter": ["==", ["get", "name"], "color"],
                "layout": {
                    "icon-image": "svg:color",
                    "icon-allow-overlap": true,
                    "icon-ignore-placement": true
                }
            },
            {
                "id": "sdf-svg",
                "type": "symbol",
                "source": "icons",
                "filter": ["==", ["get", "name"], "tinted"],
                "layout": {
                    "icon-image": "svg:tinted",
                    "icon-allow-overlap": true,
                    "icon-ignore-placement": true
                },
                "paint": {
                    "icon-color": "#ff3300",
                    "icon-halo-color": "#0000ff",
                    "icon-halo-width": 1.0
                }
            }
        ]
    }))
    .map_err(|err| format!("style parse failed: {err}"))
}

fn read_pixels(map: &HeadlessMap) -> Result<Vec<u8>, String> {
    let texture = map
        .head_texture()
        .ok_or_else(|| "missing headless color texture".to_owned())?;
    let size = texture.size();
    let row_bytes = size.width * 4;
    let buffer = map.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("svg sprite pixels"),
        size: u64::from(row_bytes * size.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = map.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: None,
            },
        },
        size,
    );
    map.queue().submit([encoder.finish()]);
    let mapped = Arc::new(std::sync::Mutex::new(None));
    let mapped_cb = Arc::clone(&mapped);
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
        *crate::util::sync::lock_unpoisoned(&mapped_cb) = Some(res.is_ok());
    });
    map.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|err| format!("device poll failed: {err:?}"))?;
    let ok = crate::util::sync::lock_unpoisoned(&mapped).unwrap_or(false);
    if !ok {
        return Err("buffer map_async failed".to_owned());
    }
    let bytes = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|err| format!("mapped readback range failed: {err:?}"))?
        .to_vec();
    buffer.unmap();
    Ok(bytes)
}

fn count_matching(pixels: &[u8], pred: impl Fn(&[u8; 4]) -> bool) -> usize {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| pred(px))
        .count()
}

async fn run_svg_sprite_render_test() -> Result<(), String> {
    let style = test_style()?;
    let (kernel, renderer) = create_headless_renderer_with_loader(
        SIZE,
        SIZE,
        Default::default(),
        SharedLoader::new(NoopHttp),
    )
    .await
    .map_err(|err| format!("headless renderer failed: {err:?}"))?;
    let plugins: Vec<Box<dyn Plugin<crate::headless::environment::HeadlessEnvironment>>> = vec![
        Box::new(RenderPlugin),
        Box::new(BackgroundPlugin),
        Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
        Box::new(SdfPlugin::<DefaultVectorTransferables>::default()),
    ];
    let mut map = HeadlessMap::new(style, renderer, kernel, plugins)
        .map_err(|err| format!("map: {err:?}"))?;
    let provider = Arc::new(SvgSpriteProvider::new());
    provider.insert(
        "color",
        GREEN_SVG,
        SvgSpriteOptions {
            size: Some(32),
            sdf: false,
            stretch: None,
        },
    );
    provider.insert(
        "tinted",
        SDF_CIRCLE_SVG,
        SvgSpriteOptions {
            size: Some(32),
            sdf: true,
            stretch: None,
        },
    );
    let registry = map
        .image_providers()
        .ok_or_else(|| "in-process workers must share ImageProviders".to_owned())?;
    registry.register("svg", provider);

    let mut last_counts = (0usize, 0usize);
    for _ in 0..400 {
        map.frame_input_mut().timestamp += Duration::from_millis(16);
        map.run_frame()
            .map_err(|err| format!("run_frame failed: {err:?}"))?;
        let _ = map.take_ready_resources();
        for _ in 0..8 {
            test_async::yield_once().await;
        }
        let pixels = read_pixels(&map)?;
        let green = count_matching(&pixels, |px| px[1] > 180 && px[0] < 80 && px[2] < 80);
        let tinted = count_matching(&pixels, |px| {
            px[0] > 180 && px[1] > 20 && px[1] < 110 && px[2] < 60
        });
        last_counts = (green, tinted);
        if green > 150 && tinted > 80 {
            return Ok(());
        }
        test_async::yield_to_workers(Duration::from_millis(2)).await;
    }
    Err(format!(
        "SVG icons did not render expected pixels (green={}, tinted={}, stats={:?})",
        last_counts.0,
        last_counts.1,
        registry.stats()
    ))
}

#[test]
fn svg_provider_renders_color_and_sdf_tinted_icons() {
    let result = test_async::run_async(run_svg_sprite_render_test());
    assert!(result.is_ok(), "{result:?}");
}
