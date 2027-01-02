//! Domain-specific [`ShaderLayerMetadata`] builders for vector layers.

use crate::{
    render::shaders::{
        CircleLayerMetadata, ExtrusionLayerMetadata, FillLayerMetadata, HeatmapLayerMetadata,
        LineLayerMetadata, ShaderLayerMetadata,
    },
    style::{
        circle::{CirclePaint, CirclePitchAlignment, CirclePitchScale},
        evaluated::EvaluatedLayer,
        layer::{FillExtrusionPaint, LayerPaint, LinePaint, StyleLayer},
        light::ExtrusionLight,
    },
    vector::uniform_paint::uses_layer_metadata_uniform_color,
};

pub(super) fn build_layer_metadata(
    style_layer: &StyleLayer,
    translate: [f32; 2],
    zoom: f32,
    light: ExtrusionLight,
    evaluated: &EvaluatedLayer,
) -> ShaderLayerMetadata {
    let uniform_color = if uses_layer_metadata_uniform_color(style_layer) {
        evaluated.uniform_color.unwrap_or([0.0, 0.0, 0.0, 1.0])
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let z_index = style_layer.index as f32;
    let zoom_f64 = f64::from(zoom);
    match &style_layer.paint {
        Some(LayerPaint::Heatmap(paint)) => HeatmapLayerMetadata {
            z_index,
            radius: if paint.radius_per_feature() {
                1.0
            } else {
                paint.radius_at(zoom_f64)
            },
            translate,
            _pad0: [0.0; 4],
            heatmap_params: [paint.intensity_at(zoom_f64), 1.0, 0.0, 0.0],
            _pad1: [0.0; 4],
            uniform_color,
        }
        .into(),
        Some(LayerPaint::Line(paint)) => line_layer_metadata(
            style_layer,
            z_index,
            evaluated.line_width,
            translate,
            zoom_f64,
            Some(paint),
            uniform_color,
        ),
        None if style_layer.type_ == "line" => line_layer_metadata(
            style_layer,
            z_index,
            evaluated.line_width,
            translate,
            zoom_f64,
            None,
            uniform_color,
        ),
        Some(LayerPaint::Circle(paint)) => {
            circle_layer_metadata(z_index, translate, zoom_f64, paint, uniform_color)
        }
        None if style_layer.type_ == "circle" => CircleLayerMetadata {
            z_index,
            _pad0: 0.0,
            translate,
            stroke_color: [0.0, 0.0, 0.0, 1.0],
            circle_params: [1.0, 1.0, 0.0],
            zero_dyn_radius: 0,
            circle_flags: [1.0, 0.0, translate[0], translate[1]],
            uniform_color,
        }
        .into(),
        Some(LayerPaint::FillExtrusion(paint)) => {
            extrusion_layer_metadata(paint, translate, light, evaluated, uniform_color)
        }
        None if style_layer.type_ == "fill-extrusion" => {
            default_extrusion_layer_metadata(translate, light, evaluated, uniform_color)
        }
        _ => fill_layer_metadata(style_layer, z_index, translate, evaluated, uniform_color),
    }
}

fn fill_layer_metadata(
    style_layer: &StyleLayer,
    z_index: f32,
    translate: [f32; 2],
    evaluated: &EvaluatedLayer,
    uniform_color: [f32; 4],
) -> ShaderLayerMetadata {
    let mut meta = FillLayerMetadata::new(z_index, translate);
    meta.uniform_color = uniform_color;
    if uses_layer_metadata_uniform_color(style_layer) && style_layer.type_ == "fill" {
        if let Some(outline) = evaluated.uniform_outline_color.or(evaluated.uniform_color) {
            meta.outline_color = outline;
        }
    }
    meta.into()
}

fn line_layer_metadata(
    style_layer: &StyleLayer,
    z_index: f32,
    line_width: f32,
    translate: [f32; 2],
    zoom_f64: f64,
    paint: Option<&LinePaint>,
    uniform_color: [f32; 4],
) -> ShaderLayerMetadata {
    let value = |property: Option<&crate::style::layer::StyleProperty<f32>>| {
        property
            .and_then(|property| property.evaluate_at_zoom(zoom_f64))
            .unwrap_or(0.0)
    };
    let is_gradient = paint.is_some_and(|p| p.line_gradient.is_some());
    let has_legacy_elev = paint.is_some_and(|p| p.line_elevation.is_some());
    let alignment = crate::style::line_stroke::LineStroke::of_layer(style_layer)
        .resolved_pitch_alignment(has_legacy_elev);
    let viewport_aligned = alignment == crate::style::line_stroke::LinePitchAlignment::Viewport;
    let perspective_viewport = viewport_aligned && !has_legacy_elev;
    let receive_shadows = !viewport_aligned;
    let flags = u8::from(is_gradient)
        | (u8::from(viewport_aligned) << 1)
        | (u8::from(perspective_viewport) << 2)
        | (u8::from(receive_shadows) << 3);
    LineLayerMetadata {
        z_index,
        line_width,
        translate,
        _pad0: [0.0; 4],
        line_params: [
            value(paint.and_then(|p| p.line_offset.as_ref())),
            value(paint.and_then(|p| p.line_gap_width.as_ref())).max(0.0),
            value(paint.and_then(|p| p.line_blur.as_ref())).max(0.0),
            f32::from(flags),
        ],
        _pad1: [0.0; 4],
        uniform_color,
    }
    .into()
}

fn circle_layer_metadata(
    z_index: f32,
    translate: [f32; 2],
    zoom_f64: f64,
    paint: &CirclePaint,
    uniform_color: [f32; 4],
) -> ShaderLayerMetadata {
    CircleLayerMetadata {
        z_index,
        _pad0: 0.0,
        translate,
        stroke_color: paint.stroke_color_at(zoom_f64),
        // Fill opacity is already folded into each feature's colour alpha.
        circle_params: [
            1.0,
            paint.stroke_opacity_at(zoom_f64),
            paint.blur_at(zoom_f64),
        ],
        zero_dyn_radius: 0,
        circle_flags: [
            f32::from(paint.circle_pitch_scale == CirclePitchScale::Map),
            f32::from(paint.circle_pitch_alignment == CirclePitchAlignment::Map),
            translate[0],
            translate[1],
        ],
        uniform_color,
    }
    .into()
}

fn default_extrusion_layer_metadata(
    translate: [f32; 2],
    light: ExtrusionLight,
    evaluated: &EvaluatedLayer,
    uniform_color: [f32; 4],
) -> ShaderLayerMetadata {
    ExtrusionLayerMetadata {
        ao_params: [0.0, 3.0],
        translate,
        light_color: [light.color[0], light.color[1], light.color[2], 1.0],
        shading_params: [evaluated.extrusion_opacity, 1.0, light.intensity, 0.0],
        light_position: [light.position[0], light.position[1], light.position[2], 0.0],
        uniform_color,
    }
    .into()
}

fn extrusion_layer_metadata(
    paint: &FillExtrusionPaint,
    translate: [f32; 2],
    light: ExtrusionLight,
    evaluated: &EvaluatedLayer,
    uniform_color: [f32; 4],
) -> ShaderLayerMetadata {
    let gradient = paint.fill_extrusion_vertical_gradient.unwrap_or(true);
    ExtrusionLayerMetadata {
        ao_params: [
            evaluated.extrusion_ao_intensity,
            evaluated.extrusion_ao_radius,
        ],
        translate,
        light_color: [
            light.color[0],
            light.color[1],
            light.color[2],
            paint.opacity_mode(),
        ],
        shading_params: [
            evaluated.extrusion_opacity,
            f32::from(gradient),
            light.intensity,
            evaluated.extrusion_height_blend,
        ],
        light_position: [
            light.position[0],
            light.position[1],
            light.position[2],
            evaluated.extrusion_base_blend,
        ],
        uniform_color,
    }
    .into()
}
