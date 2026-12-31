//! Unified Markdown layout, GPU painting, hit-testing, and read-only view.
//!
//! Both standalone read-only rendering ([`MarkdownView`]) and live
//! reveal-on-focus editing (`terse-app`'s `EditorView`) share the exact same
//! [`DocumentLayout`] and block painters so preview and editing geometry can
//! never diverge (`[INV-ARCH-04]`, `[INV-ARCH-06]`, `[INV-BLOCK-12]`).

pub mod block;
pub mod math;
pub mod runs;
pub mod table;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use magimark::block::{BlockKind, BlockShape, band_text, shape, split_blocks};
use magimark::projection::{Projection, Slot};
use magimark::span::SpanKind;
use optics_gfx::{CornerRadii, Encoder};

use crate::color::Rgba;
use crate::image::{ImageResolver, VisibleImage};
use crate::layout::{wrap_code_runs, wrap_editable_runs};
use crate::markdown::block::{
    BlockKey, COPY_SIZE, ImageLayout, LaidImage, PrefixWidths, compute_slot_widths, fit_image_box,
    marker_width,
};
use crate::markdown::math::layout_display_math;
use crate::markdown::runs::{block_items, run_specs_for};
use crate::markdown::table::layout_table;
use crate::style::{self, BODY_WEIGHT, DocumentStyle, Spacing};
use crate::text::{TextEngine, style as text_style, style_mono};
use crate::theme::DocumentTheme;

pub use block::{
    BlockColumns, BlockOverlay, BlockSelection, CaretAnchor, CaretTarget, LaidBlock, columns,
};
pub use math::{LaidMath, LaidMathLine};
pub use runs::{DrawItem, RunInk, inline_items};
pub use table::{LaidTable, LaidTableCell, LaidTableRow};

/// Scrollbar geometry.
const SCROLLBAR_TRACK_PAD: f32 = 8.0;
const SCROLLBAR_THUMB_W: f32 = 5.0;
const SCROLLBAR_EDGE_INSET: f32 = 5.0;

/// One block passed into [`DocumentLayout::layout`].
#[derive(Debug, Clone)]
pub struct BlockInput<'a> {
    /// Stable block identity used for $O(1)$ incremental reuse across edits
    /// and streaming appends.
    pub id: u64,
    /// Complete Markdown source of the block.
    pub source: &'a str,
    /// Optional block-local source focus range (`a..a` caret, `lo..hi`
    /// selection). `None` yields unfocused read-only rendering.
    pub focus: Option<Range<usize>>,
}

/// Result of pointer hit-testing a laid Markdown document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentHit {
    pub block_index: usize,
    pub block_id: u64,
    pub offset: usize,
    pub upstream: bool,
}

/// Geometry of a hovered fenced code block's copy action target, in
/// viewport-local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeAction {
    pub block_index: usize,
    pub block_id: u64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Retained incremental Markdown layout engine.
///
/// Each laid block records its layout inputs so editing one block (or streaming
/// tokens onto the last block) re-wraps only the changed block while adopting
/// unchanged blocks by move (`[INV-BLOCK-12]`).
#[derive(Debug, Default)]
pub struct DocumentLayout {
    style: DocumentStyle,
    blocks: Vec<LaidBlock>,
    page_x: f32,
    page_w: f32,
}

impl DocumentLayout {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn style(&self) -> &DocumentStyle {
        &self.style
    }

    /// Update visual and typographic settings. Clears retained blocks **only**
    /// when a layout-affecting field changed, returning `true` if relayout is
    /// required.
    pub fn configure(&mut self, style: DocumentStyle) -> bool {
        if self.style == style {
            return false;
        }
        let needs_relayout = self.style.layout_changed(&style);
        self.style = style;
        if needs_relayout {
            self.blocks.clear();
        }
        needs_relayout
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
    }

    pub fn blocks(&self) -> &[LaidBlock] {
        &self.blocks
    }

    pub fn page_x(&self) -> f32 {
        self.page_x
    }

    pub fn page_w(&self) -> f32 {
        self.page_w
    }

    pub fn content_height(&self) -> f32 {
        let last = self.blocks.last().map(|b| b.y + b.h).unwrap_or(0.0);
        last + self.style.page_inset_y
    }

    /// Incrementally lay out `inputs` inside `viewport_w`.
    pub fn layout(
        &mut self,
        engine: &TextEngine,
        inputs: &[BlockInput<'_>],
        viewport_w: f32,
        images: &dyn ImageResolver,
    ) {
        let body_px = self.style.font_size;
        let (page_x, page_w) = style::column(viewport_w, &self.style);
        self.page_x = page_x;
        self.page_w = page_w;

        let mut previous = std::mem::take(&mut self.blocks).into_iter();
        let mut shifted: Option<HashMap<u64, LaidBlock>> = None;
        let scale = engine.scale();

        // Pass 1 (O(N) memcmp, O(1) shaping per edit): pair each block with
        // its previous `LaidBlock` and reuse cached `(BlockShape, own_marker_w)`
        // whenever `(src, body_px, scale)` are unchanged.
        let mut entries: Vec<(BlockShape, PrefixWidths, Option<LaidBlock>)> =
            Vec::with_capacity(inputs.len());
        for input in inputs {
            if shifted.is_none()
                && previous
                    .as_slice()
                    .first()
                    .is_some_and(|b| b.id != input.id)
            {
                shifted = Some(previous.by_ref().map(|b| (b.id, b)).collect());
            }
            let old = match &mut shifted {
                Some(map) => map.remove(&input.id),
                None => previous.next(),
            };
            if let Some(prev_lb) = old {
                if prev_lb.key.src == input.source
                    && prev_lb.key.body_px == body_px
                    && prev_lb.key.scale == scale
                {
                    let prev_shape = prev_lb.proj.shape.clone();
                    let own_w = prev_lb.own_marker_w;
                    entries.push((prev_shape, own_w, Some(prev_lb)));
                    continue;
                }
            }
            let derived = shape(input.source);
            let own_w = marker_width(engine, input.source, &derived, body_px);
            entries.push((derived, own_w, None));
        }

        // Pass 2 (pure float max arithmetic — zero shaping calls): compute
        // per-run shared list marker gutters.
        let slot_w = compute_slot_widths(&entries);

        // Pass 3: adopt unchanged blocks by move (updating only `y`) and
        // re-derive only blocks whose `BlockKey` changed.
        self.blocks.reserve(inputs.len());
        for (i, (block_shape, mut own_marker_w, old)) in entries.into_iter().enumerate() {
            let input = &inputs[i];
            let kind = block_shape.kind;
            let m = style::metrics(kind, &self.style);

            let focus = input.focus.clone();
            let sel = focus.as_ref().map(|r| (r.start, r.end));
            let gutter = slot_w[i];
            let BlockColumns {
                indent_x,
                text_x,
                avail,
            } = columns(&block_shape, gutter, page_x, page_w);

            if let Some(old) = old {
                let preview_mode_same = match kind {
                    BlockKind::Table => old.table.is_some() == focus.is_none(),
                    BlockKind::Math => old.math_preview.is_some() == focus.is_none(),
                    _ => {
                        let focus_toggled = old.key.sel.is_some() != focus.is_some();
                        !focus_toggled || old.images.is_empty()
                    }
                };
                // Pass 1 already checked source, body size and scale. The
                // block shape is entirely determined by that same source.
                if preview_mode_same
                    && old.key.images_match(images)
                    && (old.key.sel == sel
                        || (old.table.is_none()
                            && old.math_preview.is_none()
                            && old.proj.matches_focus(input.source, focus.clone())))
                    && old.key.slot_w == gutter
                    && old.key.text_x == text_x
                    && old.key.avail == avail
                {
                    self.place_block(old);
                    continue;
                }
            }

            let proj =
                Projection::project(input.source, focus.clone(), |uri| images.handles_uri(uri));

            struct ImageEntry {
                uri: String,
                span: Range<usize>,
                alt: String,
                dims: Option<(u32, u32)>,
            }
            let mut image_keys = Vec::new();
            let image_entries: Vec<ImageEntry> = proj
                .spans
                .iter()
                .filter(|sp| sp.kind == SpanKind::Image)
                .filter_map(|sp| {
                    let uri = sp.url.as_deref()?;
                    let layout = ImageLayout::resolve(images, uri);
                    image_keys.push((uri.to_owned(), layout));
                    let ImageLayout::Preview(dims) = layout else {
                        return None;
                    };
                    let alt = input
                        .source
                        .get(sp.inner.clone())
                        .map(str::trim)
                        .unwrap_or("")
                        .to_string();
                    Some(ImageEntry {
                        uri: uri.to_string(),
                        span: sp.start..sp.end,
                        alt,
                        dims,
                    })
                })
                .collect();
            let key = BlockKey {
                src: input.source.to_owned(),
                sel,
                slot_w: gutter,
                text_x,
                avail,
                body_px,
                scale,
                images: image_keys,
            };

            // Unfocused GFM Table: render as crisp bordered grid with styled cells.
            if kind == BlockKind::Table && focus.is_none() {
                if let Some(table) = layout_table(engine, input.source, avail, m.size, m.line_h) {
                    let h = table.total_h;
                    self.place_block(LaidBlock {
                        id: input.id,
                        y: 0.0,
                        h,
                        indent_x,
                        text_x,
                        own_marker_w,
                        slot_src: 0..0,
                        marker: String::new(),
                        band_h: 0.0,
                        lines: Vec::new(),
                        collapse_empty_text: false,
                        runs: Vec::new(),
                        size: m.size,
                        proj,
                        images: Vec::new(),
                        table: Some(table),
                        math_preview: None,
                        key,
                    });
                    continue;
                }
            }

            // Unfocused Display Math (`$$...$$`): render centered formatted formula.
            if kind == BlockKind::Math && focus.is_none() {
                let math_size = (body_px * 1.12).clamp(14.0, 32.0);
                let body = input.source.get(block_shape.content.clone()).unwrap_or("");
                let math_preview = layout_display_math(engine, body, math_size, avail);
                let h = math_preview.total_h;
                self.place_block(LaidBlock {
                    id: input.id,
                    y: 0.0,
                    h,
                    indent_x,
                    text_x,
                    own_marker_w,
                    slot_src: 0..0,
                    marker: String::new(),
                    band_h: 0.0,
                    lines: Vec::new(),
                    collapse_empty_text: false,
                    runs: Vec::new(),
                    size: m.size,
                    proj,
                    images: Vec::new(),
                    table: None,
                    math_preview: Some(math_preview),
                    key,
                });
                continue;
            }

            let wrap_style = if block_shape.literal || kind == BlockKind::Table {
                style_mono(m.size, Rgba::hex(0)).with_weight(m.weight)
            } else {
                text_style(m.size, Rgba::hex(0)).with_weight(m.weight)
            };
            let slot_src = proj
                .head()
                .outside_flow()
                .map(|r| r.as_range().clone())
                .unwrap_or(0..0);
            let marker = input
                .source
                .get(slot_src.clone())
                .map(|s| {
                    if proj.slot() == Slot::Band {
                        band_text(s)
                    } else {
                        s
                    }
                    .to_string()
                })
                .unwrap_or_default();

            let runs = block_items(&proj, input.source);
            let specs = run_specs_for(
                &runs,
                m.size,
                m.weight,
                block_shape.literal || kind == BlockKind::Table,
            );

            let wrap = if kind == BlockKind::Code {
                wrap_code_runs
            } else {
                wrap_editable_runs
            };
            let mut lines = wrap(
                engine.shaper(),
                &proj.text,
                &wrap_style,
                avail,
                &specs,
                m.line_h,
            );

            let fence_h = if block_shape.literal {
                let size = style::fence_size(m.size);
                let st = style_mono(size, Rgba::hex(0)).with_weight(BODY_WEIGHT);
                if !block_shape.indent_range.is_empty() {
                    own_marker_w.source = engine
                        .measure(&input.source[block_shape.indent_range.clone()], &st)
                        .width;
                }
                let height = (size * 1.5).max(engine.measure("Mg", &st).height);
                if let Some(close) = &block_shape.close {
                    let start = proj.to_display(close.start);
                    let first = lines.partition_point(|line| line.lo < start);
                    let mut top = lines.get(first).map_or(0., |line| line.top);
                    for line in &mut lines[first..] {
                        line.top = top;
                        line.baseline += (height - line.height) * 0.5;
                        line.height = height;
                        top += height;
                    }
                }
                height
            } else {
                0.0
            };

            let band_h = if kind == BlockKind::Code {
                fence_h.max(COPY_SIZE)
            } else {
                fence_h
            };

            let collapse_empty_text = !image_entries.is_empty()
                && proj.text.trim().is_empty()
                && focus.is_none()
                && !proj.head().revealed()
                && proj.touched.is_empty()
                && !block_shape.literal;

            let body_h = if collapse_empty_text
                || (block_shape.literal && !block_shape.has_body_newline(input.source))
            {
                0.0
            } else {
                lines.last().map_or(m.line_h, |l| l.top + l.height)
            };
            let bottom = if block_shape.close.is_none() && body_h > 0.0 {
                fence_h
            } else {
                0.0
            };
            let mut h = band_h + body_h + bottom;

            let mut laid_images = Vec::with_capacity(image_entries.len());
            for (idx, entry) in image_entries.into_iter().enumerate() {
                let (iw, ih) = fit_image_box(entry.dims, avail);
                if !(collapse_empty_text && idx == 0) {
                    h += Spacing::Group.gap_to(Spacing::Group, body_px);
                }
                laid_images.push(LaidImage {
                    uri: entry.uri,
                    span: entry.span,
                    alt: entry.alt,
                    y_off: h,
                    w: iw,
                    h: ih,
                });
                h += ih;
            }

            self.place_block(LaidBlock {
                id: input.id,
                y: 0.0,
                h,
                indent_x,
                text_x,
                own_marker_w,
                slot_src,
                marker,
                band_h,
                lines,
                collapse_empty_text,
                runs,
                size: m.size,
                proj,
                images: laid_images,
                table: None,
                math_preview: None,
                key,
            });
        }
    }

    fn place_block(&mut self, mut block: LaidBlock) {
        let spacing =
            |b: &LaidBlock| Spacing::of(b.proj.shape.kind, &b.key.src, !b.images.is_empty());
        block.y = self.blocks.last().map_or(self.style.page_inset_y, |prev| {
            prev.y + prev.h + spacing(prev).gap_to(spacing(&block), block.key.body_px)
        });
        self.blocks.push(block);
    }

    /// Paint every visible block intersecting `[scroll_y, scroll_y + viewport_h]`.
    ///
    /// Does not push a clip rect or scrollbar so callers can compose overlays
    /// (empty hints, scrollbars, toolbars) inside their own clip scope.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_blocks(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: DocumentTheme,
        scroll_y: f32,
        viewport_h: f32,
        images: &mut dyn ImageResolver,
        mut overlay_for: impl FnMut(usize, &LaidBlock) -> BlockOverlay,
        mut visible_images_out: Option<&mut Vec<VisibleImage>>,
    ) {
        let start = self.blocks.partition_point(|lb| lb.y + lb.h < scroll_y);
        for (i, lb) in self.blocks.iter().enumerate().skip(start) {
            let top = lb.y - scroll_y;
            if top > viewport_h {
                break;
            }
            let overlay = overlay_for(i, lb);
            lb.paint(
                encoder,
                engine,
                theme,
                &self.style,
                self.page_x,
                self.page_w,
                top,
                viewport_h,
                &overlay,
                images,
                visible_images_out.as_deref_mut(),
            );
        }
    }

    pub fn scrollbar_thumb_rect(
        &self,
        scroll_y: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        let content_h = self.content_height();
        if content_h <= viewport_h + 1.0 || viewport_h <= 32.0 {
            return None;
        }
        let max_scroll = (content_h - viewport_h).max(1.0);
        let track_h = (viewport_h - 2.0 * SCROLLBAR_TRACK_PAD).max(16.0);
        let thumb_h = ((viewport_h / content_h) * track_h).clamp(28.0, track_h);
        let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = SCROLLBAR_TRACK_PAD + frac * (track_h - thumb_h);
        let thumb_x = (viewport_w - SCROLLBAR_THUMB_W - SCROLLBAR_EDGE_INSET).max(0.0);
        Some((thumb_x, thumb_y, SCROLLBAR_THUMB_W, thumb_h))
    }

    pub fn paint_scrollbar(
        &self,
        encoder: &mut Encoder,
        theme: DocumentTheme,
        scroll_y: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) {
        if let Some((thumb_x, thumb_y, thumb_w, thumb_h)) =
            self.scrollbar_thumb_rect(scroll_y, viewport_w, viewport_h)
        {
            encoder.fill_rrect(
                thumb_x,
                thumb_y,
                thumb_w,
                thumb_h,
                CornerRadii::uniform(thumb_w * 0.5),
                0.0,
                theme.scrollbar_thumb.to_packed(),
            );
        }
    }

    pub fn hit_scrollbar(
        &self,
        x: f32,
        y: f32,
        scroll_y: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) -> bool {
        let Some((tx, _, tw, _)) = self.scrollbar_thumb_rect(scroll_y, viewport_w, viewport_h)
        else {
            return false;
        };
        let grab_left = (tx - 6.0).max(0.0);
        let grab_right = (tx + tw + SCROLLBAR_EDGE_INSET).min(viewport_w);
        x >= grab_left && x <= grab_right && y >= 0.0 && y <= viewport_h
    }

    /// Compute the scroll offset centering the scrollbar thumb around
    /// viewport-local `y`.
    pub fn scroll_for_track_y(&self, y: f32, viewport_h: f32) -> Option<f32> {
        let content_h = self.content_height();
        let max_scroll = (content_h - viewport_h).max(0.0);
        if max_scroll <= 0.0 || viewport_h <= 32.0 {
            return None;
        }
        let track_h = (viewport_h - 2.0 * SCROLLBAR_TRACK_PAD).max(16.0);
        let thumb_h = ((viewport_h / content_h) * track_h).clamp(28.0, track_h);
        let travel = (track_h - thumb_h).max(1.0);
        let frac = ((y - SCROLLBAR_TRACK_PAD - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
        Some(frac * max_scroll)
    }

    /// Map a viewport-space pointer position to a block and source byte offset.
    pub fn hit_point(
        &self,
        engine: &TextEngine,
        x: f32,
        y: f32,
        scroll_y: f32,
    ) -> Option<DocumentHit> {
        let doc_y = y + scroll_y;
        let i = self.blocks.partition_point(|b| b.y + b.h <= doc_y);
        let (block_index, lb) = self
            .blocks
            .get(i)
            .map(|lb| (i, lb))
            .or_else(|| self.blocks.last().map(|lb| (self.blocks.len() - 1, lb)))?;
        let (offset, upstream) = lb.hit_doc_point(engine, x, doc_y);
        Some(DocumentHit {
            block_index,
            block_id: lb.id,
            offset,
            upstream,
        })
    }

    /// Return `(block_id, url)` if viewport-local `(x, y)` lies over a
    /// Markdown link in normal text flow or inside a rendered GFM table cell.
    pub fn hit_link(
        &self,
        engine: &TextEngine,
        x: f32,
        y: f32,
        scroll_y: f32,
    ) -> Option<(u64, String)> {
        let doc_y = y + scroll_y;
        let i = self.blocks.partition_point(|b| b.y + b.h <= doc_y);
        let lb = self.blocks.get(i)?;
        let url = lb.hit_doc_link(engine, x, doc_y)?;
        Some((lb.id, url))
    }

    /// Return `(block_index, block_id)` if viewport-local `(x, y)` hits a
    /// concealed task checkbox ornament.
    pub fn hit_checkbox(&self, x: f32, y: f32, scroll_y: f32) -> Option<(usize, u64)> {
        let doc_y = y + scroll_y;
        let i = self.blocks.partition_point(|b| b.y + b.h <= doc_y);
        let lb = self.blocks.get(i)?;
        let (bx, by, bw, bh) = lb.checkbox_doc_rect()?;
        // Enlarge the hit area into the gutter without stealing the first glyph.
        let right = (bx + bw + 6.).min(lb.text_x);
        let mid = by + bh * 0.5;
        if x >= right - 24. && x < right && doc_y >= lb.y && (doc_y - mid).abs() <= 12. {
            Some((i, lb.id))
        } else {
            None
        }
    }

    /// Return the copy-action button bounds for a hovered code card. Refuses to
    /// overlap a long revealed opening fence or a clipped header.
    pub fn code_action(
        &self,
        engine: &TextEngine,
        x: f32,
        y: f32,
        scroll_y: f32,
        viewport_h: f32,
    ) -> Option<CodeAction> {
        let doc_y = y + scroll_y;
        let i = self.blocks.partition_point(|b| b.y + b.h <= doc_y);
        let lb = self.blocks.get(i)?;
        let right = self.page_x + self.page_w;
        let top = lb.y - scroll_y;
        if doc_y < lb.y || x < lb.indent_x || x >= right || top < 0. || top + lb.band_h > viewport_h
        {
            return None;
        }
        lb.proj.shape.code_body(&lb.key.src)?;
        let left = right - COPY_SIZE - 4.;
        if lb.prefix_x() + lb.marker_width(engine) + 4. > left {
            return None;
        }
        Some(CodeAction {
            block_index: i,
            block_id: lb.id,
            x: left,
            y: top + (lb.band_h - COPY_SIZE) * 0.5,
            w: COPY_SIZE,
            h: COPY_SIZE,
        })
    }

    /// Distinct image URIs whose preview boxes intersect the viewport expanded
    /// vertically by `prefetch_margin` logical pixels on both sides.
    pub fn visible_image_uris(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        prefetch_margin: f32,
    ) -> Vec<String> {
        let win_lo = (scroll_y - prefetch_margin).max(0.0);
        let win_hi = scroll_y + viewport_h.max(0.0) + prefetch_margin;
        let start = self.blocks.partition_point(|lb| lb.y + lb.h < win_lo);
        let mut seen: HashSet<&str> = HashSet::new();
        let mut out = Vec::new();
        for lb in self.blocks.iter().skip(start) {
            if lb.y > win_hi {
                break;
            }
            for img in &lb.images {
                let top = lb.y + img.y_off;
                let bot = top + img.h;
                if bot >= win_lo && top <= win_hi && seen.insert(img.uri.as_str()) {
                    out.push(img.uri.clone());
                }
            }
        }
        out
    }
}

/// Battery-included read-only Markdown view for any Optics application.
///
/// Wraps [`DocumentLayout`] with Markdown block splitting, streaming-friendly
/// incremental updates (appending tokens only re-wraps the trailing block),
/// viewport scrolling, and interactive read-only hit-testing (links, task
/// checkboxes, code-block copy targets, and viewport-windowed image prefetch).
#[derive(Debug, Default)]
pub struct MarkdownView {
    blocks: Vec<String>,
    layout: DocumentLayout,
    scroll_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    last_scale: f32,
    dirty: bool,
    show_scrollbar: bool,
}

impl MarkdownView {
    /// Create a read-only Markdown view with default page typography.
    pub fn new() -> Self {
        Self {
            show_scrollbar: true,
            ..Self::default()
        }
    }

    /// Create a flush, full-width read-only Markdown view suited for embedded
    /// cards, chat messages, tooltips, or panels (no page padding, no
    /// internal scrollbar).
    pub fn embedded() -> Self {
        let mut view = Self::new();
        view.layout.configure(DocumentStyle::embedded());
        view.show_scrollbar = false;
        view
    }

    pub fn configure(&mut self, style: DocumentStyle) {
        if self.layout.configure(style) {
            self.dirty = true;
        }
    }

    pub fn set_show_scrollbar(&mut self, show: bool) {
        self.show_scrollbar = show;
    }

    /// Replace the Markdown source text. Unchanged leading blocks keep their
    /// identities so incremental streaming appends re-wrap only the modified
    /// tail block. Splitting still scans the whole source.
    pub fn set_markdown(&mut self, source: &str) {
        self.set_blocks(split_blocks(source).map(|g| g.source.to_owned()).collect());
    }

    /// Replace the pre-split block strings directly.
    pub fn set_blocks(&mut self, blocks: Vec<String>) {
        if self.blocks != blocks {
            self.blocks = blocks;
            self.dirty = true;
        }
    }

    pub fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        let max_scroll = (self.layout.content_height() - self.viewport_h).max(0.0);
        self.scroll_y = y.clamp(0.0, max_scroll);
    }

    pub fn scroll_by(&mut self, delta: f32) {
        self.set_scroll_y(self.scroll_y - delta);
    }

    pub fn content_height(&self) -> f32 {
        self.layout.content_height()
    }

    pub fn layout(&self) -> &DocumentLayout {
        &self.layout
    }

    /// Ensure the retained layout matches the current blocks, viewport width,
    /// text scale, and image dimensions.
    pub fn ensure_layout(
        &mut self,
        engine: &TextEngine,
        viewport_w: f32,
        images: &dyn ImageResolver,
    ) {
        engine.set_default_family(self.layout.style().body_font.to_optics());
        let scale = engine.scale();
        let needs_layout = self.dirty
            || (self.viewport_w - viewport_w).abs() > f32::EPSILON
            || (self.last_scale - scale).abs() > f32::EPSILON
            || self
                .layout
                .blocks()
                .iter()
                .any(|lb| !lb.key.images_match(images));
        if needs_layout {
            let inputs: Vec<BlockInput<'_>> = self
                .blocks
                .iter()
                .enumerate()
                .map(|(i, s)| BlockInput {
                    id: (i as u64) + 1,
                    source: s.as_str(),
                    focus: None,
                })
                .collect();
            self.layout.layout(engine, &inputs, viewport_w, images);
            self.viewport_w = viewport_w;
            self.last_scale = scale;
            self.dirty = false;
        }
    }

    /// Lay out at `viewport_w` and return total content height in logical pixels.
    pub fn measure_height(
        &mut self,
        engine: &TextEngine,
        viewport_w: f32,
        images: &dyn ImageResolver,
    ) -> f32 {
        self.ensure_layout(engine, viewport_w, images);
        self.layout.content_height()
    }

    /// Lay out if needed and paint the visible viewport into `encoder`.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: DocumentTheme,
        viewport_w: f32,
        viewport_h: f32,
        images: &mut dyn ImageResolver,
    ) {
        self.ensure_layout(engine, viewport_w, images);
        self.viewport_h = viewport_h;
        let max_scroll = (self.layout.content_height() - viewport_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);

        encoder.save();
        encoder.clip_rect((0.0, 0.0, viewport_w, viewport_h));
        self.layout.paint_blocks(
            encoder,
            engine,
            theme,
            self.scroll_y,
            viewport_h,
            images,
            |_, _| BlockOverlay::default(),
            None,
        );
        if self.show_scrollbar {
            self.layout
                .paint_scrollbar(encoder, theme, self.scroll_y, viewport_w, viewport_h);
        }
        encoder.restore();
    }

    pub fn hit_point(&self, engine: &TextEngine, x: f32, y: f32) -> Option<DocumentHit> {
        self.layout.hit_point(engine, x, y, self.scroll_y)
    }

    pub fn hit_link(&self, engine: &TextEngine, x: f32, y: f32) -> Option<String> {
        self.layout
            .hit_link(engine, x, y, self.scroll_y)
            .map(|(_, url)| url)
    }

    pub fn hit_checkbox(&self, x: f32, y: f32) -> Option<usize> {
        self.layout
            .hit_checkbox(x, y, self.scroll_y)
            .map(|(idx, _)| idx)
    }

    /// Return `(action, code_body)` for a hovered fenced code block.
    pub fn code_action(&self, engine: &TextEngine, x: f32, y: f32) -> Option<(CodeAction, &str)> {
        let action = self
            .layout
            .code_action(engine, x, y, self.scroll_y, self.viewport_h)?;
        let lb = self.layout.blocks().get(action.block_index)?;
        let body = lb.proj.shape.code_body(lb.source())?;
        Some((action, body))
    }

    pub fn visible_image_uris(&self, prefetch_margin: f32) -> Vec<String> {
        self.layout
            .visible_image_uris(self.scroll_y, self.viewport_h, prefetch_margin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{ImageState, NoImages};
    use std::collections::HashMap;

    fn test_device() -> Option<optics_gfx::Device> {
        match optics_gfx::Device::new(true, &[], &[], 0) {
            Ok(device) => Some(device),
            Err(e) if std::env::var("TERSE_REQUIRE_GRAPHICS_TESTS").as_deref() == Ok("1") => {
                panic!("TERSE_REQUIRE_GRAPHICS_TESTS=1 requires an offscreen device: {e:?}");
            }
            Err(_) => None,
        }
    }

    #[test]
    fn standalone_markdown_view_renders_rich_document_and_hits_interactive_targets() {
        let Some(device) = test_device() else { return };
        let engine = TextEngine::new(&device).unwrap();
        let mut view = MarkdownView::embedded();
        view.set_markdown(concat!(
            "# Title\n\n",
            "- [ ] Check [Optics](https://example.com/optics) and `code`\n\n",
            "```rust\nfn main() { println!(\"hi\"); }\n```\n\n",
            "| Col A | Col B |\n| :--- | ---: |\n| [Link](https://example.com/cell) | 42 |\n\n",
            "$$\n\\frac{a}{b} = \\sqrt{x^2 + 1}\n$$"
        ));

        let height = view.measure_height(&engine, 520.0, &NoImages);
        assert!(height > 150.0, "expected laid out height, got {height}");
        assert_eq!(view.layout().page_x(), 0.0);
        assert_eq!(view.layout().page_w(), 520.0);

        let mut enc = Encoder::new().unwrap();
        view.paint(
            &mut enc,
            &engine,
            DocumentTheme::light(),
            520.0,
            height.ceil(),
            &mut NoImages,
        );
        let _dl = enc.finish().unwrap();

        // Hit task checkbox on block 2 (`- [ ] ...`).
        let task_lb = &view.layout().blocks()[2];
        let (bx, by, bw, bh) = task_lb.checkbox_doc_rect().expect("checkbox rect");
        assert_eq!(view.hit_checkbox(bx + bw * 0.5, by + bh * 0.5), Some(2));

        // Hit inline link inside task item.
        let link_span = task_lb
            .projection()
            .spans
            .iter()
            .find(|s| s.kind == SpanKind::Link)
            .expect("link span");
        let disp = task_lb.to_layout_caret(link_span.inner.start + 1);
        let line = &task_lb.lines()[0];
        let lx = task_lb.text_x() + line.caret_x(engine.shaper(), &task_lb.projection().text, disp);
        let ly = task_lb.y() + line.top + line.height * 0.5;
        assert_eq!(
            view.hit_link(&engine, lx + 2.0, ly).as_deref(),
            Some("https://example.com/optics")
        );

        // Hit code-block copy action and retrieve its verbatim body.
        let code_lb = &view.layout().blocks()[4];
        let (action, body) = view
            .code_action(&engine, code_lb.text_x() + 10.0, code_lb.y() + 4.0)
            .expect("code copy action");
        assert_eq!(action.block_index, 4);
        assert_eq!(body, "fn main() { println!(\"hi\"); }");

        // Hit link inside rendered GFM table cell.
        let table_lb = &view.layout().blocks()[6];
        let table = table_lb.table().expect("rendered table");
        let cell = &table.rows[1].cells[0];
        let cy = table_lb.y() + table.rows[1].y_off + table.rows[1].h * 0.5;
        let cx = table_lb.text_x() + cell.x_off + 14.0;
        assert_eq!(
            view.hit_link(&engine, cx, cy).as_deref(),
            Some("https://example.com/cell")
        );

        // Display math preview laid out without focusing.
        let math_lb = &view.layout().blocks()[8];
        assert!(math_lb.math_preview().is_some());
    }

    #[test]
    fn markdown_view_streaming_append_reuses_unchanged_blocks_by_move() {
        let Some(device) = test_device() else { return };
        let engine = TextEngine::new(&device).unwrap();
        let mut view = MarkdownView::embedded();
        view.set_markdown("# Heading\n\nFirst paragraph stays intact.\n\nSecond");
        view.ensure_layout(&engine, 480.0, &NoImages);
        let p0 = view.layout().blocks()[0].lines().as_ptr();
        let p2 = view.layout().blocks()[2].lines().as_ptr();

        // Append streamed tokens to the final block only.
        view.set_markdown(
            "# Heading\n\nFirst paragraph stays intact.\n\nSecond paragraph streaming more words",
        );
        view.ensure_layout(&engine, 480.0, &NoImages);
        assert_eq!(view.layout().blocks()[0].lines().as_ptr(), p0);
        assert_eq!(view.layout().blocks()[2].lines().as_ptr(), p2);
    }

    #[test]
    fn markdown_view_supports_custom_uri_image_resolver_and_paints_gpu_texture() {
        let Some(device) = test_device() else { return };
        let engine = TextEngine::new(&device).unwrap();

        struct MemoryImages {
            textures: HashMap<String, (optics_gfx::Image, (u32, u32))>,
        }
        impl ImageResolver for MemoryImages {
            fn handles_uri(&self, uri: &str) -> bool {
                uri.starts_with("asset://")
            }
            fn dimensions(&self, uri: &str) -> Option<(u32, u32)> {
                self.textures.get(uri).map(|(_, dims)| *dims)
            }
            fn render_state(&mut self, uri: &str) -> ImageState<'_> {
                match self.textures.get(uri) {
                    Some((img, _)) => ImageState::Ready(img),
                    None => ImageState::Failed("not found"),
                }
            }
        }

        let pixels = [20u8, 180, 90, 255].repeat(32 * 24);
        let img =
            optics_gfx::Image::from_bytes(&device, 32, 24, optics_gfx::Format::Rgba8Unorm, &pixels)
                .unwrap();
        let mut resolver = MemoryImages {
            textures: HashMap::from([("asset://demo.png".to_string(), (img, (32, 24)))]),
        };

        let mut view = MarkdownView::embedded();
        view.set_markdown("![demo](asset://demo.png)\n\n![external](https://example.com/a.png)");
        view.ensure_layout(&engine, 400.0, &NoImages);
        assert_eq!(view.layout().blocks()[0].projection().text, "demo");
        let h = view.measure_height(&engine, 400.0, &resolver);
        assert!(h >= 24.0);
        assert_eq!(view.visible_image_uris(0.0), vec!["asset://demo.png"]);
        // Unhandled https:// URI stays visible as inline alt text rather than an image box.
        assert_eq!(view.layout().blocks()[2].projection().text, "external");

        let (w, h_px) = (400u32, 120u32);
        let surface = optics_gfx::Surface::offscreen_readback(&device, w, h_px).unwrap();
        let mut canvas = optics_gfx::Canvas::new(&surface).unwrap();
        let mut enc = Encoder::new().unwrap();
        view.paint(
            &mut enc,
            &engine,
            DocumentTheme::light(),
            w as f32,
            h_px as f32,
            &mut resolver,
        );
        let dl = enc.finish().unwrap();

        let mut frame = surface.begin_frame().unwrap();
        frame.request_readback().unwrap();
        let session = canvas
            .begin_session(
                &mut frame,
                optics_gfx::CanvasPassOptions {
                    clear: Some(DocumentTheme::light().background.to_packed()),
                    ..Default::default()
                },
            )
            .unwrap();
        session.submit_display_list(&dl).unwrap();
        session.end().unwrap();
        frame.submit().unwrap().present().unwrap();

        let mut px = vec![0u8; (w * h_px * 4) as usize];
        surface.read_pixels(&mut px).unwrap();
        // Inside the 32x24 green texture at top-left (embedded style = (0,0)),
        // green channel must be visibly painted.
        let px_off = ((12 * w + 16) * 4) as usize;
        assert!(px[px_off + 1] > 140 && px[px_off] < 60);

        view.ensure_layout(&engine, 400.0, &NoImages);
        assert!(view.visible_image_uris(0.0).is_empty());
        assert_eq!(view.layout().blocks()[0].projection().text, "demo");
    }
}
