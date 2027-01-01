//! Deserialization for `fill-extrusion` layer paint maps.

use serde_json::{Map, Value};

use super::{
    super::{paint::FillExtrusionPaint, symbol_serde::KnownPaintKeys, LayerPaint, StyleProperty},
    parse_opt_color, parse_opt_f32, parse_opt_string_prop, parse_opt_translation,
    parse_translate_anchor, push_extras,
};

fn parse_opt_pattern(map: &Map<String, Value>, key: &str) -> Option<Value> {
    map.get(key).filter(|v| !v.is_null()).cloned()
}

pub(super) fn parse_fill_extrusion(
    map: &Map<String, Value>,
    rounded_from_layout: Option<&Value>,
    extra: &mut Map<String, Value>,
) -> Result<LayerPaint, serde_json::Error> {
    push_extras(map, FillExtrusionPaint::KNOWN_KEYS, extra);
    let rounded = parse_opt_f32(map, "fill-extrusion-rounded-corner-distance").or_else(|| {
        rounded_from_layout
            .filter(|v| !v.is_null())
            .map(StyleProperty::<f32>::parse)
    });
    Ok(LayerPaint::FillExtrusion(FillExtrusionPaint {
        fill_extrusion_color: parse_opt_color(map, "fill-extrusion-color"),
        fill_extrusion_pattern: parse_opt_pattern(map, "fill-extrusion-pattern"),
        fill_extrusion_opacity: parse_opt_f32(map, "fill-extrusion-opacity"),
        fill_extrusion_height: parse_opt_f32(map, "fill-extrusion-height"),
        fill_extrusion_base: parse_opt_f32(map, "fill-extrusion-base"),
        fill_extrusion_vertical_gradient: crate::util::json::extract::json_opt_bool(
            map,
            "fill-extrusion-vertical-gradient",
        )?,
        fill_extrusion_translucent: crate::util::json::extract::json_opt_bool(
            map,
            "fill-extrusion-translucent",
        )?,
        fill_extrusion_base_datum: parse_opt_string_prop(map, "fill-extrusion-base-datum"),
        fill_extrusion_base_min_agl: parse_opt_f32(map, "fill-extrusion-base-min-agl"),
        fill_extrusion_height_datum: parse_opt_string_prop(map, "fill-extrusion-height-datum"),
        fill_extrusion_height_min_agl: parse_opt_f32(map, "fill-extrusion-height-min-agl"),
        fill_extrusion_part: parse_opt_string_prop(map, "fill-extrusion-part"),
        fill_extrusion_rounded_corner_distance: rounded,
        fill_extrusion_translate: parse_opt_translation(map, "fill-extrusion-translate"),
        fill_extrusion_translate_anchor: parse_translate_anchor(
            map,
            "fill-extrusion-translate-anchor",
        )?,
        fill_extrusion_ambient_occlusion_intensity: parse_opt_f32(
            map,
            "fill-extrusion-ambient-occlusion-intensity",
        ),
        fill_extrusion_ambient_occlusion_radius: parse_opt_f32(
            map,
            "fill-extrusion-ambient-occlusion-radius",
        ),
        fill_extrusion_ambient_occlusion_wall_radius: parse_opt_f32(
            map,
            "fill-extrusion-ambient-occlusion-wall-radius",
        ),
    }))
}
