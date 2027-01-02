//! What a host needs to render on demand: whether the map needs another frame, which resources
//! became ready, and what each frame cost.
//!
//! The map is dirty after data arrives or the style changes, stays animating while labels fade
//! or terrain drapes wait for their redraw budget, needs a frame while tile requests are in
//! flight or loaded tiles wait for their upload, and needs one after the camera moves. A frame's
//! statistics are gathered as its stages run and closed at the end of the schedule.

pub(crate) use crate::io::frame_signals::{
    count_drape_redraws, defer_uploads, host_frame_in_progress, initial_load_complete,
    keep_animating, mark_dirty, reset_initial_load, resource_ready, signals, FrameSignals,
};
#[cfg(feature = "headless")]
pub(crate) use crate::io::frame_signals::{total_frame_stats, FollowUp};
pub use crate::io::frame_signals::{EyeInFrame, FrameStats, RedrawReasons, ResourceReady};
use crate::{render::eye_covering::CurrentViewSlot, tcs::world::World};

/// The eye being drawn: its index in an XR frame, 0 otherwise. A view slot is a view of its own,
/// also where it reuses the covering of another.
pub(crate) fn eye_index(world: &World) -> usize {
    let slot = world.resources.get::<CurrentViewSlot>();
    if slot.is_some_and(|slot| slot.0.is_some()) {
        return 0;
    }
    world
        .resources
        .get::<EyeInFrame>()
        .map_or(0, |eye| eye.index)
}

/// The camera the view being drawn had when it was drawn last.
pub(crate) fn last_camera(world: &World) -> Option<&[f64; 24]> {
    let signals = world.resources.get::<FrameSignals>()?;
    signals.cameras.get(eye_index(world))
}

/// Whether the camera differs from the one its view drew last, as while a gesture runs.
pub(crate) fn camera_moved(
    world: &World,
    view_state: &crate::render::view_state::ViewState,
) -> bool {
    last_camera(world).is_some_and(|drawn| *drawn != camera_of(view_state))
}

/// Whether the map's own camera changed since the last frame, or was never part of one.
///
/// Unlike [`camera_moved`] this asks for the host between frames. After a frame of several
/// views it compares with the map's own camera at the end of that frame, since the views have
/// cameras of their own, which the host hands over with each frame.
pub(crate) fn own_camera_moved(
    world: &World,
    view_state: &crate::render::view_state::ViewState,
) -> bool {
    world
        .resources
        .get::<FrameSignals>()
        .is_some_and(|signals| {
            let seen = signals
                .undrawn_camera
                .as_ref()
                .or_else(|| signals.cameras.get(eye_index(world)));
            seen != Some(&camera_of(view_state))
        })
}

/// Takes the map's own camera as seen by the frame of several views that just ended.
#[cfg(feature = "headless")]
pub(crate) fn remember_own_camera(
    world: &mut World,
    view_state: &crate::render::view_state::ViewState,
) {
    signals(world).undrawn_camera = Some(camera_of(view_state));
}

/// Makes the camera changes since `revision`, one for each view that moved in a frame of several
/// views, a single change.
#[cfg(feature = "headless")]
pub(crate) fn count_one_camera_change(world: &mut World, revision: u64) {
    let signals = signals(world);
    if signals.camera_revision != revision {
        signals.camera_revision = revision.wrapping_add(1);
    }
}

pub(crate) fn camera_of(view_state: &crate::render::view_state::ViewState) -> [f64; 24] {
    let matrix: [[f64; 4]; 4] = view_state.view_projection().0.into();
    let mut flat = [0.0; 24];
    for (dst, src) in flat.as_chunks_mut::<4>().0.iter_mut().zip(matrix.iter()) {
        dst.copy_from_slice(src);
    }
    // Over a cap the flat camera stops at the last row of tiles while a free pose moves on.
    if let Some(pose) = view_state.globe_pose() {
        for (dst, &src) in flat.iter_mut().skip(16).zip(
            pose.target
                .iter()
                .chain(pose.orientation.iter())
                .chain(std::iter::once(&pose.distance_meters)),
        ) {
            *dst = src;
        }
    }
    flat
}

#[cfg(test)]
mod tests;
