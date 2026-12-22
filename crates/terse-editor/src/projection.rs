//! Source-authoritative projection (ADR-0021 inline tier, ADR-0022 block tier,
//! ADR-0024 marker slots).
//!
//! # Vocabulary
//!
//! Seven terms, one per layer — mixing them is what makes "the `*` is still
//! there", "the line went grey" and "the text jumped right" hard to describe:
//!
//! | layer | term | meaning |
//! |---|---|---|
//! | trigger | **touched** | the selection intersects an atom's byte range, boundaries included |
//! | state | **concealed / revealed** | the atom's delimiters are absent from / present in the output |
//! | mechanism | **elision** | the zero-width display run that *implements* concealment |
//! | painting | **scaffolding** | how a revealed delimiter/marker is painted: dimmed, never as content |
//! | stand-in | **chrome** | what replaces a concealed marker: dot, number, checkbox, bar, card, rule |
//! | placement | **slot** | where a revealed marker goes: the kind's **gutter**, a container **band**, or the content **flow** |
//! | geometry | **invariant** | a reveal never moves the content column of a slotted kind |
//!
//! Four rules follow, and they cover both tiers:
//!
//! 1. **touched ⇒ revealed** — `|*a*`, `*a*|` and every position inside show the
//!    atom; the block's own marker is an atom anchored at the block start.
//! 2. **concealed ⇒ chrome** — a hidden marker paints as its decorative
//!    stand-in, and only then.
//! 3. **revealed ⇒ scaffolding** — visible syntax is dimmed and is never
//!    content, so it can never be styled or measured as text.
//! 4. **revealed ⇒ slot** — a revealed marker occupies the slot its concealed
//!    stand-in occupied, so revealing it never moves the content column
//!    (ADR-0024 `[INV-BLOCK-09]`).
//!
//! This is a *pure view projection*: the block text is the only authority and
//! nothing here mutates it (ADR-0021 `[INV-SPAN-01/05]`). Breaking a pair
//! (`*a*` → `*a`) yields no span on the next projection, so the remnant renders
//! literally, with no lifecycle state to reconcile.
//!
//! # The content flow
//!
//! [`Projection::text`] is the **content flow**: the block's content with
//! concealed inline delimiters removed, plus the closing fence (literal
//! container syntax that always terminates the block, so its bytes stay
//! reachable). A marker that lives in a gutter or a band is *never* in the flow,
//! revealed or not — that is precisely what keeps the content column invariant.
//! Only a flow-slot kind (a heading, a divider) contributes its revealed marker
//! to the flow, because it owns no other place to put it.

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
/// Concealment applies to inline delimiters (ADR-0021) and to a block head
/// (ADR-0022) alike. A *hanging* head is elided too, because it occupies gutter
/// space rather than flow space — the flow is byte-identical whether the marker
/// is shown or not (`[INV-BLOCK-09]`).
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

/// Where a block kind puts its revealed marker.
///
/// The distinction is geometric, not stylistic: a kind owns a gutter **iff** its
/// concealed form paints an ornament there (dot, number, box, rule). A kind with
/// no ornament has no column to hang a marker in, so the marker is a line prefix
/// and joins the flow like an inline delimiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// A box on the first line, between the indent column and the content
    /// column. The ornament and the literal marker occupy one box, so the
    /// content column is invariant.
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
/// atom anchored at the block start (ADR-0022), placed per [`Slot`].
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
    /// Revealed in the gutter: the marker's **source** bytes. The view draws
    /// `block.text[range]` in the marker box; they are not in the flow.
    Gutter(SourceRange),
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
/// offset is required (ADR-0024 `[INV-BLOCK-11]`).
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
            Head::Gutter(r) | Head::Band(r) => Some(r),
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
    /// *derived* from the text (ADR-0022 `[INV-BLOCK-02]`); callers never pass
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
        // Touching is edge-inclusive and measured over the whole block, so the
        // marker (anchored at the block start) obeys the same rule as `*a*`.
        let touched = touched_spans(&spans, sel, block);

        let mut out = String::with_capacity(text.len());
        let mut elisions: Vec<Elision> = Vec::new();
        let head = project_head(text, &shape, sel, block, &mut out, &mut elisions);

        // Emit the content in order, concealing hidden inline delimiters.
        let mut prev = shape.flow_start();
        for sp in &spans {
            copy(text, prev, sp.open().start, &mut out);
            let concealed = !touched.iter().any(|&(s, e)| s == sp.start && e == sp.end);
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

    /// What the head (indent + marker) projects to.
    pub fn head(&self) -> &Head {
        &self.head
    }

    /// The head's chrome, when its marker is concealed (`concealed ⇒ chrome`).
    pub fn chrome(&self) -> Option<Chrome> {
        self.head.chrome()
    }

    /// The kind's slot policy.
    pub fn slot(&self) -> Slot {
        Slot::of(self.shape.kind)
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
        let mut shift = 0usize;
        for e in &self.elisions {
            if doc < e.doc {
                break;
            }
            if doc < e.doc + e.len {
                return e.disp;
            }
            shift += e.len;
        }
        doc.saturating_sub(shift).min(self.text.len())
    }

    /// Map a display offset back to a source offset: the inverse of
    /// [`Self::to_display`] that picks the right edge, so
    /// `to_display(to_doc(d)) == d` for every display offset `d`.
    pub fn to_doc(&self, disp: usize) -> usize {
        let mut shift = 0usize;
        for e in &self.elisions {
            if e.disp > disp {
                break;
            }
            shift += e.len;
        }
        disp + shift
    }

    /// Every span's display-space ranges. `inner` always exists (a concealed
    /// atom still styles its content); `open`/`close` appear only when the span
    /// is **revealed**, because a concealed run occupies no display bytes.
    pub fn display_spans(&self) -> Vec<DisplaySpan> {
        let mut out = Vec::new();
        for sp in &self.spans {
            let revealed = self
                .touched
                .iter()
                .any(|&(s, e)| s == sp.start && e == sp.end);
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

/// Project the block's head into its slot.
///
/// The leading whitespace of a marker-bearing block is structural: it *is* the
/// indent column, so it never reaches the flow as text. What happens to the
/// marker itself is the kind's [`Slot`] policy.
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
    let revealed = head_touched(sel, block, shape);
    match Slot::of(shape.kind) {
        // Slotted: the head exists on screen but occupies slot space rather than
        // flow space, so it is elided from the flow in *both* states. That is
        // what makes the content column invariant under reveal
        // (`[INV-BLOCK-09]`).
        Slot::Gutter | Slot::Band => {
            elisions.push(Elision {
                doc: head.start,
                len: head.len(),
                disp: out.len(),
            });
            if !revealed {
                return Head::Concealed(marker_chrome(shape));
            }
            match Slot::of(shape.kind) {
                Slot::Gutter => Head::Gutter(SourceRange(shape.marker_only())),
                _ => Head::Band(SourceRange(shape.head_text())),
            }
        }
        // No slot to occupy: the indent column is still structural (elided), and
        // the marker is a line prefix in the flow, exactly like an inline
        // delimiter.
        Slot::Flow => {
            let indent = shape.indent_range.clone();
            if !indent.is_empty() {
                elisions.push(Elision {
                    doc: indent.start,
                    len: indent.len(),
                    disp: out.len(),
                });
            }
            if !revealed {
                elisions.push(Elision {
                    doc: shape.marker.start,
                    len: shape.marker.len(),
                    disp: out.len(),
                });
                Head::Concealed(marker_chrome(shape))
            } else {
                let start = out.len();
                copy(text, shape.marker.start, shape.marker.end, out);
                Head::Flow(start..out.len())
            }
        }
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

/// Is the block's head revealed?
///
/// The head is an atom anchored before the content, so it obeys the same
/// **edge-inclusive** rule as an inline pair (`[INV-SPAN-03]`): a selection
/// reaching any of the head's own bytes — including the boundary `head.end`
/// where content begins — reveals it.
fn head_touched(sel: Option<Selection>, block: BlockId, shape: &BlockShape) -> bool {
    let Some(sel) = sel else {
        return false;
    };
    let head = shape.head();
    if head.is_empty() {
        return false;
    }
    range_touched_in_block(sel, block, head.start, head.end)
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
