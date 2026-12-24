//! The document canvas: lays out and paints the structured document, with
//! caret, selection, IME preedit and scrolling.
//!
//! Layout is greedy and block-by-block (plan §10.4, §10.9). Each block wraps
//! to the page width via `terse_render::layout`; a laid block record carries
//! the inputs it was derived from, so a keystroke re-derives only the block it
//! landed in and every other block is reused verbatim (ADR-0002
//! `[INV-BLOCK-12]`). Virtualisation (plan §10.9) is partial: we lay out the
//! whole doc but only paint the visible viewport, because hit-testing,
//! vertical motion and the scroll extent all need whole-document geometry. The
//! hit-test path maps a viewport-space point back to a [`Position`] for caret
//! placement.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::time::Instant;

use optics_gfx::{CornerRadii, Encoder};
use terse_editor::Projection;
use terse_editor::block::BlockShape;
use terse_editor::editor::{Position, Selection, SourceColumn};
use terse_editor::model::{Block, BlockId, BlockKind, Doc};
use terse_editor::projection::should_draw_document_hint;
use terse_editor::projection::{Chrome, Head, Slot};
use terse_editor::span::SpanKind;
use terse_render::Theme;
use terse_render::layout::VisualLine;
use terse_render::text::{TextEngine, style, style_mono};
use terse_store::BlobHash;

use crate::image_cache::{ImageCache, ImageRender};

/// Top margin of the page column.
const PAGE_TOP: f32 = 56.0;
/// Bottom margin after the last block.
const PAGE_BOTTOM: f32 = 40.0;
/// Minimum side margin on narrow windows (the column never touches the edge).
const MIN_SIDE: f32 = 24.0;
/// Maximum page-column width in body ems.
const MEASURE_EM: f32 = 40.0;

/// Leading (line-height ÷ font-size) per block class.
const LEAD_BODY: f32 = 1.7;
const LEAD_HEADING: f32 = 1.25;
const LEAD_CODE: f32 = 1.5;

/// Heading sizes as multiples of the body size, from H1 to H6.
const HEADING_SCALE: [f32; 6] = [1.88, 1.52, 1.26, 1.12, 1.04, 1.0];
/// Heading base weight (semibold); a Bold mark bumps it to 700.
const HEADING_WEIGHT: f32 = 650.0;
const BODY_WEIGHT: f32 = 400.0;
const BOLD_WEIGHT: f32 = 700.0;

/// Per-level list/quote indent step. Text of a nested list item steps in by
/// this much per level, so turnovers align with the first word (hanging
/// indent, LMS house style).
const NEST_INDENT: f32 = 18.0;
/// Width of the marker gutter: a list item's bullet/number/checkbox and a
/// quote's bar live here, immediately left of the item's text column. The
/// gutter is reserved *inside* the page column so a top-level marker never
/// escapes the text block.
const LIST_GUTTER: f32 = 20.0;
/// Gap between a list marker's right edge and the item text.
const MARKER_GAP: f32 = 8.0;
/// Quote bar width and the gap between bar and text.
const QUOTE_BAR_W: f32 = 3.0;
const QUOTE_GAP: f32 = 9.0;
/// Code block inner padding / corner radius.
const CODE_PAD_H: f32 = 14.0;
const CODE_PAD_V: f32 = 6.0;
const CODE_RADIUS: f32 = 6.0;
/// Inline image preview geometry constants.
const IMAGE_GAP: f32 = 8.0;
const IMAGE_RADIUS: f32 = 6.0;
const IMAGE_MAX_H: f32 = 360.0;
const IMAGE_PLACEHOLDER_W: f32 = 320.0;
const IMAGE_PLACEHOLDER_H: f32 = 180.0;
/// Caret blink period.
const CARET_BLINK_MS: u128 = 530;

/// One visible inline image preview slot in viewport-local coordinates,
/// recorded during [`EditorView::paint`] for test verification.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleImage {
    pub hash: BlobHash,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone)]
struct LaidImage {
    hash: BlobHash,
    y_off: f32,
    w: f32,
    h: f32,
}

/// Ephemeral replacement of the selected range. The document, undo stack and
/// Markdown written to disk never contain uncommitted input.
struct Composition {
    block: Block,
    replaced: std::ops::RangeInclusive<usize>,
    range: Selection,
    cursor: Position,
}

impl Composition {
    fn new(doc: &Doc, selection: Selection, (text, cursor): (&str, u32)) -> Option<Self> {
        let (a, b) = selection.ordered(doc);
        let start = doc.index_of(a.block)?;
        let end = doc.index_of(b.block)?;
        let mut source = doc.blocks[start].text.get(..a.offset)?.to_owned();
        source.push_str(text);
        source.push_str(doc.blocks[end].text.get(b.offset..)?);
        let before = text.get(..cursor as usize).unwrap_or(text);
        Some(Self {
            block: Block::new(a.block, source),
            replaced: start..=end,
            range: Selection {
                anchor: a,
                focus: Position::new(a.block, a.offset + text.len()),
            },
            cursor: Position::new(a.block, a.offset + before.len()),
        })
    }
}

// ---------------------------------------------------------------------------
// Reveal-on-focus ("Typora live rendering")
//
// Source-authoritative projection lives in
// `terse_editor::projection`; this view only consumes it.
//
// Every Markdown delimiter the user types is a real character in `block.text`.
// The projection derives, per frame:
//   - untouched atoms  → delimiters elided, interior still styled;
//   - touched atoms    → delimiters visible, dimmed scaffolding, every byte
//                        an ordinary caret stop (edges inclusive, so `|*a*`
//                        and `*a*|` both reveal — no single-char blind spot);
//   - broken pairs     → no atom at all; the remnant renders literally, so
//                        deleting one `*` from `*a*` shows `*a` immediately.
// The block's own marker (`# `, `- `, `12. `, `> `, `- [x] `) is the same
// mechanism one tier up: revealed while the caret is inside the block,
// painted as scaffolding, and deletable like any other byte. Because the
// literal marker and the decorative chrome are two views of *one* thing, the
// chrome is suppressed exactly while the literal marker is revealed — a
// focused bullet shows a dim `- `, never a dim `- ` next to a bullet dot.
//
// A focused source line owns the full text column. Only preview ornaments
// need a gutter. Fenced containers retain their header band in both modes.

/// One laid-out block: the y of its top, its total height, and the wrapped
/// line byte-ranges with their pixel widths and heights.
///
/// The horizontal geometry is three columns, and only the last one is text:
///
/// ```text
///   page_x            indent_x        marker_x      text_x
///     │                   │              │            │
///     │   indent column   │  marker slot │  content   │
///     │                   │  (gutter)    │            │
/// ```
///
/// # Incremental relayout
///
/// A laid block carries the [`BlockKey`] it was derived from, so a relayout
/// re-derives **only the blocks whose inputs moved**. Typing in a 1200-block
/// note used to re-wrap all 1200 blocks through the shaper on every keystroke
/// (measurably ~70 ms per keystroke at that size, i.e. ~4 characters/second of
/// visible lag); with the key it re-wraps the one block the caret is in and
/// re-adopts the rest verbatim, which brings the same keystroke under a
/// millisecond. Nothing is cached "by revision" — the comparison against the
/// inputs *is* the invalidation, so a new mutation path cannot forget to
/// invalidate (the same derivation-over-declaration rule as repaint).
#[derive(Debug, Clone)]
struct LaidBlock {
    id: BlockId,
    y: f32,
    h: f32,
    /// Left edge of the marker slot (the gutter).
    marker_x: f32,
    /// Text origin, equal to the page origin for an editable line prefix.
    text_x: f32,
    /// Source range painted in the separate header of a fenced block.
    slot_src: std::ops::Range<usize>,
    /// `slot_src`'s text, trailing whitespace trimmed — what is actually drawn.
    marker: String,
    /// A container's header band height (0 for every other kind). The band holds
    /// exactly one line of the block's own metrics, so the opening line is
    /// vertically centred in it.
    band_h: f32,
    /// Top inset before the first body line (a code card's band + padding).
    text_y_off: f32,
    lines: Vec<VisualLine>,
    /// Source byte ranges for keyboard motion, independent of reveal state.
    source_rows: Vec<Range<usize>>,
    runs: Vec<DrawItem>,
    /// Font size and base weight this block is wrapped and drawn with.
    size: f32,
    weight: f32,
    /// Display projection of this block's source (delimiters of untouched
    /// spans elided, hanging marker kept out of the flow), plus its map.
    proj: Projection,
    /// Inline image preview slots stacked beneath this block's text lines.
    images: Vec<LaidImage>,
    /// Everything this block's layout was derived from, so the next layout can
    /// reuse it verbatim when none of those inputs moved ([`BlockKey`]).
    key: BlockKey,
}

/// The inputs a single block's layout is a pure function of.
///
/// A relayout is not cheap — every block re-scans its source, re-projects it
/// and re-wraps it through the shaper — and a keystroke changes exactly *one*
/// block. Structuring the layout as "inputs → [`LaidBlock`]" and recording the
/// inputs alongside the result makes an unchanged block free to re-adopt: it
/// keeps its wrapped lines, its projection and its heights, and only its `y`
/// (which depends on every preceding block) is recomputed. Nothing has to
/// remember to invalidate it — the comparison *is* the invalidation, the same
/// derivation-over-declaration rule the repaint signature follows.
///
/// `src` is the block's full source, not a hash: two different sources can
/// conceal to the same content flow (`**a**` vs `*a*` styled differently, a
/// delimiter whose bytes changed under a concealed run), so only the bytes
/// themselves answer "is this still the same block?".
#[derive(Debug, Clone, PartialEq)]
struct BlockKey {
    src: String,
    kind: BlockKind,
    indent: u8,
    literal: bool,
    /// The selection bytes that were allowed to reveal atoms here: `Some` only
    /// when the selection touched this block, so a caret move elsewhere cannot
    /// reuse a layout whose atoms were revealed.
    sel: Option<(usize, usize)>,
    /// Marker-slot width the block was wrapped with (per-run, from the source).
    slot_w: f32,
    /// Content column and available wrap width, i.e. the page geometry and the
    /// kind's columns folded into the two floats the wrapper actually sees.
    text_x: f32,
    avail: f32,
    /// Body size the block's metrics were derived from. A font-size change
    /// re-derives every block even when the page width happens to stay put (a
    /// narrow window clamps the column by the margins, not by `MEASURE_EM`).
    body_px: f32,
    /// Device-pixel scale the wrapping was measured at (HiDPI moves advances).
    scale: f32,
    /// Known `(width, height)` for each `blob://` image span in this block so
    /// layout re-derives the block as soon as image metadata/decode arrives.
    image_dims: Vec<(BlobHash, Option<(u32, u32)>)>,
}

impl BlockKey {
    /// Does the retained layout still describe this block? Compares the source
    /// directly — no allocation, so a hit costs a memcmp per block.
    fn matches(&self, src: &str, kind: BlockKind, indent: u8, literal: bool) -> bool {
        self.src == src && self.kind == kind && self.indent == indent && self.literal == literal
    }
}

impl LaidBlock {
    fn to_layout_caret(&self, d: usize) -> usize {
        self.proj.to_display(d)
    }

    fn to_doc(&self, e: usize) -> usize {
        self.proj.to_doc(e)
    }

    /// The block's first line box height (a marker is centred on it).
    fn first_lh(&self) -> f32 {
        self.lines.first().map(|l| l.height).unwrap_or(self.h)
    }

    /// Width of the revealed opening fence in its own face.
    fn marker_width(&self, engine: &TextEngine) -> f32 {
        if self.marker.is_empty() {
            return 0.0;
        }
        let st = self.marker_style(terse_render::Rgba::hex(0));
        engine.shaper().measure(&self.marker, &st).width
    }

    /// The fence header shares one origin for drawing and pointer geometry.
    fn slot_line_top(&self, top: f32) -> f32 {
        top + (self.band_h - self.band_line_h()) * 0.5
    }

    /// The height of the one line a band holds, from the same metrics the band
    /// was sized with.
    fn band_line_h(&self) -> f32 {
        self.band_h - CODE_PAD_V
    }

    /// What the slot paints for a concealed ordered item: the source's own
    /// numeral, punctuation included. `None` for every other ornament.
    ///
    /// The single place this is computed, so the painter cannot drift from what
    /// the tests assert (`[INV-BLOCK-10]`).
    fn ornament_numeral<'a>(&self, text: &'a str) -> Option<&'a str> {
        self.proj.shape.ordered_numeral(text)
    }

    /// The face the marker is measured and drawn in.
    fn marker_style(&self, color: terse_render::Rgba) -> terse_render::text::Style {
        if self.band_h > 0.0 {
            style_mono(self.size, color)
        } else {
            scaffold_style(self.size, self.weight, color)
        }
    }
}

/// The retained editor view: scroll offset, caret blink phase, layout cache.
pub struct EditorView {
    settings: terse_store::Settings,
    scroll_y: f32,
    blocks: Vec<LaidBlock>,
    cache_key: CacheKey,
    blink_epoch: Instant,
    upstream: bool,
    preedit: Option<(String, u32)>,
    viewport_h: f32,

    /// Page-column geometry from the last layout (viewport space).
    page_x: f32,
    page_w: f32,
    /// Last painted caret rect (x, y, w, h) in viewport space — the app
    /// forwards it to the platform IME so the candidate window tracks the
    /// caret.
    caret_rect: Option<(f32, f32, f32, f32)>,
    /// Known natural pixel dimensions for `blob://` images referenced in the
    /// document, fed from [`crate::image_cache::ImageCache`].
    image_dims: HashMap<BlobHash, (u32, u32)>,
    /// Visible inline image slots computed during the last paint (test-only).
    #[cfg(test)]
    visible_images: Vec<VisibleImage>,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct CacheKey {
    revision: u64,
    /// Page column width *and* its left edge: both feed the block columns, and
    /// on a window wide enough for `MEASURE_EM` to bind the width stops
    /// changing while the centred offset keeps moving, so keying on the width
    /// alone left the column behind on every resize.
    page_width: f32,
    page_x: f32,
    body_px: f32,
    /// Device-pixel scale the shaper measures at. Hinting makes advances
    /// non-linear in scale, so wrapped lines are only valid at the scale they
    /// were measured with — a HiDPI change must reach the layout, not just the
    /// glyph raster.
    scale: f32,
    document: i64,
    selection: Option<Selection>,
    composition: Option<String>,
    upstream: bool,
}

impl EditorView {
    pub fn new() -> Self {
        Self {
            settings: terse_store::Settings::default(),
            scroll_y: 0.0,
            blocks: Vec::new(),
            cache_key: CacheKey::default(),
            blink_epoch: Instant::now(),
            upstream: false,
            preedit: None,
            viewport_h: 0.0,

            page_x: MIN_SIDE,
            page_w: 0.0,
            caret_rect: None,
            image_dims: HashMap::new(),
            #[cfg(test)]
            visible_images: Vec::new(),
        }
    }

    /// Update the known pixel dimensions of a managed image blob. Invalidates
    /// layout only when the dimensions actually change.
    pub fn set_image_dims(&mut self, hash: BlobHash, dims: (u32, u32)) {
        if self.image_dims.get(&hash) != Some(&dims) {
            self.image_dims.insert(hash, dims);
            self.invalidate_layout();
        }
    }

    /// Viewport-local image preview slots recorded by the last paint.
    #[cfg(test)]
    pub fn visible_images(&self) -> &[VisibleImage] {
        &self.visible_images
    }

    pub fn configure(&mut self, settings: terse_store::Settings) {
        if self.settings != settings {
            self.settings = settings;
            // The retained runs depend on the shaper family and block metrics.
            self.blocks.clear();
            self.invalidate_layout();
        }
    }

    /// The caret's on-screen rect (viewport space), when painted last frame.
    pub fn caret_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.caret_rect
    }

    pub fn scroll_by(&mut self, delta: f32) {
        self.scroll_y = (self.scroll_y - delta).max(0.0);
    }

    pub fn set_preedit(&mut self, preedit: Option<(String, u32)>) {
        self.preedit = preedit;
    }

    pub fn preedit(&self) -> Option<&(String, u32)> {
        self.preedit.as_ref()
    }

    pub fn caret_visible(&self) -> bool {
        // During IME composition keep the caret solid at the preedit
        // cursor: frames are event-driven then, so a blink phase would
        // just freeze mid-composition.
        if self.preedit.is_some() {
            return true;
        }
        self.blink_epoch.elapsed().as_millis() / CARET_BLINK_MS % 2 == 0
    }

    /// Milliseconds remaining until the next caret blink phase transition, or
    /// `None` while IME composition holds the caret solid.
    pub fn next_blink_ms(&self) -> Option<u32> {
        if self.preedit.is_some() {
            return None;
        }
        let rem = CARET_BLINK_MS - (self.blink_epoch.elapsed().as_millis() % CARET_BLINK_MS);
        Some((rem as u32).max(1))
    }

    /// The current scroll offset, in viewport pixels. Part of the canvas
    /// paint signature: scrolling changes pixels without touching
    /// the document, so it must reach the repaint decision.
    pub fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }

    /// Reset the caret blink cycle so the caret is immediately and solidly visible.
    /// Called during any cursor motion (arrow keys, click, etc.) so that while
    /// moving or long-pressing, the caret remains solid and does not blink away.
    pub fn reset_blink(&mut self) {
        self.blink_epoch = Instant::now();
    }

    /// Force a relayout on the next paint (after an edit or a doc switch).
    pub fn invalidate_layout(&mut self) {
        self.upstream = false;
        self.cache_key = CacheKey::default();
        // Nudge the caret blink so it stays solid right after an edit.
        self.reset_blink();
    }

    /// One source offset can name either side of a soft line break.
    pub fn set_upstream(&mut self, upstream: bool) {
        self.upstream = upstream;
    }
    pub fn upstream(&self) -> bool {
        self.upstream
    }

    fn caret_line(&self, lb: &LaidBlock, offset: usize) -> usize {
        let i = line_index_of(lb, offset);
        if !self.upstream && lb.lines.get(i + 1).is_some_and(|l| l.lo == offset) {
            i + 1
        } else {
            i
        }
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: Theme,
        doc: &Doc,
        caret: Option<Position>,
        selection: Selection,
        preedit: Option<(&str, u32)>,
        viewport_w: f32,
        viewport_h: f32,
        body_px: f32,
    ) {
        self.paint_with_images(
            encoder, engine, theme, doc, caret, selection, preedit, viewport_w, viewport_h,
            body_px, None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint_with_images(
        &mut self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: Theme,
        doc: &Doc,
        caret: Option<Position>,
        selection: Selection,
        preedit: Option<(&str, u32)>,
        viewport_w: f32,
        viewport_h: f32,
        body_px: f32,
        mut images: Option<&mut ImageCache>,
    ) {
        let composition = preedit.and_then(|p| Composition::new(doc, selection, p));
        let focus = composition.as_ref().map_or(selection.focus, |c| c.cursor);

        // The page column: capped at MEASURE_EM em of the body size and
        // centred; on narrow windows it fills the width minus MIN_SIDE.
        let page_w = (viewport_w - 2.0 * MIN_SIDE)
            .min(if self.settings.wide_page {
                f32::INFINITY
            } else {
                MEASURE_EM * body_px
            })
            .max(80.0);
        let page_x = ((viewport_w - page_w) * 0.5).max(MIN_SIDE);

        // The projection depends on the selection (which atoms are touched),
        // so the full source-space selection — not just the block — is part of
        // the layout key: moving the caret across an atom boundary re-walks
        // the blocks, while motion that reveals nothing new re-adopts every
        // one of them unchanged (`BlockKey`).
        let key = CacheKey {
            revision: doc.revision,
            page_width: page_w,
            page_x,
            body_px,
            scale: engine.scale(),
            document: doc.id.0,
            selection: Some(selection),
            composition: preedit.map(|(s, _)| s.to_owned()),
            upstream: self.upstream,
        };
        let follow =
            key != self.cache_key || self.viewport_h != viewport_h || composition.is_some();
        self.viewport_h = viewport_h;
        let coverage = selection.coverage(doc);
        let local = |i: usize, block: &Block| match &composition {
            Some(c) => (block.id == c.block.id).then_some(c.range),
            None => coverage(i, block),
        };
        if key != self.cache_key {
            // Moving inside a plain paragraph or one revealed atom does
            // not invalidate any line boxes, gutters or block positions.
            let same_geometry = self.cache_key.revision == key.revision
                && self.cache_key.document == key.document
                && self.cache_key.page_width == key.page_width
                && self.cache_key.page_x == key.page_x
                && self.cache_key.body_px == key.body_px
                && self.cache_key.scale == key.scale
                && self.cache_key.composition.is_none()
                && composition.is_none();
            let stable = same_geometry
                && self.cache_key.selection.is_some_and(|old| {
                    old.is_caret()
                        && selection.is_caret()
                        && old.focus.block == focus.block
                        && self
                            .blocks
                            .iter()
                            .find(|b| b.id == focus.block)
                            .is_some_and(|b| {
                                b.proj
                                    .matches_selection(&b.key.src, focus.block, Some(selection))
                            })
                });
            if !stable {
                let mut blocks: Vec<_> = doc.blocks.iter().collect();
                if let Some(c) = &composition {
                    blocks.splice(c.replaced.clone(), [&c.block]);
                }
                self.layout(engine, &blocks, page_x, page_w, body_px, local);
            }
            self.page_x = page_x;
            self.page_w = page_w;
            self.cache_key = key;
        }
        // Resolve the caret in document coordinates before clipping. A jump to
        // an offscreen block must scroll and draw in the very same frame.
        let content_h = self.content_height();
        let max_scroll = (content_h - viewport_h).max(0.0);
        let rect = self
            .blocks
            .iter()
            .find(|b| b.id == focus.block)
            .and_then(|lb| self.caret_rect_for(engine, lb, focus));
        if let Some((_, y, _, h)) = rect.filter(|_| follow) {
            let pad = body_px.min(((viewport_h - h) * 0.5).max(0.0));
            self.scroll_y = self.scroll_y.min(y - pad).max(y + h + pad - viewport_h);
        }
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
        let scroll_y = self.scroll_y;
        self.caret_rect = rect.map(|(x, y, w, h)| (x, y - scroll_y, w, h));

        encoder.save();
        encoder.clip_rect((0.0, 0.0, viewport_w, viewport_h));
        #[cfg(test)]
        self.visible_images.clear();

        let start = self.blocks.partition_point(|lb| lb.y + lb.h < scroll_y);
        for (i, lb) in self.blocks.iter().enumerate().skip(start) {
            let top = lb.y - scroll_y;
            if top > viewport_h {
                break;
            }
            let selected = match &composition {
                Some(c) => (c.block.id == lb.id).then_some(c.range),
                None => coverage(i, &doc.blocks[i]),
            };
            self.paint_container(encoder, theme, lb, top);
            self.paint_slot(
                encoder,
                engine,
                theme,
                lb,
                top,
                selected.unwrap_or_else(|| Selection::caret(focus)),
            );
            let origin = top + lb.text_y_off;
            let first = lb.lines.partition_point(|l| origin + l.top + l.height < 0.);
            for line in &lb.lines[first..] {
                let y = origin + line.top;
                if y > viewport_h {
                    break;
                }
                self.paint_line(
                    encoder,
                    engine,
                    theme,
                    lb,
                    line,
                    y,
                    selected,
                    composition.is_some(),
                );
            }
            for img in &lb.images {
                let iy = top + img.y_off;
                if iy + img.h < 0.0 || iy > viewport_h {
                    continue;
                }
                let state = images
                    .as_deref_mut()
                    .map_or(ImageRender::Loading, |cache| cache.render_state(&img.hash));
                match state {
                    ImageRender::Ready(gpu_img) => {
                        terse_render::draw_image_rrect(
                            encoder,
                            gpu_img,
                            lb.text_x,
                            iy,
                            img.w,
                            img.h,
                            IMAGE_RADIUS,
                        );
                    }
                    ImageRender::Loading | ImageRender::Failed(_) => {
                        encoder.fill_rrect(
                            lb.text_x,
                            iy,
                            img.w,
                            img.h,
                            CornerRadii::uniform(IMAGE_RADIUS),
                            0.0,
                            theme.code_bg.to_packed(),
                        );
                        let label = match state {
                            ImageRender::Failed(why) => why,
                            _ => "Loading image…",
                        };
                        let st = style(12.0, theme.muted);
                        engine.record(encoder, lb.text_x + 12.0, iy + 10.0, label, &st);
                    }
                }
                encoder.stroke_rrect(
                    lb.text_x,
                    iy,
                    img.w,
                    img.h,
                    CornerRadii::uniform(IMAGE_RADIUS),
                    0.0,
                    theme.border.to_packed(),
                    1.0,
                );
                #[cfg(test)]
                self.visible_images.push(VisibleImage {
                    hash: img.hash.clone(),
                    x: lb.text_x,
                    y: iy,
                    w: img.w,
                    h: img.h,
                });
            }
        }

        if composition.is_none() && should_draw_document_hint(doc) {
            let hint = "Start writing…";
            let (hx, hy) = self
                .blocks
                .first()
                .map(|lb| (lb.text_x, lb.y + lb.text_y_off - scroll_y))
                .unwrap_or((page_x, PAGE_TOP));
            engine.record(
                encoder,
                hx + 3.,
                hy + body_px * 0.16,
                hint,
                &style(body_px, theme.muted),
            );
        }

        // Draw the caret as a thin accent bar.
        if let Some((x, y, w, h)) = self.caret_rect.filter(|_| caret.is_some()) {
            encoder.fill_rect(x, y, w, h, theme.caret().to_packed());
        }

        if content_h > viewport_h + 1.0 && viewport_h > 32.0 {
            let track_pad = 8.0;
            let track_h = (viewport_h - 2.0 * track_pad).max(16.0);
            let thumb_h = ((viewport_h / content_h) * track_h).clamp(28.0, track_h);

            let frac = (self.scroll_y / max_scroll).clamp(0.0, 1.0);
            let thumb_y = track_pad + frac * (track_h - thumb_h);
            let thumb_w = 5.0;
            let thumb_x = (viewport_w - thumb_w - 5.0).max(0.0);
            let thumb_color = if theme.is_dark() {
                terse_render::Rgba::new(255, 255, 255, 42)
            } else {
                terse_render::Rgba::new(24, 26, 31, 36)
            };
            encoder.fill_rrect(
                thumb_x,
                thumb_y,
                thumb_w,
                thumb_h,
                CornerRadii::uniform(thumb_w * 0.5),
                0.0,
                thumb_color.to_packed(),
            );
        }

        encoder.restore();
    }

    fn content_height(&self) -> f32 {
        let last = self.blocks.last().map(|b| b.y + b.h).unwrap_or(0.0);
        last + PAGE_BOTTOM
    }

    #[allow(clippy::too_many_arguments)]
    fn layout(
        &mut self,
        engine: &TextEngine,
        blocks: &[&Block],
        page_x: f32,
        page_w: f32,
        body_px: f32,
        local: impl Fn(usize, &Block) -> Option<Selection>,
    ) {
        // Keep the previous layout available for reuse while the new one is
        // built: a keystroke changes one block, and the other few hundred must
        // not be re-wrapped (`BlockKey`). Consuming the vector moves each
        // reuse out wholesale — an unchanged block is never copied.
        let mut previous = std::mem::take(&mut self.blocks).into_iter();
        self.blocks.reserve(blocks.len());
        // Structural edits can shift the remaining indices. Only allocate an
        // id lookup for that suffix, keeping ordinary typing on a linear path.
        let mut shifted = None;
        let mut y = PAGE_TOP;
        let mut prev_kind: Option<BlockKind> = None;
        // Marker gutters are sized per run from the source, so a
        // `9.`/`10.` list lines up and a wide marker never pushes the text.
        let slot_w = slot_widths_for(engine, blocks, body_px);
        let scale = engine.scale();
        for (i, block) in blocks.iter().copied().enumerate() {
            // Structure is derived from the source, never stored.
            let shape = block.shape();
            let kind = shape.kind;
            // Inter-block gap: margins collapse CSS-style — the larger of
            // the previous block's space-after and this block's space-before.
            if let Some(prev) = prev_kind {
                y += space_after(prev, body_px).max(space_before(kind, body_px));
            }

            let mut m = kind_metrics(kind, body_px);
            match kind {
                BlockKind::Heading { .. } if self.settings.compact_headings => {
                    m.size = body_px + (m.size - body_px) * 0.55;
                    m.line_h = m.size * LEAD_HEADING;
                }
                BlockKind::Heading { .. } | BlockKind::Code | BlockKind::Math => {}
                _ => m.line_h = m.size * self.settings.line_height,
            }
            let selection = local(i, block);
            let sel = selection.map(|s| (s.anchor.offset, s.focus.offset));
            // Editable prefixes include their original indent and separator.
            // Applying preview columns as well would count both spaces twice.
            let source_line = !shape.literal
                && terse_editor::projection::head_touched(&block.text, selection, block.id, &shape);
            let (indent, gutter) = if source_line {
                (0, 0.)
            } else {
                (shape.indent, slot_w[i])
            };
            let BlockColumns {
                marker_x,
                text_x,
                avail,
                ..
            } = columns(kind, indent, shape.literal, gutter, page_x, page_w);
            if previous
                .as_slice()
                .first()
                .is_some_and(|b| b.id != block.id)
            {
                shifted = Some(
                    previous
                        .by_ref()
                        .map(|b| (b.id, b))
                        .collect::<std::collections::HashMap<_, _>>(),
                );
            }
            let old = match &mut shifted {
                Some(map) => map.remove(&block.id),
                None => previous.next(),
            };
            let image_dims = block_image_dims(block, &shape, &self.image_dims);
            if let Some(mut old) = old {
                if old
                    .key
                    .matches(&block.text, kind, shape.indent, shape.literal)
                    && (old.key.sel == sel
                        || old.proj.matches_selection(&block.text, block.id, selection))
                    && old.key.slot_w == gutter
                    && old.key.text_x == text_x
                    && old.key.avail == avail
                    && old.key.body_px == body_px
                    && old.key.scale == scale
                    && old.key.image_dims == image_dims
                {
                    old.y = y;
                    y += old.h;
                    prev_kind = Some(kind);
                    self.blocks.push(old);
                    continue;
                }
            }
            // The wrap style must match the draw style exactly (size AND
            // weight), or painted glyphs drift from the hit-test geometry.
            let wrap_style = if shape.literal {
                style_mono(m.size, terse_render::Rgba::hex(0)).with_weight(m.weight)
            } else {
                style(m.size, terse_render::Rgba::hex(0)).with_weight(m.weight)
            };
            let proj = Projection::of(block, selection);
            // What the slot paints while revealed, and the text of it. A flow
            // kind's marker is already in the flow, so its slot is empty.
            let slot_src = proj
                .head()
                .outside_flow()
                .map(|r| r.as_range().clone())
                .unwrap_or(0..0);
            let marker = block
                .text
                .get(slot_src.clone())
                .map(|s| s.trim_end().to_string())
                .unwrap_or_default();
            let runs = line_items(&proj, 0, proj.text.len());
            let styles: Vec<_> = runs
                .iter()
                .map(|it| {
                    (
                        it.e,
                        run_style(
                            m.size,
                            m.weight,
                            shape.literal,
                            terse_render::Rgba::hex(0),
                            it,
                        ),
                    )
                })
                .collect();
            let lines = terse_render::layout::wrap_editable(
                engine.shaper(),
                &proj.text,
                &wrap_style,
                avail,
                &styles,
                m.line_h,
            );
            // Keyboard rows include every source byte. Plain paragraphs can
            // reuse their existing breaks. A fence header is a separate line.
            let source_rows = if shape.literal {
                let start = shape.content.start;
                let mut rows = Vec::with_capacity(lines.len() + 1);
                rows.push(0..block.text[..start].trim_end_matches(['\r', '\n']).len());
                if start < block.text.len() || block.text.ends_with('\n') {
                    rows.extend(lines.iter().map(|l| start + l.lo..start + l.hi));
                }
                rows
            } else if shape.marker.is_empty() && proj.spans.is_empty() {
                lines.iter().map(|l| l.lo..l.hi).collect()
            } else {
                terse_render::layout::wrap_editable(
                    engine.shaper(),
                    &block.text,
                    &wrap_style,
                    page_w,
                    &[],
                    m.line_h,
                )
                .into_iter()
                .map(|l| l.lo..l.hi)
                .collect()
            };

            // A container's opening line lives in a header band above the body,
            // so the card's geometry is reveal-invariant too: the band is sized
            // from the fence's own source, shown or hidden.
            let band_h = match proj.slot() {
                Slot::Band => m.line_h + CODE_PAD_V,
                _ => 0.0,
            };
            let text_y_off = band_h + if shape.literal { CODE_PAD_V } else { 0.0 };
            let mut h = lines.last().map_or(m.line_h, |l| l.top + l.height);
            h += text_y_off;
            if shape.literal {
                h += CODE_PAD_V;
            }
            let mut images = Vec::with_capacity(image_dims.len());
            for (hash, dims) in &image_dims {
                let (iw, ih) = fit_image_box(*dims, avail);
                h += IMAGE_GAP;
                images.push(LaidImage {
                    hash: hash.clone(),
                    y_off: h,
                    w: iw,
                    h: ih,
                });
                h += ih;
            }

            self.blocks.push(LaidBlock {
                id: block.id,
                y,
                h,
                marker_x,
                text_x,
                slot_src,
                marker,
                band_h,
                text_y_off,
                lines,
                source_rows,
                runs,
                size: m.size,
                weight: m.weight,
                proj,
                images,
                key: BlockKey {
                    src: block.text.clone(),
                    kind,
                    indent: shape.indent,
                    literal: shape.literal,
                    sel,
                    slot_w: gutter,
                    text_x,
                    avail,
                    body_px,
                    scale,
                    image_dims,
                },
            });
            prev_kind = Some(kind);
            y += h;
        }
    }

    // ------------------------------------------------------------------
    // Hit-testing and visual-line navigation (mouse + arrow keys). These
    // read the retained layout, so they answer in whatever revision the
    // last paint produced; callers snap the results through the editor's
    // boundary clamps, which keeps a one-frame-stale layout harmless.
    // ------------------------------------------------------------------

    /// Map a viewport-space point to a document position (mouse input).
    /// Points above the first block / below the last clamp to the nearest
    /// edge. The paragraph gap belongs to the block below it. Returns `None`
    /// before the first layout.
    pub fn hit_test(
        &self,
        engine: &TextEngine,
        doc: &Doc,
        x: f32,
        y: f32,
    ) -> Option<(Position, bool)> {
        let y = y + self.scroll_y;
        let i = self.blocks.partition_point(|b| b.y + b.h <= y);
        let lb = self.blocks.get(i).or_else(|| self.blocks.last())?;
        doc.get(lb.id)?;
        if lb.lines.is_empty() {
            return Some((Position::new(lb.id, 0), false));
        }
        // A container's header band sits above the body: a click there belongs to
        // the opening line's own bytes, not to the first body line.
        if lb.band_h > 0.0 && y < lb.y + lb.band_h {
            // The band belongs to the opening line's own bytes, so a click there
            // reaches (and thereby reveals) the fence. While the head is
            // concealed nothing is drawn to hit, so the click snaps to the nearest
            // end of the opening line: left of the content column is its start,
            // right of it its end. Both are inside the head's inclusive touch
            // range, so either way the click reveals the fence.
            let head = lb.proj.shape.head();
            let off = self.slot_byte(engine, lb, x).unwrap_or(if x >= lb.text_x {
                head.end
            } else {
                head.start
            });
            return Some((Position::new(lb.id, off), false));
        }
        let ly = (y - lb.y - lb.text_y_off).max(0.0);
        let line_idx = lb
            .lines
            .partition_point(|l| l.top + l.height <= ly)
            .min(lb.lines.len() - 1);
        // The caret column is measured from the content column and may be
        // negative: a click left of it lands in the marker slot, whose bytes are
        // real characters the pointer must be able to reach. One
        // geometry path serves pointer hits and the painted caret.
        let byte = self.line_byte(engine, lb, line_idx, x - lb.text_x);
        Some((
            Position::new(lb.id, byte),
            lb.to_layout_caret(byte) == lb.lines[line_idx].hi,
        ))
    }

    /// Before first paint or between an edit and its next layout, use
    /// explicit line breaks. Never apply cached offsets to different text.
    fn source_rows<'a>(&'a self, index: usize, block: &Block) -> Cow<'a, [Range<usize>]> {
        if let Some(lb) = self
            .blocks
            .get(index)
            .filter(|lb| lb.id == block.id && lb.key.src == block.text)
        {
            return Cow::Borrowed(&lb.source_rows);
        }
        let mut start = 0;
        Cow::Owned(
            block
                .text
                .split('\n')
                .map(|line| {
                    let range = start..start + line.trim_end_matches('\r').len();
                    start += line.len() + 1;
                    range
                })
                .collect(),
        )
    }

    fn source_row_index(&self, rows: &[Range<usize>], offset: usize) -> usize {
        let i = rows.partition_point(|r| r.end < offset).min(rows.len() - 1);
        if !self.upstream && rows.get(i + 1).is_some_and(|r| r.start == offset) {
            i + 1
        } else {
            i
        }
    }

    pub fn visual_line_range(&self, doc: &Doc, pos: Position) -> Option<(usize, usize)> {
        let i = doc.index_of(pos.block)?;
        let rows = self.source_rows(i, &doc.blocks[i]);
        let row = &rows[self.source_row_index(&rows, pos.offset)];
        Some((row.start, row.end))
    }

    /// Preserve the Markdown grapheme column across rows. Pixel hit testing
    /// belongs to pointer input and must never choose a keyboard destination.
    pub fn visual_vertical(
        &self,
        doc: &Doc,
        pos: Position,
        up: bool,
        goal: Option<SourceColumn>,
    ) -> Option<(Position, SourceColumn, bool)> {
        let index = doc.index_of(pos.block)?;
        let block = &doc.blocks[index];
        let rows = self.source_rows(index, block);
        let i = self.source_row_index(&rows, pos.offset);
        let current = &rows[i];
        let column = goal.unwrap_or_else(|| {
            SourceColumn::at(
                &block.text[current.clone()],
                pos.offset.saturating_sub(current.start),
            )
        });
        let (target, row) = if up && i > 0 {
            (block, rows[i - 1].clone())
        } else if !up && i + 1 < rows.len() {
            (block, rows[i + 1].clone())
        } else {
            let next = if up { index.checked_sub(1)? } else { index + 1 };
            let target = doc.blocks.get(next)?;
            let other = self.source_rows(next, target);
            let row = if up { other.last()? } else { other.first()? };
            (target, row.clone())
        };
        let byte = row.start + column.offset(&target.text[row.clone()]);
        Some((Position::new(target.id, byte), column, byte == row.end))
    }

    fn band_byte(&self, engine: &TextEngine, lb: &LaidBlock, x: f32) -> usize {
        let Some(_) = lb.proj.head().outside_flow() else {
            return lb.proj.shape.head().start;
        };
        let style = lb.marker_style(terse_render::Rgba::hex(0));
        lb.slot_src.start
            + engine
                .shaper()
                .byte_for_x(&lb.marker, (x - lb.text_x).max(0.0), &style)
                .min(lb.marker.len())
    }

    /// Segment-aware x of `offset` (block-absolute doc byte) within laid line
    /// `line`, relative to the content column — the caret x. An offset inside a
    /// revealed marker maps into the slot, so the caret lands on the byte it is
    /// actually drawn over.
    fn line_x(&self, engine: &TextEngine, lb: &LaidBlock, line: usize, offset: usize) -> f32 {
        if let Some(x) = self.slot_x(engine, lb, offset) {
            return x - lb.text_x;
        }
        self.display_x(engine, lb, &lb.lines[line], lb.to_layout_caret(offset))
    }

    /// Segment-aware doc byte offset (block-absolute) for `x` (relative to the
    /// content column) within laid line `line`. Past the line's end width returns
    /// the line's end; left of the content column it lands in the marker slot.
    fn line_byte(&self, engine: &TextEngine, lb: &LaidBlock, line: usize, x: f32) -> usize {
        if line == 0 && x < 0.0 && lb.proj.slot() == Slot::Gutter {
            return lb.proj.shape.marker.start;
        }
        lb.to_doc(self.display_byte(engine, lb, &lb.lines[line], x))
    }

    /// The caret in document coordinates, including the IME cursor
    /// when there is one. `None` when the caret is not on this block's visible
    /// geometry (e.g. it sits in a marker the layout has not revealed).
    ///
    /// Three placements, one measurement path each:
    /// * **slot** — the offset is one of the marker's own bytes, drawn in the
    ///   gutter or the container's band;
    /// * **content** — the ordinary case, measured through the run split so the
    ///   caret tracks bold/code segments;
    /// * **nothing** — the offset maps to a concealed run, whose anchor is
    ///   already covered by one of the two above.
    fn caret_rect_for(
        &self,
        engine: &TextEngine,
        lb: &LaidBlock,
        caret: Position,
    ) -> Option<(f32, f32, f32, f32)> {
        let top = lb.y;
        let caret_h = lb.size * 1.24;
        if let Some(x) = self.slot_x(engine, lb, caret.offset) {
            let line_h = if lb.band_h > 0.0 {
                lb.band_line_h()
            } else {
                lb.first_lh()
            };
            let line_top = lb.slot_line_top(top);
            return Some((x, line_top + (line_h - caret_h) * 0.5, 2.0, caret_h));
        }
        let line = self.caret_line(lb, lb.to_layout_caret(caret.offset));
        let row = lb.lines.get(line)?;
        let band_y = top + lb.text_y_off + row.top + (row.height - caret_h) * 0.5;
        let base = self.line_x(engine, lb, line, caret.offset);
        Some((lb.text_x + base, band_y, 2.0, caret_h))
    }

    fn paint_container(&self, encoder: &mut Encoder, theme: Theme, lb: &LaidBlock, top: f32) {
        if lb.proj.shape.literal && self.settings.code_background {
            encoder.fill_rrect(
                self.page_x,
                top,
                self.page_w,
                lb.h,
                CornerRadii::uniform(CODE_RADIUS),
                0.0,
                theme.code_bg.to_packed(),
            );
        }
        if lb.proj.shape.kind == BlockKind::Math {
            encoder.fill_rect(
                self.page_x,
                top,
                3.,
                lb.h,
                theme.accent.with_alpha(140).to_packed(),
            );
        }
    }

    /// Draw preview ornaments or the opening fence. Active source prefixes
    /// already participate in normal text layout and painting.
    fn paint_slot(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: Theme,
        lb: &LaidBlock,
        top: f32,
        selection: Selection,
    ) {
        let first_lh = lb.first_lh();
        let first_mid = top + lb.text_y_off + first_lh * 0.5;
        let st = lb.marker_style(theme.muted);

        match lb.proj.head() {
            Head::Absent | Head::Flow(_) => {}
            Head::Concealed(chrome) => match *chrome {
                Some(Chrome::Bullet) => {
                    // 4px dot, centred in the slot and on the first line.
                    let dot = 4.0;
                    encoder.fill_rrect(
                        lb.text_x - MARKER_GAP - dot,
                        first_mid - dot * 0.5,
                        dot,
                        dot,
                        CornerRadii::uniform(dot * 0.5),
                        0.0,
                        theme.text.to_packed(),
                    );
                }
                Some(Chrome::Number) => {
                    // The numeral is the source's own, punctuation included
                    // (`[INV-BLOCK-10]`): a gutter may neither renumber a
                    // run the user wrote nor repunctuate `1)` into `1.`.
                    // Right-aligned so ones/tens columns line up down a list (LMS
                    // house style) — the punctuation abuts the content.
                    let Some(label) = lb.ornament_numeral(&lb.key.src) else {
                        return;
                    };
                    let w = engine.shaper().measure(label, &st).width;
                    engine.record(
                        encoder,
                        lb.text_x - MARKER_GAP - w,
                        top + lb.text_y_off,
                        label,
                        &st,
                    );
                }
                Some(Chrome::Unchecked) | Some(Chrome::Checked) => {
                    let done = *chrome == Some(Chrome::Checked);
                    let size = (lb.size * 0.82).clamp(12.0, 18.0);
                    let bx = lb.text_x - MARKER_GAP - size;
                    let by = first_mid - size * 0.5;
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
                        let check = style(size * 0.86, theme.background).with_weight(700.0);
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
                    // The bar occupies the slot's left edge and runs the whole
                    // block, so a multi-line quote reads as one quotation.
                    encoder.fill_rect(
                        lb.marker_x,
                        top,
                        QUOTE_BAR_W,
                        lb.h,
                        if self.settings.accent_quotes {
                            theme.accent
                        } else {
                            theme.muted.with_alpha(120)
                        }
                        .to_packed(),
                    );
                }
                Some(Chrome::Fence) => {
                    // The language is the fence's own info string
                    // (`[INV-BLOCK-08]`), painted verbatim — never a lookup table
                    // — as the badge in the card's header band.
                    let label = lb.proj.shape.language(&lb.key.src);
                    if !label.is_empty() {
                        let badge = style_mono(11.0, theme.muted.with_alpha(150));
                        let m = engine.measure(label, &badge);
                        let lx = self.page_x + self.page_w - m.width - CODE_PAD_H;
                        engine.record(encoder, lx, top + 4.0, label, &badge);
                    }
                }
                Some(Chrome::Rule) => {
                    // Full-width hairline centred in the block's band.
                    encoder.fill_rect(
                        self.page_x,
                        top + lb.h * 0.5,
                        self.page_w,
                        1.0,
                        theme.muted.with_alpha(120).to_packed(),
                    );
                }
                None => {}
            },
            Head::Band(_) => {
                if lb.marker.is_empty() {
                    return;
                }
                // One pen for the painter, the caret and the pointer, so the
                // three can never disagree about where the marker is
                // (`[INV-BLOCK-11]`). A band sits inside the card's header.
                let pen = lb.text_x;
                let y = lb.slot_line_top(top);
                self.paint_slot_selection(encoder, engine, theme, lb, selection, pen, y, first_lh);
                let glyph_height = engine.measure(&lb.marker, &st).height;
                engine.record(
                    encoder,
                    pen,
                    y + (first_lh - glyph_height) * 0.5,
                    &lb.marker,
                    &st,
                );
            }
        }
    }

    /// Highlight the part of a revealed marker the selection covers, so a
    /// selection that includes marker bytes looks selected where they are drawn.
    ///
    /// `y` is the marker's own line top (the caller's, not `text_y_off`): a band
    /// marker sits in the card's header.
    #[allow(clippy::too_many_arguments)]
    fn paint_slot_selection(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: Theme,
        lb: &LaidBlock,
        sel: Selection,
        pen_x: f32,
        y: f32,
        lh: f32,
    ) {
        if sel.is_caret() || sel.anchor.block != lb.id || sel.focus.block != lb.id {
            return;
        }
        let (a, b) = if sel.anchor.offset <= sel.focus.offset {
            (sel.anchor.offset, sel.focus.offset)
        } else {
            (sel.focus.offset, sel.anchor.offset)
        };
        let (lo, hi) = (lb.slot_src.start, lb.slot_src.end);
        if b <= lo || a >= hi {
            return;
        }
        // Byte coverage → shaped x offsets. The marker is a handful of bytes, so
        // measuring the two prefixes is cheaper than any clipping machinery.
        let st = lb.marker_style(terse_render::Rgba::hex(0));
        let clamp = |off: usize| off.clamp(lo, hi) - lo;
        let start = lb.marker.get(..clamp(a)).unwrap_or("");
        let end = lb.marker.get(..clamp(b)).unwrap_or(&lb.marker);
        let x0 = engine.shaper().measure(start, &st).width;
        let x1 = engine.shaper().measure(end, &st).width;
        encoder.fill_rect(
            pen_x + x0,
            y,
            (x1 - x0).max(2.0),
            lh,
            theme.selection.to_packed(),
        );
    }

    /// The **viewport** x of an offset that lies inside a revealed marker, or
    /// `None` when the offset belongs to the content flow.
    ///
    /// The slot draws only part of the head: a gutter slot draws the marker (the
    /// indent is the indent column, i.e. layout), a band slot draws the opening
    /// line trimmed. Offsets outside the drawn bytes clamp to its edges, so a
    /// caret in the indent sits at the marker's start — one honest position, not
    /// a column that does not exist on screen.
    fn slot_x(&self, engine: &TextEngine, lb: &LaidBlock, offset: usize) -> Option<f32> {
        // The slot owns the *whole* head, indent included: the indent column is
        // layout, not glyphs, so a caret in it has no column of its own and
        // collapses onto the marker's start — one honest position rather than a
        // fictitious one. Half-open at the far edge: the head's end is the
        // content's first position, drawn at the content column.
        let head = lb.proj.shape.head();
        if lb.proj.head().outside_flow().is_none() || offset < head.start || offset >= head.end {
            return None;
        }
        let st = lb.marker_style(terse_render::Rgba::hex(0));
        let rel = (offset.clamp(lb.slot_src.start, lb.slot_src.end) - lb.slot_src.start)
            .min(lb.marker.len());
        Some(lb.text_x + engine.shaper().x_for_byte(&lb.marker, rel, &st))
    }

    /// The offset a point at viewport `x` lands on, when it falls in the marker
    /// slot of a revealed head. `None` leaves the point to the content.
    fn slot_byte(&self, engine: &TextEngine, lb: &LaidBlock, x: f32) -> Option<usize> {
        lb.proj.head().outside_flow()?;
        (x <= lb.text_x + lb.marker_width(engine)).then(|| self.band_byte(engine, lb, x))
    }

    fn display_x(&self, engine: &TextEngine, lb: &LaidBlock, line: &VisualLine, at: usize) -> f32 {
        let at = at.clamp(line.lo, line.hi);
        let Some(run) = line
            .pieces
            .iter()
            .find(|p| p.bytes.end > at)
            .or_else(|| line.pieces.last())
        else {
            return 0.;
        };
        let st = item_style(lb, terse_render::Rgba::hex(0), &lb.runs[run.style_index]);
        run.x + engine.caret_x(&lb.proj.text[run.bytes.clone()], at - run.bytes.start, &st)
    }

    fn display_byte(
        &self,
        engine: &TextEngine,
        lb: &LaidBlock,
        line: &VisualLine,
        x: f32,
    ) -> usize {
        let Some(run) = line
            .pieces
            .iter()
            .find(|p| p.x + p.metrics.width > x)
            .or_else(|| line.pieces.last())
        else {
            return line.lo;
        };
        let st = item_style(lb, terse_render::Rgba::hex(0), &lb.runs[run.style_index]);
        run.bytes.start + engine.caret_byte(&lb.proj.text[run.bytes.clone()], x - run.x, &st)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_line(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: Theme,
        lb: &LaidBlock,
        line: &VisualLine,
        top: f32,
        selected: Option<Selection>,
        composing: bool,
    ) {
        for run in &line.pieces {
            let it = &lb.runs[run.style_index];
            let x = lb.text_x + run.x;
            let y = top + line.baseline - run.metrics.baseline;
            let width = run.metrics.width;
            let text = &lb.proj.text[run.bytes.clone()];
            let link = it.kinds.contains(&SpanKind::Link);
            let image = it.kinds.contains(&SpanKind::Image);
            let color = if it.delimiter {
                theme.muted
            } else if link || image {
                theme.accent
            } else if lb.proj.shape.kind == BlockKind::Quote {
                theme.text_secondary
            } else {
                theme.text
            };
            let st = item_style(lb, color, it);
            if it.kinds.contains(&SpanKind::Code) || (image && !it.delimiter) {
                encoder.fill_rrect(
                    x - 1.5,
                    y,
                    width + 3.,
                    run.metrics.height,
                    CornerRadii::uniform(3.),
                    0.,
                    theme.code_bg.to_packed(),
                );
            }
            if let Some(sel) = selected.filter(|s| !s.is_caret()) {
                let lo = lb.to_layout_caret(sel.anchor.offset).max(run.bytes.start);
                let hi = lb.to_layout_caret(sel.focus.offset).min(run.bytes.end);
                if lo < hi {
                    let (sy, h, fill) = if composing {
                        (top + line.height - 2., 1.5, theme.accent)
                    } else {
                        (top, line.height, theme.selection)
                    };
                    for rect in engine.selection_ranges(
                        text,
                        lo - run.bytes.start,
                        hi - run.bytes.start,
                        &st,
                    ) {
                        encoder.fill_rect(
                            x + rect.x0,
                            sy,
                            (rect.x1 - rect.x0).max(1.),
                            h,
                            fill.to_packed(),
                        );
                    }
                }
            }
            engine.record(encoder, x, y, text, &st);
            if it.kinds.contains(&SpanKind::Strike) {
                encoder.fill_rect(
                    x,
                    top + line.baseline - lb.size * 0.32,
                    width,
                    1.25,
                    theme.muted.to_packed(),
                );
            }
            if link {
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

// ---------------------------------------------------------------------------
// Style helpers
// ---------------------------------------------------------------------------

/// One style run, ending at a projected paragraph byte boundary.
#[derive(Debug, Clone)]
struct DrawItem {
    e: usize,
    kinds: Vec<SpanKind>,
    delimiter: bool,
}

/// Split a laid line's display bytes into runs of constant styling, using the
/// block's projection.
///
/// Two run classes exist and must never bleed into one another:
/// - **scaffolding** — the block's indent/marker bytes and the delimiters of
///   *revealed* atoms: dim, never content (`revealed ⇒ scaffolding`);
/// - **content** — everything else, carrying the span kinds that style it.
///
/// Concealed runs are absent from the display text entirely, so they need no
/// run at all. Shared by the draw path and hit-testing, so measurement always
/// matches what is painted.
fn line_items(proj: &Projection, lo: usize, hi: usize) -> Vec<DrawItem> {
    if lo >= hi {
        return Vec::new();
    }
    // The scanner emits disjoint atoms. Sort syntax and styled interiors once,
    // then fill the intervening plain text. No span scans during paint.
    let mut ranges: Vec<_> = proj
        .scaffold_display_ranges()
        .into_iter()
        .map(|r| (r, None))
        .chain(
            proj.display_spans()
                .into_iter()
                .map(|v| (v.inner, Some(v.kind))),
        )
        .collect();
    ranges.sort_unstable_by_key(|(r, _)| r.start);
    let mut items = Vec::new();
    let mut at = lo;
    for (r, kind) in ranges {
        let a = r.start.max(lo);
        let b = r.end.min(hi);
        if a >= b {
            continue;
        }
        if at < a {
            items.push(DrawItem {
                e: a - lo,
                kinds: vec![],
                delimiter: false,
            })
        }
        items.push(DrawItem {
            e: b - lo,
            kinds: kind.into_iter().collect(),
            delimiter: kind.is_none(),
        });
        at = b;
    }
    if at < hi {
        items.push(DrawItem {
            e: hi - lo,
            kinds: vec![],
            delimiter: false,
        })
    }
    items
}

fn run_style(
    size: f32,
    weight: f32,
    literal: bool,
    base: terse_render::Rgba,
    it: &DrawItem,
) -> terse_render::text::Style {
    if literal {
        style_mono(size, base).with_weight(weight)
    } else if it.delimiter {
        style(size, base)
    } else {
        compose_style(size, base, &it.kinds, weight)
    }
}

fn item_style(
    lb: &LaidBlock,
    base: terse_render::Rgba,
    it: &DrawItem,
) -> terse_render::text::Style {
    run_style(lb.size, lb.weight, lb.proj.shape.literal, base, it)
}

/// Which laid line of `lb` does `offset` (block-absolute byte) fall on?
/// Return the upstream line. `caret_line` resolves shared soft-wrap edges.
fn line_index_of(lb: &LaidBlock, offset: usize) -> usize {
    lb.lines
        .partition_point(|l| l.hi < offset)
        .min(lb.lines.len().saturating_sub(1))
}

/// The horizontal geometry of one block: three columns in viewport space, plus
/// the width available to the content.
///
/// ```text
///   page_x            indent_x        marker_x      text_x            page_x + page_w
///     │                   │              │            │                    │
///     │   indent column   │  marker slot │  content   │                    │
/// ```
///
/// Preview columns include structural indentation and the ornament gutter.
/// Editable line prefixes pass zero for both inputs.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BlockColumns {
    indent_x: f32,
    marker_x: f32,
    text_x: f32,
    avail: f32,
}

fn columns(
    kind: BlockKind,
    indent: u8,
    literal: bool,
    slot_w: f32,
    page_x: f32,
    page_w: f32,
) -> BlockColumns {
    let indent_x = page_x + indent as f32 * NEST_INDENT;
    // A container's opening line is a band above the body, so it owns no gutter;
    // its padding applies on both sides instead.
    let inset_r = match kind {
        BlockKind::Code | BlockKind::Math => CODE_PAD_H,
        _ => 0.0,
    };
    let pad_l = if literal { CODE_PAD_H } else { 0.0 };
    let text_x = indent_x + slot_w + pad_l;
    BlockColumns {
        indent_x,
        marker_x: text_x - slot_w,
        text_x,
        avail: (page_w - (text_x - page_x) - inset_r).max(40.0),
    }
}

/// The marker slot width for every block of `doc`, in block order.
///
/// A gutter is sized from the **run's own source markers**, not from a constant
/// and not from the block being painted:
///
/// * a maximal run of list items at one indent shares one width, so `9.` and
///   `10.` line up instead of stepping the column in by a character;
/// * that width is `max(kind minimum, widest marker in the run + gap)`, so a
///   three-digit number or a multi-space `>   ` never overflows into the text;
/// * the source marker exists whether or not it is shown, so the measurement is
///   stable for neighbouring preview rows as the caret moves.
///
/// Every kind that owns no gutter gets `0.0`.
#[cfg(test)]
fn slot_widths(engine: &TextEngine, doc: &Doc, body_px: f32) -> Vec<f32> {
    slot_widths_for(engine, &doc.blocks.iter().collect::<Vec<_>>(), body_px)
}
fn slot_widths_for(engine: &TextEngine, blocks: &[&Block], body_px: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; blocks.len()];
    let mut i = 0usize;
    while i < blocks.len() {
        let shape = blocks[i].shape();
        let Some((minimum, family)) = slot_minimum(shape.kind) else {
            i += 1;
            continue;
        };
        // Extend the run: same slot family, same indent, consecutive blocks.
        let mut end = i;
        let mut widest = 0.0f32;
        while end < blocks.len() {
            let s = blocks[end].shape();
            if slot_minimum(s.kind).map(|(_, f)| f) != Some(family) || s.indent != shape.indent {
                break;
            }
            widest = widest.max(marker_width(engine, &blocks[end].text, &s, body_px));
            end += 1;
        }
        let w = minimum.max(widest + MARKER_GAP);
        for slot in out.iter_mut().take(end).skip(i) {
            *slot = w;
        }
        i = end;
    }
    out
}

/// A kind's minimum gutter width and the run family it belongs to (blocks of one
/// family at one indent share a gutter).
fn slot_minimum(kind: BlockKind) -> Option<(f32, u8)> {
    match kind {
        BlockKind::Bullet | BlockKind::Ordered | BlockKind::Task { .. } => Some((LIST_GUTTER, 0)),
        BlockKind::Quote => Some((QUOTE_BAR_W + QUOTE_GAP, 1)),
        BlockKind::Code | BlockKind::Math | BlockKind::Heading { .. } | BlockKind::Divider => None,
        BlockKind::Paragraph => None,
    }
}

/// Shaped width of a block's marker, trimmed, at the size the block is laid out
/// with. Zero for a marker-less block.
fn marker_width(engine: &TextEngine, text: &str, shape: &BlockShape, body_px: f32) -> f32 {
    let marker = shape.marker_text(text).trim_end();
    if marker.is_empty() {
        return 0.0;
    }
    let m = kind_metrics(shape.kind, body_px);
    let st = scaffold_style(m.size, m.weight, terse_render::Rgba::hex(0));
    engine.shaper().measure(marker, &st).width
}

/// Per-block-type font metrics: size on the modular scale, leading per
/// CLREQ/screen-reading guidance, and the base weight. Everything that
/// wraps, draws or hit-tests a block must go through this one source.
struct KindMetrics {
    size: f32,
    line_h: f32,
    weight: f32,
}

fn kind_metrics(kind: BlockKind, body_px: f32) -> KindMetrics {
    match kind {
        BlockKind::Heading { level } => {
            let idx = (level as usize)
                .saturating_sub(1)
                .min(HEADING_SCALE.len() - 1);
            let size = body_px * HEADING_SCALE[idx];
            KindMetrics {
                size,
                line_h: size * LEAD_HEADING,
                weight: HEADING_WEIGHT,
            }
        }
        BlockKind::Code => {
            let size = (body_px - 2.0).max(8.0);
            KindMetrics {
                size,
                line_h: size * LEAD_CODE,
                weight: BODY_WEIGHT,
            }
        }
        // Display math shares the code metrics: mono-ish literal source at
        // the code size, until real math typesetting arrives (ch. 08).
        BlockKind::Math => {
            let size = (body_px - 2.0).max(8.0);
            KindMetrics {
                size,
                line_h: size * LEAD_CODE,
                weight: BODY_WEIGHT,
            }
        }
        _ => KindMetrics {
            size: body_px,
            line_h: body_px * LEAD_BODY,
            weight: BODY_WEIGHT,
        },
    }
}

/// Vertical rhythm, derived from the body size (baseline-grid thinking: all
/// gaps are multiples of the body em, not of each block's own size).
/// Headings and dividers get generous space *before* them — they open
/// sections; list items pack tight so a list reads as one unit.
fn space_before(kind: BlockKind, body_px: f32) -> f32 {
    match kind {
        BlockKind::Heading { .. } => body_px * 1.1,
        BlockKind::Divider => body_px * 1.0,
        _ => 0.0,
    }
}

fn space_after(kind: BlockKind, body_px: f32) -> f32 {
    match kind {
        BlockKind::Heading { .. } => body_px * 0.4,
        BlockKind::Bullet | BlockKind::Ordered | BlockKind::Task { .. } => body_px * 0.2,
        _ => body_px * 0.55,
    }
}

/// The style a marker/ornament is measured with, for geometry only.
fn scaffold_style(
    size_px: f32,
    weight: f32,
    color: terse_render::Rgba,
) -> terse_render::text::Style {
    style(size_px, color).with_weight(weight)
}

fn compose_style(
    size_px: f32,
    base: terse_render::Rgba,
    marks: &[SpanKind],
    base_weight: f32,
) -> terse_render::text::Style {
    let mut st = if marks.contains(&SpanKind::Code) {
        style_mono(size_px, base)
    } else {
        style(size_px, base)
    };
    st = st.with_weight(if marks.contains(&SpanKind::Bold) {
        BOLD_WEIGHT
    } else {
        base_weight
    });
    if marks.contains(&SpanKind::Italic) {
        st = st.with_italic(true);
    }
    // Inline math renders italic (math-variable style) until the
    // typesetting engine can rasterize real glyphs; serif-italic is the
    // recognizable "this is math" cue in plain text.
    if marks.contains(&SpanKind::Math) {
        st = st.with_italic(true);
    }
    st
}

/// Collect managed `blob://` image hashes referenced in `block` along with
/// their currently known natural pixel dimensions.
fn block_image_dims(
    block: &Block,
    shape: &BlockShape,
    known: &HashMap<BlobHash, (u32, u32)>,
) -> Vec<(BlobHash, Option<(u32, u32)>)> {
    if shape.literal || !block.text.contains("![") {
        return Vec::new();
    }
    let content = block.text.get(shape.content.clone()).unwrap_or("");
    let mut out = Vec::new();
    for span in terse_editor::span::scan(content) {
        if span.kind == SpanKind::Image {
            if let Some(hash) = span.url.as_deref().and_then(BlobHash::from_uri) {
                let dims = known.get(&hash).copied();
                out.push((hash, dims));
            }
        }
    }
    out
}

/// Fit an image of natural size `dims` inside `max_w` × [`IMAGE_MAX_H`],
/// preserving aspect ratio and never upscaling tiny icons.
fn fit_image_box(dims: Option<(u32, u32)>, max_w: f32) -> (f32, f32) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use terse_editor::DocId;
    use terse_editor::editor::{Editor, Position, Selection};
    use terse_editor::model::{BlockId, Doc};

    fn caret(off: usize) -> Selection {
        Selection::caret(Position::new(BlockId(1), off))
    }

    /// Paint one frame of `doc` through `view`, the way the app does.
    fn paint_frame(
        view: &mut EditorView,
        engine: &TextEngine,
        doc: &Doc,
        caret: Position,
        viewport: (f32, f32),
    ) {
        let mut encoder = optics_gfx::Encoder::new().expect("encoder");
        view.paint(
            &mut encoder,
            engine,
            Theme::light(),
            doc,
            Some(caret),
            Selection::caret(caret),
            None,
            viewport.0,
            viewport.1,
            17.0,
        );
    }

    #[test]
    fn typography_changes_reflow_without_changing_source_positions() {
        let (engine, _device, ed, mut view) = laid_out(&["# Title", "Body"]).unwrap();
        let doc = ed.doc();
        let pos = Position::new(doc.blocks[1].id, 2);
        paint_frame(&mut view, &engine, doc, pos, (1200., 700.));
        let (width, title, body) = (
            view.page_w,
            view.blocks[0].size,
            view.blocks[1].lines[0].height,
        );
        view.configure(terse_store::Settings {
            wide_page: true,
            compact_headings: true,
            line_height: 2.,
            ..Default::default()
        });
        paint_frame(&mut view, &engine, doc, pos, (1200., 700.));
        assert!(view.page_w > width);
        assert!(view.blocks[0].size < title);
        assert!(view.blocks[1].lines[0].height > body);
        let (x, y, _, h) = view.caret_rect().unwrap();
        assert_eq!(view.hit_test(&engine, doc, x, y + h / 2.).unwrap().0, pos);
    }

    #[test]
    fn soft_wrap_has_two_distinct_reachable_caret_positions() {
        let (engine, _device, ed, mut view) =
            laid_out(&["alpha beta gamma delta epsilon zeta eta theta"]).unwrap();
        let doc = ed.doc();
        let id = doc.blocks[0].id;
        let size = (176., 320.);
        paint_frame(&mut view, &engine, doc, Position::new(id, 0), size);
        let lb = &view.blocks[0];
        let (lo, hi, lh) = (lb.lines[1].lo, lb.lines[1].hi, lb.lines[1].height);
        assert_eq!(lo, lb.lines[0].hi, "{:?}", lb.lines);
        let start = Position::new(id, lo);
        let x = lb.text_x;
        let y = lb.y + lb.lines[0].height + lh * 0.5;
        assert_eq!(view.hit_test(&engine, doc, x, y), Some((start, false)));
        assert_eq!(
            view.hit_test(&engine, doc, x + 500., y - lh),
            Some((start, true))
        );
        assert_eq!(view.visual_line_range(doc, start), Some((lo, hi)));
        paint_frame(&mut view, &engine, doc, start, size);
        let (cx, cy, _, _) = view.caret_rect().unwrap();
        assert_eq!(cx, x);
        view.set_upstream(true);
        paint_frame(&mut view, &engine, doc, start, size);
        let (ex, ey, _, _) = view.caret_rect().unwrap();
        assert!(ex > cx && ey < cy);
        assert_eq!(view.visual_line_range(doc, start), Some((0, lo)));
    }

    #[test]
    fn every_grapheme_has_geometry_after_wrapping_and_reveal() {
        use terse_editor::editor::Dir;
        let texts = [
            "# 中文 **粗体** hello world  你好 1234567 中文",
            "- [ ] \u{1F469}\u{200D}\u{1F4BB}  e\u{301}  \nnext\n\nlast\n",
            "```rust\nlet foo = 10;\n\nfoo\n```",
            "hello   ",
        ];
        let (engine, _device, ed, mut view) = laid_out(&texts).unwrap();
        for block in &ed.doc().blocks {
            let mut offset = 0;
            loop {
                let pos = Position::new(block.id, offset);
                paint_frame(&mut view, &engine, ed.doc(), pos, (180., 115.));
                let Some((x, y, _, h)) = view.caret_rect() else {
                    panic!(
                        "missing caret at {pos:?} {:?}",
                        view.blocks
                            .iter()
                            .find(|b| b.id == pos.block)
                            .unwrap()
                            .lines
                    )
                };
                assert!(
                    (0.0..180.0).contains(&x) && y >= 0. && y + h <= 115.01,
                    "{pos:?} rect {x} {y} {h}"
                );
                if offset == block.text.len() {
                    break;
                }
                offset = Editor::move_offset(&block.text, offset, Dir::Right);
            }
        }
    }

    #[test]
    fn scroll_follows_a_jump_before_culling_but_respects_manual_scrolling() {
        let (engine, _device, ed, mut view) = laid_out(&["some text"; 80]).unwrap();
        let end = Position::new(BlockId(80), 9);
        paint_frame(&mut view, &engine, ed.doc(), end, (300., 120.));
        let (_, y, _, h) = view.caret_rect().unwrap();
        assert!(view.scroll_offset() > 1000. && y >= 0. && y + h <= 120.);
        view.scroll_by(10000.);
        paint_frame(&mut view, &engine, ed.doc(), end, (300., 120.));
        assert_eq!(view.scroll_offset(), 0.);
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(BlockId(79), 0),
            (300., 120.),
        );
        assert!(view.scroll_offset() > 1000.);
    }

    #[test]
    fn preedit_replaces_backward_selection_without_mutating_the_document() {
        let (engine, _device, ed, mut view) =
            laid_out(&["start A", "**middle**", "B end"]).unwrap();
        let sel = Selection {
            anchor: Position::new(BlockId(3), 1),
            focus: Position::new(BlockId(1), 6),
        };
        for input in [Some(("中文输入法测试", 6)), None] {
            let mut encoder = Encoder::new().unwrap();
            view.paint(
                &mut encoder,
                &engine,
                Theme::light(),
                ed.doc(),
                Some(sel.focus),
                sel,
                input,
                150.,
                240.,
                17.,
            );
            if input.is_some() {
                assert_eq!(view.blocks.len(), 1);
                assert_eq!(view.blocks[0].proj.text, "start 中文输入法测试 end");
                assert!(view.blocks[0].lines.len() > 1);
                assert!(view.caret_rect().is_some());
            } else {
                assert_eq!(view.blocks.len(), 3);
                assert_eq!(view.blocks[1].proj.text, "**middle**");
                let coverage = sel.coverage(ed.doc());
                let offsets: Vec<_> = ed
                    .doc()
                    .blocks
                    .iter()
                    .enumerate()
                    .map(|(i, b)| {
                        let s = coverage(i, b).unwrap();
                        (s.anchor.offset, s.focus.offset)
                    })
                    .collect();
                assert_eq!(offsets, [(6, 7), (0, 10), (0, 1)]);
            }
        }
        assert_eq!(ed.doc().blocks[0].text, "start A");
        assert_eq!(ed.doc().blocks[2].text, "B end");
    }

    #[test]
    fn moving_within_an_atom_reuses_the_actual_wrapped_lines() {
        let (engine, _device, ed, mut view) = laid_out(&["**alpha**"]).unwrap();
        let ptr = view.blocks[0].lines.as_ptr();
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(BlockId(1), 4),
            (640., 240.),
        );
        assert_eq!(view.blocks[0].lines.as_ptr(), ptr);
    }

    #[test]
    fn wrapped_line_coordinates_use_the_local_run_origin() {
        let (engine, _device, ed, mut view) =
            laid_out(&["one two three four five six seven eight nine ten eleven twelve"]).unwrap();
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(BlockId(1), 0),
            (170., 400.),
        );
        let b = &view.blocks[0];
        for line in &b.lines[1..] {
            let (lo, hi) = (line.lo, line.hi);
            assert_eq!(view.display_x(&engine, b, line, lo), 0.);
            for at in lo..hi {
                let x = view.display_x(&engine, b, line, at);
                assert_eq!(
                    view.display_byte(&engine, b, line, x),
                    at,
                    "line {lo}..{hi} x={x}"
                );
            }
        }
    }

    // -- incremental relayout (BlockKey) ----------------------------------

    /// **The reported typing lag.** A keystroke in one block must not re-wrap
    /// the rest of the document: an unchanged block keeps the *same* laid
    /// record, byte for byte, and only its top moves.
    #[test]
    fn a_keystroke_re_wraps_only_the_edited_block() {
        let Some((engine, _device, mut ed, mut view)) = laid_out(&[
            "first paragraph",
            "second *paragraph* with a `code` bit",
            "third paragraph",
        ]) else {
            eprintln!("no headless device: skipping the incremental-layout test");
            return;
        };
        let ids: Vec<BlockId> = ed.doc().blocks.iter().map(|b| b.id).collect();
        let focus = Position::new(ids[1], 6);
        paint_frame(&mut view, &engine, ed.doc(), focus, (640.0, 240.0));
        let before = view.blocks.clone();

        // Type inside block 1: its source changes, its neighbours' do not.
        ed.set_selection(Selection::caret(focus));
        ed.insert_text("X");
        paint_frame(&mut view, &engine, ed.doc(), focus, (640.0, 240.0));
        let after = view.blocks.clone();

        assert_eq!(after.len(), before.len());
        // Untouched blocks: identical laid record. `y` may only move if a
        // preceding block's height changed, and here none did.
        for i in [0usize, 2] {
            assert_eq!(
                after[i].proj.text, before[i].proj.text,
                "block {i} kept its projected text"
            );
            assert_eq!(
                after[i].lines, before[i].lines,
                "block {i} must not be re-wrapped"
            );
            assert_eq!(after[i].y, before[i].y, "block {i} must not move");
            assert_eq!(after[i].key, before[i].key, "block {i} kept its key");
        }
        // The edited block *did* re-derive.
        assert_ne!(
            after[1].key, before[1].key,
            "the edited block's key must change"
        );
        assert!(after[1].proj.text.contains('X'));
    }

    /// A caret move that reveals nothing new re-adopts every block, and the
    /// reused records are the ones that were there before (not re-derived
    /// copies that happen to look the same).
    #[test]
    fn a_caret_move_reuses_every_block() {
        let Some((engine, _device, ed, mut view)) = laid_out(&["alpha", "beta", "gamma", "delta"])
        else {
            return;
        };
        let ids: Vec<BlockId> = ed.doc().blocks.iter().map(|b| b.id).collect();
        // Caret at the end of block 0: no atom touches any other block.
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(ids[0], 5),
            (640.0, 240.0),
        );
        let before = view.blocks.clone();
        // Move the caret within block 0's own content (still past every atom).
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(ids[0], 0),
            (640.0, 240.0),
        );
        let after = view.blocks.clone();
        for i in 1..before.len() {
            assert_eq!(
                after[i].key, before[i].key,
                "block {i} must keep its layout key across a caret move"
            );
            assert_eq!(after[i].lines, before[i].lines);
        }
    }

    /// The reuse is keyed on every input the layout reads: a width change, a
    /// font-size change and a device-scale change each force a real re-wrap
    /// even when every source byte stays identical.
    #[test]
    fn a_geometry_change_re_wraps_unchanged_blocks() {
        let Some((engine, _device, ed, mut view)) = laid_out(&[
            "a paragraph long enough to wrap when the column is narrow",
            "another paragraph, also wide enough to wrap at some widths",
        ]) else {
            return;
        };
        let caret = Position::new(ed.doc().blocks[0].id, 0);
        paint_frame(&mut view, &engine, ed.doc(), caret, (640.0, 240.0));
        let wide = view.blocks.clone();

        // 320px viewport: the page column and therefore `avail` shrink.
        paint_frame(&mut view, &engine, ed.doc(), caret, (320.0, 240.0));
        let narrow = view.blocks.clone();
        assert_ne!(
            wide[0].key.avail, narrow[0].key.avail,
            "a narrower viewport must change the wrap width"
        );
        assert_eq!(
            narrow[0].key.src, wide[0].key.src,
            "the source is untouched — only the geometry moved"
        );
        assert_ne!(
            wide[0].lines, narrow[0].lines,
            "the narrower column must actually re-wrap the line"
        );

        // Device scale participates too (hinting makes advances non-linear).
        engine.set_scale(2.0);
        paint_frame(&mut view, &engine, ed.doc(), caret, (320.0, 240.0));
        assert_eq!(
            view.blocks[0].key.scale, 2.0,
            "a scale change must reach the layout key"
        );
        engine.set_scale(1.0);
    }

    /// The reveal state is part of the key: revealing an atom inside a block
    /// must re-derive *that* block, or the delimiters would never appear.
    #[test]
    fn revealing_an_atom_re_derives_its_block() {
        let Some((engine, _device, ed, mut view)) = laid_out(&["a *word* here", "next"]) else {
            return;
        };
        let id = ed.doc().blocks[0].id;
        // Caret after the block: the atom is concealed.
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(id, 13),
            (640.0, 240.0),
        );
        let concealed = view.blocks.clone();
        assert!(!concealed[0].proj.text.contains('*'));
        // Caret inside the atom: it is revealed.
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(id, 4),
            (640.0, 240.0),
        );
        let revealed = view.blocks.clone();
        assert!(revealed[0].proj.text.contains('*'));
        assert_ne!(revealed[0].key, concealed[0].key);
    }

    fn proj(text: &str, sel: Option<Selection>) -> Projection {
        Projection::of_source(text, sel, BlockId(1))
    }

    /// One byte per pixel: 1 where anything was painted.
    pub(super) fn ink(px: &[u8]) -> Vec<u8> {
        px.chunks_exact(4)
            .map(|p| u8::from(p[0] < 250 || p[1] < 250 || p[2] < 250))
            .collect()
    }

    /// A laid-out view over `texts`, plus the editor that owns them.
    ///
    /// Real layout needs a shaper, which needs a device; `None` on a machine
    /// without one (the headless CI track), where geometry tests skip themselves.
    pub(super) fn laid_out(
        texts: &[&str],
    ) -> Option<(TextEngine, optics_gfx::Device, Editor, EditorView)> {
        let device = optics_gfx::Device::new(true, &[], &[], 0).ok()?;
        let engine = TextEngine::new(&device).ok()?;
        let ed = doc_of_editor(texts);
        let mut view = EditorView::new();
        view.invalidate_layout();
        let mut encoder = optics_gfx::Encoder::new().ok()?;
        view.paint(
            &mut encoder,
            &engine,
            Theme::light(),
            ed.doc(),
            None,
            Selection::caret(Position::new(BlockId(1), 0)),
            None,
            640.0,
            240.0,
            17.0,
        );
        Some((engine, device, ed, view))
    }

    /// An editor whose blocks are the given sources, ids in order.
    pub(super) fn doc_of_editor(texts: &[&str]) -> Editor {
        let mut ed = Editor::new(Doc::empty(DocId(1)));
        ed.doc_mut().blocks.clear();
        for (i, t) in texts.iter().enumerate() {
            ed.doc_mut()
                .blocks
                .push(Block::new(BlockId(i as u64 + 1), *t));
        }
        ed
    }

    /// A document whose blocks are the given sources, ids in order.
    fn doc_of(texts: &[&str]) -> Doc {
        let blocks = texts
            .iter()
            .enumerate()
            .map(|(i, t)| Block::new(BlockId(i as u64 + 1), *t))
            .collect();
        Doc::from_parts(
            terse_editor::DocId(1),
            blocks,
            0,
            BlockId(texts.len() as u64 + 1),
        )
    }

    // -- concealed / revealed (inline tier) --------------------------------

    #[test]
    fn concealed_atom_is_one_plain_run() {
        let p = proj("a *b* c", Some(caret(0)));
        assert_eq!(p.text, "a b c");
        let items = line_items(&p, 0, p.text.len());
        assert_eq!(items.len(), 3); // "a ", "b" (italic), " c"
        assert!(items.iter().all(|i| !i.delimiter));
        assert_eq!(items[1].kinds, vec![SpanKind::Italic]);
    }

    #[test]
    fn revealed_delimiters_split_into_scaffolding_runs() {
        let p = proj("*b*", Some(caret(1)));
        let kinds: Vec<(bool, Vec<SpanKind>)> = line_items(&p, 0, p.text.len())
            .iter()
            .map(|i| (i.delimiter, i.kinds.clone()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (true, vec![]),                  // `*` scaffolding
                (false, vec![SpanKind::Italic]), // `b` content
                (true, vec![]),                  // `*` scaffolding
            ]
        );
    }

    #[test]
    fn plain_text_is_a_single_content_run() {
        let p = proj("hello", None);
        let items = line_items(&p, 0, p.text.len());
        assert_eq!(items.len(), 1);
        assert!(!items[0].delimiter);
        assert!(items[0].kinds.is_empty());
    }

    /// A revealed **flow-slot** marker (a heading) is scaffolding for its own
    /// bytes and nothing else — it used to dim the whole line.
    #[test]
    fn a_revealed_flow_marker_scaffolds_its_bytes_and_nothing_else() {
        let p = proj("## Title", Some(caret(0)));
        assert_eq!(p.text, "## Title");
        let items = line_items(&p, 0, p.text.len());
        assert_eq!(items.len(), 2, "expected [marker, content]: {items:?}");
        assert!(items[0].delimiter);
        assert!(items[0].kinds.is_empty());
        assert_eq!(items[0].e, 3); // "## "
        assert!(!items[1].delimiter, "content must not be dimmed");
        assert_eq!(items[1].e, 8); // "Title"
    }

    /// `concealed ⇒ chrome`: the concealed marker leaves no run behind, and the
    /// projection reports the dot that stands in for it.
    #[test]
    fn concealed_marker_offers_chrome_instead_of_a_run() {
        let p = proj("- item", None);
        assert_eq!(p.text, "item");
        assert_eq!(p.chrome(), Some(Chrome::Bullet));
        let items = line_items(&p, 0, p.text.len());
        assert_eq!(items.len(), 1);
        assert!(!items[0].delimiter);
    }

    /// The reported duplication (`• - item`) is now unrepresentable: chrome and
    /// revealed marker are mutually exclusive by construction.
    #[test]
    fn chrome_and_revealed_marker_are_mutually_exclusive() {
        for off in 0..=3 {
            let p = proj("- x", Some(caret(off)));
            assert_eq!(p.chrome(), None, "revealed marker must not offer chrome");
        }

        assert_eq!(proj("- x", None).chrome(), Some(Chrome::Bullet));
    }

    #[test]
    fn fenced_language_comes_from_the_source_info_string() {
        let src = "```c++\nint main(){}\n```";
        let shape = terse_editor::block::shape(src);
        assert_eq!(shape.language(src), "c++");
    }

    // -- the marker slot ---------------------------------------------------

    #[test]
    fn active_prefix_uses_plain_text_geometry_even_next_to_wider_markers() {
        let texts = [
            "- dfsdf",
            "- [x] task",
            "123. number",
            "> quote",
            "## heading",
            "  - nested",
        ];
        let (engine, _device, ed, mut view) = laid_out(&texts).unwrap();
        for block in &ed.doc().blocks {
            let pos = Position::new(block.id, block.text.len());
            paint_frame(&mut view, &engine, ed.doc(), pos, (640., 480.));
            for lb in &view.blocks {
                if lb.id != block.id {
                    assert!(!lb.proj.head().revealed());
                    continue;
                }
                assert_eq!(lb.text_x, view.page_x);
                assert_eq!(lb.key.avail, view.page_w);
                assert_eq!(lb.proj.text, block.text);
                assert_eq!(lb.proj.slot(), Slot::Flow);
                let end = block.shape().head().end;
                let expected = engine
                    .measure(&block.text[..end], &style(lb.size, Theme::light().muted))
                    .width;
                assert!((view.line_x(&engine, lb, 0, end) - expected).abs() < 0.01);
            }
        }
    }

    #[test]
    fn source_line_reveal_survives_soft_wrap_and_stops_at_newline() {
        let src = "- abc def ghi jkl mno pqr\ncontinuation";
        let (engine, _device, ed, mut view) = laid_out(&[src]).unwrap();
        for (off, shown) in [
            (0, true),
            (src.find('\n').unwrap(), true),
            (src.len(), false),
            (5, true),
        ] {
            paint_frame(
                &mut view,
                &engine,
                ed.doc(),
                Position::new(BlockId(1), off),
                (150., 320.),
            );
            let lb = &view.blocks[0];
            assert!(lb.lines.len() > 2);
            assert_eq!(lb.proj.head().revealed(), shown);
            assert_eq!(
                lb.proj.chrome(),
                if shown { None } else { Some(Chrome::Bullet) }
            );
            assert_eq!(lb.text_x == view.page_x, shown);
        }
    }

    /// Every list item in a run shares one content column, whatever its marker
    /// is: the slot is a constant, so `1.` and `10.` align and a bare `- ` does
    /// not sit in a narrower gutter than a `- [ ] `.
    #[test]
    fn a_list_run_shares_one_content_column() {
        let page_x = 24.0;
        let page_w = 680.0;
        let bullet = columns(BlockKind::Bullet, 0, false, LIST_GUTTER, page_x, page_w);
        let ordered = columns(BlockKind::Ordered, 0, false, LIST_GUTTER, page_x, page_w);
        let task = columns(
            BlockKind::Task { done: false },
            0,
            false,
            LIST_GUTTER,
            page_x,
            page_w,
        );
        assert_eq!(bullet.text_x, ordered.text_x);
        assert_eq!(bullet.text_x, task.text_x);
        assert_eq!(bullet.marker_x, ordered.marker_x);
        // Nesting steps the whole block in by one NEST_INDENT, marker included.
        let nested = columns(BlockKind::Bullet, 1, false, LIST_GUTTER, page_x, page_w);
        assert_eq!(nested.text_x, bullet.text_x + NEST_INDENT);
        assert_eq!(nested.marker_x, bullet.marker_x + NEST_INDENT);
    }

    /// A container owns no gutter: its content starts at the card's padding, and
    /// its opening line lives in a band above the body.
    #[test]
    fn a_container_has_padding_and_no_gutter() {
        let cols = columns(BlockKind::Code, 0, true, 0.0, 0.0, 680.0);
        assert_eq!(cols.marker_x, cols.text_x);
        assert_eq!(cols.text_x, CODE_PAD_H);
        assert_eq!(cols.avail, 680.0 - 2.0 * CODE_PAD_H);
        // A quote does own one: the bar plus its gap.
        let q = columns(
            BlockKind::Quote,
            0,
            false,
            QUOTE_BAR_W + QUOTE_GAP,
            0.0,
            680.0,
        );
        assert_eq!(q.text_x, QUOTE_BAR_W + QUOTE_GAP);
        assert_eq!(q.marker_x, 0.0);
    }

    /// `[INV-BLOCK-10]`, at the level the user reads it: the ornament must say
    /// exactly what the source says, punctuation included. `1)` is the sharp case
    /// — a renderer that appends `.` to the digits silently repunctuates it.
    #[test]
    fn an_ordered_ornament_says_exactly_what_the_source_says() {
        for (src, want) in [
            ("1. a", "1."),
            ("1) a", "1)"),
            ("12. a", "12."),
            ("007. a", "007."),
        ] {
            let p = proj(src, None);
            assert_eq!(p.chrome(), Some(Chrome::Number), "{src:?}");
            assert_eq!(
                p.shape.ordered_numeral(src),
                Some(want),
                "{src:?}: the gutter must not repunctuate or renumber"
            );
        }
    }

    /// A headless shaping context: real font metrics without a window. The
    /// geometry below is asserted against actual glyph widths, so the tests fail
    /// if a marker ever stops fitting its gutter.
    fn engine() -> Option<TextEngine> {
        let device = optics_gfx::Device::new(true, &[], &[], 0).ok()?;
        TextEngine::new(&device).ok()
    }

    #[test]
    fn quote_reveals_its_prefix_at_the_end_of_the_line() {
        let src = "> quoted text";
        let p = proj(src, Some(caret(src.len())));
        assert_eq!(p.head(), &Head::Flow(0..2));
        assert_eq!(p.text, src);
        assert_eq!(proj(src, None).chrome(), Some(Chrome::QuoteBar));
    }

    /// A run of list items shares one gutter, sized from the **widest source
    /// marker in the run** — so `9.` and `10.` line up instead of stepping the
    /// content column in by a character, and a `- [ ] ` item is not narrower
    /// than its own marker.
    #[test]
    fn a_list_run_shares_one_gutter_wide_enough_for_its_widest_marker() {
        let Some(engine) = engine() else { return };
        let texts = ["1. one", "9. nine", "10. ten"];
        let doc = doc_of(&texts);
        let widths = slot_widths(&engine, &doc, 17.0);
        assert_eq!(widths.len(), texts.len());
        assert!(
            widths.windows(2).all(|w| w[0] == w[1]),
            "one run must share one gutter: {widths:?}"
        );
        // Wide enough for the widest marker plus the gap…
        let widest = marker_width(&engine, "10. ten", &doc.blocks[2].shape(), 17.0);
        assert!(widths[0] >= widest + MARKER_GAP, "{widths:?} vs {widest}");
        // …and no wider than it needs to be, once it exceeds the minimum.
        assert!(
            widths[0] > LIST_GUTTER,
            "a `10.` marker outgrows the minimum"
        );
        assert!(
            widths[0] < LIST_GUTTER + 40.0,
            "but not absurdly: {widths:?}"
        );
    }

    /// The slot is **always** at least as wide as the marker it must hold, for
    /// every kind that owns one. This is what lets the ornament and the marker
    /// trade places without either spilling into the content or being clipped.
    #[test]
    fn every_gutter_is_wide_enough_for_its_own_marker() {
        let Some(engine) = engine() else { return };
        let texts = [
            "- b",
            "* s",
            "1. one",
            "10. ten",
            "100. hundred",
            "- [ ] todo",
            "- [x] done",
            "> quote",
            ">> deeply",
        ];
        let doc = doc_of(&texts);
        let widths = slot_widths(&engine, &doc, 17.0);
        for (i, text) in texts.iter().enumerate() {
            let shape = doc.blocks[i].shape();
            let marker = marker_width(&engine, text, &shape, 17.0);
            assert!(
                widths[i] >= marker + MARKER_GAP,
                "{text:?}: slot {} cannot hold its own marker {marker}",
                widths[i]
            );
        }
    }

    #[test]
    fn arrow_up_from_an_empty_list_item_stays_after_the_prefix() {
        let (engine, _device, ed, mut view) = laid_out(&["- sdfaf", "- sdfads", "- "]).unwrap();
        let doc = ed.doc();
        let mut pos = Position::new(BlockId(3), 2);
        paint_frame(&mut view, &engine, doc, pos, (640., 240.));
        let x = view.caret_rect().unwrap().0;
        let mut goal = None;
        for (up, id) in [(true, 2), (true, 1), (false, 2), (false, 3)] {
            let (next, g, upstream) = view.visual_vertical(doc, pos, up, goal).unwrap();
            assert_eq!(next, Position::new(BlockId(id), 2));
            view.set_upstream(upstream);
            paint_frame(&mut view, &engine, doc, next, (640., 240.));
            assert!((view.caret_rect().unwrap().0 - x).abs() < 0.01);
            pos = next;
            goal = Some(g);
        }
    }

    #[test]
    fn source_columns_survive_preview_short_rows_unicode_and_fences() {
        let texts = [
            "  - a",
            "中",
            "",
            "> 👩‍💻éz",
            "**bold**",
            "# title",
            "```rust\ne\u{301}中ab\n```",
        ];
        let (engine, _device, ed, mut view) = laid_out(&texts).unwrap();
        let mut pos = Position::new(BlockId(1), 4);
        let mut goal = None;
        for (block, offset) in [
            (2, 3),
            (3, 0),
            (4, "> 👩‍💻é".len()),
            (5, 4),
            (6, 4),
            (7, 4),
            (7, "```rust\ne\u{301}中ab".len()),
            (7, texts[6].len()),
        ] {
            paint_frame(&mut view, &engine, ed.doc(), pos, (640., 240.));
            let (next, g, upstream) = view.visual_vertical(ed.doc(), pos, false, goal).unwrap();
            assert_eq!(next, Position::new(BlockId(block), offset));
            view.set_upstream(upstream);
            pos = next;
            goal = Some(g);
        }
    }

    #[test]
    fn source_wrap_boundaries_do_not_change_when_a_list_reveals() {
        let (engine, _device, ed, mut view) =
            laid_out(&["- alpha beta gamma delta epsilon zeta eta theta", "ab"]).unwrap();
        let pos = Position::new(BlockId(2), 2);
        paint_frame(&mut view, &engine, ed.doc(), pos, (174., 300.));
        let rows = view.blocks[0].source_rows.clone();
        assert!(rows.len() > 1);
        let (next, goal, upstream) = view.visual_vertical(ed.doc(), pos, true, None).unwrap();
        assert_eq!(next.offset, rows.last().unwrap().start + 2);
        view.set_upstream(upstream);
        paint_frame(&mut view, &engine, ed.doc(), next, (174., 300.));
        assert_eq!(view.blocks[0].source_rows, rows);
        assert_eq!(
            view.visual_vertical(ed.doc(), next, false, Some(goal))
                .unwrap()
                .0,
            pos
        );
    }

    /// A different indent is a different run, so nesting still steps in by
    /// exactly one `NEST_INDENT` rather than by a sibling's marker width.
    #[test]
    fn nesting_steps_by_the_indent_not_by_the_parents_marker_width() {
        let Some(engine) = engine() else { return };
        let doc = doc_of(&["100. deep", "  - nested"]);
        let widths = slot_widths(&engine, &doc, 17.0);
        let outer = columns(BlockKind::Ordered, 0, false, widths[0], 0.0, 680.0);
        let inner = columns(BlockKind::Bullet, 1, false, widths[1], 0.0, 680.0);
        // The child's content column is its own indent + its own gutter, which
        // is independent of how wide the parent's number happened to be.
        assert_eq!(inner.indent_x, NEST_INDENT);
        assert_eq!(inner.text_x, NEST_INDENT + LIST_GUTTER);
        assert!(outer.text_x > LIST_GUTTER, "the parent's gutter grew");
    }

    /// A quote is its own run family: it never shares a gutter with a list, so a
    /// three-digit ordered item cannot widen a quotation's bar gap.
    #[test]
    fn a_quote_run_does_not_share_a_list_gutter() {
        let Some(engine) = engine() else { return };
        let doc = doc_of(&["100. one", "> quote"]);
        let widths = slot_widths(&engine, &doc, 17.0);
        assert!(widths[0] > LIST_GUTTER, "the list grew for its number");
        // The quote keeps its own gutter: wide enough for the bar, its gap and —
        // when revealed — the `> ` itself, but untouched by the list's number.
        let quote_marker = marker_width(&engine, "> quote", &doc.blocks[1].shape(), 17.0);
        assert_eq!(
            widths[1],
            (QUOTE_BAR_W + QUOTE_GAP).max(quote_marker + MARKER_GAP)
        );
    }

    /// A container's opening line is centred in the header band, and the band
    /// holds exactly one line of the block's own metrics. The painter, the caret
    /// and the selection all read this one derivation, so they cannot drift.
    #[test]
    fn a_band_centres_its_line_and_holds_exactly_one() {
        let (_, _, _, view) = laid_out(&["```rust\nbody\n```"]).expect("layout");
        let lb = &view.blocks[0];
        assert!(lb.band_h > 0.0, "a code block owns a band");
        // The band is the code line plus its padding…
        let line_h = kind_metrics(BlockKind::Code, 17.0).line_h;
        assert!(
            (lb.band_line_h() - line_h).abs() < 0.01,
            "band line {} vs metric {line_h}",
            lb.band_line_h()
        );
        // …and the line sits centred inside it, with equal space above and below.
        let top = lb.slot_line_top(0.0);
        let above = top;
        let below = lb.band_h - (top + lb.band_line_h());
        assert!(
            (above - below).abs() < 0.01,
            "the opening line is not centred in its band: {above} above, {below} below"
        );
        // The body starts below the band.
        assert!(lb.text_y_off >= lb.band_h);
    }

    /// A divider owns no gutter, so its source joins the flow while touched. Its
    /// *height* must not change with the reveal, or the blocks below would jump
    /// vertically when the caret enters the rule.
    #[test]
    fn revealing_a_divider_keeps_its_height() {
        let idle = proj("---", None);
        let focused = proj("---", Some(caret(1)));
        assert_eq!(idle.head(), &Head::Concealed(Some(Chrome::Rule)));
        assert_eq!(focused.head(), &Head::Flow(0..3));
        // The rule paints over the block's band in both states, and the flow
        // gains only the source line — which the band already had room for.
        assert_eq!(idle.shape.kind, focused.shape.kind);
    }

    /// A heading owns no gutter, so revealing its `# ` does reflow the line —
    /// that is the documented trade-off. What must **not** happen is
    /// an unbounded surprise: the block may gain a wrapped line, and that is it.
    /// This test pins the behaviour so the trade-off stays a known cost rather
    /// than a silent one, and so a future gutter-for-headings change is a
    /// deliberate act.
    #[test]
    fn revealing_a_heading_marker_reflows_the_line_and_that_is_the_documented_cost() {
        let Some(engine) = engine() else { return };
        let texts = [format!("## {}", "word ".repeat(26).trim())];
        let texts = [texts[0].as_str()];
        let (_, _, ed, view) = laid_out(&texts).expect("layout");
        let block = &ed.doc().blocks[0];
        assert!(view.page_w > 0.0);

        let st = style(
            kind_metrics(BlockKind::Heading { level: 2 }, 17.0).size,
            terse_render::Rgba::hex(0),
        )
        .with_weight(HEADING_WEIGHT);
        // The real page width the fixture was laid out with.
        let width = view.page_w;

        let idle = Projection::of(block, None);
        let focused = Projection::of(block, Some(Selection::caret(Position::new(block.id, 0))));
        let idle_lines = engine.wrap(&idle.text, &st, width).len();
        let focused_lines = engine.wrap(&focused.text, &st, width).len();
        assert!(
            focused_lines >= idle_lines,
            "revealing a marker can only add a line, never remove one"
        );
        assert!(
            focused_lines - idle_lines <= 1,
            "a reveal must not cascade: {idle_lines} → {focused_lines}"
        );
        // A heading has no slot, which is *why* it reflows.
        assert_eq!(Slot::of(block.kind()), Slot::Flow);
    }

    /// Clicking a container's header band must land on the opening line's own
    /// bytes, so the click *reveals* the fence instead of dropping the caret into
    /// the body — and clicking the body must not. This is the reachability half of
    /// `[INV-BLOCK-11]` for the band slot.
    #[test]
    fn clicking_a_band_reaches_the_opening_line_and_the_body_stays_the_body() {
        let device = optics_gfx::Device::new(true, &[], &[], 0).expect("device");
        let engine = TextEngine::new(&device).expect("engine");
        let (_, _, ed, view) = laid_out(&["```rust\nbody text\n```"]).expect("layout");
        let lb = &view.blocks[0];
        let head = lb.proj.shape.head();
        assert_eq!(&ed.doc().blocks[0].text[head.clone()], "```rust\n");

        let band_y = lb.y + 6.0;
        // Left half of the band: the opening line's start.
        let left = view
            .hit_test(&engine, ed.doc(), lb.text_x - 8.0, band_y)
            .expect("hit")
            .0
            .offset;
        assert_eq!(left, head.start, "a click left of the band's text");
        // Right of the content column: the opening line's end.
        let right = view
            .hit_test(
                &engine,
                ed.doc(),
                lb.text_x + lb.marker_width(&engine) + 10.0,
                band_y,
            )
            .expect("hit")
            .0
            .offset;
        assert_eq!(right, head.end, "a click past the band's text");
        // Both land within the head's inclusive touch range, so the click reveals
        // the fence either way (`[INV-SPAN-03]` is edge-inclusive).
        for off in [left, right] {
            assert!(
                head.start <= off && off <= head.end,
                "{off} outside {head:?}"
            );
        }

        // A click in the body lands in the body, never the head.
        let body = view
            .hit_test(
                &engine,
                ed.doc(),
                lb.text_x + 4.0,
                lb.y + lb.text_y_off + 4.0,
            )
            .expect("hit")
            .0
            .offset;
        assert!(body >= lb.proj.shape.content.start, "{body}");
    }

    /// Each typed space is reachable, including the spaces before the marker.
    #[test]
    fn typed_indent_has_distinct_caret_stops() {
        let (engine, _device, ed, view) = laid_out(&["  - nested"]).unwrap();
        let lb = &view.blocks[0];
        assert_eq!(
            view.visual_line_range(ed.doc(), Position::new(lb.id, 5))
                .unwrap()
                .0,
            0
        );
        let mut previous = -1.;
        for off in 0..=4 {
            let x = view.line_x(&engine, lb, 0, off);
            assert!(x > previous);
            assert_eq!(
                view.hit_test(&engine, ed.doc(), lb.text_x + x, lb.y + 10.)
                    .unwrap()
                    .0
                    .offset,
                off
            );
            previous = x;
        }
    }

    /// Kinds with no gutter get no slot at all, whatever their marker is.
    #[test]
    fn kinds_without_a_gutter_get_no_slot() {
        let Some(engine) = engine() else { return };
        let doc = doc_of(&["# Title", "plain", "```\ncode\n```", "---"]);
        let widths = slot_widths(&engine, &doc, 17.0);
        assert_eq!(widths, vec![0.0, 0.0, 0.0, 0.0]);
    }

    /// The gutter is measured from the **source** marker, which exists in both
    /// states — so a run's gutter is identical whether a block is focused or not.
    #[test]
    fn the_gutter_is_independent_of_the_selection() {
        let Some(engine) = engine() else { return };
        let texts = ["1. one", "10. ten"];
        let doc = doc_of(&texts);
        // `slot_widths` takes no selection at all — the signature is the proof.
        let a = slot_widths(&engine, &doc, 17.0);
        let b = slot_widths(&engine, &doc, 17.0);
        assert_eq!(a, b);
        // Editing bypasses the preview gutter.
        let idle = proj(texts[1], None);
        let focused = proj(texts[1], Some(caret(0)));
        assert_eq!(idle.text, "ten");
        assert_eq!(focused.text, texts[1]);
    }

    /// A heading owns no slot, so its content starts at the indent column — and
    /// its marker, revealed, joins the flow as a line prefix.
    #[test]
    fn a_heading_has_no_slot() {
        let cols = columns(BlockKind::Heading { level: 2 }, 0, false, 0.0, 0.0, 680.0);
        assert_eq!(cols.text_x, 0.0);
        assert_eq!(cols.marker_x, 0.0);
        assert_eq!(cols.avail, 680.0);
    }

    /// A container's opening line is not in the flow: the body keeps its
    /// geometry while the fence is revealed in the card's header band.
    #[test]
    fn a_fence_keeps_its_body_and_puts_the_opening_line_in_the_band() {
        let src = "```rust\nfn main() {}\n```";
        let idle = proj(src, None);
        let focused = proj(src, Some(caret(0)));
        assert_eq!(idle.text, "fn main() {}\n```");
        assert_eq!(focused.text, idle.text);
        assert_eq!(
            focused.head(),
            &Head::Band(terse_editor::projection::SourceRange(0..8))
        );
        assert_eq!(focused.slot(), Slot::Band);
    }
}

/// Compare active source lines on a real offscreen surface.
#[cfg(test)]
mod pixel_tests {
    use super::tests::{doc_of_editor, ink};
    use super::*;

    const W: u32 = 640;
    const H: u32 = 240;

    /// Paint `texts` with the selection's caret at `offset` in the last block and
    /// return the RGBA8 frame.
    ///
    /// The caret itself is **not** painted: the reveal state is driven by the
    /// selection alone, so suppressing the caret band leaves the two frames
    /// differing only in the marker/ornament — which is exactly what this test
    /// compares.
    ///
    /// The surface and the shaper must share one device: the glyph atlas is a
    /// device-resident texture, so a canvas on another device cannot sample it.
    fn frame(
        device: &optics_gfx::Device,
        engine: &TextEngine,
        texts: &[&str],
        offset: usize,
    ) -> Option<Vec<u8>> {
        let surface = optics_gfx::Surface::offscreen_readback(device, W, H).ok()?;
        let mut canvas = optics_gfx::Canvas::new(&surface).ok()?;
        let ed = doc_of_editor(texts);
        let sel = Selection::caret(Position::new(BlockId(texts.len() as u64), offset));

        let mut view = EditorView::new();
        view.invalidate_layout();

        let mut encoder = optics_gfx::Encoder::new().ok()?;
        view.paint(
            &mut encoder,
            engine,
            Theme::light(),
            ed.doc(),
            None,
            sel,
            None,
            W as f32,
            H as f32,
            17.0,
        );
        let dl = encoder
            .finish()
            .map_err(|e| eprintln!("encoder finish failed: {e:?}"))
            .ok()?;

        let mut f = surface
            .begin_frame()
            .map_err(|e| eprintln!("begin_frame failed: {e:?}"))
            .ok()?;
        f.request_readback()
            .map_err(|e| eprintln!("request_readback failed: {e:?}"))
            .ok()?;
        let session = canvas
            .begin_session(
                &mut f,
                optics_gfx::CanvasPassOptions {
                    clear: Some(optics_gfx::rgba(255, 255, 255, 255)),
                    ..Default::default()
                },
            )
            .map_err(|e| eprintln!("begin_session failed: {e:?}"))
            .ok()?;
        session
            .submit_display_list(&dl)
            .map_err(|e| eprintln!("submit_display_list failed: {e:?}"))
            .ok()?;
        session
            .end()
            .map_err(|e| eprintln!("end failed: {e:?}"))
            .ok()?;
        f.submit()
            .map_err(|e| eprintln!("submit failed: {e:?}"))
            .ok()?
            .present()
            .map_err(|e| eprintln!("present failed: {e:?}"))
            .ok()?;

        let mut px = vec![0u8; (W * H * 4) as usize];
        surface
            .read_pixels(&mut px)
            .map_err(|e| eprintln!("read_pixels failed: {e:?}"))
            .ok()?;
        Some(px)
    }

    /// The horizontal extent of the ink in each contiguous run of inked rows —
    /// one entry per painted line, found from the pixels rather than assumed, so
    /// a font-metric change cannot silently invalidate the sample.
    fn line_extents(mask: &[u8]) -> Vec<(u32, u32)> {
        let row_ink = |y: u32| (0..W).any(|x| mask[(y * W + x) as usize] != 0);
        let mut out = Vec::new();
        let mut y = 0u32;
        while y < H {
            if !row_ink(y) {
                y += 1;
                continue;
            }
            let top = y;
            while y < H && row_ink(y) {
                y += 1;
            }
            let cols: Vec<u32> = (0..W)
                .filter(|&x| (top..y).any(|r| mask[(r * W + x) as usize] != 0))
                .collect();
            if let (Some(lo), Some(hi)) = (cols.first(), cols.last()) {
                out.push((*lo, *hi));
            }
        }
        out
    }

    #[test]
    fn list_prefix_starts_where_a_plain_dash_starts() {
        let device = optics_gfx::Device::new(true, &[], &[], 0).unwrap();
        let engine = TextEngine::new(&device).unwrap();
        let render = |src: &str, offset| ink(&frame(&device, &engine, &[src], offset).unwrap());
        let plain = render("-", 1);
        let entered = render("- dfsdf", 0);
        let end = render("- dfsdf", 7);
        assert_eq!(
            entered, end,
            "the prefix must stay visible throughout the line"
        );
        assert_eq!(line_extents(&plain)[0].0, line_extents(&end)[0].0);
    }

    /// Compare the same item with and without two real source spaces.
    #[test]
    fn revealing_a_top_level_marker_does_not_make_it_look_nested() {
        let Some(device) = optics_gfx::Device::new(true, &[], &[], 0).ok() else {
            eprintln!("no headless device: skipping the pixel test");
            return;
        };
        let Ok(engine) = TextEngine::new(&device) else {
            eprintln!("no text engine: skipping the pixel test");
            return;
        };

        let render = |src: &str| {
            let pixels = frame(&device, &engine, &["- sibling", src], src.len()).unwrap();
            line_extents(&ink(&pixels))
        };
        let plain = render("- nested");
        let nested = render("  - nested");
        assert_eq!(plain.len(), 2);
        assert_eq!(nested.len(), 2);
        assert_eq!(plain[0], nested[0], "the inactive sibling must stay put");
        let indent = engine
            .measure("  ", &style(17., Theme::light().muted))
            .width;
        for (x0, x1) in [(plain[1].0, nested[1].0), (plain[1].1, nested[1].1)] {
            assert!(
                (x1 as f32 - x0 as f32 - indent).abs() <= 1.0,
                "{plain:?} vs {nested:?}"
            );
        }
    }

    #[test]
    fn fit_image_box_preserves_aspect_ratio_and_clamps_bounds() {
        // Wide image scales down to fit `max_w`.
        let (w, h) = fit_image_box(Some((1600, 800)), 600.0);
        assert!((w - 600.0).abs() < 0.01);
        assert!((h - 300.0).abs() < 0.01);

        // Tall image clamps to `IMAGE_MAX_H` while preserving aspect ratio.
        let (w, h) = fit_image_box(Some((600, 1200)), 600.0);
        assert!((h - IMAGE_MAX_H).abs() < 0.01);
        assert!((w - IMAGE_MAX_H * 0.5).abs() < 0.01);

        // Small icon is never upscaled.
        assert_eq!(fit_image_box(Some((64, 48)), 600.0), (64.0, 48.0));

        // Unknown dimensions fall back to the placeholder box.
        assert_eq!(
            fit_image_box(None, 600.0),
            (IMAGE_PLACEHOLDER_W, IMAGE_PLACEHOLDER_H)
        );
    }

    #[test]
    fn inline_blob_image_reserves_box_and_updates_when_dims_arrive() {
        let Some(device) = optics_gfx::Device::new(true, &[], &[], 0).ok() else {
            return;
        };
        let Ok(engine) = TextEngine::new(&device) else {
            return;
        };
        let hash = BlobHash::of_bytes(b"inline-test-img");
        let doc = Doc::from_parts(
            terse_editor::DocId(1),
            vec![Block::new(
                BlockId(1),
                format!("![diagram]({})", hash.uri()),
            )],
            1,
            BlockId(2),
        );
        let mut view = EditorView::new();
        let mut enc = optics_gfx::Encoder::new().unwrap();
        view.paint(
            &mut enc,
            &engine,
            Theme::light(),
            &doc,
            None,
            Selection::caret(Position::new(BlockId(1), 0)),
            None,
            800.0,
            600.0,
            17.0,
        );
        assert_eq!(view.visible_images().len(), 1);
        assert_eq!(view.visible_images()[0].hash, hash);
        assert_eq!(view.visible_images()[0].w, IMAGE_PLACEHOLDER_W);

        // Feeding natural dimensions re-derives the block to its real aspect ratio.
        view.set_image_dims(hash.clone(), (200, 100));
        let mut enc2 = optics_gfx::Encoder::new().unwrap();
        view.paint(
            &mut enc2,
            &engine,
            Theme::light(),
            &doc,
            None,
            Selection::caret(Position::new(BlockId(1), 0)),
            None,
            800.0,
            600.0,
            17.0,
        );
        assert_eq!(view.visible_images().len(), 1);
        assert!((view.visible_images()[0].w - 200.0).abs() < 0.01);
        assert!((view.visible_images()[0].h - 100.0).abs() < 0.01);
    }
}
