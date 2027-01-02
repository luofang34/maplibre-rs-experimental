//! Grouped depth-only occlusion pre-pass planning for elevated vector line layers.

use rustc_hash::FxHashMap;

use crate::{
    render::{
        render_phase::{DrawState, LayerDrawKind, LayerItem, MaskGroup, ProjectionBinding},
        tile_view_pattern::ShapeDrawData,
    },
    style::{Style, StyleLayerId},
    tcs::tiles::Tile,
    vector::render_commands::DrawElevatedLineDepth,
};

/// Maps every `line` layer belonging to a contiguous line run that precedes a visible
/// `fill-extrusion` or `mesh` layer to the painter-order `index` of that run's final line layer.
///
/// Deferring the depth pre-pass to the end of the line run lets sibling casings and decks at
/// the same elevation composite in painter order while still occluding taller 3D geometry drawn
/// afterward.
pub(super) fn compute_group_ends(style: &Style) -> FxHashMap<StyleLayerId, u32> {
    let mut result = FxHashMap::default();
    let last_3d = style.layers.iter().rposition(|layer| {
        !layer.is_hidden() && matches!(layer.type_.as_str(), "fill-extrusion" | "mesh")
    });
    let Some(last_3d) = last_3d else {
        return result;
    };
    let mut run_start: Option<usize> = None;
    for (idx, layer) in style.layers.iter().enumerate() {
        if idx >= last_3d {
            break;
        }
        if layer.type_ == "line" {
            run_start.get_or_insert(idx);
        } else if let Some(start) = run_start.take() {
            if let Some(slice) = style.layers.get(start..idx) {
                assign_run_end(slice, &mut result);
            }
        }
    }
    if let Some(start) = run_start
        && let Some(slice) = style.layers.get(start..last_3d)
    {
        assign_run_end(slice, &mut result);
    }
    result
}

fn assign_run_end(run: &[crate::style::layer::StyleLayer], out: &mut FxHashMap<StyleLayerId, u32>) {
    let Some(last) = run.last() else {
        return;
    };
    for layer in run {
        out.insert(layer.layer_id(), last.index);
    }
}

/// Appends a grouped depth-write [`LayerItem`] when `layer_id` belongs to a line run that
/// precedes 3D extrusions or meshes.
pub(super) fn push_if_grouped(
    group_ends: &FxHashMap<StyleLayerId, u32>,
    layer_id: StyleLayerId,
    entry_slot: u16,
    coords: crate::coords::WorldTileCoords,
    source_shape: ShapeDrawData,
    out: &mut Vec<LayerItem>,
) {
    let Some(&group_end_idx) = group_ends.get(&layer_id) else {
        return;
    };
    out.push(LayerItem {
        projection: ProjectionBinding::View,
        draw_function: &DrawState::<LayerItem, DrawElevatedLineDepth>::INSTANCE,
        index: group_end_idx,
        generate_borders: false,
        style_layer: layer_id,
        entry_slot,
        tile: Tile { coords },
        source_shape,
        mask_group: MaskGroup::Unmasked,
        draw_kind: LayerDrawKind::LineDepth,
        run: None,
    });
}

/// Admission inputs deciding whether an unclipped 3D or overlay layer entry is skipped.
pub(super) struct UnclippedAdmit {
    pub(super) is_translucent: bool,
    pub(super) is_fine_first: bool,
    pub(super) is_dynamic_spatial_line: bool,
    pub(super) is_terrain_overlay: bool,
    pub(super) in_overscale: bool,
    pub(super) sibling_blocked: bool,
    pub(super) shape_key: (i32, crate::coords::WorldTileCoords, u32),
    pub(super) overlay_key: (
        i32,
        crate::coords::WorldTileCoords,
        Option<crate::coords::WorldTileCoords>,
        u32,
    ),
}

/// Evaluates overscale, sibling readiness, and deduplication for unclipped 3D and overlay draws.
pub(super) fn should_skip_unclipped(
    admit: UnclippedAdmit,
    cover_3d: &super::atomic_cover::UnmaskedCover,
    queued_unclipped_3d: &mut rustc_hash::FxHashSet<(i32, crate::coords::WorldTileCoords, u32)>,
    queued_overlay_lines: &mut rustc_hash::FxHashSet<(
        i32,
        crate::coords::WorldTileCoords,
        Option<crate::coords::WorldTileCoords>,
        u32,
    )>,
) -> bool {
    if admit.is_translucent || admit.is_fine_first {
        !admit.in_overscale
            || admit.sibling_blocked
            || !cover_3d.draws(admit.shape_key)
            || !queued_unclipped_3d.insert(admit.shape_key)
    } else if admit.is_dynamic_spatial_line {
        !admit.in_overscale || !queued_unclipped_3d.insert(admit.shape_key)
    } else if admit.is_terrain_overlay {
        !admit.in_overscale
            || admit.sibling_blocked
            || !super::atomic_cover::admit_overlay_line(
                queued_overlay_lines,
                admit.overlay_key.0,
                admit.overlay_key.1,
                admit.overlay_key.2,
                admit.overlay_key.3,
            )
    } else {
        false
    }
}

/// Appends deferred extrusion, translucent shell, and grouped line-depth items after the tile loop.
///
/// Raster and custom layers can leave the stencil mark set, and extrusion colours skip marked
/// pixels, so the mark is cleared both before and after the colours of a layer.
pub(super) fn drain_deferred(
    phase: &mut crate::render::render_phase::RenderPhase<LayerItem>,
    extrusion_colors: &mut Vec<LayerItem>,
    extrusion_clears: &mut Vec<LayerItem>,
    translucent_fronts: &mut Vec<LayerItem>,
    translucent_clears: &mut Vec<LayerItem>,
    elevated_line_depths: &mut Vec<LayerItem>,
) {
    for item in extrusion_clears
        .iter()
        .copied()
        .chain(extrusion_colors.drain(..))
        .chain(extrusion_clears.iter().copied())
        .chain(translucent_fronts.drain(..))
        .chain(translucent_clears.drain(..))
        .chain(elevated_line_depths.drain(..))
    {
        phase.add(item);
    }
    extrusion_clears.clear();
}
