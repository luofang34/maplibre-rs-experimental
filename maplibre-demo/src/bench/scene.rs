//! Driver of the shared native comparison: draws a scene file with the settings an application
//! gets by default, and prints one JSON report.

use std::{
    error::Error,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use maplibre::{
    headless::map::{
        readback::{FrameReadback, PixelLayout},
        HeadlessMap,
    },
    platform::{RUNTIME_BLOCKING_THREADS, RUNTIME_WORKER_THREADS},
};
use serde_json::{json, Value};

mod file;
mod player;
mod stamp;
#[cfg(test)]
mod tests;
mod warnings;

use file::{empty_directory, LoadedScene, Scene};
use player::{check_camera, milliseconds, Lap, Player};
pub use warnings::EngineWarnings;

use super::process;
use crate::snapshot::write_png;

/// The version of the contract's measuring sequence that this driver follows.
const TIMING_DEFINITION: u32 = 1;

/// The exit code for a scene the engine cannot draw.
const UNSUPPORTED: u8 = 3;

pub struct SceneOptions {
    pub scene: PathBuf,
    pub fixtures: PathBuf,
    pub image_dir: PathBuf,
    pub warnings: EngineWarnings,
}

/// Draws and measures a scene, and prints the report as the only thing on standard output.
pub fn run(options: &SceneOptions) -> Result<ExitCode, Box<dyn Error>> {
    let loaded = LoadedScene::load(&options.scene)?;
    let engine = stamp::engine()?;
    let missing = missing(&loaded.scene);
    if !missing.is_empty() {
        println!("{}", unsupported_report(&loaded, &engine, &missing));
        return Ok(ExitCode::from(UNSUPPORTED));
    }
    let build = stamp::build()?;
    let image_dir = empty_directory(&options.image_dir)?;
    let style = loaded.style_json(&options.fixtures)?;
    let measured = maplibre::platform::run_multithreaded(async {
        measure(&loaded.scene, &style, &image_dir).await
    })??;
    if let Some(warning) = options.warnings.first() {
        return Err(format!("the engine did not draw everything: {warning}").into());
    }
    println!("{}", measured_report(&loaded, &engine, &build, &measured));
    Ok(ExitCode::SUCCESS)
}

/// The entries of `requires` the engine cannot draw, and the settings it does not have.
fn missing(scene: &Scene) -> Vec<String> {
    let mut missing: Vec<String> = scene
        .requires
        .iter()
        .filter(|feature| !draws(feature))
        .cloned()
        .collect();
    // WebGPU adapters promise one and four samples; others depend on the adapter.
    if !matches!(scene.msaa, 1 | 4) {
        missing.push("msaa".to_owned());
    }
    missing
}

fn draws(feature: &str) -> bool {
    match feature.split_once(':') {
        Some(("layer", kind)) => matches!(
            kind,
            "background"
                | "fill"
                | "line"
                | "symbol"
                | "circle"
                | "heatmap"
                | "fill-extrusion"
                | "raster"
                | "hillshade"
                | "color-relief"
        ),
        Some(("source", kind)) => matches!(kind, "vector" | "raster" | "raster-dem" | "geojson"),
        Some(("projection", kind)) => matches!(kind, "mercator" | "globe"),
        _ => feature == "terrain",
    }
}

/// What the contract asks to be measured, and the pictures that prove it was drawn.
struct Measured {
    gpu: Value,
    laps: Vec<Lap>,
    peak_memory_bytes: Option<u64>,
    images: Vec<Value>,
}

/// The contract's measuring sequence, from creating the map to the last picture.
async fn measure(scene: &Scene, style: &str, image_dir: &Path) -> Result<Measured, Box<dyn Error>> {
    let first = *scene.frames.first().ok_or("the scene has no frames")?;
    let mut player = Player::open(scene, style).await?;
    let gpu = gpu(player.map());
    let in_place = |map: &HeadlessMap, frame: usize| match scene.frames.get(frame) {
        Some(pose) => check_camera(map, *pose),
        None => Ok(()),
    };
    player.settle(first)?;
    for _ in 0..scene.warmup_laps {
        player.lap(scene, in_place)?;
    }
    player.settle(first)?;

    let mut laps = Vec::with_capacity(scene.measured_laps as usize);
    for _ in 0..scene.measured_laps {
        laps.push(player.lap(scene, |_, _| Ok(()))?);
    }
    let peak_memory_bytes = process::peak_memory_bytes();

    let mut album = Album::new(scene, image_dir, player.map());
    player.lap(scene, |map, frame| {
        in_place(map, frame)?;
        if scene.save_frames.contains(&frame) {
            album.save(map, frame, "path")?;
        }
        Ok(())
    })?;
    for &frame in &scene.save_frames {
        if let Some(pose) = scene.frames.get(frame) {
            player.settle(*pose)?;
            album.save(player.map(), frame, "settled")?;
        }
    }
    Ok(Measured {
        gpu,
        laps,
        peak_memory_bytes,
        images: album.images,
    })
}

/// What the device says about itself.
fn gpu(map: &HeadlessMap) -> Value {
    let info = map.device().adapter_info();
    let device_type = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => "discrete",
        wgpu::DeviceType::IntegratedGpu => "integrated",
        wgpu::DeviceType::VirtualGpu => "virtual",
        wgpu::DeviceType::Cpu => "software",
        wgpu::DeviceType::Other => "other",
    };
    json!({
        "adapter": info.name,
        "device_type": device_type,
        "driver": format!("{} {}", info.driver, info.driver_info).trim(),
        "graphics_api": info.backend.to_str(),
    })
}

/// Saves pictures of the map and lists them for the report.
struct Album<'a> {
    scene: &'a Scene,
    directory: &'a Path,
    readback: FrameReadback,
    pixels: Vec<u8>,
    images: Vec<Value>,
}

impl<'a> Album<'a> {
    fn new(scene: &'a Scene, directory: &'a Path, map: &HeadlessMap) -> Self {
        let (width, height) = scene.physical_size();
        let readback = FrameReadback::new(map, width, height);
        let pixels = vec![0; readback.frame_len(PixelLayout::Rgba8)];
        Self {
            scene,
            directory,
            readback,
            pixels,
            images: Vec::new(),
        }
    }

    fn save(&mut self, map: &HeadlessMap, frame: usize, kind: &str) -> Result<(), Box<dyn Error>> {
        let texture = map.head_texture().ok_or("the map has no target")?;
        self.readback
            .read_into_blocking(map, texture, PixelLayout::Rgba8, &mut self.pixels)?;
        straighten_alpha(&mut self.pixels);
        let file = format!("{}-{frame:04}-{kind}.png", self.scene.name);
        let (width, height) = self.scene.physical_size();
        write_png(&self.directory.join(&file), width, height, &self.pixels)?;
        self.images
            .push(json!({ "frame": frame, "kind": kind, "file": file }));
        Ok(())
    }
}

/// The map draws colors multiplied by their alpha; PNG files hold them as they are.
fn straighten_alpha(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        if let [red, green, blue, alpha @ 1..=254] = pixel {
            let alpha = u16::from(*alpha);
            for color in [red, green, blue] {
                let straight = (u16::from(*color) * 255 + alpha / 2) / alpha;
                *color = u8::try_from(straight).unwrap_or(u8::MAX);
            }
        }
    }
}

fn scene_entry(loaded: &LoadedScene) -> Value {
    json!({ "name": loaded.scene.name, "sha256": loaded.sha256 })
}

fn unsupported_report(loaded: &LoadedScene, engine: &Value, missing: &[String]) -> Value {
    json!({
        "status": "unsupported",
        "timing_definition": TIMING_DEFINITION,
        "scene": scene_entry(loaded),
        "engine": engine,
        "missing": missing,
    })
}

/// `incomplete_frames` stays unknown: the map counts the tiles it waits for, but not whether
/// they belong to the view or are fetched ahead of it.
fn measured_report(
    loaded: &LoadedScene,
    engine: &Value,
    build: &Value,
    measured: &Measured,
) -> Value {
    let laps: Vec<Value> = measured
        .laps
        .iter()
        .map(|lap| {
            json!({
                "frame_ms": lap.frame_ms,
                "drain_ms": lap.drain_ms,
                "wall_ms": lap.wall_ms,
            })
        })
        .collect();
    let process_cpu: Duration = measured.laps.iter().map(|lap| lap.process_cpu).sum();
    let draw_calls: u64 = measured.laps.iter().map(|lap| lap.draw_calls).sum();
    json!({
        "status": "measured",
        "timing_definition": TIMING_DEFINITION,
        "scene": scene_entry(loaded),
        "engine": engine,
        "build": build,
        "gpu": measured.gpu,
        "worker_threads": RUNTIME_WORKER_THREADS + RUNTIME_BLOCKING_THREADS,
        "other_settings": [],
        "laps": laps,
        "process_cpu_ms": milliseconds(process_cpu),
        "peak_memory_bytes": measured.peak_memory_bytes,
        "draw_calls": draw_calls,
        "incomplete_frames": null,
        "images": measured.images,
    })
}
