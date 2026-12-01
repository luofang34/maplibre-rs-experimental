use crate::style::{layer::StyleLayer, Style};

#[derive(Clone, Copy, Debug)]
pub(super) struct ActivePaintRamp {
    pub(super) start: f32,
    pub(super) target: f32,
    pub(super) start_ms: f64,
    pub(super) delay_ms: f64,
    pub(super) duration_ms: f64,
    pub(super) minzoom: Option<f64>,
}

/// Maps zoom above `minzoom + 0.15` linearly to `[0.0, 1.0]` by `minzoom + 1.0` so rapid zooms
/// deep into street level complete 3D extrusion fades instead of ghosting buildings at 0 opacity.
#[inline]
pub(super) fn extrusion_zoom_floor(zoom: f64, minzoom: Option<f64>) -> f32 {
    minzoom.map_or(0.0, |min| {
        ((zoom - min - 0.15) / 0.85).clamp(0.0, 1.0) as f32
    })
}

impl ActivePaintRamp {
    #[inline]
    pub(super) fn progress(&self, now_ms: f64) -> f32 {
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
    pub(super) fn effective_progress(&self, now_ms: f64, zoom: f64) -> f32 {
        let base = self.progress(now_ms);
        if self.target > self.start {
            base.max(extrusion_zoom_floor(zoom, self.minzoom))
        } else {
            base
        }
    }

    #[inline]
    pub(super) fn sample_at(&self, now_ms: f64, zoom: f64) -> f32 {
        let t = self.effective_progress(now_ms, zoom);
        self.start + (self.target - self.start) * t
    }

    #[inline]
    pub(super) fn is_complete_at(&self, now_ms: f64, zoom: f64) -> bool {
        now_ms - self.start_ms - self.delay_ms >= self.duration_ms
            || (self.target > self.start && extrusion_zoom_floor(zoom, self.minzoom) >= 1.0)
    }
}

pub(super) fn resolve_timing(
    style: &Style,
    layer: &StyleLayer,
    prop: super::TrackedPaintProp,
) -> (f64, f64) {
    let spec = super::eval::resolve_spec(style, layer, prop);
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
    (duration_ms, delay_ms)
}

pub(super) fn upsert_ramp(
    active: &mut rustc_hash::FxHashMap<
        (crate::style::StyleLayerId, super::TrackedPaintProp),
        ActivePaintRamp,
    >,
    (style, layer, prop): (&Style, &StyleLayer, super::TrackedPaintProp),
    (prev_val, target): (f32, f32),
    (now_ms, zoom): (f64, f64),
) -> Result<(), bool> {
    let id = layer.layer_id();
    let (duration_ms, delay_ms) = resolve_timing(style, layer, prop);
    if duration_ms <= 0.0 && delay_ms <= 0.0 {
        return Err(active.remove(&(id, prop)).is_some());
    }
    let start = active
        .get(&(id, prop))
        .map_or(prev_val, |existing| existing.sample_at(now_ms, zoom));
    let minzoom = (prop == super::TrackedPaintProp::FillExtrusionOpacity)
        .then_some(layer.minzoom)
        .flatten();
    active.insert(
        (id, prop),
        ActivePaintRamp {
            start,
            target,
            start_ms: now_ms,
            delay_ms,
            duration_ms,
            minzoom,
        },
    );
    Ok(())
}
