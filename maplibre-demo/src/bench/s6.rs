//! Offline S6 benchmark: two-regime high-speed flight over multi-LOD 3D cities with shadows.

use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

use cgmath::Deg;
use maplibre::{
    coords::LatLon,
    headless::map::{
        readback::{FrameReadback, PixelLayout},
        HeadlessMap,
    },
    io::resource_loader::SharedLoader,
    render::{
        shadow::ShadowConfig,
        view_state::{CameraOptions, ViewStatePadding},
        DEFAULT_TILE_SIZE,
    },
    style::Style,
};

use super::{
    percentile,
    process::{larger_mib, mib_text, resident_mib},
    s6_tiles::{SyntheticMultiLodTileClient, SKY_SENTINEL_RGB},
    warmup_bench_map, PhaseMetrics, ScenarioReport,
};
use crate::headless_setup::build_headless_map_with_loader;

const START_LAT: f64 = 0.015;
const START_LON: f64 = 0.015;
const EQUATOR_M_PER_DEG: f64 = 111_319.490_793;
const CRUISE_MPS: f64 = 5_000.0 / 3.6;
const CANYON_MPS: f64 = 300.0 / 3.6;
const CRUISE_DT: f64 = 0.25;
const CANYON_DT: f64 = 0.35;
const DROPPED_MS: f64 = 16.67;
const SKY_TOL: u8 = 8;

const S6_SHADOW_CONFIG: ShadowConfig = ShadowConfig {
    enabled: true,
    strength: 0.70,
    resolution: 1024,
    max_distance_m: 1_600.0,
    ambient_floor: 0.25,
};

pub struct S6RegimeMetrics {
    pub phase: PhaseMetrics,
    pub dropped_frame_rate_pct: f64,
    pub blank_frame_ratio_pct: f64,
    pub prefetch_hit_ratio_pct: f64,
    pub newly_visible_tiles: usize,
    pub prefetch_hits: usize,
}

impl S6RegimeMetrics {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "phase": self.phase.to_json(),
            "dropped_frame_rate_pct": self.dropped_frame_rate_pct,
            "blank_frame_ratio_pct": self.blank_frame_ratio_pct,
            "prefetch_hit_ratio_pct": self.prefetch_hit_ratio_pct,
            "newly_visible_tiles": self.newly_visible_tiles,
            "prefetch_hits": self.prefetch_hits,
        })
    }
}

pub struct S6Metrics {
    pub dropped_frame_rate_pct: f64,
    pub blank_frame_ratio_pct: f64,
    pub prefetch_hit_ratio_pct: f64,
    pub peak_rss_mib: Option<f64>,
    pub total_mesh_requests: usize,
    pub high_alt_cruise: S6RegimeMetrics,
    pub urban_canyon: S6RegimeMetrics,
}

impl S6Metrics {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "dropped_frame_rate_pct": self.dropped_frame_rate_pct,
            "blank_frame_ratio_pct": self.blank_frame_ratio_pct,
            "prefetch_hit_ratio_pct": self.prefetch_hit_ratio_pct,
            "peak_rss_mib": self.peak_rss_mib,
            "total_mesh_requests": self.total_mesh_requests,
            "high_alt_cruise": self.high_alt_cruise.to_json(),
            "urban_canyon": self.urban_canyon.to_json(),
        })
    }

    pub fn print_stdout(&self) {
        println!(
            "  S6 Summary     dropped={:.1}% blank={:.1}% prefetch_hit={:.1}% rss={}MiB reqs={}",
            self.dropped_frame_rate_pct,
            self.blank_frame_ratio_pct,
            self.prefetch_hit_ratio_pct,
            mib_text(self.peak_rss_mib),
            self.total_mesh_requests
        );
        for (label, r) in [
            ("Cruise5000", &self.high_alt_cruise),
            ("Canyon300", &self.urban_canyon),
        ] {
            println!(
                "  {label:<14} dropped={:.1}% blank={:.1}% prefetch={:.1}% ({}/{})",
                r.dropped_frame_rate_pct,
                r.blank_frame_ratio_pct,
                r.prefetch_hit_ratio_pct,
                r.prefetch_hits,
                r.newly_visible_tiles
            );
        }
    }
}

fn s6_style() -> Result<Style, Box<dyn std::error::Error>> {
    let mut style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "state": {"sun_pos": {"default": [1.5, 65.0, 62.0]}},
        "light": {"anchor": "map", "position": ["global-state", "sun_pos"]},
        "sources": {
            "dem": {
                "type": "raster-dem",
                "tiles": ["https://s6.offline/dem/{z}/{x}/{y}.png"],
                "tileSize": 256, "encoding": "terrarium", "minzoom": 10, "maxzoom": 15
            },
            "ground": {
                "type": "raster",
                "tiles": ["https://s6.offline/ground/{z}/{x}/{y}.png"],
                "tileSize": 256, "minzoom": 10, "maxzoom": 16
            },
            "city": {
                "type": "vector",
                "tiles": ["https://s6.offline/mesh/{z}/{x}/{y}.mlt"],
                "minzoom": 11, "maxzoom": 16
            }
        },
        "terrain": {"source": "dem", "exaggeration": 1.0},
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#2e5d8f"}},
            {"id": "ground", "type": "raster", "source": "ground"},
            {
                "id": "city-3d", "type": "mesh", "source": "city", "source-layer": "landmarks",
                "paint": {
                    "mesh-color": [
                        "to-color", ["get", "color"],
                        ["match", ["get", "part"], "roof", "#b85e47", "spire", "#d8be73", "#c9bfb2"]
                    ]
                }
            }
        ]
    }))?;
    for (idx, layer) in style.layers.iter_mut().enumerate() {
        layer.index = idx as u32 + 1;
    }
    Ok(style)
}

#[derive(Clone, Copy)]
struct FlightPose {
    lat: f64,
    lon: f64,
    zoom: f64,
    pitch: f64,
    bearing: f64,
    sun_azimuth_deg: f64,
    sun_polar_deg: f64,
    dt_secs: f64,
}

fn cruise_pose(idx: usize, count: usize) -> FlightPose {
    let t = idx as f64 / count.saturating_sub(1).max(1) as f64;
    let dist_m = idx as f64 * CRUISE_MPS * CRUISE_DT;
    let h = 35_f64.to_radians();
    FlightPose {
        lat: START_LAT + (dist_m * h.cos()) / EQUATOR_M_PER_DEG,
        lon: START_LON + (dist_m * h.sin()) / EQUATOR_M_PER_DEG,
        zoom: 11.8 + 1.2 * t,
        pitch: 55.0,
        bearing: 25.0 + 35.0 * t,
        sun_azimuth_deg: 60.0 + 120.0 * t,
        sun_polar_deg: 62.0,
        dt_secs: CRUISE_DT,
    }
}

fn canyon_pose(idx: usize, count: usize, start_lat: f64, start_lon: f64) -> FlightPose {
    let dive = (count / 3).max(1);
    let step_m = CANYON_MPS * CANYON_DT;
    if idx < dive {
        let t = idx as f64 / dive.saturating_sub(1).max(1) as f64;
        let adv = idx as f64 * step_m * 0.6;
        return FlightPose {
            lat: start_lat + adv / EQUATOR_M_PER_DEG,
            lon: start_lon + adv * 0.4 / EQUATOR_M_PER_DEG,
            zoom: 12.5 + 3.3 * t,
            pitch: 55.0 + 23.0 * t,
            bearing: 60.0 - 20.0 * t,
            sun_azimuth_deg: 180.0 + 45.0 * t,
            sun_polar_deg: 66.0,
            dt_secs: CANYON_DT,
        };
    }
    let ci = idx - dive;
    let t = ci as f64 / (count - dive).saturating_sub(1).max(1) as f64;
    let base_adv = dive as f64 * step_m * 0.6;
    let dist_m = base_adv + ci as f64 * step_m;
    FlightPose {
        lat: start_lat + dist_m / EQUATOR_M_PER_DEG,
        lon: start_lon + (base_adv * 0.4 + ci as f64 * step_m * 0.25) / EQUATOR_M_PER_DEG,
        zoom: 15.2 + 0.8 * t,
        pitch: 78.0,
        bearing: 40.0 + 18.0 * t.sin(),
        sun_azimuth_deg: 225.0 + 75.0 * t,
        sun_polar_deg: 68.0,
        dt_secs: CANYON_DT,
    }
}

fn tight_visible_tiles(map: &HeadlessMap) -> Vec<(u8, u32, u32)> {
    let level = map.view_state().zoom().zoom_level(DEFAULT_TILE_SIZE);
    let Some(region) = map
        .view_state()
        .create_view_region(level, ViewStatePadding::Tight)
    else {
        return Vec::new();
    };
    region
        .iter()
        .filter_map(|t| {
            let z = u8::from(t.z);
            let x = t.x.rem_euclid(1_i32.checked_shl(u32::from(z))?);
            Some((z, u32::try_from(x).ok()?, u32::try_from(t.y).ok()?))
        })
        .collect()
}

fn is_blank_lower_half(pixels: &[u8], width: u32, height: u32) -> bool {
    let start = (height / 2) as usize * width as usize * 4;
    let Some(lower) = pixels.get(start..) else {
        return false;
    };
    let [sr, sg, sb] = SKY_SENTINEL_RGB;
    let (mut total, mut sky) = (0_usize, 0_usize);
    for &[r, g, b, _a] in lower.as_chunks::<4>().0 {
        total += 1;
        if r.abs_diff(sr) <= SKY_TOL && g.abs_diff(sg) <= SKY_TOL && b.abs_diff(sb) <= SKY_TOL {
            sky += 1;
        }
    }
    total > 0 && (sky as f64 / total as f64) > 0.05
}

struct FlightState<'a> {
    map: &'a mut HeadlessMap,
    client: &'a SyntheticMultiLodTileClient,
    readback: &'a mut FrameReadback,
    pixels: &'a mut [u8],
    sim_time: &'a mut Duration,
    frame_cursor: &'a mut usize,
    peak_rss_mib: &'a mut Option<f64>,
    size: (u32, u32),
}

struct RegimeAccum {
    cpu_ms: Vec<f64>,
    total_wall: f64,
    total_draws: u64,
    total_uploads: u64,
    stage_sums: BTreeMap<String, f64>,
    dropped: usize,
    blank: usize,
    newly_visible: usize,
    prefetch_hits: usize,
}

impl RegimeAccum {
    fn new(cap: usize) -> Self {
        Self {
            cpu_ms: Vec::with_capacity(cap),
            total_wall: 0.0,
            total_draws: 0,
            total_uploads: 0,
            stage_sums: BTreeMap::new(),
            dropped: 0,
            blank: 0,
            newly_visible: 0,
            prefetch_hits: 0,
        }
    }

    fn finish(mut self, frames: usize) -> (S6RegimeMetrics, usize, usize) {
        self.cpu_ms.sort_by(|a, b| a.total_cmp(b));
        let n = frames.max(1) as f64;
        let phase = PhaseMetrics {
            frames,
            mean_ms: self.cpu_ms.iter().sum::<f64>() / n,
            p50_ms: percentile(&self.cpu_ms, 0.50),
            p95_ms: percentile(&self.cpu_ms, 0.95),
            p99_ms: percentile(&self.cpu_ms, 0.99),
            wall_mean_ms: self.total_wall / n,
            avg_draws: self.total_draws as f64 / n,
            avg_upload_bytes: self.total_uploads as f64 / n,
            stages_mean_ms: self
                .stage_sums
                .into_iter()
                .map(|(k, v)| (k, v / n))
                .collect(),
        };
        let metric = S6RegimeMetrics {
            phase,
            dropped_frame_rate_pct: 100.0 * self.dropped as f64 / n,
            blank_frame_ratio_pct: 100.0 * self.blank as f64 / n,
            prefetch_hit_ratio_pct: 100.0 * self.prefetch_hits as f64
                / self.newly_visible.max(1) as f64,
            newly_visible_tiles: self.newly_visible,
            prefetch_hits: self.prefetch_hits,
        };
        (metric, self.dropped, self.blank)
    }
}

fn step_flight_frame(
    state: &mut FlightState<'_>,
    pose: FlightPose,
    seen_visible: &mut HashSet<(u8, u32, u32)>,
    accum: &mut RegimeAccum,
) -> Result<(), Box<dyn std::error::Error>> {
    *state.frame_cursor += 1;
    let fid = *state.frame_cursor;
    state.client.set_current_frame(fid);
    *state.sim_time += Duration::from_secs_f64(pose.dt_secs);
    state.map.jump_to(CameraOptions {
        center: Some(LatLon::new(pose.lat, pose.lon)),
        zoom: Some(pose.zoom),
        pitch: Some(Deg(pose.pitch)),
        bearing: Some(Deg(pose.bearing)),
        ..CameraOptions::default()
    })?;
    state.map.set_global_state(
        "sun_pos",
        serde_json::json!([1.5, pose.sun_azimuth_deg, pose.sun_polar_deg]),
    );
    state.map.frame_input_mut().timestamp = *state.sim_time;
    for key in tight_visible_tiles(state.map) {
        if seen_visible.insert(key) {
            accum.newly_visible += 1;
            if state
                .client
                .first_request_frame(key)
                .is_some_and(|r| r < fid)
            {
                accum.prefetch_hits += 1;
            }
        }
    }
    let t0 = Instant::now();
    state.map.run_frame()?;
    state.map.poll_device_idle();
    accum.total_wall += t0.elapsed().as_secs_f64() * 1000.0;
    let stats = state.map.last_frame_stats();
    let cpu = stats.cpu().as_secs_f64() * 1000.0;
    accum.dropped += usize::from(cpu > DROPPED_MS);
    accum.cpu_ms.push(cpu);
    accum.total_draws += u64::from(stats.draws);
    accum.total_uploads = accum.total_uploads.saturating_add(stats.upload_bytes);
    for (stage, dur) in &stats.stages {
        *accum.stage_sums.entry(stage.to_string()).or_default() += dur.as_secs_f64() * 1000.0;
    }
    if let Some(tex) = state.map.head_texture() {
        state
            .readback
            .read_into_blocking(state.map, tex, PixelLayout::Rgba8, state.pixels)?;
        accum.blank += usize::from(is_blank_lower_half(
            state.pixels,
            state.size.0,
            state.size.1,
        ));
    }
    *state.peak_rss_mib = larger_mib(*state.peak_rss_mib, resident_mib());
    Ok(())
}

async fn run_regime(
    state: &mut FlightState<'_>,
    poses: &[FlightPose],
    seen: &mut HashSet<(u8, u32, u32)>,
) -> Result<(S6RegimeMetrics, usize, usize), Box<dyn std::error::Error>> {
    let mut accum = RegimeAccum::new(poses.len());
    for &pose in poses {
        step_flight_frame(state, pose, seen, &mut accum)?;
        tokio::task::yield_now().await;
    }
    Ok(accum.finish(poses.len()))
}

fn build_flight_poses(frames: usize) -> (Vec<FlightPose>, Vec<FlightPose>) {
    let cruise_n = (frames / 2).max(1);
    let canyon_n = frames.saturating_sub(cruise_n).max(1);
    let cruise: Vec<FlightPose> = (0..cruise_n).map(|i| cruise_pose(i, cruise_n)).collect();
    let end = cruise.last().copied().unwrap_or_else(|| cruise_pose(0, 1));
    let canyon = (0..canyon_n)
        .map(|i| canyon_pose(i, canyon_n, end.lat, end.lon))
        .collect();
    (cruise, canyon)
}

fn assemble_s6_metrics(
    cruise: S6RegimeMetrics,
    canyon: S6RegimeMetrics,
    (c_drop, d_drop): (usize, usize),
    (c_blank, d_blank): (usize, usize),
    peak_rss_mib: Option<f64>,
    total_mesh_requests: usize,
) -> S6Metrics {
    let total_f = (cruise.phase.frames + canyon.phase.frames).max(1) as f64;
    let total_new = (cruise.newly_visible_tiles + canyon.newly_visible_tiles).max(1) as f64;
    let total_hits = (cruise.prefetch_hits + canyon.prefetch_hits) as f64;
    S6Metrics {
        dropped_frame_rate_pct: 100.0 * (c_drop + d_drop) as f64 / total_f,
        blank_frame_ratio_pct: 100.0 * (c_blank + d_blank) as f64 / total_f,
        prefetch_hit_ratio_pct: 100.0 * total_hits / total_new,
        peak_rss_mib,
        total_mesh_requests,
        high_alt_cruise: cruise,
        urban_canyon: canyon,
    }
}

pub async fn run_s6_scenario(
    width: u32,
    height: u32,
    frames: usize,
    timeout_secs: u64,
) -> Result<ScenarioReport, Box<dyn std::error::Error>> {
    let cold_t0 = Instant::now();
    let client = SyntheticMultiLodTileClient::new();
    let loader = SharedLoader::new(client.clone());
    let (mut map, notify, deadline) = build_headless_map_with_loader(
        s6_style()?,
        width,
        height,
        timeout_secs,
        false,
        loader,
        false,
    )
    .await?;
    map.set_max_pitch(Deg(88.0));
    map.set_opaque_environment(true);
    map.set_shadow_config(S6_SHADOW_CONFIG);
    map.jump_to(CameraOptions {
        center: Some(LatLon::new(START_LAT, START_LON)),
        zoom: Some(11.8),
        pitch: Some(Deg(55.0)),
        bearing: Some(Deg(25.0)),
        ..CameraOptions::default()
    })?;
    let (warmup_frames, mut sim_time) = warmup_bench_map(&mut map, &notify, deadline).await?;
    let cold_first_frame_ms = cold_t0.elapsed().as_secs_f64() * 1000.0;
    let idle_redraws = (0..60).filter(|_| map.needs_redraw()).count();
    let still = super::measure_phase(&mut map, &mut sim_time, frames.clamp(1, 10), |_, _| Ok(()))?;
    let (cruise_poses, canyon_poses) = build_flight_poses(frames);
    let mut readback = FrameReadback::new(&map, width, height);
    let mut pixels = vec![0_u8; readback.frame_len(PixelLayout::Rgba8)];
    let (mut frame_cursor, mut peak_rss_mib) = (1_usize, resident_mib());
    client.set_current_frame(0);
    let mut seen: HashSet<(u8, u32, u32)> = tight_visible_tiles(&map).into_iter().collect();
    let mut st = FlightState {
        map: &mut map,
        client: &client,
        readback: &mut readback,
        pixels: &mut pixels,
        sim_time: &mut sim_time,
        frame_cursor: &mut frame_cursor,
        peak_rss_mib: &mut peak_rss_mib,
        size: (width, height),
    };
    let (cruise, c_drop, c_blank) = run_regime(&mut st, &cruise_poses, &mut seen).await?;
    let (canyon, d_drop, d_blank) = run_regime(&mut st, &canyon_poses, &mut seen).await?;
    let (drops, blanks) = ((c_drop, d_drop), (c_blank, d_blank));
    let reqs = client.mesh_request_count();
    let s6_metrics = assemble_s6_metrics(cruise, canyon, drops, blanks, peak_rss_mib, reqs);
    Ok(ScenarioReport {
        id: "S6".to_owned(),
        name: "Offline Multi-LOD 3D City Flight + Shadows".to_owned(),
        cold_first_frame_ms,
        warmup_frames,
        idle_redraws,
        rss_mib: peak_rss_mib,
        still,
        pan_throughput: s6_metrics.high_alt_cruise.phase.clone(),
        zoom_sweep: s6_metrics.urban_canyon.phase.clone(),
        s6_metrics: Some(s6_metrics),
    })
}
