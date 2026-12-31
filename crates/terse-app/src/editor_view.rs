//! The interactive live-editing document canvas.
//!
//! Composes [`terse_render::DocumentLayout`] (the unified Markdown layout,
//! table, math, syntax-highlighting, image, and painting engine) with Terse's
//! interactive editing state: reveal-on-focus selection bridging, IME preedit
//! composition, caret blinking, keyboard visual-line navigation, viewport
//! auto-scroll, and SQLite `blob://` image resolution.

use std::collections::HashMap;
use std::time::Instant;

use magimark::block::band_text;
use magimark::projection::Head;
use optics_gfx::Encoder;
use terse_editor::editor::{Position, Selection, SourceColumn};
use terse_editor::model::{Block, BlockId, Doc, should_draw_document_hint};
use terse_editor::text_boundary::logical_lines;
use terse_render::image::{ImageResolver, ImageState};
#[cfg(test)]
use terse_render::markdown::LaidBlock;
use terse_render::markdown::{
    BlockInput, BlockOverlay, BlockSelection, CaretAnchor, DocumentLayout,
};
use terse_render::style::{DEFAULT_PAGE_INSET_Y, DocumentStyle, FontFamily, column};
use terse_render::text::{TextEngine, style};
use terse_render::{DocumentTheme, VisibleImage};
use terse_store::settings::BodyFont;
use terse_store::{BlobHash, Settings};

use crate::image_cache::{ImageCache, ImageRender};

/// Caret blink period.
const CARET_BLINK_MS: u128 = 530;

/// Goal column carried across consecutive `Up` / `Down` keystrokes.
///
/// Uses viewport-space horizontal pixels once layout is available (matching
/// painted visual lines directly), and falls back to grapheme source columns
/// before first layout or in headless tests without a text engine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VerticalGoal {
    Pixel(f32),
    Source(SourceColumn),
}

/// Ephemeral replacement of the selected range during IME composition.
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

/// Convert Terse's persisted workspace settings into pure renderer styling.
pub fn document_style_from_settings(settings: &Settings) -> DocumentStyle {
    DocumentStyle {
        font_size: settings.font_size,
        body_font: match settings.body_font {
            BodyFont::Sans => FontFamily::Sans,
            BodyFont::Serif => FontFamily::Serif,
            BodyFont::Mono => FontFamily::Mono,
        },
        line_height: settings.line_height,
        wide_page: settings.wide_page,
        compact_headings: settings.compact_headings,
        accent_quotes: settings.accent_quotes,
        code_background: settings.code_background,
        page_inset_y: DEFAULT_PAGE_INSET_Y,
        page_inset_x: None,
    }
}

/// Adapter bridging Terse's content-addressed `blob://` image metadata and
/// asynchronous GPU texture cache onto [`terse_render::ImageResolver`].
struct BlobImageResolver<'a> {
    dims: &'a HashMap<BlobHash, (u32, u32)>,
    cache: Option<&'a mut ImageCache>,
}

impl ImageResolver for BlobImageResolver<'_> {
    fn handles_uri(&self, uri: &str) -> bool {
        BlobHash::from_uri(uri).is_some()
    }

    fn dimensions(&self, uri: &str) -> Option<(u32, u32)> {
        let hash = BlobHash::from_uri(uri)?;
        self.dims.get(&hash).copied()
    }

    fn render_state(&mut self, uri: &str) -> ImageState<'_> {
        let Some(hash) = BlobHash::from_uri(uri) else {
            return ImageState::Loading;
        };
        match self.cache.as_deref_mut().map(|c| c.render_state(&hash)) {
            Some(ImageRender::Ready(img)) => ImageState::Ready(img),
            Some(ImageRender::Failed(why)) => ImageState::Failed(why),
            Some(ImageRender::Loading) | None => ImageState::Loading,
        }
    }
}

/// The retained interactive editor view: scroll offset, caret blink phase,
/// IME preedit, and incremental [`DocumentLayout`].
pub struct EditorView {
    settings: Settings,
    layout: DocumentLayout,
    scroll_y: f32,
    cache_key: CacheKey,
    blink_epoch: Instant,
    upstream: bool,
    preedit: Option<(String, u32)>,
    viewport_w: f32,
    viewport_h: f32,
    caret_anchor: Option<CaretAnchor>,
    image_dims: HashMap<BlobHash, (u32, u32)>,
    last_image_window_y: Option<f32>,
    #[cfg(test)]
    visible_images: Vec<VisibleImage>,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct CacheKey {
    revision: u64,
    page_width: f32,
    page_x: f32,
    body_px: f32,
    scale: f32,
    document: i64,
    selection: Option<Selection>,
    composition: Option<String>,
    upstream: bool,
}

impl Default for EditorView {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorView {
    pub fn new() -> Self {
        let settings = Settings::default();
        let mut layout = DocumentLayout::new();
        layout.configure(document_style_from_settings(&settings));
        Self {
            settings,
            layout,
            scroll_y: 0.0,
            cache_key: CacheKey::default(),
            blink_epoch: Instant::now(),
            upstream: false,
            preedit: None,
            viewport_w: 0.0,
            viewport_h: 0.0,
            caret_anchor: None,
            image_dims: HashMap::new(),
            last_image_window_y: None,
            #[cfg(test)]
            visible_images: Vec::new(),
        }
    }

    /// Update the known pixel dimensions of a managed image blob. Invalidates
    /// layout only when the dimensions actually change.
    pub fn set_image_dims(&mut self, hash: BlobHash, dims: (u32, u32)) -> bool {
        if self.image_dims.get(&hash) != Some(&dims) {
            self.image_dims.insert(hash, dims);
            self.invalidate_layout();
            return true;
        }
        false
    }

    #[cfg(test)]
    pub fn visible_images(&self) -> &[VisibleImage] {
        &self.visible_images
    }

    /// Update view settings, clearing retained block geometry **only** when a
    /// layout-affecting preference changed (theme toggles and paint-only flags
    /// reuse the entire laid-out document with zero re-wrapping).
    pub fn configure(&mut self, settings: Settings) {
        if self.settings != settings {
            self.settings = settings;
            if self
                .layout
                .configure(document_style_from_settings(&settings))
            {
                self.invalidate_layout();
            }
        }
    }

    /// Viewport-local IME rectangle. Hosts anchor candidates at the
    /// insertion x and require a positive width in whole logical pixels.
    pub fn caret_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.caret_anchor.map(|a| (a.x, a.y, 1.0, a.h))
    }

    pub fn scroll_by(&mut self, delta: f32) {
        let max_scroll = (self.layout.content_height() - self.viewport_h).max(0.0);
        self.scroll_y = (self.scroll_y - delta).clamp(0.0, max_scroll.max(self.scroll_y));
        if self.viewport_h > 0.0 {
            self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
        } else {
            self.scroll_y = self.scroll_y.max(0.0);
        }
    }

    /// Scroll by `delta` (positive scrolls down) clamped to valid document bounds.
    pub fn scroll_by_clamped(&mut self, delta_down: f32) {
        let max_scroll = (self.layout.content_height() - self.viewport_h).max(0.0);
        self.scroll_y = (self.scroll_y + delta_down).clamp(0.0, max_scroll);
    }

    pub fn set_preedit(&mut self, preedit: Option<(String, u32)>) {
        self.preedit = preedit;
    }

    pub fn preedit(&self) -> Option<&(String, u32)> {
        self.preedit.as_ref()
    }

    pub fn caret_visible(&self) -> bool {
        if self.preedit.is_some() {
            return true;
        }
        self.blink_epoch.elapsed().as_millis() / CARET_BLINK_MS % 2 == 0
    }

    pub fn next_blink_ms(&self) -> Option<u32> {
        if self.preedit.is_some() {
            return None;
        }
        let rem = CARET_BLINK_MS - (self.blink_epoch.elapsed().as_millis() % CARET_BLINK_MS);
        Some((rem as u32).max(1))
    }

    pub fn scroll_offset(&self) -> f32 {
        self.scroll_y
    }

    pub fn reset_blink(&mut self) {
        self.blink_epoch = Instant::now();
    }

    pub fn invalidate_layout(&mut self) {
        self.upstream = false;
        self.cache_key = CacheKey::default();
        self.reset_blink();
    }

    pub fn set_upstream(&mut self, upstream: bool) {
        self.upstream = upstream;
    }

    pub fn upstream(&self) -> bool {
        self.upstream
    }

    /// A reflow or resize can expose new images without scrolling. A completed
    /// decode also frees a worker slot, even if the geometry did not change.
    pub fn invalidate_image_window(&mut self) {
        self.last_image_window_y = None;
    }

    pub fn image_window(&self) -> Vec<BlobHash> {
        self.visible_image_hashes(self.viewport_h.max(600.) * 1.5)
    }

    pub fn take_changed_image_window(&mut self) -> Option<Vec<BlobHash>> {
        if self
            .last_image_window_y
            .is_some_and(|y| (y - self.scroll_y).abs() <= 16.)
        {
            return None;
        }
        self.last_image_window_y = Some(self.scroll_y);
        Some(self.image_window())
    }

    /// Distinct `blob://` image hashes whose preview boxes intersect the
    /// viewport expanded vertically by `prefetch_margin` logical pixels.
    fn visible_image_hashes(&self, prefetch_margin: f32) -> Vec<BlobHash> {
        if self.layout.blocks().is_empty() {
            return Vec::new();
        }
        let vh = if self.viewport_h > 0.0 {
            self.viewport_h
        } else {
            800.0
        };
        self.layout
            .visible_image_uris(self.scroll_y, vh, prefetch_margin)
            .iter()
            .filter_map(|uri| BlobHash::from_uri(uri))
            .collect()
    }

    /// Scrollbar thumb rectangle `(x, y, w, h)` in viewport-local coordinates,
    /// or `None` when the content fits inside the viewport.
    #[cfg(test)]
    pub fn scrollbar_thumb_rect(
        &self,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        self.layout
            .scrollbar_thumb_rect(self.scroll_y, viewport_w, viewport_h)
    }

    /// Hit-test whether `(x, y)` (viewport-local) lies on the interactive
    /// scrollbar strip.
    pub fn hit_scrollbar(&self, x: f32, y: f32, viewport_w: f32, viewport_h: f32) -> bool {
        self.layout
            .hit_scrollbar(x, y, self.scroll_y, viewport_w, viewport_h)
    }

    /// Jump/drag the scroll offset so the scrollbar thumb centers around
    /// viewport-local `y`.
    pub fn scroll_to_track_y(&mut self, y: f32, viewport_h: f32) {
        if let Some(next) = self.layout.scroll_for_track_y(y, viewport_h) {
            self.scroll_y = next;
        }
    }

    /// Return the native copy action's viewport-local bounds for the hovered
    /// card. Do not cover an editable, long opening fence or a clipped header.
    pub fn code_action(
        &self,
        engine: &TextEngine,
        x: f32,
        y: f32,
    ) -> Option<(BlockId, portico_ui::Rect)> {
        let action = self
            .layout
            .code_action(engine, x, y, self.scroll_y, self.viewport_h)?;
        Some((
            BlockId(action.block_id),
            portico_ui::Rect {
                x: action.x,
                y: action.y,
                w: action.w,
                h: action.h,
            },
        ))
    }

    /// If viewport-local `(x, y)` hits a concealed task checkbox ornament,
    /// return that block's id so clicking toggles `- [ ] ` ↔ `- [x] ` directly.
    pub fn hit_checkbox(&self, x: f32, y: f32) -> Option<BlockId> {
        self.layout
            .hit_checkbox(x, y, self.scroll_y)
            .map(|(_, id)| BlockId(id))
    }

    /// If viewport-local `(x, y)` lies over a Markdown link (`SpanKind::Link`)
    /// — either in normal flow or inside an unfocused rendered table cell —
    /// return its destination URL.
    pub fn hit_link(&self, engine: &TextEngine, doc: &Doc, x: f32, y: f32) -> Option<String> {
        let (id, url) = self.layout.hit_link(engine, x, y, self.scroll_y)?;
        doc.get(BlockId(id))?;
        Some(url)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint_with_images(
        &mut self,
        encoder: &mut Encoder,
        engine: &TextEngine,
        theme: DocumentTheme,
        doc: &Doc,
        caret: Option<Position>,
        selection: Selection,
        preedit: Option<(&str, u32)>,
        viewport_w: f32,
        viewport_h: f32,
        images: Option<&mut ImageCache>,
    ) {
        let composition = preedit.and_then(|p| Composition::new(doc, selection, p));
        let focus = composition.as_ref().map_or(selection.focus, |c| c.cursor);

        let body_px = self.settings.font_size;
        let (page_x, page_w) = column(viewport_w, self.layout.style());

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
        self.viewport_w = viewport_w;
        if self.viewport_h != viewport_h {
            self.invalidate_image_window();
        }
        self.viewport_h = viewport_h;

        let fragments = selection.fragments(doc);
        let local = |i: usize, block: &Block| match &composition {
            Some(c) => (block.id == c.block.id).then_some(c.range),
            None => fragments(i, block).map(|f| f.selection),
        };

        if key != self.cache_key {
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
                            .layout
                            .blocks()
                            .iter()
                            .find(|b| b.id() == focus.block.0)
                            .is_some_and(|b| {
                                b.table().is_none()
                                    && b.math_preview().is_none()
                                    && b.projection().matches_focus(
                                        b.source(),
                                        selection.local_range(focus.block),
                                    )
                            })
                });
            if !stable {
                self.invalidate_image_window();
                let mut blocks: Vec<&Block> = doc.blocks.iter().collect();
                if let Some(c) = &composition {
                    blocks.splice(c.replaced.clone(), [&c.block]);
                }
                let inputs: Vec<BlockInput<'_>> = blocks
                    .iter()
                    .enumerate()
                    .map(|(i, b)| BlockInput {
                        id: b.id.0,
                        source: b.text.as_str(),
                        focus: local(i, b).and_then(|s| s.local_range(b.id)),
                    })
                    .collect();
                let resolver = BlobImageResolver {
                    dims: &self.image_dims,
                    cache: None,
                };
                self.layout.layout(engine, &inputs, viewport_w, &resolver);
            }
            self.cache_key = key;
        }

        let mut resolver = BlobImageResolver {
            dims: &self.image_dims,
            cache: images,
        };

        let content_h = self.layout.content_height();
        let max_scroll = (content_h - viewport_h).max(0.0);
        let anchor = self
            .layout
            .blocks()
            .iter()
            .find(|b| b.id() == focus.block.0)
            .and_then(|lb| lb.caret_anchor_for(engine, focus.offset, self.upstream));
        if let Some(CaretAnchor { y, h, .. }) = anchor.filter(|_| follow) {
            let pad = body_px.min(((viewport_h - h) * 0.5).max(0.0));
            self.scroll_y = self.scroll_y.min(y - pad).max(y + h + pad - viewport_h);
        }
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
        let scroll_y = self.scroll_y;
        self.caret_anchor = anchor.map(|a| CaretAnchor {
            y: a.y - scroll_y,
            ..a
        });

        encoder.save();
        encoder.clip_rect((0.0, 0.0, viewport_w, viewport_h));
        #[cfg(test)]
        self.visible_images.clear();

        let caret_anchor = self.caret_anchor;
        let show_caret = caret.is_some();
        let composing = composition.is_some();

        #[cfg(test)]
        let vis_out = Some(&mut self.visible_images);
        #[cfg(not(test))]
        let vis_out: Option<&mut Vec<VisibleImage>> = None;

        self.layout.paint_blocks(
            encoder,
            engine,
            theme,
            scroll_y,
            viewport_h,
            &mut resolver,
            |i, lb| {
                let block_id = BlockId(lb.id());
                let block_sel = match &composition {
                    Some(c) if c.block.id == block_id => {
                        c.range.local_range(block_id).map(|range| BlockSelection {
                            range,
                            includes_boundary: false,
                            composing: true,
                        })
                    }
                    Some(_) => None,
                    None => fragments(i, &doc.blocks[i]).and_then(|f| {
                        f.selection
                            .local_range(block_id)
                            .map(|range| BlockSelection {
                                range,
                                includes_boundary: f.includes_boundary,
                                composing: false,
                            })
                    }),
                };
                let cursor = caret_anchor.filter(|_| show_caret && focus.block == block_id);
                BlockOverlay {
                    selection: block_sel,
                    caret: cursor,
                }
            },
            vis_out,
        );

        if !composing && should_draw_document_hint(doc) {
            let hint = "Start writing…";
            let (hx, hy) = self
                .layout
                .blocks()
                .first()
                .map(|lb| (lb.text_x(), lb.y() + lb.band_height() - scroll_y))
                .unwrap_or((page_x, self.layout.style().page_inset_y));
            engine.record(
                encoder,
                hx + 3.,
                hy + body_px * 0.16,
                hint,
                &style(body_px, theme.muted),
            );
        }

        self.layout
            .paint_scrollbar(encoder, theme, scroll_y, viewport_w, viewport_h);
        encoder.restore();
    }

    // ------------------------------------------------------------------
    // Hit-testing and visual-line navigation (mouse + arrow keys)
    // ------------------------------------------------------------------

    /// Map a viewport-space point to a document position (mouse input).
    pub fn hit_test(
        &self,
        engine: &TextEngine,
        doc: &Doc,
        x: f32,
        y: f32,
    ) -> Option<(Position, bool)> {
        let hit = self.layout.hit_point(engine, x, y, self.scroll_y)?;
        let id = BlockId(hit.block_id);
        doc.get(id)?;
        Some((Position::new(id, hit.offset), hit.upstream))
    }

    /// Start and end source byte offsets of the visual line containing `pos`
    /// (`Home` / `End`). Directly reads the painted `VisualLine`s when laid
    /// out, falling back to explicit `\n` breaks before first paint.
    pub fn visual_line_range(&self, doc: &Doc, pos: Position) -> Option<(usize, usize)> {
        let index = doc.index_of(pos.block)?;
        let block = &doc.blocks[index];
        if let Some(lb) = self
            .layout
            .blocks()
            .get(index)
            .filter(|lb| lb.id() == block.id.0 && lb.source() == block.text)
        {
            if lb.table().is_none() && lb.math_preview().is_none() && !lb.lines().is_empty() {
                if lb.is_in_band(pos.offset) {
                    let end = band_text(&lb.source()[lb.projection().shape.head()]).len();
                    return Some((0, end));
                }
                let line_idx = lb.caret_line(lb.to_layout_caret(pos.offset), self.upstream);
                let row = &lb.lines()[line_idx];
                let lo = if line_idx == 0
                    && lb.band_height() == 0.0
                    && (lb.projection().head().revealed()
                        || (row.lo == 0 && lb.projection().head() == &Head::Absent))
                {
                    0
                } else {
                    lb.to_doc(row.lo)
                };
                let hi = if row.hi == lb.projection().text.len() {
                    lb.source().len()
                } else {
                    lb.to_doc(row.hi)
                };
                return Some((lo, hi));
            }
        }
        // Fallback before first layout: explicit newline rows.
        let row = logical_lines(&block.text).find(|row| row.end >= pos.offset)?;
        Some((row.start, row.end))
    }

    /// Move vertically by one visual row (`Up` / `Down`), preserving `goal`
    /// across short rows.
    pub fn visual_vertical(
        &self,
        engine: Option<&TextEngine>,
        doc: &Doc,
        pos: Position,
        up: bool,
        goal: Option<VerticalGoal>,
    ) -> Option<(Position, VerticalGoal, bool)> {
        let index = doc.index_of(pos.block)?;
        let block = &doc.blocks[index];

        let laid = engine.and_then(|eng| {
            let lb = self
                .layout
                .blocks()
                .get(index)
                .filter(|lb| lb.id() == block.id.0 && lb.source() == block.text)?;
            Some((eng, lb))
        });

        if let Some((eng, lb)) = laid {
            if lb.table().is_none() && lb.math_preview().is_none() && !lb.lines().is_empty() {
                let goal_x = match goal {
                    Some(VerticalGoal::Pixel(x)) => x,
                    _ => lb
                        .caret_anchor_for(eng, pos.offset, self.upstream)
                        .map_or(lb.text_x(), |anchor| anchor.x),
                };
                let has_band = lb.band_height() > 0.0;
                let has_body = !lb.projection().shape.literal
                    || lb.projection().shape.has_body_newline(lb.source());
                let in_band = lb.is_in_band(pos.offset);

                // 1. Intra-block vertical motion.
                if in_band {
                    if !up && has_body && !lb.lines().is_empty() {
                        let byte = lb.line_byte(eng, 0, goal_x - lb.text_x());
                        let upstream = lb.to_layout_caret(byte) == lb.lines()[0].hi;
                        return Some((
                            Position::new(BlockId(lb.id()), byte),
                            VerticalGoal::Pixel(goal_x),
                            upstream,
                        ));
                    }
                } else {
                    let line_idx = lb.caret_line(lb.to_layout_caret(pos.offset), self.upstream);
                    if up {
                        if line_idx > 0 {
                            let target_line = line_idx - 1;
                            let byte = lb.line_byte(eng, target_line, goal_x - lb.text_x());
                            let upstream = lb.to_layout_caret(byte) == lb.lines()[target_line].hi;
                            return Some((
                                Position::new(BlockId(lb.id()), byte),
                                VerticalGoal::Pixel(goal_x),
                                upstream,
                            ));
                        } else if has_band {
                            let byte = lb.band_byte_for_goal(eng, goal_x);
                            return Some((
                                Position::new(BlockId(lb.id()), byte),
                                VerticalGoal::Pixel(goal_x),
                                false,
                            ));
                        }
                    } else if line_idx + 1 < lb.lines().len() {
                        let target_line = line_idx + 1;
                        let byte = lb.line_byte(eng, target_line, goal_x - lb.text_x());
                        let upstream = lb.to_layout_caret(byte) == lb.lines()[target_line].hi;
                        return Some((
                            Position::new(BlockId(lb.id()), byte),
                            VerticalGoal::Pixel(goal_x),
                            upstream,
                        ));
                    }
                }

                // 2. Cross-block vertical motion.
                let next_idx = if up { index.checked_sub(1)? } else { index + 1 };
                let target_block = doc.blocks.get(next_idx)?;
                if let Some(target_lb) = self
                    .layout
                    .blocks()
                    .get(next_idx)
                    .filter(|b| b.id() == target_block.id.0 && b.source() == target_block.text)
                {
                    let (offset, upstream) = target_lb.enter_at_x(eng, up, goal_x);
                    return Some((
                        Position::new(BlockId(target_lb.id()), offset),
                        VerticalGoal::Pixel(goal_x),
                        upstream,
                    ));
                }
            }
        }

        // Fallback before first layout or when no text engine is available.
        let rows: Vec<_> = logical_lines(&block.text).collect();
        let i = rows
            .partition_point(|row| row.end < pos.offset)
            .min(rows.len() - 1);
        let current = &rows[i];
        let column = match goal {
            Some(VerticalGoal::Source(col)) => col,
            _ => SourceColumn::at(
                &block.text[current.clone()],
                pos.offset.saturating_sub(current.start),
            ),
        };
        let (target, row) = if up && i > 0 {
            (block, rows[i - 1].clone())
        } else if !up && i + 1 < rows.len() {
            (block, rows[i + 1].clone())
        } else {
            let next = if up { index.checked_sub(1)? } else { index + 1 };
            let target = doc.blocks.get(next)?;
            let mut other = logical_lines(&target.text);
            let row = if up { other.last()? } else { other.next()? };
            (target, row)
        };
        let byte = row.start + column.offset(&target.text[row.clone()]);
        Some((
            Position::new(target.id, byte),
            VerticalGoal::Source(column),
            byte == row.end,
        ))
    }

    #[cfg(test)]
    fn caret_anchor_for(
        &self,
        engine: &TextEngine,
        lb: &LaidBlock,
        caret: Position,
    ) -> Option<CaretAnchor> {
        lb.caret_anchor_for(engine, caret.offset, self.upstream)
    }
}

#[cfg(test)]
fn test_device() -> Option<optics_gfx::Device> {
    match optics_gfx::Device::new(true, &[], &[], 0) {
        Ok(device) => Some(device),
        Err(e) if std::env::var("TERSE_REQUIRE_GRAPHICS_TESTS").as_deref() == Ok("1") => {
            panic!("TERSE_REQUIRE_GRAPHICS_TESTS=1 requires an offscreen device: {e:?}");
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod pixel_tests;
