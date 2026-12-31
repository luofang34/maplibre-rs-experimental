struct ShadowCasterUniforms {
    cascade_vp: mat4x4<f32>,
    shadow_origin_merc: vec4<f32>,
};

@group(0) @binding(0) var<uniform> caster: ShadowCasterUniforms;

fn shadow_extrusion_elevation(
    kind: u32,
    overscale: f32,
    base_in: f32,
    height: f32,
    rise: f32,
    zoom_factor: f32,
    paint: vec4<f32>,
    light_position: vec4<f32>,
) -> f32 {
    let is_wall = kind >= 2u;
    let is_floor = kind == 1u;
    let top = select(select(1.0, 0.0, is_floor), select(0.0, 1.0, kind == 3u), is_wall);
    let default_blend = clamp(-log2(zoom_factor) - overscale, 0.0, 1.0);
    let top_blend = select(default_blend, paint.w - 1.0, paint.w >= 1.0);
    let base_blend = select(default_blend, light_position.w - 1.0, light_position.w >= 1.0);
    let zoom_blend = select(base_blend, top_blend, top > 0.5);
    return select(base_in, height, top > 0.5) + rise * zoom_blend;
}

fn shadow_project_tile(tile_merc: vec4<f32>, local_xy: vec2<f32>, elev_m: f32) -> vec4<f32> {
    let d_merc = (tile_merc.xy - caster.shadow_origin_merc.xy) + local_xy * tile_merc.zw;
    let world_pos_m = vec3<f32>(d_merc * caster.shadow_origin_merc.z, elev_m);
    var clip = caster.cascade_vp * vec4<f32>(world_pos_m, 1.0);
    clip.z = max(clip.z, 0.0);
    return clip;
}

@vertex
fn main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_wall_edge: u32,
    @location(2) tile_merc: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(10) v_heights: vec2<u32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> @builtin(position) vec4<f32> {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let kind = v_wall_edge & 3u;
    let overscale = f32((v_wall_edge >> 16u) & 7u);
    let base_in = f32(bitcast<i32>(v_heights.x << 8u) >> 8u) / 16.0;
    let height = f32(bitcast<i32>(v_heights.y << 8u) >> 8u) / 16.0;
    let rise_bits = (v_heights.x >> 24u) | ((v_heights.y >> 16u) & 0xff00u);
    let rise = unpack2x16float(rise_bits).x;
    let z = shadow_extrusion_elevation(
        kind, overscale, base_in, height, rise, zoom_factor, paint, light_position,
    );
    return shadow_project_tile(tile_merc, position + layer_translate, z);
}

@vertex
fn compact_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_packed: u32,
    @location(2) tile_merc: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> @builtin(position) vec4<f32> {
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let kind = v_packed & 3u;
    let base_in = f32((v_packed >> 11u) & 0x3ffu) * 0.5;
    let height = f32(v_packed >> 21u) * 0.5;
    let z = shadow_extrusion_elevation(
        kind, 0.0, base_in, height, 0.0, zoom_factor, paint, light_position,
    );
    return shadow_project_tile(tile_merc, position + layer_translate, z);
}

@fragment
fn depth_fragment() {}
