// @include shadow.wgsl.part

struct Output {
    @location(0) out_color: vec4<f32>,
};

// Only the pattern entry point reads these; the plain pipelines have no second bind group.
@group(1) @binding(0) var<uniform> pattern_size: vec4<f32>;
@group(1) @binding(1) var pattern_texture: texture_2d<f32>;
@group(1) @binding(2) var pattern_sampler: sampler;

fn apply_extrusion_ao(color: vec4<f32>, v_ao: vec3<f32>) -> vec4<f32> {
    if v_ao.y <= 0.0 {
        return color;
    }
    let t = smoothstep(0.0, max(v_ao.z, 0.001), max(v_ao.x, 0.0));
    let factor = mix(1.0, 1.0 - 0.5 * v_ao.y, 1.0 - t);
    return vec4<f32>(color.rgb * factor, color.a);
}

fn apply_extrusion_shadow(
    color: vec4<f32>,
    shadow_local_pos: vec3<f32>,
    shadow_tile_merc: vec4<f32>,
    shadow_normal: vec3<f32>,
    shadow_ambient_ratio: f32,
    frag_pos: vec4<f32>,
) -> vec4<f32> {
    if shadow.cascade_splits.w <= 0.001 {
        return color;
    }
    let world_pos_m = shadow_world_pos_m(
        shadow_tile_merc,
        shadow_local_pos.xy,
        shadow_local_pos.z,
    );
    let eye_depth = 1.0 / max(frag_pos.w, 1e-6);
    let vis = sample_shadow_visibility(world_pos_m, normalize(shadow_normal), eye_depth);
    let factor = apply_shadow_factor(vis);
    let mult = mix(shadow_ambient_ratio, 1.0, factor);
    return vec4<f32>(color.rgb * mult, color.a);
}

fn shade_shell(color: vec4<f32>, shell: vec3<f32>, reciprocal_w: f32) -> vec4<f32> {
    if shell.z < 0.5 {
        return color;
    }
    if shell.z < 1.5 {
        let start = clamp(shell.y, 0.2, 0.999);
        let fade = 1.0 - smoothstep(start, 1.0, shell.x);
        return color * (fade * fade * fade * fade);
    }
    // Integrate only the column between the floor and the eye or published top.
    // An open column loses density with altitude and never draws a top surface.
    let depth = min(shell.x, shell.y / max(reciprocal_w, 1e-12));
    let finite = 0.9 * depth / (depth + 1600.0);
    let open = 1.3 * sqrt(depth / (depth + 5000.0));
    let alpha = 1.0 - exp(-color.a * select(finite, open, shell.z > 5.5));
    return vec4<f32>(color.rgb * alpha, alpha);
}

@fragment
fn translucent_main(
    @builtin(position) position: vec4<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(2) v_shell: vec3<f32>,
    @location(4) horizon_distance: f32,
) -> Output {
    let color = shade_shell(apply_extrusion_ao(v_color, v_ao), v_shell, position.w);
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(color);
}

@fragment
fn main(
    @builtin(position) frag_pos: vec4<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(3) shadow_local_pos: vec3<f32>,
    @location(4) horizon_distance: f32,
    @location(5) @interpolate(flat) shadow_tile_merc: vec4<f32>,
    @location(6) shadow_normal: vec3<f32>,
    @location(7) shadow_ambient_ratio: f32,
) -> Output {
    let color = apply_extrusion_shadow(
        apply_extrusion_ao(v_color, v_ao),
        shadow_local_pos,
        shadow_tile_merc,
        shadow_normal,
        shadow_ambient_ratio,
        frag_pos,
    );
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(color);
}

fn tile_mask_covers(
    tile_pos: vec2<f32>,
    tile_mask_0: vec4<u32>,
    tile_mask_1: vec4<u32>,
) -> bool {
    if all((tile_mask_0 & tile_mask_1) == vec4<u32>(0xffffffffu)) {
        return true;
    }
    if tile_pos.x < 0.0 || tile_pos.x >= 4096.0 || tile_pos.y < 0.0 || tile_pos.y >= 4096.0 {
        return false;
    }
    let cx = min(u32(tile_pos.x * (1.0 / 256.0)), 15u);
    let cy = min(u32(tile_pos.y * (1.0 / 256.0)), 15u);
    let w = cy >> 1u;
    let v = select(tile_mask_0, tile_mask_1, (w & 4u) != 0u);
    let pair = select(v.xy, v.zw, (w & 2u) != 0u);
    let word = select(pair.x, pair.y, (w & 1u) != 0u);
    return (word & (1u << (((cy & 1u) << 4u) | cx))) != 0u;
}

@fragment
fn main_flat(
    @builtin(position) frag_pos: vec4<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(3) shadow_local_pos: vec3<f32>,
    @location(5) @interpolate(flat) shadow_tile_merc: vec4<f32>,
    @location(6) shadow_normal: vec3<f32>,
    @location(7) shadow_ambient_ratio: f32,
    @location(8) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(9) @interpolate(flat) tile_mask_1: vec4<u32>,
) -> Output {
    let shifted = shadow_local_pos.xy + fwidth(shadow_local_pos.xy) * 0.01;
    let color = apply_extrusion_shadow(
        apply_extrusion_ao(v_color, v_ao),
        shadow_local_pos,
        shadow_tile_merc,
        shadow_normal,
        shadow_ambient_ratio,
        frag_pos,
    );
    if !tile_mask_covers(shifted, tile_mask_0, tile_mask_1) {
        discard;
    }
    return Output(color);
}

@fragment
fn main_whole(
    @builtin(position) frag_pos: vec4<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(3) shadow_local_pos: vec3<f32>,
    @location(5) @interpolate(flat) shadow_tile_merc: vec4<f32>,
    @location(6) shadow_normal: vec3<f32>,
    @location(7) shadow_ambient_ratio: f32,
) -> Output {
    return Output(apply_extrusion_shadow(
        apply_extrusion_ao(v_color, v_ao),
        shadow_local_pos,
        shadow_tile_merc,
        shadow_normal,
        shadow_ambient_ratio,
        frag_pos,
    ));
}

@fragment
fn depth_flat() -> Output {
    return Output(vec4<f32>(0.0));
}

@fragment
fn depth_flat_masked(
    @location(0) v_tile_pos: vec2<f32>,
    @location(1) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(2) @interpolate(flat) tile_mask_1: vec4<u32>,
) -> Output {
    let shifted = v_tile_pos + fwidth(v_tile_pos) * 0.01;
    if !tile_mask_covers(shifted, tile_mask_0, tile_mask_1) {
        discard;
    }
    return Output(vec4<f32>(0.0));
}

@fragment
fn depth_globe(
    @location(0) v_tile_pos: vec2<f32>,
    @location(1) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(2) @interpolate(flat) tile_mask_1: vec4<u32>,
    @location(4) horizon_distance: f32,
) -> Output {
    let shifted = v_tile_pos + fwidth(v_tile_pos) * 0.01;
    if horizon_distance < 0.0 || !tile_mask_covers(shifted, tile_mask_0, tile_mask_1) {
        discard;
    }
    return Output(vec4<f32>(0.0));
}

@fragment
fn pattern_main(
    @builtin(position) frag_pos: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(2) shadow_local_pos: vec3<f32>,
    @location(3) @interpolate(flat) shadow_tile_merc: vec4<f32>,
    @location(4) horizon_distance: f32,
    @location(5) pattern_pixels: vec2<f32>,
    @location(6) @interpolate(flat) origin_upper: vec2<f32>,
    @location(8) @interpolate(flat) origin_lower: vec2<f32>,
    @location(7) lighting: vec4<f32>,
    @location(9) shadow_normal: vec3<f32>,
    @location(10) shadow_ambient_ratio: f32,
) -> Output {
    let size = pattern_size.xy;
    let upper = origin_upper - size * floor(origin_upper / size);
    let coarse = upper * 256.0 - size * floor(upper * 256.0 / size);
    let low = coarse * 256.0 + origin_lower;
    let offset = low - size * floor(low / size);
    let uv = fract((pattern_pixels + offset) / size);
    let texel = textureSample(pattern_texture, pattern_sampler, uv);
    // The image is premultiplied; the light and the opacity scale it as such.
    let color = apply_extrusion_shadow(
        apply_extrusion_ao(texel * lighting, v_ao),
        shadow_local_pos,
        shadow_tile_merc,
        shadow_normal,
        shadow_ambient_ratio,
        frag_pos,
    );
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(color);
}
