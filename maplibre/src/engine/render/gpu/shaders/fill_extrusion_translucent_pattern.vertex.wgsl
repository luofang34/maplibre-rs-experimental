// @include projection.vertex.wgsl
// @include fill_extrusion_common.wgsl.part

struct TranslucentPatternVertexOutput {
    @location(2) v_shell: vec3<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(3) @interpolate(flat) v_lod_scale: f32,
    @location(4) horizon_distance: f32,
    @location(5) v_rel_enu: vec3<f32>,
    @location(6) @interpolate(flat) v_face_normal: vec3<f32>,
    @builtin(position) @invariant position: vec4<f32>,
};

struct TranslucentPatternUniforms {
    floor_coords: vec4<f32>,
    floor_style: vec4<f32>,
    wall_coords: vec4<f32>,
    wall_style: vec4<f32>,
    flags: vec4<f32>,
    metrics: vec4<f32>,
    view: vec4<f32>,
    barrier_origin: vec4<f32>,
    barrier_vel: vec4<f32>,
    barrier_env: vec4<f32>,
};

@group(1) @binding(0) var<uniform> tpat: TranslucentPatternUniforms;

fn translucent_pattern_shell_coords(
    shell: f32, elev: ExtrusionElevation,
    normal: vec3<f32>, position: vec2<f32>, tile: vec4<f32>,
) -> vec3<f32> {
    if shell <= 0.0 {
        return vec3<f32>(0.0);
    }
    if !elev.is_wall {
        if tpat.flags.x <= 0.5 {
            return vec3<f32>(0.0);
        }
        if elev.top > 0.5 {
            return vec3<f32>(0.0, 0.0, 3.0);
        }
        if shell < 1.0 {
            return vec3<f32>(0.0, 0.0, 4.0);
        }
        let cells = tpat.floor_coords.xy;
        let uv = fract(tile.xy * cells) + position * (tile.zw * cells);
        return vec3<f32>(uv, 1.0);
    }
    if tpat.flags.y <= 0.5 {
        return vec3<f32>(0.0);
    }
    if shell < 1.0 {
        return vec3<f32>(0.0, 0.0, 5.0);
    }
    let cells_u = tpat.wall_coords.x;
    let u = select(
        0.5,
        select(
            fract(tile.x * cells_u) + position.x * (tile.z * cells_u),
            fract(tile.y * cells_u) + position.y * (tile.w * cells_u),
            abs(normal.x) > abs(normal.y),
        ),
        cells_u > 0.0,
    );
    let period_v = tpat.wall_coords.y;
    let v = select(elev.top, elev.z / max(period_v, 1.0), period_v > 0.0);
    return vec3<f32>(u, v, 2.0);
}

fn translucent_pattern_lod_scale(shell: f32, elev: ExtrusionElevation) -> f32 {
    if shell < 1.0 || tpat.view.y <= 0.0 || tpat.view.w <= 0.0 {
        return 1.0;
    }
    if !elev.is_wall {
        if elev.top > 0.5 || tpat.flags.x <= 0.5 {
            return 1.0;
        }
        let target_px = tpat.floor_coords.z;
        let max_octaves = tpat.floor_coords.w;
        if target_px <= 0.0 || max_octaves <= 0.0 {
            return 1.0;
        }
        let dh = abs(tpat.view.x - elev.base);
        let ref_dist_m = max(dh * 2.0, min(tpat.view.z * 0.45, 350.0));
        let cell_m = tpat.view.w / max(tpat.floor_coords.x, 1.0);
        let base_cell_px = cell_m * (tpat.view.y / max(ref_dist_m, 1.0));
        let octave = clamp(round(log2(max(base_cell_px / target_px, 0.001))), 0.0, max_octaves);
        return exp2(octave);
    }
    if tpat.flags.y <= 0.5 {
        return 1.0;
    }
    let target_px = tpat.wall_coords.z;
    let max_octaves = tpat.wall_coords.w;
    if target_px <= 0.0 || max_octaves <= 0.0 {
        return 1.0;
    }
    let ref_dist_m = max(tpat.view.z * 0.7, 150.0);
    let cell_m = select(tpat.wall_coords.y, tpat.view.w / max(tpat.wall_coords.x, 1.0), tpat.wall_coords.x > 0.0);
    let base_cell_px = max(cell_m, 1.0) * (tpat.view.y / ref_dist_m);
    let octave = clamp(round(log2(max(base_cell_px / target_px, 0.001))), 0.0, max_octaves);
    return exp2(octave);
}

fn shade_unpacked_translucent_pattern(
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
) -> TranslucentPatternVertexOutput {
    let elev = compute_extrusion_elevation(
        v.kind, v.overscale, v.base_in, v.height, v.rise,
        zoom_factor, paint, light_position, translucent_shell,
    );
    let projected = project_tile_position_3d(
        vec3<f32>(v.position + layer_translate, elev.z),
        transform,
        tile_mercator_coords,
    );
    let v_color = shade_extrusion_color(
        elev, v.normal, color, light_color, paint, light_position, translucent_shell,
    );
    let vert_merc = tile_mercator_coords.xy + (v.position + layer_translate) * tile_mercator_coords.zw;
    let mpm = tpat.barrier_origin.w;
    let rel_enu = select(
        vec3<f32>(0.0),
        vec3<f32>(
            (vert_merc.x - tpat.barrier_origin.x) * mpm,
            (tpat.barrier_origin.y - vert_merc.y) * mpm,
            elev.z - tpat.barrier_origin.z,
        ),
        tpat.barrier_vel.w > 0.5 && mpm > 0.0,
    );
    return TranslucentPatternVertexOutput(
        translucent_pattern_shell_coords(translucent_shell, elev, v.normal, v.position, tile_mercator_coords),
        v_color,
        compute_extrusion_ao(elev, ao_params),
        translucent_pattern_lod_scale(translucent_shell, elev),
        projected.horizon_distance,
        rel_enu,
        v.normal,
        projected.clip_position,
    );
}

@vertex
fn translucent_pattern_back_main(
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
) -> TranslucentPatternVertexOutput {
    let v = unpack_extrusion_vertex(v_pos_q2, v_wall_edge, v_heights);
    return shade_unpacked_translucent_pattern(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position,
        layer_translate, ao_params, 0.55,
    );
}

@vertex
fn translucent_pattern_front_main(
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
) -> TranslucentPatternVertexOutput {
    let v = unpack_extrusion_vertex(v_pos_q2, v_wall_edge, v_heights);
    return shade_unpacked_translucent_pattern(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position,
        layer_translate, ao_params, 1.0,
    );
}

@vertex
fn compact_translucent_pattern_back_main(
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
) -> TranslucentPatternVertexOutput {
    let v = unpack_compact_extrusion_vertex(v_pos_q2, v_packed);
    return shade_unpacked_translucent_pattern(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position,
        layer_translate, ao_params, 0.55,
    );
}

@vertex
fn compact_translucent_pattern_front_main(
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
) -> TranslucentPatternVertexOutput {
    let v = unpack_compact_extrusion_vertex(v_pos_q2, v_packed);
    return shade_unpacked_translucent_pattern(
        v, tile_mercator_coords, mat4x4<f32>(translate1, translate2, translate3, translate4),
        color, zoom_factor, light_color, paint, light_position,
        layer_translate, ao_params, 1.0,
    );
}
