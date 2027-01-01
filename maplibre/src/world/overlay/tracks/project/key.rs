use cgmath::Matrix4;

use crate::{render::view_state::ViewState, style::Style, tcs::world::World, window::PhysicalSize};

/// Cache key distinguishing when [`super::HostTracks`] must re-project onto the viewport.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TrackViewKey {
    pub(crate) tracks_rev: u64,
    pub(crate) style_rev: u64,
    pub(crate) dem_epoch: u64,
    pub(crate) terrain_sig: u64,
    pub(crate) surface: (u32, u32),
    pub(crate) vp_bits: [[u64; 4]; 4],
    pub(crate) eye_bits: [u64; 3],
    pub(crate) pixel_ratio_bits: u32,
}

impl TrackViewKey {
    /// Captures the exact camera, viewport, and terrain revision key for caching.
    pub(crate) fn capture(
        tracks_rev: u64,
        style: &Style,
        view_state: &ViewState,
        world: &World,
        surface: PhysicalSize,
    ) -> Self {
        let vp_bits = globe_or_flat_vp_bits(style, view_state);
        let eye_bits = crate::render::projection::globe_camera_for_view(view_state)
            .map(|c| {
                let p = c.camera_position();
                [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]
            })
            .unwrap_or([0; 3]);
        Self {
            tracks_rev,
            style_rev: style.revision(),
            dem_epoch: crate::tcs::tile_epochs::dem_arrival_epoch(world),
            terrain_sig: compute_terrain_sig(style, world),
            surface: (surface.width(), surface.height()),
            vp_bits,
            eye_bits,
            pixel_ratio_bits: physical_pixel_ratio(world, view_state, surface).to_bits(),
        }
    }
}

fn compute_terrain_sig(style: &Style, world: &World) -> u64 {
    if style.terrain.is_none() {
        return 0;
    }
    let Some(index) = world
        .resources
        .get::<crate::terrain::coverage::TerrainCoverageIndex>()
    else {
        return 0;
    };
    let mut entries: Vec<(u8, i32, i32, u8, i32, i32)> = index
        .rendered_tiles()
        .map(|tile| {
            let dem = index.loaded_dem_for(tile);
            (
                u8::from(tile.z),
                tile.x,
                tile.y,
                dem.map_or(255, |d| u8::from(d.z)),
                dem.map_or(-1, |d| d.x),
                dem.map_or(-1, |d| d.y),
            )
        })
        .collect();
    entries.sort_unstable();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ index.exaggeration().to_bits();
    for (tz, tx, ty, dz, dx, dy) in entries {
        for v in [
            i64::from(tz),
            i64::from(tx),
            i64::from(ty),
            i64::from(dz),
            i64::from(dx),
            i64::from(dy),
        ] {
            h ^= v as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn globe_or_flat_vp_bits(style: &Style, view_state: &ViewState) -> [[u64; 4]; 4] {
    let uses_globe = style.projection.as_ref().is_some_and(|p| {
        p.projection_type
            .globe_transition(view_state.zoom().value())
            > 0.0
    });
    let mat: Matrix4<f64> = if uses_globe {
        crate::render::projection::globe_camera_for_view(view_state)
            .map(|c| c.wgpu_view_projection())
            .unwrap_or_else(|_| view_state.view_projection().0)
    } else {
        view_state.view_projection().0
    };
    let raw: [[f64; 4]; 4] = mat.into();
    raw.map(|col| col.map(f64::to_bits))
}

#[inline]
pub(super) fn physical_pixel_ratio(
    world: &World,
    view_state: &ViewState,
    surface: PhysicalSize,
) -> f32 {
    let sx = surface.width() as f64 / view_state.width().max(1.0);
    world
        .resources
        .get::<crate::render::view_state::DisplayPixelRatio>()
        .map_or(sx as f32, |r| r.0)
        .max(0.5)
}
