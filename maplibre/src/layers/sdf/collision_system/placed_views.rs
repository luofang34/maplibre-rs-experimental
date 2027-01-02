//! Keeps the labels each view of a map has placed apart, while one view after the other is drawn.

use rustc_hash::FxHashMap;

use super::{upload_diff, view_placement::ViewPlacement, CollisionSystem, SymbolDrawRuns};
use crate::{
    context::MapContext,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        eye_covering::ViewSlotId,
    },
    sdf::{
        covering::{PlacedSymbolTiles, SymbolCovering},
        obstacles::LabelObstacles,
        query::{PlacedSymbols, PlacementBearing, PlacementPitch},
        SymbolBufferPool,
    },
    tcs::{resources::Resources, world::World},
};

/// The placement of the view that is shown.
#[derive(Default)]
struct ShownPlacement(Box<ViewPlacement>);

/// Everything the world holds for the placement of one view.
#[derive(Default)]
struct PlacedView {
    placement: Option<ShownPlacement>,
    symbols: Option<PlacedSymbols>,
    bearing: Option<PlacementBearing>,
    pitch: Option<PlacementPitch>,
    tiles: Option<PlacedSymbolTiles>,
    draw_runs: Option<SymbolDrawRuns>,
    covering: Option<SymbolCovering>,
    obstacles: Option<LabelObstacles>,
}

impl PlacedView {
    /// Exchanges what is kept here with what the world shows.
    fn swap_with(&mut self, resources: &mut Resources) {
        let Self {
            placement,
            symbols,
            bearing,
            pitch,
            tiles,
            draw_runs,
            covering,
            obstacles,
        } = self;
        swap(placement, resources);
        swap(symbols, resources);
        swap(bearing, resources);
        swap(pitch, resources);
        swap(tiles, resources);
        swap(draw_runs, resources);
        swap(covering, resources);
        swap(obstacles, resources);
    }
}

fn swap<R: 'static>(kept: &mut Option<R>, resources: &mut Resources) {
    let shown = resources.remove::<R>();
    if let Some(next) = kept.take() {
        resources.insert(next);
    }
    *kept = shown;
}

/// The views of a map that place labels. The world holds what belongs to the shown view, and
/// this what belongs to every other; a view is a slot, or `None` for the map's own.
#[derive(Default)]
pub(crate) struct PlacedViews {
    shown: Option<ViewSlotId>,
    others: FxHashMap<Option<ViewSlotId>, PlacedView>,
}

impl PlacedViews {
    /// Lets the world show what `view` placed: its labels are queried, drawn and placed next.
    pub(crate) fn show(world: &mut World, view: Option<ViewSlotId>) {
        let views = world.resources.get_or_init_mut::<Self>();
        if views.shown == view {
            return;
        }
        let before = std::mem::replace(&mut views.shown, view);
        let mut placed = views.others.remove(&view).unwrap_or_default();
        placed.swap_with(&mut world.resources);
        let views = world.resources.get_or_init_mut::<Self>();
        views.others.insert(before, placed);
    }

    /// Replaces the obstacles of `slot` while it is not shown; true when they changed.
    pub(crate) fn set_obstacles(world: &mut World, slot: ViewSlotId, boxes: Vec<[f64; 4]>) -> bool {
        let views = world.resources.get_or_init_mut::<Self>();
        let view = views.others.entry(Some(slot)).or_default();
        view.obstacles
            .get_or_insert_with(LabelObstacles::default)
            .replace(boxes)
    }

    /// Drops all that a removed `slot` placed.
    pub(crate) fn forget(world: &mut World, slot: ViewSlotId) {
        if let Some(views) = world.resources.get_mut::<Self>() {
            views.others.remove(&Some(slot));
        }
    }

    /// The symbol tiles of the views that are not shown.
    pub(crate) fn other_coverings(world: &World) -> impl Iterator<Item = &SymbolCovering> {
        let views = world.resources.get::<Self>().into_iter();
        views.flat_map(|views| views.others.values().filter_map(|v| v.covering.as_ref()))
    }
}

impl CollisionSystem {
    /// Takes up the placement of the shown view. Its records that other views replaced in the
    /// symbol buffer are written again first, because the view draws from them also in a frame
    /// that places nothing.
    pub(super) fn enter_view(&mut self, ctx: &mut MapContext) {
        let resources = &mut ctx.world.resources;
        self.records.writer = resources.get_or_init_mut::<PlacedViews>().shown;
        let shown = resources.get_or_init_mut::<ShownPlacement>();
        std::mem::swap(&mut self.view, &mut shown.0);
        if self.view.replaced.is_empty() {
            return;
        }
        let replaced = std::mem::take(&mut self.view.replaced);
        let Some(Initialized(pool)) = resources.get::<Eventually<SymbolBufferPool>>() else {
            return;
        };
        for old in replaced {
            let (coords, _) = old.bucket;
            let entry = pool.as_ref().get_layers(coords).and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.allocation_id() == old.allocation_id)
            });
            if let Some(entry) = entry {
                upload_diff::diff_and_upload_bucket_with_scratch(
                    pool,
                    &ctx.renderer.queue,
                    entry,
                    &mut self.records,
                    old.quads,
                    &mut self.scratch,
                );
            }
        }
    }

    /// Leaves the placement of the shown view in the world, and gives the other views the
    /// records of theirs it replaced in the symbol buffer.
    pub(super) fn leave_view(&mut self, world: &mut World) {
        let shown = world.resources.get_or_init_mut::<ShownPlacement>();
        std::mem::swap(&mut self.view, &mut shown.0);
        if self.records.replaced.is_empty() {
            return;
        }
        let views = world.resources.get_or_init_mut::<PlacedViews>();
        for old in self.records.replaced.drain(..) {
            let owner = views
                .others
                .get_mut(&old.writer)
                .and_then(|view| view.placement.as_mut());
            if let Some(ShownPlacement(owner)) = owner
                && owner
                    .uploaded
                    .get(&old.bucket)
                    .is_some_and(|placed| placed.allocation_id == old.allocation_id)
            {
                owner.replaced.push(old);
            }
        }
    }
}
