//! Render-free single-threaded tile worker WASM entrypoints for `maplibre`.

#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented
    )
)]
#![forbid(unsafe_code)]
#![deny(dead_code, unused_imports, missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

#[cfg(not(any(no_pendantic_os_check, target_arch = "wasm32")))]
compile_error!("web-tile-worker works only on wasm32.");

#[cfg(all(target_arch = "wasm32", not(test)))]
#[global_allocator]
static GLOBAL_ALLOC: maplibre_web_wire::alloc::MagazineAllocator =
    maplibre_web_wire::alloc::MagazineAllocator;

// Named only to turn on its browser backend, which `getrandom` leaves to the final crate.
use getrandom as _;
use js_sys::Function;
use wasm_bindgen::prelude::*;
use web_sys::MessagePort;

mod calls;

pub use calls::TileWorkerCalls;

/// Installs logging, panic hook, and shared font registry inside the worker module.
#[wasm_bindgen(start)]
pub fn wasm_bindgen_start() {
    maplibre_web_wire::init_wasm_runtime();
}

/// Applies the host's serialized `OffscreenKernelConfig` inside this worker.
#[wasm_bindgen]
pub fn set_kernel_config(config: String) -> Result<(), JsValue> {
    maplibre_web_wire::set_kernel_config(config).map_err(JsValue::from)
}

/// Binds a direct `MessagePort` so this worker posts replies straight to the render worker.
#[wasm_bindgen]
pub fn bind_worker_reply_port(port: Option<MessagePort>) {
    maplibre_web_wire::bind_worker_reply_port(port);
}

/// Registers a JavaScript image provider callback for `namespace:...` icon requests.
#[wasm_bindgen]
pub fn register_image_provider(namespace: &str, generation: &str, draw: Function) {
    maplibre_web_wire::image_provider::register_image_provider(namespace, generation, draw);
}

/// Seeds a preloaded GET response body into the in-memory HTTP cache for this tile worker.
#[wasm_bindgen]
pub fn seed_preloaded_asset(url: &str, bytes: &[u8]) {
    maplibre_web_wire::seed_preloaded_asset(url, bytes);
}

/// Seeds a single pre-decoded RGBA sprite image into this tile worker's decoded sprite cache.
#[wasm_bindgen]
pub fn seed_preloaded_sprite_rgba(url: &str, width: u32, height: u32, rgba: Vec<u8>) -> bool {
    maplibre_web_wire::seed_preloaded_sprite_rgba(url, width, height, rgba)
}
