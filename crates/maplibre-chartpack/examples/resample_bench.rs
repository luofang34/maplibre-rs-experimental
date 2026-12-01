//! Times [`maplibre_chartpack::resample::render`] on a synthetic Lambert chart.

use std::{io::Cursor, time::Instant};

use maplibre_chartpack::{
    format::{Body, ChartMeta, PackMetadata, Samples},
    projection::{ChartProjection, Ellipsoid, LambertConformalConic},
    pyramid::{write_chart, Plane},
    reader::PackReader,
    resample::{plan, render, DecodedTiles, OutputTile},
    writer::PackWriter,
};

type BenchResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A 4096² Lambert chart of blocky indices with sparse noise (or one index under `UNIFORM`).
fn synthetic_pack() -> BenchResult<PackReader<Cursor<Vec<u8>>>> {
    let (w, h) = (4096u32, 4096u32);
    let mut indices = Vec::with_capacity((w * h) as usize);
    let mut seed = 1u32;
    for y in 0..h {
        for x in 0..w {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let base = ((x / 9) ^ (y / 7)) as u8 % 200 + 1;
            indices.push(if std::env::var_os("UNIFORM").is_some() {
                5
            } else if seed >> 28 == 0 {
                base.wrapping_add(17) % 250 + 1
            } else {
                base
            });
        }
    }
    let projection = ChartProjection::LambertConformalConic2Sp(LambertConformalConic {
        lat0_deg: 42.0,
        lon0_deg: -73.0,
        lat1_deg: 46.0,
        lat2_deg: 41.0,
        false_easting_m: 0.0,
        false_northing_m: 0.0,
        ellipsoid: Ellipsoid::GRS80,
    });
    let origin = projection.forward(-74.0, 42.5);
    let palette: Vec<[u8; 4]> = (0..=255u8)
        .map(|i| [i, 255 - i, i.wrapping_mul(3), 255])
        .collect();
    let mut writer = PackWriter::new(Cursor::new(Vec::new()))?;
    let levels = write_chart(
        &mut writer,
        0,
        Plane {
            width: w,
            height: h,
            indices,
        },
        512,
        &Samples::Palette {
            colours: palette.clone(),
        },
        Some(0),
    )?;
    let meta = PackMetadata {
        title: String::new(),
        attribution: String::new(),
        body: Body::earth(),
        provenance: serde_json::Value::Null,
        bounds_deg: [-75.0, 40.0, -71.0, 43.0],
        min_zoom: 0,
        max_zoom: 12,
        charts: vec![ChartMeta {
            id: "c".into(),
            name: "c".into(),
            projection,
            origin_m: [origin.0, origin.1],
            pixel_size_m: [42.3, -42.3],
            tile_size: 512,
            samples: Samples::Palette { colours: palette },
            transparent_index: Some(0),
            bounds_deg: [-75.0, 40.0, -71.0, 43.0],
            levels,
        }],
    };
    Ok(PackReader::open(Cursor::new(
        writer.finish(&meta)?.into_inner(),
    ))?)
}

fn main() -> BenchResult<()> {
    let mut reader = synthetic_pack()?;
    let (z, x0, y0) = (12u8, 1210u32, 1530u32);
    let mut tiles = DecodedTiles::new();
    let mut jobs = Vec::new();
    for dy in 0..4 {
        for dx in 0..4 {
            let tile = OutputTile {
                z,
                x: x0 + dx,
                y: y0 + dy,
                size: 512,
            };
            let plans = plan(&reader.metadata, &tile);
            for p in &plans {
                for key in p.tiles() {
                    if let std::collections::hash_map::Entry::Vacant(slot) = tiles.entry(key) {
                        slot.insert(reader.tile(key)?);
                    }
                }
            }
            jobs.push((tile, plans));
        }
    }
    let start = Instant::now();
    let mut covered = 0;
    for _ in 0..5 {
        for (tile, plans) in &jobs {
            covered += usize::from(render(&reader.metadata, tile, plans, &tiles).is_some());
        }
    }
    let per = start.elapsed().as_secs_f64() / (5 * jobs.len()) as f64;
    println!("render 512px tile: {:.2} ms ({covered} covered)", per * 1e3);
    let start = Instant::now();
    for (tile, _) in &jobs {
        std::hint::black_box(plan(&reader.metadata, tile));
    }
    println!(
        "plan: {:.3} ms",
        start.elapsed().as_secs_f64() / jobs.len() as f64 * 1e3
    );
    Ok(())
}
