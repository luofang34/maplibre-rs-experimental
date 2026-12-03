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

/// Controls of one chart-pack layer: its opacity (as `f32` bits) and load progress.
pub(crate) struct Controls {
    opacity: Arc<AtomicU32>,
    progress: Arc<maplibre::chartpack::LoadProgress>,
}

impl Controls {
    /// Tiles the last frame wanted that are still loading from a coarser stand-in.
    pub(crate) fn pending(&self) -> u32 {
        self.progress.pending()
    }

    /// Whether decoded tiles have arrived from background workers or await upload.
    pub(crate) fn has_ready_work(&self) -> bool {
        self.progress.has_ready_work()
    }
}

/// Draws the chart packs at `paths` (`count` entries) as one chart set in the style layer
/// `layer_id`, which the style must declare as `{"id": layer_id, "type": "custom"}` at the depth
/// the charts belong. Charts draw in the order given.
///
/// Returns `false` when an argument is missing or a pack cannot be opened.
///
/// # Safety
///
/// `map` must be a live map from `maplibre_visionos_create`; `layer_id` must be a NUL-terminated
/// UTF-8 string and `paths` must point to `count` NUL-terminated UTF-8 strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_add_chartpack_layer(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    paths: *const *const c_char,
    count: usize,
) -> bool {
    // SAFETY: the caller passes a live map or NULL, and a NUL-terminated string or NULL.
    let (Some(handle), Some(layer_id)) = (unsafe { map.as_mut() }, unsafe { c_str(layer_id) })
    else {
        return false;
    };
    if paths.is_null() || count == 0 {
        return false;
    }
    // SAFETY: the caller guarantees `paths` points to `count` string pointers.
    let raw = unsafe { std::slice::from_raw_parts(paths, count) };
    // SAFETY: each pointer is a NUL-terminated string or NULL, per the contract above.
    let Some(owned) = raw
        .iter()
        .map(|p| unsafe { c_str(*p) })
        .collect::<Option<Vec<&str>>>()
    else {
        return false;
    };
    let files: Vec<&Path> = owned.iter().map(Path::new).collect();
    match ChartpackLayer::open(layer_id, &files) {
        Ok(layer) => {
            let controls = Controls {
                opacity: layer.opacity_handle(),
                progress: layer.load_progress(),
            };
            handle.chart_layers.insert(layer_id.to_owned(), controls);
            let _runtime = handle.runtime.enter();
            handle.map.register_custom_layer(layer);
            tracing::warn!(layer = layer_id, packs = count, "chart pack layer added");
            true
        }
        Err(error) => {
            tracing::error!(layer = layer_id, %error, "cannot open chart packs");
            false
        }
    }
}

/// Tiles the last frame of chart-pack layer `layer_id` wanted but still drew from a coarser
/// stand-in; a host that draws on demand keeps drawing while this is non-zero. Returns 0 for an
/// unknown layer.
///
/// # Safety
///
/// `map` must be a live map from `maplibre_visionos_create`; `layer_id` must be a NUL-terminated
/// UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_chartpack_pending(
    map: *const MaplibreVisionOSMap,
    layer_id: *const c_char,
) -> u32 {
    // SAFETY: the caller passes a live map or NULL, and a NUL-terminated string or NULL.
    let (Some(handle), Some(layer_id)) = (unsafe { map.as_ref() }, unsafe { c_str(layer_id) })
    else {
        return 0;
    };
    handle
        .chart_layers
        .get(layer_id)
        .map_or(0, |c| c.progress.pending())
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
    match handle.chart_layers.get(layer_id) {
        Some(controls) => {
            controls
                .opacity
                .store(opacity.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            true
        }
        None => false,
    }
}
