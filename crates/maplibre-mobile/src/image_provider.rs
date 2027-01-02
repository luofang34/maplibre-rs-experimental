//! UniFFI callback interface adapting host dynamic sprite providers to [`StyleImageProvider`].

use maplibre_ffi::{
    ImageProviderError, ImageRequest, ImageResolution, ProvideFuture, ProvidedImage, StyleImage,
    StyleImageProvider,
};

/// Straight-alpha RGBA8 sprite returned on demand by a [`MobileImageProvider`].
#[derive(Clone, Debug, uniffi::Record)]
pub struct ProvidedSpriteImage {
    /// Width in physical pixels (must be > 0).
    pub width: u32,
    /// Height in physical pixels (must be > 0).
    pub height: u32,
    /// Tightly packed straight-alpha RGBA8 bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
    /// Device pixels per layout pixel (must be finite and > 0).
    pub pixel_ratio: f32,
    /// Whether the alpha channel encodes a signed distance field tinted by `icon-color`.
    pub sdf: bool,
    /// Optional anchor X coordinate in image pixels from the left edge.
    pub anchor_x: Option<f32>,
    /// Optional anchor Y coordinate in image pixels from the top edge.
    pub anchor_y: Option<f32>,
}

/// Result returned by [`MobileImageProvider::provide_image`] for one icon ID.
#[derive(Clone, Debug, uniffi::Enum)]
pub enum ProvidedImageOutcome {
    /// The provider generated the sprite image.
    Ready {
        /// Generated sprite image payload.
        image: ProvidedSpriteImage,
    },
    /// The ID is valid but intentionally has no sprite; the style fallback is kept and cached.
    Absent,
    /// The sprite cannot be generated right now and should be retried on a future tile request.
    Unavailable {
        /// Human-readable reason the image is temporarily unavailable.
        reason: String,
    },
    /// The sprite cannot be generated for this ID; cached until the namespace is invalidated.
    Failed {
        /// Human-readable failure description.
        reason: String,
    },
}

/// Thread-safe host callback generating `namespace:<id>` images inside tile worker threads.
#[uniffi::export(callback_interface)]
pub trait MobileImageProvider: Send + Sync + 'static {
    /// Produces the sprite for `id` (with the `namespace:` prefix already stripped) at `pixel_ratio`.
    fn provide_image(&self, id: String, pixel_ratio: f32) -> ProvidedImageOutcome;
}

pub(crate) struct MobileProviderAdapter {
    generation: String,
    provider: Box<dyn MobileImageProvider>,
}

impl MobileProviderAdapter {
    pub(crate) fn new(generation: String, provider: Box<dyn MobileImageProvider>) -> Self {
        Self {
            generation,
            provider,
        }
    }

    fn convert(outcome: ProvidedImageOutcome) -> Result<ImageResolution, ImageProviderError> {
        match outcome {
            ProvidedImageOutcome::Ready { image } => {
                if image.width == 0 || image.height == 0 {
                    return Err(ImageProviderError::Failed(
                        "provided image has zero dimensions".to_owned(),
                    ));
                }
                if !image.pixel_ratio.is_finite() || image.pixel_ratio <= 0.0 {
                    return Err(ImageProviderError::Failed(
                        "provided image has invalid pixel_ratio".to_owned(),
                    ));
                }
                let expected = (image.width as usize)
                    .checked_mul(image.height as usize)
                    .and_then(|px| px.checked_mul(4))
                    .ok_or_else(|| {
                        ImageProviderError::Failed("provided image dimensions overflow".to_owned())
                    })?;
                if image.rgba.len() != expected {
                    return Err(ImageProviderError::Failed(format!(
                        "provided image rgba length {} does not match expected {expected}",
                        image.rgba.len()
                    )));
                }
                let anchor = match (image.anchor_x, image.anchor_y) {
                    (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some([x, y]),
                    _ => None,
                };
                Ok(ImageResolution::Image(ProvidedImage {
                    image: StyleImage {
                        width: image.width,
                        height: image.height,
                        data: image.rgba,
                        pixel_ratio: image.pixel_ratio,
                        sdf: image.sdf,
                    },
                    anchor,
                    sdf: image.sdf,
                    stretch: None,
                }))
            }
            ProvidedImageOutcome::Absent => Ok(ImageResolution::Absent),
            ProvidedImageOutcome::Unavailable { reason } => {
                Err(ImageProviderError::Unavailable(reason))
            }
            ProvidedImageOutcome::Failed { reason } => Err(ImageProviderError::Failed(reason)),
        }
    }
}

impl StyleImageProvider for MobileProviderAdapter {
    fn generation(&self) -> String {
        self.generation.clone()
    }

    fn provide(&self, request: ImageRequest) -> ProvideFuture<'_> {
        Box::pin(async move {
            let outcome = self
                .provider
                .provide_image(request.id, request.pixel_ratio);
            Self::convert(outcome)
        })
    }
}
