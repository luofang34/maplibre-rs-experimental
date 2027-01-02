//! Vector line dash-binding hook populated by `layers::vector` for `SHADOW_PASS`.

use crate::{style::StyleLayerId, tcs::world::World};

/// Vector-provided callbacks binding `@group(1)` line dash resources during `SHADOW_PASS`.
#[derive(Clone, Copy)]
pub(crate) struct LineShadowDashHook {
    /// Bind group layout entries matching `LineDashResources` (`@group(1)`).
    pub(crate) bind_group_layout_entries: fn() -> Vec<wgpu::BindGroupLayoutEntry>,
    /// Binds `@group(1)` dash texture, sampler, and uniform buffer for `layer_id`.
    pub(crate) bind: for<'w> fn(&mut wgpu::RenderPass<'w>, &'w World, StyleLayerId) -> bool,
}
