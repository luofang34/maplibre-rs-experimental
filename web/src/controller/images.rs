//! Runtime style images, provided-image cache invalidation, SVG rasterization, and
//! `styleimagemissing` event forwarding for [`MapController`].

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use maplibre::{
    event::{ListenerId, MapEvent},
    style::StyleImage,
};
use wasm_bindgen::prelude::*;

use super::{
    flatten, rejected, settle, settle_call, with_controller_handle, ControllerHandle, MapController,
};
use crate::error::{ArgumentError, JSError};

/// Maximum width, height, or SVG raster size accepted from JavaScript callers.
const MAX_IMAGE_DIM: u32 = 4096;

/// Tracks a single FIFO-safe `MapEvent::StyleImageMissing` subscription on the map's event bus.
#[derive(Default)]
pub(crate) struct MissingImageSubscription {
    callback: Rc<RefCell<Option<js_sys::Function>>>,
    listener_id: Rc<Cell<Option<ListenerId>>>,
    attached: Cell<bool>,
}

impl MissingImageSubscription {
    pub(crate) fn set(&self, handle: &ControllerHandle, callback: Option<js_sys::Function>) {
        let Some(callback) = callback else {
            self.callback.borrow_mut().take();
            if self.attached.replace(false) && !handle.is_closed() {
                let listener_id = self.listener_id.clone();
                with_controller_handle!(handle, |h| {
                    drop(h.call(move |map| {
                        if let Some(id) = listener_id.take() {
                            map.remove_event_listener(id);
                        }
                    }));
                });
            }
            return;
        };

        *self.callback.borrow_mut() = Some(callback);
        if self.attached.get() || handle.is_closed() {
            return;
        }
        self.attached.set(true);
        let weak_cb = Rc::downgrade(&self.callback);
        let listener_id = self.listener_id.clone();
        with_controller_handle!(handle, |h| {
            drop(h.call(move |map| {
                let id = map.on_event(move |event| {
                    if let MapEvent::StyleImageMissing { id } = event {
                        // Clone before invoking JS so re-entrant `off`/`remove` cannot borrow-panic.
                        let cb = weak_cb.upgrade().and_then(|slot| slot.borrow().clone());
                        if let Some(cb) = cb {
                            drop(cb.call1(&JsValue::NULL, &JsValue::from_str(id)));
                        }
                    }
                });
                listener_id.set(Some(id));
            }));
        });
    }

    pub(crate) fn clear(&self) {
        self.callback.borrow_mut().take();
        self.attached.set(false);
        self.listener_id.set(None);
    }
}

fn invalid_arg(what: &'static str, message: impl Into<String>) -> JSError {
    ArgumentError::Invalid {
        what,
        source: serde::de::Error::custom(message.into()),
    }
    .into()
}

fn validate_non_empty(what: &'static str, value: &str) -> Result<(), JSError> {
    if value.is_empty() {
        return Err(invalid_arg(what, format!("{what} must not be empty")));
    }
    Ok(())
}

fn validate_pixel_ratio(pixel_ratio: Option<f32>) -> Result<f32, JSError> {
    let ratio = pixel_ratio.unwrap_or(1.0);
    if !ratio.is_finite() || ratio <= 0.0 {
        return Err(invalid_arg(
            "pixelRatio",
            "pixelRatio must be a positive finite number",
        ));
    }
    Ok(ratio)
}

fn validate_rgba_image(
    id: &str,
    width: u32,
    height: u32,
    data: &js_sys::Uint8Array,
    pixel_ratio: Option<f32>,
) -> Result<f32, JSError> {
    validate_non_empty("image id", id)?;
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(invalid_arg(
            "image dimensions",
            format!("width and height must be in 1..={MAX_IMAGE_DIM}"),
        ));
    }
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| invalid_arg("image dimensions", "image byte size overflow"))?;
    let actual = usize::try_from(data.length())
        .map_err(|_| invalid_arg("image data", "image data length overflow"))?;
    if actual != expected {
        return Err(invalid_arg(
            "image data",
            format!("expected {expected} RGBA bytes, got {actual}"),
        ));
    }
    validate_pixel_ratio(pixel_ratio)
}

#[wasm_bindgen]
impl MapController {
    /// Adds or replaces a straight-alpha RGBA style image, as GL JS `addImage`.
    #[wasm_bindgen(js_name = addImage)]
    pub fn add_image(
        &self,
        id: String,
        width: u32,
        height: u32,
        data: js_sys::Uint8Array,
        pixel_ratio: Option<f32>,
        sdf: Option<bool>,
    ) -> js_sys::Promise {
        let ratio = match validate_rgba_image(&id, width, height, &data, pixel_ratio) {
            Ok(ratio) => ratio,
            Err(err) => return rejected(err),
        };
        let image = StyleImage {
            width,
            height,
            data: data.to_vec(),
            pixel_ratio: ratio,
            sdf: sdf.unwrap_or(false),
        };
        settle_call!(self, |map| {
            let _ = map.add_style_image(&id, image)?;
            Ok::<_, JSError>(())
        })
    }

    /// Removes a runtime style image so future requests emit `styleimagemissing` again.
    #[wasm_bindgen(js_name = removeImage)]
    pub fn remove_image(&self, id: String) -> js_sys::Promise {
        settle_call!(self, |map| {
            let _ = map.remove_style_image(&id)?;
            Ok::<_, JSError>(())
        })
    }

    /// Resolves to whether `id` is registered as a runtime style image.
    #[wasm_bindgen(js_name = hasImage)]
    pub fn has_image(&self, id: String) -> js_sys::Promise {
        if self.handle.is_closed() {
            return js_sys::Promise::resolve(&JsValue::FALSE);
        }
        settle_call!(self, |map| Ok::<_, JSError>(
            map.context()?.style.images.contains_key(&id)
        ))
    }

    /// Resolves to all registered runtime style image identifiers in sorted order.
    #[wasm_bindgen(js_name = listImages)]
    pub fn list_images(&self) -> js_sys::Promise {
        if self.handle.is_closed() {
            return js_sys::Promise::resolve(&JsValue::from(js_sys::Array::new()));
        }
        settle_call!(self, |map| {
            let mut ids: Vec<String> = map.context()?.style.images.keys().cloned().collect();
            ids.sort();
            Ok::<_, JSError>(ids)
        })
    }

    /// Forgets cached provided images under `namespace` and resolves to the count of re-requested
    /// tiles.
    #[wasm_bindgen(js_name = invalidateProvidedImages)]
    pub fn invalidate_provided_images(&self, namespace: String) -> js_sys::Promise {
        if self.handle.is_closed() {
            return js_sys::Promise::resolve(&JsValue::from_f64(0.0));
        }
        settle_call!(self, |map| Ok::<_, JSError>(
            map.invalidate_provided_images(&namespace)
        ))
    }

    /// Rasterizes an SVG document into a style image and registers it under `id`.
    #[cfg(feature = "svg-sprites")]
    #[wasm_bindgen(js_name = registerSvgImage)]
    pub fn register_svg_image(
        &self,
        id: String,
        svg: String,
        size: u32,
        pixel_ratio: Option<f32>,
        sdf: Option<bool>,
    ) -> js_sys::Promise {
        if let Err(err) =
            validate_non_empty("image id", &id).and_then(|()| validate_non_empty("svg", &svg))
        {
            return rejected(err);
        }
        if size == 0 || size > MAX_IMAGE_DIM {
            return rejected(invalid_arg(
                "svg size",
                format!("svg size must be in 1..={MAX_IMAGE_DIM}"),
            ));
        }
        let ratio = match validate_pixel_ratio(pixel_ratio) {
            Ok(ratio) => ratio,
            Err(err) => return rejected(err),
        };
        let opts = maplibre::sdf::svg::SvgSpriteOptions {
            size: Some(size),
            sdf: sdf.unwrap_or(false),
            stretch: None,
        };
        let image = match maplibre::sdf::svg::rasterize_svg(&svg, ratio, &opts) {
            Ok(image) => image,
            Err(err) => return rejected(invalid_arg("svg image", err.to_string())),
        };
        settle_call!(self, |map| {
            let _ = map.add_style_image(&id, image)?;
            Ok::<_, JSError>(())
        })
    }

    /// Subscribes to `MapEvent::StyleImageMissing` ids; `null`/`undefined` detaches the listener.
    #[wasm_bindgen(js_name = setStyleImageMissingListener)]
    pub fn set_style_image_missing_listener(&self, callback: Option<js_sys::Function>) {
        self.missing_images.set(&self.handle, callback);
    }
}
