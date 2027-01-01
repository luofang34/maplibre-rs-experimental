//! Canonical per-frame lighting resolved once during `Prepare` from host [`SceneLighting`]
//! and MapLibre Style Spec `style.light`.

use cgmath::{InnerSpace, Vector3};

use super::SceneLighting;
use crate::{
    context::MapContext,
    coords::TILE_SIZE,
    projection::globe::mercator_to_angular_radians,
    render::view_state::ViewState,
    schedule::system::SystemResult,
    style::{
        light::{ExtrusionLight, LightSpecification},
        Style,
    },
    tcs::world::World,
};

const FALLBACK_SUN_DIR: [f64; 3] = [-0.5, 0.5, 1.0];
const SHADOW_FADE_END_ELEV_DEG: f64 = 8.0;
const SHADOW_SUPPRESS_THRESHOLD: f32 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResolvedLightingKey {
    style_rev: u64,
    has_style_light: bool,
    zoom_bits: u64,
    style_zoom_bits: u64,
    bearing_q_bits: u32,
    merc_x_bits: u64,
    merc_y_bits: u64,
    host_sun_bits: Option<[u64; 3]>,
}

/// Canonical per-frame directional lighting consumed by shadows, extrusions, 3D meshes,
/// and terrain relief shading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedFrameLighting {
    /// Unit vector pointing toward the sun in local map axes (`+x` east, `+y` south, `+z` up).
    pub local_sun_dir: [f32; 3],
    /// Unit vector used for terrain directional relief shading in local map axes.
    pub terrain_sun_dir: [f32; 3],
    /// Unit vector pointing toward the sun in globe world coordinates when host
    /// [`SceneLighting::sun_direction`] is active.
    pub globe_sun_dir: Option<[f32; 3]>,
    /// Linear RGB light color evaluated from `style.light`.
    pub light_color: [f32; 3],
    /// Light intensity in `[0.0, 1.0]` evaluated from `style.light`.
    pub light_intensity: f32,
    /// Smooth low-sun attenuation in `[0.0, 1.0]` (`smoothstep` over `0°..8°` elevation,
    /// `0.0` at or below the horizon).
    pub shadow_elevation_fade: f32,
    /// Whether shadows are suppressed by a horizon or below-horizon sun (`fade <= 0.001`).
    pub shadows_suppressed_by_sun: bool,
    extrusion_light: ExtrusionLight,
    mesh_light: ExtrusionLight,
    key: ResolvedLightingKey,
}

impl ResolvedFrameLighting {
    /// Resolves per-frame lighting from optional host [`SceneLighting`], `style`, and `view_state`.
    pub fn resolve(
        scene_lighting: Option<&SceneLighting>,
        style: &Style,
        view_state: &ViewState,
    ) -> Self {
        let (merc_x, merc_y) = camera_mercator_origin(view_state);
        let bearing_q = quantized_bearing(view_state);
        let style_zoom = view_state.style_zoom().value();
        let style_ext_light =
            evaluate_style_extrusion_light(style, style_zoom, f64::from(bearing_q));

        let raw_host_sun = scene_lighting.and_then(|l| l.sun_direction);
        let host_globe_unit = raw_host_sun.and_then(normalize_f64);
        let globe_sun_dir = host_globe_unit.map(vec3_to_f32);

        let fallback = fallback_sun_dir();
        let local_sun_dir = if let Some(globe_sun) = host_globe_unit {
            globe_dir_to_local_map(globe_sun, merc_x, merc_y).map_or(fallback, vec3_to_f32)
        } else {
            let [px, py, pz] = style_ext_light.position;
            normalize_f64(Vector3::new(f64::from(px), f64::from(py), f64::from(pz)))
                .map_or(fallback, vec3_to_f32)
        };

        let terrain_sun_dir = if globe_sun_dir.is_some() || style.light.is_some() {
            local_sun_dir
        } else {
            fallback
        };

        let shadow_elevation_fade = shadow_elevation_fade_for_z(local_sun_dir[2]);
        let shadows_suppressed_by_sun = shadow_elevation_fade <= SHADOW_SUPPRESS_THRESHOLD;

        // Fill-extrusion wall normals point inward in map XY (`emit.rs` / MapLibre GL JS),
        // whereas 3D mesh normals point outward in `(East=+x, South=+y, Up=+z)`.
        let (extrusion_light, mesh_light) = if globe_sun_dir.is_some() {
            (
                ExtrusionLight {
                    position: [
                        -local_sun_dir[0] * shadow_elevation_fade,
                        -local_sun_dir[1] * shadow_elevation_fade,
                        local_sun_dir[2] * shadow_elevation_fade,
                    ],
                    color: style_ext_light.color,
                    intensity: style_ext_light.intensity,
                },
                ExtrusionLight {
                    position: [
                        local_sun_dir[0] * shadow_elevation_fade,
                        local_sun_dir[1] * shadow_elevation_fade,
                        local_sun_dir[2] * shadow_elevation_fade,
                    ],
                    color: style_ext_light.color,
                    intensity: style_ext_light.intensity,
                },
            )
        } else {
            (style_ext_light, style_ext_light)
        };

        let key = build_key(raw_host_sun, style, view_state, (merc_x, merc_y), bearing_q);
        Self {
            local_sun_dir,
            terrain_sun_dir,
            globe_sun_dir,
            light_color: style_ext_light.color,
            light_intensity: style_ext_light.intensity,
            shadow_elevation_fade,
            shadows_suppressed_by_sun,
            extrusion_light,
            mesh_light,
            key,
        }
    }

    /// Returns whether this resolved snapshot still matches the given frame inputs.
    pub fn matches(
        &self,
        scene_lighting: Option<&SceneLighting>,
        style: &Style,
        view_state: &ViewState,
    ) -> bool {
        let (merc_x, merc_y) = camera_mercator_origin(view_state);
        let bearing_q = quantized_bearing(view_state);
        let raw_host_sun = scene_lighting.and_then(|l| l.sun_direction);
        self.key == build_key(raw_host_sun, style, view_state, (merc_x, merc_y), bearing_q)
    }

    /// Returns the cached [`ResolvedFrameLighting`] from `world` if it matches the frame,
    /// otherwise resolves it on demand.
    pub fn from_world_or_resolve(world: &World, style: &Style, view_state: &ViewState) -> Self {
        let scene_lighting = world.resources.get::<SceneLighting>();
        if let Some(cached) = world
            .resources
            .get::<Self>()
            .filter(|cached| cached.matches(scene_lighting, style, view_state))
        {
            return *cached;
        }
        Self::resolve(scene_lighting, style, view_state)
    }

    /// Returns the [`ExtrusionLight`] consumed by fill-extrusion shaders.
    pub fn extrusion_light(&self) -> ExtrusionLight {
        self.extrusion_light
    }

    /// Returns the [`ExtrusionLight`] consumed by 3D landmark mesh shaders.
    pub fn mesh_light(&self) -> ExtrusionLight {
        self.mesh_light
    }

    /// Computes effective shadow darkening strength after applying solar elevation attenuation.
    pub fn effective_shadow_strength(&self, base_strength: f32) -> f32 {
        if self.shadows_suppressed_by_sun {
            return 0.0;
        }
        base_strength.clamp(0.0, 1.0) * self.shadow_elevation_fade
    }
}

/// Computes the smooth `[0.0, 1.0]` solar-elevation shadow fade from unit `local_sun_dir.z`.
pub(crate) fn shadow_elevation_fade_for_z(sun_z: f32) -> f32 {
    if !sun_z.is_finite() || sun_z <= 0.0 {
        return 0.0;
    }
    let elev_deg = f64::from(sun_z).clamp(0.0, 1.0).asin().to_degrees();
    let t = (elev_deg / SHADOW_FADE_END_ELEV_DEG).clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

/// Publishes the per-frame [`ResolvedFrameLighting`] resource at the start of `Prepare`.
pub(crate) fn resolve_frame_lighting_system(
    MapContext {
        world,
        style,
        view_state,
        ..
    }: &mut MapContext,
) -> SystemResult {
    let resolved =
        ResolvedFrameLighting::resolve(world.resources.get::<SceneLighting>(), style, view_state);
    if let Some(slot) = world.resources.get_mut::<ResolvedFrameLighting>() {
        *slot = resolved;
    } else {
        world.resources.insert(resolved);
    }
    Ok(())
}

/// Returns the default fallback local sun direction `normalize([-0.5, 0.5, 1.0])`.
pub(crate) fn fallback_sun_dir() -> [f32; 3] {
    let v = normalize_f64(Vector3::from(FALLBACK_SUN_DIR)).unwrap_or(Vector3::new(0.0, 0.0, 1.0));
    vec3_to_f32(v)
}

/// Converts a globe unit-sphere direction to local map axes (`+x` east, `+y` south, `+z` up).
pub(crate) fn globe_dir_to_local_map(
    dir: Vector3<f64>,
    merc_x: f64,
    merc_y: f64,
) -> Option<Vector3<f64>> {
    let (lon, lat) = mercator_to_angular_radians(merc_x, merc_y);
    let (sin_lon, cos_lon) = lon.sin_cos();
    let (sin_lat, cos_lat) = lat.sin_cos();
    let east = Vector3::new(cos_lon, 0.0, -sin_lon);
    let south = Vector3::new(sin_lon * sin_lat, -cos_lat, cos_lon * sin_lat);
    let up = Vector3::new(sin_lon * cos_lat, sin_lat, cos_lon * cos_lat);
    let local = Vector3::new(dir.dot(east), dir.dot(south), dir.dot(up));
    normalize_f64(local)
}

fn camera_mercator_origin(view_state: &ViewState) -> (f64, f64) {
    let world_size = (TILE_SIZE * 2_f64.powf(view_state.zoom().value())).max(1.0);
    let pos = view_state.camera().position();
    let merc_x = (pos.x / world_size).rem_euclid(1.0);
    let merc_y = (pos.y / world_size).clamp(1e-6, 1.0 - 1e-6);
    (merc_x, merc_y)
}

fn quantized_bearing(view_state: &ViewState) -> f32 {
    ((view_state.camera().get_bearing().0.to_degrees() * 4.0).round() * 0.25).to_radians() as f32
}

fn evaluate_style_extrusion_light(
    style: &Style,
    style_zoom: f64,
    bearing_rad: f64,
) -> ExtrusionLight {
    style
        .light
        .as_ref()
        .map_or_else(
            || LightSpecification::default().extrusion_light(style_zoom, bearing_rad),
            |spec| spec.extrusion_light(style_zoom, bearing_rad),
        )
        .unwrap_or_default()
}

fn build_key(
    raw_host_sun: Option<Vector3<f64>>,
    style: &Style,
    view_state: &ViewState,
    (merc_x, merc_y): (f64, f64),
    bearing_q: f32,
) -> ResolvedLightingKey {
    ResolvedLightingKey {
        style_rev: style.revision(),
        has_style_light: style.light.is_some(),
        zoom_bits: view_state.zoom().value().to_bits(),
        style_zoom_bits: view_state.style_zoom().value().to_bits(),
        bearing_q_bits: bearing_q.to_bits(),
        merc_x_bits: merc_x.to_bits(),
        merc_y_bits: merc_y.to_bits(),
        host_sun_bits: raw_host_sun.map(|v| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]),
    }
}

fn normalize_f64(v: Vector3<f64>) -> Option<Vector3<f64>> {
    if !v.x.is_finite() || !v.y.is_finite() || !v.z.is_finite() {
        return None;
    }
    let len = v.magnitude();
    (len > 1e-8).then(|| v / len)
}

fn vec3_to_f32(v: Vector3<f64>) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}
