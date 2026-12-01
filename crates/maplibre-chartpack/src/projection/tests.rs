use super::*;

fn lcc(lat0: f64, lon0: f64, lat1: f64, lat2: f64) -> ChartProjection {
    ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
        lat0_deg: lat0,
        lon0_deg: lon0,
        lat1_deg: lat1,
        lat2_deg: lat2,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::GRS80,
    })
}

fn stere(lat_ts: f64, lon0: f64) -> ChartProjection {
    ChartProjection::PolarStereographic(PolarStereographic {
        lat_ts_deg: lat_ts,
        scale_factor: 1.0,
        lon0_deg: lon0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::WGS84,
    })
}

/// Expected values come from `gdaltransform` (PROJ) for the same parameters.
fn assert_close(p: &ChartProjection, lon: f64, lat: f64, x: f64, y: f64) {
    let (px, py) = p.forward(lon, lat);
    assert!(
        (px - x).abs() < 1e-3 && (py - y).abs() < 1e-3,
        "{lon},{lat}: {px},{py} vs {x},{y}"
    );
    let (ilon, ilat) = p.inverse(px, py);
    assert!(
        (normalise_lon(ilon - lon)).abs() < 1e-9 && (ilat - lat).abs() < 1e-9,
        "inverse {ilon},{ilat}"
    );
}

#[test]
fn lambert_matches_proj_new_york_sectional() {
    let p = lcc(
        42.16666666666666,
        -72.96666666666667,
        46.66666666666666,
        41.33333333333334,
    );
    assert_close(&p, -74.0, 40.7, -87379.6551541392, -162335.307154129);
    assert_close(&p, -69.0, 44.0, 317685.267169011, 211132.01534357);
    assert_close(&p, -78.0, 39.5, -433509.314046314, -283053.354129016);
}

#[test]
fn lambert_matches_proj_point_barrow_sectional() {
    let p = lcc(70.1666666666667, -149.0, 70.6666666666667, 65.3333333333333);
    assert_close(&p, -150.0, 71.0, -36360.4082013362, 93263.2017687227);
}

#[test]
fn north_polar_stereographic_matches_epsg_3413() {
    let p = stere(70.0, -45.0);
    assert_close(&p, 45.0, 80.0, 1085920.2973931, 0.0);
    assert_close(&p, -120.0, 65.0, -2656535.25323705, -711816.475769675);
    assert_close(&p, 179.5, 89.9, -7592.76412801572, 7726.45290976235);
    let (x, y) = p.forward(0.0, 90.0);
    assert!(x.abs() < 1e-6 && y.abs() < 1e-6);
}

#[test]
fn south_polar_stereographic_matches_epsg_3031() {
    let p = stere(-71.0, 0.0);
    assert_close(&p, 100.0, -75.0, 1613886.4386899, -284571.722940527);
    let (x, y) = p.forward(0.0, -90.0);
    assert!(x.abs() < 1e-6 && y.abs() < 1e-6);
}

#[test]
fn longitude_unwraps_across_antimeridian() {
    let p = lcc(52.0, -175.0, 55.0, 49.0);
    let (xw, _) = p.forward(179.0, 52.0);
    let (xe, _) = p.forward(-179.0, 52.0);
    assert!(
        xw < xe,
        "179E must lie west of 179W on a chart centred at 175W"
    );
}

fn polar_variant_a(north: bool, radius: f64) -> ChartProjection {
    ChartProjection::PolarStereographic(PolarStereographic {
        lat_ts_deg: if north { 90.0 } else { -90.0 },
        scale_factor: 1.0,
        lon0_deg: 0.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::sphere(radius),
    })
}

fn equirectangular(lon0: f64, radius: f64) -> ChartProjection {
    ChartProjection::Equirectangular(Equirectangular {
        lat_ts_deg: 0.0,
        lat0_deg: 0.0,
        lon0_deg: lon0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::sphere(radius),
    })
}

#[test]
fn equirectangular_matches_iau_2015_mars_49910() {
    let p = equirectangular(0.0, 3_396_190.0);
    assert_close(&p, 10.0, 20.0, 592746.975233062, 1185493.95046612);
    assert_close(&p, -170.0, -45.0, -10076698.5789621, -2667361.38854878);
    assert_close(&p, 179.9, 0.0, 10663518.0844428, 0.0);
}

#[test]
fn equirectangular_matches_iau_2015_moon_30115_centred_on_180() {
    let p = equirectangular(180.0, 1_737_400.0);
    assert_close(&p, 10.0, 20.0, -5154969.57210541, 606467.00848299);
    assert_close(&p, -170.0, -45.0, 303233.504241494, -1364550.76908673);
}

#[test]
fn polar_stereographic_matches_iau_2015_mars_49930_and_moon_30135() {
    let mars = polar_variant_a(true, 3_396_190.0);
    assert_close(&mars, 30.0, 80.0, 297128.124180108, -514641.007437581);
    assert_close(&mars, -120.0, 65.0, -1304090.83792085, 752917.196321326);
    let moon = polar_variant_a(false, 1_737_400.0);
    assert_close(&moon, 100.0, -80.0, 299387.079737169, -52790.0198331794);
}

#[test]
fn sphere_has_zero_eccentricity_and_ellipsoids_keep_theirs() {
    assert_eq!(Ellipsoid::MARS_IAU2015.eccentricity(), 0.0);
    assert!((Ellipsoid::GRS80.eccentricity() - 0.081_819_191_042_8).abs() < 1e-12);
}
