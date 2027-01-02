//! Dynamic-offset GPU uniform buffer pool shared across symbol layers and atlas pages.

use super::paint::SymbolUniforms;
use crate::{render::upload_queue::UploadQueue, style::StyleLayerId};

const INITIAL_UNIFORM_SLOTS: u32 = 32;

/// Unique slot key combining the symbol style layer and its bound shared atlas page size.
pub(crate) type UniformKey = (StyleLayerId, [u32; 2]);

struct UniformSlot {
    slot_index: u32,
    uniforms: SymbolUniforms,
}

struct OwnedUniformBuffer(wgpu::Buffer);

impl Drop for OwnedUniformBuffer {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

/// Manages one dynamically-offset [`wgpu::Buffer`] holding [`SymbolUniforms`] per
/// `(StyleLayerId, page_size)` pair, doubling on demand using a small CPU shadow mirror.
#[derive(Default)]
pub(crate) struct SymbolUniformPool {
    buffer: Option<OwnedUniformBuffer>,
    stride: u32,
    capacity_slots: u32,
    shadow: Vec<u8>,
    slots: rustc_hash::FxHashMap<UniformKey, UniformSlot>,
    free_slots: Vec<u32>,
    next_slot: u32,
}

impl SymbolUniformPool {
    /// Initializes the backing uniform buffer if needed and returns it.
    pub(crate) fn ensure_buffer(&mut self, device: &wgpu::Device) -> &wgpu::Buffer {
        let stride = &mut self.stride;
        let cap = &mut self.capacity_slots;
        let shadow = &mut self.shadow;
        &self
            .buffer
            .get_or_insert_with(|| {
                let align = device.limits().min_uniform_buffer_offset_alignment.max(256);
                let slot_stride =
                    (std::mem::size_of::<SymbolUniforms>() as u32).next_multiple_of(align);
                let total_bytes =
                    (slot_stride as usize).saturating_mul(INITIAL_UNIFORM_SLOTS as usize);
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("symbol shared paint uniforms"),
                    size: total_bytes as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                *stride = slot_stride;
                *cap = INITIAL_UNIFORM_SLOTS;
                shadow.resize(total_bytes, 0);
                OwnedUniformBuffer(buffer)
            })
            .0
    }

    /// Inserts or updates a `(style_layer, page_size)` uniform slot, returning
    /// `(dynamic_offset, buffer_recreated)`.
    pub(crate) fn upsert(
        &mut self,
        device: &wgpu::Device,
        queue: &UploadQueue,
        key: UniformKey,
        uniforms: SymbolUniforms,
    ) -> (u32, bool) {
        let _ = self.ensure_buffer(device);
        let bytes = bytemuck::bytes_of(&uniforms);
        if let Some(slot) = self.slots.get_mut(&key) {
            let offset = slot.slot_index.saturating_mul(self.stride);
            if slot.uniforms != uniforms {
                let start = offset as usize;
                if let Some(dst) = self.shadow.get_mut(start..start + bytes.len()) {
                    dst.copy_from_slice(bytes);
                }
                if let Some(buf) = self.buffer.as_ref() {
                    queue.write_buffer(&buf.0, u64::from(offset), bytes);
                }
                slot.uniforms = uniforms;
            }
            return (offset, false);
        }
        let slot_index = if let Some(idx) = self.free_slots.pop() {
            idx
        } else {
            let idx = self.next_slot;
            self.next_slot = self.next_slot.saturating_add(1);
            idx
        };
        let grew = slot_index >= self.capacity_slots;
        if grew {
            let mut next_cap = self.capacity_slots.max(INITIAL_UNIFORM_SLOTS);
            while next_cap <= slot_index {
                next_cap = next_cap.saturating_mul(2);
            }
            let total_bytes = (self.stride as usize).saturating_mul(next_cap as usize);
            self.shadow.resize(total_bytes, 0);
            self.capacity_slots = next_cap;
        }
        let offset = slot_index.saturating_mul(self.stride);
        let start = offset as usize;
        if let Some(dst) = self.shadow.get_mut(start..start + bytes.len()) {
            dst.copy_from_slice(bytes);
        }
        if grew {
            let new_buf = queue.create_buffer_init(
                device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("symbol shared paint uniforms"),
                    contents: &self.shadow,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                },
            );
            if let Some(old) = self.buffer.replace(OwnedUniformBuffer(new_buf)) {
                queue.cancel_staged_buffer(&old.0);
            }
        } else if let Some(buf) = self.buffer.as_ref() {
            queue.write_buffer(&buf.0, u64::from(offset), bytes);
        }
        self.slots.insert(
            key,
            UniformSlot {
                slot_index,
                uniforms,
            },
        );
        (offset, grew)
    }

    /// Borrows the live GPU uniform buffer, if allocated.
    #[inline]
    pub(crate) fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref().map(|buf| &buf.0)
    }

    /// Releases slots belonging to style layers no longer present in the style.
    pub(crate) fn retain_layers(&mut self, live_layers: &rustc_hash::FxHashSet<StyleLayerId>) {
        let free = &mut self.free_slots;
        self.slots.retain(|(layer, _), slot| {
            let keep = live_layers.contains(layer);
            if !keep {
                free.push(slot.slot_index);
            }
            keep
        });
    }

    /// Destroys the GPU buffer and resets all slot allocations.
    pub(crate) fn clear(&mut self) {
        self.slots.clear();
        self.free_slots.clear();
        self.next_slot = 0;
        self.shadow.clear();
        self.capacity_slots = 0;
        self.buffer = None;
    }
}
