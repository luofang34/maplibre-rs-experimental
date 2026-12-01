//! Map projections that chart sheets are drawn in, on any body's ellipsoid or sphere.
//!
//! Every chart keeps its own projection so its pixels are stored exactly as published. Rendering
//! maps each output point to geographic coordinates and from there into the chart with
//! [`ChartProjection::forward`], so no projection here ever passes through Web Mercator and none
//! of them is singular at a pole that it is defined for.

use serde::{Deserialize, Serialize};

use crate::math::Portable;

mod equirectangular;
mod lambert;
mod stereographic;

pub use equirectangular::Equirectangular;
pub use lambert::LambertConformalConic;
pub use stereographic::PolarStereographic;

/// A reference ellipsoid of revolution; a sphere has equal axes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ellipsoid {
    /// Semi-major (equatorial) axis in metres.
    pub semi_major_m: f64,
    /// Semi-minor (polar) axis in metres.
    pub semi_minor_m: f64,
}

impl Ellipsoid {
    /// GRS 1980, the ellipsoid of NAD83.
    pub const GRS80: Self = Self::from_inverse_flattening(6_378_137.0, 298.257_222_101);

    /// WGS 84.
    pub const WGS84: Self = Self::from_inverse_flattening(6_378_137.0, 298.257_223_563);

    /// The IAU 2015 sphere of the Moon.
    pub const MOON_IAU2015: Self = Self::sphere(1_737_400.0);

    /// The IAU 2015 sphere of Mars.
    pub const MARS_IAU2015: Self = Self::sphere(3_396_190.0);

    /// An ellipsoid from its semi-major axis and inverse flattening.
    pub const fn from_inverse_flattening(semi_major_m: f64, inverse_flattening: f64) -> Self {
        Self {
            semi_major_m,
            semi_minor_m: semi_major_m * (1.0 - 1.0 / inverse_flattening),
        }
    }

    /// A sphere of `radius_m`.
    pub const fn sphere(radius_m: f64) -> Self {
        Self {
            semi_major_m: radius_m,
            semi_minor_m: radius_m,
        }
    }

    /// First eccentricity; zero for a sphere.
    pub fn eccentricity(&self) -> f64 {
        let ratio = self.semi_minor_m / self.semi_major_m;
        (1.0 - ratio * ratio).max(0.0).sqrt()
    }
}

/// Isometric-latitude helper `t` (Snyder 15-9 / 21-34).
fn conformal_t(e: f64, phi: f64) -> f64 {
    let s = e * phi.psin();
    (std::f64::consts::FRAC_PI_4 - phi / 2.0).ptan() / ((1.0 - s) / (1.0 + s)).ppowf(e / 2.0)
}

/// `m = cos φ / sqrt(1 − e² sin² φ)` (Snyder 14-15).
fn conformal_m(e: f64, phi: f64) -> f64 {
    phi.pcos() / (1.0 - (e * phi.psin()).powi(2)).sqrt()
}

/// Latitude whose `t` is `t` (Snyder 7-9), iterated to double precision.
fn latitude_from_t(e: f64, t: f64) -> f64 {
    let half_pi = std::f64::consts::FRAC_PI_2;
    let mut phi = half_pi - 2.0 * t.patan();
    for _ in 0..20 {
        let s = e * phi.psin();
        let next = half_pi - 2.0 * (t * ((1.0 - s) / (1.0 + s)).ppowf(e / 2.0)).patan();
        let done = (next - phi).abs() < 1e-14;
        phi = next;
        if done {
            break;
        }
    }
    phi
}

/// The projection a chart's grid is defined in.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChartProjection {
    /// Lambert Conformal Conic with two standard parallels (FAA sectional, TAC and enroute).
    LambertConformalConic2Sp(LambertConformalConic),
    /// Polar stereographic, north or south (EPSG variants A and B).
    PolarStereographic(PolarStereographic),
    /// Equirectangular (equidistant cylindrical), the usual grid of planetary mosaics.
    Equirectangular(Equirectangular),
}

impl ChartProjection {
    /// Projects longitude/latitude in degrees to easting/northing in metres.
    pub fn forward(&self, lon_deg: f64, lat_deg: f64) -> (f64, f64) {
        match self {
            Self::LambertConformalConic2Sp(p) => p.forward(lon_deg, lat_deg),
            Self::PolarStereographic(p) => p.forward(lon_deg, lat_deg),
            Self::Equirectangular(p) => p.forward(lon_deg, lat_deg),
        }
    }

    /// Inverse of [`Self::forward`]; longitude is normalised to `[-180, 180)`.
    pub fn inverse(&self, x_m: f64, y_m: f64) -> (f64, f64) {
        let (lon, lat) = match self {
            Self::LambertConformalConic2Sp(p) => p.inverse(x_m, y_m),
            Self::PolarStereographic(p) => p.inverse(x_m, y_m),
            Self::Equirectangular(p) => p.inverse(x_m, y_m),
        };
        (normalise_lon(lon), lat)
    }

    /// Longitude the chart's grid is centred on, used to unwrap longitudes across 180°.
    pub fn central_meridian_deg(&self) -> f64 {
        match self {
            Self::LambertConformalConic2Sp(p) => p.lon0_deg,
            Self::PolarStereographic(p) => p.lon0_deg,
            Self::Equirectangular(p) => p.lon0_deg,
        }
    }

    /// The ellipsoid the projection is defined on.
    pub fn ellipsoid(&self) -> Ellipsoid {
        match self {
            Self::LambertConformalConic2Sp(p) => p.ellipsoid,
            Self::PolarStereographic(p) => p.ellipsoid,
            Self::Equirectangular(p) => p.ellipsoid,
        }
    }
}

/// Wraps a longitude into `[-180, 180)`.
pub fn normalise_lon(lon_deg: f64) -> f64 {
    (lon_deg + 180.0).rem_euclid(360.0) - 180.0
}

#[cfg(test)]
mod tests;
