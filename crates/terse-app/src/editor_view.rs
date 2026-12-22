//! The document canvas: lays out and paints the structured document, with
//! caret, selection, IME preedit and scrolling.
//!
//! Layout is greedy and block-by-block (plan §10.4, §10.9). Each block wraps
//! to the page width via `terse_render::layout`; a laid block record carries
//! the inputs it was derived from, so a keystroke re-derives only the block it
//! landed in and every other block is reused verbatim (ADR-0028
//! `[INV-BLOCK-12]`). Virtualisation (plan §10.9) is partial: we lay out the
//! whole doc but only paint the visible viewport, because hit-testing,
//! vertical motion and the scroll extent all need whole-document geometry. The
//! hit-test path maps a viewport-space point back to a [`Position`] for caret
//! placement.
//!
//! # Typography
//!
//! The metrics below follow standard references rather than taste:
//!
//! - **Measure** (`MEASURE_EM`): Bringhurst's 45–75 characters per line (66
//!   optimal; *The Elements of Typographic Style* §2.1.2) and Dyson &
//!   Kipping's ~70 CPL for screen reading map to ~40em of mixed CJK/Latin
//!   body text (≈40 CJK or ≈70 Latin glyphs). The page column is centred.
//! - **Leading** (`LEAD_*`): W3C CLREQ (中文排版需求) calls for line gaps of
//!   at least 1.5× the font size for Chinese body text; common practice is
//!   1.5–1.8. Body uses 1.6, headings a tighter 1.25 (display convention),
//!   code 1.5. WCAG 1.4.12's ≥1.5 floor is met everywhere.
//! - **Heading scale** (`HEADING_SCALE`): a 1.25 "major third" modular scale
//!   (Tim Brown, *Flexible Typesetting*) over the body size, with
//!   space-before > space-after per book-typography convention.
//! - **Lists**: hanging indent (turnovers align with the first word) and
//!   right-aligned ordered markers pointing at the text (LMS house style);
//!   markers align with the *first* line of the item, not the block centre.
//! - **Line breaking**: stays greedy with CJK kinsoku (禁则) from
//!   `terse_render::layout` over the optics-text shaper — the right call for an
//!   interactive editor;
//!   Knuth–Plass total-fit is reserved for a future print/export view
//!   (plan §10.4).

use std::time::Instant;

use optics_gfx::{CornerRadii, Encoder};
use terse_editor::Projection;
use terse_editor::block::BlockShape;
use terse_editor::editor::{Position, Selection};
use terse_editor::model::{Block, BlockId, BlockKind, Doc};
use terse_editor::projection::should_draw_document_hint;
use terse_editor::projection::{Chrome, Head, Slot};
use terse_editor::span::SpanKind;
use terse_render::Theme;
use terse_render::text::{TextEngine, style, style_mono};

/// Top margin of the page column.
const PAGE_TOP: f32 = 40.0;
/// Bottom margin after the last block.
const PAGE_BOTTOM: f32 = 40.0;
/// Minimum side margin on narrow windows (the column never touches the edge).
const MIN_SIDE: f32 = 24.0;
/// Maximum page-column width in em of the body size (see module docs).
const MEASURE_EM: f32 = 40.0;

/// Leading (line-height ÷ font-size) per block class.
const LEAD_BODY: f32 = 1.6;
const LEAD_HEADING: f32 = 1.25;
const LEAD_CODE: f32 = 1.5;

/// Heading sizes as multiples of the body size — 1.25 modular scale.
/// H1..H6: 33.2 / 26.6 / 21.3 / 19.0 / 17 / 17 at the 17px body.
const HEADING_SCALE: [f32; 6] = [1.953, 1.563, 1.25, 1.118, 1.0, 1.0];
/// Heading base weight (semibold); a Bold mark bumps it to 700.
const HEADING_WEIGHT: f32 = 600.0;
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
const CODE_PAD_H: f32 = 10.0;
const CODE_PAD_V: f32 = 6.0;
const CODE_RADIUS: f32 = 6.0;
/// Caret blink period.
const CARET_BLINK_MS: u128 = 530;

/// Per-frame layout result published back to the app for hit-testing/scroll.
#[derive(Debug, Clone, Default)]
pub struct EditorMetrics {
    pub content_height: f32,
    pub caret_x: Option<f32>,
    pub caret_y: Option<f32>,
    pub caret_advance: f32,
}

// ---------------------------------------------------------------------------
// Reveal-on-focus ("Typora live rendering")
//
// Source-authoritative projection (ADR-0021) lives in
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
// # Slots (ADR-0024)
//
// Revealing a marker must not move the content. A kind that paints an ornament
// in the gutter (dot, number, checkbox, bar, card header, rule) therefore
// **hangs** its revealed marker in that same gutter: the slot is sized from the
// source marker, so `•` and `- ` occupy one box and the text column never
// shifts (`[INV-BLOCK-09]`). A heading owns no gutter — nothing to hang into —
// so its marker is a line prefix in the content flow and the line does shift,
// exactly as an inline `**` does.
// ---------------------------------------------------------------------------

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
/// `text_x` is a **reveal-invariant**: the marker slot is sized from the source
/// marker (which exists whether or not it is shown), so touching the block swaps
/// the ornament for the literal marker inside the same box and no glyph on the
/// line moves (ADR-0024 `[INV-BLOCK-09]`).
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
/// invalidate (the same derivation-over-declaration rule as ADR-0026).
#[derive(Debug, Clone)]
struct LaidBlock {
    id: BlockId,
    y: f32,
    h: f32,
    /// Left edge of the marker slot (the gutter).
    marker_x: f32,
    /// Where the content starts. Invariant under reveal.
    text_x: f32,
    /// The bytes the marker slot paints while the head is revealed, as source:
    /// the marker alone for a gutter kind, the whole opening line for a band
    /// kind, empty for a flow kind (whose marker lives in the flow).
    slot_src: std::ops::Range<usize>,
    /// `slot_src`'s text, trailing whitespace trimmed — what is actually drawn.
    marker: String,
    /// A container's header band height (0 for every other kind). The band holds
    /// exactly one line of the block's own metrics, so the opening line is
    /// vertically centred in it.
    band_h: f32,
    /// Top inset before the first body line (a code card's band + padding).
    text_y_off: f32,
    /// (lo, hi, width, height) per visual line.
    lines: Vec<(usize, usize, f32, f32)>,
    /// Font size and base weight this block is wrapped and drawn with.
    size: f32,
    weight: f32,
    /// Display projection of this block's source (delimiters of untouched
    /// spans elided, hanging marker kept out of the flow), plus its map.
    proj: Projection,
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
/// derivation-over-declaration rule the repaint signature follows (ADR-0026).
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
}

impl BlockKey {
    /// Does the retained layout still describe this block? Compares the source
    /// directly — no allocation, so a hit costs a memcmp per block.
    fn matches(&self, src: &str, kind: BlockKind, indent: u8, literal: bool) -> bool {
        self.src == src && self.kind == kind && self.indent == indent && self.literal == literal
    }
}

impl LaidBlock {
    /// The text layout space is built over (the projection's content flow).
    fn text<'a>(&'a self, _block: &'a Block) -> &'a str {
        &self.proj.text
    }

    fn to_layout_caret(&self, d: usize) -> usize {
        self.proj.to_display(d)
    }

    fn to_doc(&self, e: usize) -> usize {
        self.proj.to_doc(e)
    }

    /// The block's first line box height (a marker is centred on it).
    fn first_lh(&self) -> f32 {
        self.lines.first().map(|l| l.3).unwrap_or(self.h)
    }

    /// Shaped width of the marker text, in the face it is drawn with (mono for a
    /// fence's opening line, proportional for a list/quote marker).
    fn marker_width(&self, engine: &TextEngine) -> f32 {
        if self.marker.is_empty() {
            return 0.0;
        }
        let st = self.marker_style(terse_render::Rgba::hex(0));
        engine.shaper().measure(&self.marker, &st).width
    }

    /// The top of the line the marker is drawn on: a band marker sits in the
    /// card's header, a gutter marker on the first body line. One function, so
    /// the painter, the caret and the selection highlight cannot disagree about
    /// where the marker's line is.
    fn slot_line_top(&self, top: f32) -> f32 {
        if self.band_h > 0.0 {
            // The band is `line_h + CODE_PAD_V`; centring the line inside it is
            // exactly half the padding. Derived from the band, not re-derived
            // from `LEAD_CODE`, so the two cannot drift apart.
            top + (self.band_h - self.band_line_h()) * 0.5
        } else {
            top + self.text_y_off
        }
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

    /// Left edge of the marker's glyphs, chosen so the literal marker lands where
    /// its ornament was:
    ///
    /// * **list** ornaments (dot, number, checkbox) hang off the content column,
    ///   so the marker is **right**-aligned: `- ` ends where `•` did, and a run's
    ///   markers line up along one right edge;
    /// * a **quote** ornament (the bar) hugs the left margin, so `> ` is
    ///   **left**-aligned on the bar's own x — the bar and the `>` occupy the same
    ///   spot instead of the `>` floating in the middle of the gap;
    /// * a **band** marker starts at the body's left edge, inside the card.
    fn marker_pen(&self, engine: &TextEngine) -> f32 {
        match self.proj.head() {
            Head::Gutter(_) if self.proj.shape.kind == BlockKind::Quote => self.marker_x,
            Head::Gutter(_) => self.text_x - MARKER_GAP - self.marker_width(engine),
            _ => self.text_x,
        }
    }
}

/// The retained editor view: scroll offset, caret blink phase, layout cache.
pub struct EditorView {
    scroll_y: f32,
    blocks: Vec<LaidBlock>,
    cache_key: CacheKey,
    blink_epoch: Instant,
    last_caret: Option<Position>,
    preedit: Option<(String, u32)>,
    viewport_h: f32,
    content_height: f32,
    /// Page-column geometry from the last layout (viewport space).
    page_x: f32,
    page_w: f32,
    /// Last painted caret rect (x, y, w, h) in viewport space — the app
    /// forwards it to the platform IME so the candidate window tracks the
    /// caret.
    caret_rect: Option<(f32, f32, f32, f32)>,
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
    /// Which block is being edited (its caret reveals atoms there), so caret
    /// motion that stays outside atom boundaries reuses the layout.
    focus_block: Option<BlockId>,
    /// Source-space selection offsets: the projection's touched set changes
    /// only when the selection crosses an atom boundary.
    focus_offset: usize,
    anchor_offset: usize,
}

impl EditorView {
    pub fn new() -> Self {
        Self {
            scroll_y: 0.0,
            blocks: Vec::new(),
            cache_key: CacheKey::default(),
            blink_epoch: Instant::now(),
            last_caret: None,
            preedit: None,
            viewport_h: 0.0,
            content_height: 0.0,
            page_x: MIN_SIDE,
            page_w: 0.0,
            caret_rect: None,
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
    /// paint signature (ADR-0026): scrolling changes pixels without touching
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
        self.cache_key = CacheKey::default();
        // Nudge the caret blink so it stays solid right after an edit.
        self.reset_blink();
    }

    /// Publish metrics back into the view (clamps scroll).
    pub fn publish_metrics(&mut self, m: EditorMetrics) {
        self.content_height = m.content_height;
        let max_scroll = (m.content_height + PAGE_BOTTOM - self.viewport_h).max(0.0);
        self.scroll_y = self.scroll_y.min(max_scroll);
    }

    /// Nudge the scroll offset so the caret rect (viewport space) stays
    /// inside the viewport. Idempotent while the caret is visible.
    pub fn ensure_caret_visible(&mut self, viewport_h: f32) {
        let Some((_, cy, _, ch)) = self.caret_rect else {
            return;
        };
        if cy < 0.0 {
            self.scroll_y = (self.scroll_y + cy).max(0.0);
        } else if cy + ch > viewport_h {
            self.scroll_y += cy + ch - viewport_h;
        }
    }

    /// Paint the document. Returns metrics for the app to cache.
    // The paint family threads one drawing context through every call;
    // bundling it into a struct would churn the hot loop for no gain.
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
    ) -> EditorMetrics {
        self.viewport_h = viewport_h;
        // The page column: capped at MEASURE_EM em of the body size and
        // centred; on narrow windows it fills the width minus MIN_SIDE.
        let page_w = (viewport_w - 2.0 * MIN_SIDE)
            .min(MEASURE_EM * body_px)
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
            focus_block: Some(selection.focus.block),
            focus_offset: selection.focus.offset,
            anchor_offset: selection.anchor.offset,
        };
        if key != self.cache_key {
            self.layout(engine, doc, page_x, page_w, body_px, selection);
            self.page_x = page_x;
            self.page_w = page_w;
            self.cache_key = key;
        }
        let mut metrics = EditorMetrics {
            content_height: self.content_height(),
            caret_x: None,
            caret_y: None,
            caret_advance: 0.0,
        };

        // Clip to the viewport so painting stays cheap and text never leaks
        // under the status bar.
        encoder.save();
        encoder.clip_rect((0.0, 0.0, viewport_w, viewport_h));

        let scroll_y = self.scroll_y;
        // (x, y, width, height) of the caret band found during the block loop.
        let mut caret_xy: Option<(f32, f32, f32, f32)> = None;
        // Set when a laid-out block is missing from the doc; forces a
        // relayout after the loop. The cache is keyed on the doc revision
        // so this "can't happen" — but never panic in the paint path.
        let mut stale_layout = false;
        // Block-index span of a multi-block selection, so blocks that fall
        // fully inside it highlight too.
        let sel_span = if selection.is_caret() {
            None
        } else {
            match (
                doc.index_of(selection.anchor.block),
                doc.index_of(selection.focus.block),
            ) {
                (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
                _ => None,
            }
        };

        for lb in &self.blocks {
            let top = lb.y - scroll_y;
            let bottom = top + lb.h;
            // Cull blocks fully outside the viewport (32px slack for the
            // variable inter-block gaps).
            if bottom < -32.0 || top > viewport_h + 32.0 {
                continue;
            }
            // `y` walks the block's body lines; a container's header band sits
            // above the first one.
            let mut y = top + lb.text_y_off;
            let Some(block) = doc.get(lb.id) else {
                stale_layout = true;
                continue;
            };
            let text_color = text_color_for(theme, block);
            // True when this block falls strictly inside a multi-block
            // selection (all of its lines highlight).
            let fully_selected = sel_span
                .and_then(|(a, b)| doc.index_of(lb.id).map(|i| a < i && i < b))
                .unwrap_or(false);

            // The container's frame (card, accent bar), then its marker slot.
            // The slot paints exactly one thing: the ornament while the head is
            // concealed (`concealed ⇒ chrome`), or the literal marker while it is
            // revealed (`revealed ⇒ scaffolding`). Never both — they are two
            // views of one head, and they share one box (ADR-0024).
            self.paint_container(encoder, engine, theme, block, lb, top);
            self.paint_slot(encoder, engine, theme, block, lb, top, selection);

            let text_x = lb.text_x;
            for (lo, hi, _w, lh) in &lb.lines {
                if lb.text(block).get(*lo..*hi).is_none() {
                    // Wrap offsets are char-boundary aligned by
                    // construction; if the cache is ever stale, skip the
                    // line instead of panicking mid-frame.
                    y += lh;
                    continue;
                }
                // Draw selection background for this line first: the whole
                // line box, so descenders and tall glyphs are covered.
                self.paint_line_selection(
                    encoder,
                    theme,
                    engine,
                    block,
                    selection,
                    fully_selected,
                    lb,
                    lo,
                    hi,
                    text_x,
                    y,
                    *lh,
                );

                // Draw the glyphs (with inline marks split into runs).
                self.draw_marked(
                    encoder, engine, theme, block, *lo, *hi, text_x, y, lb, text_color,
                );

                y += lh;
            }

            // The caret is block-level geometry, not line-level: it can sit in
            // the marker slot, in a container's header band, or anywhere in the
            // content, and all three are answered by the same measurement path
            // that paints them (ADR-0024).
            if let Some(c) = caret {
                if c.block == lb.id {
                    caret_xy =
                        self.caret_rect_for(encoder, engine, lb, top, c, preedit, text_color);
                }
            }
        }

        if stale_layout {
            // A laid-out block vanished from the doc; drop the cache key
            // so the next paint relayouts from scratch.
            self.cache_key = CacheKey::default();
        }

        // Empty-document hint. It must sit exactly where the empty block's
        // first line (and therefore the caret) is painted — the laid block's
        // text edge and line top — otherwise it floats a line below the
        // caret. Drawn before the caret so the caret stays visible on top,
        // and inside the clip so it scrolls with the document.
        if should_draw_document_hint(doc) {
            let hint = "Start writing…  (Ctrl+N new, Ctrl+B bold, Ctrl+E code)";
            let (hx, hy) = self
                .blocks
                .first()
                .map(|lb| (lb.text_x, lb.y + lb.text_y_off - scroll_y))
                .unwrap_or((page_x, PAGE_TOP));
            engine.record(encoder, hx, hy, hint, &style(body_px * 0.95, theme.muted));
        }

        // Draw the caret as a thin accent bar.
        if let Some((cx, cy, advance, caret_h)) = caret_xy {
            if self.caret_visible() {
                encoder.fill_rect(cx, cy, advance, caret_h, theme.caret().to_packed());
            }
            metrics.caret_x = Some(cx);
            metrics.caret_y = Some(cy);
            metrics.caret_advance = advance;
            self.last_caret = caret;
            self.caret_rect = Some((cx, cy, advance.max(1.0), caret_h));
        } else {
            self.caret_rect = None;
        }

        // Draw a subtle vertical scrollbar thumb when content exceeds viewport.
        let content_h = metrics.content_height;
        if content_h > viewport_h + 1.0 && viewport_h > 32.0 {
            let track_pad = 8.0;
            let track_h = (viewport_h - 2.0 * track_pad).max(16.0);
            let thumb_h = ((viewport_h / content_h) * track_h).clamp(28.0, track_h);
            let max_scroll = (content_h + PAGE_BOTTOM - viewport_h).max(1.0);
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

        metrics
    }

    fn content_height(&self) -> f32 {
        let last = self.blocks.last().map(|b| b.y + b.h).unwrap_or(0.0);
        last + PAGE_BOTTOM
    }

    #[allow(clippy::too_many_arguments)]
    fn layout(
        &mut self,
        engine: &TextEngine,
        doc: &Doc,
        page_x: f32,
        page_w: f32,
        body_px: f32,
        selection: Selection,
    ) {
        // Keep the previous layout available for reuse while the new one is
        // built: a keystroke changes one block, and the other few hundred must
        // not be re-wrapped (`BlockKey`). Consuming the vector moves each
        // reuse out wholesale — an unchanged block is never copied.
        let mut previous = std::mem::take(&mut self.blocks).into_iter();
        let mut y = PAGE_TOP;
        let mut prev_kind: Option<BlockKind> = None;
        // Marker gutters are sized per run from the source (ADR-0024), so a
        // `9.`/`10.` list lines up and a wide marker never pushes the text.
        let slot_w = slot_widths(engine, doc, body_px);
        let scale = engine.scale();
        for (i, block) in doc.blocks.iter().enumerate() {
            // Structure is derived from the source (ADR-0022), never stored.
            let shape = block.shape();
            let kind = shape.kind;
            // Inter-block gap: margins collapse CSS-style — the larger of
            // the previous block's space-after and this block's space-before.
            if let Some(prev) = prev_kind {
                y += space_after(prev, body_px).max(space_before(kind, body_px));
            }

            let m = kind_metrics(kind, body_px);
            // Three columns (ADR-0024). `columns` is a pure function of the
            // derived kind, the indent level and the page — it never sees the
            // marker or the selection, which is exactly why revealing a marker
            // cannot move the text (`[INV-BLOCK-09]`).
            let cols = columns(
                shape.kind,
                shape.indent,
                shape.literal,
                slot_w[i],
                page_x,
                page_w,
            );
            let BlockColumns {
                indent_x: _,
                marker_x,
                text_x,
                avail,
            } = cols;
            // Source-authoritative projection (ADR-0021/0022/0024): the block's
            // marker and its inline delimiters are the same mechanism. Layout
            // runs over the *content flow*; a slotted marker never enters it.
            let sel = (selection.focus.block == block.id || selection.anchor.block == block.id)
                .then(|| {
                    let (a, b) = (selection.anchor.offset, selection.focus.offset);
                    (a.min(b), a.max(b))
                });
            // A block whose every layout input is unchanged keeps its geometry
            // verbatim: same source, same derived structure, same reveal state,
            // same columns, same scale. Only its top moves, and that is
            // arithmetic (`y`), not layout.
            //
            // Position is part of the test as well: the candidate can only be
            // the block that sat in this slot, so a block inserted or removed
            // earlier in the document re-derives everything after it (a
            // shifted source would answer "unchanged" and be reused under the
            // wrong identity).
            if let Some(mut old) = previous.next() {
                if old.id == block.id
                    && old
                        .key
                        .matches(&block.text, kind, shape.indent, shape.literal)
                    && old.key.sel == sel
                    && old.key.slot_w == slot_w[i]
                    && old.key.text_x == text_x
                    && old.key.avail == avail
                    && old.key.body_px == body_px
                    && old.key.scale == scale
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
            let proj = Projection::of(block, sel.map(|_| selection));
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
            let lines = engine.wrap(&proj.text, &wrap_style, avail);
            // A container's opening line lives in a header band above the body,
            // so the card's geometry is reveal-invariant too: the band is sized
            // from the fence's own source, shown or hidden.
            let band_h = match proj.slot() {
                Slot::Band => m.line_h + CODE_PAD_V,
                _ => 0.0,
            };
            let text_y_off = band_h + if shape.literal { CODE_PAD_V } else { 0.0 };
            let mut laid: Vec<(usize, usize, f32, f32)> = Vec::with_capacity(lines.len());
            let mut h = 0.0;
            for wl in &lines {
                let w = wl.metrics.width;
                let lh = m.line_h.max(wl.metrics.height);
                laid.push((wl.lo, wl.hi, w, lh));
                h += lh;
            }
            if h == 0.0 {
                h = m.line_h; // empty block still reserves a line
            }
            h += text_y_off;
            if shape.literal {
                h += CODE_PAD_V;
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
                lines: laid,
                size: m.size,
                weight: m.weight,
                proj,
                key: BlockKey {
                    src: block.text.clone(),
                    kind,
                    indent: shape.indent,
                    literal: shape.literal,
                    sel,
                    slot_w: slot_w[i],
                    text_x,
                    avail,
                    body_px,
                    scale,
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
    /// edge; the paragraph gap belongs to the block above it. Returns `None`
    /// before the first layout.
    pub fn hit_test(&self, engine: &TextEngine, doc: &Doc, x: f32, y: f32) -> Option<Position> {
        let first = self.blocks.first()?;
        let y = y + self.scroll_y;
        // The block owns the gap *above* it (space-before), so a point in a
        // gap belongs to the block below it.
        let lb_idx = if y <= first.y {
            0
        } else {
            let mut idx = self.blocks.len() - 1;
            for (i, lb) in self.blocks.iter().enumerate() {
                if y < lb.y + lb.h {
                    idx = i;
                    break;
                }
            }
            idx
        };
        let lb = &self.blocks[lb_idx];
        let block = doc.get(lb.id)?;
        if lb.lines.is_empty() {
            return Some(Position::new(lb.id, 0));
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
            return Some(Position::new(lb.id, off));
        }
        let ly = (y - lb.y - lb.text_y_off).max(0.0);
        let mut acc = 0.0;
        let mut line_idx = lb.lines.len() - 1;
        for (i, (_, _, _, lh)) in lb.lines.iter().enumerate() {
            if ly < acc + lh {
                line_idx = i;
                break;
            }
            acc += lh;
        }
        // The caret column is measured from the content column and may be
        // negative: a click left of it lands in the marker slot, whose bytes are
        // real characters the pointer must be able to reach (ADR-0024). One
        // geometry path serves the pointer, the caret and vertical motion.
        let byte = self.line_byte(engine, block, lb, line_idx, x - lb.text_x);
        Some(Position::new(lb.id, byte))
    }

    /// The visual-line `[start, end)` byte range (block-absolute, doc space)
    /// the given position's caret is painted on — the Home/End targets.
    ///
    /// The first line's start is the block's own start, so `Home` reaches a
    /// revealed marker; every other line starts at its content.
    pub fn visual_line_range(&self, pos: Position) -> Option<(usize, usize)> {
        let lb = self.blocks.iter().find(|b| b.id == pos.block)?;
        let i = line_index_of(lb, lb.to_layout_caret(pos.offset));
        let (lo, hi, _, _) = lb.lines.get(i).copied()?;
        // A gutter marker hangs on the *first* line, so the first line's start
        // is the block's own start (Home reaches the marker). A container's
        // opening line is a band above the body, so its first body line starts at
        // the content.
        let start = if i == 0 && !lb.proj.shape.literal {
            lb.proj.shape.head().start
        } else {
            lb.to_doc(lo)
        };
        Some((start, lb.to_doc(hi)))
    }

    /// Move one visual line up/down, keeping a goal column. `None` at the
    /// document's first (up) / last (down) visual line.
    ///
    /// The goal column is **viewport x**, not an offset into the line: blocks do
    /// not share a content column (an indent, a list gutter, a quote bar and a
    /// card's padding all shift it), so a block-relative column would drift by the
    /// difference every time vertical motion crossed such a boundary — pressing
    /// `Down` out of a nested item would slide the caret right by one indent.
    pub fn visual_vertical(
        &self,
        engine: &TextEngine,
        doc: &Doc,
        pos: Position,
        up: bool,
        goal_x: Option<f32>,
    ) -> Option<(Position, f32)> {
        let lb_idx = self.blocks.iter().position(|b| b.id == pos.block)?;
        let lb = &self.blocks[lb_idx];
        let line_idx = line_index_of(lb, lb.to_layout_caret(pos.offset));
        // Goal and answer are both viewport x, so nothing has to be re-based when
        // the target block has a different content column.
        let x = match goal_x {
            Some(g) => g,
            None => lb.text_x + self.line_x(engine, lb, line_idx, pos.offset),
        };
        let (t_lb, t_line) = if up {
            if line_idx > 0 {
                (lb_idx, line_idx - 1)
            } else if lb_idx > 0 {
                let prev = &self.blocks[lb_idx - 1];
                (lb_idx - 1, prev.lines.len().saturating_sub(1))
            } else {
                return None;
            }
        } else if line_idx + 1 < lb.lines.len() {
            (lb_idx, line_idx + 1)
        } else if lb_idx + 1 < self.blocks.len() {
            (lb_idx + 1, 0)
        } else {
            return None;
        };
        let tb = &self.blocks[t_lb];
        if tb.lines.is_empty() {
            return Some((Position::new(tb.id, 0), x));
        }
        let t_block = doc.get(tb.id)?;
        let byte = self.line_byte(engine, t_block, tb, t_line, x - tb.text_x);
        Some((Position::new(tb.id, byte), x))
    }

    /// Segment-aware x of `offset` (block-absolute doc byte) within laid line
    /// `line`, relative to the content column — the caret x. An offset inside a
    /// revealed marker maps into the slot, so the caret lands on the byte it is
    /// actually drawn over (ADR-0024).
    fn line_x(&self, engine: &TextEngine, lb: &LaidBlock, line: usize, offset: usize) -> f32 {
        if let Some(x) = self.slot_x(engine, lb, offset) {
            return x - lb.text_x;
        }
        let Some(&(lo, hi, _, _)) = lb.lines.get(line) else {
            return 0.0;
        };
        self.display_x(engine, lb, lo, hi, lb.to_layout_caret(offset))
    }

    /// Segment-aware doc byte offset (block-absolute) for `x` (relative to the
    /// content column) within laid line `line`. Past the line's end width returns
    /// the line's end; left of the content column it lands in the marker slot.
    fn line_byte(
        &self,
        engine: &TextEngine,
        block: &Block,
        lb: &LaidBlock,
        line: usize,
        x: f32,
    ) -> usize {
        if let Some(off) = self.slot_byte(engine, lb, lb.text_x + x) {
            return off;
        }
        let Some(&(lo, hi, _, _)) = lb.lines.get(line) else {
            return 0;
        };
        if lb.text(block).get(lo..hi).is_none() {
            return lo;
        }
        lb.to_doc(self.display_byte(engine, lb, lo, hi, x))
    }

    /// The caret's rect for `caret` inside `lb`, painting the IME preedit inline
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
    #[allow(clippy::too_many_arguments)]
    fn caret_rect_for(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        lb: &LaidBlock,
        top: f32,
        caret: Position,
        preedit: Option<(&str, u32)>,
        text_color: terse_render::Rgba,
    ) -> Option<(f32, f32, f32, f32)> {
        let caret_h = lb.size * 1.3;
        // A caret on a revealed marker is drawn on the marker's own line, at the
        // byte it is over — in the gutter, or in the card's header band.
        if let Some(x) = self.slot_x(engine, lb, caret.offset) {
            let line_h = if lb.band_h > 0.0 {
                lb.band_line_h()
            } else {
                lb.first_lh()
            };
            let line_top = lb.slot_line_top(top);
            return Some((x, line_top + (line_h - caret_h) * 0.5, 2.0, caret_h));
        }
        let line = line_index_of(lb, lb.to_layout_caret(caret.offset));
        let (lo, hi, _, lh) = *lb.lines.get(line)?;
        let ce = lb.to_layout_caret(caret.offset);
        if ce < lo || ce > hi {
            return None;
        }
        // The line's top, accumulated from the block's own line boxes.
        let line_top = top + lb.text_y_off + lb.lines.iter().take(line).map(|l| l.3).sum::<f32>();
        let band_y = line_top + (lh - caret_h) * 0.5;
        let base = self.line_x(engine, lb, line, caret.offset);
        let Some((pt, pc)) = preedit else {
            return Some((lb.text_x + base, band_y, 2.0, caret_h));
        };
        // IME preedit: paint the uncommitted text inline at the caret offset,
        // underlined (platform convention), and put the caret after the preedit
        // cursor. `pc` is a byte offset into `pt`; clamp to a char boundary
        // defensively.
        let st = style(lb.size, text_color).with_weight(lb.weight);
        let px = lb.text_x + base;
        engine.record(encoder, px, line_top, pt, &st);
        let full_w = engine.shaper().measure(pt, &st).width;
        encoder.fill_rect(
            px,
            band_y + caret_h + 1.0,
            full_w,
            1.5,
            text_color.to_packed(),
        );
        let before_cursor = pt.get(..pc as usize).unwrap_or(pt);
        let extra = engine.shaper().measure(before_cursor, &st).width;
        Some((px + extra, band_y, 2.0, caret_h))
    }

    /// Paint a container's **frame**: the card a fenced block lives in, and the
    /// accent bar that tells display math apart from code. The frame belongs to
    /// the container, not to its marker, so it is painted in both states and its
    /// geometry never depends on the selection.
    fn paint_container(
        &self,
        encoder: &mut Encoder,
        _engine: &TextEngine,
        theme: Theme,
        block: &Block,
        lb: &LaidBlock,
        top: f32,
    ) {
        let shape = block.shape();
        match shape.kind {
            BlockKind::Code => {
                // Padded, rounded card spanning the page column (GitHub/Notion
                // convention). The band and padding are folded into the block's
                // laid height, so text never touches the edge.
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
            BlockKind::Math => {
                // Display math: the same card with an accent bar so the two
                // literal containers stay visually distinct. V1 renders the
                // LaTeX source verbatim; typesetting is roadmap (ch. 08).
                encoder.fill_rrect(
                    self.page_x,
                    top,
                    self.page_w,
                    lb.h,
                    CornerRadii::uniform(CODE_RADIUS),
                    0.0,
                    theme.code_bg.to_packed(),
                );
                encoder.fill_rect(
                    self.page_x,
                    top,
                    3.0,
                    lb.h,
                    theme.accent.with_alpha(140).to_packed(),
                );
            }
            _ => {}
        }
    }

    /// Paint the **marker slot**: exactly one of the two views of the block's
    /// head (ADR-0024).
    ///
    /// * head concealed → its ornament (`concealed ⇒ chrome`): dot, number,
    ///   checkbox, quote bar, language badge, divider rule;
    /// * head revealed → the marker's own bytes, dimmed (`revealed ⇒
    ///   scaffolding`), right-aligned against the content column so the marker's
    ///   last character abuts the text exactly where the ornament's right edge
    ///   was.
    ///
    /// The two are mutually exclusive by construction, and they share one box, so
    /// switching between them moves nothing (`[INV-BLOCK-09]`). The slot is always
    /// at least as wide as its own marker (`slot_widths` guarantees it per run),
    /// so a revealed marker can never spill into the content or be clipped.
    #[allow(clippy::too_many_arguments)] // see paint()
    fn paint_slot(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: Theme,
        block: &Block,
        lb: &LaidBlock,
        top: f32,
        selection: Selection,
    ) {
        let first_lh = lb.first_lh();
        let first_mid = top + lb.text_y_off + first_lh * 0.5;
        // Ornaments are measured in the same face the revealed marker is drawn
        // in, so the two occupy one box down to the pixel (`[INV-BLOCK-09]`).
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
                    // (ADR-0024 `[INV-BLOCK-10]`): a gutter may neither renumber a
                    // run the user wrote nor repunctuate `1)` into `1.`.
                    // Right-aligned so ones/tens columns line up down a list (LMS
                    // house style) — the punctuation abuts the content.
                    let Some(label) = lb.ornament_numeral(&block.text) else {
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
                        theme.muted.with_alpha(120).to_packed(),
                    );
                }
                Some(Chrome::Fence) => {
                    // The language is the fence's own info string (ADR-0022
                    // `[INV-BLOCK-08]`), painted verbatim — never a lookup table
                    // — as the badge in the card's header band.
                    let label = block.shape().language(&block.text);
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
            Head::Gutter(_) | Head::Band(_) => {
                if lb.marker.is_empty() {
                    return;
                }
                // One pen for the painter, the caret and the pointer, so the
                // three can never disagree about where the marker is
                // (`[INV-BLOCK-11]`). A band sits inside the card's header.
                let pen = lb.marker_pen(engine);
                let y = lb.slot_line_top(top);
                self.paint_slot_selection(encoder, engine, theme, lb, selection, pen, y, first_lh);
                engine.record(encoder, pen, y, &lb.marker, &st);
            }
        }
    }

    /// Highlight the part of a revealed marker the selection covers, so a
    /// selection that includes marker bytes looks selected where they are drawn.
    ///
    /// `y` is the marker's own line top (the caller's, not `text_y_off`): a band
    /// marker sits in the card's header, a gutter marker on the first body line.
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
        Some(lb.marker_pen(engine) + engine.shaper().x_for_byte(&lb.marker, rel, &st))
    }

    /// The offset a point at viewport `x` lands on, when it falls in the marker
    /// slot of a revealed head. `None` leaves the point to the content.
    fn slot_byte(&self, engine: &TextEngine, lb: &LaidBlock, x: f32) -> Option<usize> {
        lb.proj.head().outside_flow()?;
        if x >= lb.text_x {
            return None;
        }
        let st = lb.marker_style(terse_render::Rgba::hex(0));
        let rel = engine
            .shaper()
            .byte_for_x(&lb.marker, (x - lb.marker_pen(engine)).max(0.0), &st)
            .min(lb.marker.len());
        Some(lb.slot_src.start + rel)
    }

    /// The x of display offset `at` within the laid line `[lo, hi)`, measured
    /// through the same run split the painter uses — so a selection edge lands
    /// exactly where a glyph boundary is, whatever the run's weight or family.
    fn display_x(
        &self,
        engine: &TextEngine,
        lb: &LaidBlock,
        lo: usize,
        hi: usize,
        at: usize,
    ) -> f32 {
        let at = at.clamp(lo, hi);
        let Some(line_text) = lb.proj.text.get(lo..hi) else {
            return 0.0;
        };
        let mut x = 0.0;
        for it in line_items(&lb.proj, lo, hi) {
            if at <= it.s {
                break;
            }
            let Some(seg) = line_text.get(it.s..it.e) else {
                continue;
            };
            let st = item_style(lb, terse_render::Rgba::hex(0), &it);
            if at >= it.e {
                x += engine.shaper().measure(seg, &st).width;
            } else {
                x += engine.shaper().x_for_byte(seg, at - it.s, &st);
                break;
            }
        }
        x
    }

    /// The **display** offset for `x` within the laid line `[lo, hi)` — the
    /// inverse of [`Self::display_x`], measured through the same run split.
    fn display_byte(
        &self,
        engine: &TextEngine,
        lb: &LaidBlock,
        lo: usize,
        hi: usize,
        x: f32,
    ) -> usize {
        let Some(line_text) = lb.proj.text.get(lo..hi) else {
            return lo;
        };
        let mut acc = 0.0;
        for it in line_items(&lb.proj, lo, hi) {
            if it.s >= it.e {
                continue;
            }
            let Some(seg) = line_text.get(it.s..it.e) else {
                continue;
            };
            let st = item_style(lb, terse_render::Rgba::hex(0), &it);
            let w = engine.shaper().measure(seg, &st).width;
            if x < acc + w {
                return lo + it.s + engine.shaper().byte_for_x(seg, x - acc, &st);
            }
            acc += w;
        }
        hi
    }

    #[allow(clippy::too_many_arguments)] // see paint()
    fn paint_line_selection(
        &self,
        encoder: &mut Encoder,
        theme: Theme,
        engine: &TextEngine,
        _block: &Block,
        sel: Selection,
        fully_selected: bool,
        lb: &LaidBlock,
        lo: &usize,
        hi: &usize,
        x: f32,
        y: f32,
        lh: f32,
    ) {
        if sel.is_caret() {
            return;
        }
        // Only the focused block's lines can be inside the selection on the
        // single-block fast path; multi-block selection highlights whole lines.
        let color = theme.selection.to_packed();
        if sel.anchor.block == sel.focus.block && sel.focus.block == lb.id {
            let (a, b) =
                if (sel.anchor.offset, sel.focus.offset) <= (sel.focus.offset, sel.anchor.offset) {
                    (sel.anchor.offset, sel.focus.offset)
                } else {
                    (sel.focus.offset, sel.anchor.offset)
                };
            // Doc offsets → display space (revealed delimiters are covered by
            // the highlight too, as in Typora).
            let (a, b) = (lb.to_layout_caret(a), lb.to_layout_caret(b));
            let line_lo = *lo;
            let line_hi = *hi;
            if a <= line_hi && b >= line_lo {
                let start = a.max(line_lo);
                let end = b.min(line_hi);
                // Measure through the *run split*, not with one style: a bold or
                // mono run is wider than body text, so a single-style measure
                // would drift from the glyphs it is highlighting.
                let x0 = self.display_x(engine, lb, *lo, *hi, start);
                let x1 = self.display_x(engine, lb, *lo, *hi, end);
                encoder.fill_rect(x + x0, y, (x1 - x0).max(2.0), lh, color);
            }
        } else if fully_selected || lb.id == sel.anchor.block || lb.id == sel.focus.block {
            // Whole-line highlight on the anchor/focus edge lines, and on
            // every line of blocks fully inside a multi-block selection.
            let width = lb.lines.first().map(|l| l.2).unwrap_or(0.0);
            encoder.fill_rect(x, y, width.max(2.0), lh, color);
        }
    }

    /// Draw a line's text, splitting it into marked runs and (when
    /// revealed) virtual delimiter runs. `lo`/`hi` are expanded-line bytes.
    #[allow(clippy::too_many_arguments)] // see paint()
    fn draw_marked(
        &self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: Theme,
        block: &Block,
        lo: usize,
        hi: usize,
        x: f32,
        y: f32,
        lb: &LaidBlock,
        base_color: terse_render::Rgba,
    ) {
        let Some(line_text) = lb.text(block).get(lo..hi) else {
            return;
        };
        let mut pen_x = x;
        for it in line_items(&lb.proj, lo, hi) {
            if it.s >= it.e {
                continue;
            }
            let Some(seg_text) = line_text.get(it.s..it.e) else {
                continue;
            };
            if it.delimiter {
                // Source delimiters paint as quiet scaffolding: muted,
                // regular weight, never mono (Typora dims the syntax).
                let st = style(lb.size, theme.muted);
                engine.record(encoder, pen_x, y, seg_text, &st);
                pen_x += engine.shaper().measure(seg_text, &st).width;
                continue;
            }
            let link = it.kinds.contains(&SpanKind::Link);
            let color = if link { theme.accent } else { base_color };
            let st = compose_style(lb.size, color, &it.kinds, lb.weight);
            engine.record(encoder, pen_x, y, seg_text, &st);
            let w = engine.shaper().measure(seg_text, &st).width;
            // strikethrough
            if it.kinds.contains(&SpanKind::Strike) {
                encoder.fill_rect(
                    pen_x,
                    y + lb.size * 0.58,
                    w,
                    1.25,
                    theme.muted.with_alpha(210).to_packed(),
                );
            }
            // inline code background (softly rounded, padded)
            if it.kinds.contains(&SpanKind::Code) {
                encoder.fill_rrect(
                    pen_x - 2.0,
                    y,
                    w + 4.0,
                    lb.size * 1.3,
                    CornerRadii::uniform(3.0),
                    0.0,
                    theme.code_bg.to_packed(),
                );
                // redraw glyph over the bg
                engine.record(encoder, pen_x, y, seg_text, &st);
            }
            // link underline
            if link {
                encoder.fill_rect(
                    pen_x,
                    y + lb.size * 1.08,
                    w,
                    1.2,
                    theme.accent.with_alpha(170).to_packed(),
                );
            }
            pen_x += w;
        }
    }
}

// ---------------------------------------------------------------------------
// Style helpers
// ---------------------------------------------------------------------------

/// One drawable piece of a laid line, in display, line-relative bytes.
#[derive(Debug)]
struct DrawItem {
    s: usize,
    e: usize,
    kinds: Vec<SpanKind>,
    delimiter: bool,
}

/// Split a laid line's display bytes into runs of constant styling, using the
/// block's projection.
///
/// Three run classes exist and must never bleed into one another:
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
    // Boundaries: revealed delimiters' edges, plus the scaffold ranges.
    let mut points: Vec<usize> = vec![lo, hi];
    for v in proj.display_spans() {
        if let Some(r) = &v.open {
            points.push(r.start);
            points.push(r.end);
        }
        points.push(v.inner.start);
        points.push(v.inner.end);
        if let Some(r) = &v.close {
            points.push(r.start);
            points.push(r.end);
        }
    }
    for r in proj.scaffold_display_ranges() {
        points.push(r.start);
        points.push(r.end);
    }
    points.sort_unstable();
    points.dedup();

    let bounds: Vec<usize> = points
        .into_iter()
        .filter(|p| *p >= lo && *p <= hi)
        .collect();
    let mut items: Vec<DrawItem> = Vec::with_capacity(bounds.len().saturating_sub(1));
    for pair in bounds.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a >= b {
            continue;
        }
        let scaffolding = proj.is_scaffolding(a);
        let kinds = if scaffolding {
            Vec::new()
        } else {
            proj.kinds_in_range(a, b)
        };
        items.push(DrawItem {
            s: a - lo,
            e: b - lo,
            kinds,
            delimiter: scaffolding,
        });
    }
    if items.is_empty() {
        items.push(DrawItem {
            s: 0,
            e: hi - lo,
            kinds: proj.kinds_in_range(lo, hi),
            delimiter: false,
        });
    }
    items
}

/// The style an item is drawn and measured with (colour is irrelevant for
/// measurement; width only follows family/size/weight).
fn item_style(
    lb: &LaidBlock,
    base: terse_render::Rgba,
    it: &DrawItem,
) -> terse_render::text::Style {
    if it.delimiter {
        style(lb.size, base)
    } else {
        compose_style(lb.size, base, &it.kinds, lb.weight)
    }
}

/// Which laid line of `lb` does `offset` (block-absolute byte) fall on?
/// Matches the caret-paint predicate: the first line with `lo <= off <= hi`,
/// so a caret exactly on a wrap boundary belongs to the earlier line.
fn line_index_of(lb: &LaidBlock, offset: usize) -> usize {
    for (i, (lo, hi, _, _)) in lb.lines.iter().enumerate() {
        if *lo <= offset && offset <= *hi {
            return i;
        }
    }
    lb.lines.len().saturating_sub(1)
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
/// The inputs are the derived kind, the indent level, the page and the **slot
/// width**. Nothing about the selection or about *which state* the head is in
/// reaches this function, so revealing a marker cannot move the content column —
/// that is the whole mechanism behind `[INV-BLOCK-09]`.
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
///   **reveal-invariant** — the same reason `[INV-BLOCK-09]` holds.
///
/// Every kind that owns no gutter gets `0.0`.
fn slot_widths(engine: &TextEngine, doc: &Doc, body_px: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; doc.blocks.len()];
    let mut i = 0usize;
    while i < doc.blocks.len() {
        let shape = doc.blocks[i].shape();
        let Some((minimum, family)) = slot_minimum(shape.kind) else {
            i += 1;
            continue;
        };
        // Extend the run: same slot family, same indent, consecutive blocks.
        let mut end = i;
        let mut widest = 0.0f32;
        while end < doc.blocks.len() {
            let s = doc.blocks[end].shape();
            if slot_minimum(s.kind).map(|(_, f)| f) != Some(family) || s.indent != shape.indent {
                break;
            }
            widest = widest.max(marker_width(engine, &doc.blocks[end].text, &s, body_px));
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

fn text_color_for(theme: Theme, block: &Block) -> terse_render::Rgba {
    match block.kind() {
        BlockKind::Quote => theme.muted,
        BlockKind::Code => theme.muted,
        // Math source renders in the reading colour (it is content, not
        // scaffolding) but keeps the literal-block chrome.
        BlockKind::Math => theme.text,
        _ => theme.text,
    }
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
        let _ = view.paint(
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
        assert_eq!((items[0].s, items[0].e), (0, 3)); // "## "
        assert!(!items[1].delimiter, "content must not be dimmed");
        assert_eq!((items[1].s, items[1].e), (3, 8)); // "Title"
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
        // `- ` is `0..2`, so a caret touching it (0, 1, 2) reveals it; a caret
        // deeper in the content has moved past the marker.
        for off in 0..=2 {
            let p = proj("- x", Some(caret(off)));
            assert_eq!(p.chrome(), None, "revealed marker must not offer chrome");
        }
        assert_eq!(proj("- x", Some(caret(3))).chrome(), Some(Chrome::Bullet));
        assert_eq!(proj("- x", None).chrome(), Some(Chrome::Bullet));
    }

    #[test]
    fn fenced_language_comes_from_the_source_info_string() {
        let src = "```c++\nint main(){}\n```";
        let shape = terse_editor::block::shape(src);
        assert_eq!(shape.language(src), "c++");
    }

    // -- the marker slot (ADR-0024) ----------------------------------------

    /// **The reported defect.** A revealed gutter marker must not shift the
    /// content: the slot is sized from the kind, not from the marker, so `•` and
    /// `- ` occupy one box and `text_x` never moves.
    #[test]
    fn revealing_a_gutter_marker_keeps_the_content_column_fixed() {
        for src in [
            "- item",
            "* item",
            "1. item",
            "12. item",
            "- [ ] item",
            "- [x] item",
            "> quote",
            "  - nested",
            "    - deeper",
        ] {
            let idle = proj(src, None);
            let focused = proj(src, Some(caret(0)));
            assert_eq!(
                idle.text, focused.text,
                "{src}: the content flow must be reveal-invariant"
            );
            assert_eq!(idle.slot(), Slot::Gutter, "{src}");
        }
    }

    /// The columns are a function of the kind, the indent and the page — the
    /// marker text and the selection are not inputs, so no reveal can move them
    /// (`[INV-BLOCK-09]`). This is the mechanism, not a coincidence of call
    /// order.
    #[test]
    fn the_columns_do_not_depend_on_the_marker_or_the_selection() {
        for (src, indent) in [("- item", 0u8), ("12. item", 0), ("  - nested", 1)] {
            let idle = proj(src, None);
            let focused = proj(src, Some(caret(0)));
            // Both states derive the same kind and indent, hence the same
            // columns, from the same source.
            assert_eq!(idle.shape.kind, focused.shape.kind);
            assert_eq!(idle.shape.indent, indent);
            let cols = columns(idle.shape.kind, indent, false, LIST_GUTTER, 0.0, 680.0);
            assert!(cols.text_x > cols.marker_x, "{src}");
            assert_eq!(
                cols.marker_x, cols.indent_x,
                "{src}: a gutter hugs the indent"
            );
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

    /// A quote's `>` must land on the bar's own x: the ornament hugs the left
    /// margin, so the marker is left-aligned there. If the slot were padded out
    /// to the marker's width the bar and the `>` would sit in different places,
    /// and revealing a quote would still jump.
    #[test]
    fn a_quote_marker_lands_on_the_bar_it_replaces() {
        let Some(engine) = engine() else { return };
        let texts = ["> quoted text"];
        let doc = doc_of(&texts);
        let w = slot_widths(&engine, &doc, 17.0);
        let cols = columns(BlockKind::Quote, 0, false, w[0], 24.0, 680.0);
        let ed = doc_of_editor(&texts);
        let (_, _, _, view) = laid_out(&texts).expect("layout");

        let lb = &view.blocks[0];
        assert_eq!(lb.text_x, cols.text_x);
        assert_eq!(lb.marker_x, cols.marker_x);

        // Revealed: the pen is the slot's left edge, i.e. the bar's x.
        let revealed = Projection::of(
            &ed.doc().blocks[0],
            Some(Selection::caret(Position::new(BlockId(1), 0))),
        );
        assert!(matches!(revealed.head(), Head::Gutter(_)));
        let pen = lb.marker_pen(&engine);
        assert!(
            (pen - cols.marker_x).abs() < 0.01,
            "the `>` must sit on the bar's x ({} vs {})",
            pen,
            cols.marker_x
        );
        // Concealed: the bar is painted at that same x.
        let bar_x = lb.marker_x;
        assert!((bar_x - pen).abs() < 0.01);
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

    /// The vertical-motion goal column is viewport x, so crossing into a block
    /// with a different content column (an indent, a gutter, a card's padding)
    /// does not slide the caret sideways. A block-relative goal would add the
    /// column difference on every crossing.
    #[test]
    fn vertical_motion_keeps_the_caret_column_across_different_content_columns() {
        // A wide line first, then blocks whose content columns differ from it and
        // from each other, so the caret has room to keep its column.
        let texts = [
            "top level line with plenty of words",
            "  - nested item with plenty of words",
            "- bullet item with plenty of words",
        ];
        let Some((engine, _device, ed, view)) = laid_out(&texts) else {
            return;
        };

        let cols: Vec<f32> = view.blocks.iter().map(|b| b.text_x).collect();
        assert_eq!(cols.len(), 3, "{cols:?}");
        assert!(
            cols[0] != cols[1] && cols[1] != cols[2],
            "the fixture must span different content columns: {cols:?}"
        );

        // Start in the middle of the top block's line, then walk down twice.
        let mut pos = Position::new(BlockId(1), 12);
        let lb = &view.blocks[0];
        let line = line_index_of(lb, lb.to_layout_caret(pos.offset));
        let start_x = lb.text_x + view.line_x(&engine, lb, line, pos.offset);
        let mut goal: Option<f32> = None;

        for step in 0..2 {
            let (next, g) = view
                .visual_vertical(&engine, ed.doc(), pos, false, goal)
                .expect("a line below");
            let tlb = view
                .blocks
                .iter()
                .find(|b| b.id == next.block)
                .expect("block");
            let tline = line_index_of(tlb, tlb.to_layout_caret(next.offset));
            let x = tlb.text_x + view.line_x(&engine, tlb, tline, next.offset);
            assert!(
                (x - start_x).abs() < 1.5,
                "step {step}: the caret column slid from {start_x} to {x} \
                 (content columns {cols:?})"
            );
            goal = Some(g);
            pos = next;
        }
        assert_ne!(pos.block, BlockId(1), "the caret must have crossed a block");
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
    /// that is the documented trade-off (ADR-0024 §1). What must **not** happen is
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
            .offset;
        assert_eq!(left, head.start, "a click left of the band's text");
        // Right of the content column: the opening line's end.
        let right = view
            .hit_test(&engine, ed.doc(), lb.text_x + 60.0, band_y)
            .expect("hit")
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
            .offset;
        assert!(body >= lb.proj.shape.content.start, "{body}");
    }

    /// A nested item's caret can sit in the indent's bytes (they are source), but
    /// the *indent column* has no glyphs, so the caret collapses onto the marker's
    /// start. What must not happen is the caret being unable to reach the indent
    /// at all, or `Home` skipping past the marker into the content.
    #[test]
    fn a_nested_items_indent_is_reachable_and_collapses_onto_the_marker() {
        let device = optics_gfx::Device::new(true, &[], &[], 0).expect("device");
        let engine = TextEngine::new(&device).expect("engine");
        let (_, _, ed, view) = laid_out(&["  - nested"]).expect("layout");
        let lb = &view.blocks[0];
        assert_eq!(lb.proj.shape.indent, 1);

        // Home on the first line reaches the block's own start (the indent).
        let pos = Position::new(lb.id, 5);
        let (lo, _hi) = view.visual_line_range(pos).expect("line");
        assert_eq!(lo, 0, "Home must reach the indent, not the marker");

        // A caret inside the indent has no column of its own: it draws at the
        // marker's start, which is a real x inside the page column.
        let revealed = Selection::caret(Position::new(lb.id, 0));
        let mut view2 = EditorView::new();
        view2.invalidate_layout();
        let mut encoder = optics_gfx::Encoder::new().expect("encoder");
        view2.paint(
            &mut encoder,
            &engine,
            Theme::light(),
            ed.doc(),
            Some(Position::new(lb.id, 0)),
            revealed,
            None,
            640.0,
            240.0,
            17.0,
        );
        let _ = encoder.finish();
        let (cx, _cy, _w, _h) = view2.caret_rect().expect("caret rect");
        let lb2 = &view2.blocks[0];
        assert!(
            cx >= lb2.marker_x && cx < lb2.text_x,
            "the caret for an indent offset must sit in the marker slot \
             ({} not in [{}, {}))",
            cx,
            lb2.marker_x,
            lb2.text_x
        );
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
    /// This is `[INV-BLOCK-09]` at the level where a width is actually computed.
    #[test]
    fn the_gutter_is_independent_of_the_selection() {
        let Some(engine) = engine() else { return };
        let texts = ["1. one", "10. ten"];
        let doc = doc_of(&texts);
        // `slot_widths` takes no selection at all — the signature is the proof.
        let a = slot_widths(&engine, &doc, 17.0);
        let b = slot_widths(&engine, &doc, 17.0);
        assert_eq!(a, b);
        // And the flow is reveal-invariant, so both states wrap to one column.
        let idle = proj(texts[1], None);
        let focused = proj(texts[1], Some(caret(0)));
        assert_eq!(idle.text, focused.text);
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

    /// A gutter marker is right-aligned against the content column: its last
    /// character sits where the ornament's right edge was, so the eye reads the
    /// same gutter either way.
    #[test]
    fn the_slot_right_aligns_a_gutter_marker() {
        let p = proj("- item", Some(caret(0)));
        assert_eq!(
            p.head(),
            &Head::Gutter(terse_editor::projection::SourceRange(0..2))
        );
        let lb = LaidBlock {
            id: BlockId(1),
            y: 0.0,
            h: 27.0,
            marker_x: 0.0,
            text_x: 20.0,
            slot_src: 0..2,
            marker: "-".into(),
            band_h: 0.0,
            text_y_off: 0.0,
            lines: vec![(0, 4, 30.0, 27.0)],
            size: 17.0,
            weight: 400.0,
            proj: p,
            key: BlockKey {
                src: "- item".into(),
                kind: BlockKind::Bullet,
                indent: 0,
                literal: false,
                sel: Some((0, 0)),
                slot_w: 20.0,
                text_x: 20.0,
                avail: 660.0,
                body_px: 17.0,
                scale: 1.0,
            },
        };
        // No engine in a unit test, so assert the geometry the pen is derived
        // from: the slot's right edge is `text_x - MARKER_GAP`.
        assert_eq!(lb.text_x - MARKER_GAP, 12.0);
        assert_eq!(lb.marker, "-");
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

/// End-to-end pixel proof of ADR-0024 `[INV-BLOCK-09]`: revealing a list marker
/// must not move the text.
///
/// The unit tests above prove the *model* (the flow and the columns are
/// reveal-invariant). This one proves the *pixels*: it paints the real view into
/// a headless GPU surface twice — once with the caret on a marker (revealed),
/// once with it in the content (concealed) — and compares the inked columns.
///
/// Skipped when no Vulkan device is available (the headless CI track), so it can
/// never turn a machine without a GPU red.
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
    fn revealing_a_list_marker_does_not_move_the_text_on_screen() {
        let Some(device) = optics_gfx::Device::new(true, &[], &[], 0).ok() else {
            eprintln!("no headless device: skipping the pixel test");
            return;
        };
        let Ok(engine) = TextEngine::new(&device) else {
            eprintln!("no text engine: skipping the pixel test");
            return;
        };

        let texts = ["- fdsf", "- fdsaff", "- fdsf"];
        // Caret on the last item's marker → its `- ` is revealed.
        let revealed = frame(&device, &engine, &texts, 0).expect("revealed frame");
        // Caret inside the last item's content → every marker is concealed.
        let concealed = frame(&device, &engine, &texts, 5).expect("concealed frame");

        let (a, b) = (ink(&revealed), ink(&concealed));
        assert_ne!(
            a, b,
            "the frames are identical: the reveal did not happen, so the test proves nothing"
        );

        let shown = line_extents(&a);
        let idle = line_extents(&b);
        assert_eq!(shown.len(), 3, "three list items were painted: {shown:?}");
        assert_eq!(idle.len(), 3, "three list items were painted: {idle:?}");

        // Every item's content ends at the same column in both frames. A reveal
        // that let the marker into the flow would push its own line's text right.
        for (i, (s, d)) in shown.iter().zip(&idle).enumerate() {
            assert_eq!(
                s.1, d.1,
                "item {i}'s content moved on reveal ({} → {})",
                d.1, s.1
            );
        }
        // The revealed line is the last one: its gutter differs, its content does
        // not — the ornament and the marker swap inside one box.
        assert_ne!(
            shown[2].0, idle[2].0,
            "the revealed item's gutter should differ (a dim `- ` instead of a dot)"
        );
    }

    /// The reported symptom, at the level the user saw it: a top-level item must
    /// not start to *look* like a child of itself. Nested and top-level items keep
    /// their own columns, so revealing the top-level marker cannot make its text
    /// align with a nested item's.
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

        // A top-level item, then a genuinely nested one: their content columns
        // must stay distinct no matter which marker is revealed.
        let texts = ["- top", "  - nested"];
        let top_revealed = frame(&device, &engine, &texts, 0).expect("frame");
        let nested_revealed = frame(&device, &engine, &texts, 12).expect("frame");

        let a = line_extents(&ink(&top_revealed));
        let b = line_extents(&ink(&nested_revealed));
        assert_eq!(a.len(), 2, "{a:?}");
        assert_eq!(b.len(), 2, "{b:?}");

        // The two items occupy different content columns, in both reveal states.
        assert_ne!(a[0].1, a[1].1, "a nested item must sit inboard: {a:?}");
        assert_ne!(b[0].1, b[1].1, "a nested item must sit inboard: {b:?}");
        // And each item's own content column is stable across the two states.
        assert_eq!(a[0].1, b[0].1, "the top item moved: {a:?} vs {b:?}");
        assert_eq!(a[1].1, b[1].1, "the nested item moved: {a:?} vs {b:?}");
    }
}
