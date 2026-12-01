//! Chart packs drawn from their native grids by the map's GPU chart layer.

use std::{
    ffi::c_char,
    path::Path,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
};

use maplibre::chartpack::ChartpackLayer;

use super::{c_str, MaplibreVisionOSMap};

/// Shared opacity of one chart-pack layer, as `f32` bits.
pub(crate) type Opacity = Arc<AtomicU32>;

/// Draws the chart pack at `path` as the style layer `layer_id`, which the style must declare as
/// `{"id": layer_id, "type": "custom"}` at the depth the charts belong.
///
/// Returns `false` when an argument is missing or the pack cannot be opened.
///
/// # Safety
///
/// `map` must be a live map from `maplibre_visionos_create`; `layer_id` and `path` must be
/// NUL-terminated UTF-8 strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_add_chartpack_layer(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    path: *const c_char,
) -> bool {
    let (Some(handle), Some(layer_id), Some(path)) = (
        // SAFETY: the caller passes a live map or NULL.
        unsafe { map.as_mut() },
        // SAFETY: the caller passes NUL-terminated strings or NULL.
        unsafe { c_str(layer_id) },
        // SAFETY: as above.
        unsafe { c_str(path) },
    ) else {
        return false;
    };
    match ChartpackLayer::open(layer_id, Path::new(path)) {
        Ok(layer) => {
            handle
                .chart_opacity
                .insert(layer_id.to_owned(), layer.opacity_handle());
            let _runtime = handle.runtime.enter();
            handle.map.register_custom_layer(layer);
            tracing::info!(layer = layer_id, path, "chart pack layer added");
            true
        }
        Err(error) => {
            tracing::error!(layer = layer_id, path, %error, "cannot open chart pack");
            false
        }
    }
}

/// Sets the opacity (`0.0..=1.0`) of a chart-pack layer added by
/// `maplibre_visionos_add_chartpack_layer`.
///
/// # Safety
///
/// `map` must be a live map from `maplibre_visionos_create`; `layer_id` must be a NUL-terminated
/// UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_chartpack_opacity(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    opacity: f32,
) -> bool {
    let (Some(handle), Some(layer_id)) = (
        // SAFETY: the caller passes a live map or NULL.
        unsafe { map.as_mut() },
        // SAFETY: the caller passes a NUL-terminated string or NULL.
        unsafe { c_str(layer_id) },
    ) else {
        return false;
    };
    match handle.chart_opacity.get(layer_id) {
        Some(value) => {
            value.store(opacity.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            true
        }
        None => false,
    }
}
