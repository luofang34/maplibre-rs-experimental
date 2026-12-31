// @include shadow.wgsl.part

struct Output {
    @location(0) out_color: vec4<f32>,
};

fn shade_mesh_fragment(
    v_color: vec4<f32>,
    v_normal: vec3<f32>,
    v_light_dir_intensity: vec4<f32>,
    v_light_rgb: vec3<f32>,
    front_facing: bool,
    shadow_local_pos: vec3<f32>,
    shadow_tile_merc: vec4<f32>,
    frag_pos: vec4<f32>,
) -> vec4<f32> {
    let raw_n = normalize(v_normal);
    let n = select(-raw_n, raw_n, front_facing);
    let shadows_on = shadow.cascade_splits.w > 0.001;
    var vis = 1.0;
    if shadows_on {
        let world_pos_m = shadow_world_pos_m(
            shadow_tile_merc,
            shadow_local_pos.xy,
            shadow_local_pos.z,
        );
        let eye_depth = 1.0 / max(frag_pos.w, 1e-6);
        vis = sample_shadow_visibility(world_pos_m, n, eye_depth);
    }
    let intensity = v_light_dir_intensity.w;
    let surface = v_color.rgb;
    let colorvalue = dot(surface, vec3<f32>(0.2126, 0.7152, 0.0722));
    let lit = surface + vec3<f32>(0.03);
    let ndotl = clamp(dot(n, v_light_dir_intensity.xyz), 0.0, 1.0);
    let shaded_ndotl = select(ndotl, ndotl * apply_shadow_factor(vis), shadows_on);
    let directional = mix(
        1.0 - intensity,
        max(1.0 - colorvalue + intensity, 1.0),
        shaded_ndotl,
    );
    let rgb = clamp(
        lit * directional * v_light_rgb,
        mix(vec3<f32>(0.0), vec3<f32>(0.3), vec3<f32>(1.0) - v_light_rgb),
        vec3<f32>(1.0),
    );
    return vec4<f32>(rgb * v_color.a, v_color.a);
}

@fragment
fn main(
    @builtin(position) frag_pos: vec4<f32>,
    @builtin(front_facing) front_facing: bool,
    @location(0) v_color: vec4<f32>,
    @location(1) v_normal: vec3<f32>,
    @location(2) @interpolate(flat) v_light_dir_intensity: vec4<f32>,
    @location(3) @interpolate(flat) v_light_rgb: vec3<f32>,
    @location(4) horizon_distance: f32,
    @location(5) shadow_local_pos: vec3<f32>,
    @location(6) @interpolate(flat) shadow_tile_merc: vec4<f32>,
) -> Output {
    let color = shade_mesh_fragment(
        v_color,
        v_normal,
        v_light_dir_intensity,
        v_light_rgb,
        front_facing,
        shadow_local_pos,
        shadow_tile_merc,
        frag_pos,
    );
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(color);
}

@fragment
fn main_flat(
    @builtin(position) frag_pos: vec4<f32>,
    @builtin(front_facing) front_facing: bool,
    @location(0) v_color: vec4<f32>,
    @location(1) v_normal: vec3<f32>,
    @location(2) @interpolate(flat) v_light_dir_intensity: vec4<f32>,
    @location(3) @interpolate(flat) v_light_rgb: vec3<f32>,
    @location(5) shadow_local_pos: vec3<f32>,
    @location(6) @interpolate(flat) shadow_tile_merc: vec4<f32>,
) -> Output {
    return Output(shade_mesh_fragment(
        v_color,
        v_normal,
        v_light_dir_intensity,
        v_light_rgb,
        front_facing,
        shadow_local_pos,
        shadow_tile_merc,
        frag_pos,
    ));
}

@fragment
fn depth_flat() -> Output {
    return Output(vec4<f32>(0.0));
}

@fragment
fn depth_globe(
    @location(4) horizon_distance: f32,
) -> Output {
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(vec4<f32>(0.0));
}
