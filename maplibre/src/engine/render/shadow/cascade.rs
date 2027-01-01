//! Double-precision sun direction, texel-snapped 2-cascade frustums, and caster selection.

use std::hash::{Hash, Hasher};

use cgmath::{InnerSpace, Vector3};
use rustc_hash::{FxHashSet, FxHasher};

use super::{ShadowCasterUniforms, ShadowConfig, ShadowUniforms, MAX_SUNWARD_CASTER_TILES};
use crate::{
    coords::{WorldTileCoords, ZoomLevel, TILE_SIZE},
    projection::globe::mercator_to_angular_radians,
    render::{resolved_view::ResolvedFrameView, view_state::ViewState, SceneLighting},
    style::{light::LightSpecification, Style},
    tcs::world::World,
};

const MIN_SUN_ELEV_RAD: f64 = 10.0 * std::f64::consts::PI / 180.0;
const FALLBACK_SUN_DIR: [f64; 3] = [-0.5, 0.5, 1.0];
const MIN_CASTER_HEIGHT_M: f64 = 300.0;
const MAX_CASTER_HEIGHT_M: f64 = 2_000.0;
const RPDB_MAX_BIAS: f32 = 0.0008;
const PCF_RADIUS: f32 = 1.25;
const SUNWARD_MIN_Z: f32 = 0.05;
const MIN_SHADOW_DISTANCE_M: f64 = 200.0;

/// Quantized key gating whether the depth atlas must be re-rendered this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ShadowCacheKey {
    pub(crate) origin_x_q: i64,
    pub(crate) origin_y_q: i64,
    pub(crate) zoom_q: i64,
    pub(crate) sun_dir_q: [i32; 3],
    pub(crate) max_dist_m_q: u32,
    pub(crate) atlas_height: u32,
    pub(crate) terrain_epoch_hash: u64,
    pub(crate) vector_pool_rev: u64,
    pub(crate) mesh_pool_rev: u64,
    pub(crate) style_rev: u64,
    pub(crate) caster_hash: u64,
}

/// Camera-centered normalized Web Mercator origin and local metres-per-Mercator scale.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShadowOrigin {
    pub(crate) merc_x: f64,
    pub(crate) merc_y: f64,
    pub(crate) meters_per_merc: f64,
    pub(crate) globe_flag: f32,
}

/// Computed GPU payloads for one enabled shadow frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CascadePlan {
    pub(crate) uniforms: ShadowUniforms,
    pub(crate) casters: [ShadowCasterUniforms; 2],
    pub(crate) origin: ShadowOrigin,
    pub(crate) sun_dir: [f32; 3],
}

/// Computes the camera center in normalized Mercator space and local metres per Mercator unit.
pub(crate) fn compute_shadow_origin(
    world: &World,
    style: &Style,
    view_state: &ViewState,
) -> ShadowOrigin {
    let world_size = (TILE_SIZE * 2_f64.powf(view_state.zoom().value())).max(1.0);
    let pos = view_state.camera().position();
    let merc_x = (pos.x / world_size).rem_euclid(1.0);
    let merc_y = (pos.y / world_size).clamp(1e-6, 1.0 - 1e-6);
    let (_, lat_rad) = mercator_to_angular_radians(merc_x, merc_y);
    let meters_per_merc = (view_state.body().circumference_meters() * lat_rad.cos().abs()).max(1.0);
    let transition = world
        .resources
        .get::<ResolvedFrameView>()
        .filter(|resolved| resolved.matches(style, view_state))
        .map_or_else(
            || {
                style.projection.as_ref().map_or(0.0, |spec| {
                    spec.projection_type
                        .globe_transition(view_state.zoom().value())
                })
            },
            |resolved| resolved.shader_projection.transition,
        );
    ShadowOrigin {
        merc_x,
        merc_y,
        meters_per_merc,
        globe_flag: if transition > 0.0 { 1.0 } else { 0.0 },
    }
}

/// Converts a globe unit-sphere direction to local map axes (`+x` east, `+y` south, `+z` up).
fn globe_dir_to_local_map(dir: Vector3<f64>, merc_x: f64, merc_y: f64) -> Option<Vector3<f64>> {
    let (lon, lat) = mercator_to_angular_radians(merc_x, merc_y);
    let (sin_lon, cos_lon) = lon.sin_cos();
    let (sin_lat, cos_lat) = lat.sin_cos();
    let east = Vector3::new(cos_lon, 0.0, -sin_lon);
    let south = Vector3::new(sin_lon * sin_lat, -cos_lat, cos_lon * sin_lat);
    let up = Vector3::new(sin_lon * cos_lat, sin_lat, cos_lon * cos_lat);
    let local = Vector3::new(dir.dot(east), dir.dot(south), dir.dot(up));
    normalize_f64(local)
}

fn normalize_f64(v: Vector3<f64>) -> Option<Vector3<f64>> {
    if !v.x.is_finite() || !v.y.is_finite() || !v.z.is_finite() {
        return None;
    }
    let len = v.magnitude();
    (len > 1e-8).then(|| v / len)
}

fn fallback_sun_dir() -> [f32; 3] {
    let v = normalize_f64(Vector3::from(FALLBACK_SUN_DIR)).unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    [v.x as f32, v.y as f32, v.z as f32]
}

/// Resolves the unit vector pointing toward the sun in local map axes (`+x` east, `+y` south,
/// `+z` up). Host [`SceneLighting::sun_direction`] takes priority over `style.light`.
pub(crate) fn resolve_shadow_sun_direction(
    world: &World,
    style: &Style,
    view_state: &ViewState,
) -> [f32; 3] {
    let origin = compute_shadow_origin(world, style, view_state);
    if let Some(sun) = world
        .resources
        .get::<SceneLighting>()
        .and_then(|lighting| lighting.sun_direction)
    {
        if let Some(local) = globe_dir_to_local_map(sun, origin.merc_x, origin.merc_y) {
            return [local.x as f32, local.y as f32, local.z as f32];
        }
    }
    let zoom = view_state.style_zoom().value();
    let bearing = view_state.camera().get_bearing().0;
    let light = style
        .light
        .as_ref()
        .map_or_else(
            || LightSpecification::default().extrusion_light(zoom, bearing),
            |spec| spec.extrusion_light(zoom, bearing),
        )
        .ok();
    if let Some(ext_light) = light {
        let [px, py, pz] = ext_light.position;
        let vec = Vector3::new(f64::from(px), f64::from(py), f64::from(pz));
        if let Some(dir) = normalize_f64(vec) {
            return [dir.x as f32, dir.y as f32, dir.z as f32];
        }
    }
    fallback_sun_dir()
}

/// Builds a texel-snapped orthographic view-projection matrix in `f64` for one cascade.
/// NDC uses `x,y in [-1, 1]` and standard depth `z in [0, 1]` (`0` nearest the sun).
fn build_cascade_vp_f64(
    sun_dir: Vector3<f64>,
    origin: ShadowOrigin,
    radius_m: f64,
    texels: u32,
    max_caster_height_m: f64,
) -> [[f32; 4]; 4] {
    let sun_fwd = normalize_f64(sun_dir).unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    let ref_up = if sun_fwd.z.abs() > 0.99 {
        Vector3::new(0.0, 1.0, 0.0)
    } else {
        Vector3::new(0.0, 0.0, 1.0)
    };
    let right = normalize_f64(ref_up.cross(sun_fwd)).unwrap_or(Vector3::new(1.0, 0.0, 0.0));
    let cam_up = sun_fwd.cross(right);

    let r = radius_m.max(50.0);
    let texel_world_m = (2.0 * r) / f64::from(texels.max(1));
    let abs_x = (origin.merc_x as f32 as f64) * origin.meters_per_merc;
    let abs_y = (origin.merc_y as f32 as f64) * origin.meters_per_merc;
    let abs_r = abs_x * right.x + abs_y * right.y;
    let abs_u = abs_x * cam_up.x + abs_y * cam_up.y;
    let shift_r = (abs_r / texel_world_m).round() * texel_world_m - abs_r;
    let shift_u = (abs_u / texel_world_m).round() * texel_world_m - abs_u;

    let elev_sin = sun_fwd.z.max(MIN_SUN_ELEV_RAD.sin());
    let extend_sunward = (max_caster_height_m / elev_sin).clamp(500.0, 25_000.0);
    let min_z = -r - 200.0;
    let max_z = r + extend_sunward;
    let dz = (max_z - min_z).max(1.0);

    [
        [
            (right.x / r) as f32,
            (cam_up.x / r) as f32,
            (-sun_fwd.x / dz) as f32,
            0.0,
        ],
        [
            (right.y / r) as f32,
            (cam_up.y / r) as f32,
            (-sun_fwd.y / dz) as f32,
            0.0,
        ],
        [
            (right.z / r) as f32,
            (cam_up.z / r) as f32,
            (-sun_fwd.z / dz) as f32,
            0.0,
        ],
        [
            (-shift_r / r) as f32,
            (-shift_u / r) as f32,
            (max_z / dz) as f32,
            1.0,
        ],
    ]
}

/// Computes the 2-cascade shadow uniforms and per-cascade caster matrices for one frame.
pub(crate) fn compute_cascade_plan(
    world: &World,
    style: &Style,
    view_state: &ViewState,
    config: ShadowConfig,
    atlas_height: u32,
) -> CascadePlan {
    let origin = compute_shadow_origin(world, style, view_state);
    let sun_dir = resolve_shadow_sun_direction(world, style, view_state);
    let [dx, dy, dz] = sun_dir;
    let sun_vec = Vector3::new(f64::from(dx), f64::from(dy), f64::from(dz));
    let max_dist_m = f64::from(config.max_distance_m).max(MIN_SHADOW_DISTANCE_M);
    let c0_radius = max_dist_m * 0.25;
    let c1_radius = max_dist_m;
    let blend_band_m = (c0_radius * 0.15).max(20.0);

    let vp0 = build_cascade_vp_f64(
        sun_vec,
        origin,
        c0_radius,
        atlas_height,
        c0_radius.clamp(MIN_CASTER_HEIGHT_M, MAX_CASTER_HEIGHT_M),
    );
    let vp1 = build_cascade_vp_f64(
        sun_vec,
        origin,
        c1_radius,
        atlas_height,
        c1_radius.clamp(MIN_CASTER_HEIGHT_M, MAX_CASTER_HEIGHT_M),
    );
    let atlas_w = (atlas_height.saturating_mul(2).min(u16::MAX as u32) as f32).max(2.0);
    let atlas_h = (atlas_height.min(u16::MAX as u32) as f32).max(1.0);
    let shadow_origin_merc = [
        origin.merc_x as f32,
        origin.merc_y as f32,
        origin.meters_per_merc as f32,
        origin.globe_flag,
    ];
    let strength = if config.enabled && dz > SUNWARD_MIN_Z {
        config.strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ambient_floor = config.ambient_floor.clamp(0.0, 1.0);
    let uniforms = ShadowUniforms {
        cascade_vp: [vp0, vp1],
        atlas_rects: [[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 1.0, 1.0]],
        cascade_splits: [
            c0_radius as f32,
            c1_radius as f32,
            blend_band_m as f32,
            strength,
        ],
        params: [1.0 / atlas_w, 1.0 / atlas_h, RPDB_MAX_BIAS, PCF_RADIUS],
        sun_dir: [dx, dy, dz, ambient_floor],
        shadow_origin_merc,
    };
    let casters = [
        ShadowCasterUniforms {
            cascade_vp: vp0,
            shadow_origin_merc,
        },
        ShadowCasterUniforms {
            cascade_vp: vp1,
            shadow_origin_merc,
        },
    ];
    CascadePlan {
        uniforms,
        casters,
        origin,
        sun_dir,
    }
}

/// Computes bounded offscreen sunward tile coordinates that may cast shadows into the view.
pub(crate) fn compute_sunward_caster_tiles(
    enabled: bool,
    sun_dir: [f32; 3],
    visible_tiles: &[WorldTileCoords],
    max_distance_m: f64,
    meters_per_merc: f64,
    memory_tight: bool,
) -> Vec<WorldTileCoords> {
    let [dx_sun, dy_sun, dz_sun] = sun_dir;
    if !enabled || memory_tight || dz_sun <= SUNWARD_MIN_Z || visible_tiles.is_empty() {
        return Vec::new();
    }
    let horiz = f64::from(dx_sun).hypot(f64::from(dy_sun));
    if horiz < 1e-4 {
        return Vec::new();
    }
    let dir_x = f64::from(dx_sun) / horiz;
    let dir_y = f64::from(dy_sun) / horiz;
    let Some(max_z) = visible_tiles.iter().map(|c| u8::from(c.z)).max() else {
        return Vec::new();
    };
    let tile_count = 1_i32.checked_shl(u32::from(max_z)).unwrap_or(1);
    let tile_span_m = (meters_per_merc / f64::from(tile_count)).max(1.0);
    let steps = (max_distance_m / tile_span_m).ceil().clamp(1.0, 2.0) as i32;

    let visible_set: FxHashSet<WorldTileCoords> = visible_tiles.iter().copied().collect();
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    let zoom = ZoomLevel::new(max_z);
    for tile in visible_tiles {
        if u8::from(tile.z) != max_z {
            continue;
        }
        for step in 1..=steps {
            let dx = (dir_x * f64::from(step)).round() as i32;
            let dy = (dir_y * f64::from(step)).round() as i32;
            if dx == 0 && dy == 0 {
                continue;
            }
            let nx = (tile.x + dx).rem_euclid(tile_count);
            let ny = tile.y + dy;
            if ny < 0 || ny >= tile_count {
                continue;
            }
            let candidate = WorldTileCoords {
                x: nx,
                y: ny,
                z: zoom,
            };
            if !visible_set.contains(&candidate) && seen.insert(candidate) {
                out.push(candidate);
                if out.len() >= MAX_SUNWARD_CASTER_TILES {
                    return out;
                }
            }
        }
    }
    out
}

/// Deterministic order-sensitive hash of tile coordinates used in [`ShadowCacheKey`].
pub(crate) fn hash_caster_tiles(tiles: &[WorldTileCoords]) -> u64 {
    let mut hasher = FxHasher::default();
    tiles.len().hash(&mut hasher);
    for coords in tiles {
        coords.hash(&mut hasher);
    }
    hasher.finish()
}

/// Computes the quantized cache key for deciding whether `SHADOW_PASS` must run.
pub(crate) fn build_cache_key(
    world: &World,
    style_rev: u64,
    zoom: f64,
    (atlas_height, max_distance_m): (u32, f32),
    plan: &CascadePlan,
    caster_hash: u64,
) -> ShadowCacheKey {
    use crate::render::{
        pass_refs::{initialized, MeshPoolRef, VectorPoolRef},
        resource::BufferPool,
    };
    let mut dem_hasher = FxHasher::default();
    if let Some(terrain) = initialized::<crate::terrain::resources::TerrainResources>(world) {
        terrain.dem_texture_count().hash(&mut dem_hasher);
        terrain.draw_count().hash(&mut dem_hasher);
        for draw in terrain.shadow_draws() {
            draw.coords.hash(&mut dem_hasher);
            draw.uniform_offset.hash(&mut dem_hasher);
            let mut cursor = Some(draw.coords);
            while let Some(cur) = cursor {
                if let Some(rev) = terrain.dem_revision(cur) {
                    (cur, rev).hash(&mut dem_hasher);
                    break;
                }
                cursor = cur.get_parent();
            }
        }
    }
    let vector_pool_rev = initialized::<VectorPoolRef>(world).map_or(0, BufferPool::revision);
    let mesh_pool_rev = initialized::<MeshPoolRef>(world).map_or(0, BufferPool::revision);
    ShadowCacheKey {
        origin_x_q: (plan.origin.merc_x * 1_000_000.0).round() as i64,
        origin_y_q: (plan.origin.merc_y * 1_000_000.0).round() as i64,
        zoom_q: (zoom * 100.0).round() as i64,
        sun_dir_q: plan.sun_dir.map(|v| (v * 1000.0).round() as i32),
        max_dist_m_q: max_distance_m.max(200.0).round() as u32,
        atlas_height,
        terrain_epoch_hash: dem_hasher.finish(),
        vector_pool_rev,
        mesh_pool_rev,
        style_rev,
        caster_hash,
    }
}

/// Computes per-tile shadow caster metadata when `coords` falls inside `range_m` or `keep`.
pub(crate) fn tile_meta_if_in_range(
    coords: WorldTileCoords,
    origin: ShadowOrigin,
    style_zoom: f64,
    range_m: f64,
    keep: &FxHashSet<WorldTileCoords>,
) -> Option<super::TileCasterMeta> {
    let xyz = coords.into_tile(crate::style::source::TileAddressingScheme::XYZ);
    let mut merc = crate::projection::renderer_data::tile_mercator_coordinates(xyz);
    let tile_span_merc = 1.0
        / f64::from(
            1_u32
                .checked_shl(u32::from(u8::from(coords.z)))
                .unwrap_or(1),
        );
    let tile_center_x = f64::from(merc.x) + 0.5 * tile_span_merc;
    merc.x += (origin.merc_x - tile_center_x).round() as f32;
    let dx_m = (f64::from(merc.x) + 0.5 * tile_span_merc - origin.merc_x) * origin.meters_per_merc;
    let dy_m = (f64::from(merc.y) + 0.5 * tile_span_merc - origin.merc_y) * origin.meters_per_merc;
    let half_diag_m = tile_span_merc * origin.meters_per_merc * std::f64::consts::FRAC_1_SQRT_2;
    if !keep.contains(&coords) && dx_m.hypot(dy_m) > range_m + half_diag_m {
        return None;
    }
    Some(super::TileCasterMeta {
        tile_merc: merc.into(),
        zoom_factor: 2_f64.powf(f64::from(u8::from(coords.z)) - style_zoom) as f32,
        _pad: [0.0; 3],
    })
}

/// Inert `@group(2)` uniform payload with `cascade_splits.w == 0.0` (shadows disabled).
pub(crate) fn disabled_uniforms() -> ShadowUniforms {
    ShadowUniforms {
        cascade_vp: [[[0.0; 4]; 4]; 2],
        atlas_rects: [[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 1.0, 1.0]],
        cascade_splits: [0.0; 4],
        params: [0.5, 1.0, RPDB_MAX_BIAS, PCF_RADIUS],
        sun_dir: [0.0, 0.0, 1.0, 0.25],
        shadow_origin_merc: [0.0, 0.0, 1.0, 0.0],
    }
}
