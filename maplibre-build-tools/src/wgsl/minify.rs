//! Token-level WGSL minifier stripping comments and redundant whitespace and shortening names.

mod names;

/// Returns whether `b` can appear in a WGSL identifier or numeric token.
/// Non-ASCII UTF-8 bytes are treated conservatively as identifier bytes so
/// Unicode identifiers keep surrounding spaces.
const fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii()
}

const fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0b' | b'\x0c')
}

/// Returns whether dropping whitespace between `prev` and `next` could merge tokens in WGSL.
const fn needs_space(prev: u8, next: u8) -> bool {
    if is_ident_byte(prev) && is_ident_byte(next) {
        return true;
    }
    if (prev == b'.' && is_ident_byte(next)) || (is_ident_byte(prev) && next == b'.') {
        return true;
    }
    matches!(
        (prev, next),
        (b'+', b'+')
            | (b'-', b'-' | b'>')
            | (b'<', b'<')
            | (b'>', b'>')
            | (b'/' | b'*', b'/')
            | (b'/', b'*')
            | (b'&', b'&')
            | (b'|', b'|')
            | (b':', b':')
            | (
                b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'=' | b'!' | b'&' | b'|' | b'^',
                b'=',
            )
    )
}

/// Minifies WGSL source code: strips comments and whitespace, spells types by their short
/// aliases and renames what is local to a function. Every other name keeps its spelling, so
/// sources minified apart still fit together.
pub fn minify_wgsl(source: &str) -> String {
    names::shorten_locals(&strip(&names::shorten_types(source)))
}

/// Strips line and nested block comments and collapses whitespace while preserving all token
/// boundaries and trailing newline safety.
fn strip(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut last = 0u8;
    let mut i = 0usize;
    let mut pending_space = false;

    while let Some(&b) = bytes.get(i) {
        let next = bytes.get(i + 1).copied();

        if b == b'/' && next == Some(b'/') {
            i += 2;
            while let Some(&c) = bytes.get(i) {
                if c == b'\n' {
                    break;
                }
                i += 1;
            }
            pending_space = true;
            continue;
        }

        if b == b'/' && next == Some(b'*') {
            i += 2;
            let mut depth = 1usize;
            while depth > 0 {
                let Some(&c) = bytes.get(i) else {
                    break;
                };
                let c_next = bytes.get(i + 1).copied();
                if c == b'/' && c_next == Some(b'*') {
                    depth += 1;
                    i += 2;
                } else if c == b'*' && c_next == Some(b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            pending_space = true;
            continue;
        }

        if is_space(b) {
            pending_space = true;
            i += 1;
            continue;
        }

        if pending_space {
            if !out.is_empty() && needs_space(last, b) {
                out.push(b' ');
            }
            pending_space = false;
        }
        out.push(b);
        last = b;
        i += 1;
    }

    if !out.is_empty() && last != b'\n' {
        out.push(b'\n');
    }

    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::minify_wgsl;

    #[test]
    fn strips_line_and_nested_block_comments() {
        let src = r#"
            // header comment
            /* outer /* inner */ still outer */
            fn main() -> vec4<f32> {
                let x = 1.0; // inline
                return vec4<f32>(x, /* a */ 0.0, 0.0, 1.0);
            }
        "#;
        assert_eq!(
            minify_wgsl(src),
            "fn main()->vec4f{let x=1.0;return vec4f(x,0.0,0.0,1.0);}\n"
        );
    }

    #[test]
    fn preserves_token_separators_and_trailing_newline() {
        assert_eq!(
            minify_wgsl("fn f(a: f32, b: f32) -> f32 { return a - -b; }"),
            "fn f(a:f32,b:f32)->f32{return a- -b;}\n"
        );
        assert_eq!(
            minify_wgsl("let s = a << 1u; let s2 = a < < 1u; let g = a >= b; let g2 = a > = b; let h = a / *p; let f = 1.0 + .5;"),
            "let s=a<<1u;let s2=a< <1u;let g=a>=b;let g2=a> =b;let h=a/ *p;let f=1.0+.5;\n"
        );
        assert_eq!(minify_wgsl("   // only comment\n"), "");
    }

    #[test]
    fn shortens_only_names_that_are_local_to_a_function() {
        let src = r#"
            struct Out { @builtin(position) position: vec4<f32>, color: vec3<f32> }
            const SCALE: f32 = 2.0;
            fn scaled(value: f32, other: i32) -> f32 { return value * SCALE; }
            @vertex fn main(@builtin(vertex_index) index: u32, @location(0) position: vec4<f32>) -> Out {
                var color = position.xyz;
                let scaled = scaled(color.x, 1);
                for (var step = 0; step < 2; step++) { color.y += scaled; }
                var out: Out;
                out.position = position;
                out.color = color;
                return out;
            }
        "#;
        assert_eq!(
            minify_wgsl(src),
            "struct Out{@builtin(position)position:vec4f,color:vec3f}const SCALE:f32=2.0;\
             fn scaled(a:f32,b:i32)->f32{return a*SCALE;}\
             @vertex fn main(@builtin(vertex_index)a:u32,@location(0)b:vec4f)->Out{\
             var c=b.xyz;let d=scaled(c.x,1);for(var e=0;e<2;e++){c.y+=d;}var f:Out;\
             f.position=b;f.color=c;return f;}\n"
        );
    }

    #[test]
    fn short_names_avoid_every_name_the_function_uses() {
        assert_eq!(
            minify_wgsl(
                "fn f(value: f32) -> f32 { let factor = a * b0; return value * factor * c.d; }"
            ),
            "fn f(b:f32)->f32{let e=a*b0;return b*e*c.d;}\n"
        );
    }
}
