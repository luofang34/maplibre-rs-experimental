//! Line wrapping and glyph metrics around a symbol anchor.
use std::ops::Range;

use lyon::tessellation::VertexBuffers;
use smallvec::SmallVec;

mod bidirectional;
mod extents;
mod scratch;
mod shaped;
mod styles;
mod vertical;

pub(super) use extents::{
    both_orientations, extent_from_block, layout_extent_from_block, unwrapped_width,
    variable_shifts_from_block,
};
use styles::{char_styles, line_width, CharStyle};

use super::{
    line::line_break::wrap,
    text_offset::{
        anchor_fractions, quad, resolve_block_placement, variable_anchors, CollectedSymbol,
    },
};
use crate::{
    render::shaders::ShaderSymbolVertex,
    sdf::assets::{AtlasEntry, SymbolAtlas},
    style::{expression::FeatureProperties, layer::SymbolPaint},
};

/// Index range of glyphs a `format` section colours, with the colour.
pub(super) type TextColorRun = (Range<usize>, [f32; 4]);

/// The wrapped lines of a label and where they sit around the anchor, in layout pixels.
pub(super) struct Block<'a> {
    chars: Vec<char>,
    styles: Vec<CharStyle<'a>>,
    lines: Vec<Range<usize>>,
    /// The largest scale of any character in each line, which sets the line's height.
    line_scales: Vec<f32>,
    /// How far each line grows past its height to hold an image taller than its em box.
    line_extras: Vec<f32>,
    /// The height of the content of each line: its em box, or its tallest image.
    line_contents: Vec<f32>,
    spacing: f32,
    line_height: f32,
    max_line: f32,
    height: f32,
    fractions: [f32; 2],
    justify: f32,
    offset: [f32; 2],
    /// Perpendicular `text-offset[1]` extracted for line-placed labels so placement offsets the
    /// polyline instead of pushing individual glyphs off the centerline in the vertex shader.
    pub(super) line_offset_y: f32,
    /// Whether the label is written top to bottom.
    pub(super) vertical: bool,
    pub(super) shaped: Option<shaped::ShapedBlock<'a>>,
}

/// Fills reusable vectors with per-line max scale, image extra height, and content height.
fn fill_line_sizes(
    styles: &[CharStyle<'_>],
    lines: &[Range<usize>],
    vertical: bool,
    scratch: &mut scratch::TextLayoutScratch,
) {
    scratch.line_scales.clear();
    scratch.line_extras.clear();
    scratch.line_contents.clear();
    scratch.line_scales.reserve(lines.len());
    scratch.line_extras.reserve(lines.len());
    scratch.line_contents.reserve(lines.len());
    for line in lines {
        let slice = styles.get(line.clone()).unwrap_or(&[]);
        let mut largest = 1.0_f32;
        let mut tallest_image = 0.0_f32;
        for style in slice {
            largest = largest.max(style.scale);
            if let Some((_, size, _)) = style.image {
                let dim = if vertical { size[0] } else { size[1] };
                tallest_image = tallest_image.max(dim);
            }
        }
        let em = largest * 24.0;
        scratch.line_scales.push(largest);
        scratch.line_contents.push(em.max(tallest_image));
        scratch.line_extras.push((tallest_image - em).max(0.0));
    }
}

pub(super) fn block<'a>(
    symbol: &CollectedSymbol,
    paint: &SymbolPaint,
    zoom: f64,
    atlas: &'a SymbolAtlas,
) -> Option<Block<'a>> {
    if let Some(shaped_block) = shaped::build_shaped_block(symbol, paint, zoom, atlas) {
        return Some(shaped_block);
    }
    let text = paint.label_among(&symbol.properties, zoom, Some(atlas))?;
    let mut layout_scratch = scratch::take_layout_scratch();
    layout_scratch.chars.extend(text.chars());
    let mut styles = char_styles(paint, symbol, zoom, atlas, layout_scratch.chars.len())?;
    let spacing = paint.number("text-letter-spacing", &symbol.properties, zoom, 0.0) * 24.0;
    let max_width = paint.number("text-max-width", &symbol.properties, zoom, 10.0) * 24.0;
    let mut lines = std::mem::take(&mut layout_scratch.lines);
    lines = wrap_and_reorder_lines(
        paint,
        spacing,
        max_width,
        &mut layout_scratch.chars,
        &mut styles,
        lines,
    );
    let line_height = paint.number("text-line-height", &symbol.properties, zoom, 1.2) * 24.0;
    let vertical = !super::is_line_placed(paint)
        && symbol
            .vertical
            .unwrap_or_else(|| vertical::prefers_vertical(paint))
        && vertical::allows_vertical_writing(&layout_scratch.chars);
    let max_line = lines
        .iter()
        .map(|line| {
            if vertical {
                vertical::line_length(&layout_scratch.chars, &styles, line.clone(), spacing)
            } else {
                line_width(&layout_scratch.chars, &styles, line.clone(), spacing)
            }
        })
        .fold(0.0, f32::max);
    fill_line_sizes(&styles, &lines, vertical, &mut layout_scratch);
    let height = layout_scratch.line_scales.iter().sum::<f32>() * line_height
        + layout_scratch.line_extras.iter().sum::<f32>();
    let mut placed = resolve_block_placement(paint, &symbol.properties, zoom, vertical);
    if vertical && !placed.anchors.is_empty() {
        let shift = vertical::anchor_shift(&placed.anchor, [height, max_line], placed.offset);
        placed.fractions = [0.5, 0.5];
        placed.offset = [shift[1], -shift[0]];
    }
    Some(Block {
        height,
        chars: layout_scratch.chars,
        styles,
        lines,
        line_scales: layout_scratch.line_scales,
        line_extras: layout_scratch.line_extras,
        line_contents: layout_scratch.line_contents,
        spacing,
        line_height,
        max_line,
        fractions: placed.fractions,
        justify: placed.justify,
        offset: placed.offset,
        line_offset_y: placed.line_offset_y,
        vertical,
        shaped: None,
    })
}

fn wrap_and_reorder_lines(
    paint: &SymbolPaint,
    spacing: f32,
    max_width: f32,
    chars: &mut Vec<char>,
    styles: &mut Vec<CharStyle<'_>>,
    mut lines: Vec<Range<usize>>,
) -> Vec<Range<usize>> {
    // Text along a line runs the whole line: it is never wrapped.
    lines.clear();
    let wrapped = if super::is_line_placed(paint) {
        lines.push(0..chars.len());
        lines
    } else {
        bidirectional::split_paragraphs(
            chars,
            wrap(chars, max_width, &|index| {
                let Some(&ch) = chars.get(index) else {
                    return 0.0;
                };
                if bidirectional::is_bidi_control(ch) {
                    0.0
                } else {
                    styles
                        .get(index)
                        .map_or(0.0, |style| style.advance(ch) + spacing)
                }
            }),
        )
    };
    bidirectional::reorder_and_strip_controls(chars, styles, wrapped)
}

/// The glyph quads of a label, and for text along a line the centre of each glyph; text that
/// justifies differently for each of its variable anchors is laid out once per justification.
pub(super) struct Laid {
    pub centres: Vec<f32>,
    /// The size of each glyph at `centres` that is an image, in layout pixels at the 24-pixel
    /// em; zero for a text glyph.
    pub image_sizes: Vec<[f32; 2]>,
    /// Index range of each justification's glyphs; empty when the text has just one.
    pub sets: Vec<std::ops::Range<usize>>,
    /// Which of `sets` each variable anchor shows.
    pub anchor_sets: Vec<u8>,
    /// Index ranges of glyphs whose section gives them a colour of their own.
    pub colors: Vec<TextColorRun>,
}

/// The justifications the label lays out, one per distinct value its anchors call for under
/// `text-justify: auto`, and the one each anchor takes.
fn justifications(
    paint: &SymbolPaint,
    block_justify: f32,
    properties: &FeatureProperties,
    zoom: f64,
) -> (SmallVec<[f32; 4]>, SmallVec<[u8; 8]>) {
    let anchors = variable_anchors(paint);
    let auto = paint.text("text-justify", properties, zoom).as_deref() == Some("auto");
    if !auto || anchors.len() < 2 {
        return (smallvec::smallvec![block_justify], SmallVec::new());
    }
    let mut values: SmallVec<[f32; 4]> = SmallVec::new();
    let mut taken: SmallVec<[u8; 8]> = SmallVec::with_capacity(anchors.len());
    for anchor in &anchors {
        let value = anchor_fractions(anchor)[0];
        let at = values.iter().position(|v| *v == value).unwrap_or_else(|| {
            values.push(value);
            values.len() - 1
        });
        taken.push(at as u8);
    }
    (values, taken)
}

#[cfg(test)]
pub(super) fn append(
    symbol: &CollectedSymbol,
    paint: &SymbolPaint,
    zoom: f64,
    atlas: &SymbolAtlas,
    buffer: &mut VertexBuffers<ShaderSymbolVertex, u32>,
) -> Laid {
    let block = block(symbol, paint, zoom, atlas);
    append_block(symbol, paint, zoom, block.as_ref(), buffer)
}

pub(super) fn append_block(
    symbol: &CollectedSymbol,
    paint: &SymbolPaint,
    zoom: f64,
    block: Option<&Block<'_>>,
    buffer: &mut VertexBuffers<ShaderSymbolVertex, u32>,
) -> Laid {
    let mut laid = Laid {
        centres: Vec::new(),
        image_sizes: Vec::new(),
        sets: Vec::new(),
        anchor_sets: Vec::new(),
        colors: Vec::new(),
    };
    let Some(block) = block else {
        return laid;
    };
    let (values, anchor_sets) = justifications(paint, block.justify, &symbol.properties, zoom);
    if values.len() > 1 {
        laid.sets.reserve(values.len());
    }
    for justify in &values {
        let start = buffer.indices.len();
        glyph_pass_into(symbol, paint, zoom, block, *justify, buffer, &mut laid);
        if values.len() > 1 {
            laid.sets.push(start..buffer.indices.len());
        }
    }
    if values.len() > 1 {
        laid.anchor_sets = anchor_sets.into_vec();
    }
    laid
}

/// Where the quads of one label go and what they have recorded.
struct Emitter<'a> {
    buffer: &'a mut VertexBuffers<ShaderSymbolVertex, u32>,
    anchor: geo_types::Point<f64>,
    elevation: f32,
    angle: f32,
    rotation: f32,
    /// Whether each quad is placed by its centre along a line.
    along_line: bool,
    centres: Vec<f32>,
    image_sizes: Vec<[f32; 2]>,
    colors: Vec<TextColorRun>,
}

impl Emitter<'_> {
    /// Adds the quad of `entry` at `bounds`, placed along a line by the `centre` of its advance.
    fn quad(&mut self, entry: &AtlasEntry, bounds: [f32; 4], centre: f32) {
        quad(
            self.buffer,
            self.anchor,
            bounds,
            entry,
            self.elevation,
            self.angle,
            self.rotation,
        );
        if self.along_line {
            // The vertex carries where the centre lies in the straight layout, in 1/32 pixel.
            let first = self.buffer.vertices.len().saturating_sub(4);
            if let Some(vertices) = self.buffer.vertices.get_mut(first..) {
                for vertex in vertices {
                    vertex.set_line_centre_q5((centre * 32.0).round() as i32);
                }
            }
            self.centres.push(centre);
            // An image in the text collides by its own size; a glyph by the text size.
            self.image_sizes.push(if entry.kind == 3 {
                [bounds[2] - bounds[0], bounds[3] - bounds[1]]
            } else {
                [0.0; 2]
            });
        }
    }

    /// Adds the quad of `entry` at `bounds`, turned about the anchor by `rotation` instead of the
    /// label's own.
    fn quad_rotated(&mut self, entry: &AtlasEntry, bounds: [f32; 4], rotation: f32) {
        quad(
            self.buffer,
            self.anchor,
            bounds,
            entry,
            self.elevation,
            self.angle,
            rotation,
        );
    }

    /// Notes that the glyphs added since `first_index` have a colour of their own.
    fn colour(&mut self, first_index: usize, color: [f32; 4]) {
        let end = self.buffer.indices.len();
        match self.colors.last_mut() {
            Some((range, last)) if *last == color && range.end == first_index => range.end = end,
            _ => self.colors.push((first_index..end, color)),
        }
    }
}

/// Adds the quads of the characters `line` holds, the first at `pen` on the line's `baseline`
/// with the line's `content` height.
fn place_line(
    emit: &mut Emitter<'_>,
    block: &Block<'_>,
    line: Range<usize>,
    (baseline, content): (f32, f32),
    mut pen: f32,
) {
    for (style, &ch) in block
        .styles
        .get(line.clone())
        .into_iter()
        .flatten()
        .zip(block.chars.get(line).into_iter().flatten())
    {
        if let Some((entry, size, hang)) = style.image {
            // An image sits on the bottom of the line's content.
            let (x, y) = (pen + hang[0], baseline + content - size[1] + hang[1]);
            let entry = AtlasEntry {
                kind: 3,
                ..entry.clone()
            };
            emit.quad(
                &entry,
                [x, y, x + size[0], y + size[1]],
                pen + size[0] / 2.0,
            );
            pen += size[0] + block.spacing;
            continue;
        }
        let Some(glyph) = style.glyphs.get(&(ch as u32)) else {
            continue;
        };
        let scale = style.scale;
        if glyph.rect[2] > 0 && glyph.rect[3] > 0 {
            // Smaller glyphs of a line sit on its bottom, where the largest one does.
            let x = pen + glyph.metrics[0] * scale;
            let y = baseline - glyph.metrics[1] * scale + content - scale * 24.0;
            let first_index = emit.buffer.indices.len();
            let bounds = [
                x,
                y,
                x + glyph.rect[2] as f32 * scale,
                y + glyph.rect[3] as f32 * scale,
            ];
            emit.quad(glyph, bounds, pen + glyph.metrics[2] * scale / 2.0);
            if let Some(color) = style.color {
                emit.colour(first_index, color);
            }
        }
        pen += glyph.metrics[2] * scale + block.spacing;
    }
}

fn build_glyph_emitter<'a>(
    symbol: &CollectedSymbol,
    paint: &SymbolPaint,
    zoom: f64,
    buffer: &'a mut VertexBuffers<ShaderSymbolVertex, u32>,
    laid: &mut Laid,
) -> Emitter<'a> {
    let shift = crate::sdf::translation::tile_translation(paint, "text", zoom);
    Emitter {
        buffer,
        anchor: geo_types::Point::new(symbol.anchor.x() + shift[0], symbol.anchor.y() + shift[1]),
        elevation: if paint.uses_shared_height() {
            0.0
        } else {
            paint.height_offset("text", &symbol.properties, zoom)
        },
        angle: symbol.angle,
        rotation: paint
            .number("text-rotate", &symbol.properties, zoom, 0.0)
            .to_radians(),
        along_line: symbol.line.is_some() && crate::sdf::paint::text_follows_line(paint, zoom),
        centres: std::mem::take(&mut laid.centres),
        image_sizes: std::mem::take(&mut laid.image_sizes),
        colors: std::mem::take(&mut laid.colors),
    }
}

fn glyph_pass_into(
    symbol: &CollectedSymbol,
    paint: &SymbolPaint,
    zoom: f64,
    block: &Block<'_>,
    justify: f32,
    buffer: &mut VertexBuffers<ShaderSymbolVertex, u32>,
    laid: &mut Laid,
) {
    let mut emit = build_glyph_emitter(symbol, paint, zoom, buffer, laid);
    let half_leading = (block.line_height - 24.0) / 2.0;
    let grown = block.line_extras.iter().any(|extra| *extra > 0.0);
    let mut line_top = 0.0;
    for (index, line) in block.lines.iter().enumerate() {
        let (Some(&largest), Some(&extra), Some(&content)) = (
            block.line_scales.get(index),
            block.line_extras.get(index),
            block.line_contents.get(index),
        ) else {
            continue;
        };
        let leading = if grown {
            0.0
        } else {
            half_leading * largest - 5.0
        };
        let baseline = -block.height * block.fractions[1] + leading + line_top + block.offset[1];
        line_top += block.line_height * largest + extra;
        if let Some(shaped_block) = &block.shaped {
            shaped::place_shaped_line(
                &mut emit,
                block,
                shaped_block,
                index,
                (baseline, content),
                justify,
            );
            continue;
        }
        let width = line_width(&block.chars, &block.styles, line.clone(), block.spacing);
        let pen = -block.max_line * block.fractions[0]
            + (block.max_line - width) * justify
            + block.offset[0];
        if block.vertical {
            let placed = vertical::VerticalLine {
                baseline,
                largest,
                extra,
                content,
                pen,
            };
            vertical::place_line(
                &mut emit,
                (&block.chars, &block.styles, block.spacing),
                line.clone(),
                &placed,
            );
        } else {
            place_line(&mut emit, block, line.clone(), (baseline, content), pen);
        }
    }
    laid.centres = emit.centres;
    laid.image_sizes = emit.image_sizes;
    laid.colors = emit.colors;
}

#[cfg(test)]
#[path = "text_layout/tests.rs"]
mod tests;
