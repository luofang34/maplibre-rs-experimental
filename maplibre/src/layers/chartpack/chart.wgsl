// Chart tiles placed by exactly projected meshes. Positions arrive relative to each tile's
// centre, whose clip positions the CPU computes in f64, so large world coordinates never meet
// f32. The Mercator-to-globe blend and horizon test follow the map's own tile projection.

struct Frame {
    mercator: mat4x4<f32>,
    globe: mat4x4<f32>,
    plane: vec4<f32>,
    // x: Mercator-to-globe transition, y: opacity.
    params: vec4<f32>,
};

struct Tile {
    mercator_anchor: vec4<f32>,
    globe_anchor: vec4<f32>,
    // x: horizon-plane distance of the tile centre.
    plane_anchor: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var<uniform> tile: Tile;
struct Palette {
    // Premultiplied colour of each palette index.
    colours: array<vec4<f32>, 256>,
};

@group(1) @binding(1) var chart_indices: texture_2d<u32>;
@group(1) @binding(2) var<uniform> palette: Palette;

const GLOBE_Z_CLIPPING_START: f32 = 0.2;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) horizon: f32,
};

@vertex
fn vs_main(
    @location(0) sphere: vec3<f32>,
    @location(1) mercator: vec2<f32>,
    @location(2) uv: vec2<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    out.uv = uv;
    let transition = frame.params.x;
    let mercator_clip = tile.mercator_anchor + frame.mercator * vec4<f32>(mercator, 0.0, 0.0);
    if transition <= 0.0 {
        out.position = mercator_clip;
        out.horizon = 1.0;
        return out;
    }
    let globe_clip = tile.globe_anchor + frame.globe * vec4<f32>(sphere, 0.0);
    let z_transition = clamp(
        (transition - GLOBE_Z_CLIPPING_START) / (1.0 - GLOBE_Z_CLIPPING_START),
        0.0,
        1.0,
    );
    let distance = tile.plane_anchor.x + dot(frame.plane.xyz, sphere);
    out.horizon = (1.0 - z_transition) + z_transition * distance;
    if transition >= 1.0 {
        out.position = globe_clip;
        return out;
    }
    var blended = globe_clip;
    blended.x = mix(mercator_clip.x, globe_clip.x, transition);
    blended.y = mix(mercator_clip.y, globe_clip.y, transition);
    blended.w = mix(mercator_clip.w, globe_clip.w, transition);
    blended.z = mix(0.0, globe_clip.z, z_transition);
    out.position = blended;
    return out;
}

fn colour_at(texel: vec2<i32>, size: vec2<i32>) -> vec4<f32> {
    let clamped = clamp(texel, vec2<i32>(0, 0), size - vec2<i32>(1, 1));
    let index = textureLoad(chart_indices, clamped, 0).r;
    return palette.colours[min(index, 255u)];
}

// Bilinear filtering in colour space over palette indices: four index fetches, four palette
// lookups, one blend.
@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    if in.horizon < 0.0 {
        discard;
    }
    let size = vec2<i32>(textureDimensions(chart_indices));
    let position = in.uv * vec2<f32>(size) - vec2<f32>(0.5, 0.5);
    let base = floor(position);
    let weight = position - base;
    let texel = vec2<i32>(base);
    let top = mix(colour_at(texel, size), colour_at(texel + vec2<i32>(1, 0), size), weight.x);
    let bottom = mix(
        colour_at(texel + vec2<i32>(0, 1), size),
        colour_at(texel + vec2<i32>(1, 1), size),
        weight.x,
    );
    return mix(top, bottom, weight.y) * frame.params.y;
}
