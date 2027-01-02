// @include projection.vertex.wgsl
// @include fill_extrusion_common.wgsl.part

struct VertexOutput {
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(2) shadow_local_pos: vec3<f32>,
    @location(3) @interpolate(flat) shadow_tile_merc: vec4<f32>,
    @location(4) horizon_distance: f32,
    // For a pattern: the position in the image space before the pattern size is applied, the
    // corner of the tile in the same units, and the light that shades the image.
    @location(5) pattern_pixels: vec2<f32>,
    @location(6) @interpolate(flat) origin_upper: vec2<f32>,
    @location(8) @interpolate(flat) origin_lower: vec2<f32>,
    @location(7) lighting: vec4<f32>,
    @location(9) shadow_normal: vec3<f32>,
    @location(10) shadow_ambient_ratio: f32,
    @builtin(position) @invariant position: vec4<f32>,
};

@vertex
fn pattern_main(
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
) -> VertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return VertexOutput(
            vec4<f32>(0.0),
            vec3<f32>(0.0),
            vec3<f32>(0.0),
            vec4<f32>(0.0),
            -1.0,
            vec2<f32>(0.0),
            vec2<f32>(0.0),
            vec2<f32>(0.0),
            vec4<f32>(0.0),
            vec3<f32>(0.0, 0.0, 1.0),
            1.0,
            vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let v = unpack_extrusion_vertex(v_pos_q2, v_wall_edge, v_heights);
    let elev = compute_extrusion_elevation(
        v.kind, v.overscale, v.base_in, v.height, v.rise,
        zoom_factor, paint, light_position, 0.0,
    );
    let local_pos = vec3<f32>(v.position + layer_translate, elev.z);
    let transform = mat4x4<f32>(translate1, translate2, translate3, translate4);
    let projected = project_tile_position_3d(local_pos, transform, tile_mercator_coords);
    var clip = projected.clip_position;
    if projection.transition_and_padding.x <= 0.0 {
        clip = flat_clip_position(transform, local_pos);
    }
    let v_color = shade_extrusion_color(
        elev, v.normal, color, light_color, paint, light_position, 0.0,
    );

    let intensity = paint.z;
    let graded = elev.is_wall && trunc(v.normal.y * 16384.0) != 0.0;
    let tile_units_to_pixels = 1.0 / (8.0 * zoom_factor);
    let tile_scale = 1.0 / (tile_mercator_coords.z * 4096.0);
    let height_factor = -0.5 * tile_scale / 4096.0;
    let pattern_place = select(v.position, vec2<f32>(v.edge_distance, elev.z * height_factor), elev.is_wall);
    let view_scale = tile_scale / zoom_factor;
    let corner = floor(tile_mercator_coords.xy * tile_scale + vec2<f32>(0.5)) * 512.0 * (view_scale / tile_scale);
    let origin_upper = floor(corner / 65536.0);
    let origin_lower = corner - origin_upper * 65536.0;
    let pattern_light = mix(1.0 - intensity, max(0.5 + intensity, 1.0), clamp(dot(v.normal, light_position.xyz), 0.0, 1.0));
    let pattern_ambient_ratio = clamp((1.0 - intensity) / max(pattern_light, 1e-4), 0.0, 1.0);
    var pattern_directional = pattern_light;
    if graded {
        let gradient = clamp(
            (elev.top + elev.base) * pow(elev.roof / 150.0, 0.5),
            mix(0.7, 0.98, 1.0 - intensity),
            1.0,
        );
        pattern_directional *= (1.0 - paint.y) + paint.y * gradient;
    }
    let pattern_rgb = clamp(
        pattern_directional * light_color.rgb,
        mix(vec3<f32>(0.0), vec3<f32>(0.3), vec3<f32>(1.0) - light_color.rgb),
        vec3<f32>(1.0),
    );
    return VertexOutput(
        v_color,
        compute_extrusion_ao(elev, ao_params),
        local_pos,
        tile_mercator_coords,
        projected.horizon_distance,
        pattern_place * tile_units_to_pixels,
        origin_upper,
        origin_lower,
        vec4<f32>(pattern_rgb * v_color.a, v_color.a),
        v.normal,
        pattern_ambient_ratio,
        clip,
    );
}
