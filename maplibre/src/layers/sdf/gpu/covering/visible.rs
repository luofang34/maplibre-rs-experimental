use std::hash::{Hash, Hasher};

use super::SymbolCovering;
use crate::{style::Style, tcs::world::World};

pub(super) fn visible_symbols_band(
    style: &Style,
    zoom: f64,
) -> (u64, Vec<crate::style::StyleLayerId>, f64, f64) {
    let indices = style.cached_symbol_layer_indices();
    let mut hasher = rustc_hash::FxHasher::default();
    let mut ids = Vec::with_capacity(indices.len());
    let mut band_lo = f64::NEG_INFINITY;
    let mut band_hi = f64::INFINITY;
    for &idx in indices.iter() {
        let Some(layer) = style.layers.get(idx) else {
            continue;
        };
        if layer.is_hidden() {
            continue;
        }
        if let Some(minzoom) = layer.minzoom
            && minzoom > 0.0
        {
            if zoom >= minzoom {
                band_lo = band_lo.max(minzoom);
            } else {
                band_hi = band_hi.min(minzoom);
            }
        }
        if let Some(maxzoom) = layer.maxzoom {
            if zoom < maxzoom {
                band_hi = band_hi.min(maxzoom);
            } else {
                band_lo = band_lo.max(maxzoom);
            }
        }
        if layer.is_visible_at(zoom) {
            idx.hash(&mut hasher);
            ids.push(layer.layer_id());
        }
    }
    (hasher.finish(), ids, band_lo, band_hi)
}

pub(super) fn compute_visible_symbols(
    style: &Style,
    zoom: f64,
) -> (u64, Vec<crate::style::StyleLayerId>) {
    let (hash, ids, _, _) = visible_symbols_band(style, zoom);
    (hash, ids)
}

#[inline]
pub(super) fn visible_key_matches(key: Option<(u64, f64, f64)>, style_rev: u64, zoom: f64) -> bool {
    matches!(key, Some((rev, lo, hi)) if rev == style_rev && zoom >= lo && zoom < hi)
}

pub(super) fn sync_visible_symbols(world: &mut World, style: &Style, zoom: f64) -> u64 {
    let style_rev = style.revision();
    if let Some(covering) = world.resources.get::<SymbolCovering>()
        && visible_key_matches(covering.visible_key, style_rev, zoom)
    {
        return covering.visible_hash;
    }
    let (hash, ids, band_lo, band_hi) = visible_symbols_band(style, zoom);
    if let Some(covering) = world.resources.get_mut::<SymbolCovering>() {
        covering.visible_key = Some((style_rev, band_lo, band_hi));
        covering.visible_hash = hash;
        covering.visible_ids = ids;
    }
    hash
}
