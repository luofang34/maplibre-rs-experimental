//! Thread-local shaping buffer and face-run scratch with bounded high-water trimming.

use std::{cell::RefCell, ops::Range};

use harfrust::{
    Buffer, BufferFlags, Direction, Feature, Font as HbFont, ShapeOptions, ShaperFont, Tag,
};

use super::{is_bidi_isolate_or_override, ShapedGlyph};
use crate::foundation::font::sdf::SDF_EM_SIZE;

const SCRATCH_MAX_RUNS: usize = 32;
const SCRATCH_MAX_BYTES: usize = 512;
const SCRATCH_MAX_GLYPHS: usize = 256;

/// Reusable `harfrust::Buffer` and face-run staging buffers retained per thread.
pub(super) struct ShapingScratch {
    pub(super) buffer: Buffer,
    pub(super) face_runs: Vec<(Range<usize>, u64, HbFont)>,
    pub(super) buffer_oversized: bool,
}

impl Default for ShapingScratch {
    fn default() -> Self {
        Self {
            buffer: Buffer::new(),
            face_runs: Vec::new(),
            buffer_oversized: false,
        }
    }
}

impl ShapingScratch {
    fn trim(&mut self) {
        // Drop font handles so thread-local storage never pins unused faces in memory.
        self.face_runs.clear();
        if self.face_runs.capacity() > SCRATCH_MAX_RUNS {
            self.face_runs.shrink_to(SCRATCH_MAX_RUNS);
        }
        self.buffer.clear();
        if self.buffer_oversized {
            self.buffer = Buffer::new();
            self.buffer_oversized = false;
        }
    }
}

thread_local! {
    static SHAPING_SCRATCH: RefCell<ShapingScratch> = RefCell::new(ShapingScratch::default());
}

pub(super) fn with_shaping_scratch<R>(f: impl FnOnce(&mut ShapingScratch) -> R) -> R {
    SHAPING_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let out = f(&mut scratch);
        scratch.trim();
        out
    })
}

/// Describes one unidirectional sub-slice shaped into an existing glyph vector.
pub(super) struct SliceSpec<'a> {
    pub(super) face_id: u64,
    pub(super) font: &'a HbFont,
    pub(super) full_text: &'a str,
    pub(super) byte_range: Range<usize>,
    pub(super) cluster_base: usize,
    pub(super) rtl: bool,
}

/// Disjoint borrow of `ShapingScratch`'s shaping buffer fields alongside `face_runs`.
pub(super) struct BufferSlot<'a> {
    pub(super) buffer: &'a mut Buffer,
    pub(super) oversized: &'a mut bool,
}

pub(super) fn shape_slice_into(
    spec: &SliceSpec<'_>,
    vertical: bool,
    slot: &mut BufferSlot<'_>,
    out: &mut Vec<ShapedGlyph>,
) {
    let Some(slice) = spec.full_text.get(spec.byte_range.clone()) else {
        return;
    };
    if slice.is_empty() {
        return;
    }

    let shaper = ShaperFont::new(spec.font);
    let upem = f32::from(spec.font.units_per_em().max(1));
    let scale = SDF_EM_SIZE / upem;

    slot.buffer.clear();
    slot.buffer
        .set_flags(BufferFlags::BEGINNING_OF_TEXT | BufferFlags::END_OF_TEXT);
    if let Some(pre) = spec.full_text.get(..spec.byte_range.start) {
        if !pre.is_empty() {
            slot.buffer.set_pre_context(pre);
        }
    }
    if let Some(post) = spec.full_text.get(spec.byte_range.end..) {
        if !post.is_empty() {
            slot.buffer.set_post_context(post);
        }
    }
    for (rel_idx, ch) in slice.char_indices() {
        if is_bidi_isolate_or_override(ch) {
            continue;
        }
        let cluster = (spec.cluster_base + spec.byte_range.start + rel_idx) as u32;
        slot.buffer.push(u32::from(ch), cluster);
    }
    if slot.buffer.glyph_infos().is_empty() {
        return;
    }

    let direction = if vertical {
        Direction::TopToBottom
    } else if spec.rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    };
    slot.buffer.set_direction(direction);
    slot.buffer.guess_segment_properties();

    let result = if vertical {
        let features = [
            Feature::new(Tag::new(b"vert"), 1, ..),
            Feature::new(Tag::new(b"vrt2"), 1, ..),
        ];
        harfrust::shape(
            &shaper,
            slot.buffer,
            ShapeOptions::new().features(&features),
        )
    } else {
        harfrust::shape(&shaper, slot.buffer, ShapeOptions::new())
    };
    if result.is_err() {
        return;
    }
    push_shaped_glyphs(spec, slice.len(), scale, vertical, slot, out);
}

fn push_shaped_glyphs(
    spec: &SliceSpec<'_>,
    slice_len: usize,
    scale: f32,
    vertical: bool,
    slot: &mut BufferSlot<'_>,
    out: &mut Vec<ShapedGlyph>,
) {
    let infos = slot.buffer.glyph_infos();
    let positions = slot.buffer.glyph_positions();
    if slice_len > SCRATCH_MAX_BYTES || infos.len() > SCRATCH_MAX_GLYPHS {
        *slot.oversized = true;
    }
    out.reserve(infos.len());
    for (info, pos) in infos.iter().zip(positions.iter()) {
        let y_advance = if vertical && pos.y_advance == 0 {
            -SDF_EM_SIZE
        } else {
            pos.y_advance as f32 * scale
        };
        out.push(ShapedGlyph {
            face_id: spec.face_id,
            glyph_id: info.glyph_id,
            cluster: info.cluster,
            x_advance: pos.x_advance as f32 * scale,
            y_advance,
            x_offset: pos.x_offset as f32 * scale,
            y_offset: pos.y_offset as f32 * scale,
            rtl: !vertical && spec.rtl,
        });
    }
}

const CLUSTER_CONTINUATION_RANGES: &[(u32, u32)] = &[
    // Combining Diacritical Marks & Extended/Supplement/Symbols
    (0x0300, 0x036F),
    (0x0483, 0x0489),
    // Hebrew & Arabic harakat / tashkeel / Quranic marks
    (0x0591, 0x05BD),
    (0x05BF, 0x05BF),
    (0x05C1, 0x05C2),
    (0x05C4, 0x05C5),
    (0x05C7, 0x05C7),
    (0x0610, 0x061A),
    (0x064B, 0x065F),
    (0x0670, 0x0670),
    (0x06D6, 0x06ED),
    (0x08D3, 0x08FF),
    // Indic vowel signs, virama/halant, nukta, chandrabindu, visarga, Vedic marks (Devanagari..Sinhala)
    (0x0900, 0x0903),
    (0x093A, 0x094F),
    (0x0951, 0x0957),
    (0x0962, 0x0963),
    (0x0981, 0x0983),
    (0x09BC, 0x09BC),
    (0x09BE, 0x09CD),
    (0x09D7, 0x09D7),
    (0x09E2, 0x09E3),
    (0x0A01, 0x0A03),
    (0x0A3C, 0x0A3C),
    (0x0A3E, 0x0A4D),
    (0x0A51, 0x0A51),
    (0x0A70, 0x0A71),
    (0x0A75, 0x0A75),
    (0x0A81, 0x0A83),
    (0x0ABC, 0x0ABC),
    (0x0ABE, 0x0ACD),
    (0x0AE2, 0x0AE3),
    (0x0B01, 0x0B03),
    (0x0B3C, 0x0B3C),
    (0x0B3E, 0x0B57),
    (0x0B62, 0x0B63),
    (0x0B82, 0x0B82),
    (0x0BBE, 0x0BCD),
    (0x0BD7, 0x0BD7),
    (0x0C00, 0x0C04),
    (0x0C3C, 0x0C56),
    (0x0C62, 0x0C63),
    (0x0C81, 0x0C83),
    (0x0CBC, 0x0CBC),
    (0x0CBE, 0x0CCD),
    (0x0CD5, 0x0CD6),
    (0x0CE2, 0x0CE3),
    (0x0D00, 0x0D03),
    (0x0D3B, 0x0D4D),
    (0x0D57, 0x0D57),
    (0x0D62, 0x0D63),
    (0x0D81, 0x0D83),
    (0x0DCA, 0x0DDF),
    (0x0DF2, 0x0DF3),
    // Thai, Lao, Tibetan, Myanmar, Khmer vowel signs & tone/killer marks
    (0x0E31, 0x0E31),
    (0x0E34, 0x0E3A),
    (0x0E47, 0x0E4E),
    (0x0EB1, 0x0EB1),
    (0x0EB4, 0x0EBC),
    (0x0EC8, 0x0ECD),
    (0x0F18, 0x0F19),
    (0x0F35, 0x0F35),
    (0x0F37, 0x0F37),
    (0x0F39, 0x0F39),
    (0x0F3E, 0x0F3F),
    (0x0F71, 0x0F84),
    (0x0F86, 0x0F87),
    (0x0F8D, 0x0FBC),
    (0x102B, 0x103E),
    (0x1056, 0x1059),
    (0x105E, 0x1060),
    (0x1062, 0x1064),
    (0x1067, 0x106D),
    (0x1071, 0x1074),
    (0x1082, 0x108D),
    (0x108F, 0x108F),
    (0x109A, 0x109D),
    (0x17B4, 0x17D3),
    (0x17DD, 0x17DD),
    (0x1CD0, 0x1DFF),
    // ZWNJ & ZWJ
    (0x200C, 0x200D),
    // Combining Diacritical Marks for Symbols & Variation Selectors
    (0x20D0, 0x20FF),
    (0xFE00, 0xFE0F),
    (0xFE20, 0xFE2F),
    (0xE0100, 0xE01EF),
];

/// Returns `true` for Unicode combining marks, joiners, and variation selectors that must stay in
/// the same shaping run as their preceding base character.
pub(super) fn is_cluster_continuation(ch: char) -> bool {
    let cp = u32::from(ch);
    if cp < 0x0300 {
        return false;
    }
    CLUSTER_CONTINUATION_RANGES
        .iter()
        .any(|&(lo, hi)| cp >= lo && cp <= hi)
}
