//! Terrain heights the host reads and sets.

use maplibre::{coords::LatLon, terrain::PolarPoleElevations};

use super::MaplibreVisionOSMap;

/// Terrain elevation in metres at a location, from the DEM tiles the map has loaded, and past
/// `±85.0511°` the ground the polar cap draws; NaN without terrain or before a tile covering
/// the location arrived. A host anchors the scene on the terrain with it, so a height above
/// the anchor is a height above the ground.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`](super::maplibre_visionos_create) and not
/// have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_terrain_elevation(
    map: *const MaplibreVisionOSMap,
    latitude: f64,
    longitude: f64,
) -> f32 {
    // SAFETY: the caller upholds the handle contract documented above.
    unsafe { map.as_ref() }
        .and_then(|handle| {
            handle
                .map
                .context()
                .loaded_ground_cached(LatLon::new(latitude, longitude))
        })
        .map_or(f32::NAN, |elevation| elevation as f32)
}

/// Sets the ground heights in metres above the datum at `90° N` and `90° S`, where the polar
/// caps close the globe past `±85.0511°`; both `0` until set. Non-finite heights are ignored.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`](super::maplibre_visionos_create) and not
/// have been destroyed, or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_pole_elevations(
    map: *mut MaplibreVisionOSMap,
    north_meters: f32,
    south_meters: f32,
) {
    if !north_meters.is_finite() || !south_meters.is_finite() {
        return;
    }
    // SAFETY: the caller upholds the handle contract documented above.
    let Some(handle) = (unsafe { map.as_mut() }) else {
        return;
    };
    handle.map.set_polar_pole_elevations(PolarPoleElevations {
        north_meters,
        south_meters,
    });
}
