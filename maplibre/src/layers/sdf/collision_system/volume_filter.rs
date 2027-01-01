//! Pluggable 3D volume containment and occlusion filter hooks for symbol collision epochs.

use std::sync::Arc;

pub use super::layer_pass::volume_fit::PolygonVolumeFilterFactory;
use crate::{
    coords::WorldTileCoords,
    render::{camera::ViewProjection, projection::ShaderProjectionData, view_state::ViewState},
    sdf::{Feature, SymbolLayerData},
    style::{layer::SymbolPaint, Style, StyleLayerId},
    tcs::world::World,
};

/// Visible symbol layer grouping passed to a [`CollisionVolumeFilterFactory`] per epoch.
pub struct CollisionVolumeLayerGroup<'a> {
    /// Interned identifier of the style layer.
    pub layer_id: StyleLayerId,
    /// Raw style layer id string.
    pub style_layer_id: &'a str,
    /// Index inside `style.layers`, when resolved.
    pub style_layer_idx: Option<usize>,
    /// Visible tiles supplying features for this layer group.
    pub coords: &'a [WorldTileCoords],
}

/// Snapshot of world and camera state available when constructing an epoch's volume filter.
pub struct CollisionVolumeEpochContext<'a> {
    /// World owning tile symbol components and terrain coverage resources.
    pub world: &'a World,
    /// Active map style.
    pub style: &'a Style,
    /// Camera view state for the placement epoch.
    pub view_state: &'a ViewState,
    /// GPU view-projection matrix for the epoch.
    pub gpu_vp: ViewProjection,
    /// Projection shader parameters matching `gpu_vp`.
    pub projection: &'a ShaderProjectionData,
    /// Visible layer groups scheduled in this collision epoch.
    pub groups: &'a [CollisionVolumeLayerGroup<'a>],
}

/// Per-epoch predicate filtering candidate symbol placements against 3D volume constraints.
pub trait CollisionVolumeFilter: Send + Sync + 'static {
    /// Returns `true` when any rectangle in `rectangles` should be blocked by volume constraints.
    fn blocks_candidate(
        &self,
        layer: &SymbolLayerData,
        layer_id: StyleLayerId,
        feature: &Feature,
        paint: &SymbolPaint,
        ground: (f64, f32),
        rectangles: &[Option<[f64; 4]>; 2],
    ) -> bool;
}

/// Constructs an optional [`CollisionVolumeFilter`] at the start of a collision epoch.
pub trait CollisionVolumeFilterFactory: Send + Sync + 'static {
    /// Builds a filter for `ctx`, or returns `None` when no active layer needs filtering.
    fn build_epoch_filter(
        &self,
        ctx: &CollisionVolumeEpochContext<'_>,
    ) -> Option<Box<dyn CollisionVolumeFilter>>;
}

/// `World` resource storing the active [`CollisionVolumeFilterFactory`].
pub struct CollisionVolumeFilterHook(pub Arc<dyn CollisionVolumeFilterFactory>);

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        CollisionVolumeEpochContext, CollisionVolumeFilter, CollisionVolumeFilterFactory,
        CollisionVolumeFilterHook,
    };
    use crate::{
        sdf::{Feature, SymbolLayerData},
        style::{layer::SymbolPaint, StyleLayerId},
        tcs::world::World,
    };

    struct BlockAllFilter;

    impl CollisionVolumeFilter for BlockAllFilter {
        fn blocks_candidate(
            &self,
            _layer: &SymbolLayerData,
            _layer_id: StyleLayerId,
            _feature: &Feature,
            _paint: &SymbolPaint,
            _ground: (f64, f32),
            _rectangles: &[Option<[f64; 4]>; 2],
        ) -> bool {
            true
        }
    }

    struct AlwaysBlockFactory;

    impl CollisionVolumeFilterFactory for AlwaysBlockFactory {
        fn build_epoch_filter(
            &self,
            _ctx: &CollisionVolumeEpochContext<'_>,
        ) -> Option<Box<dyn CollisionVolumeFilter>> {
            Some(Box::new(BlockAllFilter))
        }
    }

    #[test]
    fn custom_collision_volume_filter_hook_registers_in_world() {
        let mut world = World::default();
        world
            .resources
            .insert(CollisionVolumeFilterHook(Arc::new(AlwaysBlockFactory)));
        assert!(world.resources.exists::<CollisionVolumeFilterHook>());
    }
}
