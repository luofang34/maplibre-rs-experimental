//! What the frame's terrain hands the main pass: whether it draws, its ground surface, and
//! which layers the drapes already show.

use rustc_hash::FxHashSet;

use crate::{
    render::render_phase::{LayerItem, RenderPhase},
    style::{Style, StyleLayerId},
    tcs::world::World,
    terrain::{drape_targets::is_drapeable, TerrainFrame},
};

/// Records whether the frame draws terrain, and hands the main pass its ground surface.
pub(super) fn set_frame(world: &mut World, frame: TerrainFrame) {
    let ground = frame
        .active
        .then_some(crate::render::ground::GroundSurface {
            draw_after_layer_index: frame.draw_after_layer_index,
            draw: crate::terrain::draw_terrain,
        });
    if let Some(slot) = world
        .resources
        .get_mut::<crate::render::ground::FrameGround>()
    {
        slot.0 = ground;
    } else {
        world
            .resources
            .insert(crate::render::ground::FrameGround(ground));
    }
    if let Some(slot) = world.resources.get_mut::<TerrainFrame>() {
        *slot = frame;
    } else {
        world.resources.insert(frame);
    }
}

/// Caches the style's drapeable layer IDs by `style.drape_revision()` so terrain frames do not
/// rebuild the filter set repeatedly.
#[derive(Default)]
struct DrapeableLayersCache {
    style_rev: Option<u64>,
    layers: FxHashSet<StyleLayerId>,
}

impl DrapeableLayersCache {
    fn layers(&mut self, style: &Style) -> &FxHashSet<StyleLayerId> {
        let rev = style.drape_revision();
        if self.style_rev != Some(rev) {
            self.style_rev = Some(rev);
            self.layers.clear();
            self.layers.extend(
                style
                    .layers
                    .iter()
                    .filter(|layer| {
                        is_drapeable(&layer.type_)
                            && layer.layer_blend().is_normal()
                            && crate::vector::structures::kind_in_style(layer, style).is_none()
                    })
                    .map(crate::style::layer::StyleLayer::layer_id),
            );
        }
        &self.layers
    }
}

pub(super) fn hide_draped_layers(world: &mut World, style: &Style) {
    if world
        .resources
        .get::<RenderPhase<LayerItem>>()
        .is_none_or(|phase| phase.size() == 0)
    {
        return;
    }
    if world.resources.get::<DrapeableLayersCache>().is_none() {
        world.resources.insert(DrapeableLayersCache::default());
    }
    let Some(mut cache) = world.resources.remove::<DrapeableLayersCache>() else {
        return;
    };
    let Some(mut layer_phase) = world.resources.remove::<RenderPhase<LayerItem>>() else {
        world.resources.insert(cache);
        return;
    };
    let pool = match world
        .resources
        .get::<crate::render::eventually::Eventually<crate::vector::VectorBufferPool>>()
    {
        Some(crate::render::eventually::Eventually::Initialized(pool)) => Some(pool),
        _ => None,
    };
    let drapeable = cache.layers(style);
    layer_phase.retain(|item| {
        if !drapeable.contains(&item.style_layer) {
            return true;
        }
        if item.draw_kind == crate::render::render_phase::LayerDrawKind::LineDepth {
            return true;
        }
        if item.draw_kind == crate::render::render_phase::LayerDrawKind::VectorLine
            && let Some(pool) = pool
            && pool
                .as_ref()
                .resolve_entry(item.tile.coords, item.style_layer, item.entry_slot)
                .is_some_and(crate::vector::resource::IndexEntry::has_spatial_line_heights)
        {
            return true;
        }
        false
    });
    world.resources.insert(cache);
    world.resources.insert(layer_phase);
}
