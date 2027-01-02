//! Shared or per-source collision grids for a single symbol placement epoch.

use rustc_hash::FxHashMap;

use super::super::signatures::populate_obstructed_grid;
use crate::sdf::{collision_grid::CollisionGrid, obstacles::LabelObstacles};

/// Holds the shared collision grid and, when cross-source collisions are disabled,
/// lazy per-source grids initialized with host obstacles.
pub(super) struct EpochGrids {
    shared: CollisionGrid,
    cross_source: bool,
    per_source: FxHashMap<String, CollisionGrid>,
}

impl EpochGrids {
    pub(super) fn new(shared: CollisionGrid, cross_source: bool) -> Self {
        Self {
            shared,
            cross_source,
            per_source: FxHashMap::default(),
        }
    }

    pub(super) fn grid_for_mut(
        &mut self,
        source: Option<&str>,
        width: f64,
        height: f64,
        obstacles: Option<&LabelObstacles>,
    ) -> &mut CollisionGrid {
        if self.cross_source {
            return &mut self.shared;
        }
        let Some(name) = source else {
            return &mut self.shared;
        };
        if !self.per_source.contains_key(name) {
            let mut grid = CollisionGrid::new(width, height);
            populate_obstructed_grid(&mut grid, width, height, obstacles);
            self.per_source.insert(name.to_owned(), grid);
        }
        match self.per_source.get_mut(name) {
            Some(grid) => grid,
            None => &mut self.shared,
        }
    }

    pub(super) fn into_shared(self) -> CollisionGrid {
        self.shared
    }
}

pub(super) fn build_volume_filter(
    world: &crate::tcs::world::World,
    style: &crate::style::Style,
    view_state: &crate::render::view_state::ViewState,
    gpu_vp: crate::render::camera::ViewProjection,
    projection: &crate::render::projection::ShaderProjectionData,
    groups: &[super::super::signatures::EpochGroup],
) -> Option<Box<dyn super::super::volume_filter::CollisionVolumeFilter>> {
    use super::super::volume_filter::{
        CollisionVolumeEpochContext, CollisionVolumeFilterHook, CollisionVolumeLayerGroup,
    };
    let hook = world.resources.get::<CollisionVolumeFilterHook>()?;
    let volume_groups: Vec<_> = groups
        .iter()
        .map(|g| CollisionVolumeLayerGroup {
            layer_id: g.layer_id,
            style_layer_id: &g.style_layer_id,
            style_layer_idx: g.style_layer_idx,
            coords: &g.coords,
        })
        .collect();
    hook.0.build_epoch_filter(&CollisionVolumeEpochContext {
        world,
        style,
        view_state,
        gpu_vp,
        projection,
        groups: &volume_groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_source_enabled_shares_grid_and_disabled_isolates_sources_with_obstacles() {
        let mut obstacles = LabelObstacles::default();
        obstacles.replace(vec![[100.0, 100.0, 120.0, 120.0]]);
        let label = [10.0, 10.0, 40.0, 30.0];
        let blocked = [105.0, 105.0, 115.0, 115.0];

        let mut shared_on = CollisionGrid::new(256.0, 256.0);
        populate_obstructed_grid(&mut shared_on, 256.0, 256.0, Some(&obstacles));
        let mut cross_on = EpochGrids::new(shared_on, true);
        cross_on
            .grid_for_mut(Some("src-a"), 256.0, 256.0, Some(&obstacles))
            .insert(label);
        assert!(cross_on
            .grid_for_mut(Some("src-b"), 256.0, 256.0, Some(&obstacles))
            .overlaps(label));
        assert!(cross_on
            .grid_for_mut(Some("src-b"), 256.0, 256.0, Some(&obstacles))
            .overlaps(blocked));

        let mut shared_off = CollisionGrid::new(256.0, 256.0);
        populate_obstructed_grid(&mut shared_off, 256.0, 256.0, Some(&obstacles));
        let mut cross_off = EpochGrids::new(shared_off, false);
        cross_off
            .grid_for_mut(Some("src-a"), 256.0, 256.0, Some(&obstacles))
            .insert(label);
        assert!(cross_off
            .grid_for_mut(Some("src-a"), 256.0, 256.0, Some(&obstacles))
            .overlaps(label));
        let grid_b = cross_off.grid_for_mut(Some("src-b"), 256.0, 256.0, Some(&obstacles));
        assert!(!grid_b.overlaps(label));
        assert!(grid_b.overlaps(blocked));
    }
}
