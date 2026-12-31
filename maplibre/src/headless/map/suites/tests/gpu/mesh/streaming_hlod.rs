//! Offline headless GPU tests for atomic HLOD switchover, cluster culling/batching, and
//! high-speed multi-LOD flight with 2-cascade directional shadows.

use std::{
    io::Cursor,
    ops::Range,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    time::Duration,
};

use cgmath::Deg;
use geo_types::{Geometry, MultiPoint, Point};
use image::{ImageFormat, Rgba, RgbaImage};
use mlt_core::{
    compact_str::CompactString, HeightMode, MValue, MValueKey, MValueScope, PropKind, TileLayer,
    TileLayerBuilder, ZAxis, ZStep,
};

use super::fixtures::{base_mesh_style, mlt_v2_cfg, tile_point_lat_lon, tile_z15};
use crate::{
    background::BackgroundPlugin,
    coords::{LatLon, WorldTileCoords, ZoomLevel},
    headless::{
        create_headless_renderer, create_headless_renderer_with_loader,
        environment::HeadlessEnvironment,
        map::{
            readback,
            test_async::{run_async, yield_to_workers},
            HeadlessMap,
        },
        HeadlessPlugin,
    },
    io::{
        resource_loader::SharedLoader,
        source_client::{HttpClient, SourceFetchError},
    },
    map::{RenderPlugin, TerrainPlugin},
    mesh::MeshPlugin,
    plugin::Plugin,
    projection::ProjectionType,
    raster::{DefaultRasterTransferables, RasterPlugin},
    render::{settings::RendererSettings, shadow::ShadowConfig, view_state::CameraOptions},
    style::Style,
    terrain::DefaultDemTransferables,
    vector::{DefaultVectorTransferables, VectorPlugin},
};

type TestResult<T = ()> = Result<T, String>;
type Geom = (Vec<Point<i32>>, Vec<i32>, Vec<[u32; 3]>, Vec<CompactString>);
const SIZE: u32 = 128;
const SKY: [u8; 3] = [0x2e, 0x5d, 0x8f];

fn make_box([x0, y0, x1, y1]: [i32; 4], (z0, z1): (i32, i32), color: &str, b: u32) -> Geom {
    let (mut pts, mut zs) = (Vec::with_capacity(8), Vec::with_capacity(8));
    for z in [z0, z1] {
        for (x, y) in [(x0, y1), (x1, y1), (x1, y0), (x0, y0)] {
            pts.push(Point::new(x, y));
            zs.push(z);
        }
    }
    let mut tris = vec![[b + 4, b + 5, b + 6], [b + 4, b + 6, b + 7]];
    for i in 0..4_u32 {
        let n = (i + 1) % 4;
        tris.extend([[b + i, b + n, b + 4 + n], [b + i, b + 4 + n, b + 4 + i]]);
    }
    (pts, zs, tris, vec![color.into(); 10])
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn new_builder(mode: HeightMode, color: bool) -> TestResult<(TileLayerBuilder, Option<MValueKey>)> {
    let mut b = TileLayer::builder("landmarks", 4096).map_err(err)?;
    let step = ZStep::new(0).map_err(err)?;
    b.set_meshes(ZAxis { step, mode }).map_err(err)?;
    let col = color
        .then(|| b.add_scoped_m_value("color", PropKind::Str, MValueScope::Triangle))
        .transpose()
        .map_err(err)?;
    Ok((b, col))
}

fn finish_feat(b: &mut TileLayerBuilder, col: Option<MValueKey>, id: u64, g: Geom) -> TestResult {
    let mut f = b.feature(Geometry::MultiPoint(MultiPoint::new(g.0)));
    f.id(Some(id));
    if !g.1.is_empty() {
        f.z(g.1).map_err(err)?;
    }
    f.triangles(g.2).map_err(err)?;
    if let Some(c) = col {
        f.m_value(c, MValue::Str(Some(g.3))).map_err(err)?;
    }
    f.finish().map_err(err)
}

fn encode_one(color: Option<&str>) -> TestResult<Arc<[u8]>> {
    let (mut b, col) = new_builder(HeightMode::Absolute, color.is_some())?;
    let g = color.map_or_else(Default::default, |c| {
        make_box([0, 0, 4096, 4096], (0, 30), c, 0)
    });
    finish_feat(&mut b, col, 1, g)?;
    b.finish().encode(mlt_v2_cfg()).map(Arc::from).map_err(err)
}

fn encode_grid(grid: i32, mode: HeightMode, split: bool) -> TestResult<Vec<u8>> {
    const COLORS: [&str; 6] = [
        "#d95f43", "#4ca673", "#e6b84c", "#8f65b8", "#d47ea1", "#5ba3a3",
    ];
    let (mut b, col) = new_builder(mode, true)?;
    let (cell, pad) = (4096 / grid, (4096 / grid / 6).max(12));
    let (mut mp, mut mz, mut mt, mut mc) = (vec![], vec![], vec![], vec![]);
    for ci in 0..(grid * grid) {
        let (gx, gy, idx) = (ci % grid, ci / grid, ci as usize);
        let c = COLORS.get(idx % COLORS.len()).copied().unwrap_or("#d95f43");
        let (x0, y0) = (gx * cell + pad, gy * cell + pad);
        let rect = [x0, y0, (gx + 1) * cell - pad, (gy + 1) * cell - pad];
        let z1 = 20 + ((idx * 17) % 75) as i32;
        let g = make_box(rect, (0, z1), c, if split { 0 } else { mp.len() as u32 });
        if split {
            finish_feat(&mut b, col, (idx + 1) as u64, g)?;
        } else {
            mp.extend(g.0);
            mz.extend(g.1);
            mt.extend(g.2);
            mc.extend(g.3);
        }
    }
    if !split {
        finish_feat(&mut b, col, 1, (mp, mz, mt, mc))?;
    }
    b.finish().encode(mlt_v2_cfg()).map_err(|e| e.to_string())
}

async fn make_map(
    mut style: Style,
    loader: Option<SharedLoader>,
    tight: bool,
    terrain: bool,
    headless: bool,
) -> TestResult<HeadlessMap> {
    let start = u32::from(terrain);
    for (idx, layer) in style.layers.iter_mut().enumerate() {
        layer.index = idx as u32 + start;
    }
    let s = RendererSettings {
        tight_tile_requests: tight,
        ..Default::default()
    };
    let (kernel, renderer) = match loader {
        Some(l) => create_headless_renderer_with_loader(SIZE, SIZE, s, l).await,
        None => create_headless_renderer(SIZE, SIZE, None).await,
    }
    .map_err(err)?;
    let mut plugins: Vec<Box<dyn Plugin<HeadlessEnvironment>>> = vec![
        Box::new(RenderPlugin),
        Box::new(BackgroundPlugin),
        Box::<VectorPlugin<DefaultVectorTransferables>>::default(),
        Box::<MeshPlugin<DefaultVectorTransferables>>::default(),
    ];
    if terrain {
        plugins.push(Box::<RasterPlugin<DefaultRasterTransferables>>::default());
        plugins.push(Box::<TerrainPlugin<DefaultDemTransferables>>::default());
    }
    if headless {
        plugins.push(Box::new(HeadlessPlugin::new(false).preserve_tile_sources()));
    }
    HeadlessMap::new(style, renderer, kernel, plugins).map_err(|e| e.to_string())
}

#[derive(Clone)]
struct GatedHlodClient {
    parent: (String, Arc<[u8]>),
    children: [(String, Arc<[u8]>); 4],
    gate_tx: tokio::sync::watch::Sender<u8>,
    served: Arc<AtomicU8>,
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait::async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait::async_trait)]
impl HttpClient for GatedHlodClient {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        if url.ends_with(&self.parent.0) {
            return Ok(self.parent.1.to_vec());
        }
        for (idx, (suffix, bytes)) in self.children.iter().enumerate() {
            if url.ends_with(suffix) {
                let bit = 1_u8 << idx;
                let mut rx = self.gate_tx.subscribe();
                while (*rx.borrow() & bit) == 0 {
                    if rx.changed().await.is_err() {
                        return Err(SourceFetchError::not_found(url));
                    }
                }
                self.served.fetch_or(bit, Ordering::SeqCst);
                return Ok(bytes.to_vec());
            }
        }
        Err(SourceFetchError::not_found(url))
    }
}

fn read_rgba(map: &HeadlessMap) -> TestResult<Vec<u8>> {
    let tex = map.head_texture().ok_or("missing head texture")?;
    readback::read_blocking(map, tex, wgpu::TextureAspect::All).map_err(|e| e.to_string())
}

fn region_counts(px: &[u8], xs: Range<usize>, ys: Range<usize>) -> [usize; 5] {
    let (mut rc, mut gc, mut bc, mut yc, mut bg) = (0, 0, 0, 0, 0);
    for y in ys {
        for x in xs.clone() {
            let off = (y * SIZE as usize + x) * 4;
            let Some(&[r, g, b]) = px.get(off..off + 3) else {
                continue;
            };
            rc += usize::from(r > 100 && g < 45 && b < 45);
            gc += usize::from(g > 100 && r < 45 && b < 45);
            bc += usize::from(b > 100 && r < 45 && g < 45);
            yc += usize::from(r > 100 && g > 100 && b < 45);
            bg += usize::from(r < 25 && g < 25 && b < 25);
        }
    }
    [rc, gc, bc, yc, bg]
}

async fn wait_for(
    map: &mut HeadlessMap,
    rounds: usize,
    mut p: impl FnMut(&[u8]) -> bool,
) -> TestResult<Vec<u8>> {
    let mut px = Vec::new();
    for _ in 0..rounds {
        map.frame_input_mut().timestamp += Duration::from_millis(16);
        map.run_frame().map_err(|e| e.to_string())?;
        px = read_rgba(map)?;
        if p(&px) {
            return Ok(px);
        }
        yield_to_workers(Duration::from_millis(10)).await;
    }
    Ok(px)
}

fn quadrants_switched(px: &[u8]) -> bool {
    let [rn, gn, ..] = region_counts(px, 8..54, 8..54);
    let [re, _, be, ..] = region_counts(px, 74..120, 8..54);
    let [rs, _, _, ys, _] = region_counts(px, 8..54, 74..120);
    let [rq, _, _, _, bq] = region_counts(px, 74..120, 74..120);
    rn == 0 && gn > 1500 && re == 0 && be > 1500 && rs == 0 && ys > 1500 && rq == 0 && bq > 1500
}

#[test]
fn hlod_atomic_switchover_waits_for_all_children_and_handles_empty() -> TestResult {
    run_async(async {
        let parent = WorldTileCoords::from((8192, 8192, ZoomLevel::new(14)));
        let center = tile_point_lat_lon(parent, 2048.0, 2048.0);
        let suf = |x: i32, y: i32, z: u8| format!("/{z}/{x}/{y}.mlt");
        let (gate_tx, _rx) = tokio::sync::watch::channel(0_u8);
        let served = Arc::new(AtomicU8::new(0));
        let client = GatedHlodClient {
            parent: (suf(8192, 8192, 14), encode_one(Some("#ff0000"))?),
            children: [
                (suf(16384, 16384, 15), encode_one(Some("#00ff00"))?),
                (suf(16385, 16384, 15), encode_one(Some("#0000ff"))?),
                (suf(16384, 16385, 15), encode_one(Some("#ffff00"))?),
                (suf(16385, 16385, 15), encode_one(None)?),
            ],
            gate_tx: gate_tx.clone(),
            served: served.clone(),
        };
        let paint = serde_json::json!({"mesh-color": ["to-color", ["get", "color"], "#888888"]});
        let mut style = base_mesh_style(false, false, "#080808", paint);
        (style.center, style.zoom) = (Some([center.longitude, center.latitude]), Some(14.0));
        let mut map = make_map(style, Some(SharedLoader::new(client)), true, false, false).await?;
        let full = |px: &[u8]| region_counts(px, 8..120, 8..120);
        let init = wait_for(
            &mut map,
            200,
            |p| matches!(full(p), [r, .., 0] if r > 11_000),
        )
        .await?;
        assert!(matches!(full(&init), [r, ..] if r > 11_000));
        map.jump_to(CameraOptions {
            center: Some(center),
            zoom: Some(15.0),
            ..Default::default()
        })
        .map_err(err)?;
        let send = |m| gate_tx.send(m).map_err(|_| "gate closed".to_owned());
        let sm = || served.load(Ordering::SeqCst);
        for mask in [0b0001_u8, 0b0011_u8, 0b0111_u8] {
            send(mask)?;
            let _ = wait_for(&mut map, 150, |_| (sm() & mask) == mask).await?;
            let [r, g, b, y, bg] = full(&wait_for(&mut map, 12, |_| false).await?);
            assert!(r > 11_000 && g == 0 && b == 0 && y == 0 && bg == 0);
        }
        send(0b1111_u8)?;
        let px = wait_for(&mut map, 600, quadrants_switched).await?;
        let q = |x, y| region_counts(&px, x, y);
        let (nw, ne) = (q(8..54, 8..54), q(74..120, 8..54));
        let (sw, se) = (q(8..54, 74..120), q(74..120, 74..120));
        assert!(
            quadrants_switched(&px),
            "s={:#b} {nw:?} {ne:?} {sw:?} {se:?}",
            sm()
        );
        Ok(())
    })
}

async fn render_tile_128(
    bytes: Box<[u8]>,
    coords: WorldTileCoords,
    c: LatLon,
) -> TestResult<(Vec<u8>, u32)> {
    let paint = serde_json::json!({"mesh-color": ["to-color", ["get", "color"], "#888888"]});
    let mut style = base_mesh_style(false, false, "#1a2838", paint);
    (style.center, style.zoom, style.pitch) =
        (Some([c.longitude, c.latitude]), Some(15.35), Some(52.0));
    let mut map = make_map(style, None, false, false, true).await?;
    let layers = &map.context().style.layers;
    let layer = layers.iter().find(|l| l.type_ == "mesh");
    let layer = layer.ok_or("missing mesh layer")?.clone();
    let tile = map.process_tile_at(bytes, &layer, coords, ProjectionType::Mercator);
    map.render_tile(tile.map_err(err)?).map_err(err)?;
    map.run_frame().map_err(err)?;
    Ok((read_rgba(&map)?, map.last_frame_stats().draws))
}

#[test]
fn mesh_cluster_culling_and_batching_reduce_draws_with_pixel_parity() -> TestResult {
    run_async(async {
        let coords = tile_z15();
        let center = tile_point_lat_lon(coords, 1300.0, 2048.0);
        let multi = encode_grid(6, HeightMode::Absolute, true)?.into_boxed_slice();
        let merged = encode_grid(6, HeightMode::Absolute, false)?.into_boxed_slice();
        let (multi_px, draws) = render_tile_128(multi, coords, center).await?;
        let (merged_px, _) = render_tile_128(merged, coords, center).await?;
        assert!(draws > 0 && draws < 36, "draws={draws}");
        let (mut mm, mut black, mut non_bg) = (0_usize, 0_usize, 0_usize);
        let (mc, sc) = (multi_px.as_chunks::<4>().0, merged_px.as_chunks::<4>().0);
        for (&[ar, ag, ab, _], &[br, bg, bb, _]) in mc.iter().zip(sc) {
            black += usize::from(ar < 6 && ag < 6 && ab < 6);
            let nbg = ar.abs_diff(0x1a) > 8 || ag.abs_diff(0x28) > 8 || ab.abs_diff(0x38) > 8;
            non_bg += usize::from(nbg);
            mm += usize::from(ar.abs_diff(br).max(ag.abs_diff(bg)).max(ab.abs_diff(bb)) > 4);
        }
        assert!(
            black == 0 && non_bg > 800 && mm == 0,
            "{black}/{non_bg}/{mm}"
        );
        Ok(())
    })
}

fn parse_xyz(url: &str, ext: &str) -> Option<(u8, u32, u32)> {
    let mut it = url.split(['?', '#']).next()?.strip_suffix(ext)?.rsplit('/');
    let (y, x) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    Some((it.next()?.parse().ok()?, x, y))
}

#[derive(Clone)]
struct MiniCityClient;

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait::async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait::async_trait)]
impl HttpClient for MiniCityClient {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        if let Some((z, _, _)) = parse_xyz(url, ".mlt") {
            let grid = if z >= 15 { 6 } else { 4 };
            return encode_grid(grid, HeightMode::RelativeToGround, true)
                .map_err(|e| SourceFetchError::temporary(std::io::Error::other(e)));
        }
        let Some((z, x, y)) = parse_xyz(url, ".png") else {
            return Err(SourceFetchError::not_found(url));
        };
        let img = if url.contains("/dem/") {
            let s = 2_f64.powi(i32::from(z));
            RgbaImage::from_fn(64, 64, |px, py| {
                let mx = (f64::from(x) + f64::from(px) / 64.0) / s;
                let my = (f64::from(y) + f64::from(py) / 64.0) / s;
                let w = (mx * std::f64::consts::TAU * 512.0).sin()
                    * (my * std::f64::consts::TAU * 512.0).cos();
                let enc = ((110.0 + 45.0 * w + 32_768.0) * 256.0).round() as u32;
                Rgba([(enc >> 16) as u8, (enc >> 8) as u8, enc as u8, 255])
            })
        } else {
            RgbaImage::from_pixel(32, 32, Rgba([170, 165, 152, 255]))
        };
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .map_err(|e| SourceFetchError::temporary(std::io::Error::other(e)))?;
        Ok(out)
    }
}

fn lower_half_metrics(px: &[u8]) -> (f64, usize, f64, bool) {
    let Some(lower) = px.get((SIZE as usize / 2) * SIZE as usize * 4..) else {
        return (1.0, 0, 0.0, true);
    };
    let [sr, sg, sb] = SKY;
    let (mut sky, mut black, mut row_sky, mut seam) = (0_usize, 0_usize, 0_usize, false);
    let (mut min_l, mut max_l, mut total) = (255.0_f64, 0.0_f64, 0_usize);
    for (idx, &[r, g, b, _]) in lower.as_chunks::<4>().0.iter().enumerate() {
        let is_sky = r.abs_diff(sr) <= 8 && g.abs_diff(sg) <= 8 && b.abs_diff(sb) <= 8;
        sky += usize::from(is_sky);
        row_sky += usize::from(is_sky);
        if (idx + 1) % SIZE as usize == 0 {
            seam |= row_sky >= SIZE as usize / 2;
            row_sky = 0;
        }
        black += usize::from(r < 6 && g < 6 && b < 6);
        let luma = (f64::from(r) + f64::from(g) + f64::from(b)) / 3.0;
        (min_l, max_l, total) = (min_l.min(luma), max_l.max(luma), total + 1);
    }
    (sky as f64 / total.max(1) as f64, black, max_l - min_l, seam)
}

#[test]
fn high_speed_flight_with_shadows_has_no_black_holes_or_seams() -> TestResult {
    run_async(async {
        let style: Style = serde_json::from_value(serde_json::json!({
            "version": 8, "state": {"sun_pos": {"default": [1.5, 70.0, 64.0]}},
            "light": {"anchor": "map", "position": ["global-state", "sun_pos"]},
            "center": [0.015, 0.015], "zoom": 12.5, "pitch": 55.0,
            "sources": {
                "dem": {"type": "raster-dem", "tiles": ["https://t.invalid/dem/{z}/{x}/{y}.png"],
                    "tileSize": 256, "encoding": "terrarium", "minzoom": 10, "maxzoom": 15},
                "ground": {"type": "raster", "tiles": ["https://t.invalid/ground/{z}/{x}/{y}.png"],
                    "tileSize": 256, "minzoom": 10, "maxzoom": 16},
                "city": {"type": "vector", "tiles": ["https://t.invalid/mesh/{z}/{x}/{y}.mlt"],
                    "minzoom": 11, "maxzoom": 16}
            },
            "terrain": {"source": "dem"},
            "layers": [
                {"id": "bg", "type": "background", "paint": {"background-color": "#2e5d8f"}},
                {"id": "ground", "type": "raster", "source": "ground"},
                {"id": "city", "type": "mesh", "source": "city", "source-layer": "landmarks",
                    "paint": {"mesh-color": ["to-color", ["get", "color"], "#c8bfb2"]}}
            ]
        }))
        .map_err(|e| e.to_string())?;
        let loader = SharedLoader::new(MiniCityClient);
        let mut map = make_map(style, Some(loader), false, true, false).await?;
        map.set_max_pitch(Deg(88.0));
        map.set_shadow_config(ShadowConfig {
            enabled: true,
            resolution: 512,
            max_distance_m: 1_400.0,
            ..Default::default()
        });
        let warm = wait_for(&mut map, 200, |p| {
            let m = lower_half_metrics(p);
            m.0 < 0.01 && m.2 > 35.0
        })
        .await?;
        assert!(lower_half_metrics(&warm).0 < 0.01, "warmup stayed blank");
        let (mut saw_shadow, mut max_spread) = (false, 0.0_f64);
        for step in 0..12_usize {
            let t = step as f64 / 11.0;
            let (zoom, pitch) = if step < 4 {
                let d = step as f64 / 3.0;
                (12.5 + 3.1 * d, 55.0 + 23.0 * d)
            } else {
                (15.4 + 0.4 * ((step - 4) as f64 / 7.0), 78.0)
            };
            map.jump_to(CameraOptions {
                center: Some(LatLon::new(0.015 + 0.0012 * t, 0.015 + 0.0008 * t)),
                zoom: Some(zoom),
                pitch: Some(Deg(pitch)),
                bearing: Some(Deg(25.0 + 20.0 * t)),
                ..Default::default()
            })
            .map_err(err)?;
            map.set_global_state("sun_pos", serde_json::json!([1.5, 70.0 + 180.0 * t, 66.0]));
            map.frame_input_mut().timestamp += Duration::from_millis(200);
            let px = wait_for(&mut map, 100, |p| lower_half_metrics(p).0 < 0.01).await?;
            let (sky, black, spread, seam) = lower_half_metrics(&px);
            saw_shadow |= map.shadow_pass_executed_last_frame();
            max_spread = max_spread.max(spread);
            assert!(sky < 0.01 && !seam && black == 0, "step {step}: {sky:.3}");
        }
        assert!(saw_shadow && max_spread > 35.0);
        Ok(())
    })
}
