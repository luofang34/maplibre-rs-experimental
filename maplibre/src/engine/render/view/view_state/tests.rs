use cgmath::{Deg, Rad};

use super::*;
use crate::{coords::WorldTileCoords, window::PhysicalSize};

#[test]
fn create_view_region_covers_antimeridian_neighbors_symmetrically_at_514x514() {
    let Some(size_514) = PhysicalSize::new(514, 514) else {
        panic!("514x514 is non-zero");
    };
    let view_514 = ViewState::new(
        size_514,
        WorldCoords::at_ground(TILE_SIZE / 2.0, TILE_SIZE / 2.0),
        Zoom::new(0.0),
        Deg(0.0),
        Rad(std::f64::consts::FRAC_PI_4),
    );
    let Some(region_514) = view_514.create_view_region(ZoomLevel::new(0), ViewStatePadding::Tight)
    else {
        panic!("view region for 514x514");
    };
    let coords_514: Vec<WorldTileCoords> = region_514.copies().collect();
    for x in [-1, 0, 1] {
        assert!(
            coords_514.contains(&WorldTileCoords {
                x,
                y: 0,
                z: ZoomLevel::new(0),
            }),
            "expected tile ({x}, 0, 0) in {coords_514:?}"
        );
    }

    let Some(size_256) = PhysicalSize::new(256, 256) else {
        panic!("256x256 is non-zero");
    };
    let view_256 = ViewState::new(
        size_256,
        WorldCoords::at_ground(TILE_SIZE / 2.0, TILE_SIZE / 2.0),
        Zoom::new(0.0),
        Deg(0.0),
        Rad(std::f64::consts::FRAC_PI_4),
    );
    let Some(region_256) = view_256.create_view_region(ZoomLevel::new(0), ViewStatePadding::Tight)
    else {
        panic!("view region for 256x256");
    };
    let coords_256: Vec<WorldTileCoords> = region_256.copies().collect();
    assert!(coords_256.contains(&WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(0),
    }));
    for x in [-1, 1] {
        assert!(
            !coords_256.contains(&WorldTileCoords {
                x,
                y: 0,
                z: ZoomLevel::new(0),
            }),
            "256x256 should not pull tile ({x}, 0, 0): {coords_256:?}"
        );
    }
}
