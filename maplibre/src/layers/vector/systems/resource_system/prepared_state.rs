//! Memoized per-revision style requirements for [`resource_system`](super::resource_system).

use super::prewarm::{
    ActiveFlagsKey, ActiveLayerFlags, ActiveZoomWindow, CircleLayerFlags, LayerPipelineKind,
    LayerPipelineReq, LayerZoomRange,
};
use crate::style::{
    layer::{LayerPaint, StyleLayer},
    Style,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ExtrusionDetectionKey {
    pub(super) style_rev: u64,
    pub(super) arrival_epoch: u64,
    pub(super) pool_rev: u64,
    pub(super) pool_eviction_gen: u64,
    pub(super) terrain_needed: bool,
    pub(super) vis_mask: u64,
}

#[derive(Default)]
pub(super) struct VectorPreparedState {
    revision: Option<u64>,
    terrain_active: bool,
    pub(super) needs_fill: bool,
    pub(super) needs_fill_opaque: bool,
    pub(super) needs_fill_blended: bool,
    pub(super) needs_flat_lines: bool,
    pub(super) needs_terrain_lines: bool,
    pub(super) needs_elevated_lines: bool,
    pub(super) needs_circle: bool,
    pub(super) needs_circle_standard: bool,
    pub(super) needs_circle_compact: bool,
    pub(super) needs_circle_feature_stroke: bool,
    pub(super) needs_circle_compact_feature_stroke: bool,
    pub(super) needs_circle_dynamic_radius: bool,
    pub(super) needs_circle_compact_dynamic_radius: bool,
    pub(super) extrusion_minzoom: Option<f64>,
    initial_zoom_checked: bool,
    eager_extrusion: bool,
    pub(super) needs_extrusion_opaque: bool,
    pub(super) needs_extrusion_elevation: bool,
    pub(super) needs_extrusion_pattern: bool,
    pub(super) needs_extrusion_translucent: bool,
    pub(super) needs_extrusion_translucent_pattern: bool,
    pub(super) extrusion_layers: Vec<(String, Option<f64>, Option<f64>)>,
    pub(super) has_pattern_paint: bool,
    pub(super) has_dash_or_pattern_line: bool,
    layer_reqs: Vec<LayerPipelineReq>,
    pattern_zooms: Vec<LayerZoomRange>,
    cached_active: Option<(ActiveFlagsKey, ActiveLayerFlags)>,
    last_dash_revision: Option<u64>,
    last_pattern_revision: Option<u64>,
    cached_extrusion: Option<(ExtrusionDetectionKey, (bool, bool))>,
}

impl VectorPreparedState {
    /// Updates cached pipeline/layer requirements in a single pass when `style.revision()` changes.
    pub(super) fn sync_style(&mut self, style: &Style, terrain_active: bool) -> bool {
        let rev = style.revision();
        let terrain_needed = style.terrain.is_some() || terrain_active;
        if self.revision == Some(rev) && self.terrain_active == terrain_active {
            self.needs_terrain_lines = self.needs_flat_lines && terrain_needed;
            return false;
        }
        let scan = scan_style_layers(style);
        self.revision = Some(rev);
        self.terrain_active = terrain_active;
        self.needs_fill = scan.needs_fill;
        self.needs_fill_opaque = scan.needs_fill_opaque;
        self.needs_fill_blended = scan.needs_fill_blended;
        self.needs_flat_lines = scan.has_flat_line;
        self.needs_terrain_lines = scan.has_flat_line && terrain_needed;
        self.needs_elevated_lines = scan.needs_elevated_lines;
        self.needs_circle = scan.needs_circle;
        self.needs_circle_standard = scan.needs_circle_standard;
        self.needs_circle_compact = scan.needs_circle_compact;
        self.needs_circle_feature_stroke = scan.needs_circle_feature_stroke;
        self.needs_circle_compact_feature_stroke = scan.needs_circle_compact_feature_stroke;
        self.needs_circle_dynamic_radius = scan.needs_circle_dynamic_radius;
        self.needs_circle_compact_dynamic_radius = scan.needs_circle_compact_dynamic_radius;
        self.extrusion_minzoom = scan.extrusion_minzoom;
        self.initial_zoom_checked = false;
        self.eager_extrusion = false;
        self.needs_extrusion_opaque = scan.needs_extrusion_opaque;
        self.needs_extrusion_elevation = scan.needs_extrusion_elevation;
        self.needs_extrusion_pattern = scan.needs_extrusion_pattern;
        self.needs_extrusion_translucent = scan.needs_extrusion_translucent;
        self.needs_extrusion_translucent_pattern = scan.needs_extrusion_translucent_pattern;
        self.extrusion_layers = scan.extrusion_layers;
        self.has_pattern_paint = scan.has_pattern_paint;
        self.has_dash_or_pattern_line = scan.has_dash_or_pattern_line;
        self.layer_reqs = scan.layer_reqs;
        self.pattern_zooms = scan.pattern_zooms;
        self.cached_active = None;
        self.cached_extrusion = None;
        true
    }

    pub(super) fn active_flags_for(
        &mut self,
        style_rev: u64,
        window: ActiveZoomWindow,
        terrain_needed: bool,
    ) -> ActiveLayerFlags {
        let key = ActiveFlagsKey {
            style_rev,
            terrain_needed,
            lo_bits: window.lo.to_bits(),
            hi_bits: window.hi.to_bits(),
        };
        if let Some((cached_key, flags)) = self.cached_active
            && cached_key == key
        {
            return flags;
        }
        let flags = ActiveLayerFlags::compute(
            &self.layer_reqs,
            &self.pattern_zooms,
            window,
            terrain_needed,
        );
        self.cached_active = Some((key, flags));
        flags
    }

    pub(super) fn extrusion_visibility_mask(&self, style_zoom: f64) -> u64 {
        let mut mask = 0_u64;
        for (idx, (_, minz, maxz)) in self.extrusion_layers.iter().enumerate() {
            let visible =
                minz.is_none_or(|min| style_zoom >= min) && maxz.is_none_or(|max| style_zoom < max);
            if visible {
                if idx < 64 {
                    mask |= 1_u64 << idx;
                } else {
                    mask = mask.rotate_left(7) ^ (idx as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                }
            }
        }
        mask
    }

    pub(super) fn needs_extrusion_at_zoom(
        &mut self,
        window: ActiveZoomWindow,
        uses_globe: bool,
        load_complete: bool,
    ) -> bool {
        let active = self.extrusion_layers.iter().any(|(_, minz, maxz)| {
            LayerZoomRange {
                minzoom: *minz,
                maxzoom: *maxz,
            }
            .overlaps(window.lo, window.hi)
        });
        if !load_complete {
            return active;
        }
        if !self.initial_zoom_checked {
            self.initial_zoom_checked = true;
            if !uses_globe
                && self
                    .extrusion_minzoom
                    .is_some_and(|m| window.style_zoom + 1.0 >= m)
            {
                self.eager_extrusion = true;
            }
        }
        active
            || self.eager_extrusion
            || self
                .extrusion_minzoom
                .is_some_and(|m| window.style_zoom + 0.5 >= m)
    }

    pub(super) fn is_visible_extrusion_layer(&self, id: &str, style_zoom: f64) -> bool {
        self.extrusion_layers.iter().any(|(layer_id, minz, maxz)| {
            layer_id == id
                && minz.is_none_or(|min| style_zoom >= min)
                && maxz.is_none_or(|max| style_zoom < max)
        })
    }

    pub(super) fn should_update_dashes(&mut self, style: &Style) -> bool {
        let rev = style.revision();
        let changed_rev = self.last_dash_revision != Some(rev);
        self.last_dash_revision = Some(rev);
        changed_rev || self.has_dash_or_pattern_line
    }

    pub(super) fn should_update_patterns(&mut self, style: &Style) -> bool {
        let rev = style.revision();
        let changed_rev = self.last_pattern_revision != Some(rev);
        self.last_pattern_revision = Some(rev);
        changed_rev || self.has_pattern_paint
    }

    pub(super) fn cached_extrusion_for(&self, key: ExtrusionDetectionKey) -> Option<(bool, bool)> {
        self.cached_extrusion
            .filter(|(cached_key, _)| *cached_key == key)
            .map(|(_, encodings)| encodings)
    }

    pub(super) fn cache_extrusion(&mut self, key: ExtrusionDetectionKey, encodings: (bool, bool)) {
        let next = Some((key, encodings));
        if self.cached_extrusion != next {
            self.cached_extrusion = next;
        }
    }
}

#[derive(Default)]
struct StyleLayerScan {
    needs_fill: bool,
    needs_fill_opaque: bool,
    needs_fill_blended: bool,
    has_flat_line: bool,
    needs_elevated_lines: bool,
    needs_circle: bool,
    needs_circle_standard: bool,
    needs_circle_compact: bool,
    needs_circle_feature_stroke: bool,
    needs_circle_compact_feature_stroke: bool,
    needs_circle_dynamic_radius: bool,
    needs_circle_compact_dynamic_radius: bool,
    extrusion_minzoom: Option<f64>,
    needs_extrusion_opaque: bool,
    needs_extrusion_elevation: bool,
    needs_extrusion_pattern: bool,
    needs_extrusion_translucent: bool,
    needs_extrusion_translucent_pattern: bool,
    extrusion_layers: Vec<(String, Option<f64>, Option<f64>)>,
    has_pattern_paint: bool,
    has_dash_or_pattern_line: bool,
    layer_reqs: Vec<LayerPipelineReq>,
    pattern_zooms: Vec<LayerZoomRange>,
}

fn scan_style_layers(style: &Style) -> StyleLayerScan {
    let mut scan = StyleLayerScan::default();
    for layer in &style.layers {
        scan.visit_layer(style, layer);
    }
    scan
}

impl StyleLayerScan {
    fn visit_layer(&mut self, _style: &Style, layer: &StyleLayer) {
        if layer.is_hidden() {
            return;
        }
        let zoom = LayerZoomRange {
            minzoom: layer.minzoom,
            maxzoom: layer.maxzoom,
        };
        let dash_or_pattern = layer
            .paint
            .as_ref()
            .is_some_and(|paint| line_uses_dash_or_pattern(layer, paint));
        match layer.type_.as_str() {
            "fill" => {
                self.needs_fill = true;
                let (op, bl) = classify_fill_opacity(layer);
                self.needs_fill_opaque |= op;
                self.needs_fill_blended |= bl;
                self.layer_reqs.push(LayerPipelineReq {
                    zoom,
                    kind: LayerPipelineKind::Fill {
                        opaque: op,
                        blended: bl,
                    },
                });
            }
            "line" => {
                if matches!(
                    crate::vector::structures::kind_in_style(layer, _style),
                    Some(crate::vector::structures::StructureKind::ElevatedLine)
                ) {
                    self.needs_elevated_lines = true;
                    self.layer_reqs.push(LayerPipelineReq {
                        zoom,
                        kind: LayerPipelineKind::ElevatedLine,
                    });
                } else {
                    self.has_flat_line = true;
                    self.layer_reqs.push(LayerPipelineReq {
                        zoom,
                        kind: LayerPipelineKind::FlatLine { dash_or_pattern },
                    });
                }
            }
            "circle" => {
                self.needs_circle = true;
                let circle_paint = match layer.paint.as_ref() {
                    Some(LayerPaint::Circle(c)) => Some(c),
                    _ => None,
                };
                let uniform_geom = circle_paint
                    .is_none_or(crate::style::circle::CirclePaint::uses_uniform_circle_geometry);
                let uniform_non_radius = circle_paint.is_none_or(
                    crate::style::circle::CirclePaint::uses_uniform_circle_non_radius_geometry,
                );
                let feature_stroke =
                    circle_paint.is_some_and(|c| c.stroke_color_per_feature().is_some());
                #[cfg(feature = "geojson")]
                let dynamic_radius =
                    crate::vector::upload_system::dynamic_points::uses_dynamic_circle_metadata(
                        _style, layer,
                    );
                #[cfg(not(feature = "geojson"))]
                let dynamic_radius = false;
                let mut cf = CircleLayerFlags::default();
                if dynamic_radius {
                    cf.dynamic_radius = !uniform_non_radius;
                    cf.compact_dynamic_radius = uniform_non_radius;
                } else if feature_stroke {
                    cf.feature_stroke = !uniform_geom;
                    cf.compact_feature_stroke = uniform_geom;
                } else {
                    cf.standard = !uniform_geom;
                    cf.compact = uniform_geom;
                }
                self.needs_circle_dynamic_radius |= cf.dynamic_radius;
                self.needs_circle_compact_dynamic_radius |= cf.compact_dynamic_radius;
                self.needs_circle_feature_stroke |= cf.feature_stroke;
                self.needs_circle_compact_feature_stroke |= cf.compact_feature_stroke;
                self.needs_circle_standard |= cf.standard;
                self.needs_circle_compact |= cf.compact;
                self.layer_reqs.push(LayerPipelineReq {
                    zoom,
                    kind: LayerPipelineKind::Circle(cf),
                });
            }
            "fill-extrusion" => self.visit_extrusion_layer(layer),
            _ => {}
        }
        if let Some(paint) = layer.paint.as_ref() {
            if layer_uses_pattern(paint) {
                self.has_pattern_paint = true;
                self.pattern_zooms.push(zoom);
            }
            self.has_dash_or_pattern_line |= dash_or_pattern;
        }
    }

    fn visit_extrusion_layer(&mut self, layer: &StyleLayer) {
        let layer_minzoom = layer.minzoom.unwrap_or(0.0);
        self.extrusion_minzoom = Some(
            self.extrusion_minzoom
                .map_or(layer_minzoom, |m| m.min(layer_minzoom)),
        );
        let mut is_translucent = false;
        if let Some(LayerPaint::FillExtrusion(extrusion)) = layer.paint.as_ref() {
            if extrusion.fill_extrusion_pattern.is_some()
                || crate::vector::pattern::per_feature_pattern(
                    layer
                        .paint
                        .as_ref()
                        .unwrap_or(&LayerPaint::Background(Default::default())),
                )
                .is_some()
            {
                self.needs_extrusion_pattern = true;
            }
            if extrusion.fill_extrusion_translucent == Some(true) {
                if extrusion.uses_translucent_pattern() {
                    self.needs_extrusion_translucent_pattern = true;
                } else {
                    self.needs_extrusion_translucent = true;
                }
                is_translucent = true;
            }
            if extrusion.uses_elevation_color() {
                self.needs_extrusion_elevation = true;
            }
        }
        if !is_translucent {
            self.needs_extrusion_opaque = true;
        }
        self.extrusion_layers
            .push((layer.id.clone(), layer.minzoom, layer.maxzoom));
    }
}

fn layer_uses_pattern(paint: &LayerPaint) -> bool {
    if crate::vector::pattern::per_feature_pattern(paint).is_some() {
        return true;
    }
    match paint {
        LayerPaint::Fill(p) => p.fill_pattern.is_some(),
        LayerPaint::Line(p) => p.line_pattern.is_some(),
        LayerPaint::FillExtrusion(p) => p.fill_extrusion_pattern.is_some(),
        _ => false,
    }
}

fn classify_fill_opacity(layer: &StyleLayer) -> (bool, bool) {
    let Some(LayerPaint::Fill(fill)) = layer.paint.as_ref() else {
        return (true, false);
    };
    if fill.fill_pattern.is_some() {
        return (false, true);
    }
    let constant = fill
        .fill_color
        .as_ref()
        .is_none_or(|p| p.is_zoom_constant() && p.is_feature_constant())
        && fill
            .fill_opacity
            .as_ref()
            .is_none_or(|p| p.is_zoom_constant() && p.is_feature_constant())
        && fill
            .fill_outline_color
            .as_ref()
            .is_none_or(|p| p.is_zoom_constant() && p.is_feature_constant());
    if !constant {
        return (true, true);
    }
    let opacity = fill
        .fill_opacity
        .as_ref()
        .and_then(|p| p.evaluate_at_zoom(0.0))
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let fill_alpha = fill
        .fill_color
        .as_ref()
        .and_then(|p| p.evaluate_at_zoom(0.0))
        .unwrap_or_default()
        .a
        * opacity;
    let outline_alpha = fill
        .fill_outline_color
        .as_ref()
        .and_then(|p| p.evaluate_at_zoom(0.0))
        .map_or(1.0, |c| c.a * opacity);
    if fill_alpha >= 1.0 && outline_alpha >= 1.0 {
        (true, false)
    } else {
        (false, true)
    }
}

fn line_uses_dash_or_pattern(layer: &StyleLayer, paint: &LayerPaint) -> bool {
    let LayerPaint::Line(line) = paint else {
        return false;
    };
    line.line_dasharray.is_some()
        || line.line_pattern.is_some()
        || line.line_gradient.is_some()
        || (layer.type_ == "line" && crate::vector::pattern::per_feature_pattern(paint).is_some())
}
