// @include fill_extrusion_common.wgsl.part

struct FlatDepthVertexOutput {
    @location(0) v_tile_pos: vec2<f32>,
    @location(1) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(2) @interpolate(flat) tile_mask_1: vec4<u32>,
    @builtin(position) @invariant position: vec4<f32>,
};

struct FlatColorVertexOutput {
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(3) shadow_local_pos: vec3<f32>,
    @location(5) @interpolate(flat) shadow_tile_merc: vec4<f32>,
    @location(6) shadow_normal: vec3<f32>,
    @location(7) shadow_ambient_ratio: f32,
    @location(8) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(9) @interpolate(flat) tile_mask_1: vec4<u32>,
    @builtin(position) @invariant position: vec4<f32>,
};

fn shade_flat_unpacked(
    v: UnpackedExtrusionVertex,
    tile_mercator_coords: vec4<f32>,
    transform: mat4x4<f32>,
    color: vec4<f32>,
    zoom_factor: f32,
    light_color: vec4<f32>,
    paint: vec4<f32>,
    light_position: vec4<f32>,
    ao_translate: vec4<f32>,
    tile_mask_0: vec4<u32>,
    tile_mask_1: vec4<u32>,
) -> FlatColorVertexOutput {
    let elev = compute_extrusion_elevation(
        v.kind, v.overscale, v.base_in, v.height, v.rise,
        zoom_factor, paint, light_position, 0.0,
    );
    let local_pos = vec3<f32>(v.position + ao_translate.zw, elev.z);
    let clip = flat_clip_position(transform, local_pos);
    let v_color = shade_extrusion_color(
        elev, v.normal, color, light_color, paint, light_position, 0.0,
    );
    let ambient_ratio = extrusion_shadow_ambient_ratio(
        v.normal, color, light_color, paint, light_position, 0.0,
    );
    return FlatColorVertexOutput(
        v_color,
        compute_extrusion_ao(elev, ao_translate.xy),
        local_pos,
        tile_mercator_coords,
        v.normal,
        ambient_ratio,
        tile_mask_0,
        tile_mask_1,
        clip,
    );
}

fn culled_flat_color_output() -> FlatColorVertexOutput {
    return FlatColorVertexOutput(
        vec4<f32>(0.0), vec3<f32>(0.0),
        vec3<f32>(0.0), vec4<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 1.0,
        vec4<u32>(0xffffffffu), vec4<u32>(0xffffffffu),
        vec4<f32>(2.0, 2.0, 2.0, 1.0),
    );
}

@vertex
fn flat_depth_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_wall_edge: u32,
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
) -> FlatDepthVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return FlatDepthVertexOutput(
            vec2<f32>(0.0), tile_mask_0, tile_mask_1, vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let tile_pos = position + ao_translate.zw;
    let elev = unpack_extrusion_depth_elevation(
        v_wall_edge, v_heights, zoom_factor, paint, light_position,
    );
    let clip = flat_clip_position(
        mat4x4<f32>(translate1, translate2, translate3, translate4), vec3<f32>(tile_pos, elev.z),
    );
    return FlatDepthVertexOutput(tile_pos, tile_mask_0, tile_mask_1, clip);
}

@vertex
fn flat_compact_depth_main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_packed: u32,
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
) -> FlatDepthVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return FlatDepthVertexOutput(
            vec2<f32>(0.0), tile_mask_0, tile_mask_1, vec4<f32>(2.0, 2.0, 2.0, 1.0),
        );
    }
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let tile_pos = position + ao_translate.zw;
    let elev = unpack_compact_depth_elevation(v_packed, zoom_factor, paint, light_position);
    let clip = flat_clip_position(
        mat4x4<f32>(translate1, translate2, translate3, translate4), vec3<f32>(tile_pos, elev.z),
    );
    return FlatDepthVertexOutput(tile_pos, tile_mask_0, tile_mask_1, clip);
}

@vertex
fn flat_main(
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
) -> FlatColorVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return culled_flat_color_output();
    }
    let v = unpack_extrusion_vertex(v_pos_q2, v_wall_edge, v_heights);
    return shade_flat_unpacked(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position, ao_translate, tile_mask_0, tile_mask_1,
    );
}

@vertex
fn flat_compact_main(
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
) -> FlatColorVertexOutput {
    if light_color.a < 0.5 && color.a <= 0.001 {
        return culled_flat_color_output();
    }
    let v = unpack_compact_extrusion_vertex(v_pos_q2, v_packed);
    return shade_flat_unpacked(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position, ao_translate, tile_mask_0, tile_mask_1,
    );
}
