//! Draws the frames of a scene and times them in the order the shared contract gives.

use std::{
    error::Error,
    sync::Arc,
    time::{Duration, Instant},
};

use cgmath::{Angle, Deg};
use maplibre::{
    coords::LatLon,
    headless::{
        create_headless_renderer_with_loader,
        environment::SuppliedTileClient,
        map::{resolve_tile_json_sources, HeadlessMap},
    },
    io::{
        apc::AsyncProcedureCall,
        resource_loader::SharedLoader,
        source_client::{HttpSourceClient, SourceClient},
    },
    render::{
        settings::{Msaa, RendererSettings},
        view_state::CameraOptions,
    },
    style::{source::Source, Style},
};
use tokio::{runtime::RuntimeMetrics, sync::Notify};

use super::file::{Pose, Scene};
use crate::{
    bench::process,
    headless_setup::{headless_plugins, style_has_raster, style_has_vector},
    style_loader::number_layers,
};

/// Settling or waiting for background work longer than this is a failure.
const PATIENCE: Duration = Duration::from_secs(60);

/// Above the steepest pose a scene may hold, so that none is clamped.
const MAX_PITCH: Deg<f64> = Deg(85.0);

/// How long to watch for the end of a task after it reported its last result.
const TASK_TAIL: Duration = Duration::from_micros(100);

/// What one lap took, with one number for each frame in the lists.
pub struct Lap {
    pub frame_ms: Vec<f64>,
    pub drain_ms: Vec<f64>,
    pub wall_ms: f64,
    pub process_cpu: Duration,
    pub draw_calls: u64,
}

/// A map that draws off screen, and the clock its fades and animations see.
pub struct Player {
    map: HeadlessMap,
    background: RuntimeMetrics,
    result_arrived: Arc<Notify>,
    clock: Duration,
    frame_interval: Duration,
}

impl Player {
    /// Creates the device, the target and the map. Files are read only from `file:` URLs, and
    /// nothing is stored on disk.
    pub async fn open(scene: &Scene, style_json: &str) -> Result<Self, Box<dyn Error>> {
        let mut style = parse_style(style_json)?;
        let loader = SharedLoader::new(SuppliedTileClient);
        let client = SourceClient::new(HttpSourceClient::new(loader.clone()));
        resolve_tile_json_sources(&mut style, &client).await;
        if let Some(name) = unresolved_source(&style) {
            return Err(format!("source {name} cannot be read").into());
        }

        let settings = RendererSettings {
            msaa: Msaa {
                samples: scene.msaa,
            },
            ..RendererSettings::default()
        };
        let (width, height) = scene.physical_size();
        let (kernel, renderer) =
            create_headless_renderer_with_loader(width, height, settings, loader).await?;
        let result_arrived = Arc::new(Notify::new());
        let notify = Arc::clone(&result_arrived);
        kernel
            .apc()
            .set_waker(Arc::new(move || notify.notify_one()));

        let plugins = headless_plugins(&style, style_has_vector(&style), style_has_raster(&style));
        let mut map = HeadlessMap::new(style, renderer, kernel, plugins)?;
        map.set_max_pitch(MAX_PITCH);
        map.set_pixel_ratio(scene.pixel_ratio);
        Ok(Self {
            map,
            background: tokio::runtime::Handle::current().metrics(),
            result_arrived,
            clock: Duration::ZERO,
            frame_interval: Duration::from_nanos(scene.frame_interval_ns),
        })
    }

    pub fn map(&self) -> &HeadlessMap {
        &self.map
    }

    /// Draws one frame, whether or not the map asks for one, and waits for the GPU to finish it.
    fn draw(&mut self, pose: Pose) -> Result<(), Box<dyn Error>> {
        self.map.jump_to(CameraOptions {
            center: Some(LatLon::new(pose.lat, pose.lon)),
            zoom: Some(pose.zoom),
            bearing: Some(Deg(pose.bearing)),
            pitch: Some(Deg(pose.pitch)),
            ..CameraOptions::default()
        })?;
        self.clock += self.frame_interval;
        self.map.frame_input_mut().timestamp = self.clock;
        self.map.run_frame()?;
        self.map
            .device()
            .poll(wgpu::PollType::wait_indefinitely())?;
        Ok(())
    }

    /// Waits until no background task is queued or running. Their results then wait in the
    /// map's queue for the next frame.
    ///
    /// Tile work on the blocking pool is awaited by a task, and only a frame cancels tasks, so
    /// draining after every frame leaves no work behind that no task waits for.
    async fn drain(&self) -> Result<(), Box<dyn Error>> {
        let give_up = Instant::now() + PATIENCE;
        while self.background.num_alive_tasks() > 0 {
            if Instant::now() > give_up {
                return Err("background work did not end within 60 seconds".into());
            }
            drop(
                tokio::time::timeout(Duration::from_millis(20), self.result_arrived.notified())
                    .await,
            );
            // A task outlives its last result for an instant, and its end wakes nobody.
            let tail = Instant::now() + TASK_TAIL;
            while self.background.num_alive_tasks() > 0 && Instant::now() < tail {
                std::thread::yield_now();
            }
        }
        Ok(())
    }

    /// Draws `pose` until a frame shows everything and nothing is left to do.
    pub async fn settle(&mut self, pose: Pose) -> Result<(), Box<dyn Error>> {
        let give_up = Instant::now() + PATIENCE;
        let mut finished_frames = 0;
        while finished_frames < 2 {
            self.draw(pose)?;
            self.drain().await?;
            let reasons = self.map.redraw_reasons();
            if reasons.any() || self.map.pending_drapes() > 0 {
                finished_frames = 0;
            } else {
                finished_frames += 1;
            }
            if Instant::now() > give_up {
                return Err(
                    format!("the map did not settle within 60 seconds: {reasons:?}").into(),
                );
            }
        }
        // A tile whose source failed is asked for again later; one the source lacks is not.
        if self.map.context().next_retry_delay().is_some() {
            return Err("a source failed to deliver a tile".into());
        }
        Ok(())
    }

    /// Draws every frame of the scene once and measures it. `after_frame` sees the map after
    /// each frame, outside the frame time but inside the drain time.
    pub async fn lap(
        &mut self,
        scene: &Scene,
        mut after_frame: impl FnMut(&HeadlessMap, usize) -> Result<(), Box<dyn Error>>,
    ) -> Result<Lap, Box<dyn Error>> {
        if scene.evict_tiles_before_lap {
            self.evict(scene).await?;
        }
        let mut frame_ms = Vec::with_capacity(scene.frames.len());
        let mut drain_ms = Vec::with_capacity(scene.frames.len());
        self.map.take_render_stats();
        let cpu_before = process::cpu_time()?;
        let lap_started = Instant::now();
        for (index, pose) in scene.frames.iter().enumerate() {
            let started = Instant::now();
            self.draw(*pose)?;
            let drawn = Instant::now();
            after_frame(&self.map, index)?;
            self.drain().await?;
            let drained = Instant::now();
            frame_ms.push(milliseconds(drawn - started));
            drain_ms.push(milliseconds(drained - drawn));
        }
        let wall_ms = milliseconds(lap_started.elapsed());
        let process_cpu = process::cpu_time()?.saturating_sub(cpu_before);
        Ok(Lap {
            frame_ms,
            drain_ms,
            wall_ms,
            process_cpu,
            draw_calls: u64::from(self.map.take_render_stats().draws),
        })
    }

    /// Frees every tile that the first frame does not show.
    async fn evict(&mut self, scene: &Scene) -> Result<(), Box<dyn Error>> {
        if let Some(first) = scene.frames.first() {
            self.settle(*first).await?;
        }
        self.map.reduce_memory_use();
        self.drain().await
    }
}

pub fn milliseconds(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// Reads the style and turns off glyphs that do not come from its files. A style with a part
/// the engine would leave out is an error.
fn parse_style(json: &str) -> Result<Style, Box<dyn Error>> {
    let mut style: Style =
        serde_json::from_str(json).map_err(|error| format!("cannot parse the style: {error}"))?;
    number_layers(&mut style);
    style.local_ideograph_font_family = None;
    if let Err(problems) = style.validate() {
        let problems: Vec<String> = problems.iter().map(ToString::to_string).collect();
        return Err(format!("the engine cannot draw the style: {}", problems.join("; ")).into());
    }
    Ok(style)
}

/// A source whose description could not be loaded; the map would leave it out.
fn unresolved_source(style: &Style) -> Option<&str> {
    style.sources.iter().find_map(|(name, source)| {
        let has_tiles = match source {
            Source::Vector(source) | Source::Raster(source) => source.tiles.is_some(),
            Source::RasterDem(source) => source.tiles.is_some(),
            Source::GeoJson(_) | Source::Image(_) | Source::Video(_) | Source::Canvas(_) => true,
        };
        (!has_tiles).then_some(name.as_str())
    })
}

/// Checks that the camera stands where the pose puts it, and that no limit moved it.
pub fn check_camera(map: &HeadlessMap, pose: Pose) -> Result<(), Box<dyn Error>> {
    let view = map.view_state();
    let center = view.center_lat_lon();
    let camera = view.camera();
    let turn = |degrees: f64| Deg(degrees).normalize_signed().0.abs();
    let apart = [
        turn(center.longitude - pose.lon),
        (center.latitude - pose.lat).abs(),
        (view.zoom().value() - pose.zoom).abs(),
        turn(Deg::from(camera.get_bearing()).0 - pose.bearing),
        (Deg::from(camera.get_pitch()).0 - pose.pitch).abs(),
    ];
    if apart.iter().all(|difference| *difference < 1e-6) {
        return Ok(());
    }
    Err(format!("the camera did not go to {pose:?}; it is off by {apart:?}").into())
}
