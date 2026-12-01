//! Renders Web Mercator tiles from a real pack, timing decode and resampling, and writes a
//! mosaic PNG of the rendered block for visual review.
//!
//! `cargo run --release --example pack_render -- <pack> <z> <x0> <y0> <cols> <rows> <out.ppm>`

use std::{
    fs::File,
    io::{BufReader, Write},
    time::Instant,
};

use maplibre_chartpack::{
    reader::PackReader,
    resample::{plan, render, DecodedTiles, OutputTile},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let arg = |i: usize| a.get(i).cloned().ok_or("missing argument");
    let mut reader = PackReader::open(BufReader::new(File::open(arg(1)?)?))?;
    let (z, x0, y0): (u8, u32, u32) = (arg(2)?.parse()?, arg(3)?.parse()?, arg(4)?.parse()?);
    let (cols, rows): (u32, u32) = (arg(5)?.parse()?, arg(6)?.parse()?);
    let size = 512u32;
    let mut mosaic = vec![0u8; (cols * size * rows * size * 3) as usize];
    let (mut decode_s, mut render_s, mut decoded, mut rendered) = (0.0, 0.0, 0usize, 0usize);
    let mut cache = DecodedTiles::new();
    for ty in 0..rows {
        for tx in 0..cols {
            let tile = OutputTile {
                z,
                x: x0 + tx,
                y: y0 + ty,
                size,
            };
            let plans = plan(&reader.metadata, &tile);
            let start = Instant::now();
            for p in &plans {
                for key in p.tiles() {
                    if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(key) {
                        slot.insert(reader.tile(key)?);
                        decoded += 1;
                    }
                }
            }
            decode_s += start.elapsed().as_secs_f64();
            let start = Instant::now();
            let rgba = render(&reader.metadata, &tile, &plans, &cache);
            render_s += start.elapsed().as_secs_f64();
            rendered += 1;
            let Some(rgba) = rgba else { continue };
            for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (i as u32 % size + tx * size, i as u32 / size + ty * size);
                let at = ((y * cols * size + x) * 3) as usize;
                let [r, g, b, a] = px.map(u32::from);
                let over = |c: u32| ((c * a + 255 * (255 - a)) / 255) as u8;
                if let Some(dst) = mosaic.get_mut(at..at + 3) {
                    dst.copy_from_slice(&[over(r), over(g), over(b)]);
                }
            }
        }
    }
    println!(
        "{rendered} tiles: decode {:.2} ms per stored tile ({decoded} stored), render {:.2} ms per output tile",
        decode_s * 1e3 / decoded.max(1) as f64,
        render_s * 1e3 / rendered as f64
    );
    let mut out = File::create(arg(7)?)?;
    writeln!(out, "P6 {} {} 255", cols * size, rows * size)?;
    out.write_all(&mosaic)?;
    Ok(())
}
