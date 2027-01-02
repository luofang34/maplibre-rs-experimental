//! Draw-command classification for extruded polygon layers inside [`super::queue_system`].

use crate::{
    render::{
        render_phase::{DrawState, LayerDrawKind, LayerItem, MaskGroup, ProjectionBinding},
        tile_view_pattern::ShapeDrawData,
    },
    style::StyleLayerId,
    tcs::tiles::Tile,
    vector::render_commands::{
        DrawExtrusionColor, DrawExtrusionDepth, DrawExtrusionElevationColor,
        DrawExtrusionPatternColor, DrawExtrusionTranslucentBack, DrawExtrusionTranslucentFront,
        DrawExtrusionTranslucentPatternBack, DrawExtrusionTranslucentPatternFront,
    },
};

type DrawPair = (
    &'static dyn crate::render::render_phase::Draw<LayerItem>,
    LayerDrawKind,
);

pub(super) struct ExtrusionSets<'a> {
    pub(super) translucent: &'a rustc_hash::FxHashSet<StyleLayerId>,
    pub(super) translucent_pattern: &'a rustc_hash::FxHashSet<StyleLayerId>,
    pub(super) pattern: &'a rustc_hash::FxHashSet<StyleLayerId>,
    pub(super) elevation: &'a rustc_hash::FxHashSet<StyleLayerId>,
    pub(super) extrusion_colors: &'a mut Vec<LayerItem>,
    pub(super) extrusion_clears: &'a mut Vec<LayerItem>,
    pub(super) translucent_fronts: &'a mut Vec<LayerItem>,
    pub(super) translucent_clears: &'a mut Vec<LayerItem>,
}

/// Returns `None` when a translucent interior-mask layer has no back shell to emit.
pub(super) fn classify_extrusion(
    layer_entry: &crate::vector::resource::IndexEntry,
    layer_id: StyleLayerId,
    entry_slot: u16,
    shape_data: ShapeDrawData,
    sets: &mut ExtrusionSets<'_>,
) -> Option<DrawPair> {
    if sets.translucent.contains(&layer_id) {
        return classify_translucent(layer_entry, layer_id, entry_slot, shape_data, sets);
    }
    Some(classify_opaque(
        layer_entry,
        layer_id,
        entry_slot,
        shape_data,
        sets,
    ))
}

fn classify_translucent(
    layer_entry: &crate::vector::resource::IndexEntry,
    layer_id: StyleLayerId,
    entry_slot: u16,
    shape_data: ShapeDrawData,
    sets: &mut ExtrusionSets<'_>,
) -> Option<DrawPair> {
    let is_pat = sets.translucent_pattern.contains(&layer_id);
    let (front_fn, front_kind): DrawPair = if is_pat {
        (
            &DrawState::<LayerItem, DrawExtrusionTranslucentPatternFront>::INSTANCE,
            LayerDrawKind::ExtrusionTranslucentPatternFront,
        )
    } else {
        (
            &DrawState::<LayerItem, DrawExtrusionTranslucentFront>::INSTANCE,
            LayerDrawKind::ExtrusionTranslucentFront,
        )
    };
    sets.translucent_fronts.push(LayerItem {
        projection: ProjectionBinding::View,
        draw_function: front_fn,
        index: layer_entry.style_layer.index,
        generate_borders: false,
        style_layer: layer_id,
        entry_slot,
        tile: Tile {
            coords: layer_entry.coords,
        },
        source_shape: shape_data,
        mask_group: MaskGroup::Unmasked,
        draw_kind: front_kind,
        run: None,
    });
    if is_pat {
        super::atomic_cover::push_stencil_clear(
            sets.translucent_clears,
            layer_entry.style_layer.index,
            layer_id,
            layer_entry.coords,
            shape_data,
            MaskGroup::Unmasked,
        );
    }
    if matches!(
        layer_entry.style_layer.paint.as_ref(),
        Some(crate::style::layer::LayerPaint::FillExtrusion(p)) if p.is_interior_mask()
    ) {
        return None;
    }
    Some(if is_pat {
        (
            &DrawState::<LayerItem, DrawExtrusionTranslucentPatternBack>::INSTANCE,
            LayerDrawKind::ExtrusionTranslucentPatternBack,
        )
    } else {
        (
            &DrawState::<LayerItem, DrawExtrusionTranslucentBack>::INSTANCE,
            LayerDrawKind::ExtrusionTranslucentBack,
        )
    })
}

fn classify_opaque(
    layer_entry: &crate::vector::resource::IndexEntry,
    layer_id: StyleLayerId,
    entry_slot: u16,
    shape_data: ShapeDrawData,
    sets: &mut ExtrusionSets<'_>,
) -> DrawPair {
    super::atomic_cover::push_stencil_clear(
        sets.extrusion_clears,
        layer_entry.style_layer.index,
        layer_id,
        layer_entry.coords,
        shape_data,
        MaskGroup::Vector,
    );
    let (color, color_kind): DrawPair = if sets.pattern.contains(&layer_id) {
        (
            &DrawState::<LayerItem, DrawExtrusionPatternColor>::INSTANCE,
            LayerDrawKind::ExtrusionPatternColor,
        )
    } else if sets.elevation.contains(&layer_id) {
        (
            &DrawState::<LayerItem, DrawExtrusionElevationColor>::INSTANCE,
            LayerDrawKind::ExtrusionElevationColor,
        )
    } else {
        (
            &DrawState::<LayerItem, DrawExtrusionColor>::INSTANCE,
            LayerDrawKind::ExtrusionColor,
        )
    };
    sets.extrusion_colors.push(LayerItem {
        projection: ProjectionBinding::View,
        draw_function: color,
        index: layer_entry.style_layer.index,
        generate_borders: false,
        style_layer: layer_id,
        entry_slot,
        tile: Tile {
            coords: layer_entry.coords,
        },
        source_shape: shape_data,
        mask_group: MaskGroup::Vector,
        draw_kind: color_kind,
        run: None,
    });
    (
        &DrawState::<LayerItem, DrawExtrusionDepth>::INSTANCE,
        LayerDrawKind::ExtrusionDepth,
    )
}
