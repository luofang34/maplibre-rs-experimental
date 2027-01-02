//! Shorter spellings for minified WGSL: type aliases and names local to a function.

use std::collections::{HashMap, HashSet};

/// Writes vector and matrix types as their predeclared aliases, as in `vec4f` for `vec4<f32>`.
pub(super) fn shorten_types(source: &str) -> String {
    let mut out = source.to_owned();
    for columns in 2..=4 {
        for (scalar, suffix) in [("f32", "f"), ("i32", "i"), ("u32", "u")] {
            let (long, short) = (
                format!("vec{columns}<{scalar}>"),
                format!("vec{columns}{suffix}"),
            );
            out = out.replace(&long, &short);
        }
        for rows in 2..=4 {
            let (long, short) = (
                format!("mat{columns}x{rows}<f32>"),
                format!("mat{columns}x{rows}f"),
            );
            out = out.replace(&long, &short);
        }
    }
    out
}

/// Renames the parameters and local variables of every function to one or two characters.
/// Names other source files or the pipeline may refer to keep their spelling.
///
/// Scopes are not tracked: where a function also uses the module-level name that a local one
/// hides, both are renamed. Validation rejects such a shader.
pub(super) fn shorten_locals(minified: &str) -> String {
    let tokens = tokens(minified);
    let mut out = String::with_capacity(minified.len());
    let mut rest = tokens.as_slice();
    while let Some(start) = rest.iter().position(|token| *token == "fn") {
        let (before, from_function) = rest.split_at(start);
        let (function, after) = from_function.split_at(function_len(from_function));
        out.extend(before.iter().copied());
        write_function(function, &mut out);
        rest = after;
    }
    out.extend(rest.iter().copied());
    out
}

const fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii()
}

/// Splits minified WGSL into words, numbers, spaces and single symbols.
fn tokens(source: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let in_number = |c| first.is_ascii_digit() && c == '.';
        let len = if is_word(first) {
            rest.find(|c| !is_word(c) && !in_number(c))
                .unwrap_or(rest.len())
        } else {
            first.len_utf8()
        };
        let (token, tail) = rest.split_at(len);
        tokens.push(token);
        rest = tail;
    }
    tokens
}

/// The number of tokens up to the brace that closes the function's body.
fn function_len(tokens: &[&str]) -> usize {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match *token {
            "{" => depth += 1,
            "}" if depth <= 1 => return index + 1,
            "}" => depth -= 1,
            _ => {}
        }
    }
    tokens.len()
}

/// A short name for each parameter and variable of the function that has a longer one.
fn short_names<'a>(words: &[&'a str]) -> HashMap<&'a str, String> {
    let used: HashSet<&str> = words.iter().copied().collect();
    let letters = || ('a'..='z').chain('A'..='Z');
    let numbered = (0..).flat_map(move |n| letters().map(move |letter| format!("{letter}{n}")));
    let mut free = letters()
        .map(String::from)
        .chain(numbered)
        .filter(|name| !used.contains(name.as_str()));
    let body = words.iter().position(|word| *word == "{");
    let mut names = HashMap::new();
    for (index, pair) in words.windows(2).enumerate() {
        let name = match *pair {
            [name, ":"] if body.is_some_and(|body| index < body) => name,
            ["let" | "var" | "const", name] if name.starts_with(is_word) => name,
            _ => continue,
        };
        if name.len() > 1 && !names.contains_key(name) {
            names.extend(free.next().map(|short| (name, short)));
        }
    }
    names
}

fn write_function(tokens: &[&str], out: &mut String) {
    let words: Vec<&str> = tokens.iter().copied().filter(|t| *t != " ").collect();
    let names = short_names(&words);
    let mut following = words.iter().copied().skip(1);
    let (mut previous, mut before_previous) = ("", "");
    let mut in_attribute = false;
    for token in tokens {
        if *token == " " {
            out.push(' ');
            continue;
        }
        let next = following.next();
        match *token {
            "(" if before_previous == "@" => in_attribute = true,
            ")" => in_attribute = false,
            _ => {}
        }
        // A field, an attribute's argument and a called function are not the local variable.
        let is_local = !in_attribute && !matches!(previous, "." | "@") && next != Some("(");
        match names.get(token).filter(|_| is_local) {
            Some(short) => out.push_str(short),
            None => out.push_str(token),
        }
        (before_previous, previous) = (previous, token);
    }
}
