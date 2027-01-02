struct Output {
    @location(0) out_color: vec4<f32>,
};

@fragment
fn main(
    @location(0) v_color: vec4<f32>,
) -> Output {
    return Output(vec4<f32>(v_color.rgb * v_color.a, v_color.a));
}

@fragment
fn main_clipped(
    @location(0) v_color: vec4<f32>,
    @location(1) v_tile_pos: vec2<f32>,
    @location(2) @interpolate(flat) tile_mask_0: vec4<u32>,
    @location(3) @interpolate(flat) tile_mask_1: vec4<u32>,
) -> Output {
    let tile_pos = v_tile_pos + fwidth(v_tile_pos) * 0.01;
    if tile_pos.x < 0.0 || tile_pos.x >= 4096.0 || tile_pos.y < 0.0 || tile_pos.y >= 4096.0 {
        discard;
    }
    let cx = min(u32(tile_pos.x * (1.0 / 256.0)), 15u);
    let cy = min(u32(tile_pos.y * (1.0 / 256.0)), 15u);
    let w = cy >> 1u;
    let v = select(tile_mask_0, tile_mask_1, (w & 4u) != 0u);
    let pair = select(v.xy, v.zw, (w & 2u) != 0u);
    let word = select(pair.x, pair.y, (w & 1u) != 0u);
    if (word & (1u << (((cy & 1u) << 4u) | cx))) == 0u {
        discard;
    }
    return Output(vec4<f32>(v_color.rgb * v_color.a, v_color.a));
}
