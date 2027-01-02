//! Active-zoom filtering and one-category-per-frame post-load pipeline prewarming.

use super::{pipeline_checks::PreparedFlags, prepared_state::VectorPreparedState};
use crate::{
    render::{
        eventually::{Eventually, Eventually::Initialized},
        eye_covering::EyeInFrame,
        shaders::ExtrusionPass,
        tile_view_pattern::WgpuTileViewPattern,
    },
    tcs::world::World,
    vector::{CirclePipeline, ExtrusionPipeline, LinePipeline, VectorPipeline},
};

#[derive(Clone, Copy, Debug)]
pub(super) struct LayerZoomRange {
    pub(super) minzoom: Option<f64>,
    pub(super) maxzoom: Option<f64>,
}

impl LayerZoomRange {
    #[inline]
    pub(super) fn overlaps(self, lo: f64, hi: f64) -> bool {
        self.minzoom.is_none_or(|min| hi >= min) && self.maxzoom.is_none_or(|max| lo < max)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CircleLayerFlags {
    pub(super) standard: bool,
    pub(super) compact: bool,
    pub(super) feature_stroke: bool,
    pub(super) compact_feature_stroke: bool,
    pub(super) dynamic_radius: bool,
    pub(super) compact_dynamic_radius: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum LayerPipelineKind {
    Fill { opaque: bool, blended: bool },
    FlatLine { dash_or_pattern: bool },
    ElevatedLine,
    Circle(CircleLayerFlags),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct LayerPipelineReq {
    pub(super) zoom: LayerZoomRange,
    pub(super) kind: LayerPipelineKind,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ActiveZoomWindow {
    pub(super) style_zoom: f64,
    pub(super) lo: f64,
    pub(super) hi: f64,
}

impl ActiveZoomWindow {
    pub(super) fn from_world(world: &World, style_zoom: f64, view_zoom: f64) -> Self {
        let mut lo = style_zoom.min(view_zoom);
        let mut hi = style_zoom.max(view_zoom);
        if let Some(Initialized(tvp)) = world.resources.get::<Eventually<WgpuTileViewPattern>>() {
            let (min_z, max_z) = tvp.vector_zoom_bounds();
            if min_z <= max_z {
                lo = lo.min(f64::from(min_z));
                hi = hi.max(f64::from(max_z));
            }
        }
        Self { style_zoom, lo, hi }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ActiveFlagsKey {
    pub(super) style_rev: u64,
    pub(super) terrain_needed: bool,
    pub(super) lo_bits: u64,
    pub(super) hi_bits: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ActiveLayerFlags {
    pub(super) needs_fill: bool,
    pub(super) needs_fill_opaque: bool,
    pub(super) needs_fill_blended: bool,
    pub(super) needs_flat_lines: bool,
    pub(super) needs_terrain_lines: bool,
    pub(super) needs_elevated_lines: bool,
    pub(super) needs_circle: bool,
    pub(super) circle: CircleLayerFlags,
    pub(super) has_pattern_paint: bool,
    pub(super) has_dash_or_pattern_line: bool,
}

impl ActiveLayerFlags {
    pub(super) fn compute(
        reqs: &[LayerPipelineReq],
        pattern_zooms: &[LayerZoomRange],
        window: ActiveZoomWindow,
        terrain_needed: bool,
    ) -> Self {
        let mut out = Self::default();
        for req in reqs {
            if !req.zoom.overlaps(window.lo, window.hi) {
                continue;
            }
            match req.kind {
                LayerPipelineKind::Fill { opaque, blended } => {
                    out.needs_fill = true;
                    out.needs_fill_opaque |= opaque;
                    out.needs_fill_blended |= blended;
                }
                LayerPipelineKind::FlatLine { dash_or_pattern } => {
                    out.needs_flat_lines = true;
                    out.has_dash_or_pattern_line |= dash_or_pattern;
                }
                LayerPipelineKind::ElevatedLine => {
                    out.needs_elevated_lines = true;
                }
                LayerPipelineKind::Circle(c) => {
                    out.needs_circle = true;
                    out.circle.standard |= c.standard;
                    out.circle.compact |= c.compact;
                    out.circle.feature_stroke |= c.feature_stroke;
                    out.circle.compact_feature_stroke |= c.compact_feature_stroke;
                    out.circle.dynamic_radius |= c.dynamic_radius;
                    out.circle.compact_dynamic_radius |= c.compact_dynamic_radius;
                }
            }
        }
        out.needs_terrain_lines = out.needs_flat_lines && terrain_needed;
        out.has_pattern_paint = pattern_zooms
            .iter()
            .any(|zoom| zoom.overlaps(window.lo, window.hi));
        out
    }
}

/// Merges at most one missing style-wide pipeline category into `flags` after initial load.
/// Order: fill -> plain line -> styled/terrain/elevated line -> circle -> pattern -> one pass of
/// opaque buildings on whole tiles.
pub(super) fn merge_next_prewarm_category(
    world: &World,
    prepared: &VectorPreparedState,
    uses_globe: bool,
    terrain_needed: bool,
    flags: &mut PreparedFlags,
) {
    if prepared.needs_fill && !fill_complete(world, prepared, uses_globe, terrain_needed) {
        flags.needs_fill = true;
        flags.needs_fill_opaque |= prepared.needs_fill_opaque;
        flags.needs_fill_blended |= prepared.needs_fill_blended;
        return;
    }
    if prepared.needs_flat_lines && !plain_lines_complete(world, uses_globe, terrain_needed) {
        flags.needs_flat_lines = true;
        return;
    }
    if styled_lines_missing(world, prepared, terrain_needed) {
        flags.needs_flat_lines |= prepared.has_dash_or_pattern_line && prepared.needs_flat_lines;
        flags.has_dash_or_pattern_line |= prepared.has_dash_or_pattern_line;
        flags.needs_terrain_lines |= prepared.needs_terrain_lines;
        flags.needs_elevated_lines |= prepared.needs_elevated_lines;
        return;
    }
    if prepared.needs_circle && !circles_complete(world, prepared, terrain_needed) {
        flags.needs_circle_standard |= prepared.needs_circle_standard;
        flags.needs_circle_compact |= prepared.needs_circle_compact;
        flags.needs_circle_feature_stroke |= prepared.needs_circle_feature_stroke;
        flags.needs_circle_compact_feature_stroke |= prepared.needs_circle_compact_feature_stroke;
        flags.needs_circle_dynamic_radius |= prepared.needs_circle_dynamic_radius;
        flags.needs_circle_compact_dynamic_radius |= prepared.needs_circle_compact_dynamic_radius;
        return;
    }
    if prepared.has_pattern_paint && !pattern_complete(world) {
        flags.has_pattern_paint = true;
        flags.prewarm_pattern = true;
        return;
    }
    flags.whole_tile_extrusion = next_whole_tile_pass(world, uses_globe, flags);
}

/// The next opaque pass to build for whole flat tiles, and whether it draws compact vertices.
/// Later eyes leave it to the first one, so that a stereo frame does not build two.
fn next_whole_tile_pass(
    world: &World,
    uses_globe: bool,
    flags: &PreparedFlags,
) -> Option<(ExtrusionPass, bool)> {
    if uses_globe || !flags.needs_extrusion_opaque || EyeInFrame::reuses_content(world) {
        return None;
    }
    match world.resources.get::<Eventually<ExtrusionPipeline>>() {
        Some(Initialized(pipeline)) => pipeline.next_whole_tile_pass(),
        _ => None,
    }
}

/// Keeps a loaded map drawing while passes for whole tiles are missing, so that they are built
/// before it rests and not during the next gesture.
pub(super) fn draw_until_whole_tile_passes_exist(
    world: &mut World,
    uses_globe: bool,
    flags: &PreparedFlags,
) {
    if next_whole_tile_pass(world, uses_globe, flags).is_some()
        && !crate::io::tile_backpressure::awaits_tiles(world, None)
    {
        crate::render::frame_signals::keep_animating(world);
    }
}

fn fill_complete(
    world: &World,
    prepared: &VectorPreparedState,
    uses_globe: bool,
    terrain_needed: bool,
) -> bool {
    let flat_or_terrain = !uses_globe || terrain_needed;
    let need_flat_op = prepared.needs_fill_opaque && flat_or_terrain;
    let need_flat_bl = prepared.needs_fill_blended && flat_or_terrain;
    let need_globe_op = prepared.needs_fill_opaque && uses_globe;
    let need_globe_bl = prepared.needs_fill_blended && uses_globe;
    matches!(
        world.resources.get::<Eventually<VectorPipeline>>(),
        Some(Initialized(vp)) if
            (!need_flat_op || (vp.flat_opaque.is_some() && vp.flat_opaque_unmasked.is_some()))
            && (!need_flat_bl || (vp.flat_blended.is_some() && vp.flat_blended_unmasked.is_some()))
            && (!need_globe_op || vp.globe_opaque.is_some())
            && (!need_globe_bl || vp.globe_blended.is_some())
    )
}

fn plain_lines_complete(world: &World, uses_globe: bool, terrain_needed: bool) -> bool {
    let flat_or_terrain = !uses_globe || terrain_needed;
    matches!(
        world.resources.get::<Eventually<LinePipeline>>(),
        Some(Initialized(lp)) if
            (!flat_or_terrain || (lp.flat_plain.is_some() && lp.flat_plain_unmasked.is_some()))
            && (!uses_globe || lp.globe_plain.is_some())
    )
}

fn styled_lines_missing(
    world: &World,
    prepared: &VectorPreparedState,
    terrain_needed: bool,
) -> bool {
    let need_flat_styled = prepared.needs_flat_lines && prepared.has_dash_or_pattern_line;
    let need_terrain = prepared.needs_flat_lines && terrain_needed;
    let need_elevated = prepared.needs_elevated_lines;
    if !(need_flat_styled || need_terrain || need_elevated) {
        return false;
    }
    !matches!(
        world.resources.get::<Eventually<LinePipeline>>(),
        Some(Initialized(lp)) if
            (!need_flat_styled || (lp.flat.is_some() && lp.flat_unmasked.is_some()))
            && (!need_terrain || (lp.structure.is_some() && lp.terrain.is_some()))
            && (!need_elevated || lp.elevated.is_some())
    )
}

fn circles_complete(world: &World, prepared: &VectorPreparedState, terrain_needed: bool) -> bool {
    let standard =
        prepared.needs_circle_standard || (terrain_needed && prepared.needs_circle_compact);
    let feature_stroke = prepared.needs_circle_feature_stroke
        || (terrain_needed && prepared.needs_circle_compact_feature_stroke);
    let dynamic_radius = prepared.needs_circle_dynamic_radius
        || (terrain_needed && prepared.needs_circle_compact_dynamic_radius);
    matches!(
        world.resources.get::<Eventually<CirclePipeline>>(),
        Some(Initialized(cp)) if
            (!standard || cp.standard.is_some())
            && (!prepared.needs_circle_compact || cp.compact.is_some())
            && (!feature_stroke || cp.feature_stroke.is_some())
            && (!prepared.needs_circle_compact_feature_stroke || cp.compact_feature_stroke.is_some())
            && (!dynamic_radius || cp.dynamic_radius.is_some())
            && (!prepared.needs_circle_compact_dynamic_radius || cp.compact_dynamic_radius.is_some())
    )
}

fn pattern_complete(world: &World) -> bool {
    world
        .resources
        .get::<crate::vector::pattern::PatternResources>()
        .is_some_and(crate::vector::pattern::PatternResources::has_pipeline)
}
