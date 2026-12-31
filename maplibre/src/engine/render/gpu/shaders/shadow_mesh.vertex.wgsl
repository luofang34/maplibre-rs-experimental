struct ShadowCasterUniforms {
    cascade_vp: mat4x4<f32>,
    shadow_origin_merc: vec4<f32>,
};

@group(0) @binding(0) var<uniform> caster: ShadowCasterUniforms;

@vertex
fn main(
    @location(0) v_pos: vec2<f32>,
    @location(1) v_elev: f32,
    @location(2) tile_merc: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(12) light_color: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> @builtin(position) vec4<f32> {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    let d_merc = (tile_merc.xy - caster.shadow_origin_merc.xy)
        + (v_pos + layer_translate) * tile_merc.zw;
    let world_pos_m = vec3<f32>(d_merc * caster.shadow_origin_merc.z, v_elev);
    var clip = caster.cascade_vp * vec4<f32>(world_pos_m, 1.0);
    clip.z = max(clip.z, 0.0);
    return clip;
}

@fragment
fn depth_fragment() {}
