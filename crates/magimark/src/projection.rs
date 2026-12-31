//! Source-authoritative Markdown projection.
//!
//! Inline delimiters, backslash escapes and optional heading closing `#`s
//! appear when `focus` touches their atom and conceal cleanly otherwise.
//! Passing `focus = None` yields a pure read-only preview projection.
//!
//! A block prefix affects its entire first logical source line, including all
//! soft wraps, so editing anywhere on that line reveals the exact prefix and
//! any typed indentation. In preview the prefix gives way to the block's
//! ornament. Fenced containers keep their opening line in a separate band above
//! the body.
//!
//! Unfocused inline math (`$...$`) uses the same monotone [`Replacement`] table
//! to project common LaTeX symbols (`\alpha` → `α`, `^2` → `²`) while keeping
//! byte-exact round-trip mapping and instant click-to-reveal.
//!
//! All ranges are derived from the source. Revealing syntax never edits it.

use std::cmp::Reverse;
use std::ops::Range;

use crate::block::{BlockKind, BlockShape};
use crate::line::logical_lines;
use crate::math;
use crate::span::{Span, SpanKind, scan_detailed};

/// One projected source-to-display replacement.
///
/// An elision (concealed delimiter, escape backslash, or block head) has
/// `disp_len == 0`: every source byte in `[doc, doc + doc_len)` collapses onto
/// the single display offset `disp`. A symbol substitution (e.g. `\alpha` → `α`
/// inside unfocused inline math) has `disp_len > 0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replacement {
    pub doc: usize,
    pub doc_len: usize,
    pub disp: usize,
    pub disp_len: usize,
}

/// Backward-compatible alias for code referring to concealed runs.
pub type Elision = Replacement;

/// The decorative stand-in for a concealed marker (`concealed ⇒ chrome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chrome {
    /// Bullet item: a dot in the gutter.
    Bullet,
    /// Ordered item: the item's number in the gutter (`[INV-BLOCK-10]`).
    Number,
    /// Task item: an empty box.
    Unchecked,
    /// Task item: a ticked box.
    Checked,
    /// Block quote: one or more vertical rules in the gutter.
    QuoteBar,
    /// Fenced container: a header band carrying the language badge.
    Fence,
    /// Divider: a hairline across the page column.
    Rule,
}

/// Placement of a block prefix, independent of focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// Shared space for source syntax and its preview ornament.
    Gutter,
    /// A band inside a container's card (its header).
    Band,
    /// A line prefix in the content flow: revealing it shifts the line by its
    /// own width, exactly as an inline delimiter does.
    Flow,
}

impl Slot {
    /// The slot policy of `kind` and `quote_depth`.
    pub fn of_shape(shape: &BlockShape) -> Slot {
        if shape.quote_depth > 0 {
            return Slot::Gutter;
        }
        Self::of(shape.kind)
    }

    /// The slot policy of `kind` without an enclosing quote.
    pub fn of(kind: BlockKind) -> Slot {
        match kind {
            BlockKind::Bullet
            | BlockKind::Ordered
            | BlockKind::Task { .. }
            | BlockKind::Quote
            | BlockKind::Heading { .. } => Slot::Gutter,
            BlockKind::Code | BlockKind::Math => Slot::Band,
            BlockKind::Divider | BlockKind::Paragraph | BlockKind::Table => Slot::Flow,
        }
    }
}

/// The state of a block's **head** — its leading whitespace plus marker, one
/// atom anchored at the block start, placed per [`Slot`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Head {
    /// No marker at all (a plain paragraph or table).
    #[default]
    Absent,
    /// Concealed: the head occupies no display space; `chrome` is the ornament.
    Concealed(Option<Chrome>),
    /// Revealed in the container's header band: the opening line's **source**
    /// bytes (indentation, fence, info string, newline). Not in the flow.
    Band(SourceRange),
    /// Editable source bytes aligned to the first body row.
    Gutter(SourceRange),
    /// Revealed **inside the flow**, at this **display** range.
    Flow(Range<usize>),
}

/// A source byte range, so a display offset can never be passed where a source
/// offset is required (`[INV-BLOCK-11]`).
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
            Head::Band(r) | Head::Gutter(r) => Some(r),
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
    /// Every inline span of the block's content, in source coordinates, sorted
    /// outer-to-inner.
    pub spans: Vec<Span>,
    /// The spans the focus range currently touches (hence revealed).
    pub touched: Vec<(usize, usize)>,
    /// Backslash escape offsets in source coordinates (`\` before ASCII punct).
    pub escapes: Vec<usize>,
    /// Escapes currently touched by the focus range (hence revealed).
    pub touched_escapes: Vec<usize>,
    /// Whether the focus range touched this block at all (used by block-level
    /// preview kinds such as `BlockKind::Table` in [`Self::matches_focus`]).
    block_focused: bool,
    /// The block's derived structure.
    pub shape: BlockShape,
    /// What happened to the head (indent + marker).
    head: Head,
    /// Sorted, disjoint source-to-display replacements (elisions + math subs).
    replacements: Vec<Replacement>,
}

impl Projection {
    /// Build a pure read-only preview projection with no focused syntax.
    /// Inline image spans render their alt text unless concealed via
    /// [`Self::preview_with_images`].
    pub fn preview(text: &str) -> Self {
        Self::project(text, None, |_| false)
    }

    /// Build a read-only preview projection that conceals any unfocused
    /// `![alt](url)` image atom whose URL matches `conceal_image` (because the
    /// renderer paints an image preview box in its place).
    pub fn preview_with_images(text: &str, conceal_image: impl Fn(&str) -> bool) -> Self {
        Self::project(text, None, conceal_image)
    }

    /// Build a focus-aware projection without concealing inline image syntax.
    pub fn with_focus(text: &str, focus: Option<Range<usize>>) -> Self {
        Self::project(text, focus, |_| false)
    }

    /// Build a source-authoritative projection for `text` under an optional
    /// block-local byte focus range (`a..a` for a caret, `lo..hi` for a
    /// selection, `None` for read-only preview).
    ///
    /// Unfocused `![alt](url)` image spans whose URL satisfies `conceal_image`
    /// elide their entire Markdown syntax so the host renderer can paint the
    /// image without a redundant text chip above it.
    pub fn project(
        text: &str,
        focus: Option<Range<usize>>,
        conceal_image: impl Fn(&str) -> bool,
    ) -> Self {
        let focus = normalize_focus(focus);
        let shape = crate::block::shape(text);
        let (spans, escapes) = if shape.literal || shape.kind == BlockKind::Table {
            (Vec::new(), Vec::new())
        } else {
            let res = scan_detailed(&text[shape.content.clone()]).shifted(shape.content.start);
            (res.spans, res.escapes)
        };
        let touched = touched_spans(&spans, focus);
        let touched_escapes = touched_escape_list(&escapes, focus);
        let block_focused = range_touched(focus, 0, text.len());

        let mut out = String::with_capacity(text.len());
        let mut replacements: Vec<Replacement> = Vec::new();
        let head = project_head(text, &shape, focus, &mut out, &mut replacements);

        // Collect every concealed / substituted range inside the content slice.
        // Because spans are properly nested (disjoint open/close ranges) and
        // math/code spans are opaque leaves, all collected ranges are disjoint.
        let mut edits: Vec<(Range<usize>, Option<String>)> = Vec::new();
        for sp in spans.iter().filter({
            let mut revealed = touched_in_order(&touched);
            move |sp| !revealed(&(sp.start, sp.end))
        }) {
            if sp.kind == SpanKind::Image && sp.url.as_deref().is_some_and(&conceal_image) {
                edits.push((sp.start..sp.end, None));
                continue;
            }
            let open = sp.open();
            if !open.is_empty() {
                edits.push((open, None));
            }
            if sp.kind == SpanKind::Math {
                if let Some(inner_str) = text.get(sp.inner.clone()) {
                    for sub in math::inline_substitutions(inner_str) {
                        edits.push((
                            (sp.inner.start + sub.range.start)..(sp.inner.start + sub.range.end),
                            Some(sub.display),
                        ));
                    }
                }
            }
            let close = sp.close();
            if !close.is_empty() {
                edits.push((close, None));
            }
        }
        for esc in escapes.iter().copied().filter({
            let mut revealed = touched_in_order(&touched_escapes);
            move |esc| !revealed(esc)
        }) {
            edits.push((esc..esc + 1, None));
        }
        edits.sort_unstable_by_key(|(r, _)| (r.start, Reverse(r.end)));

        let mut prev = shape.flow_start();
        for (range, sub) in edits {
            if range.start < prev || range.end > shape.content.end {
                continue;
            }
            copy(text, prev, range.start, &mut out);
            let disp = out.len();
            let disp_len = if let Some(rep) = sub {
                out.push_str(&rep);
                rep.len()
            } else {
                0
            };
            replacements.push(Replacement {
                doc: range.start,
                doc_len: range.end - range.start,
                disp,
                disp_len,
            });
            prev = range.end;
        }
        copy(text, prev, shape.content.end, &mut out);

        // Closing sequence:
        // - For a fenced container (literal), always keep the closing fence in
        //   the flow (dimmed scaffolding) so it remains caret-reachable without
        //   shifting blocks below.
        // - For an ATX heading's optional trailing ` ###`, conceal while
        //   unfocused and reveal as scaffolding when the line is focused.
        if let Some(close) = &shape.close {
            if shape.literal || head.revealed() {
                copy(text, close.start, close.end, &mut out);
            } else {
                replacements.push(Replacement {
                    doc: close.start,
                    doc_len: close.len(),
                    disp: out.len(),
                    disp_len: 0,
                });
            }
        }

        Projection {
            text: out,
            spans,
            touched,
            escapes,
            touched_escapes,
            block_focused,
            shape,
            head,
            replacements,
        }
    }

    /// Moving inside an unchanged set of atoms needs no scan or line break.
    /// The caller has already checked that the source bytes are identical.
    pub fn matches_focus(&self, text: &str, focus: Option<Range<usize>>) -> bool {
        let focus = normalize_focus(focus);
        if self.shape.kind == BlockKind::Table {
            let now_focused = range_touched(focus, 0, text.len());
            return self.block_focused == now_focused;
        }
        self.head.revealed() == head_visible(text, focus, &self.shape)
            && self
                .spans
                .iter()
                .filter(|sp| range_touched(focus, sp.start, sp.end))
                .map(|sp| (sp.start, sp.end))
                .eq(self.touched.iter().copied())
            && self
                .escapes
                .iter()
                .copied()
                .filter(|&esc| range_touched(focus, esc, esc + 2))
                .eq(self.touched_escapes.iter().copied())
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
        Slot::of_shape(&self.shape)
    }

    /// Concealed / substituted runs, in order.
    pub fn elisions(&self) -> &[Replacement] {
        &self.replacements
    }

    /// Map a source offset to its display offset.
    pub fn to_display(&self, doc: usize) -> usize {
        let n = self.replacements.partition_point(|r| r.doc <= doc);
        match self.replacements[..n].last() {
            Some(r) => {
                if doc < r.doc + r.doc_len {
                    r.disp
                } else {
                    r.disp + r.disp_len + (doc - (r.doc + r.doc_len))
                }
            }
            None => doc,
        }
        .min(self.text.len())
    }

    /// Map a display offset back to its source offset (guaranteed valid UTF-8
    /// char boundary in the source).
    pub fn to_doc(&self, disp: usize) -> usize {
        let n = self.replacements.partition_point(|r| r.disp <= disp);
        match self.replacements[..n].last() {
            Some(r) => {
                if disp < r.disp + r.disp_len {
                    r.doc
                } else {
                    r.doc + r.doc_len + (disp - (r.disp + r.disp_len))
                }
            }
            None => disp,
        }
    }

    /// Every span's display-space ranges (works cleanly for arbitrarily nested
    /// spans and math substitutions).
    pub fn display_spans(&self) -> Vec<DisplaySpan> {
        let mut out = Vec::with_capacity(self.spans.len());
        let mut is_touched = touched_in_order(&self.touched);
        for sp in &self.spans {
            let revealed = is_touched(&(sp.start, sp.end));
            let open = if revealed && !sp.open().is_empty() {
                let a = self.to_display(sp.open().start);
                let b = (a + sp.open().len()).min(self.text.len());
                (a < b).then_some(a..b)
            } else {
                None
            };
            let inner_start = self.to_display(sp.inner.start);
            let inner_end = self.to_display(sp.inner.end).max(inner_start);
            let close = if revealed && !sp.close().is_empty() {
                let a = self.to_display(sp.close().start);
                let b = (a + sp.close().len()).min(self.text.len());
                (a < b).then_some(a..b)
            } else {
                None
            };
            out.push(DisplaySpan {
                kind: sp.kind,
                open,
                inner: inner_start..inner_end,
                close,
            });
        }
        out
    }

    /// The span kinds styling display offset `disp` (interior coverage).
    pub fn kinds_at_display(&self, disp: usize) -> Vec<SpanKind> {
        self.kinds_in_range(disp, disp + 1)
    }

    /// The span kinds styling the display range `[from, to)`.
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

    /// Whether display offset `disp` is **scaffolding**.
    pub fn is_scaffolding(&self, disp: usize) -> bool {
        self.scaffold_display_ranges()
            .iter()
            .any(|r| r.contains(&disp))
    }

    /// Every display range that paints as scaffolding: a flow-slot head,
    /// revealed closing fence / heading `#`, revealed inline delimiters, and
    /// revealed escape backslashes.
    pub fn scaffold_display_ranges(&self) -> Vec<Range<usize>> {
        self.display_spans_and_scaffolds().1
    }

    /// Resolve both sets of run boundaries in one pass over inline atoms.
    pub fn display_spans_and_scaffolds(&self) -> (Vec<DisplaySpan>, Vec<Range<usize>>) {
        let spans = self.display_spans();
        let mut out: Vec<Range<usize>> = Vec::new();
        if let Some(r) = self.head.in_flow() {
            out.push(r);
        }
        if let Some(close) = &self.shape.close {
            if self.shape.literal || self.head.revealed() {
                let a = self.to_display(close.start);
                let b = (a + close.len()).min(self.text.len());
                if a < b {
                    out.push(a..b);
                }
            }
        }
        for &esc in &self.touched_escapes {
            let a = self.to_display(esc);
            let b = (a + 1).min(self.text.len());
            if a < b {
                out.push(a..b);
            }
        }
        for v in &spans {
            if let Some(r) = &v.open {
                out.push(r.clone());
            }
            if let Some(r) = &v.close {
                out.push(r.clone());
            }
        }
        (spans, out)
    }

    /// Sweep-line style run partitioning over `[lo, hi)` in display byte
    /// coordinates.
    ///
    /// Handles arbitrary nested inline spans (`***x***`,
    /// `**bold *italic* `code`**`, `[**bold**](url)`) and scaffolding ranges in
    /// $O(A \log A)$ time so GPU, UI-widget, and terminal renderers share one
    /// exact style-membership algorithm.
    pub fn styled_runs(&self, lo: usize, hi: usize) -> Vec<StyledRun> {
        let hi = hi.min(self.text.len());
        if lo >= hi {
            return Vec::new();
        }
        let (spans, scaffolds) = self.display_spans_and_scaffolds();
        // `None` denotes scaffolding/delimiter. At a shared edge close before
        // opening, preserving outer-to-inner order among simultaneous opens.
        let mut edges = Vec::with_capacity((spans.len() + scaffolds.len()) * 2 + 1);
        let mut add = |range: Range<usize>, kind| {
            let (start, end) = (range.start.max(lo), range.end.min(hi));
            if start < end {
                edges.push((start, true, kind));
                edges.push((end, false, kind));
            }
        };
        for span in spans {
            add(span.inner, Some(span.kind));
        }
        for range in scaffolds {
            add(range, None);
        }
        edges.push((hi, false, None));
        edges.sort_by_key(|&(at, opening, _)| (at, opening));

        let mut active: Vec<(Option<SpanKind>, usize)> = Vec::new();
        let mut runs = Vec::new();
        let mut prev = lo;
        for (at, opening, kind) in edges {
            if prev < at {
                let is_delimiter = active.iter().any(|(k, _)| k.is_none());
                runs.push(StyledRun {
                    end: at - lo,
                    kinds: if is_delimiter {
                        Vec::new()
                    } else {
                        active.iter().filter_map(|&(k, _)| k).collect()
                    },
                    is_delimiter,
                });
                prev = at;
            }
            if at == hi {
                break;
            }
            if let Some(i) = active.iter().position(|&(k, _)| k == kind) {
                if opening {
                    active[i].1 += 1;
                } else if active[i].1 == 1 {
                    active.remove(i);
                } else {
                    active[i].1 -= 1;
                }
            } else {
                debug_assert!(opening);
                active.push((kind, 1));
            }
        }
        runs
    }

    /// The innermost source span whose styled interior covers source offset `doc`.
    pub fn span_at(&self, doc: usize) -> Option<&Span> {
        self.spans
            .iter()
            .rev()
            .find(|s| s.inner.start <= doc && doc < s.inner.end)
    }

    /// The link span covering source offset `doc` (checking the full atom or
    /// interior, so Ctrl+Click works reliably on any link character).
    pub fn link_at(&self, doc: usize) -> Option<&Span> {
        self.spans
            .iter()
            .find(|s| s.kind == SpanKind::Link && s.start <= doc && doc <= s.end)
    }
}

/// One constant-style interval returned by [`Projection::styled_runs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledRun {
    /// Exclusive UTF-8 byte end relative to `lo`.
    pub end: usize,
    /// Active inline semantic span kinds covering this interval (empty when
    /// `is_delimiter` is true).
    pub kinds: Vec<SpanKind>,
    /// True when this interval paints Markdown scaffolding or delimiters.
    pub is_delimiter: bool,
}

/// One span's display-space ranges.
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

/// The prefix owns the first logical line. A wrap never changes this range.
pub fn head_touched(text: &str, focus: Option<Range<usize>>, shape: &BlockShape) -> bool {
    head_touched_norm(text, normalize_focus(focus), shape)
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

fn copy(text: &str, from: usize, to: usize, out: &mut String) {
    if from < to {
        out.push_str(&text[from..to]);
    }
}

fn normalize_focus(focus: Option<Range<usize>>) -> Option<(usize, usize)> {
    focus.map(|r| {
        if r.start <= r.end {
            (r.start, r.end)
        } else {
            (r.end, r.start)
        }
    })
}

fn project_head(
    text: &str,
    shape: &BlockShape,
    focus: Option<(usize, usize)>,
    out: &mut String,
    replacements: &mut Vec<Replacement>,
) -> Head {
    if shape.marker.is_empty() {
        return Head::Absent;
    }
    let head = shape.head();
    let revealed = head_visible(text, focus, shape);
    if revealed && Slot::of_shape(shape) == Slot::Flow {
        out.push_str(&text[head.clone()]);
        return Head::Flow(head);
    }
    replacements.push(Replacement {
        doc: head.start,
        doc_len: head.len(),
        disp: 0,
        disp_len: 0,
    });
    if revealed && !shape.literal {
        Head::Gutter(SourceRange(head))
    } else if revealed {
        Head::Band(SourceRange(head))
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
        BlockKind::Heading { .. } if shape.quote_depth > 0 => Some(Chrome::QuoteBar),
        BlockKind::Heading { .. } | BlockKind::Paragraph | BlockKind::Table => None,
    }
}

fn head_visible(text: &str, focus: Option<(usize, usize)>, shape: &BlockShape) -> bool {
    // A bare opening fence is its own label, mirroring the closing fence.
    (shape.kind == BlockKind::Code && shape.language(text).is_empty())
        || head_touched_norm(text, focus, shape)
}

fn head_touched_norm(text: &str, focus: Option<(usize, usize)>, shape: &BlockShape) -> bool {
    let Some(focus) = focus else { return false };
    if shape.marker.is_empty() {
        return false;
    }
    let end = if shape.literal {
        shape.head().end
    } else {
        logical_lines(text)
            .next()
            .map_or(text.len(), |line| line.end)
    };
    range_touched(Some(focus), 0, end)
}

fn touched_spans(spans: &[Span], focus: Option<(usize, usize)>) -> Vec<(usize, usize)> {
    if focus.is_none() {
        return Vec::new();
    }
    spans
        .iter()
        .filter(|sp| range_touched(focus, sp.start, sp.end))
        .map(|sp| (sp.start, sp.end))
        .collect()
}

/// Focus filtering retains the source scan order, including outer spans
/// before inner spans. Compare once per atom, even when the entire note is selected.
fn touched_in_order<T: PartialEq>(mut touched: &[T]) -> impl FnMut(&T) -> bool {
    move |atom| {
        if touched.first() == Some(atom) {
            touched = &touched[1..];
            true
        } else {
            false
        }
    }
}

fn touched_escape_list(escapes: &[usize], focus: Option<(usize, usize)>) -> Vec<usize> {
    if focus.is_none() {
        return Vec::new();
    }
    escapes
        .iter()
        .copied()
        .filter(|&esc| range_touched(focus, esc, esc + 2))
        .collect()
}

/// Edge-inclusive intersection of `focus` with `[start, end]`.
fn range_touched(focus: Option<(usize, usize)>, start: usize, end: usize) -> bool {
    focus.is_some_and(|(lo, hi)| lo <= end && hi >= start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_checks_at_most_one_touched_atom_per_source_atom() {
        use std::cell::Cell;
        struct Counted<'a>(usize, &'a Cell<usize>);
        impl PartialEq for Counted<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.1.set(self.1.get() + 1);
                self.0 == other.0
            }
        }
        let comparisons = Cell::new(0);
        let touched = (0..8192)
            .step_by(2)
            .map(|i| Counted(i, &comparisons))
            .collect::<Vec<_>>();
        let mut revealed = touched_in_order(&touched);
        for i in 0..8192 {
            assert_eq!(revealed(&Counted(i, &comparisons)), i % 2 == 0);
        }
        assert!(comparisons.get() <= 8192);
    }

    #[test]
    fn reveal_traversal_skips_untouched_neighbors_and_keeps_nested_atoms() {
        let src = r"**a** \* ***b*** \* **c**";
        let lo = src.find('b').unwrap();
        let hi = src.rfind('\\').unwrap() + 1;
        // Reversed ranges normalize cleanly just like backward selections.
        let p = Projection::with_focus(src, Some(hi..lo));
        assert_eq!(p.text, r"a * ***b*** \* c");
        let revealed: Vec<_> = p
            .display_spans()
            .iter()
            .map(DisplaySpan::revealed)
            .collect();
        assert_eq!(revealed, [false, true, true, false]);
        assert!(p.matches_focus(src, Some(lo..hi)));
    }

    #[test]
    fn bare_code_fences_keep_both_delimiters_visible() {
        for src in ["```\nbody\n```", "~~~\nbody\n~~~"] {
            let idle = Projection::preview(src);
            assert!(matches!(idle.head(), Head::Band(_)));
            assert_eq!(idle.text, &src[4..]);
            assert!(idle.matches_focus(src, Some(1..1)));
        }
        let labeled = Projection::preview("```rust\nbody\n```");
        assert_eq!(labeled.chrome(), Some(Chrome::Fence));
    }

    #[test]
    fn line_reveal_keeps_inline_touch_local() {
        let at = |offset| Some(offset..offset);
        for prefix in ["- ", "> ", "# ", "  10. ", "- [x] "] {
            let src = format!("{prefix}文字 **bold** end");
            let end = Projection::with_focus(&src, at(src.len()));
            assert_eq!(end.text, "文字 bold end");
            assert_eq!(end.head, Head::Gutter(SourceRange(0..prefix.len())));
            assert_eq!(end.to_doc(end.text.len()), src.len());
            let inner = src.find("bold").unwrap();
            assert!(!end.matches_focus(&src, at(inner)));
            let shown = Projection::with_focus(&src, at(inner));
            assert_eq!(shown.text, &src[prefix.len()..]);
            assert_eq!(shown.to_display(inner), inner - prefix.len());
            let idle = Projection::preview(&src);
            assert_eq!(idle.text, "文字 bold end");
            assert_eq!(idle.to_doc(0), prefix.len());
        }
    }

    #[test]
    fn nested_bold_italic_projects_and_maps_round_trip() {
        let src = "a ***x*** b";
        let idle = Projection::preview(src);
        assert_eq!(idle.text, "a x b");
        let ds = idle.display_spans();
        assert_eq!(ds.len(), 2);
        assert_eq!(ds[0].inner, 2..3);
        assert_eq!(ds[1].inner, 2..3);
        assert_eq!(
            idle.kinds_in_range(2, 3),
            vec![SpanKind::Italic, SpanKind::Bold]
        );

        // Caret on `x` (byte 5) reveals all 6 stars.
        let focused = Projection::with_focus(src, Some(5..5));
        assert_eq!(focused.text, src);
        assert_eq!(focused.to_display(5), 5);
        assert_eq!(focused.to_doc(5), 5);
    }

    #[test]
    fn escapes_conceal_backslash_when_unfocused_and_reveal_on_touch() {
        let src = r"not \*italic\* here";
        let idle = Projection::preview(src);
        assert_eq!(idle.text, "not *italic* here");
        let focused = Projection::with_focus(src, Some(5..5));
        assert_eq!(focused.text, r"not \*italic* here");
        assert!(focused.is_scaffolding(4));
        assert!(!focused.is_scaffolding(5));
    }

    #[test]
    fn unfocused_inline_math_projects_unicode_symbols_with_valid_mapping() {
        let src = r"val $\alpha x^2$ end";
        let idle = Projection::preview(src);
        assert_eq!(idle.text, "val α x² end");
        let ds = idle.display_spans();
        assert_eq!(ds.len(), 1);
        assert_eq!(&idle.text[ds[0].inner.clone()], "α x²");
        let hit = idle.to_doc(4);
        assert!(idle.spans[0].contains_pos(hit));
        let revealed = Projection::with_focus(src, Some(hit..hit));
        assert_eq!(revealed.text, src);
    }

    #[test]
    fn atx_heading_closing_hashes_conceal_when_unfocused() {
        let src = "## Title ###";
        let idle = Projection::preview(src);
        assert_eq!(idle.text, "Title");
        let focused = Projection::with_focus(src, Some(4..4));
        assert_eq!(focused.text, "Title ###");
        assert!(!focused.is_scaffolding(0));
        assert!(focused.is_scaffolding(6));
    }

    #[test]
    fn table_matches_focus_reuses_layout_while_moving_inside_focused_table() {
        let src = "| A | B |\n|---|---|\n| 1 | 2 |";
        let focused = Projection::with_focus(src, Some(2..2));
        assert!(focused.matches_focus(src, Some(6..6)));
        assert!(!focused.matches_focus(src, None));
        let idle = Projection::preview(src);
        assert!(idle.matches_focus(src, None));
        assert!(!idle.matches_focus(src, Some(0..0)));
    }

    #[test]
    fn unfocused_handled_image_elides_entire_span_and_preserves_unhandled_alt() {
        let conceal_asset = |uri: &str| uri.starts_with("asset://");
        let img_src = "![image](asset://logo.png)";
        let idle = Projection::preview_with_images(img_src, conceal_asset);
        assert_eq!(idle.text, "");
        assert_eq!(idle.to_doc(0), img_src.len());

        // Nested formatting inside alt text must not leak out of a concealed image.
        let nested_src = "![**bold** alt](asset://logo.png)";
        let nested_idle = Projection::preview_with_images(nested_src, conceal_asset);
        assert_eq!(nested_idle.text, "");

        // Focusing anywhere on the image reveals exact source bytes.
        let focused =
            Projection::project(img_src, Some(img_src.len()..img_src.len()), conceal_asset);
        assert_eq!(focused.text, img_src);
        assert_eq!(focused.to_display(img_src.len()), img_src.len());

        // Unhandled external images keep their alt text visible.
        let ext_src = "![diagram](https://example.com/diagram.png)";
        let ext_idle = Projection::preview_with_images(ext_src, conceal_asset);
        assert_eq!(ext_idle.text, "diagram");
    }

    #[test]
    fn styled_runs_sweep_handles_nested_formatting_and_intraword_underscores() {
        let src = "foo_bar_baz ***both*** `a_b` [link](https://example.com) $\\alpha^2$";
        let proj = Projection::preview(src);
        assert!(proj.text.contains("foo_bar_baz"));
        assert!(proj.text.contains("α²"));
        let runs = proj.styled_runs(0, proj.text.len());
        let mut start = 0;
        let mut saw_both = false;
        let mut saw_code = false;
        let mut saw_link = false;
        let mut saw_math = false;
        for run in runs {
            let slice = &proj.text[start..run.end];
            if slice == "foo_bar_baz " {
                assert!(run.kinds.is_empty());
            } else if slice == "both" {
                assert!(run.kinds.contains(&SpanKind::Bold));
                assert!(run.kinds.contains(&SpanKind::Italic));
                saw_both = true;
            } else if slice == "a_b" {
                assert_eq!(run.kinds, vec![SpanKind::Code]);
                saw_code = true;
            } else if slice == "link" {
                assert_eq!(run.kinds, vec![SpanKind::Link]);
                saw_link = true;
            } else if slice == "α²" {
                assert_eq!(run.kinds, vec![SpanKind::Math]);
                saw_math = true;
            }
            start = run.end;
        }
        assert_eq!(start, proj.text.len());
        assert!(saw_both && saw_code && saw_link && saw_math);
    }
}
