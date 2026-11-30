use crate::style::{layer::StyleLayer, Style};

#[derive(Clone, Copy, Debug)]
pub(super) struct ActivePaintRamp {
    pub(super) start: f32,
    pub(super) target: f32,
    pub(super) start_ms: f64,
    pub(super) delay_ms: f64,
    pub(super) duration_ms: f64,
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
    pub(super) fn sample(&self, now_ms: f64) -> f32 {
        let t = self.progress(now_ms);
        self.start + (self.target - self.start) * t
    }

    #[inline]
    pub(super) fn is_complete(&self, now_ms: f64) -> bool {
        now_ms - self.start_ms - self.delay_ms >= self.duration_ms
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
