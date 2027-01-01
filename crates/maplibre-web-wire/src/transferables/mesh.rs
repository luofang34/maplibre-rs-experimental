//! Compact little-endian worker wire codec for [`MeshLayerTessellated`](maplibre::mesh::MeshLayerTessellated).

#![deny(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

#[cfg(any(test, feature = "decode"))]
use bytemuck::Zeroable;
#[cfg(any(test, feature = "decode"))]
use js_sys::{ArrayBuffer, Uint8Array};
#[cfg(any(test, feature = "decode"))]
use maplibre::mesh::{MeshCluster, MeshFeatureSpan};
use maplibre::{
    benchmarking::tessellation::OverAlignedVertexBuffer,
    coords::WorldTileCoords,
    io::apc::MessageTag,
    mesh::{
        AvailableMeshLayerBucket, MeshHeightMode, MeshLayerPayload, MeshLayerTessellated,
        EMPTY_BOUNDS_3D,
    },
    render::shaders::{FillShaderFeatureMetadata, MeshVertex},
};

use super::{read_coords_at, read_u32_le, FlatBufferTransferable, WebMessageTag};

const MESH_HEADER_BYTES: usize = 68;
const MESH_FEATURE_SPAN_BYTES: usize = 52;
const MESH_CLUSTER_BYTES: usize = 32;
const STYLE_LEN_OFFSET: usize = 40;

#[cfg(any(test, feature = "decode"))]
struct MeshWireHeader {
    coords: WorldTileCoords,
    height_mode: MeshHeightMode,
    usable_indices: u32,
    vert_count: usize,
    idx_count: usize,
    color_count: usize,
    feature_count: usize,
    cluster_count: usize,
    source_layer_len: usize,
    style_id_len: usize,
    tile_bounds_3d: ([f32; 3], [f32; 3]),
}

#[cfg(any(test, feature = "decode"))]
fn read_f32_le(bytes: &[u8], offset: usize) -> Option<f32> {
    read_u32_le(bytes, offset).map(f32::from_bits)
}

#[cfg(any(test, feature = "decode"))]
fn read_bounds_3d(bytes: &[u8], offset: usize) -> Option<([f32; 3], [f32; 3])> {
    Some((
        [
            read_f32_le(bytes, offset)?,
            read_f32_le(bytes, offset + 4)?,
            read_f32_le(bytes, offset + 8)?,
        ],
        [
            read_f32_le(bytes, offset + 12)?,
            read_f32_le(bytes, offset + 16)?,
            read_f32_le(bytes, offset + 20)?,
        ],
    ))
}

fn write_bounds_3d(out: &mut Vec<u8>, bounds: ([f32; 3], [f32; 3])) {
    for val in [
        bounds.0[0],
        bounds.0[1],
        bounds.0[2],
        bounds.1[0],
        bounds.1[1],
        bounds.1[2],
    ] {
        out.extend_from_slice(&val.to_bits().to_le_bytes());
    }
}

#[cfg(any(test, feature = "decode"))]
fn parse_mesh_header(bytes: &[u8], total_len: usize) -> Option<MeshWireHeader> {
    if bytes.len() < MESH_HEADER_BYTES || total_len < MESH_HEADER_BYTES {
        return None;
    }
    let coords = read_coords_at(bytes, 0)?;
    let height_mode = MeshHeightMode::from_u8(*bytes.get(9)?)?;
    let usable_indices = read_u32_le(bytes, 12)?;
    let vert_count = read_u32_le(bytes, 16)? as usize;
    let idx_count = read_u32_le(bytes, 20)? as usize;
    let color_count = read_u32_le(bytes, 24)? as usize;
    let feature_count = read_u32_le(bytes, 28)? as usize;
    let cluster_count = read_u32_le(bytes, 32)? as usize;
    let source_layer_len = read_u32_le(bytes, 36)? as usize;
    let style_id_len = read_u32_le(bytes, STYLE_LEN_OFFSET)? as usize;
    let tile_bounds_3d = read_bounds_3d(bytes, 44)?;

    let expected = MESH_HEADER_BYTES
        .checked_add(vert_count.checked_mul(std::mem::size_of::<MeshVertex>())?)?
        .checked_add(idx_count.checked_mul(4)?)?
        .checked_add(color_count.checked_mul(std::mem::size_of::<FillShaderFeatureMetadata>())?)?
        .checked_add(feature_count.checked_mul(MESH_FEATURE_SPAN_BYTES)?)?
        .checked_add(cluster_count.checked_mul(MESH_CLUSTER_BYTES)?)?
        .checked_add(source_layer_len)?
        .checked_add(style_id_len)?;
    if expected != total_len {
        return None;
    }
    Some(MeshWireHeader {
        coords,
        height_mode,
        usable_indices,
        vert_count,
        idx_count,
        color_count,
        feature_count,
        cluster_count,
        source_layer_len,
        style_id_len,
        tile_bounds_3d,
    })
}

#[cfg(any(test, feature = "decode"))]
fn decode_feature_spans(bytes: &[u8], count: usize) -> Option<Vec<MeshFeatureSpan>> {
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let b = idx.checked_mul(MESH_FEATURE_SPAN_BYTES)?;
        out.push(MeshFeatureSpan {
            bbox_center: [read_f32_le(bytes, b)?, read_f32_le(bytes, b + 4)?],
            bounds_3d: read_bounds_3d(bytes, b + 8)?,
            ground_offset_m: read_f32_le(bytes, b + 32)?,
            vertex_range: read_u32_le(bytes, b + 36)?..read_u32_le(bytes, b + 40)?,
            index_range: read_u32_le(bytes, b + 44)?..read_u32_le(bytes, b + 48)?,
        });
    }
    Some(out)
}

#[cfg(any(test, feature = "decode"))]
fn decode_clusters(bytes: &[u8], count: usize) -> Option<Vec<MeshCluster>> {
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let b = idx.checked_mul(MESH_CLUSTER_BYTES)?;
        out.push(MeshCluster {
            bounds_3d: read_bounds_3d(bytes, b)?,
            index_range: read_u32_le(bytes, b + 24)?..read_u32_le(bytes, b + 28)?,
        });
    }
    Some(out)
}

#[cfg(any(test, feature = "decode"))]
fn copy_bytes_slice(bytes: &[u8], cursor: &mut usize, dst: &mut [u8]) -> Option<()> {
    let end = cursor.checked_add(dst.len())?;
    dst.copy_from_slice(bytes.get(*cursor..end)?);
    *cursor = end;
    Some(())
}

#[cfg(any(test, feature = "decode"))]
pub(super) fn decode_mesh_bucket_from_bytes(bytes: &[u8]) -> Option<AvailableMeshLayerBucket> {
    let hdr = parse_mesh_header(bytes, bytes.len())?;
    let mut cursor = MESH_HEADER_BYTES;
    let mut vertices = vec![MeshVertex::zeroed(); hdr.vert_count];
    copy_bytes_slice(bytes, &mut cursor, bytemuck::cast_slice_mut(&mut vertices))?;
    let mut indices = vec![0_u32; hdr.idx_count];
    copy_bytes_slice(bytes, &mut cursor, bytemuck::cast_slice_mut(&mut indices))?;
    let mut vertex_colors = vec![FillShaderFeatureMetadata::zeroed(); hdr.color_count];
    copy_bytes_slice(
        bytes,
        &mut cursor,
        bytemuck::cast_slice_mut(&mut vertex_colors),
    )?;
    let feat_end = cursor.checked_add(hdr.feature_count.checked_mul(MESH_FEATURE_SPAN_BYTES)?)?;
    let features = decode_feature_spans(bytes.get(cursor..feat_end)?, hdr.feature_count)?;
    cursor = feat_end;
    let cluster_end = cursor.checked_add(hdr.cluster_count.checked_mul(MESH_CLUSTER_BYTES)?)?;
    let clusters = decode_clusters(bytes.get(cursor..cluster_end)?, hdr.cluster_count)?;
    cursor = cluster_end;
    let src_end = cursor.checked_add(hdr.source_layer_len)?;
    let source_layer = String::from_utf8(bytes.get(cursor..src_end)?.to_vec()).unwrap_or_default();
    cursor = src_end;
    let style_end = cursor.checked_add(hdr.style_id_len)?;
    let style_layer_id =
        String::from_utf8(bytes.get(cursor..style_end)?.to_vec()).unwrap_or_default();
    Some(AvailableMeshLayerBucket {
        coords: hdr.coords,
        source_layer,
        style_layer_id,
        height_mode: hdr.height_mode,
        buffer: OverAlignedVertexBuffer::from_vecs(vertices, indices, hdr.usable_indices),
        vertex_colors,
        features,
        clusters,
        tile_bounds_3d: hdr.tile_bounds_3d,
        cpu_released: false,
    })
}

#[cfg(any(test, feature = "decode"))]
fn copy_js_slice(buffer: &ArrayBuffer, cur: &mut u32, dst: &mut [u8]) {
    if !dst.is_empty() {
        let len = dst.len() as u32;
        Uint8Array::new_with_byte_offset_and_length(buffer, *cur, len).copy_to(dst);
        *cur = cur.saturating_add(len);
    }
}

#[cfg(any(test, feature = "decode"))]
pub(super) fn decode_mesh_layer_from_js(
    buffer: &ArrayBuffer,
    base_offset: u32,
    byte_len: u32,
) -> Option<AvailableMeshLayerBucket> {
    let end = base_offset.checked_add(byte_len)?;
    if end > buffer.byte_length() || (byte_len as usize) < MESH_HEADER_BYTES {
        return None;
    }
    let mut hdr_bytes = [0_u8; MESH_HEADER_BYTES];
    Uint8Array::new_with_byte_offset_and_length(buffer, base_offset, MESH_HEADER_BYTES as u32)
        .copy_to(&mut hdr_bytes);
    let hdr = parse_mesh_header(&hdr_bytes, byte_len as usize)?;
    let mut cur = base_offset.saturating_add(MESH_HEADER_BYTES as u32);
    let mut vertices = vec![MeshVertex::zeroed(); hdr.vert_count];
    copy_js_slice(buffer, &mut cur, bytemuck::cast_slice_mut(&mut vertices));
    let mut indices = vec![0_u32; hdr.idx_count];
    copy_js_slice(buffer, &mut cur, bytemuck::cast_slice_mut(&mut indices));
    let mut vertex_colors = vec![FillShaderFeatureMetadata::zeroed(); hdr.color_count];
    copy_js_slice(
        buffer,
        &mut cur,
        bytemuck::cast_slice_mut(&mut vertex_colors),
    );
    let mut feat_buf = vec![0_u8; hdr.feature_count.checked_mul(MESH_FEATURE_SPAN_BYTES)?];
    copy_js_slice(buffer, &mut cur, &mut feat_buf);
    let features = decode_feature_spans(&feat_buf, hdr.feature_count)?;
    let mut cluster_buf = vec![0_u8; hdr.cluster_count.checked_mul(MESH_CLUSTER_BYTES)?];
    copy_js_slice(buffer, &mut cur, &mut cluster_buf);
    let clusters = decode_clusters(&cluster_buf, hdr.cluster_count)?;
    let mut src_buf = vec![0_u8; hdr.source_layer_len];
    copy_js_slice(buffer, &mut cur, &mut src_buf);
    let source_layer = String::from_utf8(src_buf).unwrap_or_default();
    let mut style_buf = vec![0_u8; hdr.style_id_len];
    copy_js_slice(buffer, &mut cur, &mut style_buf);
    let style_layer_id = String::from_utf8(style_buf).unwrap_or_default();
    Some(AvailableMeshLayerBucket {
        coords: hdr.coords,
        source_layer,
        style_layer_id,
        height_mode: hdr.height_mode,
        buffer: OverAlignedVertexBuffer::from_vecs(vertices, indices, hdr.usable_indices),
        vertex_colors,
        features,
        clusters,
        tile_bounds_3d: hdr.tile_bounds_3d,
        cpu_released: false,
    })
}

impl MeshLayerTessellated for FlatBufferTransferable {
    fn message_tag() -> &'static dyn MessageTag {
        &WebMessageTag::MeshLayerTessellated
    }

    fn build_from(payload: MeshLayerPayload) -> Self {
        let parts = payload.buffer.into_raw_parts();
        let src_bytes = payload.source_layer.as_bytes();
        let style_bytes = payload.style_layer_id.as_bytes();
        let total = MESH_HEADER_BYTES
            + parts.vertices.len() * std::mem::size_of::<MeshVertex>()
            + parts.indices.len() * 4
            + payload.vertex_colors.len() * std::mem::size_of::<FillShaderFeatureMetadata>()
            + payload.features.len() * MESH_FEATURE_SPAN_BYTES
            + payload.clusters.len() * MESH_CLUSTER_BYTES
            + src_bytes.len()
            + style_bytes.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&payload.coords.x.to_le_bytes());
        out.extend_from_slice(&payload.coords.y.to_le_bytes());
        out.push(u8::from(payload.coords.z));
        out.push(payload.height_mode.to_u8());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&parts.usable_indices.to_le_bytes());
        out.extend_from_slice(&(parts.vertices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(parts.indices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(payload.vertex_colors.len() as u32).to_le_bytes());
        out.extend_from_slice(&(payload.features.len() as u32).to_le_bytes());
        out.extend_from_slice(&(payload.clusters.len() as u32).to_le_bytes());
        out.extend_from_slice(&(src_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(style_bytes.len() as u32).to_le_bytes());
        write_bounds_3d(&mut out, payload.tile_bounds_3d);

        out.extend_from_slice(bytemuck::cast_slice(&parts.vertices));
        out.extend_from_slice(bytemuck::cast_slice(&parts.indices));
        out.extend_from_slice(bytemuck::cast_slice(&payload.vertex_colors));
        for span in &payload.features {
            out.extend_from_slice(&span.bbox_center[0].to_bits().to_le_bytes());
            out.extend_from_slice(&span.bbox_center[1].to_bits().to_le_bytes());
            write_bounds_3d(&mut out, span.bounds_3d);
            out.extend_from_slice(&span.ground_offset_m.to_bits().to_le_bytes());
            out.extend_from_slice(&span.vertex_range.start.to_le_bytes());
            out.extend_from_slice(&span.vertex_range.end.to_le_bytes());
            out.extend_from_slice(&span.index_range.start.to_le_bytes());
            out.extend_from_slice(&span.index_range.end.to_le_bytes());
        }
        for cluster in &payload.clusters {
            write_bounds_3d(&mut out, cluster.bounds_3d);
            out.extend_from_slice(&cluster.index_range.start.to_le_bytes());
            out.extend_from_slice(&cluster.index_range.end.to_le_bytes());
        }
        out.extend_from_slice(src_bytes);
        out.extend_from_slice(style_bytes);
        FlatBufferTransferable::from_vec(WebMessageTag::MeshLayerTessellated, out, 0)
    }

    fn coords(&self) -> WorldTileCoords {
        if let Some(mesh) = &self.unpacked_mesh {
            return mesh.coords;
        }
        self.data()
            .get(..MESH_HEADER_BYTES)
            .and_then(|bytes| read_coords_at(bytes, 0))
            .unwrap_or_default()
    }

    fn is_empty(&self) -> bool {
        if let Some(mesh) = &self.unpacked_mesh {
            return mesh.buffer.usable_indices == 0;
        }
        self.data()
            .get(..MESH_HEADER_BYTES)
            .and_then(|bytes| read_u32_le(bytes, 12))
            .is_none_or(|usable| usable == 0)
    }

    fn style_layer_id(&self) -> &str {
        if let Some(mesh) = &self.unpacked_mesh {
            return &mesh.style_layer_id;
        }
        let bytes = self.data();
        let Some(style_len) = bytes
            .get(..MESH_HEADER_BYTES)
            .and_then(|hdr| read_u32_le(hdr, STYLE_LEN_OFFSET))
            .map(|len| len as usize)
        else {
            return "";
        };
        let Some(start) = bytes.len().checked_sub(style_len) else {
            return "";
        };
        bytes
            .get(start..)
            .and_then(|s| std::str::from_utf8(s).ok())
            .unwrap_or("")
    }

    fn to_bucket(mut self) -> AvailableMeshLayerBucket {
        if let Some(mesh) = self.unpacked_mesh.take() {
            return *mesh;
        }
        let coords = MeshLayerTessellated::coords(&self);
        #[cfg(any(test, feature = "decode"))]
        if let Some(bucket) = decode_mesh_bucket_from_bytes(self.data()) {
            return bucket;
        }
        AvailableMeshLayerBucket {
            coords,
            source_layer: String::new(),
            style_layer_id: String::new(),
            height_mode: MeshHeightMode::Absolute,
            buffer: OverAlignedVertexBuffer::empty(),
            vertex_colors: Vec::new(),
            features: Vec::new(),
            clusters: Vec::new(),
            tile_bounds_3d: EMPTY_BOUNDS_3D,
            cpu_released: false,
        }
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use maplibre::coords::ZoomLevel;
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::*;

    #[wasm_bindgen_test]
    fn mesh_wire_roundtrip_preserves_vertices_colors_and_feature_spans() {
        let coords = WorldTileCoords {
            x: 123,
            y: 456,
            z: ZoomLevel::new(14),
        };
        let v0 = MeshVertex::new([100.5, 200.25], -2.5, [0.0, 0.0, 1.0]);
        let v1 = MeshVertex::new([300.5, 200.25], 12.0, [0.0, 1.0, 0.0]);
        let v2 = MeshVertex::new([200.0, 400.0], 25.0, [1.0, 0.0, 0.0]);
        let colors = vec![
            FillShaderFeatureMetadata::from_rgba([1.0, 0.0, 0.0, 1.0]),
            FillShaderFeatureMetadata::from_rgba([0.0, 1.0, 0.0, 1.0]),
            FillShaderFeatureMetadata::from_rgba([0.0, 0.0, 1.0, 1.0]),
        ];
        let bounds = ([100.5, 200.25, -2.5], [300.5, 400.0, 25.0]);
        let spans = vec![MeshFeatureSpan {
            bbox_center: [200.5, 300.125],
            bounds_3d: bounds,
            ground_offset_m: 12.5,
            vertex_range: 0..3,
            index_range: 0..3,
        }];
        let clusters = vec![MeshCluster {
            bounds_3d: bounds,
            index_range: 0..3,
        }];
        let wire = <FlatBufferTransferable as MeshLayerTessellated>::build_from(MeshLayerPayload {
            coords,
            source_layer: "landmarks".to_owned(),
            style_layer_id: "landmarks-3d".to_owned(),
            height_mode: MeshHeightMode::Ground,
            buffer: OverAlignedVertexBuffer::from_vecs(vec![v0, v1, v2], vec![0, 1, 2], 3),
            vertex_colors: colors.clone(),
            features: spans.clone(),
            clusters: clusters.clone(),
            tile_bounds_3d: bounds,
        });
        assert_eq!(MeshLayerTessellated::coords(&wire), coords);
        assert!(!MeshLayerTessellated::is_empty(&wire));
        assert_eq!(MeshLayerTessellated::style_layer_id(&wire), "landmarks-3d");

        let bucket = MeshLayerTessellated::to_bucket(wire);
        assert_eq!(bucket.coords, coords);
        assert_eq!(bucket.source_layer, "landmarks");
        assert_eq!(bucket.style_layer_id, "landmarks-3d");
        assert_eq!(bucket.height_mode, MeshHeightMode::Ground);
        assert_eq!(bucket.buffer.vertices, vec![v0, v1, v2]);
        assert_eq!(bucket.buffer.indices, vec![0, 1, 2]);
        assert_eq!(bucket.buffer.usable_indices, 3);
        assert_eq!(bucket.vertex_colors, colors);
        assert_eq!(bucket.features, spans);
        assert_eq!(bucket.clusters, clusters);
        assert_eq!(bucket.tile_bounds_3d, bounds);
    }

    #[wasm_bindgen_test]
    fn mesh_wire_roundtrip_handles_empty_payload_and_reports_is_empty() {
        let coords = WorldTileCoords {
            x: 16384,
            y: 16384,
            z: ZoomLevel::new(15),
        };
        let wire = <FlatBufferTransferable as MeshLayerTessellated>::build_from(
            MeshLayerPayload::empty(coords, "landmarks", "landmarks-3d"),
        );
        assert_eq!(MeshLayerTessellated::coords(&wire), coords);
        assert_eq!(MeshLayerTessellated::style_layer_id(&wire), "landmarks-3d");
        assert!(MeshLayerTessellated::is_empty(&wire));

        let bucket = MeshLayerTessellated::to_bucket(wire);
        assert_eq!(bucket.coords, coords);
        assert_eq!(bucket.source_layer, "landmarks");
        assert_eq!(bucket.style_layer_id, "landmarks-3d");
        assert!(!bucket.buffer.has_drawable_geometry());
        assert_eq!(bucket.buffer.usable_indices, 0);
        assert!(bucket.buffer.vertices.is_empty());
        assert!(bucket.buffer.indices.is_empty());
        assert!(bucket.vertex_colors.is_empty());
        assert!(bucket.features.is_empty());
        assert!(bucket.clusters.is_empty());
        assert_eq!(bucket.tile_bounds_3d, EMPTY_BOUNDS_3D);
    }
}
