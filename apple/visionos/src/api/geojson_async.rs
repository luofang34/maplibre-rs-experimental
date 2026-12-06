//! Background-thread GeoJSON preparation and fast main-thread swap C ABI.

use std::ffi::c_char;

use maplibre::{
    geojson::update::{prepare_geojson_bytes_against, PreparedGeoJson},
    style::source::GeoJsonSource,
};

use super::{c_str, MaplibreVisionOSMap};

/// Opaque snapshot of a GeoJSON source's tiling options and current document (`Send + Sync`).
pub struct MaplibreGeoJsonSnapshot {
    source: GeoJsonSource,
}

/// Opaque pre-parsed and indexed GeoJSON payload ready to apply on the map thread (`Send + Sync`).
pub struct MaplibrePreparedGeoJson {
    prepared: Option<PreparedGeoJson>,
}

/// Clones a snapshot of `source_name` (`NULL` when absent or not a GeoJSON source).
/// Free with [`maplibre_visionos_free_geojson_snapshot`].
///
/// # Safety
///
/// `map` must be a live handle and `source_name` must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_snapshot_geojson_source(
    map: *const MaplibreVisionOSMap,
    source_name: *const c_char,
) -> *mut MaplibreGeoJsonSnapshot {
    let (Some(handle), Some(source_name)) =
        (unsafe { map.as_ref() }, unsafe { c_str(source_name) })
    else {
        return std::ptr::null_mut();
    };
    handle
        .map
        .geojson_source_snapshot(source_name)
        .map_or(std::ptr::null_mut(), |source| {
            Box::into_raw(Box::new(MaplibreGeoJsonSnapshot { source }))
        })
}

/// Frees a snapshot created by [`maplibre_visionos_snapshot_geojson_source`].
///
/// # Safety
///
/// `snapshot` must be null or a pointer returned by [`maplibre_visionos_snapshot_geojson_source`]
/// that has not yet been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_free_geojson_snapshot(
    snapshot: *mut MaplibreGeoJsonSnapshot,
) {
    if !snapshot.is_null() {
        drop(unsafe { Box::from_raw(snapshot) });
    }
}

/// Parses and spatially indexes `geojson_json` against `snapshot` (`Send + Sync`, safe on any
/// background thread). Free with [`maplibre_visionos_free_prepared_geojson`].
///
/// # Safety
///
/// `snapshot` must stay alive for this call; `geojson_json` must be a valid NUL-terminated UTF-8
/// string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_prepare_geojson(
    snapshot: *const MaplibreGeoJsonSnapshot,
    geojson_json: *const c_char,
) -> *mut MaplibrePreparedGeoJson {
    let (Some(snapshot), Some(geojson_json)) =
        (unsafe { snapshot.as_ref() }, unsafe { c_str(geojson_json) })
    else {
        return std::ptr::null_mut();
    };
    match prepare_geojson_bytes_against(geojson_json.as_bytes(), &snapshot.source) {
        Ok(prepared) => Box::into_raw(Box::new(MaplibrePreparedGeoJson {
            prepared: Some(prepared),
        })),
        Err(error) => {
            tracing::warn!(%error, "cannot prepare GeoJSON payload");
            std::ptr::null_mut()
        }
    }
}

/// Swaps a pre-parsed `prepared` GeoJSON payload into `source_name` on the map thread, leaving
/// `prepared` empty (caller still frees with [`maplibre_visionos_free_prepared_geojson`]).
///
/// # Safety
///
/// `map` and `prepared` must be live exclusive pointers; `source_name` must be valid NUL-terminated
/// UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_apply_prepared_geojson(
    map: *mut MaplibreVisionOSMap,
    source_name: *const c_char,
    prepared: *mut MaplibrePreparedGeoJson,
) -> bool {
    let (Some(handle), Some(source_name), Some(slot)) = (
        unsafe { map.as_mut() },
        unsafe { c_str(source_name) },
        unsafe { prepared.as_mut() },
    ) else {
        return false;
    };
    let Some(prepared) = slot.prepared.take() else {
        return false;
    };
    let _runtime = handle.runtime.enter();
    match handle.map.set_prepared_geojson(source_name, prepared) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(source = %source_name, %error, "cannot apply prepared GeoJSON source");
            false
        }
    }
}

/// Frees a prepared payload allocated by [`maplibre_visionos_prepare_geojson`].
///
/// # Safety
///
/// `prepared` must be null or a pointer returned by [`maplibre_visionos_prepare_geojson`] that
/// has not yet been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_free_prepared_geojson(
    prepared: *mut MaplibrePreparedGeoJson,
) {
    if !prepared.is_null() {
        drop(unsafe { Box::from_raw(prepared) });
    }
}
