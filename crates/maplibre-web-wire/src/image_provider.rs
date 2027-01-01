//! Image providers written in JavaScript. A single-threaded build runs labels' providers in
//! its tile workers, each with its own copy of the module, so a host hands the workers a
//! JavaScript module that registers its providers there (see `imageProviderModules` of
//! `startMapLibre`).

use std::sync::Arc;

use js_sys::{Function, Promise, Reflect, Uint8Array};
use maplibre::{
    sdf::assets::{
        IconStretch, ImageProviderError, ImageRequest, ImageResolution, ProvideFuture,
        ProvidedImage, StyleImageProvider,
    },
    style::StyleImage,
};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// A JavaScript function `(id, pixelRatio) => image | Promise<image>`.
///
/// An image is `{width, height, data, pixelRatio?, anchor?, sdf?, stretchX?, stretchY?, content?}`
/// with `data` straight-alpha RGBA bytes and `anchor` an `[x, y]` in image pixels; `null`,
/// `undefined` or `{status: "absent"}` has no image; `{status: "unavailable" | "failed", reason?}`
/// is temporarily unavailable or failed.
struct JsImageProvider {
    draw: Function,
    generation: String,
}

// SAFETY: this module is built without atomics, so it runs on one thread and the function is
// never reached from another.
#[expect(
    unsafe_code,
    reason = "single-threaded wasm build never sends JsImageProvider across threads"
)]
unsafe impl Send for JsImageProvider {}
// SAFETY: as for `Send`.
#[expect(
    unsafe_code,
    reason = "single-threaded wasm build never shares JsImageProvider across threads"
)]
unsafe impl Sync for JsImageProvider {}

impl StyleImageProvider for JsImageProvider {
    fn generation(&self) -> String {
        self.generation.clone()
    }

    fn provide(&self, request: ImageRequest) -> ProvideFuture<'_> {
        Box::pin(async move { self.answer(&request).await })
    }
}

fn describe(error: &JsValue) -> String {
    error
        .as_string()
        .or_else(|| {
            Reflect::get(error, &"message".into())
                .ok()
                .and_then(|message| message.as_string())
        })
        .unwrap_or_else(|| "js error".to_owned())
}

fn field(value: &JsValue, name: &str) -> JsValue {
    Reflect::get(value, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

fn parse_sdf(value: &JsValue) -> Result<bool, ImageProviderError> {
    let raw = field(value, "sdf");
    if raw.is_undefined() || raw.is_null() {
        return Ok(false);
    }
    raw.as_bool()
        .ok_or_else(|| ImageProviderError::Failed("sdf is not a boolean".to_owned()))
}

fn parse_stretch_ranges(
    value: &JsValue,
    name: &str,
    limit: u32,
) -> Result<Vec<[f32; 2]>, ImageProviderError> {
    let raw = field(value, name);
    if raw.is_undefined() || raw.is_null() {
        return Ok(Vec::new());
    }
    if !js_sys::Array::is_array(&raw) {
        return Err(ImageProviderError::Failed(format!(
            "{name} is not an array"
        )));
    }
    let items = js_sys::Array::from(&raw);
    let max = f64::from(limit);
    let mut prev_end = 0.0_f64;
    let mut ranges = Vec::with_capacity(items.length() as usize);
    for idx in 0..items.length() {
        let entry = items.get(idx);
        if !js_sys::Array::is_array(&entry) {
            return Err(ImageProviderError::Failed(format!(
                "{name}[{idx}] is not a [start, end] pair"
            )));
        }
        let pair = js_sys::Array::from(&entry);
        if pair.length() != 2 {
            return Err(ImageProviderError::Failed(format!(
                "{name}[{idx}] must have 2 elements"
            )));
        }
        let (Some(start), Some(end)) = (pair.get(0).as_f64(), pair.get(1).as_f64()) else {
            return Err(ImageProviderError::Failed(format!(
                "{name}[{idx}] elements must be numbers"
            )));
        };
        if !start.is_finite() || !end.is_finite() || start < prev_end || start > end || end > max {
            return Err(ImageProviderError::Failed(format!(
                "{name}[{idx}] is outside valid range [0, {limit}] or overlaps"
            )));
        }
        prev_end = end;
        ranges.push([start as f32, end as f32]);
    }
    Ok(ranges)
}

fn parse_content(
    value: &JsValue,
    width: u32,
    height: u32,
) -> Result<Option<[f32; 4]>, ImageProviderError> {
    let raw = field(value, "content");
    if raw.is_undefined() || raw.is_null() {
        return Ok(None);
    }
    if !js_sys::Array::is_array(&raw) {
        return Err(ImageProviderError::Failed(
            "content is not an array".to_owned(),
        ));
    }
    let rect = js_sys::Array::from(&raw);
    if rect.length() != 4 {
        return Err(ImageProviderError::Failed(
            "content must have 4 elements".to_owned(),
        ));
    }
    let (Some(left), Some(top), Some(right), Some(bottom)) = (
        rect.get(0).as_f64(),
        rect.get(1).as_f64(),
        rect.get(2).as_f64(),
        rect.get(3).as_f64(),
    ) else {
        return Err(ImageProviderError::Failed(
            "content elements must be numbers".to_owned(),
        ));
    };
    let finite = left.is_finite() && top.is_finite() && right.is_finite() && bottom.is_finite();
    if !finite
        || left < 0.0
        || top < 0.0
        || left > right
        || top > bottom
        || right > f64::from(width)
        || bottom > f64::from(height)
    {
        return Err(ImageProviderError::Failed(
            "content bounds are outside the image or inverted".to_owned(),
        ));
    }
    Ok(Some([left as f32, top as f32, right as f32, bottom as f32]))
}

fn parse_stretch(
    value: &JsValue,
    width: u32,
    height: u32,
) -> Result<Option<IconStretch>, ImageProviderError> {
    let stretch_x = parse_stretch_ranges(value, "stretchX", width)?;
    let stretch_y = parse_stretch_ranges(value, "stretchY", height)?;
    let content = parse_content(value, width, height)?;
    if stretch_x.is_empty() && stretch_y.is_empty() && content.is_none() {
        return Ok(None);
    }
    Ok(Some(IconStretch {
        stretch_x,
        stretch_y,
        content,
        text_fit_width: None,
        text_fit_height: None,
    }))
}

impl JsImageProvider {
    async fn answer(&self, request: &ImageRequest) -> Result<ImageResolution, ImageProviderError> {
        let failed = |error: &JsValue| ImageProviderError::Failed(describe(error));
        let mut value = self
            .draw
            .call2(
                &JsValue::NULL,
                &JsValue::from_str(&request.id),
                &JsValue::from_f64(f64::from(request.pixel_ratio)),
            )
            .map_err(|error| failed(&error))?;
        if let Some(promise) = value.dyn_ref::<Promise>() {
            value = JsFuture::from(promise.clone())
                .await
                .map_err(|error| failed(&error))?;
        }
        image(&value, request.pixel_ratio)
    }
}

/// What a provider function's answer says.
fn image(value: &JsValue, pixel_ratio: f32) -> Result<ImageResolution, ImageProviderError> {
    if value.is_null() || value.is_undefined() {
        return Ok(ImageResolution::Absent);
    }
    let reason = || {
        field(value, "reason")
            .as_string()
            .unwrap_or_else(|| "no reason given".to_owned())
    };
    match field(value, "status").as_string().as_deref() {
        None | Some("ready") => {}
        Some("absent") => return Ok(ImageResolution::Absent),
        Some("unavailable") => return Err(ImageProviderError::Unavailable(reason())),
        Some(_) => return Err(ImageProviderError::Failed(reason())),
    }
    let size = |name| {
        field(value, name)
            .as_f64()
            .filter(|size| size.fract() == 0.0 && (1.0..=4096.0).contains(size))
            .map(|size| size as u32)
            .ok_or_else(|| ImageProviderError::Failed(format!("{name} is not a pixel count")))
    };
    let (width, height) = (size("width")?, size("height")?);
    let data = field(value, "data");
    if !(data.is_instance_of::<Uint8Array>() || data.is_instance_of::<js_sys::Uint8ClampedArray>())
    {
        return Err(ImageProviderError::Failed(
            "data is not a Uint8Array or Uint8ClampedArray".to_owned(),
        ));
    }
    let anchor = field(value, "anchor");
    let anchor = js_sys::Array::is_array(&anchor)
        .then(|| {
            let anchor = js_sys::Array::from(&anchor);
            Some([
                anchor.get(0).as_f64()? as f32,
                anchor.get(1).as_f64()? as f32,
            ])
        })
        .flatten();
    let sdf = parse_sdf(value)?;
    let stretch = parse_stretch(value, width, height)?;
    Ok(ImageResolution::Image(ProvidedImage {
        image: StyleImage {
            width,
            height,
            data: Uint8Array::new(&data).to_vec(),
            pixel_ratio: field(value, "pixelRatio")
                .as_f64()
                .map_or(pixel_ratio, |ratio| ratio as f32),
            sdf,
        },
        anchor,
        sdf,
        stretch,
    }))
}

/// Makes `draw` the provider of the images named `namespace:…` in this copy of the module:
/// in a tile worker of a single-threaded build, the one that lays labels out. `generation`
/// names the resources the images come from; images made under another are not reused.
pub fn register_image_provider(namespace: &str, generation: &str, draw: Function) {
    crate::kernel::image_providers().register(
        namespace,
        Arc::new(JsImageProvider {
            draw,
            generation: generation.to_owned(),
        }),
    );
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests;
