#![allow(clippy::expect_used, clippy::panic)]
use naga::valid::{Capabilities, ValidationFlags, Validator};

use super::{check_derivatives, NonUniformDerivative};

const DECLARATIONS: &str = "
struct Pixel {
    @builtin(position) position: vec4f,
    @builtin(front_facing) front: bool,
    @location(0) @interpolate(flat) flag: f32,
    @location(1) uv: vec2f,
}
@group(0) @binding(0) var<uniform> strength: f32;
@group(0) @binding(1) var<storage, read> table: array<f32, 4>;
@group(0) @binding(2) var<storage, read_write> counters: array<f32, 4>;
@group(0) @binding(3) var image: texture_2d<f32>;
@group(0) @binding(4) var image_sampler: sampler;
@group(0) @binding(5) var depth: texture_depth_2d;
@group(0) @binding(6) var depth_sampler: sampler_comparison;
var<private> shared_side: f32;

fn slope(x: f32) -> f32 { return dpdx(x); }
fn slope_if(flag: f32, x: f32) -> f32 {
    if flag > 0.5 { return dpdx(x); }
    return 0.0;
}
fn side(flag: f32) -> f32 {
    if flag > 0.5 { return 1.0; }
    return 0.0;
}
fn half(flag: f32) -> f32 { return flag * 0.5; }
fn store(place: ptr<function, f32>, value: f32) { *place = value; }
fn drop_some(flag: f32) { if flag > 0.5 { discard; } }
";

/// Shaders that must not build: what some pixels skip, and the code of the entry point.
const REFUSED: &[(&str, &str)] = &[
    (
        "a function, by a flag from the vertex shader",
        "if in.flag > 0.5 && strength > 0.0 { sum = slope(in.uv.x); }",
    ),
    ("a side", "if in.front { sum = slope(in.uv.x); }"),
    (
        "a position",
        "if in.position.x > 9.0 { sum = slope(in.uv.x); }",
    ),
    (
        "writable storage",
        "if counters[0] > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a private variable",
        "if shared_side > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a table, by a pixel's index",
        "if table[u32(in.flag)] > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a texel",
        "if textureSample(image, image_sampler, in.uv).r > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "the code after a return",
        "if in.flag > 0.5 { return vec4f(1.0); } sum = slope(in.uv.x);",
    ),
    (
        "the code after a return from a uniform branch",
        "if strength > 0.5 { if in.flag > 0.5 { return vec4f(1.0); } } sum = slope(in.uv.x);",
    ),
    (
        "the rounds of a loop",
        "for (var i = 0; f32(i) < in.flag; i++) { sum += slope(in.uv.x); }",
    ),
    (
        "the start of the next round",
        "loop { _ = slope(in.uv.x); if in.flag > 0.5 { break; } }",
    ),
    (
        "the code after a loop, by a return in it",
        "loop { if in.flag > 0.5 { return vec4f(1.0); } if strength > 0.5 { break; } }
         sum = slope(in.uv.x);",
    ),
    (
        "the next round, by the condition at its end",
        "loop { sum += slope(in.uv.x); continuing { break if in.flag > 0.5; } }",
    ),
    (
        "the rest of a round",
        "for (var i = 0; i < 4; i++) { if in.flag > f32(i) { continue; } sum += slope(in.uv.x); }",
    ),
    (
        "a later round, by a variable",
        "var last = 0.0;
         for (var i = 0; i < 4; i++) { if last > 0.5 { sum += slope(in.uv.x); } last = in.flag; }",
    ),
    (
        "a case",
        "switch u32(in.flag) { case 1: { sum = slope(in.uv.x); } default: {} }",
    ),
    (
        "the rest of a case",
        "switch u32(strength) {
             case 1: { if in.flag > 0.5 { break; } sum = slope(in.uv.x); } default: {}
         }",
    ),
    (
        "the right side of a logical operator",
        "let steep = in.flag > 0.5 && slope(in.uv.x) > 0.0; if steep { sum = 1.0; }",
    ),
    (
        "a branch by a value chosen by a side",
        "if select(0.0, 1.0, in.front) > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch by a vector that has a flag in it",
        "let pair = vec2f(in.flag, 1.0); if pair.x > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch by the larger of a uniform and a flag",
        "if max(strength, in.flag) > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch by a variable that some pixels set",
        "var chosen = 0.0; if in.front { chosen = 1.0; } if chosen > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch by an array that pixels change in different places",
        "var row: array<f32, 4>; row[u32(in.flag)] = 1.0; if row[0] > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch by a variable, read through an older pointer",
        "var pair = vec2f(strength); let first = &pair; pair = in.uv;
         if (*first).x > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch by a variable that a function sets",
        "var chosen = 0.0; store(&chosen, in.flag); if chosen > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch in a function, by its argument",
        "sum = slope_if(in.flag, in.uv.x);",
    ),
    (
        "a branch by a returned value",
        "if half(in.flag) > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a branch by which return some pixels take",
        "if side(in.flag) > 0.5 { sum = slope(in.uv.x); }",
    ),
];

/// Shaders that must build.
const ACCEPTED: &[(&str, &str)] = &[
    (
        "a branch by uniforms, constants and read-only storage",
        "if strength > 0.5 || table[2] > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a derivative before the branch",
        "let steep = slope(in.uv.x); if in.flag > 0.5 { sum = steep; }",
    ),
    (
        "a flag that applies to the result",
        "if strength > 0.5 { sum = select(1.0, slope(in.uv.x), in.flag > 0.5); }",
    ),
    (
        "a branch that all pixels leave the same way",
        "if in.flag > 0.5 { sum = 1.0; } else { sum = 2.0; } sum += slope(in.uv.x);",
    ),
    (
        "a derivative after a switch",
        "switch u32(in.flag) { case 1: { sum = 1.0; } default: {} } sum += slope(in.uv.x);",
    ),
    (
        "a derivative after a switch with a break at the end of each case",
        "switch u32(in.flag) { case 1: { sum = 1.0; break; } default: { break; } }
         sum += slope(in.uv.x);",
    ),
    (
        "a loop with the same rounds for all pixels",
        "for (var i = 0; i < 4; i++) { if f32(i) > strength { break; } sum += slope(in.uv.x); }",
    ),
    (
        "a derivative after a loop that pixels leave at different times",
        "loop { if in.flag > sum { break; } sum += 1.0; } sum += slope(in.uv.x);",
    ),
    (
        "a branch in a function, by a uniform argument",
        "sum = slope_if(strength, in.uv.x) + side(in.flag) + slope(in.uv.y);",
    ),
    (
        "a branch by what a function returns for a uniform argument",
        "if side(strength) > 0.5 { sum = slope(in.uv.x); }",
    ),
    (
        "a variable that differs only after the branch",
        "var level = strength; if level > 0.5 { sum = slope(in.uv.x); } level = in.flag;
         sum += level;",
    ),
    (
        "a derivative after some pixels are discarded",
        "drop_some(in.flag); if in.front { discard; } sum = slope(in.uv.x);",
    ),
    (
        "samples with a given level",
        "if in.flag > 0.5 {
             sum = textureSampleLevel(image, image_sampler, in.uv, 0.0).r
                 + textureSampleGrad(image, image_sampler, in.uv, in.uv, in.uv).r
                 + textureSampleCompareLevel(depth, depth_sampler, in.uv, 0.5)
                 + textureLoad(image, vec2i(in.uv), 0).r;
         }",
    ),
    (
        "a branch by the size of a texture",
        "if textureDimensions(image).x > 4u { sum = slope(in.uv.x); }",
    ),
];

fn shader(code: &str) -> String {
    format!(
        "{DECLARATIONS}
         @fragment fn main(in: Pixel) -> @location(0) vec4f {{
             var sum = 0.0;
             {code}
             return vec4f(sum);
         }}"
    )
}

fn check(source: &str) -> Result<(), NonUniformDerivative> {
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .expect("naga accepts the shader");
    check_derivatives(&module, source)
}

#[test]
fn refuses_derivatives_that_some_pixels_skip() {
    for (skipped, code) in REFUSED {
        let error = check(&shader(code)).expect_err(skipped);
        assert_eq!(error.operation, "dpdx(x); }", "{skipped}");
    }
}

#[test]
fn accepts_derivatives_that_all_pixels_reach() {
    for (reason, code) in ACCEPTED {
        if let Err(error) = check(&shader(code)) {
            panic!("{reason}: {error}");
        }
    }
}

#[test]
fn quotes_every_operation_and_names_the_calls_that_lead_to_it() {
    for (operation, arguments) in [
        ("dpdx", "in.uv"),
        ("dpdxCoarse", "in.uv"),
        ("dpdxFine", "in.uv"),
        ("dpdy", "in.uv"),
        ("dpdyCoarse", "in.uv"),
        ("dpdyFine", "in.uv"),
        ("fwidth", "in.uv"),
        ("fwidthCoarse", "in.uv"),
        ("fwidthFine", "in.uv"),
        ("textureSample", "image, image_sampler, in.uv"),
        ("textureSampleBias", "image, image_sampler, in.uv, 1.0"),
        ("textureSampleCompare", "depth, depth_sampler, in.uv, 0.5"),
    ] {
        let code = format!("if in.front {{\n _ = {operation}({arguments}); \n}}");
        let error = check(&shader(&code)).expect_err(operation);
        assert_eq!(error.operation, format!("{operation}({arguments});"));
        assert_eq!(error.function, "main");
    }
    let error = check(&shader("sum = slope_if(in.flag, in.uv.x);")).expect_err("a nested call");
    assert_eq!(error.function, "main -> slope_if");
    let long = format!(
        "if in.front {{ _ = dpdx(in.uv{}); }}",
        " + in.uv".repeat(20)
    );
    let error = check(&shader(&long)).expect_err("a long line");
    assert_eq!(error.operation.len(), 80);
}

#[test]
fn checks_functions_that_no_entry_point_calls() {
    for condition in ["dpdx(x) > 0.5", "*flag > 0.5"] {
        let unused = format!(
            "fn unused(x: f32, flag: ptr<function, f32>) -> f32 {{
                 if {condition} {{ return dpdy(x); }}
                 return 0.0;
             }}"
        );
        let error = check(&unused).expect_err(condition);
        assert_eq!(
            (error.operation.as_str(), error.function.as_str()),
            ("dpdy(x); }", "unused")
        );
    }
}

#[test]
fn a_break_of_some_pixels_counts_after_a_switch_that_can_be_left_in_another_way() {
    let check_after = |other_case: &str| {
        check(&shader(&format!(
            "for (var i = 0; i < 4; i++) {{
                 switch u32(strength) {{
                     case 1: {{ if in.flag > 0.5 {{ break; }} }}
                     default: {{ {other_case} }}
                 }}
                 sum += slope(in.uv.x);
             }}"
        )))
    };
    for other_case in [
        "return vec4f(1.0);",
        "{ continue; }",
        "if strength > 2.0 { continue; }",
        "if strength > 2.0 { sum = 1.0; } else { continue; }",
        "switch i { default: { continue; } }",
        "loop { return vec4f(1.0); }",
    ] {
        check_after(other_case).expect_err(other_case);
    }
    for other_case in ["break;", "for (var j = 0; j < 4; j++) { continue; }"] {
        check_after(other_case).expect(other_case);
    }
}

#[test]
fn a_diagnostic_filter_applies_to_the_function_that_takes_the_derivative() {
    const OFF: &str = "diagnostic(off, derivative_uniformity)";
    const WARNING: &str = "diagnostic(warning, derivative_uniformity)";
    const ERROR: &str = "diagnostic(error, derivative_uniformity)";
    const OTHER: &str = "diagnostic(off, other.rule)";
    let passes = |module: &[&str], slope: &str, main: &str| {
        let directives: String = module.iter().map(|filter| format!("{filter};")).collect();
        let shader = shader("if in.front { sum = slope(in.uv.x); }")
            .replace("fn slope(", &format!("{slope} fn slope("))
            .replace("@fragment", &format!("{main} @fragment"));
        check(&(directives + &shader)).is_ok()
    };
    assert!(passes(&[OFF], "", ""));
    assert!(passes(&[WARNING], "", ""));
    assert!(passes(&[OFF, OTHER], "", ""));
    assert!(passes(&[], &format!("@{OFF}"), ""));
    assert!(!passes(&[OTHER], "", ""));
    assert!(!passes(&[], "", &format!("@{OFF}")));
    assert!(!passes(&[OFF], &format!("@{ERROR}"), ""));
}
