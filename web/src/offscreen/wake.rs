//! Wakeup, `requestAnimationFrame`, `MessageChannel` event pump, and timer scheduling for [`RunnerInner`].

#![forbid(unsafe_code)]
#![deny(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::{cell::RefCell, rc::Rc, time::Duration};

use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use web_sys::{DedicatedWorkerGlobalScope, MessageChannel};

use super::{apc_has_arrivals, RunnerInner};
use crate::error::WebError;

/// Global execution scope hosting the map loop: either a main-thread `Window` or a Web Worker.
pub(super) struct HostGlobalScope {
    global: JsValue,
    is_window: bool,
}

impl HostGlobalScope {
    pub(super) fn current() -> Result<Self, WebError> {
        let global: JsValue = js_sys::global().into();
        if global.is_instance_of::<DedicatedWorkerGlobalScope>() {
            return Ok(Self {
                global,
                is_window: false,
            });
        }
        if js_sys::Reflect::has(&global, &JsValue::from_str("document")).unwrap_or(false) {
            return Ok(Self {
                global,
                is_window: true,
            });
        }
        Err(WebError::TypeError(
            "expected Window or DedicatedWorkerGlobalScope".into(),
        ))
    }

    #[inline]
    pub(super) fn is_window(&self) -> bool {
        self.is_window
    }

    fn lookup_fn(&self, name: &str) -> Result<js_sys::Function, JsValue> {
        js_sys::Reflect::get(&self.global, &JsValue::from_str(name))?.dyn_into::<js_sys::Function>()
    }

    fn request_animation_frame(&self, cb: &js_sys::Function) -> Result<i32, JsValue> {
        self.lookup_fn("requestAnimationFrame")?
            .call1(&self.global, cb)?
            .as_f64()
            .map(|id| id as i32)
            .ok_or(JsValue::UNDEFINED)
    }

    fn cancel_animation_frame(&self, id: i32) {
        if let Ok(func) = self.lookup_fn("cancelAnimationFrame") {
            drop(func.call1(&self.global, &JsValue::from(id)));
        }
    }

    fn set_timeout(&self, cb: &js_sys::Function, ms: i32) -> Result<i32, JsValue> {
        self.lookup_fn("setTimeout")?
            .call2(&self.global, cb, &JsValue::from(ms))?
            .as_f64()
            .map(|id| id as i32)
            .ok_or(JsValue::UNDEFINED)
    }

    fn clear_timeout(&self, id: i32) {
        if let Ok(func) = self.lookup_fn("clearTimeout") {
            drop(func.call1(&self.global, &JsValue::from(id)));
        }
    }
}

impl RunnerInner {
    pub(super) fn clear_wake_timer(&self) {
        if let Some((id, _)) = self.wake_timer.borrow_mut().take() {
            self.scope.clear_timeout(id);
        }
    }

    pub(super) fn schedule_raf(rc: &Rc<RefCell<Self>>) {
        let should_schedule = {
            let Ok(inner) = rc.try_borrow() else {
                return;
            };
            if inner.closed.get() || inner.raf_pending.get() {
                false
            } else {
                inner.raf_pending.set(true);
                inner.clear_wake_timer();
                true
            }
        };
        if !should_schedule {
            return;
        }
        let Ok(inner) = rc.try_borrow() else {
            return;
        };
        if inner.raf_closure.borrow().is_none() {
            let weak = Rc::downgrade(rc);
            let closure = Closure::wrap(Box::new(move |_ts: f64| {
                if let Some(strong) = weak.upgrade() {
                    Self::run_frame(&strong);
                }
            }) as Box<dyn FnMut(f64)>);
            *inner.raf_closure.borrow_mut() = Some(closure);
        }
        let borrow = inner.raf_closure.borrow();
        let Some(closure) = borrow.as_ref() else {
            return;
        };
        let cb: &js_sys::Function = closure.as_ref().unchecked_ref();
        if let Ok(id) = inner.scope.request_animation_frame(cb) {
            inner.raf_handle.set(Some(id));
            return;
        }
        if let Ok(id) = inner.scope.set_timeout(cb, 16) {
            inner.raf_fallback_timer.set(Some(id));
        }
    }

    pub(super) fn cancel_raf(&self) {
        self.raf_pending.set(false);
        if let Some(timer_id) = self.raf_fallback_timer.take() {
            self.scope.clear_timeout(timer_id);
        }
        if let Some(raf_id) = self.raf_handle.take() {
            self.scope.cancel_animation_frame(raf_id);
        }
    }

    pub(super) fn schedule_wakeup(rc: &Rc<RefCell<Self>>) {
        enum WakeAction {
            None,
            EventPump,
            Raf,
        }
        let action = {
            let Ok(inner) = rc.try_borrow() else {
                return;
            };
            if inner.closed.get() {
                return;
            }
            let arrivals = apc_has_arrivals(inner.map.apc());
            if arrivals {
                WakeAction::EventPump
            } else if inner.raf_pending.get() {
                WakeAction::None
            } else {
                let map_ready = inner.map.has_ready_work();
                if !map_ready && !inner.input.moved_view() {
                    WakeAction::None
                } else if !inner.scope.is_window() && inner.take_boot_pump(map_ready) {
                    WakeAction::EventPump
                } else {
                    WakeAction::Raf
                }
            }
        };
        match action {
            WakeAction::None => {}
            WakeAction::EventPump => Self::schedule_event_pump(rc),
            WakeAction::Raf => Self::schedule_raf(rc),
        }
    }

    pub(super) fn schedule_wake(rc: &Rc<RefCell<Self>>, delay: Duration) {
        Self::schedule_timer(rc, delay, Self::schedule_raf);
    }

    /// Schedules a coalesced `MessageChannel` task to drain arrived events off-rAF.
    pub(super) fn schedule_event_pump(rc: &Rc<RefCell<Self>>) {
        let fallback_timer = {
            let Ok(inner) = rc.try_borrow() else {
                return;
            };
            if inner.closed.get() || inner.pump_pending.get() {
                return;
            }
            if inner.event_pump_channel.borrow().is_none() {
                if let Ok(channel) = MessageChannel::new() {
                    let port1 = channel.port1();
                    let port2 = channel.port2();
                    let weak = Rc::downgrade(rc);
                    let closure = Closure::wrap(Box::new(move || {
                        if let Some(strong) = weak.upgrade() {
                            let still_pending = strong
                                .try_borrow()
                                .is_ok_and(|s| !s.closed.get() && s.pump_pending.replace(false));
                            if still_pending {
                                Self::run_event_pump(&strong);
                            }
                        }
                    }) as Box<dyn FnMut()>);
                    port2.set_onmessage(Some(closure.as_ref().unchecked_ref()));
                    *inner.event_pump_channel.borrow_mut() = Some((port1, port2, closure));
                }
            }
            if let Some((port1, _, _)) = inner.event_pump_channel.borrow().as_ref() {
                if port1.post_message(&JsValue::UNDEFINED).is_ok() {
                    inner.pump_pending.set(true);
                    false
                } else {
                    true
                }
            } else {
                true
            }
        };
        if fallback_timer {
            Self::schedule_timer(rc, Duration::ZERO, Self::run_event_pump);
            if let Ok(inner) = rc.try_borrow() {
                if inner.wake_timer.borrow().is_some() {
                    inner.pump_pending.set(true);
                }
            }
        }
    }

    fn schedule_timer(
        rc: &Rc<RefCell<Self>>,
        delay: Duration,
        callback_fn: fn(&Rc<RefCell<Self>>),
    ) {
        let Ok(inner) = rc.try_borrow() else {
            return;
        };
        if inner.closed.get() || inner.raf_pending.get() {
            return;
        }
        inner.clear_wake_timer();
        let weak = Rc::downgrade(rc);
        let callback = Closure::wrap(Box::new(move || {
            if let Some(strong) = weak.upgrade() {
                callback_fn(&strong);
            }
        }) as Box<dyn FnMut()>);
        let millis = i32::try_from(delay.as_millis()).unwrap_or(i32::MAX);
        if let Ok(id) = inner
            .scope
            .set_timeout(callback.as_ref().unchecked_ref(), millis)
        {
            *inner.wake_timer.borrow_mut() = Some((id, callback));
        }
    }
}
