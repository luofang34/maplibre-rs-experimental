//! The per-frame steps of [`ChartpackLayer::prepare`]: which tiles the view wants, which to
//! queue, and which resident tiles stand in for those still loading.

use std::{collections::HashSet, sync::atomic::Ordering};

use maplibre_chartpack::format::TileKey;

use super::{collect_stand_ins_with, metres_per_pixel, select, ChartpackLayer, ViewEstimate};
use crate::custom_layer::CustomLayerContext;

impl ChartpackLayer {
    /// Whether the pack maps the map's body; logs once when it does not.
    pub(super) fn maps_body_of(&mut self, ctx: &CustomLayerContext<'_>) -> bool {
        let globe_radius = f64::from(ctx.projection.radius_meters);
        let pack_radius = self.loader.meta.body.mean_radius_m;
        if (pack_radius / globe_radius - 1.0).abs() <= 0.01 {
            return true;
        }
        if !self.wrong_body_reported {
            tracing::error!(
                pack = %self.loader.meta.body.name,
                pack_radius,
                globe_radius,
                "chart pack maps another body than the map; not drawing it"
            );
            self.wrong_body_reported = true;
        }
        false
    }

    /// Tiles the view wants, on the globe or the flat map.
    pub(super) fn wanted_tiles(&self, ctx: &CustomLayerContext<'_>) -> Vec<TileKey> {
        if ctx.projection.transition > 0.0 {
            return select::visible_tiles_globe(&self.loader.meta, ctx);
        }
        let view = ViewEstimate::new(
            (ctx.center.latitude, ctx.center.longitude),
            (
                metres_per_pixel(ctx),
                f64::from(ctx.projection.radius_meters),
            ),
            ctx.viewport,
            (ctx.pitch_deg, ctx.bearing_deg),
        );
        select::visible_tiles(&self.loader.meta, &view)
    }

    pub(super) fn record_progress(&self, wanted: &[TileKey]) {
        let resident = wanted
            .iter()
            .filter(|k| self.tiles.contains_key(k) || self.loader.queue.failed(k))
            .count();
        self.progress.wanted.store(
            u32::try_from(wanted.len()).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        self.progress.resident.store(
            u32::try_from(resident).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
    }

    /// Queues wanted tiles not yet resident or waiting, and every chart's coarsest level so
    /// a stand-in exists for any tile still loading.
    pub(super) fn queue_missing(&mut self, wanted: &[TileKey]) {
        let waiting: HashSet<TileKey> = self.ready.iter().map(|t| t.key).collect();
        let mut want_queue: Vec<TileKey> = wanted
            .iter()
            .filter(|k| !self.tiles.contains_key(k) && !waiting.contains(k))
            .copied()
            .collect();
        let mut queued_or_wanted: HashSet<TileKey> = want_queue.iter().copied().collect();
        let mut seen_charts: HashSet<u32> = HashSet::new();
        for &k in wanted {
            if !seen_charts.insert(k.chart) {
                continue;
            }
            for overview in self.coarsest_tiles(k.chart) {
                if !self.tiles.contains_key(&overview)
                    && !waiting.contains(&overview)
                    && queued_or_wanted.insert(overview)
                {
                    want_queue.push(overview);
                }
            }
        }
        self.loader.want(want_queue);
    }

    /// Every tile of `chart`'s coarsest level.
    fn coarsest_tiles(&self, chart: u32) -> Vec<TileKey> {
        let Some(chart_meta) = self.loader.meta.charts.get(chart as usize) else {
            return Vec::new();
        };
        let Some(level) = chart_meta
            .levels
            .len()
            .checked_sub(1)
            .and_then(|l| u8::try_from(l).ok())
        else {
            return Vec::new();
        };
        let Some(level_meta) = chart_meta.levels.get(usize::from(level)) else {
            return Vec::new();
        };
        (0..level_meta.rows)
            .flat_map(|row| {
                (0..level_meta.cols).map(move |col| TileKey {
                    chart,
                    level,
                    col,
                    row,
                })
            })
            .collect()
    }

    /// Resident tiles to draw for `wanted`, coarse first within each chart, marked used.
    pub(super) fn stand_in_draws(&mut self, wanted: Vec<TileKey>, opacity: f32) -> Vec<TileKey> {
        let mut draws: Vec<TileKey> = Vec::with_capacity(wanted.len());
        let mut seen_draws: HashSet<TileKey> = HashSet::with_capacity(wanted.len());
        let is_resident = |k: TileKey| self.tiles.contains_key(&k);
        for key in wanted {
            collect_stand_ins_with(
                &self.loader.meta,
                &is_resident,
                key,
                opacity,
                &mut draws,
                &mut seen_draws,
            );
        }
        draws.sort_by_key(|k| (k.chart, std::cmp::Reverse(k.level)));
        for key in &draws {
            if let Some(tile) = self.tiles.get_mut(key) {
                tile.last_used = self.clock;
            }
        }
        draws
    }
}
