//! `catalogue.json`: the sheets of a per-sheet publication, for clients choosing what to fetch.

use std::{fs::File, io::Read, path::Path};

use maplibre_chartpack::format::PackMetadata;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{error::BuildError, options::Options};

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
pub fn entry(path: &Path, meta: &PackMetadata) -> Result<Entry, BuildError> {
    let check = |reason: &str| BuildError::PackCheck {
        path: path.to_owned(),
        reason: reason.to_owned(),
    };
    let chart = meta
        .charts
        .first()
        .ok_or_else(|| check("sheet pack without a chart"))?;
    let mut hasher = Sha256::new();
    let mut file = File::open(path).map_err(BuildError::io("opening", path))?;
    let mut buffer = vec![0u8; 1 << 20];
    let mut bytes = 0u64;
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(BuildError::io("reading", path))?;
        if n == 0 {
            break;
        }
        hasher.update(buffer.get(..n).ok_or_else(|| check("read past buffer"))?);
        bytes += n as u64;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| check("sheet file name"))?;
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
pub fn write(path: &Path, options: &Options, mut sheets: Vec<Entry>) -> Result<(), BuildError> {
    sheets.sort_by(|a, b| a.id.cmp(&b.id));
    let provenance = options.provenance_json()?;
    let document = serde_json::json!({
        "format": "chartpack-catalogue",
        "version": 1,
        "title": options.title(),
        "body": options.body(),
        "provenance": provenance,
        "sheets": sheets,
    });
    let mut text =
        serde_json::to_string_pretty(&document).map_err(|source| BuildError::JsonWrite {
            path: path.to_owned(),
            source,
        })?;
    text.push('\n');
    std::fs::write(path, text).map_err(BuildError::io("writing", path))?;
    Ok(())
}
