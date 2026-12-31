//! Panic-free XML tokenizer and document parser for SVG icons.

use super::{
    path::PathCmd,
    style::{apply_style_attrs, find_attr, parse_length, parse_view_box, shape_cmds},
};

/// Errors returned when parsing or rasterizing an SVG icon document.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SvgError {
    /// The XML syntax, root element, or an attribute value is malformed.
    #[error("invalid SVG: {0}")]
    InvalidSvg(String),
    /// A requested logical or physical size is invalid or outside `1..=1024`.
    #[error("invalid SVG size: {0}")]
    InvalidSize(String),
}

const MAX_DEPTH: usize = 64;
const MAX_SHAPES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Affine(pub(super) [f32; 6]);

impl Affine {
    pub(super) const fn identity() -> Self {
        Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }

    pub(super) fn mul(self, rhs: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = rhs.0;
        Self([
            a1 * a2 + c1 * b2,
            b1 * a2 + d1 * b2,
            a1 * c2 + c1 * d2,
            b1 * c2 + d1 * d2,
            a1 * e2 + c1 * f2 + e1,
            b1 * e2 + d1 * f2 + f1,
        ])
    }

    pub(super) fn apply(self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    pub(super) fn scale(self) -> f32 {
        let [a, b, c, d, _, _] = self.0;
        let sx = (a * a + b * b).sqrt();
        let sy = (c * c + d * d).sqrt();
        (sx * sy).sqrt().max(1e-4)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineJoin {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DrawStyle {
    pub(super) fill: Option<[f32; 4]>,
    pub(super) stroke: Option<[f32; 4]>,
    pub(super) stroke_width: f32,
    pub(super) opacity: f32,
    pub(super) fill_opacity: f32,
    pub(super) stroke_opacity: f32,
    pub(super) fill_rule: FillRule,
    pub(super) line_cap: LineCap,
    pub(super) line_join: LineJoin,
    pub(super) transform: Affine,
}

impl Default for DrawStyle {
    fn default() -> Self {
        Self {
            fill: Some([0.0, 0.0, 0.0, 1.0]),
            stroke: None,
            stroke_width: 1.0,
            opacity: 1.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            transform: Affine::identity(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct SvgShape {
    pub(super) cmds: Vec<PathCmd>,
    pub(super) style: DrawStyle,
}

#[derive(Clone, Debug)]
pub(super) struct SvgDoc {
    pub(super) view_box: [f32; 4],
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) shapes: Vec<SvgShape>,
}

pub(super) fn svg_err(msg: impl Into<String>) -> SvgError {
    SvgError::InvalidSvg(msg.into())
}

struct ParserState {
    stack: Vec<(String, DrawStyle)>,
    skip_depth: usize,
    root_vb: Option<[f32; 4]>,
    root_size: (Option<f32>, Option<f32>),
    shapes: Vec<SvgShape>,
    saw_svg: bool,
}

impl ParserState {
    fn new() -> Self {
        Self {
            stack: Vec::new(),
            skip_depth: 0,
            root_vb: None,
            root_size: (None, None),
            shapes: Vec::new(),
            saw_svg: false,
        }
    }

    fn handle_close(&mut self, tag: &str) -> Result<(), SvgError> {
        if self.skip_depth > 0 {
            self.skip_depth -= 1;
            return Ok(());
        }
        match self.stack.pop() {
            Some((open, _)) if open == tag => Ok(()),
            Some(_) => Err(svg_err(format!("mismatched closing tag </{tag}>"))),
            None => Err(svg_err(format!("unexpected closing tag </{tag}>"))),
        }
    }

    fn handle_open(
        &mut self,
        tag: &str,
        attrs: &[(&str, String)],
        self_close: bool,
    ) -> Result<(), SvgError> {
        if self.skip_depth > 0 || matches!(tag, "defs" | "title" | "desc" | "metadata" | "style") {
            if !self_close {
                self.skip_depth = self.skip_depth.saturating_add(1);
            }
            return Ok(());
        }
        if !self.saw_svg {
            if tag != "svg" {
                return Err(svg_err("root element must be <svg>"));
            }
            self.saw_svg = true;
            self.root_vb = find_attr(attrs, "viewBox")
                .map(parse_view_box)
                .transpose()?;
            self.root_size = (
                find_attr(attrs, "width").and_then(|s| parse_length(s).ok()),
                find_attr(attrs, "height").and_then(|s| parse_length(s).ok()),
            );
        }
        let parent = self
            .stack
            .last()
            .map_or_else(DrawStyle::default, |(_, style)| *style);
        let style = apply_style_attrs(parent, attrs)?;
        if let Some(cmds) = shape_cmds(tag, attrs)? {
            if self.shapes.len() >= MAX_SHAPES {
                return Err(svg_err("too many SVG shapes"));
            }
            self.shapes.push(SvgShape { cmds, style });
        }
        if !self_close {
            if self.stack.len() >= MAX_DEPTH {
                return Err(svg_err("SVG nesting depth exceeded"));
            }
            self.stack.push((tag.to_owned(), style));
        }
        Ok(())
    }
}

pub(super) fn parse_svg(xml: &str) -> Result<SvgDoc, SvgError> {
    let mut rest = xml.trim();
    let mut state = ParserState::new();
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else { break };
        rest = rest.get(lt + 1..).unwrap_or("");
        if let Some(after) = skip_markup_node(rest)? {
            rest = after;
        } else if let Some(after_slash) = rest.strip_prefix('/') {
            let (tag, after) = split_tag_close(after_slash)?;
            state.handle_close(tag)?;
            rest = after;
        } else {
            let parsed = parse_open_tag(rest)?;
            state.handle_open(parsed.tag, &parsed.attrs, parsed.self_close)?;
            rest = parsed.rest;
        }
    }
    if !state.saw_svg || !state.stack.is_empty() || state.skip_depth != 0 {
        return Err(svg_err("incomplete or empty SVG document"));
    }
    let (view_box, width, height) = resolve_dimensions(state.root_vb, state.root_size)?;
    Ok(SvgDoc {
        view_box,
        width,
        height,
        shapes: state.shapes,
    })
}

fn skip_markup_node(rest: &str) -> Result<Option<&str>, SvgError> {
    let (end_pat, label) = if rest.starts_with("!--") {
        ("-->", "unclosed comment")
    } else if rest.starts_with("<?") {
        ("?>", "unclosed processing instruction")
    } else if rest.starts_with("![CDATA[") {
        ("]]>", "unclosed CDATA")
    } else if rest.starts_with('!') {
        (">", "unclosed declaration")
    } else {
        return Ok(None);
    };
    let end = rest.find(end_pat).ok_or_else(|| svg_err(label))?;
    Ok(Some(rest.get(end + end_pat.len()..).unwrap_or("")))
}

fn resolve_dimensions(
    vb: Option<[f32; 4]>,
    (w_attr, h_attr): (Option<f32>, Option<f32>),
) -> Result<([f32; 4], f32, f32), SvgError> {
    let valid_vb = vb.filter(|[_, _, w, h]| w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0);
    let w = w_attr
        .filter(|v| *v > 0.0)
        .or_else(|| valid_vb.map(|[_, _, w, _]| w));
    let h = h_attr
        .filter(|v| *v > 0.0)
        .or_else(|| valid_vb.map(|[_, _, _, h]| h));
    let (Some(width), Some(height)) = (w, h) else {
        return Err(svg_err("SVG requires positive viewBox or width/height"));
    };
    Ok((valid_vb.unwrap_or([0.0, 0.0, width, height]), width, height))
}

fn split_tag_close(s: &str) -> Result<(&str, &str), SvgError> {
    let end = s.find('>').ok_or_else(|| svg_err("unclosed closing tag"))?;
    let name = s.get(..end).unwrap_or("").trim();
    if name.is_empty() {
        return Err(svg_err("empty closing tag"));
    }
    Ok((name, s.get(end + 1..).unwrap_or("")))
}

struct OpenTag<'a> {
    tag: &'a str,
    attrs: Vec<(&'a str, String)>,
    self_close: bool,
    rest: &'a str,
}

fn parse_open_tag(s: &str) -> Result<OpenTag<'_>, SvgError> {
    let bytes = s.as_bytes();
    let mut idx = 0;
    while let Some(&b) = bytes.get(idx) {
        if b.is_ascii_whitespace() || b == b'/' || b == b'>' {
            break;
        }
        idx += 1;
    }
    let tag = s.get(..idx).unwrap_or("");
    if tag.is_empty() {
        return Err(svg_err("empty element name"));
    }
    let mut rest = s.get(idx..).unwrap_or("");
    let mut attrs = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("/>") {
            return Ok(OpenTag {
                tag,
                attrs,
                self_close: true,
                rest: after,
            });
        }
        if let Some(after) = rest.strip_prefix('>') {
            return Ok(OpenTag {
                tag,
                attrs,
                self_close: false,
                rest: after,
            });
        }
        if rest.is_empty() {
            return Err(svg_err(format!("unclosed tag <{tag}>")));
        }
        let eq = rest
            .find('=')
            .ok_or_else(|| svg_err("attribute missing '='"))?;
        let name = rest.get(..eq).unwrap_or("").trim();
        let after_eq = rest.get(eq + 1..).unwrap_or("").trim_start();
        let Some(quote) = after_eq.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            return Err(svg_err("attribute value must be quoted"));
        };
        let body = after_eq.get(1..).unwrap_or("");
        let end = body
            .find(quote)
            .ok_or_else(|| svg_err("unclosed attribute quote"))?;
        attrs.push((name, decode_entities(body.get(..end).unwrap_or(""))));
        rest = body.get(end + 1..).unwrap_or("");
    }
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
