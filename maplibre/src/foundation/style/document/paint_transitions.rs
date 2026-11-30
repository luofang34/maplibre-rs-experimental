//! Runtime zoom-crossing and visibility-entry paint property transition tracking.

use std::time::Duration;

use rustc_hash::{FxHashMap, FxHashSet};

mod eval;
use eval::{eval_prop_info, resolve_spec};
pub use eval::{PaintDomain, TrackedPaintProp};

use crate::style::{
    layer::{LayerPaint, StyleLayer},
    Style, StyleLayerId,
};

#[derive(Clone, Copy, Debug)]
struct ActivePaintRamp {
    start: f32,
    target: f32,
    start_ms: f64,
    delay_ms: f64,
    duration_ms: f64,
}

impl ActivePaintRamp {
    #[inline]
    fn progress(&self, now_ms: f64) -> f32 {
        let elapsed = now_ms - self.start_ms - self.delay_ms;
        if elapsed <= 0.0 {
            return 0.0;
        }
        if self.duration_ms <= 0.0 || elapsed >= self.duration_ms {
            return 1.0;
        }
        (elapsed / self.duration_ms) as f32
    }

    #[inline]
    fn sample(&self, now_ms: f64) -> f32 {
        let t = self.progress(now_ms);
        self.start + (self.target - self.start) * t
    }

    #[inline]
    fn is_complete(&self, now_ms: f64) -> bool {
        now_ms - self.start_ms - self.delay_ms >= self.duration_ms
    }
}

/// Per-frame state machine driving smooth GL-JS-compatible paint property transitions on zoom
/// step crossings, extrusion `minzoom` entries, and interactive edits.
#[derive(Default)]
pub struct PaintTransitionState {
    initialized: bool,
    enabled: bool,
    last_style_rev: u64,
    last_zoom_bits: u64,
    last_now_ms: f64,
    known_layers: FxHashSet<StyleLayerId>,
    prev_values: FxHashMap<(StyleLayerId, TrackedPaintProp), f32>,
    prev_extrusion_visible: FxHashMap<StyleLayerId, bool>,
    active: FxHashMap<(StyleLayerId, TrackedPaintProp), ActivePaintRamp>,
    settled_this_frame: FxHashSet<StyleLayerId>,
    vector_rev: u64,
    symbol_rev: u64,
    background_rev: u64,
}

impl PaintTransitionState {
    /// Whether any paint property ramp is currently mid-transition.
    #[inline]
    pub fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// Whether any paint property ramp is mid-transition or settled on the current frame.
    #[inline]
    pub fn has_active_or_recent(&self) -> bool {
        !self.active.is_empty() || !self.settled_this_frame.is_empty()
    }

    /// Monotonic revision bumped whenever an active or settling vector transition updates.
    #[inline]
    pub fn vector_revision(&self) -> u64 {
        self.vector_rev
    }

    /// Monotonic revision bumped whenever an active or settling symbol transition updates.
    #[inline]
    pub fn symbol_revision(&self) -> u64 {
        self.symbol_rev
    }

    /// Monotonic revision bumped whenever an active or settling background transition updates.
    #[inline]
    pub fn background_revision(&self) -> u64 {
        self.background_rev
    }

    /// Returns the currently interpolated value for `(layer_id, prop)` if an active transition
    /// is running, or `None` in `O(1)` when no transitions are active.
    #[inline]
    pub fn get(&self, layer_id: StyleLayerId, prop: TrackedPaintProp) -> Option<f32> {
        if self.active.is_empty() {
            return None;
        }
        self.active
            .get(&(layer_id, prop))
            .map(|ramp| ramp.sample(self.last_now_ms))
    }

    /// Returns any currently transitioning uniform opacity override for a vector layer.
    #[inline]
    pub fn layer_opacity(&self, layer_id: StyleLayerId) -> Option<f32> {
        if self.active.is_empty() {
            return None;
        }
        for prop in [
            TrackedPaintProp::FillExtrusionOpacity,
            TrackedPaintProp::FillOpacity,
            TrackedPaintProp::LineOpacity,
            TrackedPaintProp::CircleOpacity,
        ] {
            if let Some(value) = self.get(layer_id, prop) {
                return Some(value);
            }
        }
        None
    }

    /// Returns `true` if `layer_id` currently has an active ramp or settled on this frame so GPU
    /// layer metadata flushes the final settled value cleanly.
    #[inline]
    pub fn touches_layer(&self, layer_id: StyleLayerId) -> bool {
        self.settled_this_frame.contains(&layer_id)
            || (!self.active.is_empty() && self.active.keys().any(|&(id, _)| id == layer_id))
    }

    /// Normalized `[0.0, 1.0]` fade-in progress for emerging 3D extrusions (`None` once settled).
    pub fn extrusion_opacity_progress(&self) -> Option<f32> {
        if self.active.is_empty() {
            return None;
        }
        let mut best: Option<f32> = None;
        for (&(_, prop), ramp) in &self.active {
            if prop == TrackedPaintProp::FillExtrusionOpacity && ramp.target > ramp.start {
                let p = ramp.progress(self.last_now_ms);
                best = Some(best.map_or(p, |cur| cur.max(p)));
            }
        }
        best
    }

    /// Evaluates tracked style properties at `(zoom, now)` and advances active transitions.
    ///
    /// Returns `true` if any active transition progressed, started, settled, or was cleared.
    pub fn update(&mut self, style: &Style, zoom: f64, now: Duration, enabled: bool) -> bool {
        let style_rev = style.revision();
        let zoom_bits = zoom.to_bits();
        if self.initialized
            && self.enabled == enabled
            && self.active.is_empty()
            && self.settled_this_frame.is_empty()
            && self.last_style_rev == style_rev
            && self.last_zoom_bits == zoom_bits
        {
            return false;
        }

        self.settled_this_frame.clear();
        let now_ms = (now.as_secs_f64() * 1000.0).max(0.0);
        self.last_now_ms = now_ms;

        if !enabled {
            return self.handle_disabled(style, zoom, style_rev, zoom_bits);
        }

        let style_changed = !self.initialized || self.last_style_rev != style_rev;
        let zoom_changed = !self.initialized || self.last_zoom_bits != zoom_bits;
        let snapshot_only = !self.initialized
            || (style_changed
                && !self.known_layers.is_empty()
                && !style
                    .layers
                    .iter()
                    .any(|layer| self.known_layers.contains(&layer.layer_id())));

        if style_changed || zoom_changed {
            self.sync_layers(style, zoom, now_ms, (style_changed, snapshot_only));
        }

        self.initialized = true;
        self.enabled = true;
        self.last_style_rev = style_rev;
        self.last_zoom_bits = zoom_bits;
        self.advance_active_ramps(now_ms)
    }

    fn handle_disabled(
        &mut self,
        style: &Style,
        zoom: f64,
        style_rev: u64,
        zoom_bits: u64,
    ) -> bool {
        let had_active = !self.active.is_empty();
        if had_active {
            let drained: Vec<_> = self.active.drain().map(|(k, _)| k).collect();
            for (layer_id, prop) in drained {
                self.settled_this_frame.insert(layer_id);
                self.bump_domain(prop.domain());
            }
        }
        if !self.initialized || self.last_style_rev != style_rev || self.last_zoom_bits != zoom_bits
        {
            self.snapshot_all(style, zoom);
        }
        self.initialized = true;
        self.enabled = false;
        self.last_style_rev = style_rev;
        self.last_zoom_bits = zoom_bits;
        had_active
    }

    fn snapshot_all(&mut self, style: &Style, zoom: f64) {
        self.known_layers.clear();
        self.prev_values.clear();
        self.prev_extrusion_visible.clear();
        for layer in &style.layers {
            if layer.is_hidden() {
                continue;
            }
            let id = layer.layer_id();
            self.known_layers.insert(id);
            if matches!(layer.paint, Some(LayerPaint::FillExtrusion(_))) {
                self.prev_extrusion_visible
                    .insert(id, layer.is_visible_at(zoom));
            }
            for prop in TrackedPaintProp::ALL {
                if let Some((val, _)) = eval_prop_info(layer, prop, zoom) {
                    self.prev_values.insert((id, prop), val);
                }
            }
        }
    }

    fn sync_layers(
        &mut self,
        style: &Style,
        zoom: f64,
        now_ms: f64,
        (style_changed, snapshot_only): (bool, bool),
    ) {
        if snapshot_only {
            self.active.clear();
            self.snapshot_all(style, zoom);
            return;
        }
        if style_changed {
            self.known_layers.clear();
            for layer in &style.layers {
                if !layer.is_hidden() {
                    self.known_layers.insert(layer.layer_id());
                }
            }
            self.prev_values
                .retain(|(id, _), _| self.known_layers.contains(id));
            self.prev_extrusion_visible
                .retain(|id, _| self.known_layers.contains(id));
            self.active
                .retain(|(id, _), _| self.known_layers.contains(id));
        }

        for layer in &style.layers {
            if layer.is_hidden() {
                continue;
            }
            let id = layer.layer_id();
            let is_extrusion = matches!(layer.paint, Some(LayerPaint::FillExtrusion(_)));
            let visible = layer.is_visible_at(zoom);
            if is_extrusion {
                let was_visible = self.prev_extrusion_visible.insert(id, visible);
                if was_visible == Some(false) && visible {
                    let target =
                        eval_prop_info(layer, TrackedPaintProp::FillExtrusionOpacity, zoom)
                            .map_or(1.0, |(v, _)| v);
                    let start = extrusion_minzoom_entry_start(style, layer, target);
                    self.prev_values
                        .insert((id, TrackedPaintProp::FillExtrusionOpacity), target);
                    if (target - start).abs() > 1e-4 {
                        self.start_ramp(
                            (style, layer, TrackedPaintProp::FillExtrusionOpacity),
                            (start, target),
                            now_ms,
                        );
                    }
                    continue;
                }
                if !visible {
                    self.active
                        .remove(&(id, TrackedPaintProp::FillExtrusionOpacity));
                }
            }
            for prop in TrackedPaintProp::ALL {
                let Some((target, is_continuous)) = eval_prop_info(layer, prop, zoom) else {
                    continue;
                };
                let prev = self.prev_values.insert((id, prop), target);
                let Some(prev_val) = prev else {
                    continue;
                };
                if is_continuous && !style_changed {
                    continue;
                }
                if (target - prev_val).abs() > 1e-4 {
                    self.start_ramp((style, layer, prop), (prev_val, target), now_ms);
                }
            }
        }
    }

    fn start_ramp(
        &mut self,
        (style, layer, prop): (&Style, &StyleLayer, TrackedPaintProp),
        (prev_val, target): (f32, f32),
        now_ms: f64,
    ) {
        let id = layer.layer_id();
        let spec = resolve_spec(style, layer, prop);
        let duration_ms = if spec.duration.is_finite() {
            spec.duration.max(0.0)
        } else {
            300.0
        };
        let delay_ms = if spec.delay.is_finite() {
            spec.delay.max(0.0)
        } else {
            0.0
        };
        if duration_ms <= 0.0 && delay_ms <= 0.0 {
            if self.active.remove(&(id, prop)).is_some() {
                self.settled_this_frame.insert(id);
                self.bump_domain(prop.domain());
            }
            return;
        }
        let start = self
            .active
            .get(&(id, prop))
            .map_or(prev_val, |existing| existing.sample(now_ms));
        self.active.insert(
            (id, prop),
            ActivePaintRamp {
                start,
                target,
                start_ms: now_ms,
                delay_ms,
                duration_ms,
            },
        );
    }

    fn advance_active_ramps(&mut self, now_ms: f64) -> bool {
        if self.active.is_empty() {
            return !self.settled_this_frame.is_empty();
        }
        let mut vector_dirty = false;
        let mut symbol_dirty = false;
        let mut bg_dirty = false;
        let mut completed = Vec::new();
        for (&key, ramp) in &self.active {
            match key.1.domain() {
                PaintDomain::Vector => vector_dirty = true,
                PaintDomain::Symbol => symbol_dirty = true,
                PaintDomain::Background => bg_dirty = true,
            }
            if ramp.is_complete(now_ms) {
                completed.push(key);
            }
        }
        for key in completed {
            self.active.remove(&key);
            self.settled_this_frame.insert(key.0);
        }
        if vector_dirty {
            self.vector_rev = self.vector_rev.wrapping_add(1);
        }
        if symbol_dirty {
            self.symbol_rev = self.symbol_rev.wrapping_add(1);
        }
        if bg_dirty {
            self.background_rev = self.background_rev.wrapping_add(1);
        }
        vector_dirty || symbol_dirty || bg_dirty
    }

    fn bump_domain(&mut self, domain: PaintDomain) {
        match domain {
            PaintDomain::Vector => self.vector_rev = self.vector_rev.wrapping_add(1),
            PaintDomain::Symbol => self.symbol_rev = self.symbol_rev.wrapping_add(1),
            PaintDomain::Background => self.background_rev = self.background_rev.wrapping_add(1),
        }
    }
}

fn extrusion_minzoom_entry_start(style: &Style, layer: &StyleLayer, target: f32) -> f32 {
    if target <= 0.0 {
        return 0.0;
    }
    let Some(minzoom) = layer.minzoom else {
        return 0.0;
    };
    let has_2d_handoff = style.layers.iter().any(|other| {
        !other.is_hidden()
            && matches!(other.paint, Some(LayerPaint::Fill(_)))
            && other.source == layer.source
            && other.source_layer == layer.source_layer
            && other
                .maxzoom
                .is_some_and(|max| (max - minzoom).abs() < 1e-6)
    });
    if has_2d_handoff {
        target * 0.5
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests;
