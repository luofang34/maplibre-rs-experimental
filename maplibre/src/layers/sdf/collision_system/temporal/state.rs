//! Per-symbol fade and placement tracking state across tile replacements.

use std::{
    hash::{Hash, Hasher},
    time::Duration,
};

use rustc_hash::FxHasher;

use super::FadeRamp;
use crate::{
    coords::WorldTileCoords,
    sdf::{Feature, SymbolLayerData},
};

#[derive(Clone)]
pub(super) struct State {
    text: String,
    id: Option<u64>,
    position: [f64; 2],
    is_line: bool,
    line_bounds: Option<[f64; 4]>,
    zoom: u8,
    ramp: [FadeRamp; 2],
    target: [bool; 2],
    last_seen: Duration,
    claimed: u64,
    claimed_by: WorldTileCoords,
    /// The variable anchor the text was last placed with.
    anchor: Option<usize>,
}

fn initial_ramp(visible: bool, now_ms: f32, immediate: bool) -> FadeRamp {
    let tgt = if visible { 1.0 } else { 0.0 };
    FadeRamp {
        start: if immediate { tgt } else { 0.0 },
        target: tgt,
        start_time_ms: if visible { now_ms } else { 0.0 },
    }
}

fn immediate_ramp(visible: bool, now_ms: f32) -> FadeRamp {
    if visible {
        FadeRamp {
            start: 1.0,
            target: 1.0,
            start_time_ms: now_ms,
        }
    } else {
        FadeRamp::default()
    }
}

fn wrapped_dx(a: f64, b: f64) -> f64 {
    (a - b + 0.5).rem_euclid(1.0) - 0.5
}

pub(super) fn tile_scale(z: u8) -> f64 {
    2_f64.powi(i32::from(z))
}

impl State {
    pub(super) fn new_for_target(
        layer: &SymbolLayerData,
        feature: &Feature,
        target: [bool; 2],
        now: Duration,
        now_ms: f32,
        immediate: bool,
        claimed: u64,
    ) -> Self {
        let ramp = target.map(|visible| initial_ramp(visible, now_ms, immediate));
        Self {
            text: feature.str.clone(),
            id: feature.data.id,
            position: position(layer.coords, feature),
            is_line: feature.line.is_some(),
            line_bounds: feature
                .line
                .as_ref()
                .and_then(|line| line_world_bounds(layer.coords, line)),
            zoom: u8::from(layer.coords.z),
            ramp,
            target,
            last_seen: now,
            claimed,
            claimed_by: layer.coords,
            anchor: None,
        }
    }

    #[inline]
    pub(super) fn is_target_visible(&self) -> bool {
        self.target[0] || self.target[1]
    }

    #[inline]
    pub(super) fn is_claimed_in_frame(&self, frame: u64) -> bool {
        self.claimed == frame
    }

    #[inline]
    pub(super) fn is_claimed_by_tile(&self, frame: u64, tile: WorldTileCoords) -> bool {
        self.claimed == frame && self.claimed_by == tile
    }

    #[inline]
    pub(super) fn ramps(&self) -> [FadeRamp; 2] {
        self.ramp
    }

    #[inline]
    pub(super) fn anchor(&self) -> Option<usize> {
        self.anchor
    }

    pub(super) fn update_anchor(
        &mut self,
        anchor: Option<usize>,
        now_ms: f32,
        fade_duration_ms: f32,
    ) {
        if anchor.is_some() || self.ramp[0].at(now_ms, fade_duration_ms) <= 0.0 {
            self.anchor = anchor;
        }
    }

    pub(super) fn touch_and_is_retained(
        &mut self,
        prev_frame: u64,
        touched: Duration,
        now: Duration,
        retention: Duration,
    ) -> bool {
        if self.claimed == prev_frame && touched > self.last_seen {
            self.last_seen = touched;
        }
        now.saturating_sub(self.last_seen) < retention
    }

    pub(super) fn claim_for_frame(
        &mut self,
        target: [bool; 2],
        now: Duration,
        frame: u64,
        tile: WorldTileCoords,
        feature: &Feature,
    ) {
        self.target = target;
        self.last_seen = now;
        self.claimed = frame;
        self.claimed_by = tile;
        self.position = position(tile, feature);
        self.is_line = feature.line.is_some();
        self.line_bounds = feature
            .line
            .as_ref()
            .and_then(|line| line_world_bounds(tile, line));
        self.zoom = u8::from(tile.z);
    }

    pub(super) fn matches(&self, tile: WorldTileCoords, feature: &Feature) -> bool {
        if self.text != feature.str || self.is_line != feature.line.is_some() {
            return false;
        }
        let point = position(tile, feature);
        let min_scale = tile_scale(self.zoom.min(u8::from(tile.z)));
        if !self.is_line || tile == self.claimed_by {
            if self.id != feature.data.id {
                return false;
            }
            let tolerance = 8.0 / (4096.0 * min_scale);
            let dx = wrapped_dx(point[0], self.position[0]);
            return dx.abs() <= tolerance && (point[1] - self.position[1]).abs() <= tolerance;
        }
        if self.id != feature.data.id && (self.zoom == u8::from(tile.z) || self.text.is_empty()) {
            return false;
        }
        let anchor_tol = 0.35 / min_scale;
        let dx = wrapped_dx(point[0], self.position[0]);
        if dx.abs() <= anchor_tol && (point[1] - self.position[1]).abs() <= anchor_tol {
            return true;
        }
        let incoming_bounds = feature
            .line
            .as_ref()
            .and_then(|line| line_world_bounds(tile, line));
        let margin = 64.0 / (4096.0 * min_scale);
        line_bounds_overlap(self.line_bounds, incoming_bounds, margin)
    }

    #[inline]
    pub(super) fn is_active(&self) -> bool {
        self.target[0] || self.target[1] || !self.ramp[0].is_hidden() || !self.ramp[1].is_hidden()
    }

    #[inline]
    pub(super) fn overlaps_tile(
        &self,
        tile: WorldTileCoords,
        center_x: f64,
        center_y: f64,
        half_span: f64,
    ) -> bool {
        if self.claimed_by == tile {
            return true;
        }
        let dx = wrapped_dx(self.position[0], center_x);
        let dy = self.position[1] - center_y;
        dx.abs() <= half_span && dy.abs() <= half_span
    }

    pub(super) fn rebase_settled(&mut self) {
        for ramp in &mut self.ramp {
            ramp.start = ramp.target;
            ramp.start_time_ms = 0.0;
        }
    }

    pub(super) fn reanchor_if_started_since(
        &mut self,
        epoch_frame: u64,
        epoch_start_ms: f32,
        commit_ms: f32,
        fade_duration_ms: f32,
    ) -> f32 {
        if self.claimed != epoch_frame || fade_duration_ms <= 0.0 {
            return 0.0;
        }
        let mut max_until = 0.0_f32;
        for ramp in &mut self.ramp {
            if (ramp.start - ramp.target).abs() > f32::EPSILON
                && ramp.start_time_ms >= epoch_start_ms
            {
                ramp.start_time_ms = commit_ms;
                max_until = max_until.max(commit_ms + fade_duration_ms);
            }
        }
        max_until
    }

    pub(super) fn update_ramps(
        &mut self,
        target: [bool; 2],
        now_ms: f32,
        fade_duration_ms: f32,
    ) -> f32 {
        let [ramp0, ramp1] = &mut self.ramp;
        let [vis0, vis1] = target;
        let [prev0, prev1] = self.target;
        let mut max_fade_until = 0.0_f32;
        for (ramp_slot, visible, prev_visible) in [(ramp0, vis0, prev0), (ramp1, vis1, prev1)] {
            max_fade_until = max_fade_until.max(update_single_ramp(
                ramp_slot,
                visible,
                prev_visible,
                now_ms,
                fade_duration_ms,
            ));
        }
        max_fade_until
    }
}

fn update_single_ramp(
    ramp_slot: &mut FadeRamp,
    visible: bool,
    prev_visible: bool,
    now_ms: f32,
    fade_duration_ms: f32,
) -> f32 {
    let new_target = if visible { 1.0 } else { 0.0 };
    if fade_duration_ms <= 0.0 {
        *ramp_slot = immediate_ramp(visible, now_ms);
        return 0.0;
    }
    let current = ramp_slot.at(now_ms, fade_duration_ms);
    if prev_visible != visible {
        *ramp_slot = FadeRamp {
            start: current,
            target: new_target,
            start_time_ms: now_ms,
        };
    } else if !visible && current <= 0.0 {
        *ramp_slot = FadeRamp::default();
    }
    if (current - new_target).abs() > 1e-4 {
        ramp_slot.start_time_ms + fade_duration_ms
    } else {
        0.0
    }
}

pub(super) fn feature_hash(feature: &Feature) -> u64 {
    let mut hasher = FxHasher::default();
    feature.str.hash(&mut hasher);
    if feature.line.is_some() {
        true.hash(&mut hasher);
    } else {
        false.hash(&mut hasher);
        feature.data.id.hash(&mut hasher);
    }
    hasher.finish()
}

fn line_world_bounds(tile: WorldTileCoords, line: &crate::sdf::LineLabel) -> Option<[f64; 4]> {
    if line.polyline.is_empty() {
        return None;
    }
    let scale = tile_scale(u8::from(tile.z));
    let tx = f64::from(tile.x);
    let ty = f64::from(tile.y);
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for pt in line.polyline.iter() {
        let wx = (tx + f64::from(pt[0]) / 4096.0) / scale;
        let wy = (ty + f64::from(pt[1]) / 4096.0) / scale;
        min_x = min_x.min(wx);
        min_y = min_y.min(wy);
        max_x = max_x.max(wx);
        max_y = max_y.max(wy);
    }
    Some([min_x, min_y, max_x, max_y])
}

fn line_bounds_overlap(a: Option<[f64; 4]>, b: Option<[f64; 4]>, margin: f64) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    let cx_a = 0.5 * (a[0] + a[2]);
    let cx_b = 0.5 * (b[0] + b[2]);
    let hx = 0.5 * ((a[2] - a[0]) + (b[2] - b[0])) + margin;
    let cy_a = 0.5 * (a[1] + a[3]);
    let cy_b = 0.5 * (b[1] + b[3]);
    let hy = 0.5 * ((a[3] - a[1]) + (b[3] - b[1])) + margin;
    wrapped_dx(cx_a, cx_b).abs() <= hx && (cy_a - cy_b).abs() <= hy
}

pub(super) fn position(tile: WorldTileCoords, feature: &Feature) -> [f64; 2] {
    let scale = tile_scale(u8::from(tile.z));
    [
        (f64::from(tile.x) + f64::from(feature.text_anchor.x) / 4096.0) / scale,
        (f64::from(tile.y) + f64::from(feature.text_anchor.y) / 4096.0) / scale,
    ]
}
