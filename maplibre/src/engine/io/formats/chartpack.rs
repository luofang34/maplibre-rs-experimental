//! Raster tiles rendered from chart packs.
//!
//! A chart pack keeps every chart sheet on its own published grid as palette indices (see
//! [`maplibre_chartpack`]). A source names a pack as `chartpack://<pack URL>`; that URL answers
//! with TileJSON, and `chartpack://<pack URL>/{z}/{x}/{y}` answers with a tile resampled from the
//! charts that cover it. The pack's header, metadata and index are read once; stored tiles are
//! read with range requests, decoded once and kept in a bounded cache, so neighbouring output
//! tiles share their source tiles. Tiles come back as [`super::raw_rgba`] bodies and skip image
//! decoding.

use std::sync::{Arc, Mutex};

use maplibre_chartpack::{
    format::{Header, IndexEntry, PackMetadata, TileKey, ENTRY_BYTES, HEADER_BYTES},
    resample::{plan, render, useful_size, DecodedTiles, OutputTile},
};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;
use thiserror::Error;

use crate::io::source_client::{
    ByteRange, HttpClient, HttpRequest, NetworkStatus, SourceFetchError,
};

mod cache;
mod scheme;

use self::cache::DecodedCache;
pub use self::scheme::ChartpackSchemeHandler;

const SCHEME: &str = "chartpack://";
const MIN_USEFUL_TILE_PIXELS: u32 = 128;
/// Edge length of rendered tiles; styles set `tileSize` to choose their on-screen density.
pub const TILE_PIXELS: u32 = 512;

/// What a `chartpack://` URL asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChartpackUrl {
    /// The pack's TileJSON.
    Archive(String),
    /// One rendered tile.
    Tile {
        /// The pack's own URL.
        archive: String,
        /// Zoom.
        z: u8,
        /// Column.
        x: u32,
        /// Row.
        y: u32,
    },
}

impl ChartpackUrl {
    /// Reads a `chartpack://` URL; any other URL is `None`.
    pub fn parse(url: &str) -> Option<Self> {
        let rest = url.strip_prefix(SCHEME)?;
        let mut parts = rest.rsplitn(4, '/');
        let tile = (|| {
            let y = parts.next()?.parse().ok()?;
            let x = parts.next()?.parse().ok()?;
            let z = parts.next()?.parse().ok()?;
            Some((parts.next()?.to_owned(), z, x, y))
        })();
        Some(match tile {
            Some((archive, z, x, y)) => Self::Tile { archive, z, x, y },
            None => Self::Archive(rest.to_owned()),
        })
    }
}

/// A pack could not be read.
#[derive(Error, Debug)]
#[error("cannot read chart pack {archive}: {reason}")]
pub struct ChartpackError {
    /// The pack's URL.
    pub archive: String,
    /// Why.
    pub reason: String,
}

fn failed(archive: &str, reason: impl ToString) -> SourceFetchError {
    SourceFetchError(Box::new(ChartpackError {
        archive: archive.to_owned(),
        reason: reason.to_string(),
    }))
}

struct SinglePack {
    archive: String,
    meta: PackMetadata,
    index: Vec<u8>,
}

struct ChartSource {
    pack: Arc<SinglePack>,
    local_chart: u32,
}

struct Opened {
    meta: PackMetadata,
    sources: Vec<ChartSource>,
}

/// Renders tiles out of chart packs, keeping each pack's metadata and recently decoded tiles.
#[derive(Clone, Default)]
pub struct ChartpackReader {
    packs: Arc<Mutex<FxHashMap<String, Arc<SinglePack>>>>,
    sets: Arc<Mutex<FxHashMap<String, Arc<Opened>>>>,
    decoded: Arc<DecodedCache>,
}

struct Request<'a, C> {
    client: &'a C,
    base: &'a HttpRequest,
    status: NetworkStatus,
    archive: &'a str,
}

async fn range<C: HttpClient>(
    ctx: &Request<'_, C>,
    offset: u64,
    length: u64,
) -> Result<Vec<u8>, SourceFetchError> {
    let mut sub = ctx.base.clone();
    sub.url = ctx.archive.to_owned();
    sub.range = Some(ByteRange { offset, length });
    ctx.client.fetch_request_with_status(&sub, ctx.status).await
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ChartsetManifest {
    Object { packs: Vec<String> },
    Array(Vec<String>),
}

fn is_chartset_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.ends_with(".chartset")
}

fn parse_chartset_manifest(archive: &str, bytes: &[u8]) -> Result<Vec<String>, SourceFetchError> {
    let parsed: ChartsetManifest = serde_json::from_slice(bytes).map_err(|e| failed(archive, e))?;
    let urls = match parsed {
        ChartsetManifest::Object { packs } | ChartsetManifest::Array(packs) => packs,
    };
    if urls.is_empty() {
        return Err(failed(archive, "chart set manifest lists no packs"));
    }
    Ok(urls)
}

fn single_opened(pack: Arc<SinglePack>) -> Arc<Opened> {
    let sources = (0..pack.meta.charts.len())
        .filter_map(|idx| u32::try_from(idx).ok())
        .map(|local_chart| ChartSource {
            pack: pack.clone(),
            local_chart,
        })
        .collect();
    Arc::new(Opened {
        meta: pack.meta.clone(),
        sources,
    })
}

fn merge_packs(
    archive: &str,
    packs: Vec<Arc<SinglePack>>,
) -> Result<Arc<Opened>, SourceFetchError> {
    let first = packs
        .first()
        .cloned()
        .ok_or_else(|| failed(archive, "chart set manifest lists no packs"))?;
    let mut merged = first.meta.clone();
    merged.charts.clear();
    let mut sources = Vec::new();
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut min_zoom = u8::MAX;
    let mut max_zoom = 0u8;

    for pack in packs {
        if pack.meta.body != first.meta.body {
            return Err(failed(
                archive,
                format!(
                    "chart packs must map one body: {} and {}",
                    first.meta.body.name, pack.meta.body.name
                ),
            ));
        }
        bounds[0] = bounds[0].min(pack.meta.bounds_deg[0]);
        bounds[1] = bounds[1].min(pack.meta.bounds_deg[1]);
        bounds[2] = bounds[2].max(pack.meta.bounds_deg[2]);
        bounds[3] = bounds[3].max(pack.meta.bounds_deg[3]);
        min_zoom = min_zoom.min(pack.meta.min_zoom);
        max_zoom = max_zoom.max(pack.meta.max_zoom);
        for (idx, chart) in pack.meta.charts.iter().enumerate() {
            let local_chart =
                u32::try_from(idx).map_err(|_| failed(archive, "chart index exceeds u32"))?;
            merged.charts.push(chart.clone());
            sources.push(ChartSource {
                pack: pack.clone(),
                local_chart,
            });
        }
    }
    if merged.charts.is_empty() {
        return Err(failed(archive, "chart set contains no charts"));
    }
    merged.bounds_deg = bounds;
    merged.min_zoom = min_zoom;
    merged.max_zoom = max_zoom;
    Ok(Arc::new(Opened {
        meta: merged,
        sources,
    }))
}

struct PendingTile {
    merged_key: TileKey,
    archive: String,
    local_key: TileKey,
    entry: IndexEntry,
    side: usize,
    transparent: Option<u8>,
}

impl ChartpackReader {
    /// Answers a `chartpack://` request through `client`'s range requests, forwarding `base`'s
    /// headers and cache policy.
    pub async fn fetch_with_context<C: HttpClient>(
        &self,
        client: &C,
        base: &HttpRequest,
        status: NetworkStatus,
        request: ChartpackUrl,
    ) -> Result<Vec<u8>, SourceFetchError> {
        let (archive, tile) = match request {
            ChartpackUrl::Archive(archive) => (archive, None),
            ChartpackUrl::Tile { archive, z, x, y } => (archive, Some((z, x, y))),
        };
        let ctx = Request {
            client,
            base,
            status,
            archive: &archive,
        };
        let opened = self.open(&ctx).await?;
        match tile {
            None => Ok(tile_json(&opened.meta, &archive)),
            Some((z, x, y)) => self.tile(&ctx, &opened, z, x, y).await,
        }
    }

    async fn open_single<C: HttpClient>(
        &self,
        ctx: &Request<'_, C>,
    ) -> Result<Arc<SinglePack>, SourceFetchError> {
        if let Some(found) = crate::util::sync::lock_unpoisoned(&self.packs).get(ctx.archive) {
            return Ok(found.clone());
        }
        let header = Header::parse(&range(ctx, 0, HEADER_BYTES).await?)
            .map_err(|e| failed(ctx.archive, e))?;
        let (offset, length) = header.tail_range();
        let tail = range(ctx, offset, length).await?;
        let split = usize::try_from(header.metadata_len).map_err(|e| failed(ctx.archive, e))?;
        let (json, index) = tail
            .split_at_checked(split)
            .ok_or_else(|| failed(ctx.archive, "metadata runs past the file"))?;
        let pack = Arc::new(SinglePack {
            archive: ctx.archive.to_owned(),
            meta: PackMetadata::parse(json).map_err(|e| failed(ctx.archive, e))?,
            index: index.to_vec(),
        });
        crate::util::sync::lock_unpoisoned(&self.packs)
            .insert(ctx.archive.to_owned(), pack.clone());
        Ok(pack)
    }

    async fn open<C: HttpClient>(
        &self,
        ctx: &Request<'_, C>,
    ) -> Result<Arc<Opened>, SourceFetchError> {
        if !is_chartset_url(ctx.archive) {
            return Ok(single_opened(self.open_single(ctx).await?));
        }
        if let Some(found) = crate::util::sync::lock_unpoisoned(&self.sets).get(ctx.archive) {
            return Ok(found.clone());
        }
        let mut req = ctx.base.clone();
        req.url = ctx.archive.to_owned();
        req.range = None;
        let manifest_bytes = ctx
            .client
            .fetch_request_with_status(&req, ctx.status)
            .await?;
        let pack_urls = parse_chartset_manifest(ctx.archive, &manifest_bytes)?;
        let packs = crate::util::async_join::try_join_all_concurrent(
            pack_urls
                .iter()
                .map(|pack_url| async move {
                    let pack_ctx = Request {
                        client: ctx.client,
                        base: ctx.base,
                        status: ctx.status,
                        archive: pack_url,
                    };
                    self.open_single(&pack_ctx).await
                })
                .collect(),
        )
        .await?;
        let opened = merge_packs(ctx.archive, packs)?;
        crate::util::sync::lock_unpoisoned(&self.sets)
            .insert(ctx.archive.to_owned(), opened.clone());
        Ok(opened)
    }

    fn collect_pending_tiles(
        &self,
        archive: &str,
        opened: &Opened,
        plans: &[maplibre_chartpack::resample::ChartPlan],
    ) -> Result<(DecodedTiles, Vec<PendingTile>), SourceFetchError> {
        let mut seen = FxHashSet::default();
        let mut keys = Vec::new();
        for chart_plan in plans {
            for key in chart_plan.tiles() {
                if seen.insert(key) {
                    keys.push(key);
                }
            }
        }
        let mut tiles = DecodedTiles::with_capacity(keys.len());
        let mut pending = Vec::new();
        for key in keys {
            let source = opened
                .sources
                .get(key.chart as usize)
                .ok_or_else(|| failed(archive, "tile names a missing chart"))?;
            let local_key = TileKey {
                chart: source.local_chart,
                ..key
            };
            if let Some(found) = self.decoded.get(&source.pack.archive, local_key) {
                tiles.insert(key, found);
                continue;
            }
            let chart = source
                .pack
                .meta
                .charts
                .get(source.local_chart as usize)
                .ok_or_else(|| failed(&source.pack.archive, "tile names a missing chart"))?;
            let at = local_key
                .entry_index(&source.pack.meta)
                .filter(|i| (i + 1) * ENTRY_BYTES <= source.pack.index.len() as u64)
                .ok_or_else(|| {
                    failed(
                        &source.pack.archive,
                        format!("no index entry for {local_key:?}"),
                    )
                })?;
            let entry = IndexEntry::parse(&source.pack.index, at)
                .map_err(|e| failed(&source.pack.archive, e))?;
            pending.push(PendingTile {
                merged_key: key,
                archive: source.pack.archive.clone(),
                local_key,
                entry,
                side: chart.tile_size as usize,
                transparent: chart.transparent_index,
            });
        }
        Ok((tiles, pending))
    }

    async fn tile<C: HttpClient>(
        &self,
        ctx: &Request<'_, C>,
        opened: &Arc<Opened>,
        z: u8,
        x: u32,
        y: u32,
    ) -> Result<Vec<u8>, SourceFetchError> {
        let mut output = OutputTile {
            z,
            x,
            y,
            size: TILE_PIXELS,
        };
        let edge = useful_size(&opened.meta, &output, MIN_USEFUL_TILE_PIXELS);
        output.size = edge;
        let plans = plan(&opened.meta, &output);
        if plans.is_empty() {
            return Ok(Vec::new());
        }
        let (mut tiles, pending) = self.collect_pending_tiles(ctx.archive, opened, &plans)?;

        let payloads: Vec<Vec<u8>> = crate::util::async_join::try_join_all_concurrent(
            pending
                .iter()
                .map(|item| async move {
                    if item.entry.len == 0 {
                        Ok(Vec::new())
                    } else {
                        let pack_ctx = Request {
                            client: ctx.client,
                            base: ctx.base,
                            status: ctx.status,
                            archive: &item.archive,
                        };
                        range(&pack_ctx, item.entry.offset, u64::from(item.entry.len)).await
                    }
                })
                .collect(),
        )
        .await?;

        let archive = ctx.archive.to_owned();
        let opened = opened.clone();
        let decoded_cache = self.decoded.clone();
        crate::io::cpu_work::run_cpu_bound(move || -> Result<Vec<u8>, ChartpackError> {
            for (item, payload) in pending.into_iter().zip(payloads) {
                let mut out = vec![0u8; item.side * item.side];
                maplibre_chartpack::codec::decode_tile(
                    &item.entry,
                    &payload,
                    item.transparent,
                    &mut out,
                )
                .map_err(|e| ChartpackError {
                    archive: item.archive.clone(),
                    reason: e.to_string(),
                })?;
                let decoded = Arc::<[u8]>::from(out);
                decoded_cache.insert(&item.archive, item.local_key, decoded.clone());
                tiles.insert(item.merged_key, decoded);
            }
            Ok(render(&opened.meta, &output, &plans, &tiles)
                .map_or_else(Vec::new, |rgba| super::raw_rgba::encode(edge, edge, &rgba)))
        })
        .await
        .map_err(|e| failed(ctx.archive, e))?
        .map_err(|e| failed(&archive, e))
    }
}

fn tile_json(meta: &PackMetadata, archive: &str) -> Vec<u8> {
    let [west, south, east, north] = meta.bounds_deg;
    let document = serde_json::json!({
        "tilejson": "3.0.0",
        "name": meta.title,
        "attribution": meta.attribution,
        "tiles": [format!("{SCHEME}{archive}/{{z}}/{{x}}/{{y}}")],
        "minzoom": meta.min_zoom,
        "maxzoom": meta.max_zoom,
        "bounds": [west.max(-180.0), south.max(-85.0511), east.min(180.0), north.min(85.0511)],
        "tileSize": TILE_PIXELS,
    });
    let mut out = Vec::with_capacity(512);
    crate::util::json::write_json_bytes(&document, &mut out);
    out
}

#[cfg(test)]
mod tests;
