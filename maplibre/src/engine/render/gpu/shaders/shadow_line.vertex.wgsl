struct ShadowCasterUniforms {
    cascade_vp: mat4x4<f32>,
    shadow_origin_merc: vec4<f32>,
};

struct DashUniforms {
    params: vec4<f32>,
    fade: vec4<f32>,
    extra: vec4<f32>,
};

@group(0) @binding(0) var<uniform> caster: ShadowCasterUniforms;
@group(1) @binding(0) var dash_texture: texture_2d<f32>;
@group(1) @binding(1) var dash_sampler: sampler;
@group(1) @binding(2) var<uniform> dash_period: DashUniforms;

struct LineShadowOut {
    @builtin(position) position: vec4<f32>,
    @location(0) v_normal: vec2<f32>,
    @location(1) v_width2: vec2<f32>,
    @location(2) dash: vec2<f32>,
    @location(3) across: f32,
    @location(4) @interpolate(flat) floor_width: f32,
};

fn decode_spatial_elevation(u: u32) -> f32 {
    if u <= 60000u {
        return f32(u) * 0.25 - 1000.0;
    }
    let t = f32(u - 60000u);
    return 14000.0 + t * (10.0 + 0.05 * t);
}

fn clipped_out() -> LineShadowOut {
    return LineShadowOut(
        vec4<f32>(2.0, 2.0, 2.0, 1.0),
        vec2<f32>(0.0),
        vec2<f32>(0.0),
        vec2<f32>(0.0),
        0.0,
        1.0,
    );
}

@vertex
fn main(
    @location(0) v_pos_q2: vec2<i32>,
    @location(1) v_norm_packed: u32,
    @location(2) tile_merc: vec4<f32>,
    @location(3) line_style: vec4<f32>,
    @location(8) color: vec4<f32>,
    @location(10) v_meta: vec2<u32>,
    @location(11) line_units_per_px: f32,
    @location(13) line_width: f32,
    @location(15) layer_translate: vec2<f32>,
) -> LineShadowOut {
    let w3 = v_meta.y;
    let spatial = (w3 >> 31u) != 0u;
    let style_flags = u32(line_style.w + 0.5);
    let viewport_aligned = (style_flags & 2u) != 0u;
    if !spatial || viewport_aligned || color.a < 0.999 {
        return clipped_out();
    }
    let position = vec2<f32>(v_pos_q2) * 0.25 + vec2<f32>(2048.0);
    let normal = unpack2x16float(v_norm_packed);
    let pos_2d = position + layer_translate;
    let path_dist = f32(bitcast<i32>(v_meta.x << 8u) >> 8u) * 0.125;
    let negative_side = ((w3 >> 30u) & 1u) != 0u;
    let per_feature = ((w3 >> 29u) & 1u) != 0u;
    let feature_width = f32((w3 >> 18u) & 0x7ffu) / 16.0;
    let feature_offset = f32(i32((w3 >> 8u) & 0x3ffu) - 512) / 8.0;
    let base_line_width = select(line_width, feature_width, per_feature);
    let line_offset = select(line_style.x, feature_offset, per_feature);
    let gapwidth = line_style.y * 0.5;
    let halfwidth = base_line_width * 0.5;
    let inset = gapwidth;
    let outset = gapwidth + halfwidth * select(1.0, 2.0, gapwidth > 0.0);
    let side = select(1.0, -1.0, negative_side);
    let extent = length(normal);
    let miter = max(extent, 1.0);
    let offset_miter = min(miter, 4.0);
    let moved = outset * miter + side * line_offset * offset_miter;
    let local_xy = pos_2d + normal * (moved * line_units_per_px / max(extent, 1e-6));
    let elev_u16 = (w3 & 0xffu) | (((v_meta.x >> 24u) & 0xffu) << 8u);
    let elev_m = decode_spatial_elevation(elev_u16);
    let d_merc = (tile_merc.xy - caster.shadow_origin_merc.xy) + local_xy * tile_merc.zw;
    let world_pos_m = vec3<f32>(d_merc * caster.shadow_origin_merc.z, elev_m);
    var clip = caster.cascade_vp * vec4<f32>(world_pos_m, 1.0);
    clip.z = max(clip.z, 0.0);
    let floor_width = select(dash_period.extra.x, base_line_width, dash_period.extra.x < 0.0);
    let dash = vec2<f32>(path_dist / max(line_units_per_px * floor_width, 1e-6), floor_width);
    return LineShadowOut(
        clip,
        normal / max(extent, 1.0),
        vec2<f32>(outset, inset),
        dash,
        side * min(extent, 1.0),
        floor_width,
    );
}

@fragment
fn depth_fragment(in: LineShadowOut) {
    let nominal_distance = length(in.v_normal) * in.v_width2.x;
    if nominal_distance < in.v_width2.y || nominal_distance > in.v_width2.x {
        discard;
    }
    let is_pattern = dash_period.params.y > 1.5;
    let to_period = dash_period.params.x;
    let from_period = dash_period.fade.x;
    if !is_pattern && (to_period > 0.0 || from_period > 0.0) {
        let dash_scale = max(dash_period.params.w, 1e-6);
        let round_dash = dash_period.params.z > 0.5;
        let dual_rows = dash_period.extra.y > 0.5;
        let local_v = select(0.5, (7.5 - 7.0 * clamp(in.across, -1.0, 1.0)) / 15.0, round_dash);
        let to_v = select(local_v, local_v * 0.5 + 0.5, dual_rows);
        let from_v = select(local_v, local_v * 0.5, dual_rows);
        let active_period = select(
            max(from_period * dash_period.fade.y, 1e-6),
            max(to_period * dash_period.fade.z, 1e-6),
            to_period > 0.0,
        );
        let sample_v = select(from_v, to_v, to_period > 0.0);
        let dist_sample = textureSample(
            dash_texture,
            dash_sampler,
            vec2<f32>(in.dash.x / (active_period * dash_scale), sample_v),
        ).r;
        let dash_alpha = clamp(
            0.5 + (dist_sample * 255.0 - 128.0) / 254.0 * active_period * dash_scale * in.dash.y,
            0.0,
            1.0,
        );
        if dash_alpha < 0.5 {
            discard;
        }
    }
}
