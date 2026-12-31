//! Text layout (editable multi-run wrapping) on top of `optics-text`.
//!
//! Line-breaking delegates to `optics-text`'s native Unicode 15.1.0 UAX#14
//! paragraph engine (`optics_text_paragraph_layout`, Optics ADR-0186).
//! [`wrap_editable_runs`] preserves every source whitespace byte and trailing
//! newline line box needed for editing, reserves inline pill padding (e.g.
//! inline code) directly in layout coordinates, restores CJK↔Latin inter-script
//! spacing and tracking across style-run boundaries, and uses $O(\log G)$ binary search over
//! grapheme clusters with word-boundary backoff when an indented or unbreakable
//! segment exceeds `max_width`.

use optics_text::{InkEdges, Metrics, Style, Text, XRange};
use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;

/// One visual line produced by [`wrap_paragraph`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WrappedLine {
    pub lo: usize,
    pub hi: usize,
    pub metrics: Metrics,
}

/// One style partition fed to [`wrap_editable_runs`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunSpec {
    /// Exclusive UTF-8 byte end in the paragraph string.
    pub end: usize,
    /// Shaping style for this run.
    pub style: Style,
    /// Horizontal visual padding reserved before the run's first piece (e.g.
    /// inline code pill left inset).
    pub pad_l: f32,
    /// Horizontal visual padding reserved after the run's last piece.
    pub pad_r: f32,
}

impl RunSpec {
    pub fn plain(end: usize, style: Style) -> Self {
        Self {
            end,
            style,
            pad_l: 0.0,
            pad_r: 0.0,
        }
    }

    pub fn padded(end: usize, style: Style, pad_h: f32) -> Self {
        Self {
            end,
            style,
            pad_l: pad_h,
            pad_r: pad_h,
        }
    }
}

/// Geometry of one style run clipped to a visual line. All offsets refer
/// to the projected paragraph, including continuation lines.
#[derive(Clone, Debug, PartialEq)]
pub struct LineRun {
    pub style_index: usize,
    /// The exact style used to measure this piece. Paint may replace its colour.
    pub style: Style,
    pub bytes: std::ops::Range<usize>,
    /// Glyph draw x relative to the line's content origin.
    pub x: f32,
    /// Padded box left edge (`x - applied_pad_l`), used for inline pill fills.
    pub box_x: f32,
    /// Padded box width (`applied_pad_l + metrics.width + applied_pad_r`).
    pub box_w: f32,
    pub metrics: Metrics,
    /// Line-relative insertion edges. Adjacent pieces share any automatic
    /// gap equally. Neither inline padding nor a hanging indent is a gap.
    edit: XRange,
}

impl LineRun {
    fn line_x(&self, local_x: f32) -> f32 {
        if local_x == 0.0 {
            self.edit.x0
        } else if local_x == self.metrics.width {
            self.edit.x1
        } else {
            self.x + local_x
        }
    }

    /// Selected visual ranges in line coordinates, retaining disjoint BiDi spans.
    pub fn selection_ranges(&self, text: &Text, input: &str, lo: usize, hi: usize) -> Vec<XRange> {
        let lo = lo.max(self.bytes.start);
        let hi = hi.min(self.bytes.end);
        if lo >= hi {
            return Vec::new();
        }
        let mut ranges = text.selection_rects(
            &input[self.bytes.clone()],
            lo - self.bytes.start,
            hi - self.bytes.start,
            &self.style,
        );
        for rect in &mut ranges {
            rect.x0 = self.line_x(rect.x0);
            rect.x1 = self.line_x(rect.x1);
        }
        ranges
    }
}

/// A retained line box, relative to the paragraph's content origin.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualLine {
    pub lo: usize,
    pub hi: usize,
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
    pub pieces: Vec<LineRun>,
}

impl VisualLine {
    /// Insertion position for a projected paragraph byte, relative to the line.
    pub fn caret_x(&self, text: &Text, input: &str, at: usize) -> f32 {
        let at = at.clamp(self.lo, self.hi);
        let index = self.pieces.partition_point(|p| p.bytes.end <= at);
        let Some(p) = self.pieces.get(index).or_else(|| self.pieces.last()) else {
            return 0.;
        };
        p.line_x(text.x_for_byte(&input[p.bytes.clone()], at - p.bytes.start, &p.style))
    }

    /// Foreground edges in viewport coordinates. Query precisely the runs we
    /// paint, joining only consecutive pieces with a shared insertion edge.
    pub fn caret_ink(&self, text: &Text, input: &str, at: usize, origin: f32) -> InkEdges {
        if at <= self.lo || at >= self.hi {
            return InkEdges::default();
        }
        let index = self.pieces.partition_point(|p| p.bytes.end <= at);
        let Some(piece) = self.pieces.get(index) else {
            return InkEdges::default();
        };
        let edges = |p: &LineRun| {
            text.caret_ink(
                &input[p.bytes.clone()],
                at - p.bytes.start,
                &p.style,
                origin + p.x,
            )
        };
        if at != piece.bytes.start || index == 0 {
            return edges(piece);
        }
        let prev = &self.pieces[index - 1];
        if prev.edit.x1 != piece.edit.x0 {
            return InkEdges::default(); // Inline padding separates the stops.
        }
        let (before, after) = (edges(prev), edges(piece));
        // At a direction change the logical join may be inside a visual
        // run. Never pair masks from unrelated visual positions.
        if before.right.is_some() || after.left.is_some() {
            return InkEdges::default();
        }
        InkEdges {
            left: before.left,
            right: after.right,
        }
    }

    /// Nearest projected paragraph byte to a line-relative x.
    pub fn caret_byte(&self, text: &Text, input: &str, x: f32) -> usize {
        let index = self
            .pieces
            .partition_point(|p| (p.box_x + p.box_w).max(p.edit.x1) <= x);
        let Some(p) = self.pieces.get(index).or_else(|| self.pieces.last()) else {
            return self.lo;
        };
        let s = &input[p.bytes.clone()];
        let hit = text.byte_for_x(s, x - p.x, &p.style);

        // A split moved only the outer stops, and only outwards. When the
        // native hit was one of them its immediate neighbour can now be closer.
        if p.edit.x0 < p.x || p.edit.x1 > p.x + p.metrics.width {
            let local = text.x_for_byte(s, hit, &p.style);
            let edge = p.line_x(local);
            if edge != p.x + local {
                let next = text.visual_move(s, hit, local == 0., &p.style);
                let other = p.line_x(text.x_for_byte(s, next, &p.style));
                let middle = (edge + other) * 0.5;
                // Optics breaks exact ties towards the right.
                if (other > edge && x >= middle) || (other < edge && x < middle) {
                    return p.bytes.start + next;
                }
            }
        }
        p.bytes.start + hit
    }
}

/// Lay out `input` using `optics-text`'s native Unicode 15.1.0 UAX#14 paragraph
/// engine (`optics_text_paragraph_layout`). Empty input returns a single empty
/// line `[0, 0)` so callers can always position a caret.
pub fn wrap_paragraph(text: &Text, input: &str, style: &Style, max_width: f32) -> Vec<WrappedLine> {
    wrap_styled(text, input, style, max_width, &[])
}

/// Editable multi-run wrapper without per-run padding.
pub fn wrap_editable(
    text: &Text,
    input: &str,
    style: &Style,
    max_width: f32,
    runs: &[(usize, Style)],
    line_height: f32,
) -> Vec<VisualLine> {
    let specs: Vec<RunSpec> = runs
        .iter()
        .map(|&(end, st)| RunSpec::plain(end, st))
        .collect();
    wrap_editable_runs(text, input, style, max_width, &specs, line_height)
}

/// Editable multi-run wrapper with optional per-run horizontal padding and
/// cross-run tracking and inter-script spacing.
///
/// `optics-text` returns ink ranges suitable for labels; editing also needs
/// leading/trailing spaces, whitespace-only lines, and the empty line after a
/// final LF. This keeps UAX#14 break choices while guaranteeing every source
/// byte lives on a visual line and never splits a grapheme cluster.
pub fn wrap_editable_runs(
    text: &Text,
    input: &str,
    style: &Style,
    max_width: f32,
    runs: &[RunSpec],
    line_height: f32,
) -> Vec<VisualLine> {
    wrap_runs(text, input, style, max_width, runs, line_height, 0.0)
}

/// Wrap source lines with a visual hanging indent. Keep the source and the
/// byte ranges unchanged so hits, selections and navigation use the same runs.
pub fn wrap_code_runs(
    text: &Text,
    input: &str,
    style: &Style,
    max_width: f32,
    runs: &[RunSpec],
    line_height: f32,
) -> Vec<VisualLine> {
    let step = text.measure("  ", style).width;
    wrap_runs(text, input, style, max_width, runs, line_height, step)
}

fn wrap_runs(
    text: &Text,
    input: &str,
    style: &Style,
    max_width: f32,
    runs: &[RunSpec],
    line_height: f32,
    indent_step: f32,
) -> Vec<VisualLine> {
    let fallback = [RunSpec::plain(input.len(), *style)];
    let valid = runs.last().is_some_and(|r| r.end == input.len())
        && runs
            .iter()
            .all(|r| r.end > 0 && input.is_char_boundary(r.end))
        && runs.windows(2).all(|pair| pair[0].end < pair[1].end);
    let runs: &[RunSpec] = if valid { runs } else { &fallback };

    let runs = align_run_ends(input, runs);
    let raw_runs: Vec<(usize, Style)> = runs.iter().map(|r| (r.end, r.style)).collect();
    let hints = wrap_styled(text, input, style, max_width, &raw_runs);
    let mut starts = hints.iter().map(|l| l.lo).peekable();
    let mut lines = Vec::with_capacity(hints.len());
    let mut top = 0.0f32;

    // Native hints omit leading and trailing spaces and know nothing about
    // inline padding. Emit one row, returning the actual next editable byte.
    let mut emit = |lo: usize, hi: usize, mut x: f32| {
        let mut pieces: Vec<LineRun> = Vec::new();
        let (mut asc, mut desc) = (0.0f32, 0.0f32);
        let mut at = lo;
        let first = runs.partition_point(|r| r.end <= lo);
        let mut prev_had_pad_r = false;

        for (index, spec) in runs.iter().enumerate().skip(first) {
            if at >= hi {
                break;
            }
            if spec.end == at {
                continue;
            }
            let run_start = if index == 0 { 0 } else { runs[index - 1].end };
            let mut next = hi.min(spec.end);
            let pad_l = if at == run_start { spec.pad_l } else { 0.0 };

            // Preserve the shaper's script context across adjacent styles.
            let spacing = pieces
                .last()
                .filter(|_| !prev_had_pad_r && pad_l == 0.)
                .map_or(0., |prev| {
                    text.spacing(
                        &input[lo..next],
                        at - lo,
                        style.size_px,
                        [prev.style.family, spec.style.family],
                    )
                });

            let budget = max_width - x;
            let limit = (max_width > 0.0).then_some(budget + 0.5);
            let (len, mut metrics) = measure_candidate(&input[at..next], limit, |candidate| {
                text.measure(candidate, &spec.style)
            });
            next = at + len;
            let mut pad_r = if next == spec.end { spec.pad_r } else { 0.0 };
            let total_w = spacing + pad_l + metrics.width + pad_r;

            if max_width > 0.0 && total_w > budget + 0.5 {
                // When the whole segment fits without `pad_r` yet overflows
                // once `pad_r` is added, reserve `pad_r` too so padded pills
                // never poke past `max_width`.
                let avail_text = (budget - spacing - pad_l).max(0.0);
                let fit =
                    fit_prefix_binary(text, &input[at..next], &spec.style, avail_text, at == lo);
                let fit = if fit == next - at && pad_r > 0.0 {
                    let tighter = (avail_text - pad_r).max(0.0);
                    fit_prefix_binary(text, &input[at..next], &spec.style, tighter, at == lo)
                } else {
                    fit
                };
                if fit == 0 {
                    break;
                }
                next = at + fit;
                pad_r = if next == spec.end { spec.pad_r } else { 0.0 };
                metrics = text.measure(&input[at..next], &spec.style);
            }

            x += spacing;
            let box_x = x;
            let glyph_x = box_x + pad_l;
            let box_w = pad_l + metrics.width + pad_r;
            let edit = XRange {
                x0: glyph_x - spacing * 0.5,
                x1: glyph_x + metrics.width,
            };
            if spacing > 0.0 {
                pieces.last_mut().expect("gap between two pieces").edit.x1 = edit.x0;
            }

            pieces.push(LineRun {
                style_index: index,
                style: spec.style,
                bytes: at..next,
                x: glyph_x,
                box_x,
                box_w,
                metrics,
                edit,
            });

            x = box_x + box_w;
            asc = asc.max(metrics.baseline);
            desc = desc.max(metrics.height - metrics.baseline);
            prev_had_pad_r = pad_r > 0.0;
            at = next;
            if next < spec.end {
                break;
            }
        }

        let height = line_height.max(asc + desc);
        lines.push(VisualLine {
            lo,
            hi: at,
            top,
            height,
            baseline: asc + (height - asc - desc) * 0.5,
            pieces,
        });
        top += height;
        debug_assert!(at > lo || lo == hi);
        at
    };

    let mut logical_start = 0;
    let mut emit_logical = |start: usize, end: usize| {
        let indent = if indent_step > 0. && max_width > 0. {
            let line = &input[start..end];
            let ws = line.len() - line.trim_start_matches([' ', '\t']).len();
            let leading = if ws > 0 {
                text.measure(&line[..ws], style).width
            } else {
                0.
            };
            (leading + indent_step).min(max_width / 3.)
        } else {
            0.
        };
        let code = indent > 0.;
        let mut lo = start;
        while let Some(at) = starts.next_if(|&i| i < end) {
            if !usable_break(input, lo, at, code) {
                continue;
            }
            if !code {
                lo = emit(lo, at, 0.);
                continue;
            }
            let cut = |lo, at| {
                code_break(&input[..end], lo, at, |option| {
                    text.measure(option, style).width <= max_width - indent
                })
            };
            lo = emit(lo, cut(lo, at), 0.);
            // Continuations have a narrower budget. Reuse their native
            // hints until we move a break. Bound the lookahead so a long
            // list of options never reshapes the whole tail per adjustment.
            'continuation: while lo < end {
                let base = lo;
                let (limit, suffix) = continuation_window(input, &hints, &raw_runs, base..end);
                for hint in wrap_styled(
                    text,
                    &input[base..limit],
                    style,
                    max_width - indent,
                    &suffix,
                ) {
                    let at = base + hint.lo;
                    if usable_break(input, lo, at, true) {
                        lo = emit(lo, cut(lo, at), indent);
                        if lo < at {
                            continue 'continuation;
                        }
                    }
                }
                if limit == end || lo == base {
                    break;
                }
            }
            while starts.next_if(|&i| i < end).is_some() {}
            break;
        }
        loop {
            lo = emit(lo, end, if lo == start { 0. } else { indent });
            if lo >= end {
                break;
            }
        }
    };
    for (at, g) in input.grapheme_indices(true) {
        if matches!(
            g,
            "\n" | "\r" | "\r\n" | "\u{000b}" | "\u{000c}" | "\u{0085}" | "\u{2028}" | "\u{2029}"
        ) {
            emit_logical(logical_start, at);
            logical_start = at + g.len();
        }
    }
    emit_logical(logical_start, input.len());
    lines
}

/// Clip native hints and rebase style spans together. Use the original
/// rows only to bound work, then ask the shaper for the narrower breaks.
fn continuation_window(
    input: &str,
    hints: &[WrappedLine],
    raw_runs: &[(usize, Style)],
    remaining: std::ops::Range<usize>,
) -> (usize, Vec<(usize, Style)>) {
    const LOOKAHEAD_ROWS: usize = 8;
    let (base, end) = (remaining.start, remaining.end);
    let first = hints.partition_point(|h| h.lo <= base);
    let limit = hints[first..]
        .iter()
        .skip(LOOKAHEAD_ROWS - 1)
        .map(|h| h.lo)
        .take_while(|&i| i < end)
        .find(|&i| is_grapheme_break(input, i))
        .unwrap_or(end);
    let first_run = raw_runs.partition_point(|&(stop, _)| stop <= base);
    let mut suffix = Vec::new();
    for &(stop, st) in &raw_runs[first_run..] {
        suffix.push((stop.min(limit) - base, st));
        if stop >= limit {
            break;
        }
    }
    (limit, suffix)
}

fn is_grapheme_break(input: &str, at: usize) -> bool {
    unicode_segmentation::GraphemeCursor::new(at, input.len(), true)
        .is_boundary(input, 0)
        .unwrap_or(false)
}

fn usable_break(input: &str, lo: usize, at: usize, code: bool) -> bool {
    if at <= lo || !is_grapheme_break(input, at) {
        return false;
    }
    let row = input[lo..at].trim_start();
    // A very long option can leave the prefix alone on a fresh row.
    // Skip that hint so the grapheme fitter can fill the available width.
    if code && matches!(row, "-" | "--") {
        return !input
            .as_bytes()
            .get(at)
            .is_some_and(u8::is_ascii_alphanumeric);
    }
    !row.is_empty()
}

/// A syntax token can end inside a combining sequence. The cluster belongs
/// to the style of its first character. Keep empty spans so retained piece
/// indices still address the caller's original styles.
fn align_run_ends<'a>(input: &str, runs: &'a [RunSpec]) -> Cow<'a, [RunSpec]> {
    if runs.iter().all(|run| is_grapheme_break(input, run.end)) {
        return Cow::Borrowed(runs);
    }
    let mut aligned = runs.to_vec();
    let mut ends = input
        .grapheme_indices(true)
        .map(|(i, g)| i + g.len())
        .peekable();
    for run in &mut aligned {
        while ends.next_if(|&i| i < run.end).is_some() {}
        run.end = ends.peek().copied().unwrap_or(input.len());
    }
    Cow::Owned(aligned)
}

/// UAX #14 allows breaks after hyphens. Keep an option with its name if it
/// fits on the next row. For overlong options at least keep the prefix.
fn code_break(input: &str, lo: usize, at: usize, fits: impl FnOnce(&str) -> bool) -> usize {
    let row = &input[lo..at];
    let Some(space) = row.rfind([' ', '\t']) else {
        return at;
    };
    let start = lo + space + 1;
    if start == at || !input[start..at].starts_with('-') || row[..space].trim().is_empty() {
        return at;
    }
    let token = input[start..].split_whitespace().next().unwrap_or_default();
    let name = token.strip_prefix("--").unwrap_or(&token[1..]);
    if !name
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
    {
        return at;
    }
    if token.len() > at - start && (matches!(&input[start..at], "-" | "--") || fits(token)) {
        return start;
    }
    at
}

/// Native wrapping can omit all hints for whitespace. Measuring the entire
/// remaining suffix on each row would then shape a quadratic number of bytes.
/// Stop on the first overflowing prefix, extending by whole graphemes. The
/// exact fitter still decides the final cut (including punctuation and pads).
fn measure_candidate(
    segment: &str,
    limit: Option<f32>,
    mut measure: impl FnMut(&str) -> Metrics,
) -> (usize, Metrics) {
    const FIRST: usize = 64;
    if let Some(limit) = limit.filter(|_| segment.len() > FIRST) {
        let mut graphemes = segment.grapheme_indices(true);
        let mut step = FIRST;
        while let Some((i, g)) = graphemes.nth(step - 1) {
            let end = i + g.len();
            let metrics = measure(&segment[..end]);
            if end == segment.len() || metrics.width > limit {
                return (end, metrics);
            }
            step = step.saturating_mul(2);
        }
    }
    (segment.len(), measure(segment))
}

/// Find the longest grapheme-aligned prefix of `segment` fitting within
/// `budget` using $O(\log G)$ binary search, backing off to a clean word or CJK
/// break opportunity when one exists so indented lines do not chop words in
/// half.
fn fit_prefix_binary(
    text: &Text,
    segment: &str,
    style: &Style,
    budget: f32,
    must_advance: bool,
) -> usize {
    let ends: Vec<usize> = segment
        .grapheme_indices(true)
        .map(|(i, g)| i + g.len())
        .collect();
    if ends.is_empty() {
        return 0;
    }

    // Binary search for the largest count `k` (1..=ends.len()) whose prefix
    // width <= budget.
    let mut lo = 0usize;
    let mut hi = ends.len();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let w = text.measure(&segment[..ends[mid - 1]], style).width;
        if w <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }

    if lo == 0 {
        return if must_advance { ends[0] } else { 0 };
    }
    if lo == ends.len() {
        return segment.len();
    }

    let raw_fit = ends[lo - 1];
    // Prefer backing off to the last whitespace or CJK boundary inside
    // `segment[..raw_fit]` so normal Latin words are not split mid-word when
    // leading indentation causes a line to overflow slightly.
    if let Some(word_break) = last_clean_break(segment, raw_fit) {
        if word_break > 0 {
            return word_break;
        }
    }
    raw_fit
}

/// Find the rightmost clean break boundary (after whitespace, or around CJK
/// respecting kinsoku no-start / no-end punctuation) strictly inside `0..=limit`
/// of `segment`.
fn last_clean_break(segment: &str, limit: usize) -> Option<usize> {
    let prefix = &segment[..limit];
    let next_char = segment[limit..].chars().next()?;
    let prev_char = prefix.graphemes(true).next_back()?.chars().next()?;

    let legal_here = |prev: char, next: char| -> bool {
        if is_kinsoku_no_start(next) || is_kinsoku_no_end(prev) {
            return false;
        }
        next.is_whitespace() || prev.is_whitespace() || is_cjk_script(next) || is_cjk_script(prev)
    };

    if legal_here(prev_char, next_char) {
        return Some(limit);
    }

    // Walk backwards to find the rightmost legal break opportunity.
    let mut following = next_char;
    for (i, cluster) in prefix.grapheme_indices(true).rev() {
        let ch = cluster.chars().next()?;
        let cut = i + cluster.len();
        if cut < limit && legal_here(ch, following) {
            if !prefix[..cut].trim().is_empty() {
                return Some(cut);
            }
            return None;
        }
        following = ch;
    }
    None
}

fn is_kinsoku_no_start(ch: char) -> bool {
    matches!(
        ch,
        '〉' | '》'
            | '」'
            | '』'
            | '】'
            | '〕'
            | '〗'
            | '〙'
            | '〟'
            | '）'
            | '］'
            | '｝'
            | '｠'
            | '、'
            | '。'
            | '，'
            | '．'
            | '：'
            | '；'
            | '！'
            | '？'
            | '.'
            | ','
            | ';'
            | ':'
            | '!'
            | '?'
            | ')'
            | ']'
            | '}'
    )
}

fn is_kinsoku_no_end(ch: char) -> bool {
    matches!(
        ch,
        '〈' | '《'
            | '「'
            | '『'
            | '【'
            | '〔'
            | '〖'
            | '〚'
            | '〝'
            | '（'
            | '［'
            | '｛'
            | '｟'
            | '('
            | '['
            | '{'
    )
}

fn is_cjk_ideograph(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2EBEF
    )
}

fn is_cjk_script(ch: char) -> bool {
    is_cjk_ideograph(ch)
        || matches!(
            ch as u32,
            0x2E80..=0x2FDF | 0x3000..=0x303F | 0xFF00..=0xFFEF | 0x1F300..=0x1FAFF
        )
}

/// Partition the paragraph at UTF-8 byte ends and delegate UAX#14 wrapping to
/// `optics_text_paragraph_layout`.
fn wrap_styled(
    text: &Text,
    input: &str,
    style: &Style,
    max_width: f32,
    runs: &[(usize, Style)],
) -> Vec<WrappedLine> {
    if input.is_empty() {
        return vec![WrappedLine {
            lo: 0,
            hi: 0,
            metrics: text.measure("", style),
        }];
    }

    let raw = |st: &Style| optics_text::sys::optics_text_style {
        size_px: st.size_px,
        weight: st.weight,
        color: st.color,
        family: st.family,
        italic: st.italic,
    };
    let raw_style = raw(style);
    let spans: Vec<_> = runs
        .iter()
        .map(|(end, st)| optics_text::sys::optics_text_span {
            byte_end: *end,
            style: raw(st),
        })
        .collect();
    let budget = if max_width.is_finite() && max_width > 0.0 {
        max_width
    } else {
        0.0
    };
    let para_opts = optics_text::sys::optics_text_paragraph_opts {
        utf8: input.as_ptr() as *const std::os::raw::c_char,
        len: input.len(),
        style: &raw_style,
        max_width: budget,
        line_height: 0.0,
        line_gap: 0.0,
        align: optics_text::sys::optics_text_align::OPTICS_TEXT_ALIGN_START,
        max_lines: 0,
        overflow: optics_text::sys::optics_text_overflow::OPTICS_TEXT_OVERFLOW_CLIP,
        spans: if spans.is_empty() {
            std::ptr::null()
        } else {
            spans.as_ptr()
        },
        span_count: spans.len() as u32,
    };

    const STACK_CAP: usize = 32;
    let zero_line = optics_text::sys::optics_text_line {
        byte_start: 0,
        byte_end: 0,
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
        baseline: 0.0,
        ellipsized: false,
        first_run: 0,
        run_count: 0,
    };
    let mut stack_buf = [zero_line; STACK_CAP];
    let mut layout_opts = optics_text::sys::optics_text_paragraph_layout_opts {
        paragraph: para_opts,
        lines: stack_buf.as_mut_ptr(),
        line_capacity: STACK_CAP as u32,
        runs: std::ptr::null_mut(),
        run_capacity: 0,
    };
    // SAFETY: zero-initialised POD out-struct filled by `optics_text_paragraph_layout`.
    let mut para: optics_text::sys::optics_text_paragraph = unsafe { std::mem::zeroed() };
    // SAFETY: `text.as_raw()` is live; `input`, `raw_style`, and `stack_buf` outlive the call.
    let rc = unsafe {
        optics_text::sys::optics_text_paragraph_layout(text.as_raw(), &layout_opts, &mut para)
    };
    if rc != optics_text::sys::optics_gfx_result::OPTICS_GFX_OK {
        return vec![WrappedLine {
            lo: 0,
            hi: input.len(),
            metrics: text.measure(input, style),
        }];
    }

    let to_wrapped = |l: &optics_text::sys::optics_text_line| WrappedLine {
        lo: l.byte_start,
        hi: l.byte_end,
        metrics: Metrics {
            width: l.width,
            height: l.height,
            baseline: l.baseline,
        },
    };

    if para.total_lines == 0 {
        return vec![WrappedLine {
            lo: 0,
            hi: 0,
            metrics: text.measure("", style),
        }];
    }

    if para.total_lines <= STACK_CAP as u32 {
        return stack_buf[..para.line_count as usize]
            .iter()
            .map(to_wrapped)
            .collect();
    }

    let mut heap_buf = vec![zero_line; para.total_lines as usize];
    layout_opts.lines = heap_buf.as_mut_ptr();
    layout_opts.line_capacity = heap_buf.len() as u32;
    let rc = unsafe {
        optics_text::sys::optics_text_paragraph_layout(text.as_raw(), &layout_opts, &mut para)
    };
    if rc != optics_text::sys::optics_gfx_result::OPTICS_GFX_OK {
        return vec![WrappedLine {
            lo: 0,
            hi: input.len(),
            metrics: text.measure(input, style),
        }];
    }
    heap_buf[..para.line_count as usize]
        .iter()
        .map(to_wrapped)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Option<Text> {
        Text::measure_only().ok()
    }

    fn style() -> Style {
        Style::new(17.0, 0xFFFFFFFF)
    }

    #[test]
    fn hanging_indent_is_visual_bounded_and_resets_at_newlines() {
        let text = Text::measure_only().unwrap();
        let st = style().with_family(optics_text::Family::OPTICS_TEXT_FAMILY_MONO);
        let cell = text.measure(" ", &st).width;
        let input = "  client connect --profile default --verbose alpha beta gamma delta\r\nnext\n        xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n";
        let specs = [RunSpec::plain(17, st), RunSpec::plain(input.len(), st)];
        let lines = wrap_code_runs(&text, input, &st, cell * 20., &specs, 26.);
        let mut restored = String::new();
        for line in &lines {
            let hard = line.lo == 0 || input[..line.lo].ends_with('\n');
            if !hard {
                assert!(!input[..line.lo].ends_with(" --"));
            }
            if let Some(piece) = line.pieces.first() {
                let expected = if hard {
                    0.
                } else if line.lo < input.find('\r').unwrap() {
                    cell * 4.
                } else {
                    cell * 20. / 3.
                };
                assert!((piece.x - expected).abs() < 0.1, "{line:?}");
                assert!(
                    line.pieces
                        .iter()
                        .all(|p| p.box_x + p.box_w <= cell * 20. + 0.51)
                );
            }
            let gap = &input[restored.len()..line.lo];
            assert!(matches!(gap, "" | "\r\n" | "\n"));
            restored.push_str(gap);
            for piece in &line.pieces {
                restored.push_str(&input[piece.bytes.clone()]);
            }
        }
        assert_eq!(restored, input);
        assert!(lines.len() >= 7);
        assert_eq!(lines.last().unwrap().lo, input.len());

        // Multiple consecutive `--flag` tokens across continuation rows must
        // keep every option prefix attached without creating short orphan rows.
        let flags = "cmd alpha --first-opt 12345 --second-opt 67890 --third-opt zzzz";
        let flag_lines = wrap_code_runs(&text, flags, &st, cell * 18., &[], 26.);
        for line in &flag_lines {
            if line.lo > 0 {
                assert!(
                    !flags[..line.lo].ends_with(" --") && !flags[..line.lo].ends_with(" -"),
                    "option prefix split across break: {:?}",
                    &flags[..line.lo]
                );
            }
        }
        let rejoined: String = flag_lines
            .iter()
            .flat_map(|l| l.pieces.iter().map(|p| &flags[p.bytes.clone()]))
            .collect();
        assert_eq!(rejoined, flags);
    }

    #[test]
    fn code_prefers_a_whole_option_on_the_next_row_across_scales() {
        let text = Text::measure_only().unwrap();
        let st = Style::new(14., 0).with_family(optics_text::Family::OPTICS_TEXT_FAMILY_MONO);
        let input = "shell command --output-format";
        for scale in [1., 1.25, 1.5, 2.] {
            text.set_scale(scale);
            let width = text.measure("shell command --output-", &st).width + 0.5;
            let lines = wrap_code_runs(&text, input, &st, width, &[], 21.);
            assert_eq!(lines.len(), 2);
            assert_eq!(&input[lines[0].lo..lines[0].hi], "shell command ");
            assert_eq!(&input[lines[1].lo..lines[1].hi], "--output-format");
            let last = lines[1].pieces.last().unwrap();
            assert!(last.box_x + last.box_w <= width + 0.5);
        }
    }

    #[test]
    fn repeated_options_do_not_leave_orphans_or_drop_whitespace() {
        let text = Text::measure_only().unwrap();
        let st = style().with_family(optics_text::Family::OPTICS_TEXT_FAMILY_MONO);
        let input = "run --long-option ".repeat(40);
        let width = text.measure("                       ", &st).width;
        let lines = wrap_code_runs(&text, &input, &st, width, &[], 26.);
        let mut restored = String::new();
        for line in &lines {
            let row = &input[line.lo..line.hi];
            assert!(!row.trim().is_empty());
            assert!(!row.ends_with('-') && !row.starts_with("option"), "{row:?}");
            assert_eq!(line.lo, restored.len());
            restored.push_str(row);
        }
        assert_eq!(restored, input);
    }

    #[test]
    fn an_overlong_option_does_not_strand_its_prefix_on_a_row() {
        let text = Text::measure_only().unwrap();
        let st = style().with_family(optics_text::Family::OPTICS_TEXT_FAMILY_MONO);
        let input = "command --verylongoptionthatdoesnotfit next";
        for cells in [10, 14, 20] {
            let width = text.measure(" ", &st).width * cells as f32;
            let lines = wrap_code_runs(&text, input, &st, width, &[], 26.);
            let option = &input[lines[1].lo..lines[1].hi];
            assert!(option.starts_with("--very"), "{option:?}");
            assert!(lines.windows(2).all(|pair| pair[0].hi == pair[1].lo));
            assert_eq!(lines.last().unwrap().hi, input.len());
        }
    }

    #[test]
    fn hanging_space_at_a_native_break_flows_into_the_next_row() {
        let text = Text::measure_only().unwrap();
        let st = style().with_family(optics_text::Family::OPTICS_TEXT_FAMILY_MONO);
        let input = "alpha beta xy";
        let width = text.measure("alpha beta", &st).width + 0.1;
        for wrap in [wrap_code_runs, wrap_editable_runs] {
            let lines = wrap(&text, input, &st, width, &[], 26.);
            assert_eq!(lines.len(), 2);
            assert_eq!(lines[0].hi, lines[1].lo);
            assert_eq!(&input[lines[1].lo..lines[1].hi], " xy");
        }
    }

    #[test]
    fn styled_clusters_remain_whole_even_on_narrow_rows() {
        let text = Text::measure_only().unwrap();
        let st = style();
        let input = "a你\u{fe00}tool 👩‍💻 end";
        let runs: Vec<_> = input
            .char_indices()
            .map(|(i, c)| RunSpec::plain(i + c.len_utf8(), st))
            .collect();
        for wrap in [wrap_code_runs, wrap_editable_runs] {
            for width in [1., 42., 200.] {
                let lines = wrap(&text, input, &st, width, &runs, 26.);
                let mut restored = String::new();
                for piece in lines.iter().flat_map(|line| &line.pieces) {
                    assert_eq!(piece.bytes.start, restored.len());
                    assert!(is_grapheme_break(input, piece.bytes.end));
                    assert_eq!(piece.style_index, restored.chars().count());
                    restored.push_str(&input[piece.bytes.clone()]);
                }
                assert_eq!(restored, input);
            }
        }
        let limit = input.find("ol").unwrap();
        assert_eq!(last_clean_break(input, limit), input.find("tool"));
    }

    #[test]
    fn editable_lines_preserve_whitespace_and_final_empty_lines() {
        let Some(text) = engine() else { return };
        let st = style();
        let input = "   leading\n                               \n\nend  \n";
        let lines = wrap_editable(&text, input, &st, 70., &[], 26.);
        assert_eq!(lines.last().unwrap().lo, input.len());
        let mut restored = String::new();
        for line in &lines {
            if restored.len() < line.lo {
                restored.push('\n');
            }
            assert_eq!(restored.len(), line.lo);
            restored.push_str(&input[line.lo..line.hi]);
            assert!(line.pieces.iter().all(|p| p.box_x + p.box_w <= 80.));
        }
        assert_eq!(restored, input);
    }

    #[test]
    fn padded_runs_reserve_non_overlapping_pill_boxes() {
        let Some(text) = engine() else { return };
        let st = style();
        let input = "fooCODEbar";
        let runs = [
            RunSpec::plain(3, st),
            RunSpec::padded(7, st, 4.0),
            RunSpec::plain(10, st),
        ];
        let lines = wrap_editable_runs(&text, input, &st, 500.0, &runs, 26.0);
        assert_eq!(lines.len(), 1);
        let p = &lines[0].pieces;
        assert_eq!(p.len(), 3);
        // The padded code run's box starts right at the previous run's right edge,
        // its glyphs sit 4px inside the box, and the following run starts after `pad_r`.
        assert!((p[1].box_x - (p[0].box_x + p[0].box_w)).abs() < 0.01);
        assert!((p[1].x - (p[1].box_x + 4.0)).abs() < 0.01);
        assert!((p[1].box_w - (p[1].metrics.width + 8.0)).abs() < 0.01);
        assert!((p[2].box_x - (p[1].box_x + p[1].box_w)).abs() < 0.01);
    }

    #[test]
    fn styled_mixed_text_shares_insertion_and_selection_boundaries() {
        let text = Text::measure_only().unwrap();
        let st = style();
        let input = "sfa题库é";
        let runs = [
            RunSpec::plain(3, st),
            RunSpec::plain(9, st.with_weight(700.)),
            RunSpec::plain(input.len(), st),
        ];
        for scale in [1., 1.25, 1.5, 2.] {
            text.set_scale(scale);
            let lines = wrap_editable_runs(&text, input, &st, 500., &runs, 26.);
            let line = &lines[0];
            assert_eq!(line.pieces.len(), 3);
            for pair in line.pieces.windows(2) {
                let (left, right) = (&pair[0], &pair[1]);
                let end = left.x + left.metrics.width;
                let mid = (end + right.x) * 0.5;
                let at = right.bytes.start;
                assert!((right.x - end - st.size_px * 0.25).abs() < 0.01);
                assert!((line.caret_x(&text, input, at) - mid).abs() < 0.01);
                assert_eq!(line.caret_byte(&text, input, mid), at);
                let origin = 23.375;
                let ink = line.caret_ink(&text, input, at, origin);
                let prev = &input[left.bytes.clone()];
                let next = &input[right.bytes.clone()];
                assert_eq!(
                    ink.left.unwrap(),
                    text.caret_ink(prev, prev.len(), &left.style, origin + left.x)
                        .left
                        .unwrap()
                );
                assert_eq!(
                    ink.right.unwrap(),
                    text.caret_ink(next, 0, &right.style, origin + right.x)
                        .right
                        .unwrap()
                );
                let before = left.selection_ranges(&text, input, 0, at);
                let after = right.selection_ranges(&text, input, at, input.len());
                assert!((before[0].x1 - mid).abs() < 0.01);
                assert_eq!(before[0].x1, after[0].x0);
            }
            // Hits change sides halfway between consecutive insertion stops,
            // including the two stops bordering each moved run edge.
            for (i, g) in input.grapheme_indices(true) {
                let j = i + g.len();
                let mid = (line.caret_x(&text, input, i) + line.caret_x(&text, input, j)) * 0.5;
                assert_eq!(line.caret_byte(&text, input, mid - 0.05), i);
                assert_eq!(line.caret_byte(&text, input, mid + 0.05), j);
            }
        }
    }

    #[test]
    fn styled_spaces_padding_and_soft_wraps_have_no_automatic_gap() {
        let text = Text::measure_only().unwrap();
        let st = style();
        for (input, split) in [("a 题", 1), ("a 题", 2), ("题\u{3000}a", 6)] {
            let runs = [RunSpec::plain(split, st), RunSpec::plain(input.len(), st)];
            let lines = wrap_editable_runs(&text, input, &st, 500., &runs, 26.);
            let line = &lines[0];
            let edge = line.pieces[0].metrics.width;
            assert_eq!(line.pieces[1].x, edge);
            assert_eq!(line.caret_x(&text, input, split), edge);
            for (i, _) in input.grapheme_indices(true) {
                let x = line.caret_x(&text, input, i);
                assert_eq!(line.caret_byte(&text, input, x), i);
            }
        }
        let input = "a题b";
        let mut runs = [
            RunSpec::plain(1, st),
            RunSpec::padded(4, st, 4.),
            RunSpec::plain(5, st),
        ];
        let lines = wrap_editable_runs(&text, input, &st, 500., &runs, 26.);
        let line = &lines[0];
        let pill = &line.pieces[1];
        for at in [0, 1, 4, input.len()] {
            assert_eq!(line.caret_ink(&text, input, at, 10.), InkEdges::default());
        }
        assert_eq!(line.caret_x(&text, input, 1), pill.x);
        assert_eq!(line.caret_x(&text, input, 4), pill.box_x + pill.box_w);
        let rect = pill.selection_ranges(&text, input, 0, input.len())[0];
        assert_eq!((rect.x0, rect.x1), (pill.x, pill.x + pill.metrics.width));

        runs[1] = RunSpec::plain(4, st);
        let lines = wrap_editable_runs(&text, input, &st, 1., &runs, 26.);
        assert_eq!(lines.len(), 3);
        for line in lines {
            assert_eq!(line.caret_x(&text, input, line.lo), 0.);
            assert_eq!(
                line.caret_x(&text, input, line.hi),
                line.pieces[0].metrics.width
            );
        }
    }

    #[test]
    fn indented_overflow_breaks_at_word_boundary_instead_of_chopping_word() {
        let Some(text) = engine() else { return };
        let st = style();
        let input = "        alpha beta gamma";
        let w_alpha_beta = text.measure("        alpha beta", &st).width;
        // Width fits `"        alpha beta"` with margin, but not `"gamma"`.
        let lines = wrap_editable(&text, input, &st, w_alpha_beta + 4.0, &[], 26.0);
        assert!(lines.len() >= 2);
        let first = &input[lines[0].lo..lines[0].hi];
        assert!(
            !first.ends_with("gam") && !first.ends_with("ga") && !first.ends_with("g"),
            "word should not be split mid-word: {first:?}"
        );
    }

    #[test]
    fn overflow_backoff_respects_kinsoku_punctuation_and_pad_r() {
        let Some(text) = engine() else { return };
        let st = style();
        // Force overflow on a padded code run right at `max_width`: `pad_r`
        // must not push `box_x + box_w` past `max_width`.
        let input = "aaaBBB";
        let w_aaa = text.measure("aaa", &st).width;
        let w_bbb = text.measure("BBB", &st).width;
        let runs = [RunSpec::plain(3, st), RunSpec::padded(6, st, 6.0)];
        let budget = w_aaa + 6.0 + w_bbb + 2.0; // fits without pad_r, overflows with pad_r=6
        let lines = wrap_editable_runs(&text, input, &st, budget, &runs, 26.0);
        assert_eq!(
            lines.len(),
            2,
            "padded run must wrap instead of overflowing by pad_r"
        );

        // Indented CJK overflow must not strand `。` at the start of line 2.
        let cjk = "        你好世界。下一句";
        let w_before_period = text.measure("        你好世界", &st).width;
        let cjk_lines = wrap_editable(&text, cjk, &st, w_before_period + 1.0, &[], 26.0);
        assert!(cjk_lines.len() >= 2);
        let second_first = cjk[cjk_lines[1].lo..].chars().next();
        assert_ne!(second_first, Some('。'));
    }

    #[test]
    fn wrap_paragraph_handles_empty_hard_breaks_and_long_paragraphs() {
        let Some(engine) = engine() else { return };
        let st = style();

        let empty = wrap_paragraph(&engine, "", &st, 200.0);
        assert_eq!(empty.len(), 1);
        assert_eq!((empty[0].lo, empty[0].hi), (0, 0));

        let hard = wrap_paragraph(&engine, "a\n\nb", &st, 1000.0);
        assert_eq!(hard.len(), 3);
        assert_eq!((hard[0].lo, hard[0].hi), (0, 1));
        assert_eq!(hard[1].lo, hard[1].hi);
        assert_eq!((hard[2].lo, hard[2].hi), (3, 4));

        // > 32 lines exercises the heap re-query path (beyond STACK_CAP).
        let many = (0..45)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let many_lines = wrap_paragraph(&engine, &many, &st, 1000.0);
        assert_eq!(many_lines.len(), 45);
    }

    #[test]
    fn shaper_compresses_fullwidth_brackets() {
        let Some(engine) = engine() else { return };
        let st = style();
        let one = engine.measure("你", &st).width;
        assert!(one > 0.0);
        let w = engine.measure("（你）", &st).width;
        assert!(w < 2.8 * one && w > 1.6 * one);
        let ww = engine.measure("（）", &st).width;
        assert!((ww - one).abs() < 0.4 * one);
    }
    #[test]
    fn long_whitespace_rows_bound_the_shaping_window_and_preserve_every_stop() {
        let text = Text::measure_only().unwrap();
        let st = style();
        let input = " ".repeat(4_096);
        let width = text.measure("                    ", &st).width;
        let rows = wrap_editable(&text, &input, &st, width, &[], 24.);
        assert!(rows.len() > 100);
        let mut measured = 0;
        let mut next = 0;
        for row in rows {
            assert_eq!(row.lo, next);
            let (window, _) = measure_candidate(&input[row.lo..], Some(width + 0.5), |candidate| {
                measured += candidate.len();
                text.measure(candidate, &st)
            });
            assert!(row.hi > row.lo && row.hi <= row.lo + window);
            next = row.hi;
        }
        assert_eq!(next, input.len());
        assert!(measured <= 8 * input.len(), "{measured} candidate bytes");
    }

    #[test]
    fn shaping_window_respects_whole_clusters_and_unbounded_layout() {
        let text = Text::measure_only().unwrap();
        let st = style();
        let input = format!("{}👩‍💻{}", "a".repeat(63), "e\u{301}".repeat(256));
        let mut calls = 0;
        let (length, _) = measure_candidate(&input, Some(1.), |s| {
            calls += 1;
            text.measure(s, &st)
        });
        assert_eq!(calls, 1);
        assert!(input[..length].ends_with("👩‍💻"));
        for limit in [None, Some(f32::MAX)] {
            let (end, _) = measure_candidate(&input, limit, |s| {
                assert!(is_grapheme_break(&input, s.len()));
                text.measure(s, &st)
            });
            assert_eq!(end, input.len());
        }
    }
}
