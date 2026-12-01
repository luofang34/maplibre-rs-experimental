//! Transcendental functions computed the same way on every platform.
//!
//! The standard library defers `sin`, `powf` and the like to the platform's maths library, whose
//! last-bit results differ between operating systems. Projection results decide which collar
//! pixels an encoder clears and the bounds it records, so they must be identical wherever a pack
//! is built for builds to be byte-reproducible; these wrap the pure-Rust `libm`.

/// Platform-independent transcendental functions on `f64`.
pub trait Portable: Sized {
    /// Sine.
    fn psin(self) -> Self;
    /// Cosine.
    fn pcos(self) -> Self;
    /// Tangent.
    fn ptan(self) -> Self;
    /// Arcsine.
    fn pasin(self) -> Self;
    /// Arctangent.
    fn patan(self) -> Self;
    /// Four-quadrant arctangent of `self / x`.
    fn patan2(self, x: Self) -> Self;
    /// Hyperbolic sine.
    fn psinh(self) -> Self;
    /// Inverse hyperbolic sine.
    fn pasinh(self) -> Self;
    /// Natural logarithm.
    fn pln(self) -> Self;
    /// Base-2 logarithm.
    fn plog2(self) -> Self;
    /// `self` raised to `e`.
    fn ppowf(self, e: Self) -> Self;
    /// Euclidean length of (`self`, `y`).
    fn phypot(self, y: Self) -> Self;
}

impl Portable for f64 {
    fn psin(self) -> Self {
        libm::sin(self)
    }
    fn pcos(self) -> Self {
        libm::cos(self)
    }
    fn ptan(self) -> Self {
        libm::tan(self)
    }
    fn pasin(self) -> Self {
        libm::asin(self)
    }
    fn patan(self) -> Self {
        libm::atan(self)
    }
    fn patan2(self, x: Self) -> Self {
        libm::atan2(self, x)
    }
    fn psinh(self) -> Self {
        libm::sinh(self)
    }
    fn pasinh(self) -> Self {
        libm::asinh(self)
    }
    fn pln(self) -> Self {
        libm::log(self)
    }
    fn plog2(self) -> Self {
        libm::log2(self)
    }
    fn ppowf(self, e: Self) -> Self {
        libm::pow(self, e)
    }
    fn phypot(self, y: Self) -> Self {
        libm::hypot(self, y)
    }
}
