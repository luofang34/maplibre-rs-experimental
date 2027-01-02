//! Cost of panning over a city of several layers: fills, lines, extrusions and labels.
//!
//! Every tile and glyph comes from memory. Each iteration draws one lap of the same
//! [`LAP_FRAMES`] camera positions, so every sample does the same work, and waits after each
//! frame until the device is idle. CI draws with a software renderer, whose drawing is the
//! larger part of a frame, so the time the engine takes for a frame is also measured alone.

use std::{
    f64::consts::TAU,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use cgmath::Deg;
use criterion::{BenchmarkId, Criterion, Throughput};
use geozero::mvt::{tile, Message as _, Tile};
use maplibre::{
    background::BackgroundPlugin,
    coords::LatLon,
    headless::{
        create_headless_renderer_with_loader,
        map::{
            readback::{FrameReadback, PixelLayout},
            HeadlessMap,
        },
    },
    io::{
        resource_loader::SharedLoader,
        source_client::{HttpClient, SourceFetchError},
    },
    render::{
        settings::{Msaa, RendererSettings},
        view_state::CameraOptions,
    },
    sdf::SdfPlugin,
    style::Style,
    vector::{DefaultVectorTransferables, VectorPlugin},
    RenderPlugin,
};

type SceneError = Box<dyn std::error::Error>;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;
/// At 16 ms each, one lap lasts longer than the 300 ms between two label placements.
const LAP_FRAMES: u32 = 20;
/// How far the camera strays from the center of its lap, in degrees: about 50 pixels.
const LAP_RADIUS: f64 = 0.001;
const CENTER: LatLon = LatLon {
    latitude: 47.3769,
    longitude: 8.5417,
};
const COARSE_ZOOM: u8 = 14;
const FINE_ZOOM: u8 = 15;
const EXTENT: i32 = 4096;
const GLYPHS: &[u8] =
    include_bytes!("../../render-tests/src/assets/glyphs/Noto Sans Regular/0-255.pbf");

/// Ends the run with a failure: a scene that cannot be drawn must not pass for a fast one.
fn stop(error: &SceneError) -> ! {
    eprintln!("map_scene failed: {error}");
    std::process::exit(1)
}

/// The tile commands for a path through `points`.
fn path(points: impl IntoIterator<Item = [i32; 2]>, close: bool) -> Vec<u32> {
    let zigzag = |value: i32| ((value << 1) ^ (value >> 31)) as u32;
    let mut from = [0, 0];
    let mut steps = points.into_iter().map(|point| {
        let [[x, y], [from_x, from_y]] = [point, std::mem::replace(&mut from, point)];
        [zigzag(x - from_x), zigzag(y - from_y)]
    });
    let start = steps.next().unwrap_or_default();
    let rest: Vec<[u32; 2]> = steps.collect();
    let mut commands = vec![9];
    commands.extend(start);
    // A point has no line, and a command that repeats zero times is invalid.
    if !rest.is_empty() {
        commands.push((rest.len() as u32) << 3 | 2);
        commands.extend(rest.into_iter().flatten());
    }
    if close {
        commands.push(15);
    }
    commands
}

fn rectangle(x: i32, y: i32, width: i32, height: i32) -> Vec<u32> {
    let (right, bottom) = (x + width, y + height);
    path([[x, y], [right, y], [right, bottom], [x, bottom]], true)
}

/// One layer of a vector tile, whose features each carry a single property.
fn layer(
    name: &str,
    kind: tile::GeomType,
    property: &str,
    features: impl IntoIterator<Item = (Vec<u32>, tile::Value)>,
) -> tile::Layer {
    let (features, values) = features
        .into_iter()
        .enumerate()
        .map(|(index, (geometry, value))| {
            let feature = tile::Feature {
                id: Some(index as u64),
                tags: vec![0, index as u32],
                r#type: Some(kind as i32),
                geometry,
            };
            (feature, value)
        })
        .unzip();
    tile::Layer {
        version: 2,
        name: name.to_owned(),
        features,
        keys: vec![property.to_owned()],
        values,
        extent: Some(EXTENT as u32),
    }
}

fn text(value: String) -> tile::Value {
    tile::Value {
        string_value: Some(value),
        ..Default::default()
    }
}

/// The columns and rows of a grid that divides a tile into `count` cells each way.
fn grid(count: i32) -> impl Iterator<Item = [i32; 2]> {
    (0..count).flat_map(move |y| (0..count).map(move |x| [x, y]))
}

/// A city block pattern: land that says whether its tile is the coarse one, a river, a road
/// grid, 256 buildings and 16 named places.
fn city_tile(z: u8, x: u32, y: u32) -> Vec<u8> {
    use tile::GeomType::{Linestring, Point, Polygon};
    let detail = if z <= COARSE_ZOOM { "coarse" } else { "fine" };
    let wave = |at: i32| (f64::from(at) / f64::from(EXTENT) * TAU).sin();
    let steps = || (0..=32).map(|step| step * EXTENT / 32);
    let bank = |side: i32| move |at: i32| [at, 2048 + side + (wave(at) * 300.0) as i32];
    let river = steps()
        .map(bank(-120))
        .chain(steps().rev().map(bank(120)))
        .collect::<Vec<_>>();
    let roads = (0..24).map(|index| {
        let across = index / 2 * 341 + 170;
        let road = steps().map(|at| {
            let bent = across + (wave(at * 2) * 40.0) as i32;
            if index % 2 == 0 {
                [at, bent]
            } else {
                [bent, at]
            }
        });
        (path(road, false), text(format!("road {index}")))
    });
    let buildings = grid(16).map(|[column, row]| {
        let side = 90 + (column * 7 + row * 13) % 60;
        let height = tile::Value {
            uint_value: Some(10 + (column * 31 + row * 17) as u64 % 50),
            ..Default::default()
        };
        let corner = [column * 256 + 30, row * 256 + 30];
        (rectangle(corner[0], corner[1], side, side), height)
    });
    Tile {
        layers: vec![
            layer(
                "land",
                Polygon,
                "detail",
                grid(8).map(|[column, row]| {
                    let land = rectangle(column * 512, row * 512, 480, 480);
                    (land, text(detail.to_owned()))
                }),
            ),
            layer(
                "water",
                Polygon,
                "name",
                [(path(river, true), text("river".to_owned()))],
            ),
            layer("road", Linestring, "name", roads),
            layer("building", Polygon, "height", buildings),
            layer(
                "place",
                Point,
                "name",
                grid(4).map(|[column, row]| {
                    let [street, avenue] =
                        [(x, column), (y, row)].map(|(tile, cell)| (tile % 100) as i32 * 4 + cell);
                    let name = format!("Quarter {street}-{avenue}");
                    let at = [column * 1024 + 500, row * 1024 + 500];
                    (path([at], false), text(name))
                }),
            ),
        ],
    }
    .encode_to_vec()
}

/// Serves the city, and never answers for the fine tiles it withholds.
#[derive(Clone)]
struct City {
    withholds_every_other_tile: bool,
    requests: Arc<AtomicUsize>,
    withheld: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl HttpClient for City {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        if url.ends_with("/0-255.pbf") {
            return Ok(GLYPHS.to_vec());
        }
        let mut numbers = url
            .trim_end_matches(".pbf")
            .rsplit('/')
            .map_while(|part| part.parse::<u32>().ok());
        let (Some(y), Some(x), Some(z)) = (numbers.next(), numbers.next(), numbers.next()) else {
            return Err(SourceFetchError::not_found(url));
        };
        let z = z as u8;
        if self.withholds_every_other_tile && z == FINE_ZOOM && (x + y) % 2 == 0 {
            self.withheld.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        }
        Ok(city_tile(z, x, y))
    }
}

const BACKGROUND: [u8; 3] = [240, 234, 216];
const LAND: [u8; 3] = [184, 216, 168];
const COARSE_LAND: [u8; 3] = [217, 179, 140];
const WATER: [u8; 3] = [120, 190, 210];
const ROAD: [u8; 3] = [255, 255, 255];
const CASING: [u8; 3] = [90, 90, 90];

fn style() -> Result<Style, SceneError> {
    let color = |[red, green, blue]: [u8; 3]| format!("rgb({red},{green},{blue})");
    let width = |base: f64| {
        serde_json::json!([
            "interpolate",
            ["linear"],
            ["zoom"],
            12,
            base / 4.0,
            16,
            base
        ])
    };
    Ok(serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [CENTER.longitude, CENTER.latitude],
        "zoom": f64::from(COARSE_ZOOM),
        "pitch": 40.0,
        "glyphs": "https://city.test/glyphs/{fontstack}/{range}.pbf",
        "sources": {"city": {"type": "vector", "minzoom": COARSE_ZOOM, "maxzoom": FINE_ZOOM,
            "tiles": ["https://city.test/{z}/{x}/{y}.pbf"]}},
        "layers": [
            {"id": "background", "type": "background",
             "paint": {"background-color": color(BACKGROUND)}},
            {"id": "land", "type": "fill", "source": "city", "source-layer": "land",
             "paint": {"fill-color": ["match", ["get", "detail"],
                "coarse", color(COARSE_LAND), color(LAND)]}},
            {"id": "water", "type": "fill", "source": "city", "source-layer": "water",
             "paint": {"fill-color": color(WATER)}},
            {"id": "road-casing", "type": "line", "source": "city", "source-layer": "road",
             "paint": {"line-color": color(CASING), "line-width": width(12.0)}},
            {"id": "road", "type": "line", "source": "city", "source-layer": "road",
             "paint": {"line-color": color(ROAD), "line-width": width(7.0)}},
            {"id": "building", "type": "fill-extrusion", "source": "city",
             "source-layer": "building",
             "paint": {"fill-extrusion-color": "#d02010",
                "fill-extrusion-height": ["get", "height"]}},
            {"id": "place", "type": "symbol", "source": "city", "source-layer": "place",
             "layout": {"text-field": ["get", "name"], "text-size": 18,
                "text-font": ["Noto Sans Regular"]},
             "paint": {"text-color": "#0000ff", "text-halo-color": "#ffffff",
                "text-halo-width": 1}}
        ]
    }))?)
}

/// What a lap reports the time of: whole frames, or only the engine's work on them.
#[derive(Clone, Copy)]
enum Timed {
    Frames,
    Engine,
}

/// A map of the city with everything loaded that a lap shows.
struct Scene {
    runtime: tokio::runtime::Runtime,
    map: HeadlessMap,
    city: City,
}

impl Scene {
    fn new(withholds_every_other_tile: bool) -> Result<Self, SceneError> {
        // Workers run only while the scene waits for them, never beside a frame being timed.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let city = City {
            withholds_every_other_tile,
            requests: Arc::default(),
            withheld: Arc::default(),
        };
        let settings = RendererSettings {
            msaa: Msaa { samples: 1 },
            ..Default::default()
        };
        let (kernel, renderer) = runtime.block_on(create_headless_renderer_with_loader(
            WIDTH,
            HEIGHT,
            settings,
            SharedLoader::new(city.clone()),
        ))?;
        let map = HeadlessMap::new(
            style()?,
            renderer,
            kernel,
            vec![
                Box::new(RenderPlugin),
                Box::new(BackgroundPlugin),
                Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
                Box::new(SdfPlugin::<DefaultVectorTransferables>::default()),
            ],
        )?;
        let mut scene = Self { runtime, map, city };
        for zoom in [COARSE_ZOOM, FINE_ZOOM] {
            for step in 0..LAP_FRAMES {
                scene.look(zoom, step)?;
                scene.load()?;
            }
        }
        // Lets the labels placed meanwhile fade in.
        scene.lap(Timed::Frames)?;
        scene.check()?;
        Ok(scene)
    }

    /// Puts the camera at one position of the lap.
    fn look(&mut self, zoom: u8, step: u32) -> Result<(), SceneError> {
        let (sin, cos) = (f64::from(step) / f64::from(LAP_FRAMES) * TAU).sin_cos();
        self.map.jump_to(CameraOptions {
            center: Some(LatLon {
                latitude: CENTER.latitude + sin * LAP_RADIUS,
                longitude: CENTER.longitude + cos * LAP_RADIUS,
            }),
            zoom: Some(f64::from(zoom)),
            pitch: Some(Deg(40.0)),
            ..Default::default()
        })?;
        Ok(())
    }

    /// Draws one frame and returns how long the engine took before the device drew it.
    fn draw(&mut self) -> Result<Duration, SceneError> {
        let _entered = self.runtime.enter();
        self.map
            .frame_input_mut()
            .advance(Duration::from_millis(16));
        let start = Instant::now();
        self.map.run_frame()?;
        let engine = start.elapsed();
        self.map
            .device()
            .poll(wgpu::PollType::wait_indefinitely())?;
        Ok(engine)
    }

    /// Draws until no tile but the withheld ones is on its way into the picture.
    fn load(&mut self) -> Result<(), SceneError> {
        for _ in 0..500 {
            self.draw()?;
            let withheld = &self.city.withheld;
            let workers = async {
                let running = tokio::runtime::Handle::current().metrics();
                while running.num_alive_tasks() > withheld.load(Ordering::SeqCst) {
                    tokio::task::yield_now().await;
                }
            };
            self.runtime
                .block_on(async { tokio::time::timeout(Duration::from_secs(60), workers).await })?;
            let reasons = self.map.redraw_reasons();
            let waits = reasons.loading && withheld.load(Ordering::SeqCst) == 0;
            if !(waits || reasons.worker_results || reasons.uploads_deferred) {
                return Ok(());
            }
        }
        Err(format!("the tiles do not load: {:?}", self.map.redraw_reasons()).into())
    }

    fn lap(&mut self, timed: Timed) -> Result<Duration, SceneError> {
        let start = Instant::now();
        let mut engine = Duration::ZERO;
        for step in 0..LAP_FRAMES {
            self.look(FINE_ZOOM, step)?;
            engine += self.draw()?;
        }
        Ok(match timed {
            Timed::Frames => start.elapsed(),
            Timed::Engine => engine,
        })
    }

    /// Fails unless the last frame shows every layer, and shows coarse land if and only if
    /// fine tiles are withheld.
    fn check(&self) -> Result<(), SceneError> {
        let mut readback = FrameReadback::new(&self.map, WIDTH, HEIGHT);
        let mut pixels = vec![0_u8; readback.frame_len(PixelLayout::Rgba8)];
        let picture = self.map.head_texture().ok_or("the frame has no picture")?;
        readback.read_into_blocking(&self.map, picture, PixelLayout::Rgba8, &mut pixels)?;
        let count = |matches: &dyn Fn([u8; 3]) -> bool| {
            let (pixels, _) = pixels.as_chunks::<4>();
            pixels
                .iter()
                .filter(|[red, green, blue, _]| matches([*red, *green, *blue]))
                .count()
        };
        let painted = |color: [u8; 3]| {
            count(&|pixel| pixel.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 3))
        };
        let shown = [
            ("background", painted(BACKGROUND)),
            ("fine land", painted(LAND)),
            ("water", painted(WATER)),
            ("road casings", painted(CASING)),
            ("roads", painted(ROAD)),
            // Light and shade change how bright a wall is, not that it is red.
            (
                "buildings",
                count(&|[red, green, blue]| red > 60 && red / 2 > green && red / 2 > blue),
            ),
            (
                "labels",
                count(&|[red, green, blue]| blue > 200 && red < 90 && green < 90),
            ),
        ];
        let coarse = painted(COARSE_LAND);
        let summary = format!("pixels of {shown:?}, coarse land: {coarse}");
        if shown.iter().any(|(_, pixels)| *pixels < 300) {
            return Err(format!("a layer is missing: {summary}").into());
        }
        if (coarse >= 300) != self.city.withholds_every_other_tile {
            return Err(format!("wrong tiles stand in for others: {summary}").into());
        }
        Ok(())
    }
}

fn bench_lap(
    criterion: &mut Criterion,
    name: &str,
    withholds_every_other_tile: bool,
) -> Result<(), SceneError> {
    let mut scene = Scene::new(withholds_every_other_tile)?;
    let requests = scene.city.requests.load(Ordering::SeqCst);
    let mut group = criterion.benchmark_group("map_scene");
    group.throughput(Throughput::Elements(LAP_FRAMES.into()));
    for (timed, part) in [(Timed::Frames, "frames"), (Timed::Engine, "engine")] {
        group.bench_function(BenchmarkId::new(name, part), |b| {
            b.iter_custom(|laps| {
                (0..laps)
                    .map(|_| scene.lap(timed).unwrap_or_else(|error| stop(&error)))
                    .sum()
            });
        });
    }
    group.finish();
    scene.check()?;
    if scene.city.requests.load(Ordering::SeqCst) != requests {
        return Err("the lap left the loaded tiles, so loading was timed too".into());
    }
    Ok(())
}

fn main() {
    let mut criterion = Criterion::default()
        .significance_level(0.1)
        .sample_size(20)
        .configure_from_args();
    for (name, withholds_every_other_tile) in
        [("settled_pan", false), ("pan_with_fallback_tiles", true)]
    {
        if let Err(error) = bench_lap(&mut criterion, name, withholds_every_other_tile) {
            stop(&error);
        }
    }
    criterion.final_summary();
}
