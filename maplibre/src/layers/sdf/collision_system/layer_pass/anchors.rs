//! Which of a label's variable anchors it is placed with.

use super::{super::policy::rules, LayerFrame};
use crate::{
    sdf::{collision_grid::CollisionGrid, placement::TileProjector},
    style::StyleLayerId,
};

impl LayerFrame<'_> {
    pub(super) fn first_fitting_anchor(
        &self,
        (layer, feature, ground, previous): (
            &crate::sdf::SymbolLayerData,
            &crate::sdf::Feature,
            f32,
            Option<usize>,
        ),
        (rectangles, glyph_boxes): ([Option<[f64; 4]>; 2], &[[f64; 4]]),
        (rules, grid, viewport): (&rules::PlacementRules, &CollisionGrid, [f64; 2]),
        (perspective, rotation): (f64, f64),
    ) -> ([Option<[f64; 4]>; 2], [f32; 2], usize) {
        let (Some(text), true) = (rectangles[0], feature.anchor_shifts.len() > 1) else {
            return (rectangles, [0.0; 2], 0);
        };
        // An icon stretched around the text follows it to the anchor it took.
        let fitted = self.has_icon_text_fit
            && self
                .paint
                .text(
                    "icon-text-fit",
                    &feature.data.properties,
                    self.view_state.style_zoom().value(),
                )
                .is_some_and(|fit| fit != "none");
        let text_metrics = self.uniforms.part_metrics(true);
        let scale = f64::from(text_metrics.size) / 24.0 * perspective;
        let on_map = text_metrics.map_aligned;
        let moved = |shift: &[f32; 2]| {
            if on_map {
                // A label on the map moves in the map's plane, so the shift is projected too.
                if let Some([Some(shifted), _]) = crate::sdf::placement::screen_boxes_shifted(
                    layer,
                    feature,
                    ground,
                    (self.view_state, self.projection, self.projector),
                    &self.uniforms,
                    *shift,
                ) {
                    let (dx, dy) = (shifted[0] - text[0], shifted[1] - text[1]);
                    return [
                        Some(shifted),
                        rectangles[1].map(|icon| {
                            if fitted {
                                [icon[0] + dx, icon[1] + dy, icon[2] + dx, icon[3] + dy]
                            } else {
                                icon
                            }
                        }),
                    ];
                }
            }
            let [x, y] = shift.map(|pixels| f64::from(pixels) * scale);
            let (sin, cos) = rotation.sin_cos();
            let (dx, dy) = (x * cos - y * sin, x * sin + y * cos);
            [
                Some([text[0] + dx, text[1] + dy, text[2] + dx, text[3] + dy]),
                rectangles[1].map(|icon| {
                    if fitted {
                        [icon[0] + dx, icon[1] + dy, icon[2] + dx, icon[3] + dy]
                    } else {
                        icon
                    }
                }),
            ]
        };
        let avoid_edges = self.paint.avoid_edges();
        let shift_stays_in_tile = |shift: &[f32; 2]| {
            !avoid_edges
                || super::avoid_edges::stays_within_tile(
                    layer,
                    feature,
                    &None,
                    self.view_state,
                    &self.uniforms,
                    *shift,
                )
        };
        let fits_without_overlap = |shift: &[f32; 2]| {
            shift_stays_in_tile(shift)
                && rules.visible_without_text_overlap(moved(shift), glyph_boxes, grid, viewport)[0]
        };
        // The anchor the label had is kept while it still fits, as GL JS keeps it, so a label
        // does not jump to an earlier anchor the moment that one frees up. Then every anchor is
        // tried without overlap before the first one takes the overlap the style allows.
        let index = previous
            .filter(|&index| {
                feature
                    .anchor_shifts
                    .get(index)
                    .is_some_and(fits_without_overlap)
            })
            .or_else(|| feature.anchor_shifts.iter().position(fits_without_overlap))
            .or_else(|| {
                feature.anchor_shifts.iter().position(|shift| {
                    shift_stays_in_tile(shift)
                        && rules.visible(moved(shift), glyph_boxes, grid, viewport)[0]
                })
            })
            .unwrap_or(0);
        let shift = feature
            .anchor_shifts
            .get(index)
            .copied()
            .unwrap_or([0.0, 0.0]);
        (moved(&shift), shift, index)
    }
}

pub(super) type OrderedFeature<'a> = (usize, usize, &'a crate::sdf::Feature, bool);

/// Whether an entire symbol tile lies behind the globe horizon clipping plane.
pub(super) fn tile_culled_on_globe(
    coords: crate::coords::WorldTileCoords,
    projection: &crate::render::projection::ShaderProjectionData,
) -> bool {
    use cgmath::InnerSpace;

    if u8::from(coords.z) < 2 {
        return false;
    }
    let Some(tile) = crate::sdf::placement::canonical_tile(coords) else {
        return true;
    };
    let z = u8::from(tile.z);
    let center = crate::projection::globe::project_tile_coordinates_to_unit_sphere(
        tile.x, tile.y, z, 2048.0, 2048.0,
    );
    const SAMPLES: [[f64; 2]; 8] = [
        [-512.0, -512.0],
        [2048.0, -512.0],
        [4608.0, -512.0],
        [4608.0, 2048.0],
        [4608.0, 4608.0],
        [2048.0, 4608.0],
        [-512.0, 4608.0],
        [-512.0, 2048.0],
    ];
    let min_cos = SAMPLES
        .iter()
        .map(|&[x, y]| {
            crate::projection::globe::project_tile_coordinates_to_unit_sphere(
                tile.x, tile.y, z, x, y,
            )
            .dot(center)
        })
        .fold(1.0_f64, f64::min)
        .clamp(-1.0, 1.0);
    let Some(plane) = cgmath::Vector4::<f32>::from(projection.clipping_plane).cast::<f64>() else {
        return false;
    };
    let n = plane.truncate();
    let n_mag = n.magnitude();
    if n_mag <= f64::EPSILON {
        return false;
    }
    let cos_phi = (n.dot(center) / n_mag).clamp(-1.0, 1.0);
    // Exact upper bound of `n.dot(p)` for any `p` inside the spherical cap `p.dot(center) >= min_cos`,
    // slightly widened (`sin_theta` by 1.02) to cover spherical-rectangle sagitta.
    let max_dot_unit = if cos_phi >= min_cos {
        1.0
    } else {
        let sin_phi = (1.0 - cos_phi * cos_phi).max(0.0).sqrt();
        let sin_theta = ((1.0 - min_cos * min_cos).max(0.0).sqrt() * 1.02).min(1.0);
        (cos_phi * min_cos + sin_phi * sin_theta).min(1.0)
    };
    let upper = n_mag * max_dot_unit + plane.w;
    let clipping_transition = ((f64::from(projection.transition) - 0.2) / 0.8).clamp(0.0, 1.0);
    let distance = 1.0 * (1.0 - clipping_transition) + upper * clipping_transition;
    distance < 0.0
}

/// Whether an entire flat-Mercator or pure-globe symbol tile lies behind the camera/horizon,
/// beyond GL JS's `perspectiveRatioCutoff` (`0.6`), or strictly outside the screen guard band
/// while holding no active/fading state in `history`.
pub(super) fn tile_culled_on_flat_mercator(
    layer: &crate::sdf::SymbolLayerData,
    layer_id: StyleLayerId,
    (view_state, projection, projector): (
        &crate::render::view_state::ViewState,
        &crate::render::projection::ShaderProjectionData,
        Option<&TileProjector>,
    ),
    uniforms: &crate::sdf::paint::SymbolUniforms,
    (has_terrain_or_height, has_data_driven_icon_alignment): (bool, bool),
    history: &super::super::temporal::PlacementHistory,
) -> bool {
    if layer.features.is_empty() {
        return true;
    }
    if has_terrain_or_height {
        return false;
    }
    if projection.transition > 0.0 {
        return projection.transition >= 0.98
            && tile_culled_on_globe(layer.coords, projection)
            && !history.tile_has_active_state(layer_id, layer.coords);
    }
    let Some(mvp) = projector.and_then(|p| p.flat_mvp) else {
        return !history.tile_has_active_state(layer_id, layer.coords);
    };
    const MIN_EXTENT: f64 = -512.0;
    const MAX_EXTENT: f64 = 4608.0;
    let corners = [
        mvp * cgmath::Vector4::new(MIN_EXTENT, MIN_EXTENT, 0.0, 1.0),
        mvp * cgmath::Vector4::new(MAX_EXTENT, MIN_EXTENT, 0.0, 1.0),
        mvp * cgmath::Vector4::new(MIN_EXTENT, MAX_EXTENT, 0.0, 1.0),
        mvp * cgmath::Vector4::new(MAX_EXTENT, MAX_EXTENT, 0.0, 1.0),
    ];
    let max_w = corners
        .iter()
        .fold(f64::NEG_INFINITY, |acc, c| acc.max(c.w));
    let min_w = corners.iter().fold(f64::INFINITY, |acc, c| acc.min(c.w));
    let behind_camera = max_w <= 0.0;
    let beyond_horizon = !crate::render::projection::fixed_symbol_scale(view_state)
        && min_w > 0.0
        && min_w > 5.001 * f64::from(projection.center_clip_w);
    let map_aligned = uniforms.is_any_map_aligned() || has_data_driven_icon_alignment;
    let offscreen = if !behind_camera && !beyond_horizon && !map_aligned && min_w > 0.0 {
        let w = view_state.width();
        let h = view_state.height();
        let mut sx_min = f64::INFINITY;
        let mut sx_max = f64::NEG_INFINITY;
        let mut sy_min = f64::INFINITY;
        let mut sy_max = f64::NEG_INFINITY;
        for c in &corners {
            let sx = (c.x / c.w + 1.0) * 0.5 * w;
            let sy = (1.0 - c.y / c.w) * 0.5 * h;
            sx_min = sx_min.min(sx);
            sx_max = sx_max.max(sx);
            sy_min = sy_min.min(sy);
            sy_max = sy_max.max(sy);
        }
        sx_max < -550.0 || sx_min > w + 550.0 || sy_max < -550.0 || sy_min > h + 550.0
    } else {
        false
    };
    (behind_camera || beyond_horizon || offscreen)
        && !history.tile_has_active_state(layer_id, layer.coords)
}

/// Features of unculled `layers` in placement order: ascending `symbol-sort-key` (biased by
/// camera proximity on pitched `perspective-density` layers so foreground symbols place before
/// horizon symbols), equal keys in tile order, and within a tile previously visible labels first.
pub(super) fn ordered_features<'a>(
    layers: &[&'a crate::sdf::SymbolLayerData],
    layer_id: StyleLayerId,
    culled: &[bool],
    history: &super::super::temporal::PlacementHistory,
    perspective_ctx: Option<(
        &crate::render::view_state::ViewState,
        &crate::render::projection::ShaderProjectionData,
        &[Option<TileProjector>],
    )>,
) -> Vec<OrderedFeature<'a>> {
    if let Some((view_state, projection, projectors)) = perspective_ctx
        && view_state.camera().get_pitch().0 > 0.175
        && projection.center_clip_w > 0.0
    {
        let center_w = f64::from(projection.center_clip_w);
        let mut features: Vec<(f64, usize, usize, &'a crate::sdf::Feature, bool)> = layers
            .iter()
            .enumerate()
            .filter(|(position, _)| !culled.get(*position).copied().unwrap_or(false))
            .flat_map(|(position, layer)| {
                let projector = projectors.get(position).and_then(Option::as_ref);
                layer.features.iter().enumerate().map(move |(i, feature)| {
                    let norm_w = crate::sdf::placement::project_with(
                        projector,
                        layer.coords,
                        [
                            f64::from(feature.text_anchor.x),
                            f64::from(feature.text_anchor.y),
                        ],
                        0.0,
                        view_state,
                        projection,
                    )
                    .filter(|clip| clip.w > 0.0)
                    .map_or(10.0, |clip| clip.w / center_w);
                    let eff_key =
                        f64::from(feature.data.sort_key) + 15.0 * (norm_w - 1.0).clamp(-1.0, 2.5);
                    (
                        eff_key,
                        position,
                        i,
                        feature,
                        history.was_visible(layer_id, layer.coords, feature),
                    )
                })
            })
            .collect();
        features.sort_by(|(ka, pa, _, a, _), (kb, pb, _, b, _)| {
            ka.total_cmp(kb)
                .then_with(|| a.data.sort_key.total_cmp(&b.data.sort_key))
                .then_with(|| pa.cmp(pb))
        });
        return features
            .into_iter()
            .map(|(_, pos, i, feature, was_visible)| (pos, i, feature, was_visible))
            .collect();
    }
    let mut features: Vec<_> = layers
        .iter()
        .enumerate()
        .filter(|(position, _)| !culled.get(*position).copied().unwrap_or(false))
        .flat_map(|(position, layer)| {
            layer
                .features
                .iter()
                .enumerate()
                .map(move |(i, feature)| (position, layer, i, feature))
        })
        .map(|(position, layer, i, feature)| {
            (
                position,
                i,
                feature,
                history.was_visible(layer_id, layer.coords, feature),
            )
        })
        .collect();
    features.sort_by(|(pa, _, a, _), (pb, _, b, _)| {
        a.data
            .sort_key
            .total_cmp(&b.data.sort_key)
            .then_with(|| pa.cmp(pb))
    });
    features
}

/// Text, icon and per-glyph screen rectangles for `feature`.
pub(super) fn label_boxes(
    (layer, feature, ground): (&crate::sdf::SymbolLayerData, &crate::sdf::Feature, f32),
    (line, upright): (&Option<crate::sdf::placement::LinePoses>, bool),
    (view_state, projection, projector, uniforms): (
        &crate::render::view_state::ViewState,
        &crate::render::projection::ShaderProjectionData,
        Option<&TileProjector>,
        &crate::sdf::paint::SymbolUniforms,
    ),
    anchor_clip: Option<(f64, cgmath::Vector4<f64>)>,
) -> ([Option<[f64; 4]>; 2], Vec<[f64; 4]>) {
    let mut rectangles = crate::sdf::placement::screen_boxes(
        layer,
        feature,
        ground,
        (view_state, projection, projector),
        uniforms,
        anchor_clip,
    )
    .unwrap_or([None, None]);
    let Some(crate::sdf::placement::LinePoses::Poses(poses)) = line else {
        return (rectangles, Vec::new());
    };
    let image_sizes = feature
        .line
        .as_ref()
        .map_or(&[][..], |line| &line.image_sizes[..]);
    let glyphs = crate::sdf::placement::line_glyph_boxes(
        layer,
        (poses, image_sizes, upright),
        ground,
        (view_state, projection, projector),
        uniforms,
    );
    if rectangles[0].is_some() {
        rectangles[0] = glyphs.iter().copied().reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        });
    }
    (rectangles, glyphs)
}

pub(super) fn perspective_local_zoom_offset(
    clip: cgmath::Vector4<f64>,
    projection: &crate::render::projection::ShaderProjectionData,
) -> f64 {
    let center = f64::from(projection.center_clip_w);
    if clip.w <= 0.0 || center <= 0.0 {
        return 0.0;
    }
    let ratio = (center / clip.w).clamp(1e-4, 4.0);
    if ratio < 1.0 {
        1.5 * ratio.log2()
    } else {
        ratio.log2()
    }
}

pub(super) fn perspective_horizon_fade(
    clip: cgmath::Vector4<f64>,
    projection: &crate::render::projection::ShaderProjectionData,
) -> f32 {
    let center = f64::from(projection.center_clip_w);
    if clip.w <= 0.0 || center <= 0.0 {
        return 0.0;
    }
    let ratio = (center / clip.w).clamp(0.0, 1.0);
    let t = ((ratio - 0.20) / 0.14).clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

pub(super) fn local_zoom_visible_from_clip(
    clip: Option<cgmath::Vector4<f64>>,
    view: &crate::render::view_state::ViewState,
    projection: &crate::render::projection::ShaderProjectionData,
    limits: [f64; 2],
    perspective_density: bool,
) -> bool {
    let Some(clip) = clip else {
        return false;
    };
    if clip.w <= 0.0 {
        return false;
    }
    let zoom = view.style_zoom().value()
        + if view.has_external_view() {
            view.symbol_distance_ratio(clip).log2().min(0.0)
        } else if perspective_density {
            perspective_local_zoom_offset(clip, projection)
        } else {
            0.0
        };
    zoom >= limits[0] && zoom < limits[1]
}

pub(super) fn beyond_perspective_cutoff_with_clip(
    layer: &crate::sdf::SymbolLayerData,
    feature: &crate::sdf::Feature,
    ground: f32,
    (view, projection, projector): (
        &crate::render::view_state::ViewState,
        &crate::render::projection::ShaderProjectionData,
        Option<&TileProjector>,
    ),
    uniforms: &crate::sdf::paint::SymbolUniforms,
    anchor_clip: Option<(f64, cgmath::Vector4<f64>)>,
) -> bool {
    let height = f64::from(ground) * f64::from(uniforms.part_metrics(true).ground_align);
    if let Some((h, clip)) = anchor_clip {
        if (h - height).abs() < 1e-6 {
            if crate::render::projection::fixed_symbol_scale(view) {
                return false;
            }
            return clip.w > 0.0 && 0.5 + 0.5 * f64::from(projection.center_clip_w) / clip.w < 0.6;
        }
    }
    crate::sdf::placement::beyond_perspective_cutoff(
        layer,
        feature,
        ground,
        (view, projection, projector),
        uniforms,
    )
}

#[cfg(test)]
mod tests {
    use super::tile_culled_on_globe;
    use crate::{
        coords::{LatLon, WorldCoords, WorldTileCoords, Zoom, ZoomLevel},
        projection::ProjectionType,
        render::{projection::projection_data_for_view, view_state::ViewState},
        style::{expression::projection::ProjectionSpecification, Style, StyleDocument},
        window::PhysicalSize,
    };

    #[test]
    fn globe_tile_culling_culls_backside_and_keeps_visible_and_coarse_tiles() {
        let style = Style::from_document(StyleDocument {
            projection: Some(ProjectionSpecification {
                projection_type: ProjectionType::Globe,
            }),
            ..Default::default()
        });
        let view = ViewState::new(
            PhysicalSize::new(800, 600).expect("viewport"),
            WorldCoords::from_lat_lon(LatLon::new(0.0, 0.0), Zoom::new(2.0)),
            Zoom::new(2.0),
            cgmath::Deg(0.0),
            cgmath::Rad(0.6435011087932844),
        );
        let projection = projection_data_for_view(&style, &view).expect("projection");
        let front_z2 = WorldTileCoords::from((2, 2, ZoomLevel::new(2)));
        let back_z3 = WorldTileCoords::from((0, 4, ZoomLevel::new(3)));
        let root_z0 = WorldTileCoords::from((0, 0, ZoomLevel::new(0)));

        assert!(!tile_culled_on_globe(front_z2, &projection));
        assert!(tile_culled_on_globe(back_z3, &projection));
        assert!(!tile_culled_on_globe(root_z0, &projection));
    }

    #[test]
    fn perspective_density_attenuation_matches_nadir_oblique_and_horizon() {
        let mut projection = crate::render::projection::ShaderProjectionData::default();
        projection.center_clip_w = 100.0;

        let nadir = cgmath::Vector4::new(0.0, 0.0, 0.0, 100.0);
        assert!((super::perspective_local_zoom_offset(nadir, &projection) - 0.0).abs() < 1e-12);
        assert!((super::perspective_horizon_fade(nadir, &projection) - 1.0).abs() < 1e-6);

        let oblique = cgmath::Vector4::new(0.0, 0.0, 0.0, 400.0);
        assert!(
            (super::perspective_local_zoom_offset(oblique, &projection) - (-3.0)).abs() < 1e-12
        );
        let mid_fade = super::perspective_horizon_fade(oblique, &projection);
        assert!(mid_fade > 0.0 && mid_fade < 1.0, "fade={mid_fade}");

        let foreground_2x = cgmath::Vector4::new(0.0, 0.0, 0.0, 50.0);
        assert!(
            (super::perspective_local_zoom_offset(foreground_2x, &projection) - 1.0).abs()
                < 1e-12
        );
        let foreground_4x = cgmath::Vector4::new(0.0, 0.0, 0.0, 25.0);
        assert!(
            (super::perspective_local_zoom_offset(foreground_4x, &projection) - 2.0).abs()
                < 1e-12
        );

        let horizon = cgmath::Vector4::new(0.0, 0.0, 0.0, 500.0);
        assert_eq!(super::perspective_horizon_fade(horizon, &projection), 0.0);
    }

    #[test]
    fn perspective_density_layer_admits_pitched_foreground_and_orders_closest_first() {
        use crate::{
            euclid::{Box2D, Point2D},
            render::resource::OverAlignedVertexBuffer,
            sdf::{Feature, SymbolLayerData},
            style::{Style, StyleLayerId},
        };

        let style: Style = serde_json::from_str(
            r#"{
                "version": 8,
                "sources": {},
                "layers": [{
                    "id": "aero-local",
                    "type": "symbol",
                    "source": "aero",
                    "minzoom": 6.5,
                    "metadata": { "maplibre-rs:perspective-density": true }
                }]
            }"#,
        )
        .expect("style parses");
        let layer_spec = &style.layers[0];
        assert!(!layer_spec.symbol_visible_at(5.5, 0.0));
        assert!(layer_spec.symbol_visible_at(5.5, 50.0_f64.to_radians()));

        let view = ViewState::new(
            PhysicalSize::new(800, 600).expect("viewport"),
            WorldCoords::from_lat_lon(LatLon::new(40.0, -75.0), Zoom::new(6.0)),
            Zoom::new(6.0),
            cgmath::Deg(60.0),
            cgmath::Rad(0.6435011087932844),
        );
        let flat_style = Style::default();
        let projection = projection_data_for_view(&flat_style, &view).expect("projection");
        let coords = WorldTileCoords::from((18, 24, ZoomLevel::new(6)));

        let feature_at = |x: f32, y: f32| {
            let mut feat = Feature {
                parts: [None; 3],
                data: Default::default(),
                bbox: Box2D::new(Point2D::new(0.0, 0.0), Point2D::new(1.0, 1.0)),
                indices: 0..0,
                text_anchor: Point2D::new(x, y),
                anchor_shifts: Vec::new(),
                text_sets: Vec::new(),
                anchor_sets: Vec::new(),
                text_colors: Vec::new(),
                fallback: false,
                repeat_key: None,
                str: "KABE".into(),
                line: None,
            };
            feat.data.sort_key = 40.0;
            feat
        };
        // Horizon north (smaller tile Y) first in tile order, foreground south (larger tile Y) second.
        let data = SymbolLayerData {
            atlas: None,
            coords,
            source_layer: String::new(),
            style_layer_id: "aero-local".into(),
            buffer: OverAlignedVertexBuffer::empty(),
            features: vec![feature_at(2048.0, 400.0), feature_at(2048.0, 3600.0)],
        };
        let history = super::super::super::temporal::PlacementHistory::default();
        let projectors = [None];
        let ordered = super::ordered_features(
            &[&data],
            StyleLayerId::intern("aero-local"),
            &[false],
            &history,
            Some((&view, &projection, &projectors)),
        );
        assert_eq!(
            ordered.len(),
            2,
            "both horizon and foreground features should be ordered"
        );
        assert_eq!(
            ordered[0].1, 1,
            "closer foreground feature must place before equal-priority horizon feature"
        );
    }
}
