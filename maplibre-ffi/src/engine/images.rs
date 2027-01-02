//! Static style images, missing-image polling, and dynamic on-demand [`StyleImageProvider`]s.

use std::sync::Arc;

use maplibre::{sdf::assets::StyleImageProvider, style::StyleImage};

use super::MapEngine;
use crate::types::FfiError;

impl MapEngine {
    /// Drains deduplicated icon IDs reported via `MapEvent::StyleImageMissing`.
    pub fn drain_missing_images(&self) -> Result<Vec<String>, FfiError> {
        let mut queue = self
            .missing_images
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(std::mem::take(&mut *queue))
    }

    /// Adds or replaces a named sprite/icon image from straight-alpha RGBA8 pixels.
    pub fn add_image_rgba8(
        &self,
        image_id: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
        pixel_ratio: f32,
        sdf: bool,
    ) -> Result<(), FfiError> {
        if width == 0 || height == 0 {
            return Err(FfiError::InvalidSize { width, height });
        }
        if !pixel_ratio.is_finite() {
            return Err(FfiError::InvalidNumber("pixel_ratio"));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(FfiError::InvalidSize { width, height })?;
        if rgba.len() != expected {
            return Err(FfiError::InvalidBufferLength {
                expected,
                actual: rgba.len(),
            });
        }
        let ratio = if pixel_ratio > 0.0 { pixel_ratio } else { 1.0 };
        let id = image_id.to_owned();
        let image = StyleImage {
            width,
            height,
            data: rgba.to_vec(),
            pixel_ratio: ratio,
            sdf,
        };
        self.runtime.handle().call_blocking(move |map| {
            map.mutate_style(|style| Ok(style.add_image(&id, image)))
                .map(|_| ())
                .map_err(FfiError::from)
        })??;
        Ok(())
    }

    /// Registers a [`StyleImageProvider`] for `namespace:<id>` icons resolved inside tile workers
    /// without mutating the map style or triggering vector/symbol tile reloads.
    pub fn register_image_provider(
        &self,
        namespace: &str,
        provider: Arc<dyn StyleImageProvider>,
    ) -> Result<bool, FfiError> {
        let ns = namespace.to_owned();
        Ok(self.runtime.handle().call_blocking(move |map| {
            let Some(providers) = map.image_providers() else {
                return false;
            };
            providers.register(&ns, provider);
            true
        })?)
    }

    /// Forgets cached images under `namespace` and re-requests tiles that drew one.
    pub fn invalidate_provided_images(&self, namespace: &str) -> Result<usize, FfiError> {
        let ns = namespace.to_owned();
        Ok(self
            .runtime
            .handle()
            .call_blocking(move |map| map.invalidate_provided_images(&ns))?)
    }
}
