// @include projection.vertex.wgsl
// @include fill_extrusion_common.wgsl.part

struct ElevationVertexOutput {
    @location(0) elevation_meters: f32,
    @location(1) lighting_params: vec4<f32>,
    @location(2) light_rgb: vec3<f32>,
    @location(3) v_ao: vec3<f32>,
    @location(4) horizon_distance: f32,
    @builtin(position) @invariant position: vec4<f32>,
};

struct FlatElevationVertexOutput {
    @location(0) elevation_meters: f32,
    @location(1) lighting_params: vec4<f32>,
    @location(2) light_rgb: vec3<f32>,
    @location(3) v_ao: vec3<f32>,
    @builtin(position) @invariant position: vec4<f32>,
};

fn compute_elevation_lighting(
    elev: ExtrusionElevation,
    normal: vec3<f32>,
    color: vec4<f32>,
    light_color: vec4<f32>,
    paint: vec4<f32>,
    light_position: vec4<f32>,
) -> vec4<f32> {
    let intensity = paint.z;
    let ndotl = clamp(dot(normal, light_position.xyz), 0.0, 1.0);
    let graded = elev.is_wall && trunc(normal.y * 16384.0) != 0.0;
    var gradient_factor = 1.0;
    if graded {
        let gradient = clamp(
            (elev.top + elev.base) * pow(elev.roof / 150.0, 0.5),
            mix(0.7, 0.98, 1.0 - intensity),
            1.0,
        );
        gradient_factor = (1.0 - paint.y) + paint.y * gradient;
    }
    let per_feature_opacity = light_color.a < 0.5;
    let alpha = select(paint.x, clamp(color.a * paint.x, 0.0, 1.0), per_feature_opacity);
    return vec4<f32>(ndotl, intensity, gradient_factor, alpha);
}

@vertex
fn elevation_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_wall_edge: u32,
    @location(2) tile_mercator_coords: vec4<f32>,
    @location(4) translate1: vec4<f32>,
    @location(5) translate2: vec4<f32>,
    @location(6) translate3: vec4<f32>,
    @location(7) translate4: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(10) v_heights: vec2<u32>,
    @location(11) ao_params: vec2<f32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> ElevationVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return ElevationVertexOutput(
            0.0,
            vec4<f32>(0.0),
            vec3<f32>(0.0),
            vec3<f32>(0.0),
            -1.0,
            vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let v = unpack_extrusion_vertex(v_pos_q2, v_wall_edge, v_heights);
    let elev = compute_extrusion_elevation(
        v.kind, v.overscale, v.base_in, v.height, v.rise,
        zoom_factor, paint, light_position, 0.0,
    );
    let projected = project_tile_position_3d(
        vec3<f32>(v.position + layer_translate, elev.z),
        mat4x4<f32>(translate1, translate2, translate3, translate4),
        tile_mercator_coords,
    );
    let lighting_params = compute_elevation_lighting(
        elev, v.normal, color, light_color, paint, light_position,
    );
    return ElevationVertexOutput(
        elev.z,
        lighting_params,
        light_color.rgb,
        compute_extrusion_ao(elev, ao_params),
        projected.horizon_distance,
        projected.clip_position,
    );
}

@vertex
fn flat_elevation_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_wall_edge: u32,
    @location(4) translate1: vec4<f32>,
    @location(5) translate2: vec4<f32>,
    @location(6) translate3: vec4<f32>,
    @location(7) translate4: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(10) v_heights: vec2<u32>,
    @location(11) ao_params: vec2<f32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> FlatElevationVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return FlatElevationVertexOutput(
            0.0,
            vec4<f32>(0.0),
            vec3<f32>(0.0),
            vec3<f32>(0.0),
            vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let v = unpack_extrusion_vertex(v_pos_q2, v_wall_edge, v_heights);
    let elev = compute_extrusion_elevation(
        v.kind, v.overscale, v.base_in, v.height, v.rise,
        zoom_factor, paint, light_position, 0.0,
    );
    let clip = flat_clip_position(
        mat4x4<f32>(translate1, translate2, translate3, translate4),
        vec3<f32>(v.position + layer_translate, elev.z),
    );
    let lighting_params = compute_elevation_lighting(
        elev, v.normal, color, light_color, paint, light_position,
    );
    return FlatElevationVertexOutput(
        elev.z,
        lighting_params,
        light_color.rgb,
        compute_extrusion_ao(elev, ao_params),
        clip,
    );
}
