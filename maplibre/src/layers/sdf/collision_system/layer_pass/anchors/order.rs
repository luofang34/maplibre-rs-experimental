//! The order labels are placed in.

use super::super::super::temporal::PlacementHistory;
use crate::{sdf::placement::TileProjector, style::StyleLayerId};

/// One feature in placement order: layer position, feature index, the feature, and whether it
/// was visible in the last placement.
pub(in super::super) type OrderedFeature<'a> = (usize, usize, &'a crate::sdf::Feature, bool);

/// Features of unculled `layers` in placement order: ascending `symbol-sort-key` (biased by
/// camera proximity on pitched `perspective-density` layers so foreground symbols place before
/// horizon symbols), equal keys in tile order, and within a tile the labels visible in the last placement first.
pub(in super::super) fn ordered_features<'a>(
    layers: &[&'a crate::sdf::SymbolLayerData],
    layer_id: StyleLayerId,
    culled: &[bool],
    history: &PlacementHistory,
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
        return perspective_ordered(
            layers,
            layer_id,
            culled,
            history,
            (view_state, projection, projectors),
        );
    }
    plain_ordered(layers, layer_id, culled, history)
}

/// Pitched `perspective-density` order: the sort key biased by each anchor's clip depth
/// relative to the centre, so foreground symbols place before horizon symbols.
fn perspective_ordered<'a>(
    layers: &[&'a crate::sdf::SymbolLayerData],
    layer_id: StyleLayerId,
    culled: &[bool],
    history: &PlacementHistory,
    (view_state, projection, projectors): (
        &crate::render::view_state::ViewState,
        &crate::render::projection::ShaderProjectionData,
        &[Option<TileProjector>],
    ),
) -> Vec<OrderedFeature<'a>> {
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
        features
            .into_iter()
            .map(|(_, pos, i, feature, was_visible)| (pos, i, feature, was_visible))
            .collect()
    }
}

/// Ascending `symbol-sort-key`, equal keys in tile order.
fn plain_ordered<'a>(
    layers: &[&'a crate::sdf::SymbolLayerData],
    layer_id: StyleLayerId,
    culled: &[bool],
    history: &PlacementHistory,
) -> Vec<OrderedFeature<'a>> {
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
