//! OpenType `GSUB` + `GPOS` complex text shaping powered by `harfrust`.
//!
//! Supports unencoded `GlyphId` substitutions (Indic half-forms/conjuncts, Devanagari/Bengali/
//! Tamil/Thai/Khmer/Myanmar reordering, Latin `fi`/`fl` ligatures, Arabic contextual forms),
//! `GPOS` kerning, cursive attachment, and combining-mark positioning (`mark`/`mkmk`).

#[cfg(feature = "font-shaping")]
use std::ops::Range;

#[cfg(feature = "font-shaping")]
use harfrust::Font as HbFont;
use serde::{Deserialize, Serialize};
#[cfg(feature = "font-shaping")]
use unicode_bidi::BidiInfo;

#[cfg(feature = "font-shaping")]
mod scratch;
#[cfg(feature = "font-shaping")]
use scratch::{
    is_cluster_continuation, shape_slice_into, with_shaping_scratch, BufferSlot, ShapingScratch,
    SliceSpec,
};

/// Atlas lookup key for either a nominal Unicode scalar or an OpenType glyph index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GlyphKey {
    /// Direct Unicode scalar (`char as u32`), used for `.pbf` ranges and unshaped CJK glyphs.
    Codepoint(u32),
    /// Font-specific OpenType glyph index produced by `harfrust` shaping.
    GlyphId {
        /// Identifier of the owning face inside [`super::FontSystem`].
        face_id: u64,
        /// OpenType glyph index (`0` = `.notdef`).
        glyph_id: u32,
    },
}

/// Stack-allocated UTF-8 atlas key (`"{face_id}:{glyph_id}"`) avoiding per-glyph heap allocation.
#[derive(Clone, Copy, Debug)]
pub struct FaceGlyphKeyBuf {
    buf: [u8; 32],
    start: u8,
}

impl FaceGlyphKeyBuf {
    /// Formats `(face_id, glyph_id)` into a stack buffer with zero heap allocation.
    pub fn new(face_id: u64, glyph_id: u32) -> Self {
        let mut buf = [0u8; 32];
        let mut pos = buf.len();
        write_u64_ascii(u64::from(glyph_id), &mut buf, &mut pos);
        if let Some(colon) = pos.checked_sub(1) {
            if let Some(slot) = buf.get_mut(colon) {
                *slot = b':';
                pos = colon;
            }
        }
        write_u64_ascii(face_id, &mut buf, &mut pos);
        Self {
            buf,
            start: pos as u8,
        }
    }

    /// Borrowed UTF-8 view matching [`face_glyph_atlas_key`].
    #[inline]
    pub fn as_str(&self) -> &str {
        let bytes = self.buf.get(usize::from(self.start)..).unwrap_or(&[]);
        std::str::from_utf8(bytes).unwrap_or("")
    }
}

fn write_u64_ascii(mut value: u64, buf: &mut [u8; 32], end: &mut usize) {
    if value == 0 {
        if let Some(pos) = end.checked_sub(1) {
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'0';
                *end = pos;
            }
        }
        return;
    }
    while value > 0 {
        let Some(pos) = end.checked_sub(1) else {
            break;
        };
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0' + (value % 10) as u8;
            *end = pos;
        }
        value /= 10;
    }
}

/// Formats `(face_id, glyph_id)` as a deterministic string key for JSON-compatible atlas maps.
pub fn face_glyph_atlas_key(face_id: u64, glyph_id: u32) -> String {
    FaceGlyphKeyBuf::new(face_id, glyph_id).as_str().to_owned()
}

/// One positioned glyph emitted by OpenType shaping, scaled to MapLibre's `24.0` px em box.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapedGlyph {
    /// Identifier of the face in [`super::FontSystem`] that owns `glyph_id`.
    pub face_id: u64,
    /// OpenType glyph index (`harfrust::GlyphInfo::glyph_id`).
    pub glyph_id: u32,
    /// UTF-8 byte offset of the originating cluster within the input string.
    pub cluster: u32,
    /// Horizontal pen advance in 24px-em pixels.
    pub x_advance: f32,
    /// Vertical pen advance in 24px-em pixels.
    pub y_advance: f32,
    /// Horizontal offset from the current pen position in 24px-em pixels (`+x` rightward).
    pub x_offset: f32,
    /// Vertical offset from the baseline in 24px-em pixels (`+y` upward in font design space).
    pub y_offset: f32,
    /// `true` when this glyph belongs to a right-to-left BiDi run.
    #[serde(default)]
    pub rtl: bool,
}

impl ShapedGlyph {
    /// String key used in `SymbolAtlas::face_glyphs`.
    pub fn atlas_key(&self) -> String {
        face_glyph_atlas_key(self.face_id, self.glyph_id)
    }

    /// Zero-allocation stack-formatted key matching [`Self::atlas_key`].
    #[inline]
    pub fn atlas_key_buf(&self) -> FaceGlyphKeyBuf {
        FaceGlyphKeyBuf::new(self.face_id, self.glyph_id)
    }
}

/// Shapes a single unidirectional slice `full_text[byte_range]` with `font` via `harfrust`.
///
/// Cluster offsets in the returned [`ShapedGlyph`]s are UTF-8 byte indices into `full_text` plus
/// `cluster_base`.
#[cfg(feature = "font-shaping")]
pub fn shape_slice_with_font(
    face_id: u64,
    font: &HbFont,
    full_text: &str,
    byte_range: Range<usize>,
    cluster_base: usize,
    rtl: bool,
) -> Vec<ShapedGlyph> {
    let mut out = Vec::new();
    let spec = SliceSpec {
        face_id,
        font,
        full_text,
        byte_range,
        cluster_base,
        rtl,
    };
    with_shaping_scratch(|scratch| {
        let mut slot = BufferSlot {
            buffer: &mut scratch.buffer,
            oversized: &mut scratch.buffer_oversized,
        };
        shape_slice_into(&spec, false, &mut slot, &mut out);
    });
    out
}

/// Shapes a vertical top-to-bottom run with OpenType `vert` and `vrt2` features enabled.
#[cfg(feature = "font-shaping")]
pub fn shape_slice_with_font_vertical(
    font: &HbFont,
    face_id: u64,
    full_text: &str,
    byte_range: Range<usize>,
    cluster_base: usize,
) -> Vec<ShapedGlyph> {
    let mut out = Vec::new();
    let spec = SliceSpec {
        face_id,
        font,
        full_text,
        byte_range,
        cluster_base,
        rtl: false,
    };
    with_shaping_scratch(|scratch| {
        let mut slot = BufferSlot {
            buffer: &mut scratch.buffer,
            oversized: &mut scratch.buffer_oversized,
        };
        shape_slice_into(&spec, true, &mut slot, &mut out);
    });
    out
}

/// Shapes `text` vertically (`Direction::TopToBottom` with `vert`/`vrt2`) across newline-separated
/// paragraphs and per-character font fallback resolved by `resolve_face`.
#[cfg(feature = "font-shaping")]
pub fn shape_text_runs_vertical<F>(text: &str, mut resolve_face: F) -> Option<Vec<ShapedGlyph>>
where
    F: FnMut(char) -> Option<(u64, HbFont)>,
{
    if text.is_empty() {
        return None;
    }
    with_shaping_scratch(|scratch| {
        let mut output = Vec::new();
        let mut para_start = 0usize;
        for raw_para in text.split('\n') {
            let para_len = raw_para.len();
            if !raw_para.is_empty() {
                split_by_face_into(
                    raw_para,
                    0..para_len,
                    &mut resolve_face,
                    &mut scratch.face_runs,
                )?;
                let mut slot = BufferSlot {
                    buffer: &mut scratch.buffer,
                    oversized: &mut scratch.buffer_oversized,
                };
                for (sub_range, face_id, font) in &scratch.face_runs {
                    let spec = SliceSpec {
                        face_id: *face_id,
                        font,
                        full_text: raw_para,
                        byte_range: sub_range.clone(),
                        cluster_base: para_start,
                        rtl: false,
                    };
                    shape_slice_into(&spec, true, &mut slot, &mut output);
                }
            }
            para_start += para_len + 1;
        }
        (!output.is_empty()).then_some(output)
    })
}

/// Shapes `text` across newline-separated paragraphs, BiDi visual runs, and per-character font
/// fallback resolved by `resolve_face`.
///
/// Returns `None` if `text` has no renderable characters or if any non-ignorable character fails
/// to resolve an OpenType [`HbFont`], allowing callers to fall back to `.pbf` glyph layout.
#[cfg(feature = "font-shaping")]
pub fn shape_text_runs<F>(text: &str, mut resolve_face: F) -> Option<Vec<ShapedGlyph>>
where
    F: FnMut(char) -> Option<(u64, HbFont)>,
{
    if text.is_empty() {
        return None;
    }

    with_shaping_scratch(|scratch| {
        let mut all_glyphs = Vec::new();
        let mut byte_cursor = 0usize;
        for line in text.split('\n') {
            if !line.is_empty() {
                shape_single_line(
                    line,
                    byte_cursor,
                    &mut resolve_face,
                    scratch,
                    &mut all_glyphs,
                )?;
            }
            byte_cursor += line.len() + 1;
        }
        (!all_glyphs.is_empty()).then_some(all_glyphs)
    })
}

#[cfg(feature = "font-shaping")]
fn shape_single_line<F>(
    line: &str,
    cluster_base: usize,
    resolve_face: &mut F,
    scratch: &mut ShapingScratch,
    out: &mut Vec<ShapedGlyph>,
) -> Option<()>
where
    F: FnMut(char) -> Option<(u64, HbFont)>,
{
    if line.is_ascii() {
        return shape_run(
            line,
            0..line.len(),
            false,
            cluster_base,
            resolve_face,
            scratch,
            out,
        );
    }

    let bidi = BidiInfo::new(line, None);
    for para in &bidi.paragraphs {
        let (levels, visual_runs) = bidi.visual_runs(para, para.range.clone());
        for run in visual_runs {
            let rtl = levels.get(run.start).is_some_and(|lvl| lvl.is_rtl());
            shape_run(line, run, rtl, cluster_base, resolve_face, scratch, out)?;
        }
    }
    Some(())
}

#[cfg(feature = "font-shaping")]
fn shape_run<F>(
    line: &str,
    run: Range<usize>,
    rtl: bool,
    cluster_base: usize,
    resolve_face: &mut F,
    scratch: &mut ShapingScratch,
    out: &mut Vec<ShapedGlyph>,
) -> Option<()>
where
    F: FnMut(char) -> Option<(u64, HbFont)>,
{
    split_by_face_into(line, run, resolve_face, &mut scratch.face_runs)?;
    let run_count = scratch.face_runs.len();
    let mut slot = BufferSlot {
        buffer: &mut scratch.buffer,
        oversized: &mut scratch.buffer_oversized,
    };
    for step in 0..run_count {
        let idx = if rtl { run_count - 1 - step } else { step };
        let Some((sub_range, face_id, font)) = scratch.face_runs.get(idx) else {
            continue;
        };
        let spec = SliceSpec {
            face_id: *face_id,
            font,
            full_text: line,
            byte_range: sub_range.clone(),
            cluster_base,
            rtl,
        };
        shape_slice_into(&spec, false, &mut slot, out);
    }
    Some(())
}

/// Partitions `line[run]` into contiguous `(byte_range, face_id, HbFont)` spans while keeping
/// combining marks, joiners (`ZWJ`/`ZWNJ`), and variation selectors attached to the preceding
/// base character's font face so grapheme clusters never split mid-syllable.
#[cfg(feature = "font-shaping")]
fn split_by_face_into<F>(
    line: &str,
    run: Range<usize>,
    resolve_face: &mut F,
    spans: &mut Vec<(Range<usize>, u64, HbFont)>,
) -> Option<()>
where
    F: FnMut(char) -> Option<(u64, HbFont)>,
{
    spans.clear();
    let slice = line.get(run.clone())?;
    for (rel_idx, ch) in slice.char_indices() {
        let start = run.start + rel_idx;
        let end = start + ch.len_utf8();

        if is_cluster_continuation(ch) || is_bidi_isolate_or_override(ch) {
            if let Some((last_range, _, _)) = spans.last_mut() {
                if last_range.end == start {
                    last_range.end = end;
                    continue;
                }
            }
            if is_bidi_isolate_or_override(ch) {
                continue;
            }
        }

        let (face_id, font) = resolve_face(ch)?;
        match spans.last_mut() {
            Some((last_range, last_id, _)) if *last_id == face_id && last_range.end == start => {
                last_range.end = end;
            }
            _ => spans.push((start..end, face_id, font)),
        }
    }
    Some(())
}

#[cfg(feature = "font-shaping")]
pub(super) fn is_bidi_isolate_or_override(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_glyph_key_buf_matches_heap_format() {
        for (face_id, glyph_id) in [(0, 0), (1, 42), (u64::MAX, u32::MAX), (123_456_789, 9876)] {
            let expected = format!("{face_id}:{glyph_id}");
            assert_eq!(FaceGlyphKeyBuf::new(face_id, glyph_id).as_str(), expected);
            assert_eq!(face_glyph_atlas_key(face_id, glyph_id), expected);
        }
    }

    #[cfg(feature = "font-shaping")]
    #[test]
    fn cluster_continuation_fast_rejects_below_0300() {
        assert!(!is_cluster_continuation('a'));
        assert!(!is_cluster_continuation(' '));
        assert!(!is_cluster_continuation('\u{02FF}'));
        assert!(is_cluster_continuation('\u{0300}'));
        assert!(is_cluster_continuation('\u{200D}'));
    }
}
