//! Slab-locality sorting and `multi_draw_indexed_indirect` batch planning for queued mesh draws.

use super::{
    super::resource_system::{eval_mesh_layer_metadata, IndirectDrawBuffer, MeshIndirectBatch},
    QueuedMeshDraw,
};
use crate::{
    mesh::MeshBufferPool,
    render::{render_phase::DrawIndexedIndirectArgs, view_state::ViewState},
    style::light::ExtrusionLight,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PlannedGroup {
    pub(super) start: usize,
    pub(super) count: usize,
    pub(super) use_broadcast: bool,
    pub(super) needed_slots: usize,
}

/// Groups consecutive compatible whole-slab draws sharing pipeline, projection, slabs, and
/// `layer_meta_offset`, flagging cross-tile batches that require a Slot-2 broadcast buffer.
pub(super) fn group_compatible_batches(records: &[QueuedMeshDraw]) -> Vec<PlannedGroup> {
    let mut groups = Vec::new();
    let mut i = 0_usize;
    while i < records.len() {
        let Some(first) = records.get(i) else {
            break;
        };
        if !first.cand.can_whole_bind || first.cand.source_shape.instance_index().is_none() {
            i += 1;
            continue;
        }
        let key = first.batch_key();
        let mut j = i + 1;
        let first_inst = first.cand.source_shape.instance_index();
        let mut max_inst = first_inst.unwrap_or(0);
        let mut multi_instance = false;
        while let Some(next) = records.get(j) {
            if !next.cand.can_whole_bind || next.batch_key() != key {
                break;
            }
            let Some(inst) = next.cand.source_shape.instance_index() else {
                break;
            };
            if Some(inst) != first_inst {
                multi_instance = true;
            }
            max_inst = max_inst.max(inst);
            j += 1;
        }
        let count = j - i;
        if count >= 2 {
            groups.push(PlannedGroup {
                start: i,
                count,
                use_broadcast: multi_instance,
                needed_slots: usize::try_from(max_inst)
                    .unwrap_or(usize::MAX)
                    .saturating_add(1),
            });
        }
        i = j;
    }
    groups
}

/// Packs `DrawIndexedIndirectArgs` for compatible draw groups and uploads them into `indirect`.
pub(super) fn prepare_indirect_batches(
    (device, queue, light, view_state): (
        &wgpu::Device,
        &crate::render::upload_queue::UploadQueue,
        ExtrusionLight,
        &ViewState,
    ),
    pool: &MeshBufferPool,
    records: &[QueuedMeshDraw],
    indirect_args: &mut Vec<DrawIndexedIndirectArgs>,
    indirect: &mut IndirectDrawBuffer,
) {
    let groups = group_compatible_batches(records);
    let pool_index = pool.as_ref();
    for g in groups {
        let Some(slice) = records.get(g.start..g.start + g.count) else {
            continue;
        };
        let Some(first) = slice.first() else {
            continue;
        };
        let broadcast_key = if g.use_broadcast {
            let Some(entry) = pool_index.resolve_entry(
                first.cand.coords,
                first.cand.style_layer,
                first.cand.entry_slot,
            ) else {
                continue;
            };
            let meta = eval_mesh_layer_metadata(
                light,
                &entry.style_layer,
                first.cand.coords.z,
                view_state,
            );
            let key = (first.cand.style_layer, u8::from(first.cand.coords.z));
            if !indirect.ensure_broadcast_buffer(device, queue, key, &meta, g.needed_slots) {
                continue;
            }
            Some(key)
        } else {
            None
        };
        let offset_args = indirect_args.len();
        for rec in slice {
            let range = rec.clamped_index_range();
            let first_instance = if g.use_broadcast {
                rec.cand.source_shape.instance_index().unwrap_or(0)
            } else {
                0
            };
            if range.end > range.start {
                indirect_args.push(DrawIndexedIndirectArgs {
                    index_count: range.end - range.start,
                    instance_count: 1,
                    first_index: rec.cand.first_index + range.start,
                    base_vertex: rec.cand.base_vertex,
                    first_instance,
                });
            }
        }
        let args_count =
            u32::try_from(indirect_args.len().saturating_sub(offset_args)).unwrap_or(0);
        if args_count >= 2 {
            indirect.batches.push(MeshIndirectBatch {
                style_layer: first.cand.style_layer,
                draw_kind: first.draw_kind,
                item_count: g.count,
                indirect_offset: (offset_args as u64) * DrawIndexedIndirectArgs::STRIDE,
                args_count,
                broadcast_key,
            });
        } else {
            indirect_args.truncate(offset_args);
        }
    }
    indirect.upload_args(device, queue, indirect_args);
}

#[cfg(test)]
mod tests {
    use super::{super::CandidateMesh, *};
    use crate::{
        coords::{WorldTileCoords, ZoomLevel},
        render::{
            render_phase::LayerDrawKind, shaders::ShaderTileMetadata,
            tile_view_pattern::ShapeDrawData,
        },
        style::StyleLayerId,
    };

    fn sample_draw(
        v_buf_addr: usize,
        i_buf_addr: usize,
        meta_offset: u64,
        inst_idx: u32,
        can_whole_bind: bool,
    ) -> QueuedMeshDraw {
        let coords = WorldTileCoords::from((0, 0, ZoomLevel::new(15)));
        let stride = std::mem::size_of::<ShaderTileMetadata>() as u64;
        let start = u64::from(inst_idx) * stride;
        let shape = ShapeDrawData::from_buffer_range(coords, start..(start + stride));
        QueuedMeshDraw {
            cand: CandidateMesh {
                wrap: 0,
                coords,
                layer_index: 0,
                style_layer: StyleLayerId(1),
                entry_slot: 0,
                source_shape: shape,
                is_translucent: false,
                v_buf_addr,
                i_buf_addr,
                index_u16: true,
                meta_buf_addr: 100,
                meta_offset,
                first_index: 0,
                base_vertex: 0,
                usable_indices: 12,
                can_whole_bind,
            },
            draw_kind: LayerDrawKind::MeshOpaque,
            run: None,
        }
    }

    #[test]
    fn groups_compatible_draws_and_flags_broadcast_for_multi_instance() {
        let records = vec![
            sample_draw(1, 2, 0, 3, true),
            sample_draw(1, 2, 0, 7, true),
            sample_draw(1, 2, 80, 1, true),
            sample_draw(1, 2, 80, 1, true),
            sample_draw(9, 2, 0, 2, true),
            sample_draw(9, 2, 0, 4, false),
        ];
        let groups = group_compatible_batches(&records);
        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups.first().copied(),
            Some(PlannedGroup {
                start: 0,
                count: 2,
                use_broadcast: true,
                needed_slots: 8,
            })
        );
        assert_eq!(
            groups.get(1).copied(),
            Some(PlannedGroup {
                start: 2,
                count: 2,
                use_broadcast: false,
                needed_slots: 2,
            })
        );
    }
}
