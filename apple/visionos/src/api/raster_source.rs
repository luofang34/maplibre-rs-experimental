//! Pointing a raster source at other tiles without making the map anew.

use std::ffi::c_char;

use maplibre::style::{source::Source, Style};

use super::{c_str, MaplibreVisionOSMap};

/// Replaces the definition of raster source `source_name` by `source_json`, a raster source as a
/// style declares it. Its tiles are fetched again and keep their pictures until the new ones are
/// there; every other source, layer and tile stays as it is. A `url` is read before anything
/// changes, so the call blocks for as long as that takes.
///
/// Returns `false` and changes nothing if the style has no such raster source, `source_json` is
/// not a raster source, or its `url` cannot be read.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`](super::maplibre_visionos_create) and not
/// have been destroyed; `source_name` and `source_json` must be valid NUL-terminated UTF-8
/// strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_raster_source(
    map: *mut MaplibreVisionOSMap,
    source_name: *const c_char,
    source_json: *const c_char,
) -> bool {
    let (Some(handle), Some(source_name), Some(source_json)) = (
        // SAFETY: the caller passes a live map or NULL.
        unsafe { map.as_mut() },
        // SAFETY: the caller passes a NUL-terminated string or NULL.
        unsafe { c_str(source_name) },
        // SAFETY: the caller passes a NUL-terminated string or NULL.
        unsafe { c_str(source_json) },
    ) else {
        return false;
    };
    let source: Source = match serde_json::from_str(source_json) {
        Ok(source) => source,
        Err(error) => {
            tracing::warn!(source = %source_name, %error, "invalid raster source JSON");
            return false;
        }
    };
    let mut resolved = Style::default();
    resolved.sources.insert(source_name.to_owned(), source);
    let _runtime = handle.runtime.enter();
    handle.map.resolve_style_sources_blocking(&mut resolved);
    let Some(Source::Raster(source)) = resolved.sources.remove(source_name) else {
        tracing::warn!(source = %source_name, "the new definition is not a raster source");
        return false;
    };
    match handle
        .map
        .mutate_style(|style| style.set_raster_source(source_name, source))
    {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(source = %source_name, %error, "cannot replace raster source");
            false
        }
    }
}
