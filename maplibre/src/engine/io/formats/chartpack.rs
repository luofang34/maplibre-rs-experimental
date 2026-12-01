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
    resample::{plan, render, DecodedTiles, OutputTile},
};
use rustc_hash::FxHashMap;
use thiserror::Error;

use crate::io::source_client::{
    ByteRange, HttpClient, HttpRequest, NetworkStatus, SourceFetchError,
};

mod cache;

use self::cache::DecodedCache;

const SCHEME: &str = "chartpack://";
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

struct Opened {
    meta: PackMetadata,
    index: Vec<u8>,
}

/// Renders tiles out of chart packs, keeping each pack's metadata and recently decoded tiles.
#[derive(Clone, Default)]
pub struct ChartpackReader {
    packs: Arc<Mutex<FxHashMap<String, Arc<Opened>>>>,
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

    async fn open<C: HttpClient>(
        &self,
        ctx: &Request<'_, C>,
    ) -> Result<Arc<Opened>, SourceFetchError> {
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
        let opened = Arc::new(Opened {
            meta: PackMetadata::parse(json).map_err(|e| failed(ctx.archive, e))?,
            index: index.to_vec(),
        });
        crate::util::sync::lock_unpoisoned(&self.packs)
            .insert(ctx.archive.to_owned(), opened.clone());
        Ok(opened)
    }

    async fn stored_tile<C: HttpClient>(
        &self,
        ctx: &Request<'_, C>,
        opened: &Opened,
        key: TileKey,
    ) -> Result<Arc<[u8]>, SourceFetchError> {
        if let Some(found) = self.decoded.get(ctx.archive, key) {
            return Ok(found);
        }
        let chart = opened
            .meta
            .charts
            .get(key.chart as usize)
            .ok_or_else(|| failed(ctx.archive, "tile names a missing chart"))?;
        let at = key
            .entry_index(&opened.meta)
            .filter(|i| (i + 1) * ENTRY_BYTES <= opened.index.len() as u64)
            .ok_or_else(|| failed(ctx.archive, format!("no index entry for {key:?}")))?;
        let entry = IndexEntry::parse(&opened.index, at).map_err(|e| failed(ctx.archive, e))?;
        let payload = if entry.len == 0 {
            Vec::new()
        } else {
            range(ctx, entry.offset, u64::from(entry.len)).await?
        };
        let side = chart.tile_size as usize;
        let transparent = chart.transparent_index;
        let decoded = crate::io::cpu_work::run_cpu_bound(move || {
            let mut out = vec![0u8; side * side];
            maplibre_chartpack::codec::decode_tile(&entry, &payload, transparent, &mut out)
                .map(|()| Arc::<[u8]>::from(out))
        })
        .await
        .map_err(|e| failed(ctx.archive, e))?
        .map_err(|e| failed(ctx.archive, e))?;
        self.decoded.insert(ctx.archive, key, decoded.clone());
        Ok(decoded)
    }

    async fn tile<C: HttpClient>(
        &self,
        ctx: &Request<'_, C>,
        opened: &Arc<Opened>,
        z: u8,
        x: u32,
        y: u32,
    ) -> Result<Vec<u8>, SourceFetchError> {
        let output = OutputTile {
            z,
            x,
            y,
            size: TILE_PIXELS,
        };
        let plans = plan(&opened.meta, &output);
        let keys: Vec<TileKey> = plans.iter().flat_map(|p| p.tiles()).collect();
        let loaded =
            futures::future::join_all(keys.iter().map(|key| self.stored_tile(ctx, opened, *key)))
                .await;
        let mut tiles = DecodedTiles::with_capacity(keys.len());
        for (key, tile) in keys.into_iter().zip(loaded) {
            tiles.insert(key, tile?);
        }
        let opened = opened.clone();
        crate::io::cpu_work::run_cpu_bound(move || {
            render(&opened.meta, &output, &plans, &tiles).map_or_else(Vec::new, |rgba| {
                super::raw_rgba::encode(TILE_PIXELS, TILE_PIXELS, &rgba)
            })
        })
        .await
        .map_err(|e| failed(ctx.archive, e))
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
        "maxzoom": meta.max_zoom.saturating_add(1),
        "bounds": [west.max(-180.0), south.max(-85.0511), east.min(180.0), north.min(85.0511)],
        "tileSize": TILE_PIXELS,
    });
    let mut out = Vec::with_capacity(512);
    crate::util::json::write_json_bytes(&document, &mut out);
    out
}

#[cfg(test)]
mod tests;
