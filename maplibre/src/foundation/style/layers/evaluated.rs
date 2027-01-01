//! Frame-scoped evaluated layer paint properties with `Arc` reuse across unchanged frames.

use std::sync::Arc;

use crate::{
    coords::ZoomLevel,
    style::{
        layer::{layer_translate_pixels, LayerPaint, StyleLayer},
        paint_transitions::{
            uniform_color_with_transitions, uniform_outline_color_with_transitions,
            PaintTransitionState, TrackedPaintProp,
        },
    },
};

/// Evaluated scalar and color paint parameters shared across tiles for one style layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EvaluatedLayer {
    pub(crate) visible: bool,
    pub(crate) opacity: f32,
    pub(crate) uniform_color: Option<[f32; 4]>,
    pub(crate) uniform_outline_color: Option<[f32; 4]>,
    pub(crate) line_width: f32,
    pub(crate) extrusion_opacity: f32,
    pub(crate) extrusion_ao_intensity: f32,
    pub(crate) extrusion_ao_radius: f32,
    pub(crate) extrusion_height_blend: f32,
    pub(crate) extrusion_base_blend: f32,
    /// Screen-pixel translation in map axes (`[x, y]`).
    pub(crate) translate_px: [f32; 2],
    /// Whether this layer carries a `*-translate` property requiring per-tile-zoom scaling.
    pub(crate) has_translate: bool,
}

#[inline]
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

#[inline]
pub(crate) fn layer_has_translate(paint: Option<&LayerPaint>) -> bool {
    match paint {
        Some(LayerPaint::Fill(p)) => p.fill_translate.is_some(),
        Some(LayerPaint::Line(p)) => p.line_translate.is_some(),
        Some(LayerPaint::Circle(p)) => p.circle_translate.is_some(),
        Some(LayerPaint::FillExtrusion(p)) => p.fill_extrusion_translate.is_some(),
        Some(LayerPaint::Mesh(p)) => p.mesh_translate.is_some(),
        _ => false,
    }
}

fn evaluate_extrusion_fields(
    layer: &StyleLayer,
    zoom: f64,
    extrusion_override: Option<f32>,
) -> (f32, f32, f32, f32, f32) {
    match &layer.paint {
        Some(LayerPaint::FillExtrusion(paint)) => {
            let is_translucent = paint.fill_extrusion_translucent == Some(true);
            let per_feature_opacity = !is_translucent && paint.has_per_feature_opacity();
            let opacity = if is_translucent {
                1.0
            } else if per_feature_opacity {
                extrusion_override.unwrap_or(1.0).clamp(0.0, 1.0)
            } else {
                extrusion_override
                    .unwrap_or_else(|| {
                        paint
                            .fill_extrusion_opacity
                            .as_ref()
                            .and_then(|o| o.evaluate_at_zoom(zoom))
                            .unwrap_or(1.0)
                    })
                    .clamp(0.0, 1.0)
            };
            let height_blend = paint
                .fill_extrusion_height
                .as_ref()
                .and_then(|h| h.zoom_interpolation_factor(zoom))
                .map_or(0.0, |factor| finite_or(1.0 + factor, 0.0));
            let base_blend = paint
                .fill_extrusion_base
                .as_ref()
                .and_then(|b| b.zoom_interpolation_factor(zoom))
                .map_or(0.0, |factor| finite_or(1.0 + factor, 0.0));
            (
                finite_or(opacity, 1.0),
                finite_or(paint.ambient_occlusion_intensity_at(zoom), 0.0),
                finite_or(paint.ambient_occlusion_radius_at(zoom), 3.0),
                height_blend,
                base_blend,
            )
        }
        None if layer.type_ == "fill-extrusion" => (
            finite_or(extrusion_override.unwrap_or(1.0).clamp(0.0, 1.0), 1.0),
            0.0,
            3.0,
            0.0,
            0.0,
        ),
        _ => (1.0, 0.0, 0.0, 0.0, 0.0),
    }
}

impl EvaluatedLayer {
    /// Evaluates `layer`'s per-layer paint properties once for `(zoom, bearing, transitions)`.
    pub(crate) fn evaluate(
        layer: &StyleLayer,
        zoom: f64,
        bearing: f64,
        transitions: Option<&PaintTransitionState>,
    ) -> Self {
        let visible = layer.is_visible_at(zoom);
        let uniform_color = uniform_color_with_transitions(layer, zoom, transitions)
            .map(|c| c.map(|v| finite_or(v, 0.0)));
        let uniform_outline_color =
            uniform_outline_color_with_transitions(layer, zoom, transitions)
                .map(|c| c.map(|v| finite_or(v, 0.0)));
        let has_translate = layer_has_translate(layer.paint.as_ref());
        let translate_px = if has_translate {
            let [tx, ty] = layer_translate_pixels(layer.paint.as_ref(), zoom, bearing);
            [finite_or(tx as f32, 0.0), finite_or(ty as f32, 0.0)]
        } else {
            [0.0, 0.0]
        };
        let line_width = match &layer.paint {
            Some(LayerPaint::Line(paint)) => paint
                .line_width
                .as_ref()
                .and_then(|w| w.evaluate_at_zoom(zoom))
                .map_or(1.0, |w| finite_or(w, 1.0)),
            _ => 1.0,
        };
        let opacity = layer
            .paint
            .as_ref()
            .and_then(LayerPaint::opacity)
            .and_then(|prop| prop.evaluate_at_zoom(zoom))
            .map_or(1.0, |op| finite_or(op, 1.0).clamp(0.0, 1.0));
        let extrusion_override = transitions
            .and_then(|t| t.get(layer.layer_id(), TrackedPaintProp::FillExtrusionOpacity));
        let (
            extrusion_opacity,
            extrusion_ao_intensity,
            extrusion_ao_radius,
            extrusion_height_blend,
            extrusion_base_blend,
        ) = evaluate_extrusion_fields(layer, zoom, extrusion_override);
        Self {
            visible,
            opacity,
            uniform_color,
            uniform_outline_color,
            line_width,
            extrusion_opacity,
            extrusion_ao_intensity,
            extrusion_ao_radius,
            extrusion_height_blend,
            extrusion_base_blend,
            translate_px,
            has_translate,
        }
    }

    /// Converts screen-pixel translation into tile coordinates for `tile_zoom` at `view_zoom`.
    #[inline]
    pub(crate) fn translate_tile_units(&self, tile_zoom: ZoomLevel, view_zoom: f32) -> [f32; 2] {
        if !self.has_translate {
            return [0.0, 0.0];
        }
        let pixels_to_tile_units = 8.0 * 2.0_f32.powf(f32::from(u8::from(tile_zoom)) - view_zoom);
        [
            self.translate_px[0] * pixels_to_tile_units,
            self.translate_px[1] * pixels_to_tile_units,
        ]
    }
}

/// Dense per-layer table reusing existing `Arc<EvaluatedLayer>` instances when newly evaluated
/// values equal the previous frame's snapshot.
#[derive(Default)]
pub(crate) struct EvaluatedLayerTable {
    style_rev: Option<u64>,
    last_zoom_bits: u32,
    last_bearing_bits: u32,
    last_transition_rev: u64,
    frame_gen: u64,
    has_eval: bool,
    entries: Vec<Option<Arc<EvaluatedLayer>>>,
    entry_gens: Vec<u64>,
}

impl EvaluatedLayerTable {
    /// Marks the start of a frame pass, keeping existing allocated `Arc` entries for pointer
    /// reuse while invalidating per-frame generation stamps when frame inputs changed.
    pub(crate) fn begin_frame(
        &mut self,
        style_rev: Option<u64>,
        zoom: f32,
        bearing: f32,
        transition_rev: u64,
    ) {
        let zoom_bits = zoom.to_bits();
        let bearing_bits = bearing.to_bits();
        let changed = !self.has_eval
            || style_rev.is_none()
            || self.style_rev != style_rev
            || self.last_zoom_bits != zoom_bits
            || self.last_bearing_bits != bearing_bits
            || self.last_transition_rev != transition_rev;
        if changed {
            self.frame_gen = self.frame_gen.wrapping_add(1);
            if self.frame_gen == 0 {
                self.entry_gens.fill(0);
                self.frame_gen = 1;
            }
            self.style_rev = style_rev;
            self.last_zoom_bits = zoom_bits;
            self.last_bearing_bits = bearing_bits;
            self.last_transition_rev = transition_rev;
            self.has_eval = true;
        }
    }

    /// Returns the cached `Arc<EvaluatedLayer>` for `layer`, re-evaluating at most once per frame
    /// and reusing the existing `Arc` when the evaluated struct equals the previous one.
    pub(crate) fn get_or_eval(
        &mut self,
        layer: &StyleLayer,
        zoom: f64,
        bearing: f64,
        transitions: Option<&PaintTransitionState>,
    ) -> Arc<EvaluatedLayer> {
        let idx = layer.index as usize;
        if self.entry_gens.get(idx).copied() == Some(self.frame_gen)
            && self.frame_gen != 0
            && let Some(Some(existing)) = self.entries.get(idx)
        {
            return Arc::clone(existing);
        }
        let next = EvaluatedLayer::evaluate(layer, zoom, bearing, transitions);
        let arc = if let Some(Some(existing)) = self.entries.get(idx)
            && **existing == next
        {
            Arc::clone(existing)
        } else {
            Arc::new(next)
        };
        if idx < 4096 {
            if idx >= self.entries.len() {
                self.entries.resize(idx + 1, None);
                self.entry_gens.resize(idx + 1, 0);
            }
            if let Some(slot) = self.entries.get_mut(idx) {
                *slot = Some(Arc::clone(&arc));
            }
            if let Some(gen_slot) = self.entry_gens.get_mut(idx) {
                *gen_slot = self.frame_gen;
            }
        }
        arc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_reuses_arc_when_evaluated_paint_is_unchanged() -> Result<(), serde_json::Error> {
        let layer: StyleLayer = serde_json::from_value(serde_json::json!({
            "id": "buildings",
            "type": "fill-extrusion",
            "minzoom": 10,
            "paint": {
                "fill-extrusion-color": "#336699",
                "fill-extrusion-opacity": 0.8
            }
        }))?;
        let mut table = EvaluatedLayerTable::default();
        table.begin_frame(Some(1), 14.0, 0.0, 0);
        let first = table.get_or_eval(&layer, 14.0, 0.0, None);
        let same_frame = table.get_or_eval(&layer, 14.0, 0.0, None);
        assert!(Arc::ptr_eq(&first, &same_frame));

        table.begin_frame(Some(1), 14.5, 0.0, 0);
        let zoomed = table.get_or_eval(&layer, 14.5, 0.0, None);
        assert!(Arc::ptr_eq(&first, &zoomed));
        assert!(!zoomed.has_translate);
        assert_eq!(
            zoomed.translate_tile_units(ZoomLevel::new(14), 14.5),
            [0.0, 0.0]
        );

        let changed: StyleLayer = serde_json::from_value(serde_json::json!({
            "id": "buildings",
            "type": "fill-extrusion",
            "minzoom": 10,
            "paint": {
                "fill-extrusion-color": "#996633",
                "fill-extrusion-opacity": 0.5
            }
        }))?;
        table.begin_frame(Some(2), 14.5, 0.0, 0);
        let updated = table.get_or_eval(&changed, 14.5, 0.0, None);
        assert!(!Arc::ptr_eq(&first, &updated));
        assert_ne!(first.uniform_color, updated.uniform_color);
        assert!((updated.extrusion_opacity - 0.5).abs() < 1e-6);
        Ok(())
    }
}
