use maplibre_chartpack::{
    format::{Body, ChartMeta, LevelMeta, PackMetadata, Samples},
    projection::{ChartProjection, Ellipsoid, LambertConformalConic},
};

use super::*;

/// The New York sectional's grid and pyramid: 17885 × 12377 pixels of 42.3 m, 512-pixel tiles.
fn new_york() -> ChartMeta {
    let (mut w, mut h, mut first, mut levels) = (17885u32, 12377u32, 0u64, Vec::new());
    loop {
        let (cols, rows) = (w.div_ceil(512), h.div_ceil(512));
        levels.push(LevelMeta {
            width: w,
            height: h,
            cols,
            rows,
            first_entry: first,
        });
        first += u64::from(cols * rows);
        if w <= 512 && h <= 512 {
            break;
        }
        (w, h) = (w.div_ceil(2), h.div_ceil(2));
    }
    ChartMeta {
        id: "new-york".into(),
        name: "New York".into(),
        projection: ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
            lat0_deg: 42.166_666_666_666_66,
            lon0_deg: -72.966_666_666_666_67,
            lat1_deg: 46.666_666_666_666_66,
            lat2_deg: 41.333_333_333_333_34,
            false_easting_m: 0.0,
            false_northing_m: 0.0,
            ellipsoid: Ellipsoid::GRS80,
        }),
        origin_m: [-412_711.3, 236_140.2],
        pixel_size_m: [42.334, -42.336],
        tile_size: 512,
        samples: Samples::Palette {
            colours: vec![[0, 0, 0, 255]; 256],
        },
        transparent_index: Some(0),
        bounds_deg: [-77.0, 40.0, -68.65, 44.29],
        levels,
    }
}

fn pack(charts: Vec<ChartMeta>) -> PackMetadata {
    PackMetadata {
        title: String::new(),
        attribution: String::new(),
        body: Body::earth(),
        provenance: serde_json::Value::Null,
        bounds_deg: [-180.0, -85.0, 180.0, 85.0],
        min_zoom: 0,
        max_zoom: 12,
        charts,
    }
}

/// At the iPad Pro 13" framebuffer, every zoom from overview to beyond native draws the view's
/// centre at the level that matches the screen (the far side of a pitched view one coarser), and
/// two overlapping charts together stay within the resident set.
#[test]
fn ipad_framebuffer_gets_the_matching_level_within_budget() {
    let ipad = [2752u32, 2064u32];
    let meta = pack(vec![new_york(), new_york()]);
    for metres_per_pixel in [20.0, 42.0, 60.0, 85.0, 170.0, 340.0, 680.0] {
        for (pitch, bearing) in [(0.0, 0.0), (45.0, 0.0), (0.0, 30.0), (50.0, 120.0)] {
            let view = ViewEstimate::new(
                (41.5, -73.5),
                (metres_per_pixel, 6_371_008.8),
                ipad,
                (pitch, bearing),
            );
            let keys = visible_tiles(&meta, &view);
            let expected = meta.charts.first().map(|c| level_for(c, &view)).unwrap();
            let finest = keys.iter().map(|k| k.level).min().unwrap();
            assert_eq!(
                finest, expected,
                "{metres_per_pixel} m/px, pitch {pitch}: centre coarsened"
            );
            assert!(
                keys.iter().all(|k| k.level <= expected + 1),
                "{metres_per_pixel} m/px, pitch {pitch}: far side more than one level coarser"
            );
            assert!(
                keys.len() <= crate::layers::chartpack::RESIDENT_TILES,
                "{metres_per_pixel} m/px, pitch {pitch}: {} tiles",
                keys.len()
            );
        }
    }
}
