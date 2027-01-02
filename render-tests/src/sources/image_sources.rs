//! Image sources reach the renderer as raster tiles resampled from the picture.

use std::collections::HashMap;

use image::RgbaImage;
use maplibre::style::{
    source::{Source, VectorSource},
    Style,
};

/// A loaded picture and the geographic corners it is stretched over.
pub(crate) struct PlacedImage {
    pub image: RgbaImage,
    pub coordinates: [[f64; 2]; 4],
}

const IMAGE_URL_PREFIX: &str = "local://image/";

fn read_placed_image(
    path: &std::path::Path,
    coordinates: [[f64; 2]; 4],
) -> Result<PlacedImage, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("Cannot read image {}: {error}", path.display()))?;
    let image = maplibre::raster::image_source::decode(&bytes)
        .map_err(|error| format!("Cannot read image {}: {error}", path.display()))?;
    Ok(PlacedImage { image, coordinates })
}

fn resolve_canvas_image(
    name: &str,
    canvas_id: Option<&str>,
    fake_canvas: Option<&crate::FakeCanvas>,
    canvas_updates: &HashMap<String, String>,
) -> Result<std::path::PathBuf, String> {
    let chosen = canvas_updates.get(name).map(String::as_str).or_else(|| {
        fake_canvas
            .filter(|fc| canvas_id.is_none_or(|id| id == fc.id))
            .map(|fc| fc.image.as_str())
    });
    let path = chosen.ok_or_else(|| format!("Canvas source '{name}' has no fake canvas image"))?;
    let relative = path.strip_prefix("./").unwrap_or(path);
    Ok(std::path::Path::new("render-tests/src/assets").join(relative))
}

fn raster_stub() -> Source {
    Source::Raster(VectorSource {
        tiles: Some(vec!["local://image-source".to_owned()]),
        tile_size: Some(maplibre::raster::image_source::IMAGE_TILE_SIZE),
        ..Default::default()
    })
}

/// Replaces every image and canvas source by a raster source of the same name, and returns the pictures.
pub(crate) fn lower(
    style: &mut Style,
    fake_canvas: Option<&crate::FakeCanvas>,
    canvas_updates: &HashMap<String, String>,
) -> Result<HashMap<String, PlacedImage>, String> {
    let mut images = HashMap::new();
    for (name, source) in &mut style.sources {
        let placed = match source {
            Source::Image(placed) => {
                let relative = placed.url.strip_prefix(IMAGE_URL_PREFIX).ok_or_else(|| {
                    format!("Unsupported image URL in render harness: {}", placed.url)
                })?;
                let path = std::path::Path::new("render-tests/src/assets/image").join(relative);
                read_placed_image(&path, placed.coordinates)?
            }
            Source::Canvas(canvas) => {
                let path = resolve_canvas_image(
                    name,
                    canvas.canvas.as_deref(),
                    fake_canvas,
                    canvas_updates,
                )?;
                read_placed_image(&path, canvas.coordinates)?
            }
            _ => continue,
        };
        images.insert(name.clone(), placed);
        *source = raster_stub();
    }
    Ok(images)
}
