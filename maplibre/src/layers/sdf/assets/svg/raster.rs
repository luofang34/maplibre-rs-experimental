//! Pure-Rust SVG icon rasterizer producing straight-alpha RGBA8 or TinySDF [`StyleImage`]s.

use ab_glyph_rasterizer::{point, Rasterizer};
use lyon::{
    geom::{Angle, ArcFlags, Point as LPoint, SvgArc, Vector},
    path::Path,
    tessellation::{
        geometry_builder::{BuffersBuilder, Positions},
        FillOptions, FillRule as LFillRule, FillTessellator, LineCap as LLineCap,
        LineJoin as LLineJoin, StrokeOptions, StrokeTessellator, VertexBuffers,
    },
};

use super::{
    parse::{parse_svg, SvgShape},
    path::PathCmd,
    types::{Affine, DrawStyle, FillRule, LineCap, LineJoin, SvgError},
};
use crate::{font::sdf::coverage_to_sdf, sdf::assets::IconStretch, style::StyleImage};

const MAX_DIM: u32 = 1024;
const MIN_DPR: f32 = 1.0;
const MAX_DPR: f32 = 8.0;

/// Options controlling how an SVG icon is sized, rasterized, and stretched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SvgSpriteOptions {
    /// Optional target logical size in `1..=1024` for the SVG's longest `viewBox` side.
    pub size: Option<u32>,
    /// When true, encodes an 8-bit TinySDF distance field in alpha for `icon-color` tinting.
    pub sdf: bool,
    /// Optional nine-slice stretch zones and text content area in image pixels.
    pub stretch: Option<IconStretch>,
}

/// Rasterizes `svg` at `pixel_ratio` into a straight-alpha RGBA8 or SDF [`StyleImage`].
pub fn rasterize_svg(
    svg: &str,
    pixel_ratio: f32,
    opts: &SvgSpriteOptions,
) -> Result<StyleImage, SvgError> {
    if !pixel_ratio.is_finite() {
        return Err(SvgError::InvalidSize("pixel_ratio must be finite".into()));
    }
    if let Some(size) = opts.size
        && !(1..=MAX_DIM).contains(&size)
    {
        return Err(SvgError::InvalidSize(
            "logical size must be within 1..=1024".into(),
        ));
    }
    let doc = parse_svg(svg)?;
    let [vb_x, vb_y, vb_w, vb_h] = doc.view_box;
    let (logical_w, logical_h) = match opts.size {
        Some(target) => {
            let longest = vb_w.max(vb_h).max(1e-4);
            let fit = target as f32 / longest;
            (vb_w * fit, vb_h * fit)
        }
        None => (doc.width, doc.height),
    };
    let dpr = pixel_ratio.clamp(MIN_DPR, MAX_DPR);
    let raw_w = (logical_w * dpr).round().max(1.0);
    let raw_h = (logical_h * dpr).round().max(1.0);
    let clamp_scale = (MAX_DIM as f32 / raw_w.max(raw_h)).min(1.0);
    let width = ((raw_w * clamp_scale).round() as u32).clamp(1, MAX_DIM);
    let height = ((raw_h * clamp_scale).round() as u32).clamp(1, MAX_DIM);
    let eff_ratio = (dpr * clamp_scale).max(0.01);
    let scale = (width as f32 / vb_w).min(height as f32 / vb_h);
    let tx = (width as f32 - vb_w * scale) * 0.5 - vb_x * scale;
    let ty = (height as f32 - vb_h * scale) * 0.5 - vb_y * scale;
    let root_xf = Affine([scale, 0.0, 0.0, scale, tx, ty]);

    let (w, h) = (width as usize, height as usize);
    let total = w
        .checked_mul(h)
        .ok_or_else(|| SvgError::InvalidSize("pixel buffer overflow".into()))?;
    let mut coverage = vec![0.0_f32; total];
    let mut rgba = if opts.sdf {
        Vec::new()
    } else {
        vec![0.0_f32; total.saturating_mul(4)]
    };

    for shape in &doc.shapes {
        render_shape(shape, root_xf, (w, h), opts.sdf, &mut coverage, &mut rgba);
    }

    let data = if opts.sdf {
        let sdf = coverage_to_sdf(&coverage, w, h);
        let mut out = Vec::with_capacity(total.saturating_mul(4));
        for d in sdf {
            out.extend_from_slice(&[255, 255, 255, d]);
        }
        out
    } else {
        unpremultiply_to_rgba8(&rgba)
    };
    Ok(StyleImage {
        width,
        height,
        data,
        pixel_ratio: eff_ratio,
        sdf: opts.sdf,
    })
}

fn render_shape(
    shape: &SvgShape,
    root_xf: Affine,
    (w, h): (usize, usize),
    sdf_mode: bool,
    sdf_cov: &mut [f32],
    rgba_pm: &mut [f32],
) {
    let xf = root_xf.mul(shape.style.transform);
    let mut layer = vec![0.0_f32; w * h];
    if let Some(fill) = shape.style.fill {
        let alpha = (fill[3] * shape.style.opacity * shape.style.fill_opacity).clamp(0.0, 1.0);
        if alpha > 0.0 {
            layer.fill(0.0);
            raster_fill(&shape.cmds, xf, shape.style.fill_rule, (w, h), &mut layer);
            blend_layer(&layer, fill, alpha, sdf_mode, sdf_cov, rgba_pm);
        }
    }
    if let Some(stroke) = shape.style.stroke {
        let alpha = (stroke[3] * shape.style.opacity * shape.style.stroke_opacity).clamp(0.0, 1.0);
        let stroke_w = shape.style.stroke_width * xf.scale();
        if alpha > 0.0 && stroke_w > 0.0 {
            layer.fill(0.0);
            raster_stroke(&shape.cmds, xf, &shape.style, stroke_w, (w, h), &mut layer);
            blend_layer(&layer, stroke, alpha, sdf_mode, sdf_cov, rgba_pm);
        }
    }
}

fn blend_layer(
    cov: &[f32],
    color: [f32; 4],
    alpha_scale: f32,
    sdf_mode: bool,
    sdf_cov: &mut [f32],
    rgba_pm: &mut [f32],
) {
    if sdf_mode {
        for (&c, dst) in cov.iter().zip(sdf_cov.iter_mut()) {
            let a = (c * alpha_scale).clamp(0.0, 1.0);
            *dst = (*dst + a * (1.0 - *dst)).clamp(0.0, 1.0);
        }
        return;
    }
    let [r, g, b, _] = color;
    for (&c, px) in cov.iter().zip(rgba_pm.as_chunks_mut::<4>().0) {
        let sa = (c * alpha_scale).clamp(0.0, 1.0);
        if sa <= 0.0 {
            continue;
        }
        let inv = 1.0 - sa;
        px[0] = r * sa + px[0] * inv;
        px[1] = g * sa + px[1] * inv;
        px[2] = b * sa + px[2] * inv;
        px[3] = sa + px[3] * inv;
    }
}

fn unpremultiply_to_rgba8(pm: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pm.len());
    for px in pm.as_chunks::<4>().0 {
        let a = px[3].clamp(0.0, 1.0);
        if a <= 1e-6 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let inv = 1.0 / a;
            let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            out.extend_from_slice(&[u(px[0] * inv), u(px[1] * inv), u(px[2] * inv), u(a)]);
        }
    }
    out
}

fn raster_fill(
    cmds: &[PathCmd],
    xf: Affine,
    rule: FillRule,
    (w, h): (usize, usize),
    out: &mut [f32],
) {
    let mut rast = Rasterizer::new(w, h);
    if rule == FillRule::EvenOdd {
        let Some(path) = build_lyon_path(cmds, xf) else {
            return;
        };
        let mut geom: VertexBuffers<LPoint<f32>, u32> = VertexBuffers::new();
        let opts = FillOptions::default()
            .with_fill_rule(LFillRule::EvenOdd)
            .with_tolerance(0.25);
        if FillTessellator::new()
            .tessellate_path(&path, &opts, &mut BuffersBuilder::new(&mut geom, Positions))
            .is_err()
        {
            return;
        }
        draw_triangles(&mut rast, &geom);
    } else {
        draw_cmds_nonzero(&mut rast, cmds, xf);
    }
    collect_coverage(&rast, out);
}

fn raster_stroke(
    cmds: &[PathCmd],
    xf: Affine,
    style: &DrawStyle,
    stroke_w: f32,
    (w, h): (usize, usize),
    out: &mut [f32],
) {
    let Some(path) = build_lyon_path(cmds, xf) else {
        return;
    };
    let cap = match style.line_cap {
        LineCap::Butt => LLineCap::Butt,
        LineCap::Round => LLineCap::Round,
        LineCap::Square => LLineCap::Square,
    };
    let join = match style.line_join {
        LineJoin::Miter => LLineJoin::Miter,
        LineJoin::Round => LLineJoin::Round,
        LineJoin::Bevel => LLineJoin::Bevel,
    };
    let opts = StrokeOptions::default()
        .with_line_width(stroke_w)
        .with_line_cap(cap)
        .with_line_join(join)
        .with_tolerance(0.25);
    let mut geom: VertexBuffers<LPoint<f32>, u32> = VertexBuffers::new();
    if StrokeTessellator::new()
        .tessellate_path(&path, &opts, &mut BuffersBuilder::new(&mut geom, Positions))
        .is_err()
    {
        return;
    }
    let mut rast = Rasterizer::new(w, h);
    draw_triangles(&mut rast, &geom);
    collect_coverage(&rast, out);
}

fn draw_triangles(rast: &mut Rasterizer, geom: &VertexBuffers<LPoint<f32>, u32>) {
    for &[i0, i1, i2] in geom.indices.as_chunks::<3>().0 {
        let (Some(&a), Some(&b), Some(&c)) = (
            geom.vertices.get(i0 as usize),
            geom.vertices.get(i1 as usize),
            geom.vertices.get(i2 as usize),
        ) else {
            continue;
        };
        let cross = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if cross.abs() <= 1e-6 {
            continue;
        }
        let (p1, p2) = if cross >= 0.0 { (b, c) } else { (c, b) };
        let (pa, pb, pc) = (point(a.x, a.y), point(p1.x, p1.y), point(p2.x, p2.y));
        rast.draw_line(pa, pb);
        rast.draw_line(pb, pc);
        rast.draw_line(pc, pa);
    }
}

fn draw_cmds_nonzero(rast: &mut Rasterizer, cmds: &[PathCmd], xf: Affine) {
    let (mut cur, mut start, mut open) = ((0.0_f32, 0.0_f32), (0.0_f32, 0.0_f32), false);
    let close_if_open = |rast: &mut Rasterizer, cur: (f32, f32), start: (f32, f32), open: bool| {
        if open && ((cur.0 - start.0).abs() > 1e-5 || (cur.1 - start.1).abs() > 1e-5) {
            let (ax, ay) = xf.apply(cur.0, cur.1);
            let (bx, by) = xf.apply(start.0, start.1);
            rast.draw_line(point(ax, ay), point(bx, by));
        }
    };
    let pt = |x: f32, y: f32| {
        let (px, py) = xf.apply(x, y);
        point(px, py)
    };
    for &cmd in cmds {
        match cmd {
            PathCmd::Move(x, y) => {
                close_if_open(rast, cur, start, open);
                (cur, start, open) = ((x, y), (x, y), true);
            }
            PathCmd::Line(x, y) => {
                rast.draw_line(pt(cur.0, cur.1), pt(x, y));
                cur = (x, y);
            }
            PathCmd::Quad(cx, cy, x, y) => {
                rast.draw_quad(pt(cur.0, cur.1), pt(cx, cy), pt(x, y));
                cur = (x, y);
            }
            PathCmd::Cubic(x1, y1, x2, y2, x, y) => {
                rast.draw_cubic(pt(cur.0, cur.1), pt(x1, y1), pt(x2, y2), pt(x, y));
                cur = (x, y);
            }
            PathCmd::Arc {
                rx,
                ry,
                x_rot_deg,
                large_arc,
                sweep,
                x,
                y,
            } => {
                let arc = svg_arc(cur, (x, y), (rx, ry), x_rot_deg, large_arc, sweep);
                arc.for_each_cubic_bezier(&mut |seg| {
                    rast.draw_cubic(
                        pt(seg.from.x, seg.from.y),
                        pt(seg.ctrl1.x, seg.ctrl1.y),
                        pt(seg.ctrl2.x, seg.ctrl2.y),
                        pt(seg.to.x, seg.to.y),
                    );
                });
                cur = (x, y);
            }
            PathCmd::Close => {
                close_if_open(rast, cur, start, open);
                cur = start;
                open = false;
            }
        }
    }
    close_if_open(rast, cur, start, open);
}

fn build_lyon_path(cmds: &[PathCmd], xf: Affine) -> Option<Path> {
    let mut b = Path::builder();
    let mut open = false;
    let mut cur = (0.0_f32, 0.0_f32);
    let lp = |x: f32, y: f32| {
        let (px, py) = xf.apply(x, y);
        LPoint::new(px, py)
    };
    for &cmd in cmds {
        match cmd {
            PathCmd::Move(x, y) => {
                if open {
                    b.end(false);
                }
                b.begin(lp(x, y));
                cur = (x, y);
                open = true;
            }
            PathCmd::Line(x, y) if open => {
                b.line_to(lp(x, y));
                cur = (x, y);
            }
            PathCmd::Quad(cx, cy, x, y) if open => {
                b.quadratic_bezier_to(lp(cx, cy), lp(x, y));
                cur = (x, y);
            }
            PathCmd::Cubic(x1, y1, x2, y2, x, y) if open => {
                b.cubic_bezier_to(lp(x1, y1), lp(x2, y2), lp(x, y));
                cur = (x, y);
            }
            PathCmd::Arc {
                rx,
                ry,
                x_rot_deg,
                large_arc,
                sweep,
                x,
                y,
            } if open => {
                let arc = svg_arc(cur, (x, y), (rx, ry), x_rot_deg, large_arc, sweep);
                arc.for_each_cubic_bezier(&mut |seg| {
                    b.cubic_bezier_to(
                        lp(seg.ctrl1.x, seg.ctrl1.y),
                        lp(seg.ctrl2.x, seg.ctrl2.y),
                        lp(seg.to.x, seg.to.y),
                    );
                });
                cur = (x, y);
            }
            PathCmd::Close if open => {
                b.end(true);
                open = false;
            }
            _ => {}
        }
    }
    if open {
        b.end(false);
    }
    Some(b.build())
}

fn svg_arc(
    from: (f32, f32),
    to: (f32, f32),
    radii: (f32, f32),
    x_rot_deg: f32,
    large_arc: bool,
    sweep: bool,
) -> SvgArc<f32> {
    SvgArc {
        from: LPoint::new(from.0, from.1),
        to: LPoint::new(to.0, to.1),
        radii: Vector::new(radii.0.max(0.0), radii.1.max(0.0)),
        x_rotation: Angle::degrees(x_rot_deg),
        flags: ArcFlags { large_arc, sweep },
    }
}

fn collect_coverage(rast: &Rasterizer, out: &mut [f32]) {
    rast.for_each_pixel(|idx, alpha| {
        if let Some(slot) = out.get_mut(idx) {
            *slot = alpha.clamp(0.0, 1.0);
        }
    });
}
