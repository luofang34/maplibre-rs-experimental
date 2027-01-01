//! Uniform layer color evaluation shared across vector tessellation, buffer updates, and paint uploads.

use crate::style::layer::{classify::per_feature_pattern, LayerPaint, StyleLayer, StyleProperty};

/// Whether uniform color for `style_layer` rides inside
/// [`ShaderLayerMetadata`](crate::render::shaders::ShaderLayerMetadata) uniform colour slot (`@location(8)`)
/// instead of binding a separate feature-metadata buffer at Slot 3.
#[inline]
pub(crate) fn uses_layer_metadata_uniform_color(style_layer: &StyleLayer) -> bool {
    matches!(
        style_layer.type_.as_str(),
        "fill" | "line" | "fill-extrusion" | "circle" | "heatmap" | "mesh"
    )
}

/// White with the opacity of a fill that repeats an image, unless the opacity varies by feature.
fn pattern_color(
    opacity: Option<&StyleProperty<f32>>,
    zoom: f64,
    override_opacity: Option<f32>,
) -> Option<[f32; 4]> {
    if opacity.is_some_and(|opacity| !opacity.is_feature_constant()) {
        return None;
    }
    let opacity = override_opacity
        .unwrap_or_else(|| {
            opacity
                .and_then(|opacity| opacity.evaluate_at_zoom(zoom))
                .unwrap_or(1.0)
        })
        .clamp(0.0, 1.0);
    Some([1.0, 1.0, 1.0, opacity])
}

/// Evaluates the uniform RGBA color for `layer` at `zoom` when all features share one color.
pub(crate) fn uniform_color(layer: &StyleLayer, zoom: f64) -> Option<[f32; 4]> {
    uniform_color_with_opacity(layer, zoom, None)
}

/// Evaluates the uniform RGBA color for `layer` at `zoom`, substituting `override_opacity` for the
/// layer's opacity property when provided.
pub(crate) fn uniform_color_with_opacity(
    layer: &StyleLayer,
    zoom: f64,
    override_opacity: Option<f32>,
) -> Option<[f32; 4]> {
    let Some(layer_paint) = layer.paint.as_ref() else {
        return uses_layer_metadata_uniform_color(layer).then_some([0.0, 0.0, 0.0, 1.0]);
    };
    let (color, opacity, override_op) = match layer_paint {
        // A pattern takes only the opacity of the fill.
        LayerPaint::Fill(paint) if paint.fill_pattern.is_some() => {
            // A pattern that varies by feature rides in the feature colours.
            if per_feature_pattern(layer_paint).is_some() {
                return None;
            }
            return pattern_color(paint.fill_opacity.as_ref(), zoom, override_opacity);
        }
        LayerPaint::Fill(paint) => {
            if paint
                .fill_outline_color
                .as_ref()
                .is_some_and(|outline| !outline.is_feature_constant())
            {
                return None;
            }
            (&paint.fill_color, &paint.fill_opacity, override_opacity)
        }
        // A gradient's colour comes from its ramp, so the feature colours carry the length.
        LayerPaint::Line(paint) if paint.line_gradient.is_some() => return None,
        // A pattern that varies by feature rides in the feature colours.
        LayerPaint::Line(paint) if paint.line_pattern.is_some() => {
            if per_feature_pattern(layer_paint).is_some() {
                return None;
            }
            (&paint.line_color, &paint.line_opacity, override_opacity)
        }
        LayerPaint::Line(paint) => (&paint.line_color, &paint.line_opacity, override_opacity),
        LayerPaint::FillExtrusion(paint) if paint.fill_extrusion_pattern.is_some() => {
            if per_feature_pattern(layer_paint).is_some() {
                return None;
            }
            return if paint.has_per_feature_opacity() {
                pattern_color(
                    paint.fill_extrusion_opacity.as_ref(),
                    zoom,
                    override_opacity,
                )
            } else {
                Some([1.0, 1.0, 1.0, 1.0])
            };
        }
        LayerPaint::FillExtrusion(paint) if paint.uses_elevation_color() => return None,
        LayerPaint::FillExtrusion(paint) => {
            let (opacity, ov) = if paint.has_per_feature_opacity() {
                (&paint.fill_extrusion_opacity, override_opacity)
            } else {
                (&None, None)
            };
            (&paint.fill_extrusion_color, opacity, ov)
        }
        LayerPaint::Circle(paint) => {
            if paint.stroke_color_per_feature().is_some() {
                return None;
            }
            (&paint.circle_color, &paint.circle_opacity, override_opacity)
        }
        LayerPaint::Heatmap(_) => return Some([0.0, 0.0, 0.0, 1.0]),
        LayerPaint::Mesh(paint) => {
            let (opacity, ov) = if paint.has_per_feature_opacity() {
                (&paint.mesh_opacity, override_opacity)
            } else {
                (&None, None)
            };
            (&paint.mesh_color, opacity, ov)
        }
        _ => return None,
    };
    if color.as_ref().is_some_and(|v| !v.is_feature_constant())
        || opacity.as_ref().is_some_and(|v| !v.is_feature_constant())
    {
        return None;
    }
    let color = color
        .as_ref()
        .and_then(|v| v.evaluate_at_zoom(zoom))
        .unwrap_or_default();
    let opacity = override_op
        .unwrap_or_else(|| {
            opacity
                .as_ref()
                .and_then(|v| v.evaluate_at_zoom(zoom))
                .unwrap_or(1.0)
        })
        .clamp(0.0, 1.0);
    Some([color.r, color.g, color.b, color.a * opacity])
}

/// Evaluates the uniform RGBA outline color for a non-patterned `fill` layer at `zoom` when
/// fill color, outline color, and opacity are all feature-constant.
pub(crate) fn uniform_outline_color_with_opacity(
    layer: &StyleLayer,
    zoom: f64,
    override_opacity: Option<f32>,
) -> Option<[f32; 4]> {
    if layer.type_ != "fill" {
        return None;
    }
    let fill_rgba = uniform_color_with_opacity(layer, zoom, override_opacity)?;
    let Some(LayerPaint::Fill(paint)) = layer.paint.as_ref() else {
        return Some(fill_rgba);
    };
    if paint.fill_pattern.is_some() {
        return None;
    }
    let Some(outline) = paint.fill_outline_color.as_ref() else {
        return Some(fill_rgba);
    };
    let opacity = override_opacity
        .unwrap_or_else(|| {
            paint
                .fill_opacity
                .as_ref()
                .and_then(|v| v.evaluate_at_zoom(zoom))
                .unwrap_or(1.0)
        })
        .clamp(0.0, 1.0);
    let Some(color) = outline.evaluate_at_zoom(zoom) else {
        return Some([0.0, 0.0, 0.0, 0.0]);
    };
    Some([color.r, color.g, color.b, color.a * opacity])
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn constant_and_zoom_fill_outline_color_unlock_uniform_paint() {
        let outlined: StyleLayer = serde_json::from_value(serde_json::json!({
            "id": "building-top",
            "type": "fill",
            "paint": {
                "fill-color": "#f2eae2",
                "fill-outline-color": ["interpolate", ["linear"], ["zoom"], 13, "#dfdbd7", 16, "#b0aca8"],
                "fill-opacity": 0.5
            }
        }))
        .expect("outlined layer");
        let fill = uniform_color(&outlined, 13.0).expect("uniform fill");
        let outline = uniform_outline_color_with_opacity(&outlined, 13.0, None).expect("outline");
        assert!((fill[3] - 0.5).abs() < 1e-5);
        assert!((outline[3] - 0.5).abs() < 1e-5);
        assert_ne!(fill, outline);

        let outline_z16 =
            uniform_outline_color_with_opacity(&outlined, 16.0, None).expect("outline z16");
        assert_ne!(outline, outline_z16);

        let data_driven: StyleLayer = serde_json::from_value(serde_json::json!({
            "id": "building-dd",
            "type": "fill",
            "paint": {
                "fill-color": "#f2eae2",
                "fill-outline-color": ["get", "outline"]
            }
        }))
        .expect("data-driven layer");
        assert!(uniform_color(&data_driven, 14.0).is_none());
        assert!(uniform_outline_color_with_opacity(&data_driven, 14.0, None).is_none());
    }
}
