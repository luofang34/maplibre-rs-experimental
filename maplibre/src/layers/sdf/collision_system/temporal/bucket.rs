//! Placement states that share one text key, found by where their labels are anchored.

use super::state::{match_reach, position, State};
use crate::{coords::WorldTileCoords, sdf::Feature};

/// Buckets up to this long are scanned, which costs less than keeping them indexed.
const SCAN_LIMIT: usize = 16;

/// The states of one text key in the order they were added.
///
/// Many labels can share a text, such as house numbers or a constant `text-field`, so a longer
/// bucket is searched by the world column of its anchors instead of from end to end.
#[derive(Default)]
pub(super) struct StateBucket {
    states: Vec<State>,
    /// Present exactly while the bucket is longer than [`SCAN_LIMIT`].
    columns: Option<Box<AnchorColumns>>,
}

/// The zoom and anchor column of a state, and its place in the bucket.
type Entry = (u8, u32, u32);

/// One entry for every state of a bucket, in ascending order.
struct AnchorColumns(Vec<Entry>);

/// The column of a world `x` on a ring of `2^32` columns, equal for all copies of the world.
fn column(x: f64) -> u32 {
    (x.rem_euclid(1.0) * 4_294_967_296.0) as u32
}

fn entry(state: &State, place: u32) -> Entry {
    (state.zoom(), column(state.x()), place)
}

impl AnchorColumns {
    fn build(states: &[State]) -> Self {
        let mut entries: Vec<Entry> = states
            .iter()
            .zip(0_u32..)
            .map(|(state, place)| entry(state, place))
            .collect();
        entries.sort_unstable();
        Self(entries)
    }

    fn insert(&mut self, entry: Entry) {
        let at = self.0.partition_point(|other| *other < entry);
        self.0.insert(at, entry);
    }

    fn remove(&mut self, entry: Entry) {
        if let Ok(at) = self.0.binary_search(&entry) {
            self.0.remove(at);
        }
    }

    /// Visits the places of all states that a label anchored at world `x` in a tile of `zoom`
    /// can match, and of a few beyond.
    fn visit_near(&self, x: f64, zoom: u8, mut visit: impl FnMut(u32)) {
        let mut rest = self.0.as_slice();
        while let Some(&(state_zoom, ..)) = rest.first() {
            let (group, finer) = rest.split_at(rest.partition_point(|entry| entry.0 == state_zoom));
            rest = finer;
            let reach = match_reach(state_zoom, zoom);
            // One more column on each side covers the rounding of both ends.
            let low = column(x - reach).wrapping_sub(1);
            let high = column(x + reach).wrapping_add(1);
            let mut visit_range = |from: u32, to: u32| {
                let start = group.partition_point(|entry| entry.1 < from);
                group
                    .iter()
                    .skip(start)
                    .take_while(|entry| entry.1 <= to)
                    .for_each(|entry| visit(entry.2));
            };
            if low <= high {
                visit_range(low, high);
            } else {
                // Across the antimeridian the range is the end of the ring and its start.
                visit_range(low, u32::MAX);
                visit_range(0, high);
            }
        }
    }
}

impl StateBucket {
    pub(super) fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &State> {
        self.states.iter()
    }

    /// Updates every state; `update` leaves the anchor and zoom as they are.
    pub(super) fn for_each_mut(&mut self, update: impl FnMut(&mut State)) {
        self.states.iter_mut().for_each(update);
    }

    /// The place of the first added state that is the label of `feature` and passes `accept`.
    pub(super) fn position_of(
        &self,
        tile: WorldTileCoords,
        feature: &Feature,
        accept: impl Fn(&State) -> bool,
    ) -> Option<usize> {
        let found = |state: &State| state.matches(tile, feature) && accept(state);
        let Some(columns) = &self.columns else {
            return self.states.iter().position(found);
        };
        let mut first: Option<usize> = None;
        columns.visit_near(position(tile, feature)[0], u8::from(tile.z), |place| {
            let index = place as usize;
            if first.is_none_or(|first| index < first) && self.states.get(index).is_some_and(found)
            {
                first = Some(index);
            }
        });
        first
    }

    pub(super) fn find(
        &self,
        tile: WorldTileCoords,
        feature: &Feature,
        accept: impl Fn(&State) -> bool,
    ) -> Option<&State> {
        self.states.get(self.position_of(tile, feature, accept)?)
    }

    /// Adds a state and returns its place.
    pub(super) fn push(&mut self, state: State) -> usize {
        let index = self.states.len();
        if let (Some(columns), Ok(place)) = (&mut self.columns, u32::try_from(index)) {
            columns.insert(entry(&state, place));
        }
        self.states.push(state);
        self.sync_index_presence();
        index
    }

    /// Updates the state at `index`, which may move its anchor or change its zoom.
    pub(super) fn update<R>(
        &mut self,
        index: usize,
        update: impl FnOnce(&mut State) -> R,
    ) -> Option<R> {
        let place = u32::try_from(index).ok()?;
        let state = self.states.get_mut(index)?;
        let before = entry(state, place);
        let result = update(state);
        let after = entry(state, place);
        if let Some(columns) = self.columns.as_mut().filter(|_| after != before) {
            columns.remove(before);
            columns.insert(after);
        }
        Some(result)
    }

    /// Keeps the states `keep` accepts, in order. Returns whether any was dropped.
    pub(super) fn retain(&mut self, keep: impl FnMut(&mut State) -> bool) -> bool {
        let before = self.states.len();
        self.states.retain_mut(keep);
        let dropped = self.states.len() < before;
        if dropped {
            self.columns = None;
            self.sync_index_presence();
        }
        dropped
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.states.shrink_to_fit();
    }

    fn sync_index_presence(&mut self) {
        if self.states.len() <= SCAN_LIMIT {
            self.columns = None;
        } else if self.columns.is_none() {
            self.columns = Some(Box::new(AnchorColumns::build(&self.states)));
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
