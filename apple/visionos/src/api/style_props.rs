//! In-place style paint and layout property updates without recreating the map.

use std::ffi::c_char;

use super::{c_str, MaplibreVisionOSMap};

fn mutate_style_property<F>(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    property_name: *const c_char,
    value_json: *const c_char,
    kind: &'static str,
    apply: F,
) -> bool
where
    F: FnOnce(&mut maplibre::style::Style, &str, &str, serde_json::Value) -> Result<maplibre::style::mutation::StyleChange, maplibre::style::mutation::StyleMutationError>,
{
    let (Some(handle), Some(layer_id), Some(property_name), Some(value_json)) = (
        // SAFETY: the caller passes a live map or NULL.
        unsafe { map.as_mut() },
        // SAFETY: the caller passes a NUL-terminated string or NULL.
        unsafe { c_str(layer_id) },
        // SAFETY: the caller passes a NUL-terminated string or NULL.
        unsafe { c_str(property_name) },
        // SAFETY: the caller passes a NUL-terminated string or NULL.
        unsafe { c_str(value_json) },
    ) else {
        return false;
    };
    let value: serde_json::Value = match serde_json::from_str(value_json) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(layer = %layer_id, property = %property_name, kind, %error, "invalid property JSON");
            return false;
        }
    };
    let _runtime = handle.runtime.enter();
    match handle
        .map
        .mutate_style(|style| apply(style, layer_id, property_name, value))
    {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(layer = %layer_id, property = %property_name, kind, %error, "cannot update layer property");
            false
        }
    }
}

/// Updates an arbitrary paint property (`value_json`, JSON-encoded value or expression) on a
/// named layer in-place without recreating the map.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`](super::maplibre_visionos_create) and not
/// have been destroyed; `layer_id`, `property_name`, and `value_json` must be valid
/// NUL-terminated UTF-8 strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_paint_property(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    property_name: *const c_char,
    value_json: *const c_char,
) -> bool {
    mutate_style_property(
        map,
        layer_id,
        property_name,
        value_json,
        "paint",
        |style, layer, prop, value| style.set_paint_property(layer, prop, value),
    )
}

/// Updates an arbitrary layout property (`value_json`, JSON-encoded value such as `"\"visible\""`
/// or `"\"none\""`) on a named layer in-place without recreating the map.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`](super::maplibre_visionos_create) and not
/// have been destroyed; `layer_id`, `property_name`, and `value_json` must be valid
/// NUL-terminated UTF-8 strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_layout_property(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    property_name: *const c_char,
    value_json: *const c_char,
) -> bool {
    mutate_style_property(
        map,
        layer_id,
        property_name,
        value_json,
        "layout",
        |style, layer, prop, value| style.set_layout_property(layer, prop, value),
    )
}

#[cfg(test)]
mod tests;
