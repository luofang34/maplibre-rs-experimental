//! Making a source's tiles again after its definition changed.

use super::{
    resource::RasterResources, RasterLayerData, RasterLayersDataComponent, RasterSourceId,
};
use crate::{
    coords::WorldTileCoords,
    io::{
        tile_retry::{self, RequestKind},
        tile_sources::tile_in_bounds,
    },
    render::eventually::Eventually,
    style::{source::Source, Style},
    tcs::world::World,
};

/// Makes the tiles of raster source `name` again after it was pointed at other tiles.
pub(crate) fn reload_raster_source(world: &mut World, style: &Style, name: &str) {
    let Some(Source::Raster(source)) = style.sources.get(name) else {
        return;
    };
    let zooms = source.minzoom.unwrap_or(0)..=source.maxzoom.unwrap_or(u8::MAX);
    let bounds = source.bounds;
    let affected = keep_reached_tiles(world, name, |coords| {
        zooms.contains(&u8::from(coords.z))
            && bounds.is_none_or(|bounds| tile_in_bounds(coords, bounds))
    });
    refetch(world, name, &affected);
}

/// Drops what source `name` shows in tiles it no longer reaches, picture and GPU texture. In the
/// others only markers of an absent picture go, and any picture stays until a new one replaces
/// it. Returns the tiles the source reaches.
pub(super) fn keep_reached_tiles(
    world: &mut World,
    name: &str,
    reached: impl Fn(WorldTileCoords) -> bool,
) -> Vec<WorldTileCoords> {
    let source = RasterSourceId::from(name);
    let coords: Vec<WorldTileCoords> = world.tiles.coords().collect();
    let (kept, dropped): (Vec<_>, Vec<_>) = coords.into_iter().partition(|&coords| reached(coords));
    for (tiles, keeps_picture) in [(&kept, true), (&dropped, false)] {
        for &coords in tiles {
            if let Some(component) = world
                .tiles
                .query_mut::<&mut RasterLayersDataComponent>(coords)
            {
                component.layers.retain(|layer| {
                    layer.source() != &source
                        || (keeps_picture && matches!(layer, RasterLayerData::Available(_)))
                });
            }
        }
    }
    if let Some(Eventually::Initialized(raster)) =
        world.resources.get_mut::<Eventually<RasterResources>>()
    {
        for &coords in &dropped {
            raster.remove_source_texture(&source, coords);
        }
    }
    crate::io::frame_signals::mark_dirty(world);
    kept
}

/// Asks source `name`, and no other, for `tiles` again.
pub(super) fn refetch(world: &mut World, name: &str, tiles: &[WorldTileCoords]) {
    if !tiles.is_empty() {
        tile_retry::refresh_tiles_for_sources(
            world,
            RequestKind::Raster,
            tiles,
            &[name.to_owned()],
        );
    }
}
