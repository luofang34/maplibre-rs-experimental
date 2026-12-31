//! OpenType `GSUB`/`GPOS` shaped-run wrapping, width calculation, and quad placement.

use std::ops::Range;

use super::{
    super::text_offset::{resolve_block_placement, CollectedSymbol},
    scratch::{
        gap_spacing, paragraph_glyphs, shaped_line_width, take_layout_scratch, wrap_ltr_paragraph,
    },
    Block, Emitter,
};
use crate::{font::ShapedGlyph, sdf::assets::SymbolAtlas, style::layer::SymbolPaint};

/// Shaped glyph slices referenced by a [`Block`].
pub(in crate::layers::sdf::tessellation) struct ShapedBlock<'a> {
    pub(super) atlas: &'a SymbolAtlas,
    pub(super) glyphs: Vec<ShapedGlyph>,
}

pub(in crate::layers::sdf::tessellation) fn build_shaped_block<'a>(
    symbol: &CollectedSymbol,
    paint: &SymbolPaint,
    zoom: f64,
    atlas: &'a SymbolAtlas,
) -> Option<Block<'a>> {
    let vertical_requested = !super::super::is_line_placed(paint)
        && symbol
            .vertical
            .unwrap_or_else(|| super::vertical::prefers_vertical(paint));
    let raw = paint.raw_label_among(&symbol.properties, zoom, Some(atlas))?;
    let shaped = atlas.shaped_run(&paint.font_stack(), &raw, vertical_requested)?;
    if shaped.is_empty() {
        return None;
    }

    let spacing = paint.number("text-letter-spacing", &symbol.properties, zoom, 0.0) * 24.0;
    let max_width = paint.number("text-max-width", &symbol.properties, zoom, 10.0) * 24.0;
    let (flat_glyphs, lines) = wrap_shaped_block_lines(
        &raw,
        shaped,
        vertical_requested,
        super::super::is_line_placed(paint),
        max_width,
        spacing,
    )?;
    let line_height = paint.number("text-line-height", &symbol.properties, zoom, 1.2) * 24.0;
    let max_line = lines
        .iter()
        .map(|range| {
            let slice = flat_glyphs.get(range.clone()).unwrap_or(&[]);
            if vertical_requested {
                shaped_vertical_length(slice, spacing)
            } else {
                shaped_line_width(slice, spacing)
            }
        })
        .fold(0.0_f32, f32::max);
    let line_count = lines.len();
    let placed = resolve_block_placement(paint, &symbol.properties, zoom, vertical_requested);
    let mut layout_scratch = take_layout_scratch();
    layout_scratch.line_scales.resize(line_count, 1.0_f32);
    layout_scratch.line_extras.resize(line_count, 0.0_f32);
    layout_scratch.line_contents.resize(line_count, 24.0_f32);

    Some(Block {
        chars: layout_scratch.chars,
        styles: Vec::new(),
        lines,
        line_scales: layout_scratch.line_scales,
        line_extras: layout_scratch.line_extras,
        line_contents: layout_scratch.line_contents,
        spacing,
        line_height,
        max_line,
        height: line_count as f32 * line_height,
        fractions: placed.fractions,
        justify: placed.justify,
        offset: placed.offset,
        line_offset_y: placed.line_offset_y,
        vertical: vertical_requested,
        shaped: Some(ShapedBlock {
            atlas,
            glyphs: flat_glyphs,
        }),
    })
}

fn wrap_shaped_block_lines(
    raw: &str,
    shaped: &[ShapedGlyph],
    vertical_requested: bool,
    line_placed: bool,
    max_width: f32,
    spacing: f32,
) -> Option<(Vec<ShapedGlyph>, Vec<std::ops::Range<usize>>)> {
    let result = if vertical_requested {
        wrap_vertical_paragraphs(raw, shaped, max_width, spacing)
    } else if line_placed {
        (
            shaped.to_vec(),
            vec![std::ops::Range {
                start: 0,
                end: shaped.len(),
            }],
        )
    } else {
        wrap_shaped_paragraphs(raw, shaped, max_width, spacing)
    };
    (!result.1.is_empty()).then_some(result)
}

pub(in crate::layers::sdf::tessellation) fn unwrapped_shaped_width(
    paint: &SymbolPaint,
    symbol: &CollectedSymbol,
    zoom: f64,
    atlas: &SymbolAtlas,
) -> Option<f32> {
    let raw = paint.raw_label_among(&symbol.properties, zoom, Some(atlas))?;
    let shaped = atlas.shaped_run(&paint.font_stack(), &raw, false)?;
    if shaped.is_empty() {
        return None;
    }
    let spacing = paint.number("text-letter-spacing", &symbol.properties, zoom, 0.0) * 24.0;
    Some(shaped_line_width(shaped, spacing))
}

pub(super) fn place_shaped_line(
    emit: &mut Emitter<'_>,
    block: &Block<'_>,
    shaped: &ShapedBlock<'_>,
    line_index: usize,
    (baseline, content): (f32, f32),
    justify: f32,
) {
    let Some(range) = block.lines.get(line_index) else {
        return;
    };
    let slice = shaped.glyphs.get(range.clone()).unwrap_or(&[]);
    if block.vertical {
        let col_x = block.height * (1.0 - block.fractions[0])
            - (line_index as f32 + 0.5) * block.line_height
            + block.offset[0];
        let mut pen_y = -block.max_line * block.fractions[1] + block.offset[1];
        for (idx, sg) in slice.iter().enumerate() {
            let adv = vertical_advance(sg);
            let key = sg.atlas_key_buf();
            if let Some(entry) = shaped.atlas.face_glyph(key.as_str()) {
                if entry.rect[2] > 0 && entry.rect[3] > 0 {
                    let w = entry.rect[2] as f32;
                    let h = entry.rect[3] as f32;
                    let x = col_x - w * 0.5 + sg.x_offset;
                    let y = pen_y + (adv - h) * 0.5 - sg.y_offset;
                    emit.quad(entry, [x, y, x + w, y + h], pen_y + adv * 0.5);
                }
            }
            let add_spacing = slice
                .get(idx + 1)
                .is_some_and(|next| next.cluster != sg.cluster);
            pen_y += adv + if add_spacing { block.spacing } else { 0.0 };
        }
        return;
    }
    let width = shaped_line_width(slice, block.spacing);
    let mut pen =
        -block.max_line * block.fractions[0] + (block.max_line - width) * justify + block.offset[0];
    for (idx, sg) in slice.iter().enumerate() {
        let key = sg.atlas_key_buf();
        if let Some(entry) = shaped.atlas.face_glyph(key.as_str()) {
            if entry.rect[2] > 0 && entry.rect[3] > 0 {
                let x = pen + entry.metrics[0] + sg.x_offset;
                let y = baseline - (entry.metrics[1] + sg.y_offset) + content - 24.0;
                let bounds = [x, y, x + entry.rect[2] as f32, y + entry.rect[3] as f32];
                emit.quad(entry, bounds, pen + sg.x_advance / 2.0);
            }
        }
        pen += sg.x_advance;
        if let Some(next) = slice.get(idx + 1) {
            pen += gap_spacing(sg, next, block.spacing);
        }
    }
}

fn wrap_shaped_paragraphs(
    raw: &str,
    shaped: &[ShapedGlyph],
    max_width: f32,
    spacing: f32,
) -> (Vec<ShapedGlyph>, Vec<Range<usize>>) {
    let mut out_glyphs = Vec::with_capacity(shaped.len());
    let mut out_lines = Vec::new();
    let mut para_scratch = Vec::new();
    let mut para_start = 0usize;
    let mut cursor = 0usize;

    for part in raw.split('\n') {
        let para_end = para_start + part.len();
        let para_glyphs =
            paragraph_glyphs(shaped, para_start, para_end, &mut cursor, &mut para_scratch);
        para_start = para_end + 1;
        if para_glyphs.is_empty() {
            continue;
        }
        let any_rtl = para_glyphs.iter().any(|sg| sg.rtl);
        if max_width < 0.0 || any_rtl {
            let line_start = out_glyphs.len();
            out_glyphs.extend(para_glyphs.iter().cloned());
            out_lines.push(line_start..out_glyphs.len());
            continue;
        }
        wrap_ltr_paragraph(
            raw,
            para_glyphs,
            max_width,
            spacing,
            &mut out_glyphs,
            &mut out_lines,
        );
    }
    (out_glyphs, out_lines)
}

fn vertical_advance(sg: &ShapedGlyph) -> f32 {
    let adv = sg.y_advance.abs();
    if adv > 0.0 {
        adv
    } else {
        24.0
    }
}

fn shaped_vertical_length(glyphs: &[ShapedGlyph], spacing: f32) -> f32 {
    let mut length = 0.0_f32;
    for (idx, sg) in glyphs.iter().enumerate() {
        length += vertical_advance(sg);
        if glyphs
            .get(idx + 1)
            .is_some_and(|next| next.cluster != sg.cluster)
        {
            length += spacing;
        }
    }
    length
}

fn wrap_vertical_paragraphs(
    raw: &str,
    shaped: &[ShapedGlyph],
    max_width: f32,
    spacing: f32,
) -> (Vec<ShapedGlyph>, Vec<Range<usize>>) {
    let mut out_glyphs = Vec::with_capacity(shaped.len());
    let mut out_lines = Vec::new();
    let mut para_scratch = Vec::new();
    let mut para_start = 0usize;
    let mut cursor = 0usize;
    for raw_para in raw.split('\n') {
        let para_end = para_start + raw_para.len();
        let para_glyphs =
            paragraph_glyphs(shaped, para_start, para_end, &mut cursor, &mut para_scratch);
        para_start = para_end + 1;
        if para_glyphs.is_empty() {
            continue;
        }
        if max_width < 0.0 {
            let start = out_glyphs.len();
            out_glyphs.extend(para_glyphs.iter().cloned());
            out_lines.push(start..out_glyphs.len());
            continue;
        }
        let mut line_start = out_glyphs.len();
        let mut cur_len = 0.0_f32;
        for (i, sg) in para_glyphs.iter().enumerate() {
            let adv = vertical_advance(sg);
            if i > 0 && out_glyphs.len() > line_start && cur_len + spacing + adv > max_width {
                out_lines.push(line_start..out_glyphs.len());
                line_start = out_glyphs.len();
                cur_len = 0.0;
            }
            if out_glyphs.len() > line_start {
                cur_len += spacing;
            }
            out_glyphs.push(sg.clone());
            cur_len += adv;
        }
        if out_glyphs.len() > line_start {
            out_lines.push(line_start..out_glyphs.len());
        }
    }
    (out_glyphs, out_lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_glyph(cluster: u32) -> ShapedGlyph {
        ShapedGlyph {
            glyph_id: cluster,
            face_id: 0,
            x_advance: 10.0,
            y_advance: 0.0,
            x_offset: 0.0,
            y_offset: 0.0,
            cluster,
            rtl: false,
        }
    }

    #[test]
    fn max_width_zero_wraps_every_breakable_word_on_shaped_path() {
        let raw = "one two three";
        let shaped: Vec<ShapedGlyph> = raw
            .char_indices()
            .map(|(byte_idx, _)| fake_glyph(byte_idx as u32))
            .collect();
        let (_glyphs, lines) = wrap_shaped_paragraphs(raw, &shaped, 0.0, 0.0);
        assert_eq!(lines.len(), 3, "each word should wrap onto its own line");
    }

    #[test]
    fn incremental_ltr_wrap_matches_naive_clone_reference() {
        let raw = "  alpha   beta\tgamm\u{0301}a delta  ";
        let mut shaped = Vec::new();
        for (byte_idx, ch) in raw.char_indices() {
            let mut g = fake_glyph(byte_idx as u32);
            if ch == '\u{0301}' {
                g.cluster = (byte_idx - 1) as u32;
                g.x_advance = 0.0;
            }
            shaped.push(g);
        }
        for spacing in [-1.0_f32, 0.0, 2.0] {
            for max_width in [0.0_f32, 60.0, 120.0, 400.0] {
                let (got_glyphs, got_lines) =
                    wrap_shaped_paragraphs(raw, &shaped, max_width, spacing);
                let mut ref_glyphs = Vec::new();
                let mut ref_lines = Vec::new();
                let mut tokens: Vec<(bool, Vec<ShapedGlyph>)> = Vec::new();
                for sg in &shaped {
                    let ws = raw
                        .get(sg.cluster as usize..)
                        .and_then(|s| s.chars().next())
                        .is_some_and(char::is_whitespace);
                    if let Some((_, list)) = tokens.last_mut().filter(|(lw, _)| *lw == ws) {
                        list.push(sg.clone());
                    } else {
                        tokens.push((ws, vec![sg.clone()]));
                    }
                }
                let (mut cur, mut pend) = (Vec::new(), Vec::new());
                for (ws, list) in tokens {
                    if ws {
                        if !cur.is_empty() {
                            pend.extend(list);
                        }
                        continue;
                    }
                    if cur.is_empty() {
                        cur.extend(list);
                        continue;
                    }
                    let mut cand = cur.clone();
                    cand.extend(pend.iter().cloned());
                    cand.extend(list.iter().cloned());
                    if shaped_line_width(&cand, spacing) <= max_width {
                        cur = cand;
                        pend.clear();
                    } else {
                        let start = ref_glyphs.len();
                        ref_glyphs.append(&mut cur);
                        ref_lines.push(start..ref_glyphs.len());
                        pend.clear();
                        cur.extend(list);
                    }
                }
                if !cur.is_empty() {
                    let start = ref_glyphs.len();
                    ref_glyphs.append(&mut cur);
                    ref_lines.push(start..ref_glyphs.len());
                }
                assert_eq!(
                    got_lines, ref_lines,
                    "spacing={spacing} max_width={max_width}"
                );
                assert_eq!(
                    got_glyphs, ref_glyphs,
                    "spacing={spacing} max_width={max_width}"
                );
            }
        }
    }

    #[test]
    fn vertical_shaped_block_lays_out_top_to_bottom_columns() {
        let mut atlas = SymbolAtlas::default();
        let entry = crate::sdf::assets::AtlasEntry {
            rect: [0, 0, 20, 20],
            metrics: [0.0, 17.0, 24.0, 1.0],
            kind: 0,
            stretch: None,
        };
        let glyphs = vec![
            ShapedGlyph {
                face_id: 1,
                glyph_id: 10,
                cluster: 0,
                x_advance: 0.0,
                y_advance: -24.0,
                x_offset: 0.0,
                y_offset: 0.0,
                rtl: false,
            },
            ShapedGlyph {
                face_id: 1,
                glyph_id: 11,
                cluster: 3,
                x_advance: 0.0,
                y_advance: -24.0,
                x_offset: 0.0,
                y_offset: 0.0,
                rtl: false,
            },
        ];
        for g in &glyphs {
            atlas.face_glyphs.insert(g.atlas_key(), entry.clone());
        }
        atlas
            .vertical_shaped_runs
            .entry("VertFont".to_owned())
            .or_default()
            .insert("一二".to_owned(), glyphs);

        let paint: SymbolPaint = serde_json::from_value(serde_json::json!({
            "text-field": "一二",
            "text-font": ["VertFont"],
            "text-writing-mode": ["vertical"]
        }))
        .unwrap_or_default();
        let symbol = CollectedSymbol {
            anchor: geo_types::Point::new(0.0, 0.0),
            properties: Default::default(),
            angle: 0.0,
            line: None,
            vertical: Some(true),
            source: Default::default(),
            fallback: false,
            repeat_key: None,
            polygon: None,
        };
        let block = build_shaped_block(&symbol, &paint, 5.0, &atlas);
        assert!(block.is_some(), "vertical shaped block should build");
        let block = block.unwrap_or_else(|| unreachable!());
        assert!(block.vertical);
        assert_eq!(block.lines.len(), 1);
        assert_eq!(block.max_line, 48.0);
    }
}
