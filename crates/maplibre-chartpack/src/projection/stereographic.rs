//! Polar stereographic, variant B (latitude of true scale), ellipsoidal (Snyder §21).

use serde::{Deserialize, Serialize};

use super::{conformal_m, conformal_t, latitude_from_t, Ellipsoid};

/// Polar stereographic parameters (EPSG:9829), as used by EPSG:3413 and EPSG:3031.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolarStereographic {
    /// Latitude of true scale, degrees; its sign selects the north or south pole.
    pub lat_ts_deg: f64,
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

    /// Radius scale `a·m_c / t_c`, evaluated in the north-polar frame.
    fn scale(&self, e: f64) -> f64 {
        let phi_c = (self.hemisphere() * self.lat_ts_deg).to_radians();
        let a = self.ellipsoid.semi_major_m;
        if (phi_c - std::f64::consts::FRAC_PI_2).abs() < 1e-12 {
            2.0 * a / ((1.0 + e).powf(1.0 + e) * (1.0 - e).powf(1.0 - e)).sqrt()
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
            self.false_easting_m + h * rho * dlon.sin(),
            self.false_northing_m - h * rho * dlon.cos(),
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
        let dlon = if rho == 0.0 { 0.0 } else { x.atan2(-y) };
        (self.lon0_deg + h * dlon.to_degrees(), h * lat.to_degrees())
    }
}
