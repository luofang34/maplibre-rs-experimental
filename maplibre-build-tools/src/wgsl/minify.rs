//! Token-level WGSL minifier stripping comments and redundant whitespace.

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

/// Minifies WGSL source code by stripping line and nested block comments and collapsing
/// whitespace while preserving all token boundaries and trailing newline safety.
pub fn minify_wgsl(source: &str) -> String {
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
            "fn main()->vec4<f32>{let x=1.0;return vec4<f32>(x,0.0,0.0,1.0);}\n"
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
}
