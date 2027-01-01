//! Pluggable upload-atomicity policy for volumetric and elevated overlay vector layers.

use std::sync::Arc;

use crate::style::layer::{LayerPaint, StyleLayer};

/// Decides whether a style layer must upload atomically once volumetric layers begin on a tile.
pub trait VolumetricLayerPolicy: Send + Sync + 'static {
    /// Returns `true` if `style_layer` participates in atomic per-tile volumetric uploads.
    fn requires_atomic_tile_upload(&self, style_layer: &StyleLayer) -> bool;
}

/// `World` resource storing the active [`VolumetricLayerPolicy`].
pub struct VolumetricLayerPolicyHook(pub Arc<dyn VolumetricLayerPolicy>);

/// Default policy treating translucent extrusions, elevated lines, and overlays as atomic.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultVolumetricLayerPolicy;

impl VolumetricLayerPolicy for DefaultVolumetricLayerPolicy {
    fn requires_atomic_tile_upload(&self, style_layer: &StyleLayer) -> bool {
        matches!(
            &style_layer.paint,
            Some(LayerPaint::FillExtrusion(p)) if p.fill_extrusion_translucent == Some(true)
        ) || matches!(
            crate::vector::structures::kind(style_layer),
            Some(
                crate::vector::structures::StructureKind::ElevatedLine
                    | crate::vector::structures::StructureKind::Overlay
            )
        )
    }
}

pub(super) static DEFAULT_VOLUMETRIC_LAYER_POLICY: DefaultVolumetricLayerPolicy =
    DefaultVolumetricLayerPolicy;

#[cfg(test)]
mod tests {
    use super::{DefaultVolumetricLayerPolicy, VolumetricLayerPolicy};
    use crate::style::layer::{FillExtrusionPaint, LayerPaint, StyleLayer};

    struct DenyAllPolicy;

    impl VolumetricLayerPolicy for DenyAllPolicy {
        fn requires_atomic_tile_upload(&self, _style_layer: &StyleLayer) -> bool {
            false
        }
    }

    #[test]
    fn default_and_custom_volumetric_layer_policies() {
        let mut layer = StyleLayer {
            id: "zone".to_owned(),
            type_: "fill-extrusion".to_owned(),
            ..StyleLayer::default()
        };
        layer.paint = Some(LayerPaint::FillExtrusion(FillExtrusionPaint {
            fill_extrusion_translucent: Some(true),
            ..FillExtrusionPaint::default()
        }));
        assert!(DefaultVolumetricLayerPolicy.requires_atomic_tile_upload(&layer));
        assert!(!DenyAllPolicy.requires_atomic_tile_upload(&layer));
    }
}
