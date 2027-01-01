#[cfg(feature = "renderer")]
use wasm_bindgen::prelude::*;

#[cfg_attr(feature = "renderer", wasm_bindgen(start))]
/// Installs logging and panic reporting for each wasm instance.
pub fn wasm_bindgen_start() {
    #[cfg(target_arch = "wasm32")]
    maplibre_web_wire::init_wasm_runtime();
}

/// Seeds a preloaded GET response body into the in-memory HTTP cache for this WASM worker.
#[cfg_attr(feature = "renderer", wasm_bindgen::prelude::wasm_bindgen)]
pub fn seed_preloaded_asset(url: &str, bytes: &[u8]) {
    #[cfg(target_arch = "wasm32")]
    maplibre_web_wire::seed_preloaded_asset(url, bytes);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (url, bytes);
}

/// Seeds a single pre-decoded RGBA sprite image into this WASM worker's decoded sprite cache.
#[cfg_attr(feature = "renderer", wasm_bindgen::prelude::wasm_bindgen)]
pub fn seed_preloaded_sprite_rgba(url: &str, width: u32, height: u32, rgba: Vec<u8>) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        maplibre_web_wire::seed_preloaded_sprite_rgba(url, width, height, rgba)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (url, width, height, rgba);
        false
    }
}
