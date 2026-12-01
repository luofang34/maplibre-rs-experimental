//! Polar stereographic, ellipsoidal or spherical (Snyder §21).

use serde::{Deserialize, Serialize};

use super::{conformal_m, conformal_t, latitude_from_t, Ellipsoid};
use crate::math::Portable;

/// Polar stereographic parameters. Variant B (EPSG:9829, as EPSG:3413 and EPSG:3031) names a
/// latitude of true scale with `scale_factor` 1; variant A (EPSG:9810, as the IAU polar CRSs)
/// sets `lat_ts_deg` to ±90 and gives the scale at the pole in `scale_factor`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolarStereographic {
    /// Latitude of true scale, degrees; its sign selects the north or south pole.
    pub lat_ts_deg: f64,
    /// Scale factor applied on top of the true-scale latitude.
    pub scale_factor: f64,
    /// Longitude pointing down the grid's negative y axis at the north pole, degrees.
    pub lon0_deg: f64,
    /// Easting of the pole, metres.
    pub false_easting_m: f64,
    /// Northing of the pole, metres.
    pub false_northing_m: f64,
    /// Reference ellipsoid.
    pub ellipsoid: Ellipsoid,
}

impl PolarStereographic {
    /// `+1` for the north polar aspect, `-1` for the south.
    fn hemisphere(&self) -> f64 {
        if self.lat_ts_deg < 0.0 {
            -1.0
        } else {
            1.0
        }
    }

    /// Radius scale `k0·a·m_c / t_c`, evaluated in the north-polar frame.
    fn scale(&self, e: f64) -> f64 {
        self.scale_factor * self.true_scale(e)
    }

    fn true_scale(&self, e: f64) -> f64 {
        let phi_c = (self.hemisphere() * self.lat_ts_deg).to_radians();
        let a = self.ellipsoid.semi_major_m;
        if (phi_c - std::f64::consts::FRAC_PI_2).abs() < 1e-12 {
            2.0 * a / ((1.0 + e).ppowf(1.0 + e) * (1.0 - e).ppowf(1.0 - e)).sqrt()
        } else {
            a * conformal_m(e, phi_c) / conformal_t(e, phi_c)
        }
    }

    /// Projects longitude/latitude in degrees to easting/northing in metres.
    pub fn forward(&self, lon_deg: f64, lat_deg: f64) -> (f64, f64) {
        let h = self.hemisphere();
        let e = self.ellipsoid.eccentricity();
        let rho = self.scale(e) * conformal_t(e, (h * lat_deg).to_radians());
        let dlon = (h * (lon_deg - self.lon0_deg)).to_radians();
        (
            self.false_easting_m + h * rho * dlon.psin(),
            self.false_northing_m - h * rho * dlon.pcos(),
        )
    }

    /// Easting/northing in metres back to longitude/latitude in degrees.
    pub fn inverse(&self, x_m: f64, y_m: f64) -> (f64, f64) {
        let h = self.hemisphere();
        let e = self.ellipsoid.eccentricity();
        let x = h * (x_m - self.false_easting_m);
        let y = h * (y_m - self.false_northing_m);
        let rho = (x * x + y * y).sqrt();
        let lat = latitude_from_t(e, rho / self.scale(e));
        let dlon = if rho == 0.0 { 0.0 } else { x.patan2(-y) };
        (self.lon0_deg + h * dlon.to_degrees(), h * lat.to_degrees())
    }
}
