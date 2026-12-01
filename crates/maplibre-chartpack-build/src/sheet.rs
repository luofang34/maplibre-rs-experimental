//! Review images: each chart reduced to a thumbnail with cleared pixels shown in magenta, so a
//! person can confirm that only collars and legends were removed.

use std::{fs::File, io::BufWriter, path::Path};

use anyhow::Result;
use maplibre_chartpack::pyramid::Plane;

const MARK: [u8; 3] = [255, 0, 255];

/// Writes `plane` reduced to at most `max_side` pixels wide as an RGB PNG.
pub fn write_review(
    path: &Path,
    plane: &Plane,
    palette: &[[u8; 4]; 256],
    transparent: Option<u8>,
    max_side: u32,
) -> Result<()> {
    let step = plane.width.max(plane.height).div_ceil(max_side).max(1);
    tracing::info!(path = %path.display(), step, "review image: one pixel per `step` source pixels");
    let (w, h) = (plane.width / step, plane.height / step);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let at = ((y * step) * plane.width + x * step) as usize;
            let v = plane.indices.get(at).copied();
            let colour = if v.is_none() || v == transparent {
                MARK
            } else {
                v.and_then(|v| palette.get(usize::from(v)))
                    .map_or(MARK, |c| [c[0], c[1], c[2]])
            };
            rgb.extend_from_slice(&colour);
        }
    }
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

/// Writes the full-resolution window `[x, y, w, h]` of `plane` as an RGB PNG.
pub fn write_crop(
    path: &Path,
    plane: &Plane,
    palette: &[[u8; 4]; 256],
    window: [u32; 4],
) -> Result<()> {
    let [x0, y0, w, h] = window;
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let at = (y * plane.width + x) as usize;
            let c = plane
                .indices
                .get(at)
                .and_then(|v| palette.get(usize::from(*v)))
                .map_or(MARK, |c| [c[0], c[1], c[2]]);
            rgb.extend_from_slice(&c);
        }
    }
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&rgb)?;
    Ok(())
}
