//! Cross-worker-safe monotonic timestamps for shared I/O state.
//!
//! On `wasm32`, `instant::Instant::now()` reads `performance.now()`, whose origin is
//! per-worker (`performance.timeOrigin`). Combining `performance.timeOrigin + performance.now()`
//! aligns timestamps across workers, and saturating subtraction prevents underflow panics.

use std::time::Duration;

/// Monotonic timestamp safe to capture on one thread or Web Worker and read on another.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MonotonicStamp {
    #[cfg(not(target_arch = "wasm32"))]
    instant: instant::Instant,
    #[cfg(target_arch = "wasm32")]
    inner: WasmStamp,
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug)]
enum WasmStamp {
    OriginMillis(f64),
    Local(instant::Instant),
}

#[cfg(target_arch = "wasm32")]
struct WasmPerfClock {
    perf: wasm_bindgen::JsValue,
    now_fn: js_sys::Function,
    time_origin: f64,
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WASM_PERF_CLOCK: std::cell::RefCell<Option<Option<WasmPerfClock>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
fn init_wasm_perf_clock() -> Option<WasmPerfClock> {
    use wasm_bindgen::{JsCast, JsValue};

    let perf = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("performance")).ok()?;
    if perf.is_undefined() || perf.is_null() {
        return None;
    }
    let time_origin = js_sys::Reflect::get(&perf, &JsValue::from_str("timeOrigin"))
        .ok()?
        .as_f64()?;
    if !time_origin.is_finite() {
        return None;
    }
    let now_fn = js_sys::Reflect::get(&perf, &JsValue::from_str("now"))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    Some(WasmPerfClock {
        perf,
        now_fn,
        time_origin,
    })
}

#[cfg(target_arch = "wasm32")]
fn wasm_origin_millis() -> Option<f64> {
    WASM_PERF_CLOCK.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let clock = borrow.get_or_insert_with(init_wasm_perf_clock).as_ref()?;
        let now = clock.now_fn.call0(&clock.perf).ok()?.as_f64()?;
        let sum = clock.time_origin + now;
        sum.is_finite().then_some(sum)
    })
}

impl MonotonicStamp {
    /// Captures the current monotonic timestamp.
    #[inline]
    pub(crate) fn now() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self {
                instant: instant::Instant::now(),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let inner = wasm_origin_millis().map_or_else(
                || WasmStamp::Local(instant::Instant::now()),
                WasmStamp::OriginMillis,
            );
            Self { inner }
        }
    }

    /// Returns elapsed time since `self`, saturating at [`Duration::ZERO`] on backward skew.
    #[inline]
    pub(crate) fn elapsed(self) -> Duration {
        #[cfg(not(target_arch = "wasm32"))]
        {
            instant::Instant::now().saturating_duration_since(self.instant)
        }
        #[cfg(target_arch = "wasm32")]
        {
            match self.inner {
                WasmStamp::OriginMillis(started_ms) => wasm_origin_millis()
                    .map_or(Duration::ZERO, |now_ms| elapsed_from_ms(now_ms, started_ms)),
                WasmStamp::Local(started) => {
                    instant::Instant::now().saturating_duration_since(started)
                }
            }
        }
    }

    /// Creates a stamp anchored ahead of `now` to test backward cross-worker clock skew.
    #[cfg(test)]
    pub(crate) fn from_future_offset_for_test(offset: Duration) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let instant = instant::Instant::now()
                .checked_add(offset)
                .unwrap_or_else(instant::Instant::now);
            Self { instant }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let inner = wasm_origin_millis().map_or_else(
                || {
                    let inst = instant::Instant::now()
                        .checked_add(offset)
                        .unwrap_or_else(instant::Instant::now);
                    WasmStamp::Local(inst)
                },
                |ms| WasmStamp::OriginMillis(ms + offset.as_secs_f64() * 1000.0),
            );
            Self { inner }
        }
    }
}

/// Computes saturating elapsed [`Duration`] from millisecond timestamps, clamping negative
/// cross-worker skew and non-finite inputs to [`Duration::ZERO`].
#[cfg(any(target_arch = "wasm32", test))]
#[inline]
pub(crate) fn elapsed_from_ms(now_ms: f64, started_ms: f64) -> Duration {
    if !now_ms.is_finite() || !started_ms.is_finite() {
        return Duration::ZERO;
    }
    let delta_ms = now_ms - started_ms;
    if !delta_ms.is_finite() || delta_ms <= 0.0 {
        return Duration::ZERO;
    }
    Duration::try_from_secs_f64(delta_ms * 1e-3).unwrap_or(Duration::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_from_ms_saturates_on_cross_worker_negative_skew() {
        // Later-spawned worker reports a smaller local timestamp or sub-ms jitter.
        assert_eq!(
            elapsed_from_ms(1_700_000_000_010.0, 1_700_000_000_035.0),
            Duration::ZERO
        );
        assert_eq!(elapsed_from_ms(5.0, 25.0), Duration::ZERO);
        assert_eq!(elapsed_from_ms(f64::NAN, 10.0), Duration::ZERO);
        assert_eq!(elapsed_from_ms(10.0, f64::INFINITY), Duration::ZERO);

        let delta = elapsed_from_ms(1_700_000_001_250.5, 1_700_000_001_000.5);
        assert_eq!(delta, Duration::from_millis(250));
    }

    #[test]
    fn monotonic_stamp_with_future_skew_never_panics() {
        let skewed = MonotonicStamp::from_future_offset_for_test(Duration::from_secs(60));
        assert_eq!(skewed.elapsed(), Duration::ZERO);
    }
}
