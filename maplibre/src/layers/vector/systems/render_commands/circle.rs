//! Instanced circle draw-group command binding [`CircleDrawUniforms`] and vertex/fm slabs.

use super::{
    group,
    group_state::{valid_entry, VectorGroupResources, VectorGroupState},
    resolve_circle_pipeline, resolve_vector_entry,
};
use crate::{
    render::{
        pass_refs::PassFrameRefs,
        render_phase::{LayerDrawKind, LayerItem, PhaseItem, RenderCommand, RenderCommandResult},
        tracked_pass::TrackedRenderPass,
    },
    tcs::world::World,
    vector::{circle_uniforms::CircleDrawUniforms, CirclePipeline},
};

pub(super) fn draw_circle_group<'w>(
    res: &VectorGroupResources<'w>,
    pipeline: &'w CirclePipeline,
    circle_uniforms: &'w CircleDrawUniforms,
    group: &[LayerItem],
    state: &mut VectorGroupState,
    pass: &mut TrackedRenderPass<'w>,
) {
    let Some(bind_group) = circle_uniforms.bind_group() else {
        return;
    };
    for item in group {
        let Some(entry) = valid_entry(res.buffer_pool, item) else {
            continue;
        };
        let Some(tvp_range) = item.source_shape.buffer_range() else {
            continue;
        };
        let Some((uniform_offset, is_grid)) =
            circle_uniforms.offset_and_grid(tvp_range.start, item.style_layer)
        else {
            continue;
        };
        let Some(selected) = pipeline.select_entry(entry) else {
            continue;
        };
        state.bind_pipeline_and_proj(pass, selected, item.projection, res.projection_resources);
        pass.set_bind_group(1, bind_group, &[uniform_offset]);
        let verts = if is_grid { 54 } else { 6 };
        let fm_slot = (!entry.is_uniform_feature_metadata()).then_some(1);
        let circle_count = entry.indices_range().len() as u32;
        if let Some(run) = &item.run {
            let can_whole = res.whole
                && (fm_slot.is_none()
                    || (entry.has_paired_fm()
                        && !entry.is_dual_feature_metadata()
                        && !entry.compact_format().is_compact()));
            if can_whole {
                if let Some(first) = res.buffer_pool.bind_instanced_layer_cached(
                    pass,
                    entry,
                    (fm_slot, true),
                    &mut state.slabs,
                ) {
                    pass.draw(0..verts, first + run.start..first + run.end);
                }
            } else {
                state.slabs.reset();
                if res
                    .buffer_pool
                    .bind_instanced_slice(pass, entry, fm_slot, run.start..run.end)
                {
                    pass.draw(0..verts, 0..run.end - run.start);
                }
            }
        } else if let Some(first) = res.buffer_pool.bind_instanced_layer_cached(
            pass,
            entry,
            (fm_slot, res.whole),
            &mut state.slabs,
        ) {
            pass.draw(0..verts, first..first + circle_count);
        }
    }
}

/// Binds the circle pipeline and the item's view or flat projection.
pub struct SetCircleTilePipeline;
impl RenderCommand<LayerItem> for SetCircleTilePipeline {
    fn render<'w>(
        world: &'w World,
        item: &LayerItem,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let refs = pass.as_ref().as_ref();
        let (Some(pipeline), Some(projection_resources)) = (
            resolve_circle_pipeline(refs, world),
            PassFrameRefs::resolve_projection(refs, world),
        ) else {
            return RenderCommandResult::Failure;
        };

        let Some(selected) =
            resolve_vector_entry(refs, world, item).and_then(|entry| pipeline.select_entry(entry))
        else {
            return RenderCommandResult::Failure;
        };
        pass.set_pipeline(selected);
        pass.set_bind_group(
            0,
            projection_resources.bind_group_for(item.projection_binding()),
            &[],
        );
        RenderCommandResult::Success
    }
}

/// Fused command binding the circle pipeline and drawing the bucket in one query/lookup.
pub struct DrawCircleTiles;
impl RenderCommand<LayerItem> for DrawCircleTiles {
    fn render<'w>(
        world: &'w World,
        item: &LayerItem,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        if group::try_draw_vector_group_with_kind(
            world,
            std::slice::from_ref(item),
            pass,
            LayerDrawKind::VectorCircle,
        ) {
            RenderCommandResult::Success
        } else {
            RenderCommandResult::Failure
        }
    }
}
