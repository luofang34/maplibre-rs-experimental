//! Deterministic offline multi-LOD MLT v2 city meshes, Terrarium DEMs, and urban ground tiles.

use std::{
    collections::HashMap,
    io::Cursor,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use async_trait::async_trait;
use geo_types::{Geometry, MultiPoint, Point};
use image::{ImageFormat, Rgba, RgbaImage};
use maplibre::io::source_client::{HttpClient, SourceFetchError};
use mlt_core::{
    compact_str::CompactString,
    encoder::{EncoderConfig, Network, Profile, WireVersion},
    HeightMode, MValue, MValueScope, PropKind, PropValue, TileLayer, ZAxis, ZStep,
};

pub const SKY_SENTINEL_RGB: [u8; 3] = [0x2e, 0x5d, 0x8f];

const DEM_SIZE: u32 = 256;
const GROUND_SIZE: u32 = 128;
const TILE_EXTENT: i32 = 4096;
const BASE_Z_M: i32 = -8;

const WALL_PALETTE: [&str; 6] = [
    "#c9bfb2", "#b8aa99", "#a3adb5", "#c4b6a0", "#9aa3a8", "#b39f8d",
];
const ROOF_PALETTE: [&str; 5] = ["#b85e47", "#8f6f58", "#6d7570", "#a66c54", "#7c6d63"];
const SPIRE_PALETTE: [&str; 3] = ["#d8be73", "#c99666", "#8c9e91"];

type TileKey = (u8, u32, u32);
type CacheMap = Mutex<HashMap<TileKey, Arc<[u8]>>>;

#[derive(Default)]
struct TileTracker {
    mesh_first_seen: HashMap<TileKey, usize>,
    mesh_requests: usize,
}

/// 100% offline `HttpClient` serving deterministic multi-LOD MLT v2 cities and rolling DEMs.
#[derive(Clone)]
pub struct SyntheticMultiLodTileClient {
    current_frame: Arc<AtomicUsize>,
    mesh_cache: Arc<CacheMap>,
    dem_cache: Arc<CacheMap>,
    ground_cache: Arc<CacheMap>,
    tracker: Arc<Mutex<TileTracker>>,
}

impl SyntheticMultiLodTileClient {
    pub fn new() -> Self {
        Self {
            current_frame: Arc::new(AtomicUsize::new(0)),
            mesh_cache: Arc::new(Mutex::new(HashMap::new())),
            dem_cache: Arc::new(Mutex::new(HashMap::new())),
            ground_cache: Arc::new(Mutex::new(HashMap::new())),
            tracker: Arc::new(Mutex::new(TileTracker::default())),
        }
    }

    pub fn set_current_frame(&self, frame: usize) {
        self.current_frame.store(frame, Ordering::Relaxed);
    }

    pub fn first_request_frame(&self, key: TileKey) -> Option<usize> {
        self.tracker
            .lock()
            .ok()
            .and_then(|tracker| tracker.mesh_first_seen.get(&key).copied())
    }

    pub fn mesh_request_count(&self) -> usize {
        self.tracker
            .lock()
            .ok()
            .map_or(0, |tracker| tracker.mesh_requests)
    }

    fn record_mesh_request(&self, key: TileKey) {
        let frame = self.current_frame.load(Ordering::Relaxed);
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.mesh_requests = tracker.mesh_requests.saturating_add(1);
            tracker.mesh_first_seen.entry(key).or_insert(frame);
        }
    }

    fn cached_or_build(
        cache: &CacheMap,
        key: TileKey,
        build: impl FnOnce(TileKey) -> Result<Vec<u8>, String>,
    ) -> Result<Vec<u8>, SourceFetchError> {
        if let Ok(guard) = cache.lock() {
            if let Some(bytes) = guard.get(&key) {
                return Ok(bytes.to_vec());
            }
        }
        let built = build(key).map_err(|msg| {
            SourceFetchError::temporary(std::io::Error::other(format!(
                "synthetic tile {key:?}: {msg}"
            )))
        })?;
        if let Ok(mut guard) = cache.lock() {
            guard
                .entry(key)
                .or_insert_with(|| Arc::from(built.as_slice()));
        }
        Ok(built)
    }
}

impl Default for SyntheticMultiLodTileClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HttpClient for SyntheticMultiLodTileClient {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        if let Some(key) = parse_xyz_suffix(url, ".mlt") {
            self.record_mesh_request(key);
            return Self::cached_or_build(&self.mesh_cache, key, encode_city_mesh_tile);
        }
        if let Some(key) = parse_xyz_suffix(url, ".png") {
            if url.contains("/dem/") {
                return Self::cached_or_build(&self.dem_cache, key, encode_dem_png);
            }
            if url.contains("/ground/") {
                return Self::cached_or_build(&self.ground_cache, key, encode_ground_png);
            }
        }
        Err(SourceFetchError::not_found(url))
    }
}

fn parse_xyz_suffix(url: &str, ext: &str) -> Option<TileKey> {
    let clean = url.split(['?', '#']).next()?.strip_suffix(ext)?;
    let mut parts = clean.rsplit('/');
    let y = parts.next()?.parse::<u32>().ok()?;
    let x = parts.next()?.parse::<u32>().ok()?;
    let z = parts.next()?.parse::<u8>().ok()?;
    Some((z, x, y))
}

fn mix_u64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn tile_cell_seed(z: u8, x: u32, y: u32, cell: u32) -> u64 {
    let packed =
        (u64::from(z) << 56) ^ (u64::from(x) << 28) ^ (u64::from(y) << 8) ^ u64::from(cell);
    mix_u64(packed)
}

fn mlt_v2_cfg() -> EncoderConfig {
    EncoderConfig::from_profile(Profile::Native(Network::Cellular4G))
        .with_wire_version(WireVersion::V02)
}

struct BuildingGeometry {
    points: Vec<Point<i32>>,
    zs: Vec<i32>,
    tris: Vec<[u32; 3]>,
    parts: Vec<CompactString>,
    colors: Vec<CompactString>,
}

impl BuildingGeometry {
    fn new() -> Self {
        Self {
            points: Vec::new(),
            zs: Vec::new(),
            tris: Vec::new(),
            parts: Vec::new(),
            colors: Vec::new(),
        }
    }

    fn push_vert(&mut self, x: i32, y: i32, z: i32) {
        self.points.push(Point::new(x, y));
        self.zs.push(z);
    }

    fn push_tri(&mut self, tri: [u32; 3], part: &str, color: &str) {
        self.tris.push(tri);
        self.parts.push(part.into());
        self.colors.push(color.into());
    }

    fn push_box(&mut self, bounds: [i32; 4], z0: i32, z1: i32, wall: &str, roof: &str) {
        let [x0, y0, x1, y1] = bounds;
        let b = u32::try_from(self.points.len()).unwrap_or(0);
        for (px, py, pz) in [
            (x0, y1, z0),
            (x1, y1, z0),
            (x1, y0, z0),
            (x0, y0, z0),
            (x0, y1, z1),
            (x1, y1, z1),
            (x1, y0, z1),
            (x0, y0, z1),
        ] {
            self.push_vert(px, py, pz);
        }
        self.push_tri([b + 4, b + 5, b + 6], "roof", roof);
        self.push_tri([b + 4, b + 6, b + 7], "roof", roof);
        self.push_wall_ring(b, wall);
    }

    fn push_wall_ring(&mut self, b: u32, wall: &str) {
        for tri in [
            [b, b + 1, b + 5],
            [b, b + 5, b + 4],
            [b + 1, b + 2, b + 6],
            [b + 1, b + 6, b + 5],
            [b + 2, b + 3, b + 7],
            [b + 2, b + 7, b + 6],
            [b + 3, b, b + 4],
            [b + 3, b + 4, b + 7],
        ] {
            self.push_tri(tri, "wall", wall);
        }
    }

    fn push_gabled(&mut self, bounds: [i32; 4], z_eave: i32, z_ridge: i32, wall: &str, roof: &str) {
        let [x0, y0, x1, y1] = bounds;
        let xm = x0 + (x1 - x0) / 2;
        let b = u32::try_from(self.points.len()).unwrap_or(0);
        for (px, py, pz) in [
            (x0, y1, BASE_Z_M),
            (x1, y1, BASE_Z_M),
            (x1, y0, BASE_Z_M),
            (x0, y0, BASE_Z_M),
            (x0, y1, z_eave),
            (x1, y1, z_eave),
            (x1, y0, z_eave),
            (x0, y0, z_eave),
            (xm, y1, z_ridge),
            (xm, y0, z_ridge),
        ] {
            self.push_vert(px, py, pz);
        }
        self.push_wall_ring(b, wall);
        self.push_tri([b + 4, b + 5, b + 8], "wall", wall);
        self.push_tri([b + 6, b + 7, b + 9], "wall", wall);
        self.push_tri([b + 4, b + 8, b + 9], "roof", roof);
        self.push_tri([b + 4, b + 9, b + 7], "roof", roof);
        self.push_tri([b + 8, b + 5, b + 6], "roof", roof);
        self.push_tri([b + 8, b + 6, b + 9], "roof", roof);
    }

    fn push_spire(&mut self, bounds: [i32; 4], z_eave: i32, z_tip: i32, wall: &str, spire: &str) {
        let [x0, y0, x1, y1] = bounds;
        let xm = x0 + (x1 - x0) / 2;
        let ym = y0 + (y1 - y0) / 2;
        let b = u32::try_from(self.points.len()).unwrap_or(0);
        for (px, py, pz) in [
            (x0, y1, BASE_Z_M),
            (x1, y1, BASE_Z_M),
            (x1, y0, BASE_Z_M),
            (x0, y0, BASE_Z_M),
            (x0, y1, z_eave),
            (x1, y1, z_eave),
            (x1, y0, z_eave),
            (x0, y0, z_eave),
            (xm, ym, z_tip),
        ] {
            self.push_vert(px, py, pz);
        }
        self.push_wall_ring(b, wall);
        for tri in [
            [b + 4, b + 5, b + 8],
            [b + 5, b + 6, b + 8],
            [b + 6, b + 7, b + 8],
            [b + 7, b + 4, b + 8],
        ] {
            self.push_tri(tri, "spire", spire);
        }
    }
}

fn pick_palette<'a>(palette: &'a [&'a str], seed: u64, fallback: &'a str) -> &'a str {
    let idx = (seed as usize) % palette.len().max(1);
    palette.get(idx).copied().unwrap_or(fallback)
}

fn build_cell_geometry(z: u8, bounds: [i32; 4], seed: u64) -> BuildingGeometry {
    let mut geom = BuildingGeometry::new();
    let wall = pick_palette(&WALL_PALETTE, seed, "#c9bfb2");
    let roof = pick_palette(&ROOF_PALETTE, seed >> 8, "#b85e47");
    let spire = pick_palette(&SPIRE_PALETTE, seed >> 16, "#d8be73");
    if z <= 12 {
        let h = 18 + (seed % 65) as i32;
        geom.push_box(bounds, BASE_Z_M, h, wall, roof);
    } else if z <= 14 {
        let h = 16 + (seed % 96) as i32;
        if seed.is_multiple_of(4) {
            geom.push_gabled(bounds, h, h + 12, wall, roof);
        } else {
            geom.push_box(bounds, BASE_Z_M, h, wall, roof);
        }
    } else {
        match seed % 10 {
            0 => {
                let eave = 95 + ((seed >> 4) % 90) as i32;
                let tip = eave + 45 + ((seed >> 10) % 55) as i32;
                geom.push_spire(bounds, eave, tip, wall, spire);
            }
            1 | 2 => {
                let [x0, y0, x1, y1] = bounds;
                let pod = 24 + ((seed >> 4) % 28) as i32;
                let top = pod + 45 + ((seed >> 10) % 125) as i32;
                let ix = ((x1 - x0) / 5).max(8);
                let iy = ((y1 - y0) / 5).max(8);
                geom.push_box(bounds, BASE_Z_M, pod, wall, roof);
                geom.push_box([x0 + ix, y0 + iy, x1 - ix, y1 - iy], pod, top, wall, spire);
            }
            _ => {
                let eave = 14 + ((seed >> 4) % 42) as i32;
                let ridge = eave + 7 + ((seed >> 10) % 14) as i32;
                geom.push_gabled(bounds, eave, ridge, wall, roof);
            }
        }
    }
    geom
}

fn encode_city_mesh_tile((z, x, y): TileKey) -> Result<Vec<u8>, String> {
    let mut builder =
        TileLayer::builder("landmarks", TILE_EXTENT as u32).map_err(|e| format!("builder: {e}"))?;
    builder
        .set_meshes(ZAxis {
            step: ZStep::new(0).map_err(|e| format!("zstep: {e}"))?,
            mode: HeightMode::RelativeToGround,
        })
        .map_err(|e| format!("set_meshes: {e}"))?;
    let part_col = builder
        .add_scoped_m_value("part", PropKind::Str, MValueScope::Triangle)
        .map_err(|e| format!("part col: {e}"))?;
    let color_col = builder
        .add_scoped_m_value("color", PropKind::Str, MValueScope::Triangle)
        .map_err(|e| format!("color col: {e}"))?;
    let lod_col = builder
        .add_property("lod", PropKind::U8)
        .map_err(|e| format!("lod col: {e}"))?;

    let grid: i32 = if z <= 12 {
        4
    } else if z <= 14 {
        6
    } else {
        10
    };
    let cell = TILE_EXTENT / grid;
    let margin = (cell / 6).max(8);
    let mut id_counter = 1_u64;

    for gy in 0..grid {
        for gx in 0..grid {
            let cell_idx = (gy * grid + gx) as u32;
            let seed = tile_cell_seed(z, x, y, cell_idx);
            let inset_x = margin + ((seed >> 24) % 12) as i32;
            let inset_y = margin + ((seed >> 28) % 12) as i32;
            let x0 = gx * cell + inset_x;
            let y0 = gy * cell + inset_y;
            let x1 = ((gx + 1) * cell - inset_x).max(x0 + 16);
            let y1 = ((gy + 1) * cell - inset_y).max(y0 + 16);
            let geom = build_cell_geometry(z, [x0, y0, x1, y1], seed);
            let mut feat = builder.feature(Geometry::MultiPoint(MultiPoint::new(geom.points)));
            feat.id(Some(
                (tile_cell_seed(z, x, y, 0) & 0xffff_0000) | id_counter,
            ));
            feat.property(lod_col, PropValue::U8(Some(z)))
                .map_err(|e| format!("lod prop: {e}"))?
                .z(geom.zs)
                .map_err(|e| format!("z: {e}"))?
                .triangles(geom.tris)
                .map_err(|e| format!("tris: {e}"))?
                .m_value(part_col, MValue::Str(Some(geom.parts)))
                .map_err(|e| format!("part mv: {e}"))?
                .m_value(color_col, MValue::Str(Some(geom.colors)))
                .map_err(|e| format!("color mv: {e}"))?;
            feat.finish().map_err(|e| format!("finish feat: {e}"))?;
            id_counter += 1;
        }
    }
    builder
        .finish()
        .encode(mlt_v2_cfg())
        .map_err(|e| format!("encode mlt: {e}"))
}

fn rolling_hill_elevation_m(merc_x: f64, merc_y: f64) -> f64 {
    let tau = std::f64::consts::TAU;
    let broad = (merc_x * tau * 512.0).sin() * (merc_y * tau * 512.0).cos();
    let mid = ((merc_x + merc_y) * tau * 1024.0).sin();
    let fine = ((merc_x - merc_y) * tau * 2048.0).cos();
    let canyon = (merc_x * tau * 8192.0).sin() * (merc_y * tau * 8192.0).sin();
    (120.0 + 68.0 * broad + 30.0 * mid + 14.0 * fine + 10.0 * canyon).max(12.0)
}

fn terrarium_rgba(height_m: f64) -> Rgba<u8> {
    let enc = ((height_m + 32_768.0) * 256.0)
        .round()
        .clamp(0.0, 16_777_215.0) as u32;
    Rgba([(enc >> 16) as u8, (enc >> 8) as u8, enc as u8, 255])
}

fn encode_dem_png((z, x, y): TileKey) -> Result<Vec<u8>, String> {
    let scale = 2_f64.powi(i32::from(z));
    let inv = 1.0 / f64::from(DEM_SIZE);
    let img = RgbaImage::from_fn(DEM_SIZE, DEM_SIZE, |px, py| {
        let merc_x = (f64::from(x) + f64::from(px) * inv) / scale;
        let merc_y = (f64::from(y) + f64::from(py) * inv) / scale;
        terrarium_rgba(rolling_hill_elevation_m(merc_x, merc_y))
    });
    encode_png(&img)
}

fn encode_ground_png((z, x, y): TileKey) -> Result<Vec<u8>, String> {
    let seed = tile_cell_seed(z, x, y, 777);
    let img = RgbaImage::from_fn(GROUND_SIZE, GROUND_SIZE, |px, py| {
        let gx = px % 32;
        let gy = py % 32;
        if gx < 3 || gy < 3 {
            Rgba([112, 114, 118, 255])
        } else if ((px / 32) ^ (py / 32)).wrapping_add((seed & 3) as u32) % 5 == 0 {
            Rgba([124, 148, 112, 255])
        } else {
            Rgba([182, 176, 166, 255])
        }
    });
    encode_png(&img)
}

fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|e| format!("png encode: {e}"))?;
    Ok(out)
}
