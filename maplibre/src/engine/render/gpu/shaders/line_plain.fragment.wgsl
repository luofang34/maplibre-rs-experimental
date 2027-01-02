struct FragmentInput {
    @location(0) @interpolate(flat) v_color: vec4<f32>,
    @location(1) v_normal: vec2<f32>,
    @location(2) @interpolate(flat) v_width2: vec2<f32>,
    @location(3) @interpolate(flat) blur: f32,
    @location(4) tile_pos: vec2<f32>,
    @location(5) @interpolate(flat) clip_antimeridian: u32,
};

struct Output {
    @location(0) out_color: vec4<f32>,
};

fn eval_plain_line_coverage(in: FragmentInput) -> f32 {
    let nominal_distance = length(in.v_normal) * in.v_width2.x;
    let gamma_scale = clamp(length(vec2<f32>(dpdx(nominal_distance), dpdy(nominal_distance))), 0.25, 64.0);
    let blur2 = (in.blur + 1.0) * gamma_scale;
    let denom = max(blur2, 1e-6);
    let edge_dist = in.v_width2.x - nominal_distance;
    let dist = select(
        edge_dist,
        min(nominal_distance - (in.v_width2.y - blur2), edge_dist),
        in.v_width2.y > 0.0,
    );
    let alpha = clamp(dist / denom, 0.0, 1.0);
    return in.v_color.a * alpha;
}

@fragment
fn main(in: FragmentInput) -> Output {
    let coverage = eval_plain_line_coverage(in);
    let in_antimeridian = in.clip_antimeridian == 0u || (in.tile_pos.x >= 0.0 && in.tile_pos.x < 4096.0);
    if !in_antimeridian || coverage < 0.01 {
        discard;
    }
    return Output(vec4<f32>(in.v_color.rgb, coverage));
}

struct ClippedFragmentInput {
    @location(0) @interpolate(flat) v_color: vec4<f32>,
    @location(1) v_normal: vec2<f32>,
    @location(2) @interpolate(flat) v_width2: vec2<f32>,
    @location(3) @interpolate(flat) blur: f32,
    @location(4) tile_pos: vec2<f32>,
    @location(5) @interpolate(flat) clip_antimeridian: u32,
    @location(6) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(7) @interpolate(flat) tile_mask_1: vec4<u32>,
};

@fragment
fn main_clipped(in: ClippedFragmentInput) -> Output {
    let coverage = eval_plain_line_coverage(FragmentInput(
        in.v_color,
        in.v_normal,
        in.v_width2,
        in.blur,
        in.tile_pos,
        in.clip_antimeridian,
    ));
    let tile_pos = in.tile_pos + fwidth(in.tile_pos) * 0.01;
    let in_bounds = tile_pos.x >= 0.0
        && tile_pos.x < 4096.0
        && tile_pos.y >= 0.0
        && tile_pos.y < 4096.0;
    let cx = min(u32(tile_pos.x * (1.0 / 256.0)), 15u);
    let cy = min(u32(tile_pos.y * (1.0 / 256.0)), 15u);
    let w = cy >> 1u;
    let v = select(in.tile_mask_0, in.tile_mask_1, (w & 4u) != 0u);
    let pair = select(v.xy, v.zw, (w & 2u) != 0u);
    let word = select(pair.x, pair.y, (w & 1u) != 0u);
    let bit_ok = (word & (1u << (((cy & 1u) << 4u) | cx))) != 0u;
    if !in_bounds || !bit_ok || coverage < 0.01 {
        discard;
    }
    return Output(vec4<f32>(in.v_color.rgb, coverage));
}
