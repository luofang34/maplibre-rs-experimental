//! `catalogue.json`: the sheets of a per-sheet publication, for clients choosing what to fetch.

use std::{fs::File, io::Read, path::Path};

use anyhow::{Context, Result};
use maplibre_chartpack::format::PackMetadata;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::options::Options;

/// One sheet file.
#[derive(Serialize)]
pub struct Entry {
    id: String,
    name: String,
    file: String,
    bytes: u64,
    sha256: String,
    bounds_deg: [f64; 4],
    max_zoom: u8,
}

/// The catalogue entry of the single-sheet pack at `path`.
pub fn entry(path: &Path, meta: &PackMetadata) -> Result<Entry> {
    let chart = meta.charts.first().context("sheet pack without a chart")?;
    let mut hasher = Sha256::new();
    let mut file = File::open(path)?;
    let mut buffer = vec![0u8; 1 << 20];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(buffer.get(..n).context("read past buffer")?);
        bytes += n as u64;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("sheet file name")?;
    Ok(Entry {
        id: chart.id.clone(),
        name: chart.name.clone(),
        file: file_name.to_owned(),
        bytes,
        sha256: format!("{:x}", hasher.finalize()),
        bounds_deg: chart.bounds_deg,
        max_zoom: meta.max_zoom,
    })
}

/// Writes the catalogue, sheets sorted by id so the bytes depend only on the sheets.
pub fn write(path: &Path, options: &Options, mut sheets: Vec<Entry>) -> Result<()> {
    sheets.sort_by(|a, b| a.id.cmp(&b.id));
    let provenance: serde_json::Value = match options.provenance() {
        Some(p) => serde_json::from_str(&std::fs::read_to_string(p)?)?,
        None => serde_json::Value::Null,
    };
    let document = serde_json::json!({
        "format": "chartpack-catalogue",
        "version": 1,
        "title": options.title(),
        "body": options.body(),
        "provenance": provenance,
        "sheets": sheets,
    });
    let mut text = serde_json::to_string_pretty(&document)?;
    text.push('\n');
    std::fs::write(path, text)?;
    Ok(())
}
