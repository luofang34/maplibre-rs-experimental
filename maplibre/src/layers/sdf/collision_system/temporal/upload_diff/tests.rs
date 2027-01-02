use std::cell::RefCell;

use super::*;
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    render::{
        resource::{BackingBufferDescriptor, BufferPool, OverAlignedVertexBuffer},
        shaders::{GpuSymbolQuad, ShaderLayerMetadata},
    },
    style::layer::StyleLayer,
};

#[derive(Default)]
struct RecordingQueue {
    writes: RefCell<Vec<(u64, usize)>>,
}

impl Queue<u32> for RecordingQueue {
    fn write_buffer(&self, _buffer: &u32, offset: wgpu::BufferAddress, data: &[u8]) {
        self.writes.borrow_mut().push((offset, data.len()));
    }
}

type TestPool = BufferPool<
    RecordingQueue,
    u32,
    GpuSymbolQuad,
    u32,
    ShaderLayerMetadata,
    SDFShaderFeatureMetadata,
>;

fn test_pool_with_bucket(quad_count: usize) -> (TestPool, RecordingQueue, WorldTileCoords) {
    let mut pool = BufferPool::new(
        BackingBufferDescriptor::new(1_u32, 64 * 1024),
        BackingBufferDescriptor::new(2_u32, 64 * 1024),
        BackingBufferDescriptor::new(3_u32, 4 * 1024),
        BackingBufferDescriptor::new(4_u32, 64 * 1024),
    );
    let queue = RecordingQueue::default();
    let coords = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::from(10),
    };
    allocate_bucket(&mut pool, &queue, coords, quad_count);
    (pool, queue, coords)
}

fn allocate_bucket(
    pool: &mut TestPool,
    queue: &RecordingQueue,
    coords: WorldTileCoords,
    quad_count: usize,
) {
    let buffer = OverAlignedVertexBuffer::from_vecs(
        vec![GpuSymbolQuad::default(); quad_count],
        Vec::new(),
        quad_count as u32,
    );
    let style_layer = StyleLayer {
        id: "labels".into(),
        type_: "symbol".into(),
        ..Default::default()
    };
    pool.replace_layer_geometry_uniform_unless(
        queue,
        coords,
        crate::render::resource::UniformLayerUpload {
            style_layer: style_layer.into(),
            geometry: &buffer,
            layer_metadata: ShaderLayerMetadata::new(0.0, 0.0, [0.0; 2]),
            uniform_feature: SDFShaderFeatureMetadata::default(),
            records: quad_count,
        },
        |_| false,
    )
    .expect("allocate test symbol bucket");
    queue.writes.borrow_mut().clear();
}

#[test]
fn initial_sparse_placement_uploads_only_placed_quad_subrange() {
    let (pool, queue, coords) = test_pool_with_bucket(50);
    let layers = pool.index().get_layers(coords).expect("layers");
    let entry = layers.front().expect("entry");
    let stride = size_of::<SDFShaderFeatureMetadata>();

    // Only 1 quad (quad 25) is placed out of 50 quads.
    let mut next = vec![SDFShaderFeatureMetadata::default(); 50];
    if let Some(q) = next.get_mut(25) {
        q.set_target_opacity(1.0);
    }
    let mut records = BufferRecords::default();
    diff_and_upload_bucket(&pool, &queue, entry, &mut records, next.clone());
    assert_eq!(*queue.writes.borrow(), vec![((25 * stride) as u64, stride)]);

    // Identical follow-up epoch issues 0 writes.
    queue.writes.borrow_mut().clear();
    diff_and_upload_bucket(&pool, &queue, entry, &mut records, next);
    assert!(queue.writes.borrow().is_empty());

    // Hiding that single quad zeroes only that 1 record.
    diff_and_upload_bucket(&pool, &queue, entry, &mut records, Vec::new());
    assert_eq!(*queue.writes.borrow(), vec![((25 * stride) as u64, stride)]);
    assert!(records.is_empty());
}

#[test]
fn nearby_dirty_quads_coalesce_while_distant_quads_split() {
    let (pool, queue, coords) = test_pool_with_bucket(50);
    let layers = pool.index().get_layers(coords).expect("layers");
    let entry = layers.front().expect("entry");
    let stride = size_of::<SDFShaderFeatureMetadata>();

    let mut next = vec![SDFShaderFeatureMetadata::default(); 50];
    // Quads 2 and 5 are separated by 2 clean quads (<= 8) -> coalesced (quads 2..6 = 4 quads).
    // Quad 30 is 24 clean quads away (> 8) -> separate sub-range (quad 30..31 = 1 quad).
    for idx in [2, 5, 30] {
        if let Some(q) = next.get_mut(idx) {
            q.set_target_opacity(1.0);
        }
    }
    diff_and_upload_bucket(&pool, &queue, entry, &mut BufferRecords::default(), next);
    assert_eq!(
        *queue.writes.borrow(),
        vec![
            ((2 * stride) as u64, 4 * stride),
            ((30 * stride) as u64, stride),
        ]
    );
}

#[test]
fn returning_bucket_is_diffed_against_its_records_and_a_reused_range_against_zeros() {
    let (mut pool, queue, coords) = test_pool_with_bucket(50);
    let stride = size_of::<SDFShaderFeatureMetadata>();
    let mut shown = vec![SDFShaderFeatureMetadata::default(); 50];
    for idx in [2, 5, 30] {
        shown[idx].set_target_opacity(1.0);
    }
    let mut records = BufferRecords::default();
    let first = pool.index().get_layers(coords).expect("layers")[0].clone();
    diff_and_upload_bucket(&pool, &queue, &first, &mut records, shown.clone());

    // The tile returns to the view and placement now hides all of its labels.
    queue.writes.borrow_mut().clear();
    diff_and_upload_bucket(&pool, &queue, &first, &mut records, Vec::new());
    assert_eq!(
        *queue.writes.borrow(),
        vec![
            ((2 * stride) as u64, 4 * stride),
            ((30 * stride) as u64, stride),
        ]
    );

    // The range goes to another tile while the records of the first one are still known.
    diff_and_upload_bucket(&pool, &queue, &first, &mut records, shown);
    pool.remove_tile(coords);
    let other = WorldTileCoords { x: 1, ..coords };
    allocate_bucket(&mut pool, &queue, other, 50);
    let second = &pool.index().get_layers(other).expect("layers")[0];
    assert_eq!(
        second.feature_metadata_buffer_range(),
        first.feature_metadata_buffer_range()
    );
    diff_and_upload_bucket(&pool, &queue, second, &mut records, Vec::new());
    assert!(queue.writes.borrow().is_empty(), "the new bucket is zeroed");
}

#[cfg(feature = "headless")]
#[test]
fn records_replaced_by_another_view_are_kept_for_the_view_that_wrote_them() {
    let (pool, queue, coords) = test_pool_with_bucket(50);
    let entry = &pool.index().get_layers(coords).expect("layers")[0];
    let stride = size_of::<SDFShaderFeatureMetadata>();
    let showing = |quad: usize| {
        let mut quads = vec![SDFShaderFeatureMetadata::default(); 50];
        quads[quad].set_target_opacity(1.0);
        quads
    };
    let [own, slot] = [None, Some(crate::render::eye_covering::ViewSlotId::from(0))];

    let mut records = BufferRecords::default();
    diff_and_upload_bucket(&pool, &queue, entry, &mut records, showing(5));
    records.writer = slot;
    assert!(records.written_mut(entry.allocation_id()).is_none());
    queue.writes.borrow_mut().clear();
    diff_and_upload_bucket(&pool, &queue, entry, &mut records, showing(30));
    assert_eq!(
        *queue.writes.borrow(),
        [5, 30].map(|quad| ((quad * stride) as u64, stride)),
        "only what differs from the records of the other view"
    );

    let kept = records.replaced.pop().expect("records of the own view");
    assert_eq!((kept.writer, kept.bucket.0), (own, coords));
    assert!(kept.quads[5].has_target_opacity() && !kept.quads[30].has_target_opacity());

    records.writer = own;
    diff_and_upload_bucket(&pool, &queue, entry, &mut records, kept.quads);
    assert_eq!(records.replaced.pop().expect("of the slot").writer, slot);
    diff_and_upload_bucket(&pool, &queue, entry, &mut records, showing(7));
    assert!(
        records.replaced.is_empty(),
        "a view keeps nothing of itself"
    );
}
