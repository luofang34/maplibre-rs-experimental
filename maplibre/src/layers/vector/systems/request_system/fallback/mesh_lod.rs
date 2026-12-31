//! Velocity-aware prefetch and HLOD ancestor planner for 3D mesh and active motion views.

use rustc_hash::FxHashSet;

use super::super::velocity::{
    self, normalized_position, CameraVelocityState, MIN_REVERSAL_TILE_SPEED,
};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    io::tile_sources::{outside_source_bounds, TileKind},
    mesh::style_has_mesh_layers,
    render::{memory_budget::MemoryBudget, shadow::ShadowCasterTiles, view_state::ViewState},
    style::Style,
    tcs::world::World,
    terrain::request_system::{DrapePrefetchRequests, DrapeRequests},
};

const CRUISE_TILE_SPEED: f64 = 0.10;
const CRUISE_NORM_SPEED: f64 = 2.5e-5;
const TELEPORT_TILE_SPEED: f64 = 64.0;
const ZOOM_REGIME_RATE: f64 = 0.15;
const MAX_FORWARD_STEPS: f64 = 3.0;
const MAX_COARSE_HLOD_TILES: usize = 4;
const MAX_FORWARD_CONE_TILES: usize = 6;
const MAX_DIVE_CHILD_TILES: usize = 4;
const MAX_CLIMB_PARENT_TILES: usize = 4;
const MAX_TOTAL_MESH_PREFETCH: usize = 8;
const MAX_SUPPORTED_ZOOM: u8 = 24;

type TileVec = Vec<WorldTileCoords>;

/// Read-only telemetry snapshot of the latest velocity-aware prefetch planning pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrefetchStats {
    pub(crate) last_prefetch_tiles: usize,
    pub(crate) last_coarse_hlod_tiles: usize,
    pub(crate) last_forward_cone_tiles: usize,
    pub(crate) last_dive_child_tiles: usize,
    pub(crate) last_climb_parent_tiles: usize,
    pub(crate) last_cancelled_on_reversal: usize,
    pub(crate) suppressed_memory_tight: bool,
    pub(crate) reversal_detected: bool,
}

/// Returns how many speculative prefetch tiles were planned on the latest pass.
pub(crate) fn last_prefetch_tiles(world: &World) -> usize {
    world
        .resources
        .get::<PrefetchStats>()
        .map_or(0, |s| s.last_prefetch_tiles)
}

/// Returns whether prefetch stats or memory budget require cancelling speculative tiles.
pub(in crate::layers::vector::systems::request_system) fn should_suppress_prefetch(
    world: &World,
) -> bool {
    let s = world
        .resources
        .get::<PrefetchStats>()
        .copied()
        .unwrap_or_default();
    s.reversal_detected || s.suppressed_memory_tight || is_memory_tight(world)
}

fn is_memory_tight(world: &World) -> bool {
    world
        .resources
        .get::<MemoryBudget>()
        .is_some_and(MemoryBudget::is_tight)
}

/// Records that speculative prefetch was suppressed for the current frame.
pub(super) fn record_suppressed(world: &mut World, memory_tight: bool) {
    let _prev = last_prefetch_tiles(world);
    world.resources.insert(PrefetchStats {
        suppressed_memory_tight: memory_tight,
        ..PrefetchStats::default()
    });
}

/// Loads drape, terrain prefetch, drape base ancestor, and shadow caster tile lists.
pub(in crate::layers::vector::systems::request_system) fn load_frame_sources(
    world: &World,
    draped: bool,
) -> (TileVec, TileVec, TileVec, TileVec) {
    let drape = |r: &DrapeRequests| r.0.clone();
    let drapes = draped
        .then(|| world.resources.get::<DrapeRequests>().map(drape))
        .flatten()
        .unwrap_or_default();
    let pref = |r: &DrapePrefetchRequests| r.0.clone();
    let prefetch = draped
        .then(|| world.resources.get::<DrapePrefetchRequests>().map(pref))
        .flatten()
        .unwrap_or_default();
    let anc = if draped {
        super::draped::plan_drape_base_ancestors(world, &drapes)
    } else {
        Vec::new()
    };
    let casters = world
        .resources
        .get::<ShadowCasterTiles>()
        .map_or_else(Vec::new, |c| c.0.clone());
    (drapes, prefetch, anc, casters)
}

/// Combines velocity-aware mesh prefetch with optional `wasm32` non-terrain fallbacks.
pub(super) fn plan_with_web(
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
    view_tiles: &[WorldTileCoords],
    (level, max_zoom, min_zoom): (u8, Option<u8>, Option<u8>),
    (tight_covering, is_web): (bool, bool),
) -> (TileVec, TileVec, bool) {
    let zoom_bounds = (level, max_zoom, min_zoom);
    let mut extra = plan_mesh_velocity_prefetch(style, view_state, world, view_tiles, zoom_bounds);
    if style.terrain.is_some() || view_tiles.is_empty() || !is_web || view_state.has_external_view()
    {
        return (extra, Vec::new(), false);
    }
    let plan = super::web::plan_web_fallbacks(
        style,
        view_state,
        world,
        view_tiles,
        (level, max_zoom, min_zoom, tight_covering),
    );
    if plan.skip_empty && extra.is_empty() {
        return (plan.extra_requests, Vec::new(), true);
    }
    for coords in plan.extra_requests {
        if !extra.contains(&coords) {
            extra.push(coords);
        }
    }
    (extra, plan.handoff_parents, false)
}

/// Plans velocity-aware HLOD ancestors, forward cone tiles, and dive child tiles on both
/// native and `wasm32` (including when `style.terrain.is_some()`).
pub(super) fn plan_mesh_velocity_prefetch(
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
    view_tiles: &[WorldTileCoords],
    (level, max_zoom, min_zoom): (u8, Option<u8>, Option<u8>),
) -> TileVec {
    let vel = velocity::current_velocity(world);
    let zoom = view_state.zoom().value();
    let active =
        style_has_mesh_layers(style) || vel.has_active_3d_velocity(zoom) || vel.reversal_detected;
    if !active || is_memory_tight(world) {
        record_suppressed(world, active && is_memory_tight(world));
        return Vec::new();
    }
    let prev_tiles = last_prefetch_tiles(world);
    if vel.reversal_detected {
        if prev_tiles > 0 {
            crate::render::frame_signals::keep_animating(world);
        }
        world.resources.insert(PrefetchStats {
            last_cancelled_on_reversal: prev_tiles,
            reversal_detected: true,
            ..PrefetchStats::default()
        });
        return Vec::new();
    }
    let mut seen: FxHashSet<WorldTileCoords> = view_tiles
        .iter()
        .filter_map(|c| c.wrapped().map(|(w, _)| w))
        .collect();
    if style.terrain.is_some() {
        if let Some(drapes) = world.resources.get::<DrapeRequests>() {
            seen.extend(drapes.0.iter().filter_map(|c| c.wrapped().map(|(w, _)| w)));
        }
    }
    let base_z = max_zoom.map_or(level, |m| level.min(m));
    let center = normalized_position(view_state, zoom);
    let (planned, stats) =
        plan_from_velocity(style, vel, center, (base_z, max_zoom, min_zoom), &mut seen);
    world.resources.insert(stats);
    planned
}

struct Planner<'a> {
    style: &'a Style,
    vel: CameraVelocityState,
    center: [f64; 2],
    dt: f64,
    seen: &'a mut FxHashSet<WorldTileCoords>,
    out: TileVec,
}

impl Planner<'_> {
    fn push(&mut self, tile: WorldTileCoords) -> bool {
        if !outside_source_bounds(self.style, TileKind::Vector, tile) && self.seen.insert(tile) {
            self.out.push(tile);
            return true;
        }
        false
    }

    fn hlod_ring(&mut self, base_z: u8, min_zoom: Option<u8>, deltas: &[u8], cap: usize) -> usize {
        let proj = projected_norm(self.center, self.vel, base_z, self.dt);
        let mut added = 0;
        for &delta in deltas {
            let Some(tz) = base_z
                .checked_sub(delta)
                .filter(|&z| min_zoom.is_none_or(|m| z >= m))
            else {
                continue;
            };
            for [nx, ny] in [proj, self.center] {
                if added >= cap {
                    return added;
                }
                if tile_from_norm(nx, ny, tz).is_some_and(|t| self.push(t)) {
                    added += 1;
                }
            }
        }
        added
    }

    fn dive_children(&mut self, base_z: u8, max_zoom: Option<u8>) -> usize {
        let cz = base_z.saturating_add(1);
        let cap = MAX_DIVE_CHILD_TILES.min(MAX_TOTAL_MESH_PREFETCH.saturating_sub(self.out.len()));
        if cz > MAX_SUPPORTED_ZOOM || max_zoom.is_some_and(|m| cz > m) || cap == 0 {
            return 0;
        }
        let proj = projected_norm(self.center, self.vel, base_z, self.dt * 0.5);
        let [nx, ny] = proj;
        let Some(origin) = tile_from_norm(nx, ny, cz) else {
            return 0;
        };
        let mut added = usize::from(self.push(origin));
        if self.vel.speed_norm_xy() * f64::from(1_i32 << u32::from(cz)) >= MIN_REVERSAL_TILE_SPEED {
            return added + self.forward_cone(proj, cz, cap.saturating_sub(added));
        }
        for (dx, dy) in [(1, 0), (0, 1), (1, 1)] {
            if added < cap && offset_tile(origin, dx, dy).is_some_and(|t| self.push(t)) {
                added += 1;
            }
        }
        added
    }

    fn forward_cone(&mut self, center: [f64; 2], z: u8, cap: usize) -> usize {
        let [vx, vy] = self.vel.v_norm_xy;
        let speed = vx.hypot(vy);
        let [cx, cy] = center;
        let Some(origin) = (speed > 0.0 && z <= MAX_SUPPORTED_ZOOM && cap > 0)
            .then(|| tile_from_norm(cx, cy, z))
            .flatten()
        else {
            return 0;
        };
        let (dx_h, dy_h) = rotated_heading(vx / speed, vy / speed, self.vel.v_bearing, self.dt);
        let cos_min = if self.vel.v_bearing.abs() > 0.15 {
            0.35
        } else {
            0.5
        };
        let reach = (speed * f64::from(1_i32 << u32::from(z)) * self.dt)
            .clamp(1.0, MAX_FORWARD_STEPS)
            .ceil() as i32;
        let mut cands = Vec::new();
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let dist = f64::from(dx).hypot(f64::from(dy));
                let align = if dist > 0.0 {
                    (f64::from(dx) * dx_h + f64::from(dy) * dy_h) / dist
                } else {
                    -1.0
                };
                if dist <= f64::from(reach) + 0.5 && align >= cos_min {
                    if let Some(t) = offset_tile(origin, dx, dy) {
                        if !outside_source_bounds(self.style, TileKind::Vector, t)
                            && !self.seen.contains(&t)
                        {
                            cands.push((dist - align * 0.75, t));
                        }
                    }
                }
            }
        }
        cands.sort_by(|a, b| a.0.total_cmp(&b.0));
        cands
            .into_iter()
            .take(cap)
            .filter(|(_, t)| self.push(*t))
            .count()
    }
}

fn plan_from_velocity(
    style: &Style,
    vel: CameraVelocityState,
    center: [f64; 2],
    (base_z, max_zoom, min_zoom): (u8, Option<u8>, Option<u8>),
    seen: &mut FxHashSet<WorldTileCoords>,
) -> (TileVec, PrefetchStats) {
    let speed = vel.speed_norm_xy();
    let tile_speed = if base_z <= MAX_SUPPORTED_ZOOM {
        speed * f64::from(1_i32 << u32::from(base_z))
    } else {
        0.0
    };
    if tile_speed > TELEPORT_TILE_SPEED {
        return (Vec::new(), PrefetchStats::default());
    }
    let dt = (0.5 + tile_speed * 0.8).clamp(0.5, 1.5);
    let mut p = Planner {
        style,
        vel,
        center,
        dt,
        seen,
        out: Vec::new(),
    };
    let mut s = PrefetchStats::default();
    let cruise = tile_speed >= CRUISE_TILE_SPEED || (base_z <= 12 && speed >= CRUISE_NORM_SPEED);
    if vel.v_zoom > ZOOM_REGIME_RATE {
        s.last_dive_child_tiles = p.dive_children(base_z, max_zoom);
    }
    if vel.v_zoom < -ZOOM_REGIME_RATE {
        s.last_climb_parent_tiles = p.hlod_ring(base_z, min_zoom, &[1], MAX_CLIMB_PARENT_TILES);
    }
    if cruise {
        let cap = MAX_COARSE_HLOD_TILES.min(MAX_TOTAL_MESH_PREFETCH.saturating_sub(p.out.len()));
        s.last_coarse_hlod_tiles = p.hlod_ring(base_z, min_zoom, &[2, 1], cap);
    }
    if tile_speed >= MIN_REVERSAL_TILE_SPEED || cruise {
        let cap = MAX_FORWARD_CONE_TILES.min(MAX_TOTAL_MESH_PREFETCH.saturating_sub(p.out.len()));
        s.last_forward_cone_tiles = p.forward_cone(center, base_z, cap);
    }
    s.last_prefetch_tiles = s.last_coarse_hlod_tiles
        + s.last_forward_cone_tiles
        + s.last_dive_child_tiles
        + s.last_climb_parent_tiles;
    (p.out, s)
}

fn rotated_heading(dx: f64, dy: f64, v_bearing: f64, dt: f64) -> (f64, f64) {
    if v_bearing.abs() <= 0.05 {
        return (dx, dy);
    }
    let (s, c) = (v_bearing * dt * 0.5).clamp(-0.6, 0.6).sin_cos();
    (dx * c - dy * s, dx * s + dy * c)
}

fn projected_norm(center: [f64; 2], vel: CameraVelocityState, base_z: u8, dt: f64) -> [f64; 2] {
    let [cx, cy] = center;
    let [vx, vy] = vel.v_norm_xy;
    let speed = vx.hypot(vy);
    if speed <= 0.0 || base_z > MAX_SUPPORTED_ZOOM {
        return center;
    }
    let scale = (speed * dt).min(MAX_FORWARD_STEPS / f64::from(1_i32 << u32::from(base_z))) / speed;
    [
        (cx + vx * scale).rem_euclid(1.0),
        (cy + vy * scale).clamp(0.0, 1.0 - f64::EPSILON),
    ]
}

fn grid_dim(z: u8) -> Option<i32> {
    (z <= MAX_SUPPORTED_ZOOM)
        .then(|| 1_i32.checked_shl(u32::from(z)))
        .flatten()
}

fn tile_from_norm(nx: f64, ny: f64, z: u8) -> Option<WorldTileCoords> {
    let dim_i32 = (nx.is_finite() && ny.is_finite())
        .then(|| grid_dim(z))
        .flatten()?;
    let dim = f64::from(dim_i32);
    let x = ((nx.rem_euclid(1.0) * dim).floor() as i32).rem_euclid(dim_i32);
    let y = ((ny.clamp(0.0, 1.0 - f64::EPSILON) * dim).floor() as i32).clamp(0, dim_i32 - 1);
    Some(WorldTileCoords {
        x,
        y,
        z: ZoomLevel::new(z),
    })
}

fn offset_tile(origin: WorldTileCoords, dx: i32, dy: i32) -> Option<WorldTileCoords> {
    let dim = grid_dim(u8::from(origin.z))?;
    let y = origin.y.checked_add(dy).filter(|&y| y >= 0 && y < dim)?;
    Some(WorldTileCoords {
        x: origin.x.checked_add(dx)?.rem_euclid(dim),
        y,
        z: origin.z,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{
        coords::{LatLon, WorldCoords, Zoom},
        render::frame_input::FrameInput,
        window::PhysicalSize,
    };

    fn view_at(lng: f64, z: f64) -> Option<ViewState> {
        let zoom = Zoom::new(z);
        let pos = WorldCoords::from_lat_lon(LatLon::new(35.68, lng), zoom);
        Some(ViewState::new(
            PhysicalSize::new(800, 600)?,
            pos,
            zoom,
            cgmath::Deg(45.0),
            cgmath::Deg(0.0),
        ))
    }

    fn plan(w: &mut World, s: &Style, v: &ViewState, ms: u64, lv: u8) -> TileVec {
        w.resources.get_or_init_mut::<FrameInput>().timestamp = Duration::from_millis(ms);
        let _ = velocity::record_motion_step(w, v);
        plan_mesh_velocity_prefetch(s, v, w, &[], (lv, Some(15), None))
    }

    fn has_z(tiles: &[WorldTileCoords], z: u8) -> bool {
        tiles.iter().any(|t| u8::from(t.z) == z)
    }

    #[test]
    fn cruise_dive_climb_reversal_and_memory_tight() {
        let json = concat!(
            r#"{"version":8,"sources":{"v":{"type":"vector","#,
            r#""tiles":["https://example.invalid/{z}/{x}/{y}.pbf"],"maxzoom":15},"#,
            r#""d":{"type":"raster-dem","tiles":["https://example.invalid/{z}/{x}/{y}.png"]}},"#,
            r#""terrain":{"source":"d"},"#,
            r#""layers":[{"id":"m","type":"mesh","source":"v","source-layer":"mesh"}]}"#,
        );
        let s: Option<Style> = serde_json::from_str(json).ok();
        let (c0, c1, d0) = (
            view_at(139.70, 12.0),
            view_at(139.76, 12.0),
            view_at(139.70, 14.0),
        );
        let (dive, climb) = (view_at(139.70, 14.3), view_at(139.70, 13.7));
        let (east, rev) = (view_at(139.72, 14.0), view_at(139.69, 14.0));
        assert!(s.is_some() && c0.is_some() && c1.is_some() && d0.is_some());
        assert!(dive.is_some() && climb.is_some() && east.is_some() && rev.is_some());
        let (Some(s), Some(c0), Some(c1), Some(d0)) = (s, c0, c1, d0) else {
            return;
        };
        let (Some(dive), Some(climb), Some(east), Some(rev)) = (dive, climb, east, rev) else {
            return;
        };

        let mut w = World::default();
        let _ = plan(&mut w, &s, &c0, 100, 12);
        let cruise = plan(&mut w, &s, &c1, 200, 12);
        assert!(has_z(&cruise, 10) && has_z(&cruise, 11) && has_z(&cruise, 12));
        assert_eq!(last_prefetch_tiles(&w), cruise.len());

        let mut dw = World::default();
        let _ = plan(&mut dw, &s, &d0, 0, 14);
        let dive_tiles = plan(&mut dw, &s, &dive, 200, 14);
        assert!(has_z(&dive_tiles, 15) && plan(&mut dw, &s, &climb, 400, 14).is_empty());
        assert_eq!(
            dw.resources
                .get::<PrefetchStats>()
                .map(|st| st.last_cancelled_on_reversal),
            Some(dive_tiles.len())
        );

        let mut cw = World::default();
        let _ = plan(&mut cw, &s, &d0, 0, 14);
        assert!(has_z(&plan(&mut cw, &s, &climb, 200, 14), 13));

        let mut rw = World::default();
        let _ = plan(&mut rw, &s, &d0, 0, 14);
        assert!(!plan(&mut rw, &s, &east, 100, 14).is_empty());
        assert!(plan(&mut rw, &s, &rev, 200, 14).is_empty() && last_prefetch_tiles(&rw) == 0);
        rw.resources.insert(MemoryBudget {
            available_bytes: Some(400 << 20),
        });
        assert!(plan(&mut rw, &s, &rev, 300, 14).is_empty() && should_suppress_prefetch(&rw));
    }

    #[test]
    fn visible_headroom_reserves_half_of_in_flight_budget() {
        assert_eq!(velocity::speculative_prefetch_budget(16, 0, 16, false), 8);
        assert_eq!(velocity::speculative_prefetch_budget(16, 6, 10, false), 2);
        assert_eq!(velocity::speculative_prefetch_budget(16, 8, 8, false), 0);
        assert_eq!(velocity::speculative_prefetch_budget(16, 0, 16, true), 0);
        assert_eq!(velocity::speculative_prefetch_budget(15, 0, 15, false), 7);
    }
}
