//! Lambert Conformal Conic, two standard parallels, ellipsoidal (Snyder §15).

use serde::{Deserialize, Serialize};

use super::{conformal_m, conformal_t, latitude_from_t, Ellipsoid};
use crate::math::Portable;

/// Lambert Conformal Conic parameters as GeoTIFF's `CT_LambertConfConic_2SP` keys carry them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LambertConformalConic {
    /// Latitude of the false origin, degrees.
    pub lat0_deg: f64,
    /// Longitude of the false origin (central meridian), degrees.
    pub lon0_deg: f64,
    /// First standard parallel, degrees.
    pub lat1_deg: f64,
    /// Second standard parallel, degrees.
    pub lat2_deg: f64,
    /// Easting at the false origin, metres.
    pub false_easting_m: f64,
    /// Northing at the false origin, metres.
    pub false_northing_m: f64,
    /// Reference ellipsoid.
    pub ellipsoid: Ellipsoid,
}

struct Constants {
    e: f64,
    n: f64,
    af: f64,
    rho0: f64,
    lon0: f64,
}

impl LambertConformalConic {
    fn constants(&self) -> Constants {
        let e = self.ellipsoid.eccentricity();
        let (p0, p1, p2) = (
            self.lat0_deg.to_radians(),
            self.lat1_deg.to_radians(),
            self.lat2_deg.to_radians(),
        );
        let (m1, m2) = (conformal_m(e, p1), conformal_m(e, p2));
        let (t1, t2) = (conformal_t(e, p1), conformal_t(e, p2));
        let n = if (p1 - p2).abs() < 1e-12 {
            p1.psin()
        } else {
            (m1.pln() - m2.pln()) / (t1.pln() - t2.pln())
        };
        let a = self.ellipsoid.semi_major_m;
        let af = a * m1 / (n * t1.ppowf(n));
        Constants {
            e,
            n,
            af,
            rho0: af * conformal_t(e, p0).ppowf(n),
            lon0: self.lon0_deg.to_radians(),
        }
    }

    /// Projects longitude/latitude in degrees to easting/northing in metres.
    pub fn forward(&self, lon_deg: f64, lat_deg: f64) -> (f64, f64) {
        let c = self.constants();
        let rho = c.af * conformal_t(c.e, lat_deg.to_radians()).ppowf(c.n);
        let dlon = super::normalise_lon(lon_deg - self.lon0_deg).to_radians();
        let theta = c.n * dlon;
        (
            self.false_easting_m + rho * theta.psin(),
            self.false_northing_m + c.rho0 - rho * theta.pcos(),
        )
    }

    /// Easting/northing in metres back to longitude/latitude in degrees.
    pub fn inverse(&self, x_m: f64, y_m: f64) -> (f64, f64) {
        let c = self.constants();
        let x = x_m - self.false_easting_m;
        let dy = c.rho0 - (y_m - self.false_northing_m);
        let sign = c.n.signum();
        let rho = sign * (x * x + dy * dy).sqrt();
        let theta = (sign * x).patan2(sign * dy);
        let lat = if rho == 0.0 {
            sign * std::f64::consts::FRAC_PI_2
        } else {
            latitude_from_t(c.e, (rho / c.af).ppowf(1.0 / c.n))
        };
        ((theta / c.n + c.lon0).to_degrees(), lat.to_degrees())
    }
}
