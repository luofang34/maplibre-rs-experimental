//! Drape resolutions that follow the pixels a tile covers on screen.

use rustc_hash::FxHashMap;

use super::{TerrainResources, MIN_DRAPE_SIZE};
use crate::coords::WorldTileCoords;

/// Edge in pixels above which only the tiles that need it most get their resolution.
const LARGE_PX: u32 = 1024;
/// Tiles of a view that may ask for more than [`LARGE_PX`].
const MOST_LARGE: usize = if cfg!(target_arch = "wasm32") { 6 } else { 12 };

/// What decides the resolution of a tile's drape.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TileDetail {
    /// Screen pixels the tile's edge spans at its nearest point.
    pub(crate) screen_px: f64,
    /// Pixels its imagery has along the edge; `None` when vector layers, which have no pixels
    /// of their own, are drawn into the drape.
    pub(crate) source_px: Option<f64>,
}

impl TileDetail {
    /// The next power of two that enlarges the drape by no more than half an octave on screen,
    /// and holds no more pixels than its imagery, with grow/shrink hysteresis against `prev`.
    fn edge_px_with_hysteresis(self, prev: Option<u32>, largest: u32) -> u32 {
        let floor = MIN_DRAPE_SIZE.min(largest);
        let wanted = self.screen_px * std::f64::consts::FRAC_1_SQRT_2;
        let (wanted, cap) = match self.source_px {
            Some(source) => {
                let source_cap = (source.ceil() as u32)
                    .min(largest)
                    .checked_next_power_of_two()
                    .unwrap_or(largest)
                    .min(largest)
                    .max(floor);
                (wanted.min(source), source_cap)
            }
            None => (wanted, largest),
        };
        let target = (wanted.ceil() as u32)
            .min(cap)
            .checked_next_power_of_two()
            .unwrap_or(cap)
            .min(cap)
            .max(floor);
        let Some(cur) = prev.filter(|&p| p > 0) else {
            return target;
        };
        let cur = cur.min(cap).max(floor);
        if target == cur {
            return cur;
        }
        if target > cur {
            if wanted > f64::from(cur) * 1.25 {
                target
            } else {
                cur
            }
        } else if wanted <= f64::from(cur) * 0.45 {
            target
        } else {
            cur
        }
    }
}

/// Computes the drape edge for each tile into `out`, reusing `large_scratch`.
/// `flags` carries `(freeze_existing, cap_by_steep_pitch_rank)`.
pub(super) fn edges_into(
    details: &[TileDetail],
    prev_edges: &[Option<u32>],
    largest: u32,
    (freeze_existing, cap_by_steep_pitch_rank): (bool, bool),
    out: &mut Vec<u32>,
    large_scratch: &mut Vec<(f64, usize)>,
) {
    out.clear();
    out.reserve(details.len().saturating_sub(out.capacity()));
    for (idx, detail) in details.iter().enumerate() {
        let prev = prev_edges.get(idx).copied().flatten();
        let edge = if freeze_existing && let Some(cur) = prev.filter(|&p| p > 0) {
            cur.min(largest)
        } else {
            let cap = if cap_by_steep_pitch_rank {
                super::drapes::tier_drape_size_for(largest, idx, (false, false, true))
            } else {
                largest
            };
            detail.edge_px_with_hysteresis(prev, cap)
        };
        out.push(edge);
    }
    large_scratch.clear();
    for (idx, (detail, &edge)) in details.iter().zip(out.iter()).enumerate() {
        if edge > LARGE_PX {
            let frozen = freeze_existing
                && prev_edges
                    .get(idx)
                    .copied()
                    .flatten()
                    .is_some_and(|p| p > 0);
            let priority = if frozen {
                f64::INFINITY
            } else {
                detail.screen_px
            };
            large_scratch.push((priority, idx));
        }
    }
    large_scratch.sort_by(|left, right| right.0.total_cmp(&left.0));
    for &(_, idx) in large_scratch.iter().skip(MOST_LARGE) {
        let frozen = freeze_existing
            && prev_edges
                .get(idx)
                .copied()
                .flatten()
                .is_some_and(|p| p > 0);
        if !frozen && let Some(edge) = out.get_mut(idx) {
            *edge = LARGE_PX;
        }
    }
}

/// The drape edge each tile of a view wants.
#[cfg(test)]
pub(super) fn edges(details: &[TileDetail], largest: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut large = Vec::new();
    edges_into(details, &[], largest, (false, false), &mut out, &mut large);
    out
}

/// The largest edge a drape keeps. Drapes sized by their tile's pixels shrink again once they
/// are more than twice as large as wanted, so that a flight leaves no trail of large ones.
fn most_edge(wanted: Option<u32>, drape_size: u32) -> u32 {
    wanted.map_or(drape_size, |edge| edge.saturating_mul(2).min(drape_size))
}

impl TerrainResources {
    /// Sets the detail of the active view's tiles using caller-owned scratch buffers and
    /// applying hysteresis against prior selected or resident drape edges.
    /// `flags` carries `(freeze_existing, cap_by_steep_pitch_rank)`.
    pub(crate) fn set_tile_details_with_scratch(
        &mut self,
        tiles: &[WorldTileCoords],
        details: &[TileDetail],
        (prev_scratch, edges_scratch): (&mut Vec<Option<u32>>, &mut Vec<u32>),
        large_scratch: &mut Vec<(f64, usize)>,
        flags: (bool, bool),
    ) {
        prev_scratch.clear();
        prev_scratch.reserve(tiles.len().saturating_sub(prev_scratch.capacity()));
        for &coords in tiles {
            prev_scratch.push(
                self.on_screen_edges
                    .get(&coords)
                    .copied()
                    .or_else(|| self.drape_edge_px_including_parked(coords)),
            );
        }
        edges_into(
            details,
            prev_scratch,
            self.drape_size,
            flags,
            edges_scratch,
            large_scratch,
        );
        let unchanged = self.on_screen_edges.len() == tiles.len()
            && tiles
                .iter()
                .zip(edges_scratch.iter())
                .all(|(coords, &edge)| self.on_screen_edges.get(coords) == Some(&edge));
        if unchanged {
            return;
        }
        self.on_screen_edges.clear();
        self.on_screen_edges
            .extend(tiles.iter().copied().zip(edges_scratch.iter().copied()));
    }

    /// The edge the tile's drape wants for the pixels it covers, when those are known.
    pub(crate) fn on_screen_edge_px(&self, coords: WorldTileCoords) -> Option<u32> {
        self.on_screen_edges.get(&coords).copied()
    }

    /// The largest edge the tile's drape keeps.
    pub(super) fn most_edge_px(&self, coords: WorldTileCoords) -> u32 {
        most_edge(self.on_screen_edge_px(coords), self.drape_size)
    }
}

/// Drape edges by tile, for the active view.
pub(super) type OnScreenEdges = FxHashMap<WorldTileCoords, u32>;

#[cfg(test)]
mod tests {
    use super::{
        super::resize::{tier_edge, DrapeTier},
        edges, most_edge, TileDetail, MOST_LARGE,
    };

    fn vector(screen_px: f64) -> TileDetail {
        TileDetail {
            screen_px,
            source_px: None,
        }
    }

    #[test]
    fn a_drape_follows_the_pixels_of_its_tile_and_not_its_place() {
        let tiles = [40.0, 300.0, 700.0, 1400.0, 1500.0, 9000.0].map(vector);
        assert_eq!(edges(&tiles, 2048), [256, 256, 512, 1024, 2048, 2048]);
    }

    #[test]
    fn a_drape_stays_within_the_size_of_the_map() {
        assert_eq!(edges(&[0.0, f64::INFINITY].map(vector), 1024), [256, 1024]);
        assert_eq!(edges(&[vector(9000.0)], 128), [128]);
    }

    #[test]
    fn a_drape_holds_no_more_pixels_than_its_imagery() {
        let imagery = |source_px| TileDetail {
            screen_px: 9000.0,
            source_px: Some(source_px),
        };
        let tiles = [32.0, 512.0, 1024.0, 4096.0].map(imagery);
        assert_eq!(edges(&tiles, 2048), [256, 512, 1024, 2048]);
    }

    #[test]
    fn a_drape_drawn_for_any_tier_is_one_its_tile_keeps() {
        for wanted in [None, Some(256), Some(512), Some(1024), Some(2048)] {
            for rank in [0, 4, 8, 14, 18, 36] {
                for flags in 0..8 {
                    let tier = DrapeTier {
                        rank,
                        prefetch: flags & 1 != 0,
                        tight_memory: flags & 2 != 0,
                        steep_pitch: flags & 4 != 0,
                    };
                    let drawn = tier_edge(wanted, 2048, tier);
                    assert!(
                        drawn <= most_edge(wanted, 2048),
                        "{drawn} px for {wanted:?} at {rank}, {flags}"
                    );
                }
            }
        }
    }

    #[test]
    fn short_memory_never_enlarges_a_drape() {
        let tight = DrapeTier {
            rank: 0,
            prefetch: false,
            tight_memory: true,
            steep_pitch: false,
        };
        assert_eq!(tier_edge(Some(256), 2048, tight), 256);
        assert_eq!(tier_edge(Some(2048), 2048, tight), 1024);
        assert_eq!(tier_edge(None, 2048, tight), 1024);
    }

    #[test]
    fn only_the_tiles_that_need_it_most_get_the_largest_drapes() {
        let tiles: Vec<_> = (0..40)
            .map(|tile| vector(2000.0 + f64::from(tile)))
            .collect();
        let edges = edges(&tiles, 2048);
        assert!(edges
            .iter()
            .rev()
            .take(MOST_LARGE)
            .all(|edge| *edge == 2048));
        assert!(edges
            .iter()
            .rev()
            .skip(MOST_LARGE)
            .all(|edge| *edge == 1024));
    }

    #[test]
    fn hysteresis_prevents_thrashing_across_pow2_boundaries_and_respects_source_cap() {
        let sqrt2 = std::f64::consts::SQRT_2;
        assert_eq!(
            vector(1200.0 * sqrt2).edge_px_with_hysteresis(Some(1024), 2048),
            1024
        );
        assert_eq!(
            vector(1281.0 * sqrt2).edge_px_with_hysteresis(Some(1024), 2048),
            2048
        );
        assert_eq!(
            vector(960.0 * sqrt2).edge_px_with_hysteresis(Some(2048), 2048),
            2048
        );
        assert_eq!(
            vector(920.0 * sqrt2).edge_px_with_hysteresis(Some(2048), 2048),
            1024
        );
        let raster_256 = TileDetail {
            screen_px: 4000.0,
            source_px: Some(256.0),
        };
        assert_eq!(raster_256.edge_px_with_hysteresis(Some(1024), 2048), 256);
    }

    #[test]
    fn edges_into_reuses_scratch_buffers_with_hysteresis() {
        let sqrt2 = std::f64::consts::SQRT_2;
        let mut out = Vec::new();
        let mut large = Vec::new();
        super::edges_into(
            &[vector(1200.0 * sqrt2), vector(960.0 * sqrt2)],
            &[Some(1024), Some(2048)],
            2048,
            (false, false),
            &mut out,
            &mut large,
        );
        assert_eq!(out, [1024, 2048]);
    }

    #[test]
    fn freeze_existing_prevents_mid_zoom_resizes() {
        let mut out = Vec::new();
        let mut large = Vec::new();
        super::edges_into(
            &[vector(4000.0), vector(4000.0), vector(700.0)],
            &[Some(512), Some(2048), None],
            2048,
            (true, false),
            &mut out,
            &mut large,
        );
        assert_eq!(out, [512, 2048, 512]);
    }

    #[test]
    fn steep_pitch_rank_cap_never_enlarges_beyond_tier() {
        let mut details = vec![vector(4000.0); 20];
        if let Some(d) = details.get_mut(1) {
            *d = vector(300.0);
        }
        let mut out = Vec::new();
        let mut large = Vec::new();
        super::edges_into(&details, &[], 2048, (false, true), &mut out, &mut large);
        assert_eq!(out.first().copied(), Some(1024));
        assert_eq!(out.get(1).copied(), Some(256));
        assert_eq!(out.get(18).copied(), Some(512));
        assert_eq!(out.get(19).copied(), Some(512));
    }
}
