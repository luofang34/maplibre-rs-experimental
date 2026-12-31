//! Shared SVG geometry, paint style, and error types.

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

pub(super) fn svg_err(msg: impl Into<String>) -> SvgError {
    SvgError::InvalidSvg(msg.into())
}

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
