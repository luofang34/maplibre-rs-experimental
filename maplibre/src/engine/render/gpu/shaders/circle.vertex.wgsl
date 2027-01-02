// @include projection.vertex.wgsl

struct CircleDrawUniform {
    transform: mat4x4<f32>,
    tile_mercator_coords: vec4<f32>,
    view_params: vec4<f32>,
    stroke_color: vec4<f32>,
    circle_params: vec4<f32>,
    circle_flags: vec4<f32>,
    uniform_color: vec4<f32>,
    layer_sizes: vec4<f32>,
};

@group(1) @binding(0)
var<uniform> circle_draw: CircleDrawUniform;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_stroke_color: vec4<f32>,
    @location(2) v_data: vec3<f32>,
    @location(3) v_params: vec4<f32>,
    @location(4) horizon_distance: f32,
};

const TILE_UNITS_PER_PIXEL: f32 = 8.0;

fn grid_step(idx: u32) -> f32 {
    if idx == 0u {
        return -1.0;
    }
    if idx == 1u {
        return -3.0 / 7.0;
    }
    if idx == 2u {
        return 3.0 / 7.0;
    }
    return 1.0;
}

fn circle_extrude(vertex_index: u32, is_grid: bool) -> vec2<f32> {
    let local = vertex_index % 6u;
    let dx = select(0u, 1u, local == 1u || local == 2u || local == 4u);
    let dy = select(0u, 1u, local == 2u || local == 4u || local == 5u);
    if is_grid {
        let cell = vertex_index / 6u;
        let row = cell / 3u;
        let col = cell % 3u;
        return vec2<f32>(grid_step(col + dx), grid_step(row + dy));
    }
    return vec2<f32>(select(-1.0, 1.0, dx == 1u), select(-1.0, 1.0, dy == 1u));
}

fn build_circle_vertex(
    vertex_index: u32,
    v_pos_q2: vec2<i32>,
    base_radii: vec2<f32>,
    stroke_width: f32,
    blur_in: f32,
    elev_in: f32,
    has_stroke_op: bool,
    stroke_op_in: f32,
    color: vec4<f32>,
    stroke_color: vec4<f32>,
    dyn_radius_packed: u32,
) -> VertexOutput {
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let zoom_factor = circle_draw.view_params.x;
    let viewport_width = circle_draw.view_params.y;
    let viewport_height = circle_draw.view_params.z;
    let is_grid = circle_draw.view_params.w > 0.5;
    let extrude = circle_extrude(vertex_index, is_grid);
    let zoom_blend = clamp(-log2(zoom_factor), 0.0, 1.0);
    let radii = select(
        base_radii,
        max(unpack2x16float(dyn_radius_packed), vec2<f32>(0.0)),
        dyn_radius_packed != 0u,
    );
    let radius = mix(radii.x, radii.y, zoom_blend);
    let total = max(radius + stroke_width, 1e-3);
    let center = position + circle_draw.circle_flags.zw;
    let center_distance = projection.transition_and_padding.y;
    let scale_with_map = circle_draw.circle_flags.x > 0.5;
    let pitch_with_map = circle_draw.circle_flags.y > 0.5;
    let on_terrain = elev_in > -30000.0;
    let height = select(0.0, elev_in, on_terrain);
    let projected_center = project_circle_center(
        center,
        height,
        on_terrain,
        circle_draw.transform,
        circle_draw.tile_mercator_coords,
    );

    var clip: vec4<f32>;
    let horizon = projected_center.horizon_distance;
    if pitch_with_map {
        var pixels = total;
        if !scale_with_map {
            pixels = total * projected_center.clip_position.w / center_distance;
        }
        let corner_offset = extrude * pixels * TILE_UNITS_PER_PIXEL * zoom_factor;
        let corner_position = center + corner_offset;
        let transition = projection.transition_and_padding.x;
        let mercator_clip = circle_draw.transform * vec4<f32>(corner_position, height, 1.0);
        let center_vector = tile_position_on_unit_sphere(center, circle_draw.tile_mercator_coords);
        let angles = corner_offset * circle_draw.tile_mercator_coords.z * PROJECTION_TWO_PI * projection.globe_circle.x;
        let lift = 1.0 + height / projection.transition_and_padding.z;
        let globe_clip = projection.main_matrix * vec4<f32>(globe_rotate_vector(center_vector, angles) * lift, 1.0);
        clip = interpolate_clip_position(mercator_clip, globe_clip, transition);
    } else {
        clip = projected_center.clip_position;
        let depth_scale = select(clip.w, center_distance, scale_with_map);
        let px_to_clip = vec2<f32>(2.0 / viewport_width, 2.0 / viewport_height);
        clip = vec4<f32>(clip.xy + extrude * total * px_to_clip * depth_scale, clip.z, clip.w);
    }
    clip.z = 0.0;

    let blur = select(circle_draw.circle_params.z, blur_in, blur_in >= 0.0);
    let stroke_opacity = select(circle_draw.circle_params.y, stroke_op_in, has_stroke_op);
    let antialiasblur = -max(1.0 / total, blur);
    return VertexOutput(
        clip,
        color,
        stroke_color,
        vec3<f32>(extrude, antialiasblur),
        vec4<f32>(radius / total, circle_draw.circle_params.x, stroke_opacity, stroke_width),
        horizon,
    );
}

fn circle_standard(
    vertex_index: u32,
    v_pos_q2: vec2<i32>,
    v_norm_packed: u32,
    v_extra: vec2<u32>,
    color: vec4<f32>,
    stroke_color: vec4<f32>,
    dyn_radius_packed: u32,
) -> VertexOutput {
    let normal = unpack2x16float(v_norm_packed);
    let blur_and_next = unpack2x16float(v_extra.x);
    let elev_in = unpack2x16float(v_extra.y & 0xffffu).x;
    let cell_flags = (v_extra.y >> 16u) & 0xffu;
    let has_stroke_op = (cell_flags & 0x80u) != 0u;
    let stroke_op_in = f32((v_extra.y >> 24u) & 0xffu) / 255.0;
    return build_circle_vertex(
        vertex_index,
        v_pos_q2,
        vec2<f32>(normal.x, blur_and_next.y),
        normal.y,
        blur_and_next.x,
        elev_in,
        has_stroke_op,
        stroke_op_in,
        color,
        stroke_color,
        dyn_radius_packed,
    );
}

fn circle_compact(
    vertex_index: u32,
    v_pos_q2: vec2<i32>,
    color: vec4<f32>,
    stroke_color: vec4<f32>,
    dyn_radius_packed: u32,
) -> VertexOutput {
    return build_circle_vertex(
        vertex_index,
        v_pos_q2,
        vec2<f32>(circle_draw.circle_params.w),
        circle_draw.layer_sizes.x,
        -1.0,
        -65504.0,
        false,
        0.0,
        color,
        stroke_color,
        dyn_radius_packed,
    );
}

@vertex
fn main(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_norm_packed: u32,
    @location(10) v_extra: vec2<u32>,
    @location(8) color: vec4<f32>,
) -> VertexOutput {
    return circle_standard(vertex_index, v_pos_q2, v_norm_packed, v_extra, color, circle_draw.stroke_color, 0u);
}

@vertex
fn main_uniform(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_norm_packed: u32,
    @location(10) v_extra: vec2<u32>,
) -> VertexOutput {
    return circle_standard(vertex_index, v_pos_q2, v_norm_packed, v_extra, circle_draw.uniform_color, circle_draw.stroke_color, 0u);
}

@vertex
fn main_feature_stroke(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_norm_packed: u32,
    @location(10) v_extra: vec2<u32>,
    @location(8) color: vec4<f32>,
    @location(3) stroke_color: vec4<f32>,
) -> VertexOutput {
    return circle_standard(vertex_index, v_pos_q2, v_norm_packed, v_extra, color, stroke_color, 0u);
}

@vertex
fn main_dynamic_radius(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_norm_packed: u32,
    @location(10) v_extra: vec2<u32>,
    @location(8) color: vec4<f32>,
    @location(15) dyn_radius_packed: u32,
) -> VertexOutput {
    return circle_standard(vertex_index, v_pos_q2, v_norm_packed, v_extra, color, circle_draw.stroke_color, dyn_radius_packed);
}

@vertex
fn main_compact(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
    @location(8) color: vec4<f32>,
) -> VertexOutput {
    return circle_compact(vertex_index, v_pos_q2, color, circle_draw.stroke_color, 0u);
}

@vertex
fn main_compact_uniform(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
) -> VertexOutput {
    return circle_compact(vertex_index, v_pos_q2, circle_draw.uniform_color, circle_draw.stroke_color, 0u);
}

@vertex
fn main_compact_feature_stroke(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
    @location(8) color: vec4<f32>,
    @location(3) stroke_color: vec4<f32>,
) -> VertexOutput {
    return circle_compact(vertex_index, v_pos_q2, color, stroke_color, 0u);
}

@vertex
fn main_compact_dynamic_radius(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) v_pos_q2: vec2<i32>,
    @location(8) color: vec4<f32>,
    @location(15) dyn_radius_packed: u32,
) -> VertexOutput {
    return circle_compact(vertex_index, v_pos_q2, color, circle_draw.stroke_color, dyn_radius_packed);
}

fn project_circle_center(
    center: vec2<f32>,
    height: f32,
    on_terrain: bool,
    transform: mat4x4<f32>,
    tile_mercator_coords: vec4<f32>,
) -> ProjectedTilePosition {
    if on_terrain {
        return project_tile_position_3d(vec3<f32>(center, height), transform, tile_mercator_coords);
    }
    return project_tile_position(vec3<f32>(center, 0.0), transform, tile_mercator_coords);
}
