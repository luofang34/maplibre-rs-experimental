//! Terrain shadow-caster registration hook populated by `world::terrain`.

use rustc_hash::FxHashSet;

use crate::{coords::WorldTileCoords, tcs::world::World};

/// Terrain-provided callbacks for shadow atlas caching, visible-tile tracking, and draws.
#[derive(Clone, Copy)]
pub(crate) struct TerrainShadowCasterHook {
    /// Bind group layout entries for `@group(1)` in the terrain shadow vertex shader.
    pub(crate) bind_group_layout_entries: fn() -> Vec<wgpu::BindGroupLayoutEntry>,
    /// Hashes resident terrain DEM and draw state for [`super::ShadowCacheKey`].
    pub(crate) hash_state: fn(&World) -> u64,
    /// Appends visible terrain tile coordinates to `out` for sunward caster selection.
    pub(crate) extend_visible_tiles: fn(&World, &mut FxHashSet<WorldTileCoords>),
    /// Records terrain depth-only caster draws into `pass` using `pipeline`.
    pub(crate) draw: for<'w> fn(&mut wgpu::RenderPass<'w>, &'w wgpu::RenderPipeline, &'w World),
}
