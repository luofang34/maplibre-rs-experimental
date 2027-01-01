//! Coarse height tiles all around the eye, so that a turn does not uncover flat ground.

use super::ANCESTOR_ZOOM;
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    tcs::tiles::Tiles,
    terrain::{dem::dem_tile_coords, DemTileComponent},
};

/// The zoom of the surroundings. A tile and its neighbours reach further than 150 km to every
/// side up to 60 degrees of latitude, and hills still show.
const ZOOM: u8 = 7;

/// How many zoom levels the nearest tile in view is finer than the farthest, at least, where
/// the view reaches into its surroundings. A map seen from above does not.
const DEPTH: u8 = 3;

/// How many tiles are asked for ahead of the surroundings: the ancestors for culling and the
/// ground nearest to the eye.
const ASKED_FIRST: usize = 12;

/// Puts the height tiles around the first and nearest of `tiles` into the ordered `wanted`.
///
/// One that covers several tiles still waiting for their turn goes ahead of them. The others
/// go last, for the ground that a turn brings into view.
pub(super) fn insert(
    tiles: impl Iterator<Item = WorldTileCoords>,
    loaded: &Tiles,
    (minzoom, maxzoom): (u8, u8),
    wanted: &mut Vec<WorldTileCoords>,
) {
    let fine = tiles.filter_map(|coords| dem_tile_coords(coords, minzoom, maxzoom));
    let Some(center) = center(fine, minzoom) else {
        return;
    };
    let mut ring = [WorldTileCoords::default(); 9];
    let mut ring_len = 0usize;
    let mut any_missing = false;
    for coords in around(center) {
        if let Some(slot) = ring.get_mut(ring_len) {
            *slot = coords;
            ring_len += 1;
            any_missing |= !has_heights(coords, loaded);
        }
    }
    let Some(ring_slice) = ring.get(..ring_len) else {
        return;
    };
    if !any_missing {
        wanted.extend_from_slice(ring_slice);
        return;
    }
    let place = wanted
        .iter()
        .enumerate()
        .filter(|(_, coords)| !has_heights(**coords, loaded))
        .nth(ASKED_FIRST)
        .map_or(wanted.len(), |(place, _)| place);
    if place >= wanted.len() {
        wanted.extend_from_slice(ring_slice);
        return;
    }
    let mut counts = [0_u16; 9];
    for &coords in wanted.iter().skip(place) {
        if let Some(coarse) = bare_ancestor(coords, loaded)
            && let Some(idx) = ring_slice.iter().position(|&c| c == coarse)
            && let Some(count) = counts.get_mut(idx)
        {
            *count = count.saturating_add(1);
        }
    }
    let mut ahead = [WorldTileCoords::default(); 9];
    let mut ahead_len = 0usize;
    let mut last = [WorldTileCoords::default(); 9];
    let mut last_len = 0usize;
    for (idx, &coarse) in ring_slice.iter().enumerate() {
        if counts.get(idx).copied().unwrap_or(0) > 1 {
            if let Some(slot) = ahead.get_mut(ahead_len) {
                *slot = coarse;
                ahead_len += 1;
            }
        } else if let Some(slot) = last.get_mut(last_len) {
            *slot = coarse;
            last_len += 1;
        }
    }
    if ahead_len > 0
        && let Some(ahead_slice) = ahead.get(..ahead_len)
    {
        wanted.splice(place..place, ahead_slice.iter().copied());
    }
    if let Some(last_slice) = last.get(..last_len) {
        wanted.extend_from_slice(last_slice);
    }
}

/// The coarse tile below the nearest of `fine`, if the view reaches into the surroundings and
/// they are finer than the ancestor that culling asks for.
fn center(fine: impl Iterator<Item = WorldTileCoords>, minzoom: u8) -> Option<WorldTileCoords> {
    let mut fine = fine.peekable();
    let nearest = *fine.peek()?;
    let farthest = fine.map(|coords| u8::from(coords.z)).min()?;
    let reaches = u8::from(nearest.z).checked_sub(DEPTH)? >= farthest.max(ZOOM);
    (reaches && ZOOM > ANCESTOR_ZOOM.max(minzoom))
        .then(|| ancestor(nearest))
        .flatten()
}

/// `center` and its neighbours, across the date line but not across a pole.
fn around(center: WorldTileCoords) -> impl Iterator<Item = WorldTileCoords> {
    let count = 1_i32 << ZOOM;
    [0, -1, 1].into_iter().flat_map(move |south| {
        [0, -1, 1].into_iter().filter_map(move |east| {
            let y = center.y + south;
            (0..count).contains(&y).then(|| WorldTileCoords {
                x: (center.x + east).rem_euclid(count),
                y,
                z: center.z,
            })
        })
    })
}

fn ancestor(coords: WorldTileCoords) -> Option<WorldTileCoords> {
    let mut current = coords;
    while u8::from(current.z) > ZOOM {
        current = current.get_parent()?;
    }
    (current.z == ZoomLevel::new(ZOOM)).then_some(current)
}

/// The coarse tile above `coords`, if neither the tile nor one in between has heights.
fn bare_ancestor(coords: WorldTileCoords, loaded: &Tiles) -> Option<WorldTileCoords> {
    let mut current = coords;
    while u8::from(current.z) > ZOOM {
        if has_heights(current, loaded) {
            return None;
        }
        current = current.get_parent()?;
    }
    ancestor(current)
}

fn has_heights(coords: WorldTileCoords, loaded: &Tiles) -> bool {
    matches!(
        loaded.query::<&DemTileComponent>(coords),
        Some(DemTileComponent::Loaded(_))
    )
}

#[cfg(test)]
mod tests;
