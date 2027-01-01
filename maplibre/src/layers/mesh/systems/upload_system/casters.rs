//! Visible and sunward shadow-caster tile protection and upload prioritization for meshes.

use rustc_hash::FxHashSet;

use crate::{
    coords::WorldTileCoords,
    io::tile_sources::TileKind,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        shadow::ShadowCasterTiles,
        tile_view_pattern::WgpuTileViewPattern,
    },
    tcs::world::World,
};

/// Collects viewport-visible tiles (tier 0) and offscreen sunward shadow casters (tier 1) so
/// upload ordering favors visible tiles while keeping shadow casters uploaded and eviction-safe.
pub(super) struct UploadTargets {
    pub(super) visible: FxHashSet<WorldTileCoords>,
    pub(super) protected: FxHashSet<WorldTileCoords>,
}

impl UploadTargets {
    pub(super) fn from_world(world: &World) -> Self {
        let mut visible = FxHashSet::default();
        let mut protected = FxHashSet::default();
        if let Some(Initialized(tvp)) = world.resources.get::<Eventually<WgpuTileViewPattern>>() {
            for view_tile in tvp.iter() {
                view_tile.render_kind(TileKind::Vector, |shape| {
                    let coords = shape.coords();
                    visible.insert(coords);
                    protected.insert(coords);
                });
            }
        }
        if let Some(casters) = world.resources.get::<ShadowCasterTiles>() {
            for &coords in &casters.0 {
                protected.insert(coords);
            }
        }
        Self { visible, protected }
    }

    #[inline]
    pub(super) fn priority(&self, coords: WorldTileCoords) -> u8 {
        if self.visible.contains(&coords) {
            0
        } else if self.protected.contains(&coords) {
            1
        } else {
            2
        }
    }
}

pub(super) fn bucket_bytes(b: &crate::mesh::AvailableMeshLayerBucket) -> usize {
    use std::mem::size_of;

    use crate::render::shaders::{FillShaderFeatureMetadata, MeshVertex};
    b.buffer.vertices.len() * size_of::<MeshVertex>()
        + b.buffer.indices.len() * size_of::<u32>()
        + b.vertex_colors.len() * size_of::<FillShaderFeatureMetadata>()
}

pub(super) type OffsetKey = (bool, WorldTileCoords, usize);
pub(super) type OffsetMap = rustc_hash::FxHashMap<OffsetKey, Vec<f32>>;

pub(super) fn sample_offsets(
    tiles: &crate::tcs::tiles::Tiles,
    dem_cfg: Option<&crate::terrain::source::DemSource>,
    work: &[(WorldTileCoords, bool)],
) -> OffsetMap {
    use crate::{
        io::vector_tile::MeshHeightMode,
        mesh::{elevation::sample_tile_ground_meters, MeshLayerBucketComponent},
        terrain::dem_lookup::DemLookup,
    };
    let (mut out, Some(cfg)) = (rustc_hash::FxHashMap::default(), dem_cfg) else {
        return rustc_hash::FxHashMap::default();
    };
    let lookup = DemLookup::build(tiles, cfg);
    for &(coords, has_g) in work {
        let Some(c) = has_g
            .then(|| tiles.query::<&MeshLayerBucketComponent>(coords))
            .flatten()
        else {
            continue;
        };
        for (k, b) in c
            .layers
            .iter()
            .enumerate()
            .map(|(i, b)| ((true, coords, i), b))
            .chain(
                c.pending_replacements
                    .iter()
                    .enumerate()
                    .map(|(i, b)| ((false, coords, i), b)),
            )
            .filter(|(_, b)| b.height_mode == MeshHeightMode::Ground)
        {
            out.insert(
                k,
                b.features
                    .iter()
                    .map(|s| sample_tile_ground_meters(b.coords, s.bbox_center, Some(&lookup)))
                    .collect(),
            );
        }
    }
    out
}
