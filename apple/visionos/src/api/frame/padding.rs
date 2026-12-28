//! Padding of the viewport, for a map that something lies over.

use maplibre::{headless::map::HeadlessMap, render::camera::EdgeInsets};

use super::*;

/// Pads the viewport by logical pixels at each edge. Returns false, changing nothing, for a
/// value that is negative or not a finite number.
fn set_padding_impl(map: &mut HeadlessMap, padding: EdgeInsets) -> bool {
    let is_length = |value: f64| value.is_finite() && value >= 0.0;
    let EdgeInsets {
        top,
        bottom,
        left,
        right,
    } = padding;
    if ![top, bottom, left, right].into_iter().all(is_length) {
        return false;
    }
    map.set_padding(padding);
    true
}

/// Pads the viewport by logical pixels at each edge, as GL JS `setPadding`: the camera looks at
/// its center in the middle of what is left, while the map still fills the whole viewport.
/// Returns false, changing nothing, for a value that is negative or not a finite number.
///
/// The camera's pose stays the same, so changing the padding a little each frame moves the map
/// without a move of the camera. Eyes a compositor places are not padded.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] or be null, and then nothing is changed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_padding(
    map: *mut MaplibreVisionOSMap,
    top: f64,
    left: f64,
    bottom: f64,
    right: f64,
) -> bool {
    // SAFETY: the caller upholds the pointer contract documented above.
    let Some(handle) = (unsafe { map.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    set_padding_impl(
        &mut handle.map,
        EdgeInsets {
            top,
            bottom,
            left,
            right,
        },
    )
}

#[cfg(test)]
mod tests;
