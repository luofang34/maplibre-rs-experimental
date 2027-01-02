//! Shadow line dash hook and render-bundle generation sampling helpers.

use crate::tcs::world::World;

pub(super) fn ensure_line_shadow_dash_hook(world: &mut World) {
    if !world
        .resources
        .exists::<crate::render::shadow::LineShadowDashHook>()
    {
        world
            .resources
            .insert(crate::render::shadow::LineShadowDashHook {
                bind_group_layout_entries:
                    crate::vector::line_dash::LineDashResources::layout_entries,
                bind: bind_line_dash_for_shadow,
            });
    }
}

pub(super) fn sample_vector_bundle_generations(
    world: &World,
) -> crate::render::render_bundle::RenderBundleGenerations {
    let vector_pipelines = world
        .resources
        .get::<crate::render::render_bundle::RenderBundleGenerations>()
        .map_or(0, |gens| gens.vector_pipelines);
    let line_dashes = world
        .resources
        .get::<crate::vector::line_dash::LineDashResources>()
        .map_or(0, |d| d.bind_group_generation());
    let patterns = world
        .resources
        .get::<crate::vector::pattern::PatternResources>()
        .map_or(0, |p| p.bind_group_generation());
    let extrusion_elevation = world
        .resources
        .get::<crate::vector::extrusion_elevation::ExtrusionElevationResources>()
        .map_or(0, |e| e.bind_group_generation());
    let translucent_pattern = world
        .resources
        .get::<crate::vector::translucent_pattern::TranslucentPatternResources>()
        .map_or(0, |p| p.bind_group_generation());
    let shadow_receiver = match world
        .resources
        .get::<crate::render::eventually::Eventually<crate::render::shadow::ShadowResources>>()
    {
        Some(crate::render::eventually::Eventually::Initialized(s)) => s.receiver_generation(),
        _ => 0,
    };
    crate::render::render_bundle::RenderBundleGenerations {
        vector_pipelines,
        line_dashes,
        patterns,
        extrusion_elevation,
        translucent_pattern,
        shadow_receiver,
    }
}

fn bind_line_dash_for_shadow<'w>(
    pass: &mut wgpu::RenderPass<'w>,
    world: &'w World,
    layer_id: crate::style::StyleLayerId,
) -> bool {
    let Some(dashes) = world
        .resources
        .get::<crate::vector::line_dash::LineDashResources>()
    else {
        return false;
    };
    pass.set_bind_group(1, dashes.binding_for_pass(layer_id, false), &[]);
    true
}
