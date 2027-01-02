//! Elevated map-aligned line shadow-caster collection and draw recording.

use rustc_hash::FxHashSet;

use super::{bind_and_draw_indexed, ShadowCasterDraw, MAX_CASTER_DRAWS};
use crate::{
    coords::WorldTileCoords,
    render::{
        pass_refs::{initialized, VectorPoolRef},
        render_phase::UNSET_ENTRY_SLOT,
        resource::buffer_pool::IndexEntry,
        shaders::GpuShaderVertex,
        shadow::{
            cascade::{tile_meta_if_in_range, ShadowOrigin},
            pipelines::ShadowPipelines,
            LineShadowDashHook, TileCasterMeta,
        },
    },
    style::{
        layer::LayerPaint,
        line_stroke::{LinePitchAlignment, LineStroke},
    },
    tcs::world::World,
};

pub(super) fn collect_line_casters<'a>(
    entries: impl Iterator<Item = &'a IndexEntry>,
    (origin, style_zoom, range_m): (ShadowOrigin, f64, f64),
    keep: &FxHashSet<WorldTileCoords>,
    (metas, out): (&mut Vec<TileCasterMeta>, &mut Vec<ShadowCasterDraw>),
) {
    for entry in entries {
        if metas.len() >= MAX_CASTER_DRAWS {
            return;
        }
        if entry.style_layer.is_hidden()
            || entry.style_layer.type_ != "line"
            || !entry.has_spatial_line_heights()
            || entry.indices_range().is_empty()
        {
            continue;
        }
        let has_legacy_elev = matches!(
            entry.style_layer.paint.as_ref(),
            Some(LayerPaint::Line(p)) if p.line_elevation.is_some()
        );
        let alignment =
            LineStroke::of_layer(&entry.style_layer).resolved_pitch_alignment(has_legacy_elev);
        if alignment != LinePitchAlignment::Map {
            continue;
        }
        let Some(meta) = tile_meta_if_in_range(entry.coords, origin, style_zoom, range_m, keep)
        else {
            continue;
        };
        let meta_index = metas.len() as u32;
        metas.push(meta);
        out.push(ShadowCasterDraw {
            coords: entry.coords,
            style_layer: entry.style_layer_id,
            compact: false,
            uniform_fm: entry.is_uniform_feature_metadata(),
            meta_index,
        });
    }
}

pub(super) fn draw_line_casters<'w>(
    pass: &mut wgpu::RenderPass<'w>,
    world: &'w World,
    pipelines: &'w ShadowPipelines,
    meta_buf: &'w wgpu::Buffer,
    draws: &[ShadowCasterDraw],
) {
    if draws.is_empty() {
        return;
    }
    let (Some(hook), Some(pool), Some(p_std), Some(p_uni)) = (
        world.resources.get::<LineShadowDashHook>().copied(),
        initialized::<VectorPoolRef>(world),
        pipelines.line_std.as_ref(),
        pipelines.line_std_uniform.as_ref(),
    ) else {
        return;
    };
    let meta_stride = std::mem::size_of::<TileCasterMeta>() as u64;
    let vtx_stride = std::mem::size_of::<GpuShaderVertex>() as u64;
    for draw in draws {
        let Some(entry) =
            pool.as_ref()
                .resolve_entry(draw.coords, draw.style_layer, UNSET_ENTRY_SLOT)
        else {
            continue;
        };
        if entry.indices_range().is_empty() {
            continue;
        }
        let Some(meta_slab) = pool.metadata_for(entry) else {
            continue;
        };
        if !(hook.bind)(pass, world, draw.style_layer) {
            continue;
        }
        pass.set_pipeline(if draw.uniform_fm { p_uni } else { p_std });
        let off = u64::from(draw.meta_index) * meta_stride;
        pass.set_vertex_buffer(1, meta_buf.slice(off..off + meta_stride));
        pass.set_vertex_buffer(2, meta_slab.slice(entry.layer_metadata_buffer_range()));
        bind_and_draw_indexed(
            pass,
            pool,
            entry,
            vtx_stride,
            (!draw.uniform_fm).then_some(3),
        );
    }
}
