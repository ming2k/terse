//! Source-authoritative Markdown projection.
//!
//! Inline delimiters appear when the selection touches their span. A block
//! prefix affects its entire source line, including all soft wraps, so editing
//! anywhere on that line reveals the exact prefix and any typed indentation.
//! In preview the prefix gives way to the block's ornament. Fenced containers
//! keep their opening line in a separate band above the body.
//!
//! All ranges are derived from the source. Revealing syntax never edits it.

use std::ops::Range;

use crate::block::BlockShape;
use crate::editor::Selection;
use crate::model::{Block, BlockId, BlockKind, Doc};
use crate::span::{Span, SpanKind, scan};

/// The onboarding hint belongs only to the pristine paragraph of a new doc.
pub fn should_draw_document_hint(doc: &Doc) -> bool {
    matches!(doc.blocks.as_slice(), [block] if block.text.is_empty())
}

/// One concealed run: source bytes that occupy no display width. Every source
/// byte in `[doc, doc + len)` projects to the single display offset `disp`.
///
/// Concealment applies to inline delimiters and to a block head alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elision {
    pub doc: usize,
    pub len: usize,
    /// Display offset the run collapses onto (the interior edge for an opener,
    /// the content edge for a closer).
    pub disp: usize,
}

/// The decorative stand-in for a concealed marker (`concealed ⇒ chrome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chrome {
    /// Bullet item: a dot in the gutter.
    Bullet,
    /// Ordered item: the item's number in the gutter. The digits are the
    /// **source's own** (`BlockShape::ordered_numeral`), never a run counter — the
    /// gutter may not say something the text does not (`[INV-BLOCK-10]`).
    Number,
    /// Task item: an empty box.
    Unchecked,
    /// Task item: a ticked box.
    Checked,
    /// Block quote: a vertical rule in the gutter, hugging the margin.
    QuoteBar,
    /// Fenced container: a header band carrying the language badge.
    Fence,
    /// Divider: a hairline across the page column.
    Rule,
}

/// Placement of a block's preview ornament. Active line prefixes use Flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// Preview-only space for a bullet, number, checkbox or quote bar.
    Gutter,
    /// A band inside a container's card (its header). The ornament (language
    /// badge) and the literal opening line occupy one band, so the card's
    /// content geometry is invariant.
    Band,
    /// A line prefix in the content flow: revealing it shifts the line by its
    /// own width, exactly as an inline delimiter does.
    Flow,
}

impl Slot {
    /// The slot policy of `kind`.
    pub fn of(kind: BlockKind) -> Slot {
        match kind {
            BlockKind::Bullet | BlockKind::Ordered | BlockKind::Task { .. } | BlockKind::Quote => {
                Slot::Gutter
            }
            BlockKind::Code | BlockKind::Math => Slot::Band,
            BlockKind::Heading { .. } | BlockKind::Divider | BlockKind::Paragraph => Slot::Flow,
        }
    }
}

/// The state of a block's **head** — its leading whitespace plus marker, one
/// atom anchored at the block start, placed per [`Slot`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Head {
    /// No marker at all (a plain paragraph): leading whitespace is ordinary
    /// text and stays in the flow.
    #[default]
    Absent,
    /// Concealed: the head occupies no display space. `chrome` is the ornament
    /// the view paints in its slot; a heading has none, because its size scale
    /// already carries the structure.
    Concealed(Option<Chrome>),
    /// Revealed in the container's header band: the opening line's **source**
    /// bytes (fence, info string, newline) — never the indent, which is the
    /// indent column. Not in the flow.
    Band(SourceRange),
    /// Revealed **inside the flow**, at this **display** range. Deliberately a
    /// bare `Range<usize>`: it indexes `Projection::text`, which is what the
    /// painter and the hit-tester already work in, so no wrapper buys anything
    /// here. The asymmetry with the slotted variants is the point — the type
    /// says which space you are in.
    Flow(Range<usize>),
}

/// A source byte range, so a display offset can never be passed where a source
/// offset is required (`[INV-BLOCK-11]`).
///
/// `Head` carries ranges in *two* coordinate spaces — a slotted head is drawn
/// from source bytes, a flow head from display bytes — and a bare `Range<usize>`
/// would let the two be swapped silently. Naming the space makes the mistake a
/// compile error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRange(pub Range<usize>);

impl SourceRange {
    pub fn as_range(&self) -> &Range<usize> {
        &self.0
    }

    pub fn into_range(self) -> Range<usize> {
        self.0
    }
}

impl Head {
    /// True when the marker's bytes are visible on screen.
    pub fn revealed(&self) -> bool {
        !matches!(self, Head::Absent | Head::Concealed(_))
    }

    /// The chrome this head offers — only while concealed (`concealed ⇒ chrome`).
    pub fn chrome(&self) -> Option<Chrome> {
        match self {
            Head::Concealed(c) => *c,
            _ => None,
        }
    }

    /// The **source** range of a head that is painted outside the flow.
    pub fn outside_flow(&self) -> Option<&SourceRange> {
        match self {
            Head::Band(r) => Some(r),
            _ => None,
        }
    }

    /// The display range of a head that is painted inside the flow.
    pub fn in_flow(&self) -> Option<Range<usize>> {
        match self {
            Head::Flow(r) => Some(r.clone()),
            _ => None,
        }
    }
}

/// The display projection of one block's source.
#[derive(Debug, Clone, Default)]
pub struct Projection {
    /// The content flow: what is laid out and painted. Concealed runs removed;
    /// a slotted head is never here, revealed or not.
    pub text: String,
    /// Every inline span of the block's content, in source coordinates.
    pub spans: Vec<Span>,
    /// The spans the selection currently touches (hence revealed).
    pub touched: Vec<(usize, usize)>,
    /// The block's derived structure: the source of truth for scaffold ranges,
    /// slot policy and for mapping content positions back to source.
    pub shape: BlockShape,
    /// What happened to the head (indent + marker).
    head: Head,
    /// Concealed runs, sorted by display (equivalently source) offset.
    elisions: Vec<Elision>,
}

impl Projection {
    /// Build from a block reference — the normal path, so the projection and
    /// the model cannot disagree about the structure.
    ///
    /// `sel` carries **source** positions; positions in other blocks are
    /// ignored.
    pub fn of(block: &Block, sel: Option<Selection>) -> Self {
        Projection::of_source(&block.text, sel, block.id)
    }

    /// Build from source text plus the id the selection refers to. The kind is
    /// *derived* from the text (`[INV-BLOCK-02]`); callers never pass
    /// it, so a stale kind cannot contradict the bytes.
    pub fn of_source(text: &str, sel: Option<Selection>, block: BlockId) -> Self {
        let shape = crate::block::shape(text);
        // Inline atoms live in the content, then shift to source coordinates
        // (block-then-inline ordering, `[INV-BLOCK-04]`).
        let spans: Vec<Span> = if shape.literal {
            Vec::new()
        } else {
            scan(&text[shape.content.clone()])
                .into_iter()
                .map(|s| s.shifted(shape.content.start))
                .collect()
        };
        let touched = touched_spans(&spans, sel, block);

        let mut out = String::with_capacity(text.len());
        let mut elisions: Vec<Elision> = Vec::new();
        let head = project_head(text, &shape, sel, block, &mut out, &mut elisions);

        // Emit the content in order, concealing hidden inline delimiters.
        let mut prev = shape.flow_start();
        for sp in &spans {
            copy(text, prev, sp.open().start, &mut out);
            let concealed = touched.binary_search(&(sp.start, sp.end)).is_err();
            if concealed {
                // Opener conceals onto the interior start…
                elisions.push(Elision {
                    doc: sp.open().start,
                    len: sp.open().len(),
                    disp: out.len(),
                });
                out.push_str(&text[sp.inner.clone()]);
                // …closer conceals onto the interior end.
                elisions.push(Elision {
                    doc: sp.close().start,
                    len: sp.close().len(),
                    disp: out.len(),
                });
                prev = sp.close().end;
            } else {
                // Revealed: copied by the tail below, delimiters included.
                prev = sp.open().start;
            }
        }
        copy(text, prev, shape.content.end, &mut out);
        // A closing fence is literal container syntax: it terminates the block,
        // and its bytes must stay reachable by the caret, so it is always in the
        // flow — dimmed, as the last line. Hiding it on focus would move every
        // line below the block.
        if let Some(close) = &shape.close {
            copy(text, close.start, close.end, &mut out);
        }

        elisions.sort_by_key(|e| e.disp);
        Projection {
            text: out,
            spans,
            touched,
            shape,
            head,
            elisions,
        }
    }

    /// Moving inside an unchanged set of atoms needs no scan or line break.
    /// The caller has already checked that the source bytes are identical.
    pub fn matches_selection(&self, text: &str, block: BlockId, sel: Option<Selection>) -> bool {
        self.head.revealed() == head_touched(text, sel, block, &self.shape)
            && self
                .spans
                .iter()
                .filter(|sp| {
                    sel.is_some_and(|s| range_touched_in_block(s, block, sp.start, sp.end))
                })
                .map(|sp| (sp.start, sp.end))
                .eq(self.touched.iter().copied())
    }

    /// What the head (indent + marker) projects to.
    pub fn head(&self) -> &Head {
        &self.head
    }

    /// The head's chrome, when its marker is concealed (`concealed ⇒ chrome`).
    pub fn chrome(&self) -> Option<Chrome> {
        self.head.chrome()
    }

    /// Actual placement for this projection.
    pub fn slot(&self) -> Slot {
        if matches!(self.head, Head::Flow(_)) {
            Slot::Flow
        } else {
            Slot::of(self.shape.kind)
        }
    }

    /// Concealed runs, in display order — the map's own record.
    pub fn elisions(&self) -> &[Elision] {
        &self.elisions
    }

    /// Map a source offset to its display offset.
    ///
    /// Source positions inside a concealed run snap to the run's anchor
    /// (concealed bytes hold no caret of their own unless revealed). Offsets
    /// outside the flow clamp to its edges: a hanging marker sits at the flow's
    /// start, not inside it.
    pub fn to_display(&self, doc: usize) -> usize {
        let n = self.elisions.partition_point(|e| e.doc <= doc);
        match self.elisions[..n].last() {
            Some(e) => e.disp + doc.saturating_sub(e.doc + e.len),
            None => doc,
        }
        .min(self.text.len())
    }

    /// Choose the rightmost source boundary when multiple runs collapse.
    pub fn to_doc(&self, disp: usize) -> usize {
        let n = self.elisions.partition_point(|e| e.disp <= disp);
        match self.elisions[..n].last() {
            Some(e) => e.doc + e.len + (disp - e.disp),
            None => disp,
        }
    }

    /// Every span's display-space ranges. `inner` always exists (a concealed
    /// atom still styles its content); `open`/`close` appear only when the span
    /// is **revealed**, because a concealed run occupies no display bytes.
    pub fn display_spans(&self) -> Vec<DisplaySpan> {
        let mut out = Vec::new();
        for sp in &self.spans {
            let revealed = self.touched.binary_search(&(sp.start, sp.end)).is_ok();
            let open_start = self.to_display(sp.open().start);
            let open_len = if revealed { sp.open().len() } else { 0 };
            let inner_start = open_start + open_len;
            let inner_end = inner_start + (sp.inner.end - sp.inner.start);
            let close_start = inner_end;
            let close_len = if revealed { sp.close().len() } else { 0 };
            out.push(DisplaySpan {
                kind: sp.kind,
                open: (open_len > 0).then(|| open_start..open_start + open_len),
                inner: inner_start..inner_end,
                close: (close_len > 0).then(|| close_start..close_start + close_len),
            });
        }
        out
    }

    /// The span kinds styling display offset `disp` (interior coverage).
    pub fn kinds_at_display(&self, disp: usize) -> Vec<SpanKind> {
        self.kinds_in_range(disp, disp + 1)
    }

    /// The span kinds styling the display range `[from, to)` — a run-level
    /// query so the draw path can style a whole segment in one call. Because
    /// run boundaries are derived from span edges, every kind covering `from`
    /// covers the whole run.
    pub fn kinds_in_range(&self, from: usize, to: usize) -> Vec<SpanKind> {
        if from >= to {
            return Vec::new();
        }
        self.display_spans()
            .iter()
            .filter(|v| v.inner.start <= from && from < v.inner.end)
            .map(|v| v.kind)
            .collect()
    }

    /// Whether display offset `disp` is **scaffolding**: a revealed delimiter, a
    /// flow-slot marker, or a closing fence. Such runs paint dimmed and are
    /// never treated as content (`revealed ⇒ scaffolding`).
    pub fn is_scaffolding(&self, disp: usize) -> bool {
        self.scaffold_display_ranges()
            .iter()
            .any(|r| r.contains(&disp))
    }

    /// Every display range that paints as scaffolding, in one list: a flow-slot
    /// head, the closing fence, and the delimiters of revealed inline atoms. A
    /// slotted (gutter/band) marker is absent by construction — it is not in the
    /// flow, so it can never be measured as content.
    pub fn scaffold_display_ranges(&self) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = Vec::new();
        if let Some(r) = self.head.in_flow() {
            out.push(r);
        }
        if let Some(close) = &self.shape.close {
            let a = self.to_display(close.start);
            let b = (a + close.len()).min(self.text.len());
            if a < b {
                out.push(a..b);
            }
        }
        for v in self.display_spans() {
            if let Some(r) = v.open {
                out.push(r);
            }
            if let Some(r) = v.close {
                out.push(r);
            }
        }
        out
    }

    /// The source span whose styled interior covers source offset `doc`.
    pub fn span_at(&self, doc: usize) -> Option<&Span> {
        self.spans
            .iter()
            .find(|s| s.inner.start <= doc && doc < s.inner.end)
    }
}

/// One span's display-space ranges. `open`/`close` are present only while the
/// span is revealed (a concealed run is zero-width).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySpan {
    pub kind: SpanKind,
    pub open: Option<Range<usize>>,
    pub inner: Range<usize>,
    pub close: Option<Range<usize>>,
}

impl DisplaySpan {
    /// True when this span's delimiters are visible (`revealed`).
    pub fn revealed(&self) -> bool {
        self.open.is_some()
    }

    /// Display width of just this span (inner plus any revealed delimiters).
    pub fn width(&self) -> usize {
        self.inner.len()
            + self.open.as_ref().map_or(0, |r| r.len())
            + self.close.as_ref().map_or(0, |r| r.len())
    }
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/// Copy `text[from..to)` into `out`.
fn copy(text: &str, from: usize, to: usize, out: &mut String) {
    if from < to {
        out.push_str(&text[from..to]);
    }
}

/// A revealed line starts at byte zero, including the user's whitespace.
fn project_head(
    text: &str,
    shape: &BlockShape,
    sel: Option<Selection>,
    block: BlockId,
    out: &mut String,
    elisions: &mut Vec<Elision>,
) -> Head {
    if shape.marker.is_empty() {
        // No marker: leading whitespace is ordinary text, not scaffolding.
        return Head::Absent;
    }
    let head = shape.head();
    let revealed = head_touched(text, sel, block, shape);
    if revealed && !shape.literal {
        out.push_str(&text[head.clone()]);
        return Head::Flow(head);
    }
    elisions.push(Elision {
        doc: head.start,
        len: head.len(),
        disp: 0,
    });
    if revealed {
        Head::Band(SourceRange(shape.head_text()))
    } else {
        Head::Concealed(marker_chrome(shape))
    }
}

/// Decorative stand-in for a concealed marker (`concealed ⇒ chrome`).
fn marker_chrome(shape: &BlockShape) -> Option<Chrome> {
    match shape.kind {
        BlockKind::Bullet => Some(Chrome::Bullet),
        BlockKind::Ordered => Some(Chrome::Number),
        BlockKind::Task { done: false } => Some(Chrome::Unchecked),
        BlockKind::Task { done: true } => Some(Chrome::Checked),
        BlockKind::Quote => Some(Chrome::QuoteBar),
        BlockKind::Code | BlockKind::Math => Some(Chrome::Fence),
        BlockKind::Divider => Some(Chrome::Rule),
        // A heading's size scale already carries its structure; there is nothing
        // left for a stand-in to say.
        BlockKind::Heading { .. } | BlockKind::Paragraph => None,
    }
}

/// The prefix owns the first logical line. A wrap never changes this range.
/// Preserve the opening-band boundary for fenced containers.
pub fn head_touched(
    text: &str,
    sel: Option<Selection>,
    block: BlockId,
    shape: &BlockShape,
) -> bool {
    let Some(sel) = sel else { return false };
    if shape.marker.is_empty() {
        return false;
    }
    let end = if shape.literal {
        shape.head().end
    } else {
        text.find(['\n', '\r']).unwrap_or(text.len())
    };
    range_touched_in_block(sel, block, 0, end)
}

/// Collect the `(start, end)` source ranges of inline spans touched by `sel`.
fn touched_spans(spans: &[Span], sel: Option<Selection>, block: BlockId) -> Vec<(usize, usize)> {
    let Some(sel) = sel else {
        return Vec::new();
    };
    spans
        .iter()
        .filter(|sp| range_touched_in_block(sel, block, sp.start, sp.end))
        .map(|sp| (sp.start, sp.end))
        .collect()
}

/// Edge-inclusive intersection of `sel` with `[start, end]` inside `block`.
fn range_touched_in_block(sel: Selection, block: BlockId, start: usize, end: usize) -> bool {
    if sel.anchor.block == block && sel.focus.block == block {
        let lo = sel.anchor.offset.min(sel.focus.offset);
        let hi = sel.anchor.offset.max(sel.focus.offset);
        return lo <= end && hi >= start;
    }
    if sel.focus.block == block {
        return sel.focus.offset >= start && sel.focus.offset <= end;
    }
    if sel.anchor.block == block {
        return sel.anchor.offset >= start && sel.anchor.offset <= end;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Position;

    #[test]
    fn line_reveal_keeps_inline_touch_local() {
        let id = BlockId(1);
        let at = |offset| Some(Selection::caret(Position::new(id, offset)));
        for prefix in ["- ", "> ", "# ", "  10. ", "- [x] "] {
            let src = format!("{prefix}文字 **bold** end");
            let end = Projection::of_source(&src, at(src.len()), id);
            assert_eq!(end.text, format!("{prefix}文字 bold end"));
            assert_eq!(end.head.in_flow(), Some(0..prefix.len()));
            assert_eq!(end.to_doc(end.text.len()), src.len());
            let inner = src.find("bold").unwrap();
            assert!(!end.matches_selection(&src, id, at(inner)));
            let shown = Projection::of_source(&src, at(inner), id);
            assert_eq!(shown.text, src);
            assert_eq!(shown.to_display(inner), inner);
            let idle = Projection::of_source(&src, None, id);
            assert_eq!(idle.text, "文字 bold end");
            assert_eq!(idle.to_doc(0), prefix.len());
        }
    }
}
