//! Block-tier structure derivation.
//!
//! A block is exactly its source text: indentation, marker, content and any
//! closing fence all live as ordinary bytes. [`shape`] is the block-tier
//! counterpart of [`crate::span::scan`] — a pure function of the text that
//! reports the structure the bytes currently spell out.
//!
//! This is the same algebra as the inline tier, one level up:
//!
//! | tier | scan | structure | integrity |
//! |---|---|---|---|
//! | inline | [`crate::span::scan`] | `Span { open, inner, close }` | balanced pair, else literal |
//! | block | [`shape`] | `BlockShape { indent, marker, content, close }` | complete marker, else paragraph |
//!
//! Derivation order matches CommonMark's own two phases: the block marker is
//! resolved from the line start *before* any inline scanning, so `* item` is a
//! bullet while `*a*` is italic, and inline spans are computed over
//! [`BlockShape::content`] — never across the marker.

use std::ops::Range;

use crate::model::BlockKind;

/// A block's derived structure. Every range indexes the block's own text;
/// nothing here is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockShape {
    pub kind: BlockKind,
    /// Nesting level, derived from leading whitespace width. `0` is flush left.
    pub indent: u8,
    /// The leading whitespace itself (scaffolding; empty at level 0).
    pub indent_range: Range<usize>,
    /// The marker: `- `, `+ `, `* `, `12. `, `> `, `#… `, `- [x] `, or the
    /// opening fence. Empty for a plain paragraph.
    pub marker: Range<usize>,
    /// The typed/styled content of the block.
    pub content: Range<usize>,
    /// A fenced container's closing fence, when present.
    pub close: Option<Range<usize>>,
    /// A fence's info string — the language, verbatim
    /// (`[INV-BLOCK-08]`). Empty for fences without one.
    pub info: Range<usize>,
    /// True for fenced containers (code), whose content is never inline-scanned.
    pub literal: bool,
}

impl Default for BlockShape {
    fn default() -> Self {
        BlockShape::paragraph(0)
    }
}

impl BlockShape {
    /// A plain paragraph: no indent, no marker, all text content.
    pub fn paragraph(len: usize) -> Self {
        Self {
            kind: BlockKind::Paragraph,
            indent: 0,
            indent_range: 0..0,
            marker: 0..0,
            content: 0..len,
            close: None,
            info: 0..0,
            literal: false,
        }
    }

    /// The fence's language as written, trimmed (empty when absent).
    pub fn language<'a>(&self, text: &'a str) -> &'a str {
        text.get(self.info.clone()).unwrap_or("").trim()
    }

    /// The marker's text (`- `, `## `, ```` ```rust ````), as written.
    pub fn marker_text<'a>(&self, text: &'a str) -> &'a str {
        text.get(self.marker.clone()).unwrap_or("")
    }

    /// The block's **head**: leading whitespace plus marker, as one range
    /// anchored at the block start.
    ///
    /// The head is the block-tier atom — it is touched, revealed, concealed and
    /// scaffolded by exactly the rules an inline delimiter pair obeys. For a
    /// marker-less paragraph the head is empty, and the leading whitespace is
    /// ordinary text rather than scaffolding.
    ///
    /// A fenced container's head is its whole **opening line**: the fence, its
    /// info string and the newline that ends the line. The info string is part
    /// of the fence's identity (`[INV-BLOCK-08]`), and the newline belongs to the
    /// fence rather than to the body, so neither may leak into the content.
    pub fn head(&self) -> Range<usize> {
        if self.marker.is_empty() {
            return 0..0;
        }
        if self.literal {
            return self.indent_range.start..self.content.start;
        }
        self.indent_range.start..self.marker.end
    }

    /// The marker's own bytes (`- `, `12. `, `> `, `# `, a fence run) — the part
    /// of the head a view paints in a gutter.
    pub fn marker_only(&self) -> Range<usize> {
        self.marker.clone()
    }

    /// The bytes a slot **draws** when the head is revealed: the head minus its
    /// leading whitespace.
    ///
    /// The indent is the indent column — layout, not glyphs — so it is never
    /// painted as text. For a plain marker this is exactly [`Self::marker_only`];
    /// for a fenced container it is the whole opening line (fence, info string
    /// and the newline that ends it), because the info string is part of the
    /// fence's identity (`[INV-BLOCK-08]`) and the newline belongs to the fence
    /// rather than to the body.
    pub fn head_text(&self) -> Range<usize> {
        if self.marker.is_empty() {
            return 0..0;
        }
        let end = self.marker.end.max(self.content.start);
        self.marker.start..end
    }

    /// An ordered item's numeral **exactly as the source spells it** — digits and
    /// the punctuation that follows them (`1.`, `1)`, `007.`) — or `None` for any
    /// other kind (`[INV-BLOCK-10]`).
    ///
    /// The numeral is not a property the view may invent: it is text the user
    /// typed, copied and can delete. Returning only the digits would let a
    /// renderer re-punctuate `1)` into `1.`, and a run counter would renumber
    /// `1. 1. 1.` into `1. 2. 3.` — both make the gutter say something the
    /// document does not.
    pub fn ordered_numeral<'a>(&self, text: &'a str) -> Option<&'a str> {
        if self.kind != BlockKind::Ordered {
            return None;
        }
        let marker = text.get(self.marker.clone())?.trim_end();
        let digits = marker.bytes().take_while(|b| b.is_ascii_digit()).count();
        // The marker is `<digits><punct><spaces>`; the numeral is digits + punct.
        let punct = marker[digits..]
            .bytes()
            .take_while(|b| *b == b'.' || *b == b')')
            .count();
        marker.get(..digits + punct)
    }

    /// Where the **content flow** starts: the first byte a view lays out as
    /// text.
    ///
    /// For a structured block that is [`Self::content`] — the marker owns the
    /// bytes before it. For a marker-less paragraph the leading whitespace is
    /// ordinary text (there is no marker to make it scaffolding), so the flow
    /// starts at the block's first byte.
    pub fn flow_start(&self) -> usize {
        if self.marker.is_empty() {
            self.indent_range.start
        } else {
            self.content.start
        }
    }

    /// True when a marker is present (i.e. the block is not a bare paragraph).
    pub fn is_structured(&self) -> bool {
        self.indent > 0 || !self.marker.is_empty()
    }
}

/// Indent width per nesting level, in spaces. Tabs advance to the next stop,
/// as everywhere else in the crate (display quantisation is a view concern).
const INDENT_UNIT: usize = 2;

/// Derive the structure of `text` (`[INV-BLOCK-02]`).
///
/// A block is a fenced container when its first line opens a fence with three
/// or more backticks or tildes: then every byte after the opening line belongs
/// to the content (or the closing fence), because a fence's body is literal.
/// Otherwise the first line's leading whitespace and marker are resolved, and
/// the remainder is content.
pub fn shape(text: &str) -> BlockShape {
    let indent_end = leading_ws(text);
    let ws = &text[..indent_end];
    let indent = indent_level(ws);

    // Fenced container: a run of >= 3 backticks or tildes opens it, and `$$`
    // opens display math (the same literal-container semantics, a different
    // fence).
    if let Some(open) = fence_open(&text[indent_end..]) {
        return fenced(text, indent_end, open, BlockKind::Code);
    }
    if let Some(open) = math_fence(&text[indent_end..]) {
        return fenced(text, indent_end, open, BlockKind::Math);
    }

    let rest = &text[indent_end..];
    let indent_range = 0..indent_end;

    if let Some((marker_len, kind)) = line_marker(rest) {
        let marker = indent_end..indent_end + marker_len;
        let content_start = indent_end + marker_len;
        return BlockShape {
            kind,
            indent,
            indent_range,
            marker,
            content: content_start..text.len(),
            close: None,
            info: 0..0,
            literal: false,
        };
    }

    // No recognised marker: plain paragraph. Leading whitespace is ordinary text.
    BlockShape::paragraph(text.len())
}

/// Byte length of leading spaces / tabs on the first line.
fn leading_ws(text: &str) -> usize {
    text.bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count()
}

/// Nesting level from leading whitespace: each `INDENT_UNIT` (2) columns or tab
/// adds one level, capped to `u8::MAX`.
fn indent_level(ws: &str) -> u8 {
    let mut cols = 0usize;
    for b in ws.bytes() {
        if b == b'\t' {
            cols = ((cols / INDENT_UNIT) + 1) * INDENT_UNIT;
        } else {
            cols += 1;
        }
    }
    (cols / INDENT_UNIT).min(u8::MAX as usize) as u8
}

/// Opening fence run: >= 3 backticks or >= 3 tildes.
/// Returns `(fence_byte, run_len)`.
fn fence_open(rest: &str) -> Option<(u8, usize)> {
    let first = rest.as_bytes().first().copied()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let run = rest.bytes().take_while(|&b| b == first).count();
    if run < 3 {
        return None;
    }
    // CommonMark: backtick fence info strings cannot contain backticks.
    let line_end = rest.find('\n').unwrap_or(rest.len());
    if first == b'`' && rest[run..line_end].contains('`') {
        return None;
    }
    Some((first, run))
}

/// Opening display-math fence: `$$` followed only by optional whitespace until EOL.
fn math_fence(rest: &str) -> Option<(u8, usize)> {
    if !rest.starts_with("$$") {
        return None;
    }
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let after = &rest[2..line_end];
    if after.trim().is_empty() {
        Some((b'$', 2))
    } else {
        None
    }
}

/// Build a [`BlockShape`] for a fenced container (`Code` or `Math`).
fn fenced(text: &str, indent_end: usize, open: (u8, usize), kind: BlockKind) -> BlockShape {
    let (fence_ch, fence_len) = open;
    let indent_range = 0..indent_end;
    let indent = indent_level(&text[..indent_end]);
    let marker = indent_end..indent_end + fence_len;

    let rest = &text[indent_end..];
    let first_nl = rest.find('\n');
    let (info, body_start) = match first_nl {
        Some(nl) => (indent_end + fence_len..indent_end + nl, indent_end + nl + 1),
        None => (indent_end + fence_len..text.len(), text.len()),
    };

    // Check whether the final line (after body_start) is a valid closing fence.
    let mut content_end = text.len();
    let mut close = None;
    if body_start <= text.len() {
        let tail = &text[body_start..];
        if !tail.is_empty() {
            let last_line_start = tail.rfind('\n').map_or(0, |i| i + 1);
            let last_line = &tail[last_line_start..];
            let trimmed = last_line.trim_start_matches([' ', '\t']);
            let close_run = trimmed.bytes().take_while(|&b| b == fence_ch).count();
            let after_close = &trimmed[close_run..];
            if close_run >= fence_len && after_close.trim().is_empty() {
                let close_abs = body_start + last_line_start;
                content_end = close_abs;
                close = Some(close_abs..text.len());
            }
        }
    }

    BlockShape {
        kind,
        indent,
        indent_range,
        marker,
        content: body_start..content_end,
        close,
        info,
        literal: true,
    }
}

/// Recognise a single-line block marker at the start of `rest` (after leading
/// whitespace). Returns `(marker_byte_len, BlockKind)`.
fn line_marker(rest: &str) -> Option<(usize, BlockKind)> {
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    // ATX Heading: 1..=6 `#` followed by space or tab (or end of line? CommonMark
    // requires space/tab after `#` for live editing so typing `#` alone doesn't jump).
    if bytes[0] == b'#' {
        let hashes = bytes.iter().take_while(|&&b| b == b'#').count();
        if (1..=BlockKind::MAX_HEADING as usize).contains(&hashes)
            && (bytes.get(hashes) == Some(&b' ') || bytes.get(hashes) == Some(&b'\t'))
        {
            return Some((
                hashes + 1,
                BlockKind::Heading {
                    level: hashes as u8,
                },
            ));
        }
        return None;
    }

    // Thematic break / divider: >= 3 of `-`, `*`, `_` with optional spaces, and
    // nothing else on the block (no newline or other chars).
    if matches!(bytes[0], b'-' | b'*' | b'_') && !rest.contains('\n') {
        let ch = bytes[0];
        let mut count = 0usize;
        let mut all_valid = true;
        for &b in bytes {
            if b == ch {
                count += 1;
            } else if b != b' ' && b != b'\t' {
                all_valid = false;
                break;
            }
        }
        if all_valid && count >= 3 {
            return Some((rest.len(), BlockKind::Divider));
        }
    }

    // Block quote: one or more `>` markers (e.g. `> `, `>> `, `> > `),
    // followed by a space/tab (or end of line).
    if bytes[0] == b'>' {
        let mut i = 0;
        let mut arrows = 0;
        while i < bytes.len() {
            if bytes[i] == b'>' {
                arrows += 1;
                i += 1;
                // Consume a single optional space/tab after each `>` if another `>` follows,
                // or the trailing space/tab of the final `>`.
                if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
            } else {
                break;
            }
        }
        // Valid if we saw at least one `>` and either ended with space/tab or reached EOL.
        let ended_with_ws = i > 0 && (bytes[i - 1] == b' ' || bytes[i - 1] == b'\t');
        if arrows >= 1 && (ended_with_ws || i == bytes.len()) {
            return Some((i, BlockKind::Quote));
        }
    }

    // Unordered list or task list: `- `, `* `, `+ `
    if matches!(bytes[0], b'-' | b'*' | b'+')
        && (bytes.get(1) == Some(&b' ') || bytes.get(1) == Some(&b'\t'))
    {
        // Check task checkbox: `[ ] `, `[x] `, `[X] `
        if rest.len() >= 6
            && bytes[2] == b'['
            && bytes[4] == b']'
            && (bytes[5] == b' ' || bytes[5] == b'\t')
        {
            match bytes[3] {
                b' ' => return Some((6, BlockKind::Task { done: false })),
                b'x' | b'X' => return Some((6, BlockKind::Task { done: true })),
                _ => {}
            }
        }
        return Some((2, BlockKind::Bullet));
    }

    // Ordered list: 1..=9 ASCII digits followed by `.` or `)` and space/tab.
    if bytes[0].is_ascii_digit() {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if (1..=9).contains(&digits)
            && matches!(bytes.get(digits), Some(b'.' | b')'))
            && matches!(bytes.get(digits + 1), Some(b' ' | b'\t'))
        {
            return Some((digits + 2, BlockKind::Ordered));
        }
    }

    None
}
