//! Shared minified WGSL fragments referenced as static slices to avoid data-segment duplication.

/// Shared projection declarations and globe/Mercator transforms.
pub(crate) const PROJECTION_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/projection.vertex.wgsl"
));

/// Shared shadow-map sampling helpers.
pub(crate) const SHADOW_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/shadow.wgsl.part"
));

/// Shared terrain DEM sampling and surface-normal helpers.
pub(crate) const TERRAIN_SURFACE_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/terrain_surface.wgsl.part"
));

/// Shared solar/twilight daylight shading helpers.
pub(crate) const DAYLIGHT_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/daylight.wgsl.part"
));

/// Shared fill-extrusion vertex math and structs.
pub(crate) const FILL_EXTRUSION_COMMON_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/fill_extrusion_common.wgsl.part"
));

/// Shared atmospheric scattering helpers.
pub(crate) const ATMOSPHERE_SCATTERING_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/atmosphere_scattering.wgsl.part"
));

/// Shared flat-ground line elevation helper.
pub(crate) const LINE_FLAT_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/line_flat.wgsl"
));

/// Shared ground line projection helper.
pub(crate) const LINE_GROUND_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/line_ground.wgsl"
));

/// Shared terrain-draped line helper.
pub(crate) const LINE_TERRAIN_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/line_terrain.wgsl"
));

/// Shared line vertex stage body used by flat and terrain line pipelines.
pub(crate) const LINE_VERTEX_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/line.vertex.wgsl"
));

/// Shared line fragment stage body used by flat and terrain line pipelines.
pub(crate) const LINE_FRAGMENT_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/line.fragment.wgsl"
));

/// Elevated line fragment stage with shadow reception and depth-only pre-pass entry point.
pub(crate) const LINE_ELEVATED_FRAGMENT_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/line_elevated.fragment.wgsl"
));

/// Shared fill-extrusion fragment stage body used by extrusion and stencil-clear pipelines.
pub(crate) const FILL_EXTRUSION_FRAGMENT_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/fill_extrusion.fragment.wgsl"
));

/// Shared symbol uniform block used by vertex and fragment symbol stages.
pub(crate) const SYMBOL_UNIFORMS_WGSL: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/symbol_uniforms.wgsl"
));
