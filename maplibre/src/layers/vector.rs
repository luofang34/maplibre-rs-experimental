//! Vector tile processing, GPU geometry pools and fill, line and circle draws.

#![deny(missing_docs)]

use std::{marker::PhantomData, rc::Rc};

pub use buckets::{
    AvailableVectorLayerBucket, MissingVectorLayerBucket, VectorLayerBucket,
    VectorLayerBucketComponent,
};
pub use process_vector::*;
pub use transferables::{
    DefaultVectorTransferables, LayerIndexed, LayerMissing, LayerTessellated,
    SymbolLayerTessellated, TessellatedLayerPayload, TileTessellated, VectorTransferables,
};

use crate::{
    coords::WorldTileCoords,
    environment::Environment,
    io::tile_sources::TileKind,
    kernel::Kernel,
    plugin::Plugin,
    render::{
        eventually::Eventually,
        resource::FeaturePipelinePair,
        shaders::{ExtrusionPass, FillShaderFeatureMetadata, ShaderLayerMetadata},
        tile_view_pattern::{HasTile, ViewTileSources},
        ShaderVertex,
    },
    schedule::{system::SystemContainer, RenderStageLabel, Schedule},
    tcs::world::World,
    vector::{
        systems::{
            populate_world_system::PopulateWorldSystem, queue_system::queue_system,
            request_system::RequestSystem, resource_system::resource_system,
            unread_symbols_system::UnreadSymbolsSystem,
        },
        tessellation::IndexDataType,
    },
};

mod assets;
mod availability;
pub use assets::translucent_pattern::{
    AirspaceBarrierProvider, TranslucentBarrierHook, TranslucentBarrierProvider,
    TranslucentBarrierUniforms,
};
pub(crate) use assets::{
    circle_uniforms, content, extrusion_elevation, line_dash, pattern, translucent_pattern,
};
pub(crate) use availability::{DeepestVectorZoom, VectorTilesDone};
#[cfg(all(test, feature = "headless"))]
pub(crate) use systems::queue_system::queue_system as run_queue_system;
pub use systems::upload_system::policy::{
    DefaultVolumetricLayerPolicy, VolumetricLayerPolicy, VolumetricLayerPolicyHook,
};
pub mod feature_paint;
pub use resource::{
    AllocationError, BackingBufferType, BufferPool, IndexEntry, LayerGeometryUpload, RingIndex,
    UniformLayerUpload,
};

#[cfg(feature = "mlt")]
pub use crate::io::vector_tile::mlt;
pub use crate::io::vector_tile::rescale::{
    self, into_descendant as rescale_into_descendant, slice_descendant,
};
pub(crate) use crate::render::resource::buffer_pool as resource;
mod buckets;
mod process_vector;
pub(crate) mod structures;
mod systems;
#[cfg(feature = "headless")]
pub(crate) use systems::arrival_sync;
#[cfg(all(test, feature = "headless", not(target_arch = "wasm32")))]
pub(crate) use systems::populate_world_system;
pub use systems::{
    populate_world_system::apply_vector_worker_batch,
    render_commands,
    request_system::{depends_on_overscaling, fetch_vector_apc},
};
pub(crate) use systems::{request_system, upload_system};
pub mod tessellation;
pub(crate) mod transferables;
pub(crate) use crate::style::layer::uniform_paint;

/// Fill pipeline variants for one projection/opacity mode (`standard`, 4B `compact`, 8B `outlined`).
pub(crate) struct FillVariantPipelines {
    pub(crate) standard: crate::render::resource::FeaturePipelinePair,
    pub(crate) compact: wgpu::RenderPipeline,
    pub(crate) compact_outlined: wgpu::RenderPipeline,
}

impl FillVariantPipelines {
    #[inline]
    fn select(
        &self,
        uniform: bool,
        compact: crate::render::shaders::CompactVertexFormat,
    ) -> &wgpu::RenderPipeline {
        match compact {
            crate::render::shaders::CompactVertexFormat::Fill => &self.compact,
            crate::render::shaders::CompactVertexFormat::OutlinedFill => &self.compact_outlined,
            _ => self.standard.select(uniform),
        }
    }
}

/// Polygon fill pipelines separated by projection mode (flat/globe), opacity, and stencil clipping.
#[derive(Default)]
pub(crate) struct VectorPipeline {
    flat_opaque: Option<FillVariantPipelines>,
    flat_blended: Option<FillVariantPipelines>,
    flat_opaque_unmasked: Option<FillVariantPipelines>,
    flat_blended_unmasked: Option<FillVariantPipelines>,
    globe_opaque: Option<FillVariantPipelines>,
    globe_blended: Option<FillVariantPipelines>,
}

impl VectorPipeline {
    #[inline]
    fn select(
        &self,
        globe: bool,
        opaque: bool,
        uniform: bool,
        compact: crate::render::shaders::CompactVertexFormat,
        unmasked: bool,
    ) -> Option<&wgpu::RenderPipeline> {
        let (op, bl) = match (globe, unmasked) {
            (true, _) => (&self.globe_opaque, &self.globe_blended),
            (false, true) => (&self.flat_opaque_unmasked, &self.flat_blended_unmasked),
            (false, false) => (&self.flat_opaque, &self.flat_blended),
        };
        let mode = if opaque {
            op.as_ref().or(bl.as_ref())
        } else {
            bl.as_ref()
        }?;
        Some(mode.select(uniform, compact))
    }
}

/// The pipelines of stroked lines, by where a line lies.
pub(crate) struct LinePipeline {
    flat_plain: Option<FeaturePipelinePair>,
    flat_plain_unmasked: Option<FeaturePipelinePair>,
    globe_plain: Option<FeaturePipelinePair>,
    flat: Option<FeaturePipelinePair>,
    flat_unmasked: Option<FeaturePipelinePair>,
    structure: Option<FeaturePipelinePair>,
    elevated: Option<FeaturePipelinePair>,
    elevated_depth: Option<FeaturePipelinePair>,
    terrain: Option<FeaturePipelinePair>,
}

#[derive(Default)]
struct ExtrusionModePipelines {
    depth: Option<FeaturePipelinePair>,
    color: Option<FeaturePipelinePair>,
    elevation: Option<FeaturePipelinePair>,
    compact_depth: Option<FeaturePipelinePair>,
    compact_color: Option<FeaturePipelinePair>,
    pattern: Option<FeaturePipelinePair>,
    translucent_back: Option<FeaturePipelinePair>,
    translucent_front: Option<FeaturePipelinePair>,
    compact_translucent_back: Option<FeaturePipelinePair>,
    compact_translucent_front: Option<FeaturePipelinePair>,
    translucent_pattern_back: Option<FeaturePipelinePair>,
    translucent_pattern_front: Option<FeaturePipelinePair>,
    compact_translucent_pattern_back: Option<FeaturePipelinePair>,
    compact_translucent_pattern_front: Option<FeaturePipelinePair>,
}

/// The passes of extruded polygons: depth, colour once per pixel, stencil reset, and translucent shells.
#[derive(Default)]
pub(crate) struct ExtrusionPipeline {
    flat: Option<ExtrusionModePipelines>,
    /// The opaque passes of `flat` without a clip test, for tiles that no finer tile covers.
    flat_whole: ExtrusionModePipelines,
    globe: Option<ExtrusionModePipelines>,
    clear_mark: Option<wgpu::RenderPipeline>,
}

impl ExtrusionPipeline {
    /// The next flat opaque pass without its whole-tile pipelines, and whether it draws compact
    /// vertices.
    pub(crate) fn next_whole_tile_pass(&self) -> Option<(ExtrusionPass, bool)> {
        let (flat, whole) = (self.flat.as_ref()?, &self.flat_whole);
        [
            (&flat.depth, &whole.depth, ExtrusionPass::Depth, false),
            (&flat.color, &whole.color, ExtrusionPass::Color, false),
            (
                &flat.compact_depth,
                &whole.compact_depth,
                ExtrusionPass::Depth,
                true,
            ),
            (
                &flat.compact_color,
                &whole.compact_color,
                ExtrusionPass::Color,
                true,
            ),
        ]
        .into_iter()
        .find(|(clipping, whole, ..)| clipping.is_some() && whole.is_none())
        .map(|(_, _, pass, compact)| (pass, compact))
    }

    #[inline]
    fn for_globe(&self, globe: bool) -> Option<&ExtrusionModePipelines> {
        if globe {
            self.globe.as_ref()
        } else {
            self.flat.as_ref()
        }
    }

    fn slot_mut(&mut self, globe: bool) -> &mut Option<ExtrusionModePipelines> {
        if globe {
            &mut self.globe
        } else {
            &mut self.flat
        }
    }
}

#[derive(Default)]
pub(crate) struct CirclePipeline {
    pub(crate) standard: Option<crate::render::resource::FeaturePipelinePair>,
    pub(crate) compact: Option<crate::render::resource::FeaturePipelinePair>,
    pub(crate) feature_stroke: Option<wgpu::RenderPipeline>,
    pub(crate) compact_feature_stroke: Option<wgpu::RenderPipeline>,
    pub(crate) dynamic_radius: Option<wgpu::RenderPipeline>,
    pub(crate) compact_dynamic_radius: Option<wgpu::RenderPipeline>,
}
impl CirclePipeline {
    #[inline]
    pub(crate) fn select_entry(
        &self,
        entry: &resource::IndexEntry,
    ) -> Option<&wgpu::RenderPipeline> {
        let compact = entry.is_compact_circle();
        if entry.is_dynamic_circle_metadata() {
            if compact {
                self.compact_dynamic_radius.as_ref()
            } else {
                self.dynamic_radius.as_ref()
            }
        } else if entry.is_dual_feature_metadata() {
            if compact {
                self.compact_feature_stroke.as_ref()
            } else {
                self.feature_stroke.as_ref()
            }
        } else {
            let pair = if compact {
                self.compact.as_ref()
            } else {
                self.standard.as_ref()
            }?;
            Some(pair.select(entry.is_uniform_feature_metadata()))
        }
    }
}

/// GPU storage for tile geometry, per-layer paint and per-vertex feature colors.
pub type VectorBufferPool = BufferPool<
    crate::render::upload_queue::UploadQueue,
    wgpu::Buffer,
    ShaderVertex,
    IndexDataType,
    ShaderLayerMetadata,
    FillShaderFeatureMetadata,
>;

/// Registers vector requests, worker results, geometry uploads and layer draws.
/// `T` supplies the host-specific worker message representation.
pub struct VectorPlugin<T>(PhantomData<T>);

impl<T: VectorTransferables> Default for VectorPlugin<T> {
    fn default() -> Self {
        Self(Default::default())
    }
}

/// Whether a tile's geometry has reached the buffer pool, which the upload system fills in
/// one pass per tile, or the tile has nothing to upload: no vector data at all, or none with
/// geometry. A drape drawn from a finished tile before its upload would miss every layer.
pub fn geometry_uploaded(coords: WorldTileCoords, world: &World) -> bool {
    let Some(buckets) = world.tiles.query::<&VectorLayerBucketComponent>(coords) else {
        return true;
    };
    if !buckets.done {
        return false;
    }
    match world.resources.get::<Eventually<VectorBufferPool>>() {
        Some(Eventually::Initialized(pool)) => {
            if !pool.has_capacity()
                || buckets
                    .uploaded_stamp
                    .is_some_and(|(_, eviction_gen)| eviction_gen == pool.eviction_generation())
            {
                return true;
            }
            buckets.layers.iter().all(|layer| match layer {
                VectorLayerBucket::AvailableLayer(bucket) => {
                    !bucket.buffer.has_drawable_geometry()
                        || pool.has_layer(coords, &bucket.style_layer_id)
                }
                VectorLayerBucket::Missing(_) => true,
            })
        }
        _ => !buckets.layers.iter().any(|layer| match layer {
            VectorLayerBucket::AvailableLayer(bucket) => bucket.buffer.has_drawable_geometry(),
            VectorLayerBucket::Missing(_) => false,
        }),
    }
}

/// Checks that a tile's vector geometry has reached the active GPU buffer pool.
pub(crate) struct UploadedVectorGeometry {
    check_gpu: bool,
    pub(crate) max_zoom: Option<u8>,
}

impl UploadedVectorGeometry {
    pub(crate) fn for_world(world: &World) -> Self {
        let (check_gpu, pool_max) = match world.resources.get::<Eventually<VectorBufferPool>>() {
            Some(Eventually::Initialized(pool)) if pool.has_capacity() => {
                (true, pool.as_ref().max_zoom())
            }
            _ => (false, None),
        };
        let tiles_max = world.tiles.max_zoom();
        let max_zoom = if check_gpu {
            Some(pool_max.unwrap_or(0).max(tiles_max.unwrap_or(0)))
        } else {
            None
        };
        Self {
            check_gpu,
            max_zoom,
        }
    }
}

impl HasTile for UploadedVectorGeometry {
    fn has_tile(&self, coords: WorldTileCoords, world: &World) -> bool {
        !self.check_gpu || geometry_uploaded(coords, world)
    }
}

fn vector_pattern_state(world: &World) -> (bool, Option<u8>) {
    let uploaded = UploadedVectorGeometry::for_world(world);
    (uploaded.check_gpu, uploaded.max_zoom)
}

fn vector_geometry_uploaded(coords: WorldTileCoords, world: &World) -> bool {
    geometry_uploaded(coords, world)
}

pub(crate) fn install_pattern_hooks(world: &mut World) {
    let hooks = world
        .resources
        .get_or_init_mut::<crate::render::tile_view_pattern::PatternDomainHooks>();
    hooks.vector_state = Some(vector_pattern_state);
    hooks.vector_geometry_uploaded = Some(vector_geometry_uploaded);
}

fn populate_vector_pass_refs<'w>(
    world: &'w World,
    refs: &mut crate::render::pass_refs::PassFrameRefs<'w>,
) {
    use crate::render::pass_refs::{initialized, DomainPassSlot};
    refs.set_slot(
        DomainPassSlot::VectorPipeline,
        initialized::<VectorPipeline>(world),
    );
    refs.set_slot(
        DomainPassSlot::CirclePipeline,
        initialized::<CirclePipeline>(world),
    );
    refs.set_slot(
        DomainPassSlot::LinePipeline,
        initialized::<LinePipeline>(world),
    );
    refs.set_slot(
        DomainPassSlot::ExtrusionPipeline,
        initialized::<ExtrusionPipeline>(world),
    );
    refs.set_slot(
        DomainPassSlot::PatternResources,
        world.resources.get::<pattern::PatternResources>(),
    );
    refs.set_slot(
        DomainPassSlot::LineDashes,
        world.resources.get::<line_dash::LineDashResources>(),
    );
    refs.set_slot(
        DomainPassSlot::CircleUniforms,
        world.resources.get::<circle_uniforms::CircleDrawUniforms>(),
    );
}

impl<E: Environment, T: VectorTransferables> Plugin<E> for VectorPlugin<T> {
    fn build(
        &self,
        schedule: &mut Schedule,
        kernel: Rc<Kernel<E>>,
        world: &mut World,
        _renderer: &mut crate::render::Renderer,
    ) -> Result<(), crate::plugin::PluginError> {
        crate::tcs::geometry_index::register_mvt_materializer(
            crate::io::vector_tile::index_mvt_bytes_rescaled,
        );
        install_pattern_hooks(world);
        crate::render::pass_refs::PassRefPopulators::register(
            world,
            crate::render::pass_refs::PassFrameRefs::DOMAIN_VECTOR,
            populate_vector_pass_refs,
        );
        if !world.resources.exists::<VolumetricLayerPolicyHook>() {
            world
                .resources
                .insert(VolumetricLayerPolicyHook(std::sync::Arc::new(
                    DefaultVolumetricLayerPolicy,
                )));
        }
        #[cfg(feature = "experimental")]
        if !world.resources.exists::<TranslucentBarrierHook>() {
            world
                .resources
                .insert(TranslucentBarrierHook(std::sync::Arc::new(
                    AirspaceBarrierProvider,
                )));
        }
        world
            .resources
            .get_or_init_mut::<crate::render::graph::LayerPassHooks>()
            .try_draw_vector_group = Some(render_commands::try_draw_vector_group);
        let resources = &mut world.resources;

        resources.insert(Eventually::<VectorBufferPool>::Uninitialized);
        resources.insert(Eventually::<VectorPipeline>::Uninitialized);
        resources.insert(Eventually::<LinePipeline>::Uninitialized);
        resources.insert(Eventually::<CirclePipeline>::Uninitialized);
        resources.insert(Eventually::<ExtrusionPipeline>::Uninitialized);

        resources
            .get_or_init_mut::<ViewTileSources>()
            .add::<VectorTilesDone>(TileKind::Vector);

        schedule.add_early_system_to_stage(
            RenderStageLabel::Request,
            SystemContainer::new(PopulateWorldSystem::<E, T>::new(&kernel)),
        )?;
        schedule.add_early_system_to_stage(
            RenderStageLabel::Request,
            SystemContainer::new(UnreadSymbolsSystem::<E, T>::new(&kernel)),
        )?;
        schedule.add_system_to_stage(
            RenderStageLabel::Request,
            SystemContainer::new(RequestSystem::<E, T>::new(&kernel)),
        )?;

        schedule.add_system_to_stage(RenderStageLabel::Prepare, resource_system)?;
        schedule.add_system_to_stage(RenderStageLabel::Queue, queue_system)?;
        schedule.add_system_to_stage(
            RenderStageLabel::PhaseSort,
            circle_uniforms::prepare_circle_uniforms_system,
        )?;
        Ok(())
    }
}

pub(crate) use crate::tcs::tile_epochs::{
    bump_vector_arrival_epoch as bump_arrival_epoch,
    bump_vector_upload_stamp_epoch as bump_upload_stamp_epoch,
    vector_arrival_epoch as arrival_epoch, vector_upload_stamp_epoch as upload_stamp_epoch,
};
