//! Equirectangular (equidistant cylindrical) on the semi-major axis, as PROJ's `eqc` and the IAU
//! planetary CRSs define it.

use serde::{Deserialize, Serialize};

use super::Ellipsoid;
use crate::math::Portable;

/// Equirectangular parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Equirectangular {
    /// Latitude of true scale, degrees.
    pub lat_ts_deg: f64,
    /// Latitude of the origin, degrees.
    pub lat0_deg: f64,
    /// Central meridian, degrees.
    pub lon0_deg: f64,
    /// Easting of the origin, metres.
    pub false_easting_m: f64,
    /// Northing of the origin, metres.
    pub false_northing_m: f64,
    /// Reference ellipsoid; only its semi-major axis is used.
    pub ellipsoid: Ellipsoid,
}

impl Equirectangular {
    /// Projects longitude/latitude in degrees to easting/northing in metres.
    pub fn forward(&self, lon_deg: f64, lat_deg: f64) -> (f64, f64) {
        let a = self.ellipsoid.semi_major_m;
        let dlon = super::normalise_lon(lon_deg - self.lon0_deg).to_radians();
        (
            self.false_easting_m + a * dlon * self.lat_ts_deg.to_radians().pcos(),
            self.false_northing_m + a * (lat_deg - self.lat0_deg).to_radians(),
        )
    }

    /// Easting/northing in metres back to longitude/latitude in degrees.
    pub fn inverse(&self, x_m: f64, y_m: f64) -> (f64, f64) {
        let a = self.ellipsoid.semi_major_m;
        let scale = a * self.lat_ts_deg.to_radians().pcos();
        (
            self.lon0_deg + ((x_m - self.false_easting_m) / scale).to_degrees(),
            self.lat0_deg + ((y_m - self.false_northing_m) / a).to_degrees(),
        )
    }
}
