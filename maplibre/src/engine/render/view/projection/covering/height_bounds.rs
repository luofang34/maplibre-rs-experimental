//! Per-source observed 3D elevation bounds widening tile culling frustums for raised geometry.

use rustc_hash::FxHashMap;

/// Tracks `(min_m, max_m)` heights reported by GeoJSON `heightMode` indices and uploaded 3D tiles.
#[derive(Default, Clone, Debug)]
pub struct SourceHeightBounds {
    by_source: FxHashMap<String, (f64, f64)>,
}

impl SourceHeightBounds {
    /// Expands the recorded range for `source` to include `[min_m, max_m]`.
    pub fn record(&mut self, source: &str, min_m: f64, max_m: f64) {
        if !min_m.is_finite() || !max_m.is_finite() {
            return;
        }
        let (lo, hi) = (min_m.min(max_m), min_m.max(max_m));
        if let Some(entry) = self.by_source.get_mut(source) {
            entry.0 = entry.0.min(lo);
            entry.1 = entry.1.max(hi);
        } else {
            self.by_source.insert(source.to_owned(), (lo, hi));
        }
    }

    /// Returns the union `(min_m, max_m)` across all tracked sources, if any.
    pub fn global_bounds(&self) -> Option<(f64, f64)> {
        let mut iter = self.by_source.values().copied();
        let mut acc = iter.next()?;
        for (lo, hi) in iter {
            acc.0 = acc.0.min(lo);
            acc.1 = acc.1.max(hi);
        }
        Some(acc)
    }
}
