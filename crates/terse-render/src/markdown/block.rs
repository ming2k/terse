//! Per-block Markdown geometry, incremental layout key, and GPU painting
//! primitives shared by both read-only [`crate::MarkdownView`] and live
//! editors.

use std::ops::Range;

use magimark::block::{BlockKind, BlockShape, band_text};
use magimark::projection::{Chrome, Head, Projection, Slot};
use magimark::span::SpanKind;
use optics_gfx::{CornerRadii, Encoder};

use crate::canvas::draw_image_rrect;
use crate::color::Rgba;
use crate::image::{ImageResolver, ImageState, VisibleImage};
use crate::layout::VisualLine;
use crate::markdown::math::{LaidMath, paint_math_preview};
use crate::markdown::runs::{
    DrawItem, RunInk, bare_backtick_y_offset, line_visual_width, scaffold_style, syntax_color,
};
use crate::markdown::table::{LaidTable, paint_table};
use crate::style::{self, BODY_WEIGHT, DocumentStyle};
use crate::text::{InkEdges, Style, TextEngine, style as text_style, style_mono};
use crate::theme::DocumentTheme;

/// Per-level list/quote indent step.
pub const NEST_INDENT: f32 = 18.0;
const QUOTE_BAR_W: f32 = 3.0;
/// Minimum breathing room between an ornament and the first glyph, in em.
const MARKER_GAP_EM: f32 = 0.30;
/// Code block inner padding / corner radius.
pub const CODE_PAD_H: f32 = 14.0;
const CODE_RADIUS: f32 = 6.0;
/// Minimum target size for the native action in the code header.
pub const COPY_SIZE: f32 = 24.0;
/// Inline image preview geometry constants.
const IMAGE_RADIUS: f32 = 6.0;
pub const IMAGE_MAX_H: f32 = 360.0;
const IMAGE_PLACEHOLDER_W: f32 = 320.0;
const IMAGE_PLACEHOLDER_H: f32 = 180.0;
/// Keep a constant visual weight across a line: one device column through
/// 2×, two on a 3× display.
const CARET_WIDTH: f32 = 2.0 / 3.0;
/// Highlight a selected separator with a short space at the painted row edge.
const SELECTED_BREAK_EM: f32 = 0.36;

/// Identify the exact row that owns the insertion point, including the
/// selected side of a soft wrap. Byte offsets are local to the projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaretTarget {
    Empty,
    Marker(usize),
    Line { index: usize, byte: usize },
}

/// The insertion axis in logical pixels. Movement, scrolling and IME
/// positioning use this geometry even during the hidden blink phase.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretAnchor {
    pub target: CaretTarget,
    pub x: f32,
    pub y: f32,
    pub h: f32,
}

impl CaretAnchor {
    pub fn in_row(target: CaretTarget, x: f32, top: f32, row_h: f32, font_size: f32) -> Self {
        let h = (font_size * 1.24).min(row_h);
        Self {
            target,
            x,
            y: top + (row_h - h) * 0.5,
            h,
        }
    }

    /// Centre a slim, scale-dependent stroke on the axis. Round the width
    /// first so odd device widths have half-pixel centres and even widths
    /// have integral centres.
    pub fn stroke(self, scale: f32, ink: InkEdges) -> (f32, f32, f32, f32) {
        let width = (scale * CARET_WIDTH).round().max(1.0);
        let nominal = self.x * scale - width * 0.5;
        let mut left = nominal.round();
        if let (Some(l), Some(r)) = (ink.left, ink.right) {
            let before = left - (l * scale).round();
            let after = (r * scale).round() - left - width;
            // Each device pixel of motion trades one column of margin
            // for another. Truncate to prefer the insertion axis on ties
            // and stay within half a logical pixel before rounding.
            let shift = ((after - before) * 0.5).trunc();
            left = (left + shift).clamp(
                (nominal - 0.5 * scale).round(),
                (nominal + 0.5 * scale).round(),
            );
        }
        let top = (self.y * scale).round();
        let height = (self.h * scale).round().max(1.0);
        (left / scale, top / scale, width / scale, height / scale)
    }

    pub fn paint(self, encoder: &mut Encoder, theme: DocumentTheme, scale: f32, ink: InkEdges) {
        let (x, y, w, h) = self.stroke(scale, ink);
        encoder.fill_rect(x, y, w, h, theme.caret.to_packed());
    }
}

/// Optional per-block selection state supplied by an interactive editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSelection {
    /// Ordered block-local source byte range (`lo..hi`; empty = collapsed caret).
    pub range: Range<usize>,
    /// True when the trailing newline boundary after this block is selected.
    pub includes_boundary: bool,
    /// True when painting an active IME composition underline instead of a selection fill.
    pub composing: bool,
}

/// Optional per-block interactive paint overlay (empty for read-only rendering).
#[derive(Debug, Clone, Default)]
pub struct BlockOverlay {
    /// `Some(_)` when the block is focused or intersects the selection; `None` when unfocused.
    pub selection: Option<BlockSelection>,
    /// Caret anchor in viewport-local coordinates when the caret is visible on this block.
    pub caret: Option<CaretAnchor>,
}

/// One laid inline image preview box inside a [`LaidBlock`].
#[derive(Debug, Clone)]
pub struct LaidImage {
    pub uri: String,
    /// Source byte range of the `![alt](uri)` atom for click-to-focus.
    pub span: Range<usize>,
    /// Trimmed alt text from `![alt](uri)` for fallback error labels.
    pub alt: String,
    pub y_off: f32,
    pub w: f32,
    pub h: f32,
}

/// Source advance determines caret coordinates. Structural space keeps
/// nested list ornaments clear of their enclosing quote bars and indentation.
#[derive(Debug, Clone, Copy, Default)]
pub struct PrefixWidths {
    pub source: f32,
    pub required: f32,
}

/// The horizontal geometry of one block in viewport space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockColumns {
    pub indent_x: f32,
    pub text_x: f32,
    pub avail: f32,
}

/// The inputs a single block's layout is a pure function of (`[INV-BLOCK-12]`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BlockKey {
    pub src: String,
    pub sel: Option<(usize, usize)>,
    pub slot_w: f32,
    pub text_x: f32,
    pub avail: f32,
    pub body_px: f32,
    pub scale: f32,
    pub images: Vec<(String, ImageLayout)>,
}

/// Unhandled URIs display alt text. A handled URI with pending dimensions
/// already needs a preview box, so these states must have different keys.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ImageLayout {
    AltText,
    Preview(Option<(u32, u32)>),
}

impl ImageLayout {
    pub(super) fn resolve(images: &dyn ImageResolver, uri: &str) -> Self {
        if images.handles_uri(uri) {
            Self::Preview(images.dimensions(uri))
        } else {
            Self::AltText
        }
    }
}

impl BlockKey {
    pub(super) fn images_match(&self, images: &dyn ImageResolver) -> bool {
        self.images
            .iter()
            .all(|(uri, layout)| ImageLayout::resolve(images, uri) == *layout)
    }
}

/// One laid-out Markdown block: vertical origin, total height, columns, cached
/// marker width, wrapped visual lines, projection, and optional unfocused rich
/// previews (images, GFM tables, display math).
#[derive(Debug, Clone)]
pub struct LaidBlock {
    pub(crate) id: u64,
    pub(crate) y: f32,
    pub(crate) h: f32,
    pub(crate) indent_x: f32,
    pub(crate) text_x: f32,
    pub(crate) own_marker_w: PrefixWidths,
    pub(crate) slot_src: Range<usize>,
    pub(crate) marker: String,
    pub(crate) band_h: f32,
    pub(crate) lines: Vec<VisualLine>,
    pub(crate) collapse_empty_text: bool,
    pub(crate) runs: Vec<DrawItem>,
    pub(crate) size: f32,
    pub(crate) proj: Projection,
    pub(crate) images: Vec<LaidImage>,
    pub(crate) table: Option<LaidTable>,
    pub(crate) math_preview: Option<LaidMath>,
    pub(super) key: BlockKey,
}

impl LaidBlock {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn y(&self) -> f32 {
        self.y
    }

    pub fn height(&self) -> f32 {
        self.h
    }

    pub fn indent_x(&self) -> f32 {
        self.indent_x
    }

    pub fn text_x(&self) -> f32 {
        self.text_x
    }

    pub fn band_height(&self) -> f32 {
        self.band_h
    }

    pub fn font_size(&self) -> f32 {
        self.size
    }

    pub fn body_px(&self) -> f32 {
        self.key.body_px
    }

    pub fn scale(&self) -> f32 {
        self.key.scale
    }

    /// True when two laid blocks were derived from identical layout inputs.
    pub fn has_same_layout_inputs(&self, other: &Self) -> bool {
        self.key == other.key
    }

    pub fn avail(&self) -> f32 {
        self.key.avail
    }

    pub fn source(&self) -> &str {
        &self.key.src
    }

    pub fn projection(&self) -> &Projection {
        &self.proj
    }

    pub fn lines(&self) -> &[VisualLine] {
        &self.lines
    }

    pub fn runs(&self) -> &[DrawItem] {
        &self.runs
    }

    pub fn images(&self) -> &[LaidImage] {
        &self.images
    }

    pub fn table(&self) -> Option<&LaidTable> {
        self.table.as_ref()
    }

    pub fn math_preview(&self) -> Option<&LaidMath> {
        self.math_preview.as_ref()
    }

    pub fn collapse_empty_text(&self) -> bool {
        self.collapse_empty_text
    }

    pub fn marker(&self) -> &str {
        &self.marker
    }

    pub fn prefix_x(&self) -> f32 {
        self.text_x - self.own_marker_w.source
    }

    pub fn first_line_height(&self) -> f32 {
        self.lines.first().map(|l| l.height).unwrap_or(self.h)
    }

    pub fn to_layout_caret(&self, doc_offset: usize) -> usize {
        self.proj.to_display(doc_offset)
    }

    pub fn to_doc(&self, disp_offset: usize) -> usize {
        self.proj.to_doc(disp_offset)
    }

    pub fn marker_width(&self, engine: &TextEngine) -> f32 {
        if self.marker.is_empty() {
            return 0.0;
        }
        let st = self.marker_style(Rgba::hex(0));
        engine.shaper().measure(&self.marker, &st).width
    }

    pub fn is_in_band(&self, offset: usize) -> bool {
        if self.band_h <= 0.0 {
            return false;
        }
        let head = self.proj.shape.head();
        if self.proj.shape.has_body_newline(&self.key.src) {
            offset >= head.start && offset < head.end
        } else {
            offset >= head.start && offset <= head.end
        }
    }

    pub fn band_byte_for_goal(&self, engine: &TextEngine, goal_x: f32) -> usize {
        let text = band_text(&self.key.src[self.proj.shape.head()]);
        let st = self.marker_style(Rgba::hex(0));
        engine
            .caret_byte(text, (goal_x - self.prefix_x()).max(0.0), &st)
            .min(text.len())
    }

    pub fn line_byte(&self, engine: &TextEngine, line: usize, x: f32) -> usize {
        if line == 0 && x < 0.0 && self.proj.slot() == Slot::Gutter {
            let head = self.proj.shape.head();
            let st = self.marker_style(Rgba::hex(0));
            return engine.caret_byte(
                &self.key.src[head],
                (x + self.own_marker_w.source).max(0.0),
                &st,
            );
        }
        self.to_doc(self.lines[line].caret_byte(engine.shaper(), &self.proj.text, x))
    }

    pub fn caret_line(&self, disp_offset: usize, upstream: bool) -> usize {
        let i = self
            .lines
            .partition_point(|l| l.hi < disp_offset)
            .min(self.lines.len().saturating_sub(1));
        if !upstream && self.lines.get(i + 1).is_some_and(|l| l.lo == disp_offset) {
            i + 1
        } else {
            i
        }
    }

    pub fn slot_x(&self, engine: &TextEngine, offset: usize) -> Option<(f32, usize)> {
        let head = self.proj.shape.head();
        if self.proj.head().outside_flow().is_none() || offset < head.start {
            return None;
        }
        let inside = if self.proj.slot() == Slot::Gutter
            || self.proj.shape.has_body_newline(&self.key.src)
        {
            offset < head.end
        } else {
            offset <= head.end
        };
        if !inside {
            return None;
        }
        let st = self.marker_style(Rgba::hex(0));
        let rel = (offset.clamp(self.slot_src.start, self.slot_src.end) - self.slot_src.start)
            .min(self.marker.len());
        Some((
            self.prefix_x() + engine.caret_x(&self.marker, rel, &st),
            rel,
        ))
    }

    pub fn slot_byte(&self, engine: &TextEngine, x: f32) -> Option<usize> {
        self.proj.head().outside_flow()?;
        (x <= self.prefix_x() + self.marker_width(engine))
            .then(|| self.band_byte_for_goal(engine, x))
    }

    /// Compute the document-space caret anchor for `offset` inside this block.
    pub fn caret_anchor_for(
        &self,
        engine: &TextEngine,
        offset: usize,
        upstream: bool,
    ) -> Option<CaretAnchor> {
        if let Some((x, byte)) = self.slot_x(engine, offset) {
            let (line_h, size) = if self.band_h > 0.0 {
                (self.band_h, style::fence_size(self.size))
            } else {
                (self.first_line_height(), self.size)
            };
            return Some(CaretAnchor::in_row(
                CaretTarget::Marker(byte),
                x,
                self.y,
                line_h,
                size,
            ));
        }
        if self.lines.is_empty() {
            return Some(CaretAnchor::in_row(
                CaretTarget::Empty,
                self.text_x,
                self.y,
                self.h,
                self.size,
            ));
        }
        let byte = self.to_layout_caret(offset);
        let line = self.caret_line(byte, upstream);
        let row = self.lines.get(line)?;
        let is_fence_row = row
            .pieces
            .first()
            .is_some_and(|p| self.runs[p.style_index].ink == RunInk::Fence);
        let size = if is_fence_row {
            style::fence_size(self.size)
        } else {
            self.size
        };
        let base = row.caret_x(engine.shaper(), &self.proj.text, byte);
        Some(CaretAnchor::in_row(
            CaretTarget::Line { index: line, byte },
            self.text_x + base,
            self.y + self.band_h + row.top,
            row.height,
            size,
        ))
    }

    /// Land inside this block when entering vertically from above or below at
    /// viewport horizontal coordinate `goal_x`. Returns `(source_offset, upstream)`.
    pub fn enter_at_x(&self, engine: &TextEngine, from_below: bool, goal_x: f32) -> (usize, bool) {
        if let Some(table) = &self.table {
            let off = table
                .enter_offset(engine, from_below, goal_x - self.text_x)
                .unwrap_or(if from_below { self.key.src.len() } else { 0 });
            return (off, false);
        }

        if self.math_preview.is_some() {
            let off = if from_below { self.key.src.len() } else { 0 };
            return (off, false);
        }

        if self.collapse_empty_text {
            let off = self
                .images
                .first()
                .map_or(0, |img| img.span.end.min(self.key.src.len()));
            return (off, false);
        }

        if !from_below && self.band_h > 0.0 {
            return (self.band_byte_for_goal(engine, goal_x), false);
        }

        if self.lines.is_empty() {
            return (0, false);
        }

        let target_line_idx = if from_below { self.lines.len() - 1 } else { 0 };
        let byte = self.line_byte(engine, target_line_idx, goal_x - self.text_x);
        let upstream = self.to_layout_caret(byte) == self.lines[target_line_idx].hi;
        (byte, upstream)
    }

    /// Checkbox hit rect in document coordinates when this block shows a
    /// concealed task checkbox (`Chrome::Unchecked` / `Chrome::Checked`).
    pub fn checkbox_doc_rect(&self) -> Option<(f32, f32, f32, f32)> {
        match self.proj.chrome() {
            Some(Chrome::Unchecked | Chrome::Checked) => {
                let first_lh = self.first_line_height();
                let first_mid = self.y + self.band_h + first_lh * 0.5;
                let size = (self.size * 0.82).clamp(12.0, 18.0);
                let bx = self.text_x - self.size * MARKER_GAP_EM - size;
                let by = first_mid - size * 0.5;
                Some((bx, by, size, size))
            }
            _ => None,
        }
    }

    /// Map a document-space point `(x, doc_y)` inside this block to
    /// `(source_offset, upstream)`.
    pub(crate) fn hit_doc_point(&self, engine: &TextEngine, x: f32, doc_y: f32) -> (usize, bool) {
        if let Some(table) = &self.table {
            let off = table
                .hit_offset(engine, x - self.text_x, doc_y - self.y)
                .unwrap_or(0);
            return (off, false);
        }

        if self.math_preview.is_some() {
            let off = self.proj.shape.content.start.min(self.key.src.len());
            return (off, false);
        }

        let rel_y = doc_y - self.y;
        for img in &self.images {
            if rel_y >= img.y_off && rel_y <= img.y_off + img.h {
                let target = if x < self.text_x + img.w * 0.5 {
                    img.span.start
                } else {
                    img.span.end
                };
                return (target.min(self.key.src.len()), false);
            }
        }

        if self.lines.is_empty() {
            return (0, false);
        }

        if self.band_h > 0.0 && doc_y < self.y + self.band_h {
            let head = self.proj.shape.head();
            let off = self.slot_byte(engine, x).unwrap_or(if x >= self.text_x {
                band_text(&self.key.src[head.clone()]).len()
            } else {
                head.start
            });
            return (off, false);
        }

        let ly = (doc_y - self.y - self.band_h).max(0.0);
        let line_idx = self
            .lines
            .partition_point(|l| l.top + l.height <= ly)
            .min(self.lines.len() - 1);
        let byte = self.line_byte(engine, line_idx, x - self.text_x);
        (byte, self.to_layout_caret(byte) == self.lines[line_idx].hi)
    }

    pub(crate) fn hit_doc_link(&self, engine: &TextEngine, x: f32, doc_y: f32) -> Option<String> {
        if doc_y < self.y || doc_y > self.y + self.h {
            return None;
        }
        if let Some(table) = &self.table {
            return table.hit_link(engine, x - self.text_x, doc_y - self.y);
        }
        if self.lines.is_empty() || self.collapse_empty_text || self.math_preview.is_some() {
            return None;
        }
        if self.band_h > 0.0 && doc_y < self.y + self.band_h {
            return None;
        }
        let ly = doc_y - self.y - self.band_h;
        if ly < 0.0 {
            return None;
        }
        let line_idx = self.lines.partition_point(|l| l.top + l.height <= ly);
        let line = self.lines.get(line_idx)?;
        if ly > line.top + line.height {
            return None;
        }
        let rel_x = x - self.text_x;
        let line_w = line_visual_width(line);
        if rel_x < 0.0 || rel_x > line_w {
            return None;
        }
        let disp = line.caret_byte(engine.shaper(), &self.proj.text, rel_x);
        let doc_off = self.to_doc(disp);
        self.proj.link_at(doc_off).and_then(|s| s.url.clone())
    }

    pub fn selected_break(&self, row: usize, sel: &BlockSelection) -> bool {
        let end = self.lines[row].hi;
        if let Some(next) = self.lines.get(row + 1) {
            end < next.lo
                && self.to_layout_caret(sel.range.start) <= end
                && self.to_layout_caret(sel.range.end) >= next.lo
        } else {
            sel.includes_boundary
                && (!self.proj.shape.literal || self.proj.shape.has_body_newline(&self.key.src))
        }
    }

    pub fn selected_band_break(&self, sel: &BlockSelection) -> bool {
        if self.band_h == 0.0 {
            return false;
        }
        if self.proj.shape.has_body_newline(&self.key.src) {
            let end = self.proj.shape.head().end;
            sel.range.start < end && sel.range.end >= end
        } else {
            sel.includes_boundary
        }
    }

    fn ornament_numeral<'a>(&self, text: &'a str) -> Option<&'a str> {
        self.proj.shape.ordered_numeral(text)
    }

    fn marker_style(&self, color: Rgba) -> Style {
        if self.band_h > 0.0 {
            style_mono(style::fence_size(self.size), color).with_weight(BODY_WEIGHT)
        } else {
            scaffold_style(self.key.body_px, BODY_WEIGHT, color)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: DocumentTheme,
        doc_style: &DocumentStyle,
        page_x: f32,
        page_w: f32,
        top: f32,
        viewport_h: f32,
        overlay: &BlockOverlay,
        images: &mut dyn ImageResolver,
        mut visible_images_out: Option<&mut Vec<VisibleImage>>,
    ) {
        if let Some(table) = &self.table {
            paint_table(encoder, engine, theme, self.text_x, self.size, table, top);
            return;
        }

        if let Some(math_preview) = &self.math_preview {
            self.paint_container(encoder, theme, doc_style, page_x, page_w, top);
            let card_x = self.indent_x;
            let card_w = (page_x + page_w - card_x).max(80.0);
            paint_math_preview(encoder, engine, theme, card_x, card_w, math_preview, top);
            return;
        }

        self.paint_container(encoder, theme, doc_style, page_x, page_w, top);
        let composing = overlay.selection.as_ref().is_some_and(|s| s.composing);
        if !composing
            && overlay
                .selection
                .as_ref()
                .is_some_and(|s| self.selected_band_break(s))
        {
            encoder.fill_rect(
                self.prefix_x() + self.marker_width(engine),
                top,
                self.size * SELECTED_BREAK_EM,
                self.band_h,
                theme.selection.to_packed(),
            );
        }

        self.paint_slot(
            encoder,
            engine,
            theme,
            doc_style,
            page_x,
            page_w,
            top,
            overlay.selection.as_ref(),
            overlay
                .caret
                .filter(|a| !matches!(a.target, CaretTarget::Line { .. })),
        );

        if !self.collapse_empty_text {
            let origin = top + self.band_h;
            let first = self
                .lines
                .partition_point(|l| origin + l.top + l.height < 0.);
            for (index, line) in self.lines.iter().enumerate().skip(first) {
                let y = origin + line.top;
                if y > viewport_h {
                    break;
                }
                self.paint_line(
                    encoder,
                    engine,
                    theme,
                    index,
                    y,
                    overlay.selection.as_ref(),
                    overlay.caret.and_then(|a| match a.target {
                        CaretTarget::Line { index: row, byte } if row == index => Some((a, byte)),
                        _ => None,
                    }),
                );
            }
        }

        for img in &self.images {
            let iy = top + img.y_off;
            if iy + img.h < 0.0 || iy > viewport_h {
                continue;
            }
            let state = images.render_state(&img.uri);
            match state {
                ImageState::Ready(gpu_img) => {
                    draw_image_rrect(
                        encoder,
                        gpu_img,
                        self.text_x,
                        iy,
                        img.w,
                        img.h,
                        IMAGE_RADIUS,
                    );
                }
                ImageState::Loading | ImageState::Failed(_) => {
                    encoder.fill_rrect(
                        self.text_x,
                        iy,
                        img.w,
                        img.h,
                        CornerRadii::uniform(IMAGE_RADIUS),
                        0.0,
                        theme.code_bg.to_packed(),
                    );
                    let label_owned;
                    let label = match state {
                        ImageState::Failed(why) if !img.alt.is_empty() => {
                            label_owned = format!("{} — {why}", img.alt);
                            label_owned.as_str()
                        }
                        ImageState::Failed(why) => why,
                        _ => "Loading image…",
                    };
                    let st = text_style(12.0, theme.muted);
                    engine.record(encoder, self.text_x + 12.0, iy + 10.0, label, &st);
                }
            }
            encoder.stroke_rrect(
                self.text_x,
                iy,
                img.w,
                img.h,
                CornerRadii::uniform(IMAGE_RADIUS),
                0.0,
                theme.border.to_packed(),
                1.0,
            );
            if let Some(out) = visible_images_out.as_deref_mut() {
                out.push(VisibleImage {
                    uri: img.uri.clone(),
                    x: self.text_x,
                    y: iy,
                    w: img.w,
                    h: img.h,
                });
            }
        }
    }

    fn paint_container(
        &self,
        encoder: &mut Encoder,
        theme: DocumentTheme,
        doc_style: &DocumentStyle,
        page_x: f32,
        page_w: f32,
        top: f32,
    ) {
        if self.proj.shape.literal && doc_style.code_background {
            let card_x = self.indent_x;
            let card_w = (page_x + page_w - card_x).max(80.0);
            encoder.fill_rrect(
                card_x,
                top,
                card_w,
                self.h,
                CornerRadii::uniform(CODE_RADIUS),
                0.,
                theme.code_bg.to_packed(),
            );
        }
        if self.proj.shape.kind == BlockKind::Math {
            encoder.fill_rect(
                self.indent_x,
                top,
                3.,
                self.h,
                theme.accent.with_alpha(140).to_packed(),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_slot(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: DocumentTheme,
        doc_style: &DocumentStyle,
        page_x: f32,
        page_w: f32,
        top: f32,
        selection: Option<&BlockSelection>,
        caret: Option<CaretAnchor>,
    ) {
        let first_lh = self.first_line_height();
        let first_mid = top + self.band_h + first_lh * 0.5;
        let st = self.marker_style(theme.muted);

        let pen = self.prefix_x();
        if self.proj.head().outside_flow().is_some() {
            if let Some(sel) = selection {
                let height = if self.proj.slot() == Slot::Gutter {
                    first_lh
                } else {
                    self.band_h
                };
                self.paint_slot_selection(encoder, engine, theme, sel, pen, top, height);
            }
        }
        if let Some(anchor) = caret {
            let ink = match anchor.target {
                CaretTarget::Marker(byte) => {
                    engine.shaper().caret_ink(&self.marker, byte, &st, pen)
                }
                _ => InkEdges::default(),
            };
            anchor.paint(encoder, theme, engine.scale(), ink);
        }

        match self.proj.head() {
            Head::Absent | Head::Flow(_) => {}
            Head::Concealed(chrome) => {
                // Draw `quote_depth` vertical bars first so nested quotes
                // (`> > `) and composite blocks (`> - item`, `> ## Heading`)
                // always display their full enclosing quote hierarchy.
                if self.proj.shape.quote_depth > 0 {
                    let bar_color = if doc_style.accent_quotes {
                        theme.accent
                    } else {
                        theme.quote_rule
                    }
                    .to_packed();
                    for d in 0..self.proj.shape.quote_depth {
                        let bx = self.indent_x + d as f32 * self.key.body_px;
                        encoder.fill_rect(bx, top, QUOTE_BAR_W, self.h, bar_color);
                    }
                }

                match *chrome {
                    Some(Chrome::Bullet) => {
                        let dot = self.size * 0.24;
                        encoder.fill_rrect(
                            self.text_x - self.size * MARKER_GAP_EM - dot,
                            first_mid - dot * 0.5,
                            dot,
                            dot,
                            CornerRadii::uniform(dot * 0.5),
                            0.0,
                            theme.text.to_packed(),
                        );
                    }
                    Some(Chrome::Number) => {
                        let Some(label) = self.ornament_numeral(&self.key.src) else {
                            return;
                        };
                        let m = engine.shaper().measure(label, &st);
                        // Baseline-align the numeral with line 0 so it never
                        // floats at the top edge when `line_height` is tall.
                        let num_y = top
                            + self.band_h
                            + self.lines.first().map_or(0.0, |l| l.baseline - m.baseline);
                        let shape = &self.proj.shape;
                        let marker_x = self.prefix_x()
                            + engine.caret_x(
                                &self.key.src[shape.head()],
                                shape.inner_marker.start,
                                &st,
                            );
                        engine.record(encoder, marker_x, num_y, label, &st);
                    }
                    Some(Chrome::Unchecked) | Some(Chrome::Checked) => {
                        let done = *chrome == Some(Chrome::Checked);
                        let Some((bx, doc_y, size, _)) = self.checkbox_doc_rect() else {
                            return;
                        };
                        let by = top + (doc_y - self.y);
                        if done {
                            encoder.fill_rrect(
                                bx,
                                by,
                                size,
                                size,
                                CornerRadii::uniform(3.0),
                                0.0,
                                theme.accent.to_packed(),
                            );
                            let check =
                                text_style(size * 0.86, theme.background).with_weight(700.0);
                            let m = engine.measure("✓", &check);
                            engine.record(
                                encoder,
                                bx + (size - m.width) * 0.5,
                                by + (size - m.height) * 0.5,
                                "✓",
                                &check,
                            );
                        } else {
                            encoder.stroke_rrect(
                                bx,
                                by,
                                size,
                                size,
                                CornerRadii::uniform(3.0),
                                0.0,
                                theme.muted.to_packed(),
                                1.5,
                            );
                        }
                    }
                    Some(Chrome::QuoteBar) => {
                        // Already drawn by the `quote_depth` loop above.
                    }
                    Some(Chrome::Fence) => {
                        if let Some(label) = self
                            .proj
                            .shape
                            .language(&self.key.src)
                            .split_whitespace()
                            .next()
                        {
                            let m = engine.measure(label, &st);
                            let lx = self.text_x;
                            if m.width <= self.key.avail - COPY_SIZE {
                                engine.record(
                                    encoder,
                                    lx,
                                    top + (self.band_h - m.height) * 0.5,
                                    label,
                                    &st,
                                );
                            }
                        }
                    }
                    Some(Chrome::Rule) => {
                        encoder.fill_rect(
                            page_x,
                            top + self.h * 0.5,
                            page_w,
                            1.0,
                            theme.muted.with_alpha(120).to_packed(),
                        );
                    }
                    None => {}
                }
            }
            Head::Gutter(_) => {
                let y = top;
                let metrics = engine.measure(&self.marker, &st);
                let baseline = self.lines.first().map_or(metrics.baseline, |l| l.baseline);
                engine.record(
                    encoder,
                    pen,
                    y + baseline - metrics.baseline,
                    &self.marker,
                    &st,
                );
            }
            Head::Band(_) => {
                if self.marker.is_empty() {
                    return;
                }
                let band_lh = self.band_h;
                let glyph_height = engine.measure(&self.marker, &st).height;
                let y = top + bare_backtick_y_offset(&self.marker, st.size_px);
                engine.record(
                    encoder,
                    pen,
                    y + (band_lh - glyph_height) * 0.5,
                    &self.marker,
                    &st,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_slot_selection(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: DocumentTheme,
        sel: &BlockSelection,
        pen_x: f32,
        y: f32,
        lh: f32,
    ) {
        if sel.range.is_empty() {
            return;
        }
        let (a, b) = (sel.range.start, sel.range.end);
        // The marker string excludes a band's trailing newline. That separator
        // gets a dedicated highlight, even when selected on its own.
        let (lo, hi) = (self.slot_src.start, self.slot_src.start + self.marker.len());
        if b <= lo || a >= hi {
            return;
        }
        let st = self.marker_style(Rgba::hex(0));
        let x = |off: usize| {
            let rel = (off.clamp(lo, hi) - lo).min(self.marker.len());
            engine.caret_x(&self.marker, rel, &st)
        };
        let (x0, x1) = (x(a), x(b));
        encoder.fill_rect(
            pen_x + x0,
            y,
            (x1 - x0).max(2.0),
            lh,
            theme.selection.to_packed(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_line(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: DocumentTheme,
        row: usize,
        top: f32,
        selected: Option<&BlockSelection>,
        caret: Option<(CaretAnchor, usize)>,
    ) {
        let is_done_task = matches!(self.proj.shape.kind, BlockKind::Task { done: true })
            && !self.proj.head().revealed();
        let literal = self.proj.shape.literal || self.proj.shape.kind == BlockKind::Table;
        let composing = selected.is_some_and(|s| s.composing);

        let line = &self.lines[row];
        if !composing && selected.is_some_and(|s| self.selected_break(row, s)) {
            encoder.fill_rect(
                self.text_x + line_visual_width(line),
                top,
                self.size * SELECTED_BREAK_EM,
                line.height,
                theme.selection.to_packed(),
            );
        }
        let selection = selected.filter(|s| !s.range.is_empty()).map(|sel| {
            (
                self.to_layout_caret(sel.range.start),
                self.to_layout_caret(sel.range.end),
            )
        });

        // Resolve backgrounds for the entire line first. A glyph can extend
        // into another run, including across the blinking insertion stroke.
        let hide_fence = selected.is_none() && self.proj.chrome() == Some(Chrome::Fence);
        let visible = line
            .pieces
            .iter()
            .filter(|run| !hide_fence || self.runs[run.style_index].ink != RunInk::Fence);
        for run in visible.clone() {
            let it = &self.runs[run.style_index];
            let y = top + line.baseline - run.metrics.baseline;
            let code = it.kinds.contains(&SpanKind::Code);
            let highlight = it.kinds.contains(&SpanKind::Highlight);
            if highlight && !it.is_delimiter() {
                encoder.fill_rrect(
                    self.text_x + run.box_x,
                    y - 1.0,
                    run.box_w,
                    run.metrics.height + 2.0,
                    CornerRadii::uniform(2.5),
                    0.,
                    theme.highlight_bg.to_packed(),
                );
            }

            if code && !literal {
                encoder.fill_rrect(
                    self.text_x + run.box_x,
                    y - 1.0,
                    run.box_w,
                    run.metrics.height + 2.0,
                    CornerRadii::uniform(3.0),
                    0.,
                    theme.inline_code_bg.to_packed(),
                );
            }

            if let Some((lo, hi)) = selection {
                let (sy, h, fill) = if composing {
                    (top + line.height - 2., 1.5, theme.accent)
                } else {
                    (top, line.height, theme.selection)
                };
                for rect in run.selection_ranges(engine.shaper(), &self.proj.text, lo, hi) {
                    encoder.fill_rect(
                        self.text_x + rect.x0,
                        sy,
                        (rect.x1 - rect.x0).max(1.),
                        h,
                        fill.to_packed(),
                    );
                }
            }
        }

        if let Some((anchor, byte)) = caret {
            let ink = line.caret_ink(engine.shaper(), &self.proj.text, byte, self.text_x);
            anchor.paint(encoder, theme, engine.scale(), ink);
        }

        for run in visible {
            let it = &self.runs[run.style_index];
            let x = self.text_x + run.x;
            let y = top + line.baseline - run.metrics.baseline;
            let width = run.metrics.width;
            let text = &self.proj.text[run.bytes.clone()];
            let link = it.kinds.contains(&SpanKind::Link);
            let image = it.kinds.contains(&SpanKind::Image);
            let code = it.kinds.contains(&SpanKind::Code);
            let strike = it.kinds.contains(&SpanKind::Strike);

            let color = if it.is_delimiter() {
                theme.muted
            } else if let RunInk::Syntax(tok) = it.ink {
                syntax_color(theme, tok)
            } else if self.proj.shape.kind == BlockKind::Code || code {
                theme.code_text
            } else if is_done_task {
                theme.muted
            } else if link || image {
                theme.accent
            } else if matches!(
                self.proj.shape.kind,
                BlockKind::Quote | BlockKind::Heading { level: 6 }
            ) || self.proj.shape.quote_depth > 0
            {
                theme.muted
            } else if matches!(self.proj.shape.kind, BlockKind::Heading { .. }) {
                theme.heading
            } else {
                theme.text
            };
            let st = Style {
                color: color.to_packed(),
                ..run.style
            };

            let glyph_y = if it.ink == RunInk::Fence {
                y + bare_backtick_y_offset(text, st.size_px)
            } else {
                y
            };
            engine.record(encoder, x, glyph_y, text, &st);

            if (strike || is_done_task) && !it.is_delimiter() {
                encoder.fill_rect(
                    x,
                    top + line.baseline - self.size * 0.32,
                    width,
                    1.25,
                    theme.muted.to_packed(),
                );
            }
            if link && !it.is_delimiter() {
                encoder.fill_rect(
                    x,
                    top + line.baseline + 2.,
                    width,
                    1.,
                    theme.accent.to_packed(),
                );
            }
        }
    }
}

pub fn columns(shape: &BlockShape, slot_w: f32, page_x: f32, page_w: f32) -> BlockColumns {
    let indent_x = page_x + shape.indent as f32 * NEST_INDENT;
    let text_x = if shape.literal {
        indent_x + CODE_PAD_H
    } else if Slot::of_shape(shape) == Slot::Gutter {
        // Let heading hashes hang into free margin, keeping the title flush
        // with prose wherever there is enough space for the editable prefix.
        let hang = if matches!(shape.kind, BlockKind::Heading { .. }) && shape.quote_depth == 0 {
            (page_x - 4.0).max(0.0)
        } else {
            0.0
        };
        (page_x + slot_w - hang).max(indent_x)
    } else {
        page_x
    };
    let inset_r = if shape.literal { CODE_PAD_H } else { 0.0 };
    BlockColumns {
        indent_x,
        text_x,
        avail: (page_w - (text_x - page_x) - inset_r).max(40.0),
    }
}

/// Align runs of tasks and runs of ordered items independently. A change
/// in completion state must not start a new gutter.
pub(crate) fn compute_slot_widths(
    entries: &[(BlockShape, PrefixWidths, Option<LaidBlock>)],
) -> Vec<f32> {
    let mut out: Vec<_> = entries.iter().map(|e| e.1.required).collect();
    let mut i = 0;
    while i < entries.len() {
        let shape = &entries[i].0;
        let mut end = i + 1;
        if matches!(shape.kind, BlockKind::Ordered | BlockKind::Task { .. }) {
            while end < entries.len() {
                let next = &entries[end].0;
                if std::mem::discriminant(&next.kind) != std::mem::discriminant(&shape.kind)
                    || next.indent != shape.indent
                    || next.quote_depth != shape.quote_depth
                {
                    break;
                }
                end += 1;
            }
            let widest = out[i..end].iter().copied().fold(0.0, f32::max);
            out[i..end].fill(widest);
        }
        i = end;
    }
    out
}

/// Compute shared per-run gutter widths across a sequence of Markdown blocks.
pub fn slot_widths(engine: &TextEngine, sources: &[&str], body_px: f32) -> Vec<f32> {
    let entries: Vec<_> = sources
        .iter()
        .map(|src| {
            let s = magimark::block::shape(src);
            let w = marker_width(engine, src, &s, body_px);
            (s, w, None)
        })
        .collect();
    compute_slot_widths(&entries)
}

pub fn marker_width(
    engine: &TextEngine,
    text: &str,
    shape: &BlockShape,
    body_px: f32,
) -> PrefixWidths {
    if Slot::of_shape(shape) != Slot::Gutter {
        return PrefixWidths::default();
    }
    let st = scaffold_style(body_px, BODY_WEIGHT, Rgba::hex(0));
    let measure = |s: &str| engine.shaper().measure(s, &st).width;
    let source = measure(&text[shape.head()]);
    let outer = shape.indent as f32 * NEST_INDENT + shape.quote_depth as f32 * body_px;
    let inner = if shape.kind == (BlockKind::Task { done: false }) {
        // Reserve the checked advance even for the last unchecked item.
        measure(&shape.inner_marker_text(text).replace("[ ]", "[x]"))
    } else if outer == 0.0 {
        source
    } else if shape.kind == BlockKind::Quote {
        0.0
    } else {
        measure(shape.inner_marker_text(text))
    };
    PrefixWidths {
        source,
        required: source.max(outer + inner),
    }
}

pub fn fit_image_box(dims: Option<(u32, u32)>, max_w: f32) -> (f32, f32) {
    let max_w = max_w.max(48.0);
    let Some((nw, nh)) = dims.filter(|&(w, h)| w > 0 && h > 0) else {
        let w = IMAGE_PLACEHOLDER_W.min(max_w);
        let h = IMAGE_PLACEHOLDER_H * (w / IMAGE_PLACEHOLDER_W);
        return (w, h);
    };
    let (mut w, mut h) = (nw as f32, nh as f32);
    if w > max_w {
        let s = max_w / w;
        w = max_w;
        h *= s;
    }
    if h > IMAGE_MAX_H {
        let s = IMAGE_MAX_H / h;
        h = IMAGE_MAX_H;
        w *= s;
    }
    (w.max(24.0), h.max(24.0))
}
