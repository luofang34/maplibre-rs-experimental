//! Thread-local text layout scratch buffers recycled across features within a tile.

use std::{cell::RefCell, ops::Range};

use super::Block;

const MAX_CHARS_CAP: usize = 256;
const MAX_LINES_CAP: usize = 16;

/// Non-borrowed text layout buffers recycled through `Block::drop`.
#[derive(Default)]
pub(super) struct TextLayoutScratch {
    pub(super) chars: Vec<char>,
    pub(super) lines: Vec<Range<usize>>,
    pub(super) line_scales: Vec<f32>,
    pub(super) line_extras: Vec<f32>,
    pub(super) line_contents: Vec<f32>,
}

impl TextLayoutScratch {
    fn trim_and_store(
        &mut self,
        chars: Vec<char>,
        lines: Vec<Range<usize>>,
        line_scales: Vec<f32>,
        line_extras: Vec<f32>,
        line_contents: Vec<f32>,
    ) {
        store_vec(&mut self.chars, chars, MAX_CHARS_CAP);
        store_vec(&mut self.lines, lines, MAX_LINES_CAP);
        store_vec(&mut self.line_scales, line_scales, MAX_LINES_CAP);
        store_vec(&mut self.line_extras, line_extras, MAX_LINES_CAP);
        store_vec(&mut self.line_contents, line_contents, MAX_LINES_CAP);
    }
}

fn store_vec<T>(slot: &mut Vec<T>, mut incoming: Vec<T>, max_cap: usize) {
    incoming.clear();
    if incoming.capacity() > max_cap {
        incoming.shrink_to(max_cap);
    }
    if incoming.capacity() > slot.capacity() {
        *slot = incoming;
    }
}

thread_local! {
    static TEXT_LAYOUT_SCRATCH: RefCell<TextLayoutScratch> =
        RefCell::new(TextLayoutScratch::default());
}

/// Takes cleared layout scratch vectors from thread-local storage for one [`Block`].
pub(super) fn take_layout_scratch() -> TextLayoutScratch {
    TEXT_LAYOUT_SCRATCH.with(|cell| {
        let mut scratch = std::mem::take(&mut *cell.borrow_mut());
        scratch.chars.clear();
        scratch.lines.clear();
        scratch.line_scales.clear();
        scratch.line_extras.clear();
        scratch.line_contents.clear();
        scratch
    })
}

impl Drop for Block<'_> {
    fn drop(&mut self) {
        let chars = std::mem::take(&mut self.chars);
        let lines = std::mem::take(&mut self.lines);
        let line_scales = std::mem::take(&mut self.line_scales);
        let line_extras = std::mem::take(&mut self.line_extras);
        let line_contents = std::mem::take(&mut self.line_contents);
        if let Ok(()) = TEXT_LAYOUT_SCRATCH.try_with(|cell| {
            if let Ok(mut scratch) = cell.try_borrow_mut() {
                scratch.trim_and_store(chars, lines, line_scales, line_extras, line_contents);
            }
        }) {}
    }
}

#[inline]
pub(super) fn gap_spacing(
    prev: &crate::font::ShapedGlyph,
    next: &crate::font::ShapedGlyph,
    spacing: f32,
) -> f32 {
    if !prev.rtl && prev.x_advance > 0.0 && next.cluster != prev.cluster {
        spacing
    } else {
        0.0
    }
}

pub(super) fn shaped_line_width(slice: &[crate::font::ShapedGlyph], spacing: f32) -> f32 {
    let mut width = 0.0_f32;
    for (idx, sg) in slice.iter().enumerate() {
        width += sg.x_advance;
        if let Some(next) = slice.get(idx + 1) {
            width += gap_spacing(sg, next, spacing);
        }
    }
    width
}

pub(super) fn paragraph_glyphs<'a>(
    shaped: &'a [crate::font::ShapedGlyph],
    para_start: usize,
    para_end: usize,
    cursor: &mut usize,
    scratch: &'a mut Vec<crate::font::ShapedGlyph>,
) -> &'a [crate::font::ShapedGlyph] {
    while shaped
        .get(*cursor)
        .is_some_and(|sg| (sg.cluster as usize) < para_start)
    {
        *cursor += 1;
    }
    let start = *cursor;
    while shaped
        .get(*cursor)
        .is_some_and(|sg| (sg.cluster as usize) < para_end)
    {
        *cursor += 1;
    }
    let end = *cursor;
    let out_of_order = shaped.get(end..).is_some_and(|tail| {
        tail.iter().any(|sg| {
            let c = sg.cluster as usize;
            c >= para_start && c < para_end
        })
    });
    if !out_of_order {
        return shaped.get(start..end).unwrap_or(&[]);
    }
    scratch.clear();
    scratch.extend(
        shaped
            .iter()
            .filter(|sg| {
                let c = sg.cluster as usize;
                c >= para_start && c < para_end
            })
            .cloned(),
    );
    scratch.as_slice()
}

fn is_glyph_space(raw: &str, sg: &crate::font::ShapedGlyph) -> bool {
    raw.get(sg.cluster as usize..)
        .and_then(|s| s.chars().next())
        .is_some_and(char::is_whitespace)
}

pub(super) fn wrap_ltr_paragraph(
    raw: &str,
    para_glyphs: &[crate::font::ShapedGlyph],
    max_width: f32,
    spacing: f32,
    out_glyphs: &mut Vec<crate::font::ShapedGlyph>,
    out_lines: &mut Vec<Range<usize>>,
) {
    let mut line: Option<(usize, usize, f32)> = None;
    let mut pending_ws: Option<(usize, usize, f32)> = None;
    let mut idx = 0usize;

    while let Some(first) = para_glyphs.get(idx) {
        let ws = is_glyph_space(raw, first);
        let tok_start = idx;
        idx += 1;
        while let Some(next) = para_glyphs.get(idx) {
            if is_glyph_space(raw, next) != ws {
                break;
            }
            idx += 1;
        }
        let tok_end = idx;
        let tok_slice = para_glyphs.get(tok_start..tok_end).unwrap_or(&[]);
        let tok_width = shaped_line_width(tok_slice, spacing);

        if ws {
            if line.is_some() {
                pending_ws = Some((tok_start, tok_end, tok_width));
            }
            continue;
        }
        let Some((line_start, line_end, line_width)) = line else {
            line = Some((tok_start, tok_end, tok_width));
            continue;
        };
        let candidate_width = combined_width(
            para_glyphs,
            (line_end, line_width),
            pending_ws,
            (tok_start, tok_width),
            spacing,
        );
        if candidate_width <= max_width {
            line = Some((line_start, tok_end, candidate_width));
        } else {
            flush_glyph_range(para_glyphs, line_start..line_end, out_glyphs, out_lines);
            line = Some((tok_start, tok_end, tok_width));
        }
        pending_ws = None;
    }

    if let Some((line_start, line_end, _)) = line {
        flush_glyph_range(para_glyphs, line_start..line_end, out_glyphs, out_lines);
    }
}

fn flush_glyph_range(
    src: &[crate::font::ShapedGlyph],
    range: Range<usize>,
    out_glyphs: &mut Vec<crate::font::ShapedGlyph>,
    out_lines: &mut Vec<Range<usize>>,
) {
    let out_start = out_glyphs.len();
    out_glyphs.extend(src.get(range).into_iter().flatten().cloned());
    out_lines.push(out_start..out_glyphs.len());
}

#[inline]
fn combined_width(
    glyphs: &[crate::font::ShapedGlyph],
    (line_end, line_width): (usize, f32),
    pending_ws: Option<(usize, usize, f32)>,
    (tok_start, tok_width): (usize, f32),
    spacing: f32,
) -> f32 {
    let Some(line_last) = line_end.checked_sub(1).and_then(|i| glyphs.get(i)) else {
        return tok_width;
    };
    let Some(tok_first) = glyphs.get(tok_start) else {
        return line_width;
    };
    if let Some((ws_start, ws_end, ws_width)) = pending_ws {
        if let (Some(ws_first), Some(ws_last)) = (
            glyphs.get(ws_start),
            ws_end.checked_sub(1).and_then(|i| glyphs.get(i)),
        ) {
            return line_width
                + gap_spacing(line_last, ws_first, spacing)
                + ws_width
                + gap_spacing(ws_last, tok_first, spacing)
                + tok_width;
        }
    }
    line_width + gap_spacing(line_last, tok_first, spacing) + tok_width
}
