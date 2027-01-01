//! SVG attribute, CSS color, transform, and primitive shape conversion helpers.

use super::{
    path::{parse_path_data, NumCursor, PathCmd},
    types::{svg_err, Affine, DrawStyle, FillRule, LineCap, LineJoin, SvgError},
};

const KAPPA: f32 = 0.552_284_8;

pub(super) fn find_attr<'a>(attrs: &'a [(&str, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.as_str())
}

pub(super) fn apply_style_attrs(
    mut style: DrawStyle,
    attrs: &[(&str, String)],
) -> Result<DrawStyle, SvgError> {
    for (name, val) in attrs {
        apply_one_attr(&mut style, name, val)?;
    }
    if let Some(inline) = find_attr(attrs, "style") {
        for decl in inline.split(';') {
            if let Some((k, v)) = decl.split_once(':') {
                apply_one_attr(&mut style, k.trim(), v.trim())?;
            }
        }
    }
    Ok(style)
}

fn apply_one_attr(style: &mut DrawStyle, name: &str, val: &str) -> Result<(), SvgError> {
    match name {
        "fill" => style.fill = parse_color(val)?,
        "stroke" => style.stroke = parse_color(val)?,
        "stroke-width" => style.stroke_width = parse_length(val)?.max(0.0),
        "opacity" => style.opacity *= parse_unit(val)?,
        "fill-opacity" => style.fill_opacity *= parse_unit(val)?,
        "stroke-opacity" => style.stroke_opacity *= parse_unit(val)?,
        "fill-rule" => {
            style.fill_rule = if val.trim() == "evenodd" {
                FillRule::EvenOdd
            } else {
                FillRule::NonZero
            };
        }
        "stroke-linecap" => {
            style.line_cap = match val.trim() {
                "round" => LineCap::Round,
                "square" => LineCap::Square,
                _ => LineCap::Butt,
            };
        }
        "stroke-linejoin" => {
            style.line_join = match val.trim() {
                "round" => LineJoin::Round,
                "bevel" => LineJoin::Bevel,
                _ => LineJoin::Miter,
            };
        }
        "transform" => style.transform = style.transform.mul(parse_transform(val)?),
        _ => {}
    }
    Ok(())
}

fn parse_unit(s: &str) -> Result<f32, SvgError> {
    let v = s
        .trim()
        .parse::<f32>()
        .map_err(|_| svg_err(format!("bad opacity '{s}'")))?;
    if !v.is_finite() {
        return Err(svg_err("non-finite opacity"));
    }
    Ok(v.clamp(0.0, 1.0))
}

pub(super) fn parse_length(s: &str) -> Result<f32, SvgError> {
    let t = s.trim();
    let (num, scale) = if let Some(n) = t.strip_suffix("px") {
        (n, 1.0)
    } else if let Some(n) = t.strip_suffix("pt") {
        (n, 96.0 / 72.0)
    } else if let Some(n) = t.strip_suffix("mm") {
        (n, 96.0 / 25.4)
    } else if let Some(n) = t.strip_suffix("cm") {
        (n, 96.0 / 2.54)
    } else if let Some(n) = t.strip_suffix("in") {
        (n, 96.0)
    } else {
        (t, 1.0)
    };
    let v = num
        .trim()
        .parse::<f32>()
        .map_err(|_| svg_err(format!("bad length '{s}'")))?;
    let scaled = v * scale;
    scaled
        .is_finite()
        .then_some(scaled)
        .ok_or_else(|| svg_err("non-finite length"))
}

fn parse_color(s: &str) -> Result<Option<[f32; 4]>, SvgError> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    if t.eq_ignore_ascii_case("currentColor") {
        return Ok(Some([0.0, 0.0, 0.0, 1.0]));
    }
    let c = csscolorparser::parse(t).map_err(|_| svg_err(format!("bad color '{t}'")))?;
    let out = [
        c.r.clamp(0.0, 1.0),
        c.g.clamp(0.0, 1.0),
        c.b.clamp(0.0, 1.0),
        c.a.clamp(0.0, 1.0),
    ];
    out.iter()
        .all(|v| v.is_finite())
        .then_some(Some(out))
        .ok_or_else(|| svg_err("non-finite color"))
}

pub(super) fn parse_view_box(s: &str) -> Result<[f32; 4], SvgError> {
    let mut cur = NumCursor::new(s);
    let (Some(x), Some(y), Some(w), Some(h)) = (cur.num(), cur.num(), cur.num(), cur.num()) else {
        return Err(svg_err("viewBox requires 4 numbers"));
    };
    if w <= 0.0 || h <= 0.0 {
        return Err(svg_err("viewBox width and height must be positive"));
    }
    Ok([x, y, w, h])
}

fn parse_transform(mut s: &str) -> Result<Affine, SvgError> {
    let mut acc = Affine::identity();
    while !s.trim().is_empty() {
        let lp = s.find('(').ok_or_else(|| svg_err("malformed transform"))?;
        let name = s.get(..lp).unwrap_or("").trim().trim_start_matches(',');
        let inner = s.get(lp + 1..).unwrap_or("");
        let rp = inner
            .find(')')
            .ok_or_else(|| svg_err("unclosed transform '('"))?;
        let args = NumCursor::new(inner.get(..rp).unwrap_or("")).all_nums();
        let m = match (name, args.as_slice()) {
            ("matrix", [a, b, c, d, e, f]) => Affine([*a, *b, *c, *d, *e, *f]),
            ("translate", [tx]) => Affine([1.0, 0.0, 0.0, 1.0, *tx, 0.0]),
            ("translate", [tx, ty]) => Affine([1.0, 0.0, 0.0, 1.0, *tx, *ty]),
            ("scale", [sx]) => Affine([*sx, 0.0, 0.0, *sx, 0.0, 0.0]),
            ("scale", [sx, sy]) => Affine([*sx, 0.0, 0.0, *sy, 0.0, 0.0]),
            ("rotate", [deg]) => rot(*deg),
            ("rotate", [deg, cx, cy]) => Affine([1.0, 0.0, 0.0, 1.0, *cx, *cy])
                .mul(rot(*deg))
                .mul(Affine([1.0, 0.0, 0.0, 1.0, -*cx, -*cy])),
            _ => return Err(svg_err(format!("unsupported transform '{name}'"))),
        };
        acc = acc.mul(m);
        s = inner.get(rp + 1..).unwrap_or("");
    }
    Ok(acc)
}

fn rot(deg: f32) -> Affine {
    let (s, c) = deg.to_radians().sin_cos();
    Affine([c, s, -s, c, 0.0, 0.0])
}

pub(super) fn shape_cmds(
    tag: &str,
    attrs: &[(&str, String)],
) -> Result<Option<Vec<PathCmd>>, SvgError> {
    let f = |k| find_attr(attrs, k).map(parse_length).transpose();
    let cmds = match tag {
        "path" => Some(parse_path_data(find_attr(attrs, "d").unwrap_or(""))?),
        "rect" => Some(rect_cmds(
            f("x")?.unwrap_or(0.0),
            f("y")?.unwrap_or(0.0),
            f("width")?.unwrap_or(0.0),
            f("height")?.unwrap_or(0.0),
            f("rx")?,
            f("ry")?,
        )),
        "circle" => {
            let r = f("r")?.unwrap_or(0.0);
            Some(ellipse_cmds(
                f("cx")?.unwrap_or(0.0),
                f("cy")?.unwrap_or(0.0),
                r,
                r,
            ))
        }
        "ellipse" => Some(ellipse_cmds(
            f("cx")?.unwrap_or(0.0),
            f("cy")?.unwrap_or(0.0),
            f("rx")?.unwrap_or(0.0),
            f("ry")?.unwrap_or(0.0),
        )),
        "line" => Some(vec![
            PathCmd::Move(f("x1")?.unwrap_or(0.0), f("y1")?.unwrap_or(0.0)),
            PathCmd::Line(f("x2")?.unwrap_or(0.0), f("y2")?.unwrap_or(0.0)),
        ]),
        "polyline" | "polygon" => Some(poly_cmds(
            find_attr(attrs, "points").unwrap_or(""),
            tag == "polygon",
        )),
        _ => None,
    };
    Ok(cmds)
}

fn rect_cmds(x: f32, y: f32, w: f32, h: f32, rx: Option<f32>, ry: Option<f32>) -> Vec<PathCmd> {
    if w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let clamped_rx = rx.or(ry).unwrap_or(0.0).max(0.0).min(w * 0.5);
    let clamped_ry = ry.or(rx).unwrap_or(0.0).max(0.0).min(h * 0.5);
    let (rx, ry) = (clamped_rx, clamped_ry);
    if rx == 0.0 || ry == 0.0 {
        return vec![
            PathCmd::Move(x, y),
            PathCmd::Line(x + w, y),
            PathCmd::Line(x + w, y + h),
            PathCmd::Line(x, y + h),
            PathCmd::Close,
        ];
    }
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    vec![
        PathCmd::Move(x + rx, y),
        PathCmd::Line(x + w - rx, y),
        PathCmd::Cubic(x + w - rx + kx, y, x + w, y + ry - ky, x + w, y + ry),
        PathCmd::Line(x + w, y + h - ry),
        PathCmd::Cubic(
            x + w,
            y + h - ry + ky,
            x + w - rx + kx,
            y + h,
            x + w - rx,
            y + h,
        ),
        PathCmd::Line(x + rx, y + h),
        PathCmd::Cubic(x + rx - kx, y + h, x, y + h - ry + ky, x, y + h - ry),
        PathCmd::Line(x, y + ry),
        PathCmd::Cubic(x, y + ry - ky, x + rx - kx, y, x + rx, y),
        PathCmd::Close,
    ]
}

fn ellipse_cmds(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<PathCmd> {
    if rx <= 0.0 || ry <= 0.0 {
        return Vec::new();
    }
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    vec![
        PathCmd::Move(cx + rx, cy),
        PathCmd::Cubic(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry),
        PathCmd::Cubic(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy),
        PathCmd::Cubic(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry),
        PathCmd::Cubic(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy),
        PathCmd::Close,
    ]
}

fn poly_cmds(points: &str, close: bool) -> Vec<PathCmd> {
    let mut cur = NumCursor::new(points);
    let mut cmds = Vec::new();
    while let (Some(x), Some(y)) = (cur.num(), cur.num()) {
        cmds.push(if cmds.is_empty() {
            PathCmd::Move(x, y)
        } else {
            PathCmd::Line(x, y)
        });
    }
    if close && !cmds.is_empty() {
        cmds.push(PathCmd::Close);
    }
    cmds
}
