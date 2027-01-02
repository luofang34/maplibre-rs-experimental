// @include projection.vertex.wgsl
// @include fill_extrusion_common.wgsl.part

struct DepthVertexOutput {
    @location(0) v_tile_pos: vec2<f32>,
    @location(1) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(2) @interpolate(flat) tile_mask_1: vec4<u32>,
    @location(4) horizon_distance: f32,
    @builtin(position) @invariant position: vec4<f32>,
};

struct ColorVertexOutput {
    @location(2) v_shell: vec3<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(3) shadow_local_pos: vec3<f32>,
    @location(4) horizon_distance: f32,
    @location(5) @interpolate(flat) shadow_tile_merc: vec4<f32>,
    @location(6) shadow_normal: vec3<f32>,
    @location(7) shadow_ambient_ratio: f32,
    @builtin(position) @invariant position: vec4<f32>,
};

fn shell_coordinates(
    mode: f32, shell: f32, elev: ExtrusionElevation,
) -> vec3<f32> {
    if shell <= 0.0 {
        return vec3<f32>(0.0);
    }
    if mode > 1.5 && mode < 2.5 {
        let roof = max(elev.roof, 1.0);
        return vec3<f32>(elev.z / roof, elev.base / roof, 1.0);
    }
    return vec3<f32>(0.0);
}

// One polygon mask retains the holes and the terrain depth test. The derivative
// of clip W gives the vertical metres per unit of view depth for each projection.
fn density_mask(
    kind: u32, mode: f32, elev: ExtrusionElevation,
    position: vec2<f32>, tile: vec4<f32>, transform: mat4x4<f32>,
    color: vec4<f32>, opacity: f32,
) -> ColorVertexOutput {
    if kind != 0u {
        return ColorVertexOutput(
            vec3<f32>(0.0), vec4<f32>(0.0), vec3<f32>(0.0),
            vec3<f32>(0.0), -1.0, vec4<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 1.0,
            vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let thickness = max(0.0, elev.roof - elev.base);
    let sp = tile_surface_point(position, tile);
    let projected = project_tile_position_3d_from_surface(
        sp, vec3<f32>(position, elev.base), transform, tile,
    );
    let globe = projection.main_matrix;
    let radius = projection.transition_and_padding.z;
    let normal = vec3<f32>(globe[0].w, globe[1].w, globe[2].w) / radius;
    let metres = max(tile.z * PROJECTION_TWO_PI * radius * sp.cos_lat, 1e-8);
    let flat = vec3<f32>(transform[0].w / metres, transform[1].w / metres, transform[2].w);
    let transition = projection.transition_and_padding.x;
    let scale = max(mix(length(flat), length(normal), transition), 1e-12);
    let down = -mix(flat.z, dot(sp.surface, normal), transition) / scale;
    let gain = smoothstep(0.08, 0.65, down) * clamp(color.a * opacity, 0.0, 1.0);
    return ColorVertexOutput(
        vec3<f32>(thickness, max(down, 0.0) / scale, mode),
        vec4<f32>(color.rgb, gain), vec3<f32>(0.0),
        vec3<f32>(0.0), projected.horizon_distance, vec4<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 1.0,
        terrain_overlay_depth(projected.clip_position),
    );
}

fn shade_unpacked_color(
    v: UnpackedExtrusionVertex,
    tile_mercator_coords: vec4<f32>,
    transform: mat4x4<f32>,
    color: vec4<f32>,
    zoom_factor: f32,
    light_color: vec4<f32>,
    paint: vec4<f32>,
    light_position: vec4<f32>,
    layer_translate: vec2<f32>,
    ao_params: vec2<f32>,
    translucent_shell: f32,
) -> ColorVertexOutput {
    let elev = compute_extrusion_elevation(
        v.kind, v.overscale, v.base_in, v.height, v.rise,
        zoom_factor, paint, light_position, translucent_shell,
    );
    let base_mode = light_color.a;
    if translucent_shell > 0.0 && base_mode >= 4.5 && base_mode <= 6.5 {
        return density_mask(
            v.kind, base_mode, elev, v.position + layer_translate,
            tile_mercator_coords, transform, color, paint.x,
        );
    }
    let local_pos = vec3<f32>(v.position + layer_translate, elev.z);
    let projected = project_tile_position_3d(local_pos, transform, tile_mercator_coords);
    let v_color = shade_extrusion_color(
        elev, v.normal, color, light_color, paint, light_position, translucent_shell,
    );
    let ambient_ratio = extrusion_shadow_ambient_ratio(
        v.normal, color, light_color, paint, light_position, translucent_shell,
    );
    return ColorVertexOutput(
        shell_coordinates(light_color.a, translucent_shell, elev),
        v_color,
        compute_extrusion_ao(elev, ao_params),
        local_pos,
        projected.horizon_distance,
        tile_mercator_coords,
        v.normal,
        ambient_ratio,
        projected.clip_position,
    );
}

fn culled_color_output() -> ColorVertexOutput {
    return ColorVertexOutput(
        vec3<f32>(0.0), vec4<f32>(0.0), vec3<f32>(0.0),
        vec3<f32>(0.0), -1.0, vec4<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 1.0,
        vec4<f32>(2.0, 2.0, 2.0, 1.0),
    );
}

fn shade_extrusion(
    v_pos_q2: vec2<i32>,
    v_wall_edge: u32,
    tile_mercator_coords: vec4<f32>,
    translate1: vec4<f32>,
    translate2: vec4<f32>,
    translate3: vec4<f32>,
    translate4: vec4<f32>,
    color: vec4<f32>,
    zoom_factor: f32,
    v_heights: vec2<u32>,
    light_color: vec4<f32>,
    paint: vec4<f32>,
    light_position: vec4<f32>,
    layer_translate: vec2<f32>,
    ao_params: vec2<f32>,
    translucent_shell: f32,
) -> ColorVertexOutput {
    if translucent_shell == 0.0 && light_color.a < 0.5 && color.a <= 0.001 {
        return culled_color_output();
    }
    let v = unpack_extrusion_vertex(v_pos_q2, v_wall_edge, v_heights);
    return shade_unpacked_color(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position,
        layer_translate, ao_params, translucent_shell,
    );
}

fn shade_compact_extrusion(
    v_pos_q2: vec2<i32>,
    v_packed: u32,
    tile_mercator_coords: vec4<f32>,
    translate1: vec4<f32>,
    translate2: vec4<f32>,
    translate3: vec4<f32>,
    translate4: vec4<f32>,
    color: vec4<f32>,
    zoom_factor: f32,
    light_color: vec4<f32>,
    paint: vec4<f32>,
    light_position: vec4<f32>,
    layer_translate: vec2<f32>,
    ao_params: vec2<f32>,
    translucent_shell: f32,
) -> ColorVertexOutput {
    if translucent_shell == 0.0 && light_color.a < 0.5 && color.a <= 0.001 {
        return culled_color_output();
    }
    let v = unpack_compact_extrusion_vertex(v_pos_q2, v_packed);
    return shade_unpacked_color(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position,
        layer_translate, ao_params, translucent_shell,
    );
}

@vertex
fn depth_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_wall_edge: u32,
    @location(2) tile_mercator_coords: vec4<f32>,
    @location(3) tile_mask_0: vec4<u32>,
    @location(4) translate1: vec4<f32>,
    @location(5) translate2: vec4<f32>,
    @location(6) translate3: vec4<f32>,
    @location(7) translate4: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(10) v_heights: vec2<u32>,
    @location(11) tile_mask_1: vec4<u32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) ao_translate: vec4<f32>,
) -> DepthVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return DepthVertexOutput(
            vec2<f32>(0.0), tile_mask_0, tile_mask_1, -1.0, vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let tile_pos = position + ao_translate.zw;
    let elev = unpack_extrusion_depth_elevation(
        v_wall_edge, v_heights, zoom_factor, paint, light_position,
    );
    let projected = project_tile_position_3d(
        vec3<f32>(tile_pos, elev.z),
        mat4x4<f32>(translate1, translate2, translate3, translate4),
        tile_mercator_coords,
    );
    return DepthVertexOutput(
        tile_pos, tile_mask_0, tile_mask_1, projected.horizon_distance, projected.clip_position,
    );
}

@vertex
fn compact_depth_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_packed: u32,
    @location(2) tile_mercator_coords: vec4<f32>,
    @location(3) tile_mask_0: vec4<u32>,
    @location(4) translate1: vec4<f32>,
    @location(5) translate2: vec4<f32>,
    @location(6) translate3: vec4<f32>,
    @location(7) translate4: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(11) tile_mask_1: vec4<u32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) ao_translate: vec4<f32>,
) -> DepthVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return DepthVertexOutput(
            vec2<f32>(0.0), tile_mask_0, tile_mask_1, -1.0, vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let tile_pos = position + ao_translate.zw;
    let elev = unpack_compact_depth_elevation(v_packed, zoom_factor, paint, light_position);
    let projected = project_tile_position_3d(
        vec3<f32>(tile_pos, elev.z),
        mat4x4<f32>(translate1, translate2, translate3, translate4),
        tile_mercator_coords,
    );
    return DepthVertexOutput(
        tile_pos, tile_mask_0, tile_mask_1, projected.horizon_distance, projected.clip_position,
    );
}

@vertex
fn main(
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
) -> ColorVertexOutput {
    return shade_extrusion(
        v_pos_q2, v_wall_edge, tile_mercator_coords,
        translate1, translate2, translate3, translate4,
        color, zoom_factor, v_heights,
        light_color, paint, light_position, layer_translate,
        ao_params, 0.0,
    );
}

@vertex
fn translucent_back_main(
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
) -> ColorVertexOutput {
    return shade_extrusion(
        v_pos_q2, v_wall_edge, tile_mercator_coords,
        translate1, translate2, translate3, translate4,
        color, zoom_factor, v_heights,
        light_color, paint, light_position, layer_translate,
        ao_params, 0.55,
    );
}

@vertex
fn translucent_front_main(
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
) -> ColorVertexOutput {
    return shade_extrusion(
        v_pos_q2, v_wall_edge, tile_mercator_coords,
        translate1, translate2, translate3, translate4,
        color, zoom_factor, v_heights,
        light_color, paint, light_position, layer_translate,
        ao_params, 1.0,
    );
}

@vertex
fn compact_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_packed: u32,
    @location(2) tile_mercator_coords: vec4<f32>,
    @location(4) translate1: vec4<f32>,
    @location(5) translate2: vec4<f32>,
    @location(6) translate3: vec4<f32>,
    @location(7) translate4: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(11) ao_params: vec2<f32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> ColorVertexOutput {
    return shade_compact_extrusion(
        v_pos_q2, v_packed, tile_mercator_coords,
        translate1, translate2, translate3, translate4,
        color, zoom_factor,
        light_color, paint, light_position, layer_translate,
        ao_params, 0.0,
    );
}

@vertex
fn compact_translucent_back_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_packed: u32,
    @location(2) tile_mercator_coords: vec4<f32>,
    @location(4) translate1: vec4<f32>,
    @location(5) translate2: vec4<f32>,
    @location(6) translate3: vec4<f32>,
    @location(7) translate4: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(11) ao_params: vec2<f32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> ColorVertexOutput {
    return shade_compact_extrusion(
        v_pos_q2, v_packed, tile_mercator_coords,
        translate1, translate2, translate3, translate4,
        color, zoom_factor,
        light_color, paint, light_position, layer_translate,
        ao_params, 0.55,
    );
}

@vertex
fn compact_translucent_front_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_packed: u32,
    @location(2) tile_mercator_coords: vec4<f32>,
    @location(4) translate1: vec4<f32>,
    @location(5) translate2: vec4<f32>,
    @location(6) translate3: vec4<f32>,
    @location(7) translate4: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(9) zoom_factor: f32,
    @location(11) ao_params: vec2<f32>,
    @location(12) light_color: vec4<f32>,
    @location(13) paint: vec4<f32>,
    @location(14) light_position: vec4<f32>,
    @location(15) layer_translate: vec2<f32>,
) -> ColorVertexOutput {
    return shade_compact_extrusion(
        v_pos_q2, v_packed, tile_mercator_coords,
        translate1, translate2, translate3, translate4,
        color, zoom_factor,
        light_color, paint, light_position, layer_translate,
        ao_params, 1.0,
    );
}
