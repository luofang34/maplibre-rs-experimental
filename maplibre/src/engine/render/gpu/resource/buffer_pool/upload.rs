use super::{prepacked::element_index, *};
use crate::render::resource::vertex_buffer::gpu_vertex::CompactVertexFormat;

pub(super) fn extrusion_allows_compact(style_layer: &StyleLayer) -> bool {
    style_layer.type_ == "fill-extrusion"
        && !matches!(
            style_layer.paint.as_ref(),
            Some(crate::style::layer::LayerPaint::FillExtrusion(ext))
                if ext.fill_extrusion_pattern.is_some() || ext.uses_elevation_color()
        )
}

pub(super) fn circle_allows_compact(style_layer: &StyleLayer, is_dynamic_radius: bool) -> bool {
    style_layer.type_ == "circle"
        && match style_layer.paint.as_ref() {
            None => true,
            Some(crate::style::layer::LayerPaint::Circle(p)) if is_dynamic_radius => {
                p.uses_uniform_circle_non_radius_geometry()
            }
            Some(crate::style::layer::LayerPaint::Circle(p)) => p.uses_uniform_circle_geometry(),
            Some(_) => false,
        }
}

/// Layer geometry and per-feature metadata payload for pool allocation or replacement.
pub struct LayerGeometryUpload<'a, TM, FM, V: Pod, I: Pod> {
    /// Style layer definition associated with this geometry.
    pub style_layer: std::sync::Arc<StyleLayer>,
    /// Tile-space geometry buffer to upload.
    pub geometry: &'a OverAlignedVertexBuffer<V, I>,
    /// Uniform per-layer shader metadata.
    pub layer_metadata: TM,
    /// Per-feature metadata records matching the geometry.
    pub feature_metadata: &'a [FM],
}

struct PreparedGeometryPlan<'a> {
    strides: ElementStrides,
    vertices: u64,
    compact_format: CompactVertexFormat,
    prepacked_verts: Option<(
        &'a [crate::render::resource::vertex_buffer::gpu_vertex::GpuShaderVertex],
        CompactVertexFormat,
    )>,
    dual_fm: bool,
    req: SlabRequest,
    u16_chunk_ranges: Option<u16_chunks::U16Chunks>,
    layer_meta_key: Option<(crate::style::StyleLayerId, u8)>,
}

impl<Q: Queue<B>, B, V: PoolVertex, I: Pod, TM: Pod, FM: Pod> BufferPool<Q, B, V, I, TM, FM> {
    /// Uploads a layer atomically, growing slabs or evicting older allocations when required.
    pub fn allocate_layer_geometry(
        &mut self,
        queue: &Q,
        coords: WorldTileCoords,
        style_layer: impl Into<std::sync::Arc<StyleLayer>>,
        geometry: &OverAlignedVertexBuffer<V, I>,
        layer_metadata: TM,
        feature_metadata: &[FM],
    ) -> Result<(), AllocationError> {
        self.allocate_layer_geometry_unless(
            queue,
            coords,
            LayerGeometryUpload {
                style_layer: style_layer.into(),
                geometry,
                layer_metadata,
                feature_metadata,
            },
            |_| false,
        )
    }

    /// Uploads a layer atomically, refusing to evict allocations of tiles matching `protect`.
    pub fn allocate_layer_geometry_unless(
        &mut self,
        queue: &Q,
        coords: WorldTileCoords,
        upload: LayerGeometryUpload<'_, TM, FM, V, I>,
        mut protect: impl FnMut(WorldTileCoords) -> bool,
    ) -> Result<(), AllocationError> {
        if coords.build_quad_key().is_none() {
            return Err(AllocationError::Coordinates { coords });
        }
        let plan = self.prepare_geometry_plan(
            coords,
            &upload.style_layer,
            upload.geometry,
            upload.feature_metadata.len() as u64,
        )?;
        let alloc = self.reserve_allocation(
            Some(queue),
            plan.req,
            plan.strides,
            plan.layer_meta_key,
            None,
            &mut protect,
        )?;
        let (entry, allocation_id) = self.build_allocated_entry(coords, &upload, &plan, alloc)?;
        self.write_allocated_layer(queue, &entry, &upload, &plan);
        self.index.push_back(entry);
        self.revision = allocation_id;
        Ok(())
    }

    fn prepare_geometry_plan<'a>(
        &self,
        coords: WorldTileCoords,
        style_layer: &StyleLayer,
        geometry: &'a OverAlignedVertexBuffer<V, I>,
        records: u64,
    ) -> Result<PreparedGeometryPlan<'a>, AllocationError> {
        let prepacked_info = Self::prepacked_info(geometry);
        let prepacked_verts = prepacked_info.map(|(v, _, cmp)| (v, cmp));
        let prepacked_compact =
            prepacked_info.map_or(CompactVertexFormat::Standard, |(_, _, fmt)| fmt);
        let strides = ElementStrides::of::<V::Gpu, I, TM, FM>();
        let vertices = prepacked_info.map_or(geometry.vertices.len(), |(_, len, _)| len) as u64;
        let dual_fm = self.decoupled_feature_metadata && vertices > 0 && records == 2 * vertices;
        if records > vertices && !dual_fm {
            return Err(AllocationError::FeatureMetadata { vertices, records });
        }
        let is_dynamic_circle = dual_fm
            && matches!(
                style_layer.paint.as_ref(),
                Some(crate::style::layer::LayerPaint::Circle(paint))
                    if paint.stroke_color_per_feature().is_none()
            );
        let compact_format = if self.decoupled_feature_metadata && strides.vertex == 16 {
            if extrusion_allows_compact(style_layer)
                && (prepacked_compact.is_extrusion()
                    || (prepacked_verts.is_none()
                        && V::can_encode_compact_extrusion(&style_layer.type_, &geometry.vertices)))
            {
                CompactVertexFormat::Extrusion
            } else if circle_allows_compact(style_layer, is_dynamic_circle)
                && prepacked_verts.is_none()
                && V::can_encode_compact_circle(&style_layer.type_, &geometry.vertices)
            {
                CompactVertexFormat::Circle
            } else {
                CompactVertexFormat::Standard
            }
        } else {
            CompactVertexFormat::Standard
        };
        let slab_vertex_words = compact_format.word_count(vertices as usize) as u64;
        let fm_kind = if strides.feature_metadata == 0
            || (self.decoupled_feature_metadata && records == 0)
        {
            FmStorageKind::None
        } else if compact_format.is_compact() {
            FmStorageKind::Standalone
        } else if !self.decoupled_feature_metadata || (!dual_fm && self.page_factory.is_some()) {
            FmStorageKind::Paired
        } else {
            FmStorageKind::Standalone
        };
        let allow_chunks = u16_chunks::layer_allows_u16_chunks(style_layer);
        let (index_u16, index_bytes, u16_chunk_ranges) =
            self.plan_geometry_index_upload(geometry, vertices, strides, allow_chunks);
        let req = SlabRequest {
            vertex_bytes: slab_vertex_words * strides.vertex,
            vertex_elem_align: V::vertex_element_alignment(&style_layer.type_),
            index_bytes,
            index_u16,
            layer_bytes: strides.layer_metadata,
            feature_bytes: records * strides.feature_metadata,
            fm_kind,
        };
        self.validate_request(req, strides)?;
        let layer_meta_key = self.layer_meta_share_key(style_layer.layer_id(), coords);
        Ok(PreparedGeometryPlan {
            strides,
            vertices,
            compact_format,
            prepacked_verts,
            dual_fm,
            req,
            u16_chunk_ranges,
            layer_meta_key,
        })
    }

    fn build_allocated_entry(
        &mut self,
        coords: WorldTileCoords,
        upload: &LayerGeometryUpload<'_, TM, FM, V, I>,
        plan: &PreparedGeometryPlan<'_>,
        alloc: SlabAllocation,
    ) -> Result<(IndexEntry, u64), AllocationError> {
        let idx_stride = plan.strides.active_index_stride(alloc.index_u16);
        let first_vert_stride = if plan.compact_format.is_compact() {
            plan.compact_format.stride_bytes() as u64
        } else {
            plan.strides.vertex
        };
        let first_vertex = alloc
            .vertices
            .start
            .checked_div(first_vert_stride)
            .unwrap_or(0);
        let first_index = alloc.indices.start.checked_div(idx_stride).unwrap_or(0);
        let (first_vertex, first_index) =
            match (element_index(first_vertex), element_index(first_index)) {
                (Ok(fv), Ok(fi)) => (fv, fi),
                (Err(err), _) | (_, Err(err)) => {
                    self.abort_allocation(alloc, true, plan.layer_meta_key);
                    return Err(err);
                }
            };
        let allocation_id = self.revision.wrapping_add(1);
        let dynamic_circle_metadata = plan.dual_fm
            && matches!(
                upload.style_layer.paint.as_ref(),
                Some(crate::style::layer::LayerPaint::Circle(paint))
                    if paint.stroke_color_per_feature().is_none()
            );
        let shared_vertex_family = match plan.compact_format {
            CompactVertexFormat::Extrusion => 4,
            CompactVertexFormat::Circle => 7,
            _ => V::encoding_family(&upload.style_layer.type_),
        };
        let entry = IndexEntry {
            allocation_id,
            paint_revision: 0,
            vertex_page: alloc.vertex_page,
            index_page: alloc.index_page,
            layer_page: alloc.layer_page,
            feature_page: alloc.feature_page,
            index_u16: alloc.index_u16,
            fm_kind: alloc.fm_kind,
            shared_vertex_family,
            coords,
            style_layer_id: upload.style_layer.layer_id(),
            style_layer: std::sync::Arc::clone(&upload.style_layer),
            usable_indices: upload.geometry.usable_indices,
            first_vertex,
            first_index,
            buffer_vertices: alloc.vertices,
            buffer_indices: alloc.indices,
            buffer_layer_metadata: alloc.layer_metadata,
            buffer_feature_metadata: alloc.feature_metadata,
            uniform_feature_metadata: false,
            dual_feature_metadata: plan.dual_fm,
            dynamic_circle_metadata,
            shared_geometry_key: None,
            evaluated_zoom: None,
            u16_chunks: plan.u16_chunk_ranges.clone(),
            compact_format: plan.compact_format,
            opaque_color: false,
            spatial_line_heights: 0,
        };
        Ok((entry, allocation_id))
    }

    fn write_allocated_layer(
        &mut self,
        queue: &Q,
        entry: &IndexEntry,
        upload: &LayerGeometryUpload<'_, TM, FM, V, I>,
        plan: &PreparedGeometryPlan<'_>,
    ) {
        if plan.req.vertex_bytes > 0 {
            self.write_geometry_vertices(
                queue,
                entry,
                plan.prepacked_verts,
                plan.vertices as usize,
                &upload.geometry.vertices,
            );
        }
        self.write_geometry_indices(queue, entry, upload.geometry, plan.req.index_bytes);
        if plan.req.layer_bytes > 0 && entry.layer_page != NO_SLAB {
            if let Some(buf) = self.metadata_for(entry) {
                queue.write_buffer(
                    buf,
                    entry.buffer_layer_metadata.start,
                    bytemuck::bytes_of(&upload.layer_metadata),
                );
            }
        }
        if plan.req.feature_bytes > 0 {
            if entry.fm_kind == FmStorageKind::Paired {
                if let Some(v_slab) = self
                    .vertex_slabs
                    .get_mut(usize::from(entry.vertex_page))
                    .and_then(Option::as_mut)
                {
                    v_slab.paired_fm_dirty_end = v_slab
                        .paired_fm_dirty_end
                        .max(entry.buffer_feature_metadata.end);
                }
            }
            if let Some(buf) = self.feature_metadata_for(entry) {
                queue.write_buffer(
                    buf,
                    entry.buffer_feature_metadata.start,
                    bytemuck::cast_slice(upload.feature_metadata),
                );
            }
        }
    }

    /// Replaces only this style layer once the new geometry has been validated and uploaded.
    pub fn replace_layer_geometry(
        &mut self,
        queue: &Q,
        coords: WorldTileCoords,
        style_layer: impl Into<std::sync::Arc<StyleLayer>>,
        geometry: &OverAlignedVertexBuffer<V, I>,
        layer_metadata: TM,
        feature_metadata: &[FM],
    ) -> Result<(), AllocationError> {
        self.replace_layer_geometry_unless(
            queue,
            coords,
            LayerGeometryUpload {
                style_layer: style_layer.into(),
                geometry,
                layer_metadata,
                feature_metadata,
            },
            |_| false,
        )
    }

    /// Replaces only this style layer while refusing to evict tiles matching `protect`.
    pub fn replace_layer_geometry_unless(
        &mut self,
        queue: &Q,
        coords: WorldTileCoords,
        upload: LayerGeometryUpload<'_, TM, FM, V, I>,
        protect: impl FnMut(WorldTileCoords) -> bool,
    ) -> Result<(), AllocationError> {
        let style_layer_id = upload.style_layer.layer_id();
        self.allocate_layer_geometry_unless(queue, coords, upload, protect)?;
        let removed = self
            .index
            .remove_layer(coords, style_layer_id, Some(self.revision));
        for entry in &removed {
            self.free_entry_ranges(entry);
        }
        if !removed.is_empty() {
            let keep_spare = usize::from(!cfg!(target_arch = "wasm32"));
            self.reclaim_empty_pages_with_queue(keep_spare, Some(queue));
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::{
        coords::ZoomLevel,
        render::shaders::{FillShaderFeatureMetadata, ShaderLayerMetadata, ShaderVertex},
    };

    struct NoopQueue;

    impl Queue<()> for NoopQueue {
        fn write_buffer(&self, _buffer: &(), _offset: wgpu::BufferAddress, _data: &[u8]) {}
    }

    #[test]
    fn per_feature_fill_extrusion_uses_12b_compact_layout_saving_40_pct_vram() {
        let mut pool: BufferPool<
            NoopQueue,
            (),
            ShaderVertex,
            u32,
            ShaderLayerMetadata,
            FillShaderFeatureMetadata,
        > = BufferPool::new(
            BackingBufferDescriptor::new((), 64 * 1024),
            BackingBufferDescriptor::new((), 64 * 1024),
            BackingBufferDescriptor::new((), 4 * 1024),
            BackingBufferDescriptor::new((), 32 * 1024),
        )
        .with_decoupled_feature_metadata();

        let style_layer: StyleLayer = serde_json::from_value(serde_json::json!({
            "id": "buildings-3d",
            "type": "fill-extrusion",
            "source": "city",
            "source-layer": "building",
            "paint": {
                "fill-extrusion-color": ["get", "color"],
                "fill-extrusion-height": ["get", "height"]
            }
        }))
        .expect("valid fill-extrusion layer");

        let count = 64_usize;
        let vertices: Vec<ShaderVertex> = (0..count)
            .map(|i| ShaderVertex {
                position: [100.0 + i as f32, 200.0],
                normal: [1.0, 0.0],
                distance: 10.0,
                edge_distance: 0.0,
                elevation: 45.0,
                corner_code: 32_768.0,
            })
            .collect();
        let indices: Vec<u32> = (0..count as u32).collect();
        let geom = OverAlignedVertexBuffer::from_vecs(vertices, indices, count as u32);
        let fms = vec![FillShaderFeatureMetadata::default(); count];
        let coords = WorldTileCoords::from((10, 20, ZoomLevel::new(15)));

        pool.allocate_layer_geometry(
            &NoopQueue,
            coords,
            style_layer,
            &geom,
            ShaderLayerMetadata::new(0.0, 0.0, [0.0, 0.0]),
            &fms,
        )
        .expect("upload succeeds");

        let entries = pool.as_ref().get_layers(coords).expect("layer present");
        let entry = entries.front().expect("one entry");
        assert_eq!(entry.compact_format, CompactVertexFormat::Extrusion);
        assert_eq!(entry.fm_kind, FmStorageKind::Standalone);
        let vertex_bytes = entry.buffer_vertices.end - entry.buffer_vertices.start;
        let fm_bytes = entry.buffer_feature_metadata.end - entry.buffer_feature_metadata.start;
        assert_eq!(vertex_bytes, (count * 8) as u64);
        assert_eq!(fm_bytes, (count * 4) as u64);
        // 12B/vertex (8B compact vertex + 4B feature metadata) vs 20B/vertex standard (-40%).
        assert_eq!(vertex_bytes + fm_bytes, (count * 12) as u64);
    }
}
