//! Which raster tiles the drapes drawn ahead of a view slot take.
#![allow(clippy::expect_used)]

use super::{cached_loose_raster_regions, PlannedRaster};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    io::tile_sources::RasterSourceId,
    render::eye_covering::{CurrentViewSlot, ViewSlotId},
    tcs::world::World,
};

#[test]
fn drapes_ahead_of_a_slot_take_the_tiles_it_requested() {
    let (style, view) = crate::render::projection::sea_eye();
    let mut world = World::default();
    let [requested, other] = [7, 8].map(|x| {
        let tile = WorldTileCoords::from((x, 5, ZoomLevel::new(4)));
        vec![(RasterSourceId::new(Some("imagery".to_owned())), vec![tile])]
    });
    PlannedRaster::keep(&mut world, ViewSlotId::from(1), requested.clone());
    PlannedRaster::keep(&mut world, ViewSlotId::from(2), other.clone());

    let mut ahead_of = |slot: Option<u32>| {
        world
            .resources
            .insert(CurrentViewSlot(slot.map(ViewSlotId::from)));
        cached_loose_raster_regions(&style, &view, &mut world).expect("raster tiles")
    };
    assert_eq!(ahead_of(Some(1)), requested);
    assert_eq!(ahead_of(Some(2)), other);
    for unplanned in [Some(3), None] {
        let own = ahead_of(unplanned);
        assert!(own != requested && own != other, "{unplanned:?}: {own:?}");
    }
}
