//! Applies in-place GPU vertex-paint updates and compact-to-standard promotions.

use rustc_hash::FxHashMap as HashMap;

use crate::{
    coords::WorldTileCoords,
    render::{
        eventually::{Eventually, Eventually::Initialized},
        shaders::CompactVertexFormat,
        upload_queue::UploadQueue,
    },
    style::{layer::LayerPaint, Style},
    tcs::world::World,
    vector::{
        feature_paint::{
            vertex_paint::{refresh_bucket_vertex_paint, VertexPaintContext, VertexPaintRefresh},
            BucketFeatureEntry,
        },
        AvailableVectorLayerBucket, VectorBufferPool, VectorLayerBucket,
        VectorLayerBucketComponent,
    },
};

pub(super) struct GpuVertexUpdate {
    pub coords: WorldTileCoords,
    pub layer_id: String,
    pub promote_to_standard: bool,
    pub bump_revision: bool,
}

pub(super) fn overscaling_for(coords: WorldTileCoords, overscaled_zoom: u8) -> f64 {
    2.0_f64.powi(i32::from(
        overscaled_zoom.saturating_sub(u8::from(coords.z)),
    ))
}

pub(super) fn refresh_bucket_vertices(
    style_layer: &crate::style::layer::StyleLayer,
    bucket: &mut AvailableVectorLayerBucket,
    entries: Option<&[BucketFeatureEntry]>,
    (prev_layer, entry_compact, style_zoom, overscaling): (
        Option<&crate::style::layer::StyleLayer>,
        Option<CompactVertexFormat>,
        f64,
        f64,
    ),
    needs_worker_refresh: &mut bool,
) -> bool {
    match refresh_bucket_vertex_paint(
        style_layer,
        bucket,
        entries,
        VertexPaintContext {
            prev_layer,
            entry_compact,
            style_zoom,
            overscaling,
        },
    ) {
        VertexPaintRefresh::Unchanged => false,
        VertexPaintRefresh::Updated => true,
        VertexPaintRefresh::NeedsWorkerRefresh => {
            *needs_worker_refresh = true;
            false
        }
    }
}

pub(super) fn needs_circle_standard_promotion(
    style_layer: &crate::style::layer::StyleLayer,
    entry_compact: Option<CompactVertexFormat>,
) -> bool {
    entry_compact.is_some_and(CompactVertexFormat::is_circle)
        && !matches!(
            style_layer.paint.as_ref(),
            Some(LayerPaint::Circle(paint)) if paint.uses_uniform_circle_geometry()
        )
}

pub(super) fn collect_paint_changes(
    vector_pool: &VectorBufferPool,
    style_layer: &crate::style::layer::StyleLayer,
    prev_paint_layers: &mut HashMap<String, std::sync::Arc<crate::style::layer::StyleLayer>>,
) -> rustc_hash::FxHashSet<WorldTileCoords> {
    let mut paint_coords = rustc_hash::FxHashSet::default();
    for entry in vector_pool.as_ref().iter().flatten() {
        if entry.style_layer.id == style_layer.id && !entry.style_layer.same_paint(style_layer) {
            prev_paint_layers
                .entry(style_layer.id.clone())
                .or_insert_with(|| entry.style_layer.clone());
            paint_coords.insert(entry.coords);
        }
    }
    paint_coords
}

pub(super) fn queue_vertex_update_if_changed(
    style_layer: &crate::style::layer::StyleLayer,
    bucket: &mut AvailableVectorLayerBucket,
    entries: Option<&[BucketFeatureEntry]>,
    (coords, prev_layer, entry_compact, style_zoom, overscaling): (
        WorldTileCoords,
        Option<&crate::style::layer::StyleLayer>,
        Option<CompactVertexFormat>,
        f64,
        f64,
    ),
    (is_uploaded, is_layer_touched): (bool, bool),
    (vertex_updates, needs_worker_refresh): (&mut Vec<GpuVertexUpdate>, &mut bool),
) {
    if refresh_bucket_vertices(
        style_layer,
        bucket,
        entries,
        (prev_layer, entry_compact, style_zoom, overscaling),
        needs_worker_refresh,
    ) && is_uploaded
    {
        vertex_updates.push(GpuVertexUpdate {
            coords,
            layer_id: style_layer.id.clone(),
            promote_to_standard: needs_circle_standard_promotion(style_layer, entry_compact),
            bump_revision: !is_layer_touched,
        });
    }
}

pub(super) fn apply_gpu_vertex_updates(
    world: &mut World,
    style: &Style,
    queue: &UploadQueue,
    updates: Vec<GpuVertexUpdate>,
) -> bool {
    if updates.is_empty() {
        return false;
    }
    let has_dem = crate::terrain::source::dem_source(style).is_some();
    let mut spatial_purges: HashMap<WorldTileCoords, Vec<String>> = HashMap::default();
    let mut promoted_reupload = false;
    let Some(Initialized(vector_pool)) = world.resources.get_mut::<Eventually<VectorBufferPool>>()
    else {
        return false;
    };
    for update in updates {
        let GpuVertexUpdate {
            coords,
            layer_id,
            promote_to_standard,
            bump_revision,
        } = update;
        let updated_in_place = !promote_to_standard
            && world
                .tiles
                .query::<&VectorLayerBucketComponent>(coords)
                .and_then(|comp| {
                    comp.layers.iter().find_map(|layer| match layer {
                        VectorLayerBucket::AvailableLayer(avail)
                            if avail.style_layer_id == layer_id =>
                        {
                            Some(avail.buffer.vertices.as_slice())
                        }
                        _ => None,
                    })
                })
                .is_some_and(|vertices| {
                    vector_pool
                        .as_ref()
                        .get_layers(coords)
                        .and_then(|layers| layers.iter().find(|e| e.style_layer.id == layer_id))
                        .is_some_and(|entry| vector_pool.update_vertices(queue, entry, vertices))
                });
        if updated_in_place {
            if bump_revision {
                vector_pool.bump_layer_paint_revision(coords, &layer_id);
            }
        } else {
            vector_pool.remove_layer(coords, &layer_id);
            if let Some(comp) = world
                .tiles
                .query_mut::<&mut VectorLayerBucketComponent>(coords)
            {
                comp.uploaded_stamp = None;
            }
            promoted_reupload = true;
        }
        if has_dem
            && style.layers.iter().any(|layer| {
                layer.id == layer_id
                    && crate::vector::structures::kind_in_style(layer, style).is_some()
            })
        {
            spatial_purges.entry(coords).or_default().push(layer_id);
        }
    }
    for (coords, layer_ids) in spatial_purges {
        crate::vector::structures::purge_cached_layers(world, coords, &layer_ids);
    }
    promoted_reupload
}
