//! Window, surface target, and waker types for an `OffscreenCanvas` render worker.

#![forbid(unsafe_code)]
#![deny(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use maplibre::{
    environment::Environment,
    window::{HeadedMapWindow, MapWindow, MapWindowConfig, PhysicalSize, WindowCreateError},
};
use rustc_hash::FxHashMap;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{HtmlCanvasElement, OffscreenCanvas};

use crate::{
    error::WebError,
    platform::{http_client::WebHttpClient, UsedOffscreenKernelEnvironment},
};

#[cfg(not(target_feature = "atomics"))]
pub(crate) type WorkerApc = crate::platform::singlethreaded::apc::PassingAsyncProcedureCall;
#[cfg(target_feature = "atomics")]
pub(crate) type WorkerApc = maplibre::io::apc::SchedulerAsyncProcedureCall<
    UsedOffscreenKernelEnvironment,
    crate::platform::multithreaded::pool_scheduler::WebWorkerPoolScheduler,
>;

static NEXT_RUNNER_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static RUNNER_WAKERS: RefCell<FxHashMap<u64, Rc<dyn Fn()>>> = RefCell::new(FxHashMap::default());
}

pub(crate) fn next_runner_id() -> u64 {
    NEXT_RUNNER_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn register_runner_waker(id: u64, waker: Rc<dyn Fn()>) -> Arc<dyn Fn() + Send + Sync> {
    RUNNER_WAKERS.with(|map| {
        map.borrow_mut().insert(id, waker);
    });
    Arc::new(move || {
        let cb = RUNNER_WAKERS.with(|map| map.borrow().get(&id).cloned());
        if let Some(cb) = cb {
            cb();
        }
    })
}

pub(crate) fn unregister_runner_waker(id: u64) {
    RUNNER_WAKERS.with(|map| {
        map.borrow_mut().remove(&id);
    });
}

/// Clonable browser canvas owner convertible into [`wgpu::SurfaceTarget`].
#[derive(Clone)]
pub enum WebCanvasHandle {
    /// Worker-owned `OffscreenCanvas`.
    Offscreen(OffscreenCanvas),
    /// Main-thread DOM `HTMLCanvasElement`.
    Html(HtmlCanvasElement),
}

impl WebCanvasHandle {
    /// Converts a JS `OffscreenCanvas` or `HTMLCanvasElement` into a typed handle.
    pub fn from_js(canvas: JsValue) -> Result<Self, WebError> {
        let canvas = match canvas.dyn_into::<OffscreenCanvas>() {
            Ok(offscreen) => return Ok(Self::Offscreen(offscreen)),
            Err(value) => value,
        };
        canvas
            .dyn_into::<HtmlCanvasElement>()
            .map(Self::Html)
            .map_err(|_| {
                WebError::TypeError("canvas must be an OffscreenCanvas or HTMLCanvasElement".into())
            })
    }

    /// Resizes the backing pixel dimensions of the wrapped canvas element.
    pub fn set_size(&self, width: u32, height: u32) {
        match self {
            Self::Offscreen(canvas) => {
                canvas.set_width(width);
                canvas.set_height(height);
            }
            Self::Html(canvas) => {
                canvas.set_width(width);
                canvas.set_height(height);
            }
        }
    }
}

impl From<WebCanvasHandle> for wgpu::SurfaceTarget<'static> {
    fn from(handle: WebCanvasHandle) -> Self {
        match handle {
            WebCanvasHandle::Offscreen(canvas) => wgpu::SurfaceTarget::OffscreenCanvas(canvas),
            WebCanvasHandle::Html(canvas) => wgpu::SurfaceTarget::Canvas(canvas),
        }
    }
}

pub(crate) struct SharedWindowState {
    pub(crate) id: u64,
    pub(crate) handle: WebCanvasHandle,
    pub(crate) size: Cell<PhysicalSize>,
    pub(crate) scale_factor: Cell<f64>,
    pub(crate) redraw: RefCell<Option<Rc<dyn Fn()>>>,
}

/// Headed window backed by either a worker [`OffscreenCanvas`] or main-thread [`HtmlCanvasElement`].
#[derive(Clone)]
pub struct OffscreenMapWindow {
    pub(crate) state: Rc<SharedWindowState>,
}

impl MapWindow for OffscreenMapWindow {
    fn size(&self) -> PhysicalSize {
        self.state.size.get()
    }
}

impl HeadedMapWindow for OffscreenMapWindow {
    type WindowHandle = WebCanvasHandle;

    fn handle(&self) -> &Self::WindowHandle {
        &self.state.handle
    }

    fn request_redraw(&self) {
        let cb = self.state.redraw.borrow().clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    fn scale_factor(&self) -> f64 {
        self.state.scale_factor.get()
    }

    fn id(&self) -> u64 {
        self.state.id
    }
}

/// Window configuration creating an [`OffscreenMapWindow`].
#[derive(Clone)]
pub struct OffscreenMapWindowConfig {
    pub(crate) window: OffscreenMapWindow,
}

impl MapWindowConfig for OffscreenMapWindowConfig {
    type MapWindow = OffscreenMapWindow;

    fn create(&self) -> Result<Self::MapWindow, WindowCreateError> {
        Ok(self.window.clone())
    }
}

/// Browser environment rendering directly into an [`OffscreenCanvas`] or [`HtmlCanvasElement`].
pub struct OffscreenEnvironment;

impl Environment for OffscreenEnvironment {
    type MapWindowConfig = OffscreenMapWindowConfig;
    type AsyncProcedureCall = WorkerApc;
    type HttpClient = WebHttpClient;
    type OffscreenKernelEnvironment = UsedOffscreenKernelEnvironment;
}
