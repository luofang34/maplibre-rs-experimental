//! Pointing a raster source at other tiles, as GL JS `RasterTileSource.setUrl` and `setTiles` do.

use super::{StyleChange, StyleMutationError};
use crate::style::{
    source::{Source, VectorSource},
    Style,
};

impl Style {
    /// Replaces the definition of a raster source, as GL JS `RasterTileSource.setUrl` and
    /// `setTiles` do. Its tiles are fetched again even from the same URLs, and each keeps its
    /// picture until the new one is there; tiles past the new bounds or zooms are empty at once.
    ///
    /// Refuses a `source` without `tiles`, since a TileJSON url is not fetched here.
    pub fn set_raster_source(
        &mut self,
        name: &str,
        source: VectorSource,
    ) -> Result<StyleChange, StyleMutationError> {
        let current = match self.sources.get_mut(name) {
            Some(Source::Raster(current)) => current,
            Some(_) => {
                return Err(StyleMutationError::NotARasterSource {
                    source_name: name.to_owned(),
                })
            }
            None => {
                return Err(StyleMutationError::UnknownSource {
                    source_name: name.to_owned(),
                })
            }
        };
        if source.tiles.is_none() {
            return Err(StyleMutationError::TileJsonNotSupported {
                source_name: name.to_owned(),
            });
        }
        *current = source;
        self.bump_revision();
        Ok(StyleChange {
            reloaded_raster_sources: vec![name.to_owned()],
            ..StyleChange::default()
        })
    }
}
