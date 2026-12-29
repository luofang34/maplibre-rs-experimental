//! Textures that are drawn although newer data for their tiles has arrived.

use super::RasterResources;
use crate::{coords::WorldTileCoords, raster::RasterSourceId};

impl RasterResources {
    /// Marks the texture of a tile whose CPU data changed for upload on the next Queue pass. The
    /// old texture is drawn until then, since the frame's budget may put the upload off; a tile
    /// that is now empty has none to wait for.
    pub(crate) fn tile_data_changed(
        &mut self,
        source: &RasterSourceId,
        coords: WorldTileCoords,
        has_image: bool,
    ) {
        if !has_image {
            self.remove_source_texture(source, coords);
            return;
        }
        self.mutation_gen = self.mutation_gen.wrapping_add(1);
        if !self.has_border(source) {
            if self.get_bound_texture(source, &coords).is_some() {
                self.outdated
                    .entry(source.clone())
                    .or_default()
                    .insert(coords);
            }
            return;
        }
        if let Some(b) = self.dem_bindings.get_mut(source)
            && let Some(e) = b.get_mut(&coords)
        {
            e.1 = None;
        }
    }

    /// Whether the tile binds an imagery texture of the newest data that arrived for it.
    pub(crate) fn imagery_is_current(
        &self,
        source: &RasterSourceId,
        coords: WorldTileCoords,
    ) -> bool {
        self.get_bound_texture(source, &coords).is_some()
            && !self
                .outdated
                .get(source)
                .is_some_and(|outdated| outdated.contains(&coords))
    }
}
