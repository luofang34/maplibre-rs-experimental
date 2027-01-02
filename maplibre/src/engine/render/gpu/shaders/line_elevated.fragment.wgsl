// @include shadow.wgsl.part

struct DashUniforms {
    params: vec4<f32>,
    fade: vec4<f32>,
    extra: vec4<f32>,
};

@group(1) @binding(0) var dash_texture: texture_2d<f32>;
@group(1) @binding(1) var dash_sampler: sampler;
@group(1) @binding(2) var<uniform> dash_period: DashUniforms;
@group(1) @binding(3) var ramp_texture: texture_2d<f32>;
@group(1) @binding(4) var ramp_sampler: sampler;

struct FragmentInput {
    @location(0) v_color: vec4<f32>,
    @location(1) v_normal: vec2<f32>,
    @location(2) v_width2: vec2<f32>,
    @location(3) v_gamma_scale: f32,
    @location(4) horizon_distance: f32,
    @location(5) tile_x: f32,
    @location(6) @interpolate(flat) clip_antimeridian: u32,
    @location(7) dash: vec2<f32>,
    @location(8) progress: f32,
    @location(9) across: f32,
    @location(10) blur: f32,
    @location(11) @interpolate(flat) floor_width: f32,
    @location(12) tile_bounds: vec4<f32>,
    @location(13) @interpolate(flat) shadow_tile_merc: vec4<f32>,
};

struct Output {
    @location(0) out_color: vec4<f32>,
};

fn eval_dash_alpha(in: FragmentInput, is_pattern: bool, is_gradient: bool) -> f32 {
    let to_period = dash_period.params.x;
    let from_period = dash_period.fade.x;
    if is_pattern || (to_period <= 0.0 && from_period <= 0.0) {
        return 1.0;
    }
    let dash_scale = max(dash_period.params.w, 1e-6);
    let round_dash = dash_period.params.z > 0.5;
    let dual_rows = dash_period.extra.y > 0.5;
    let local_v = select(0.5, (7.5 - 7.0 * clamp(in.across, -1.0, 1.0)) / 15.0, round_dash);
    let from_v = select(local_v, local_v * 0.5, dual_rows);
    let to_v = select(local_v, local_v * 0.5 + 0.5, dual_rows);
    let from_scaled = max(from_period * dash_period.fade.y, 1e-6);
    let to_scaled = max(to_period * dash_period.fade.z, 1e-6);
    let mix_t = clamp(dash_period.fade.w, 0.0, 1.0);
    var distance_sample = 1.0;
    var active_period_scaled = to_scaled;
    if mix_t >= 1.0 {
        if to_period > 0.0 {
            distance_sample = textureSample(
                dash_texture,
                dash_sampler,
                vec2<f32>(in.dash.x / (to_scaled * dash_scale), to_v),
            ).r;
        }
    } else if mix_t <= 0.0 {
        if from_period > 0.0 {
            distance_sample = textureSample(
                dash_texture,
                dash_sampler,
                vec2<f32>(in.dash.x / (from_scaled * dash_scale), from_v),
            ).r;
        }
        active_period_scaled = from_scaled;
    } else {
        var dist_a = 1.0;
        if from_period > 0.0 {
            dist_a = textureSample(
                dash_texture,
                dash_sampler,
                vec2<f32>(in.dash.x / (from_scaled * dash_scale), from_v),
            ).r;
        }
        var dist_b = 1.0;
        if to_period > 0.0 {
            dist_b = textureSample(
                dash_texture,
                dash_sampler,
                vec2<f32>(in.dash.x / (to_scaled * dash_scale), to_v),
            ).r;
        }
        distance_sample = mix(dist_a, dist_b, mix_t);
        active_period_scaled = select(
            max(from_scaled, to_scaled),
            min(from_scaled, to_scaled),
            from_period > 0.0 && to_period > 0.0,
        );
    }
    let edge = 1.0 / max(active_period_scaled * in.floor_width, 1e-6);
    let gradient_alpha = smoothstep(0.5 - edge, 0.5 + edge, distance_sample);
    return select(
        clamp(
            0.5 + (distance_sample * 255.0 - 128.0) / 254.0 * active_period_scaled * dash_scale * in.dash.y,
            0.0,
            1.0,
        ),
        gradient_alpha,
        is_gradient,
    );
}

fn eval_stroke_coverage(in: FragmentInput) -> vec3<f32> {
    let nominal_distance = length(in.v_normal) * in.v_width2.x;
    let gamma_scale = select(
        clamp(length(vec2<f32>(dpdx(nominal_distance), dpdy(nominal_distance))), 0.25, 64.0),
        in.v_gamma_scale,
        in.v_gamma_scale > 0.0,
    );
    let blur2 = (in.blur + 1.0) * gamma_scale;
    let denom = max(blur2, 1e-6);
    let alpha = clamp(min(nominal_distance - (in.v_width2.y - blur2), in.v_width2.x - nominal_distance) / denom, 0.0, 1.0);
    let in_horizon = in.horizon_distance >= 0.0;
    let in_antimeridian = in.clip_antimeridian == 0u || (in.tile_x >= 0.0 && in.tile_x < 4096.0);
    let visible = select(0.0, 1.0, in_horizon && in_antimeridian);
    return vec3<f32>(alpha, visible, nominal_distance);
}

@fragment
fn main(in: FragmentInput) -> Output {
    let stroke = eval_stroke_coverage(in);
    let is_pattern = dash_period.params.y > 1.5;
    let is_gradient = dash_period.params.y > 0.5 && !is_pattern;
    let dash_alpha = eval_dash_alpha(in, is_pattern, is_gradient);
    var out_rgb = in.v_color.rgb;
    var coverage = in.v_color.a * stroke.x * dash_alpha;
    if is_pattern {
        let along = fract(in.dash.x / dash_period.params.z * dash_period.params.w / (dash_period.params.y - 2.0));
        let dimensions = vec2<f32>(textureDimensions(ramp_texture));
        let uv = (vec2<f32>(along, 0.5 - 0.5 * in.across) * (dimensions + vec2<f32>(2.0)) - vec2<f32>(1.0)) / dimensions;
        let texel = textureSample(ramp_texture, ramp_sampler, uv);
        out_rgb = texel.rgb / max(texel.a, 1e-4);
        coverage = texel.a * in.v_color.a * stroke.x;
    } else if is_gradient {
        let stepped = dash_period.params.y > 1.2 && dash_period.params.y < 1.3;
        let clamped_progress = clamp(in.progress, 0.0, 1.0);
        let ramp_position = select(
            clamped_progress,
            log2(clamped_progress * 1048576.0 + 1.0) / 20.0,
            stepped,
        );
        let ramp_width = f32(textureDimensions(ramp_texture).x);
        let ramp_u = (ramp_position * (ramp_width - 1.0) + 0.5) / ramp_width;
        let ramp = textureSample(ramp_texture, ramp_sampler, vec2<f32>(ramp_u, 0.5));
        out_rgb = ramp.rgb / max(ramp.a, 1e-4);
        coverage *= ramp.a;
    }
    // Sampling the shadow takes derivatives, which WGSL allows only where all pixels take the same
    // branch. So the branch depends on the uniform alone, and the line's own flag on the result.
    if shadow.cascade_splits.w > 0.001 {
        let world_pos_m = shadow_world_pos_m(in.shadow_tile_merc, in.tile_bounds.xy, in.tile_bounds.z);
        let vis = sample_shadow_visibility(world_pos_m, vec3<f32>(0.0, 0.0, 1.0), 0.0);
        out_rgb *= select(1.0, apply_shadow_factor(vis), in.tile_bounds.w > 0.5);
    }
    let final_alpha = select(0.0, coverage, stroke.y > 0.5 && (is_gradient || coverage >= 0.01));
    return Output(vec4<f32>(out_rgb, final_alpha));
}

@fragment
fn main_depth(in: FragmentInput) -> Output {
    let stroke = eval_stroke_coverage(in);
    let is_pattern = dash_period.params.y > 1.5;
    let is_gradient = dash_period.params.y > 0.5 && !is_pattern;
    let dash_alpha = eval_dash_alpha(in, is_pattern, is_gradient);
    if stroke.y < 0.5 || in.v_color.a < 0.999 || stroke.x * dash_alpha < 0.5 {
        discard;
    }
    return Output(vec4<f32>(0.0));
}
