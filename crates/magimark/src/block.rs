//! Block-tier structure derivation.
//!
//! A block is exactly its source text: indentation, marker, content and any
//! closing fence or heading sequence all live as ordinary bytes. [`shape`] is
//! the block-tier counterpart of [`crate::span::scan`] — a pure function of the
//! text that reports the structure the bytes currently spell out.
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

use std::collections::HashMap;
use std::ops::Range;

use crate::line::has_line_break;

/// Top-level Markdown block kinds derived from source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum BlockKind {
    Paragraph,
    Heading { level: u8 },
    Quote,
    Bullet,
    Ordered,
    Task { done: bool },
    Code,
    Divider,
    Math,
    Table,
}

impl BlockKind {
    pub const MAX_HEADING: u8 = 6;

    #[inline]
    pub fn is_text_bearing(self) -> bool {
        !matches!(self, BlockKind::Divider)
    }

    #[inline]
    pub fn is_list_item(self) -> bool {
        matches!(
            self,
            BlockKind::Bullet | BlockKind::Ordered | BlockKind::Task { .. }
        )
    }

    #[inline]
    pub fn is_heading(self) -> bool {
        matches!(self, BlockKind::Heading { .. })
    }

    #[inline]
    pub fn is_literal(self) -> bool {
        matches!(self, BlockKind::Code | BlockKind::Math)
    }
}

/// One verbatim slice produced by [`split_blocks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockGroup<'a> {
    pub source: &'a str,
    pub closed_fence: bool,
}

/// Split raw Markdown text into verbatim block slices while keeping multi-line
/// fenced containers (```` ``` ````, `~~~`, `$$`) and GFM pipe tables intact as
/// single blocks. Joining the yielded `source` slices with `'\n'` reproduces
/// `src` byte-for-byte.
pub fn split_blocks(src: &str) -> impl Iterator<Item = BlockGroup<'_>> {
    let mut lines = src.split('\n').peekable();
    let mut start = 0;
    std::iter::from_fn(move || {
        let line = lines.next()?;
        let mut end = start + line.len();
        let mut closed_fence = false;
        if let Some((ch, len)) = is_fence_open(line.trim_start_matches([' ', '\t'])) {
            for row in lines.by_ref() {
                end += row.len() + 1;
                if is_fence_close(row, ch, len) {
                    closed_fence = true;
                    break;
                }
            }
        } else if lines
            .peek()
            .is_some_and(|next| table_header(line, next).is_some())
        {
            // A delimiter like "- | -" can also look like a list opener.
            // Consume it before looking for subsequent rows.
            if let Some(delim) = lines.next() {
                end += delim.len() + 1;
            }
            while let Some(row) = lines.next_if(|row| is_table_row(row)) {
                end += row.len() + 1;
            }
        }
        let source = &src[start..end];
        start = end + 1;
        Some(BlockGroup {
            source,
            closed_fence,
        })
    })
}

/// Strip the trailing LF or CRLF from a fenced container's opening head so a
/// header band displays everything up to (but excluding) its line terminator.
pub fn band_text(head: &str) -> &str {
    head.strip_suffix("\r\n")
        .or_else(|| head.strip_suffix('\n'))
        .unwrap_or(head)
}

/// Column alignment in a GFM table delimiter row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

/// One parsed row of a GFM table. Every cell range indexes the block's own
/// source text (trimmed of surrounding padding spaces).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow {
    /// Byte range of this row's line inside the block source (excluding `\n`).
    pub line: Range<usize>,
    /// Source byte range for each cell's trimmed content.
    pub cells: Vec<Range<usize>>,
}

/// Pure structural derivation of a GFM pipe table block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableShape {
    pub alignments: Vec<TableAlign>,
    pub header: TableRow,
    pub delimiter_line: Range<usize>,
    pub rows: Vec<TableRow>,
}

/// A block's derived structure. Every range indexes the block's own text;
/// nothing here is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockShape {
    pub kind: BlockKind,
    /// Nesting level, derived from leading whitespace width. `0` is flush left.
    pub indent: u8,
    /// Blockquote nesting depth (`0` for non-quoted blocks, `1` for `> `, `2`
    /// for `> > `, etc.). Composite blocks like `> - item` or `> ## Heading`
    /// carry both `quote_depth > 0` and their inner `kind`.
    pub quote_depth: u8,
    /// The leading whitespace itself (scaffolding; empty at level 0).
    pub indent_range: Range<usize>,
    /// The complete block marker: `- `, `12. `, `> `, `> - `, `#… `, `- [x] `,
    /// or the opening fence. Empty for a plain paragraph or table.
    pub marker: Range<usize>,
    /// The innermost structural marker (for `> 12. item` this is `12. `, while
    /// `marker` is `> 12. `; for non-composite blocks this equals `marker`).
    pub inner_marker: Range<usize>,
    /// The typed/styled content of the block.
    pub content: Range<usize>,
    /// A fenced container's closing fence, or an ATX heading's optional
    /// trailing ` ###` sequence, when present.
    pub close: Option<Range<usize>>,
    /// A fence's info string — the language, verbatim (`[INV-BLOCK-08]`).
    /// Empty for fences without one.
    pub info: Range<usize>,
    /// True for fenced containers (code, math), whose content is never
    /// inline-scanned as Markdown.
    pub literal: bool,
}

impl Default for BlockShape {
    fn default() -> Self {
        BlockShape::paragraph(0)
    }
}

impl BlockShape {
    /// Copy a code block without the fences or the line break introducing
    /// the closing fence. Keep indentation, explicit blank lines and a final
    /// newline in an unfinished block.
    pub fn code_body<'a>(&self, source: &'a str) -> Option<&'a str> {
        if self.kind != BlockKind::Code {
            return None;
        }
        let body = self.body(source);
        (!body.is_empty()).then_some(body)
    }

    /// Source available when changing a block's kind or copying code.
    /// The single newline introducing a closing fence belongs to that fence.
    pub fn body<'a>(&self, source: &'a str) -> &'a str {
        let body = source.get(self.content.clone()).unwrap_or_default();
        if self.literal && self.close.is_some() {
            body.strip_suffix("\r\n")
                .or_else(|| body.strip_suffix('\n'))
                .unwrap_or(body)
        } else {
            body
        }
    }

    /// A plain paragraph: no indent, no marker, all text content.
    pub fn paragraph(len: usize) -> Self {
        Self {
            kind: BlockKind::Paragraph,
            indent: 0,
            quote_depth: 0,
            indent_range: 0..0,
            marker: 0..0,
            inner_marker: 0..0,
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

    /// The innermost marker's text (for `> 10. a` this is `"10. "`; for plain
    /// `10. a` it matches [`Self::marker_text`]).
    pub fn inner_marker_text<'a>(&self, text: &'a str) -> &'a str {
        text.get(self.inner_marker.clone()).unwrap_or("")
    }

    /// True when a fenced container's opening line already ends with `\n`,
    /// meaning `content.start` begins a distinct body line below the header
    /// band. False while the user is still typing ```` ```rust ```` on line 0.
    pub fn has_body_newline(&self, text: &str) -> bool {
        self.literal
            && self.content.start > 0
            && text.as_bytes().get(self.content.start - 1) == Some(&b'\n')
    }

    /// The block's **head**: leading whitespace plus marker, as one range
    /// anchored at the block start.
    ///
    /// A fenced container's head is its whole **opening line**: the fence, its
    /// info string and the newline that ends the line (when present).
    pub fn head(&self) -> Range<usize> {
        if self.marker.is_empty() {
            return 0..0;
        }
        if self.literal {
            return self.indent_range.start..self.content.start;
        }
        self.indent_range.start..self.marker.end
    }

    /// The marker's own bytes (`- `, `12. `, `> `, `# `, a fence run).
    pub fn marker_only(&self) -> Range<usize> {
        self.marker.clone()
    }

    /// The bytes a slot **draws** when the head is revealed: the head minus its
    /// leading whitespace.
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
    pub fn ordered_numeral<'a>(&self, text: &'a str) -> Option<&'a str> {
        if self.kind != BlockKind::Ordered {
            return None;
        }
        let marker = text.get(self.inner_marker.clone())?.trim_end();
        let digits = marker.bytes().take_while(|b| b.is_ascii_digit()).count();
        let punct = marker[digits..]
            .bytes()
            .take_while(|b| *b == b'.' || *b == b')')
            .count();
        marker.get(..digits + punct)
    }

    /// Where the **content flow** starts: the first byte a view lays out as
    /// text.
    pub fn flow_start(&self) -> usize {
        if self.marker.is_empty() {
            self.indent_range.start
        } else {
            self.content.start
        }
    }

    /// True when a marker is present (i.e. the block is not a bare paragraph).
    pub fn is_structured(&self) -> bool {
        self.indent > 0 || !self.marker.is_empty() || self.kind == BlockKind::Table
    }
}

/// Indent width per nesting level, in spaces.
const INDENT_UNIT: usize = 2;

/// Derive the structure of `text` (`[INV-BLOCK-02]`).
pub fn shape(text: &str) -> BlockShape {
    let indent_end = leading_ws(text);
    let ws = &text[..indent_end];
    let indent = indent_level(ws);
    let rest = &text[indent_end..];

    // Fenced containers: >= 3 backticks/tildes (Code) or `$$` (Math).
    if let Some(open) = is_fence_open(rest) {
        let kind = if open.0 == b'$' {
            BlockKind::Math
        } else {
            BlockKind::Code
        };
        return fenced(text, indent_end, open, kind);
    }

    // GFM pipe table (multi-line block with header + delimiter row).
    if parse_table(text).is_some() {
        return BlockShape {
            kind: BlockKind::Table,
            indent,
            quote_depth: 0,
            indent_range: 0..indent_end,
            marker: 0..0,
            inner_marker: 0..0,
            content: 0..text.len(),
            close: None,
            info: 0..0,
            literal: false,
        };
    }

    let indent_range = 0..indent_end;

    // Blockquote prefix (`> `, `> > `, `>> `), optionally wrapping an inner
    // single-line block marker such as `> - item`, `> 1. item`, `> - [x] `, or
    // `> ## Heading`.
    if let Some((quote_len, quote_depth)) = quote_prefix(rest) {
        let after_quote = &rest[quote_len..];
        if let Some((inner_len, inner_kind)) = non_quote_line_marker(after_quote) {
            let marker = indent_end..indent_end + quote_len + inner_len;
            let inner_marker = indent_end + quote_len..indent_end + quote_len + inner_len;
            let content_start = marker.end;
            let (content_end, close) = heading_close(text, content_start, inner_kind);
            return BlockShape {
                kind: inner_kind,
                indent,
                quote_depth,
                indent_range,
                marker,
                inner_marker,
                content: content_start..content_end,
                close,
                info: 0..0,
                literal: false,
            };
        }
        let marker = indent_end..indent_end + quote_len;
        return BlockShape {
            kind: BlockKind::Quote,
            indent,
            quote_depth,
            indent_range,
            marker: marker.clone(),
            inner_marker: marker,
            content: indent_end + quote_len..text.len(),
            close: None,
            info: 0..0,
            literal: false,
        };
    }

    if let Some((marker_len, kind)) = non_quote_line_marker(rest) {
        let marker = indent_end..indent_end + marker_len;
        let content_start = indent_end + marker_len;
        let (content_end, close) = heading_close(text, content_start, kind);
        return BlockShape {
            kind,
            indent,
            quote_depth: 0,
            indent_range,
            marker: marker.clone(),
            inner_marker: marker,
            content: content_start..content_end,
            close,
            info: 0..0,
            literal: false,
        };
    }

    BlockShape::paragraph(text.len())
}

/// Parse a GFM pipe table from a multi-line block. Returns `None` unless the
/// block has a pipe-bearing header line followed immediately by a valid
/// delimiter row (`| --- | :---: | ---: |`) and every subsequent row is a
/// non-blank table row.
pub fn parse_table(text: &str) -> Option<TableShape> {
    if !text.contains('\n') || !text.contains('|') {
        return None;
    }
    let mut lines: Vec<Range<usize>> = Vec::new();
    let mut start = 0usize;
    for part in text.split('\n') {
        let end = start + part.trim_end_matches('\r').len();
        lines.push(start..end);
        start += part.len() + 1;
    }
    if lines.len() < 2 {
        return None;
    }
    let header_line = &text[lines[0].clone()];
    let delim_line = &text[lines[1].clone()];
    let (header, alignments) = table_header(header_line, delim_line)?;
    let mut rows = Vec::with_capacity(lines.len().saturating_sub(2));
    for line_range in lines.iter().skip(2) {
        let line_str = &text[line_range.clone()];
        if !is_table_row(line_str) {
            return None;
        }
        let cells = split_table_cells(text, line_range.clone());
        rows.push(TableRow {
            line: line_range.clone(),
            cells,
        });
    }
    Some(TableShape {
        alignments,
        header,
        delimiter_line: lines[1].clone(),
        rows,
    })
}

/// The source grouper and shape parser must agree before consuming any
/// following rows. Header offsets start at zero in both representations.
pub fn table_header(header: &str, delimiter: &str) -> Option<(TableRow, Vec<TableAlign>)> {
    if !is_table_row(header) {
        return None;
    }
    let alignments = is_table_delimiter_row(delimiter)?;
    let line = 0..header.trim_end_matches('\r').len();
    let cells = split_table_cells(header, line.clone());
    (cells.len() == alignments.len()).then_some((TableRow { line, cells }, alignments))
}

/// Split a single GFM table row into trimmed cell byte ranges inside `text`.
fn split_table_cells(text: &str, line: Range<usize>) -> Vec<Range<usize>> {
    let raw = &text[line.clone()];
    let trimmed_start = raw.len() - raw.trim_start_matches([' ', '\t']).len();
    let trimmed_end = raw.trim_end_matches([' ', '\t']).len();
    if trimmed_start >= trimmed_end {
        return Vec::new();
    }
    let lo = line.start + trimmed_start;
    let hi = line.start + trimmed_end;
    let mut cells = Vec::new();
    let mut start = lo;
    for pipe in table_pipes(&text[lo..hi]) {
        if pipe > 0 {
            cells.push(trim_range(text, start..lo + pipe));
        }
        start = lo + pipe + 1;
    }
    if start < hi || cells.is_empty() {
        cells.push(trim_range(text, start..hi));
    }
    cells
}

fn trim_range(text: &str, range: Range<usize>) -> Range<usize> {
    let slice = &text[range.clone()];
    let lead = slice.len() - slice.trim_start_matches([' ', '\t']).len();
    let trail = slice.len() - slice.trim_end_matches([' ', '\t']).len();
    let s = (range.start + lead).min(range.end);
    let e = range.end.saturating_sub(trail).max(s);
    s..e
}

/// An explicit block opener ends the table, even when its text contains
/// a pipe (such as a fenced shell example or a heading).
pub fn is_table_row(line: &str) -> bool {
    if !line.contains('|') {
        return false;
    }
    let rest = line.trim_start_matches([' ', '\t']);
    is_fence_open(rest).is_none()
        && quote_prefix(rest).is_none()
        && non_quote_line_marker(rest).is_none()
        && table_pipes(line).next().is_some()
}

/// Unmatched backticks are literal. Index the last run of each length
/// once per row so testing an opener never rescans the rest of the row.
fn last_backtick_runs(bytes: &[u8]) -> HashMap<usize, usize> {
    let mut last = HashMap::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while bytes.get(i) == Some(&b'`') {
                i += 1;
            }
            last.insert(i - start, start);
        } else {
            i += 1;
        }
    }
    last
}

/// Row detection and cell ranges use the same separators. Backslash escapes
/// apply outside inline code. Inside it, only a matching backtick run closes.
fn table_pipes(line: &str) -> impl Iterator<Item = usize> + '_ {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut code = 0;
    let mut last_runs = None;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            let at = i;
            i += 1;
            match bytes[at] {
                b'\\' if code == 0 => i += 1,
                b'`' => {
                    while bytes.get(i) == Some(&b'`') {
                        i += 1;
                    }
                    let run = i - at;
                    if code == 0 {
                        let last = last_runs.get_or_insert_with(|| last_backtick_runs(bytes));
                        if last.get(&run).is_some_and(|&end| end > at) {
                            code = run;
                        }
                    } else if code == run {
                        code = 0;
                    }
                }
                b'|' if code == 0 => return Some(at),
                _ => {}
            }
        }
        None
    })
}

/// Parse a GFM table delimiter row (e.g. `| --- | :---: | ---: |`).
/// Returns the column alignments if valid.
pub fn is_table_delimiter_row(line: &str) -> Option<Vec<TableAlign>> {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.contains('|') || !trimmed.contains('-') {
        return None;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut aligns = Vec::new();
    for part in inner.split('|') {
        let cell = part.trim();
        if cell.is_empty() {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let body = cell
            .strip_prefix(':')
            .unwrap_or(cell)
            .strip_suffix(':')
            .unwrap_or(cell.strip_prefix(':').unwrap_or(cell));
        if body.is_empty() || !body.bytes().all(|b| b == b'-') {
            return None;
        }
        let align = match (left, right) {
            (true, true) => TableAlign::Center,
            (false, true) => TableAlign::Right,
            _ => TableAlign::Left,
        };
        aligns.push(align);
    }
    (!aligns.is_empty()).then_some(aligns)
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

/// Opening fence run on `rest` (after leading whitespace):
/// `>= 3` backticks, `>= 3` tildes, or `$$` followed only by whitespace to EOL.
/// Returns `(fence_byte, run_len)`.
pub fn is_fence_open(rest: &str) -> Option<(u8, usize)> {
    fence_open(rest).or_else(|| math_fence(rest))
}

/// True when `line` (with optional leading/trailing whitespace) closes an open
/// fence of `(fence_ch, fence_len)`.
pub fn is_fence_close(line: &str, fence_ch: u8, fence_len: usize) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let close_run = trimmed.bytes().take_while(|&b| b == fence_ch).count();
    let after_close = &trimmed[close_run..];
    close_run >= fence_len && after_close.trim().is_empty()
}

/// Opening code fence run: >= 3 backticks or >= 3 tildes.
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
            if is_fence_close(last_line, fence_ch, fence_len) {
                let close_abs = body_start + last_line_start;
                content_end = close_abs;
                close = Some(close_abs..text.len());
            }
        }
    }

    BlockShape {
        kind,
        indent,
        quote_depth: 0,
        indent_range,
        marker: marker.clone(),
        inner_marker: marker,
        content: body_start..content_end,
        close,
        info,
        literal: true,
    }
}

/// Optional CommonMark §4.2 ATX closing `#` sequence (` #…` + optional spaces
/// at EOL on a single-line heading).
fn heading_close(
    text: &str,
    content_start: usize,
    kind: BlockKind,
) -> (usize, Option<Range<usize>>) {
    if !kind.is_heading() {
        return (text.len(), None);
    }
    let content = &text[content_start..];
    if has_line_break(content) {
        return (text.len(), None);
    }
    let trimmed_end = content.trim_end_matches([' ', '\t']);
    let hash_count = trimmed_end.bytes().rev().take_while(|&b| b == b'#').count();
    if hash_count == 0 {
        return (text.len(), None);
    }
    let before_hashes = trimmed_end.len() - hash_count;
    // Must be preceded by space/tab or be the entire content (e.g. `# ###`).
    if before_hashes == 0 || matches!(content.as_bytes()[before_hashes - 1], b' ' | b'\t') {
        let ws_start = content[..before_hashes].trim_end_matches([' ', '\t']).len();
        let close_abs = content_start + ws_start;
        return (close_abs, Some(close_abs..text.len()));
    }
    (text.len(), None)
}

/// Recognise one or more blockquote `>` markers (`> `, `>> `, `> > `).
/// Returns `(byte_len, quote_depth)`.
fn quote_prefix(rest: &str) -> Option<(usize, u8)> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'>') {
        return None;
    }
    let mut i = 0;
    let mut arrows: u8 = 0;
    while i < bytes.len() {
        if bytes[i] == b'>' {
            arrows = arrows.saturating_add(1);
            i += 1;
            if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
        } else {
            break;
        }
    }
    let ended_with_ws = i > 0 && (bytes[i - 1] == b' ' || bytes[i - 1] == b'\t');
    if arrows >= 1 && (ended_with_ws || i == bytes.len()) {
        Some((i, arrows))
    } else {
        None
    }
}

/// Recognise a single-line non-quote block marker at the start of `rest`.
/// Returns `(marker_byte_len, BlockKind)`.
fn non_quote_line_marker(rest: &str) -> Option<(usize, BlockKind)> {
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    // ATX Heading: 1..=6 `#` followed by space or tab.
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
    if matches!(bytes[0], b'-' | b'*' | b'_') && !has_line_break(rest) {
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

    // Unordered list or task list: `- `, `* `, `+ `
    if matches!(bytes[0], b'-' | b'*' | b'+')
        && (bytes.get(1) == Some(&b' ') || bytes.get(1) == Some(&b'\t'))
    {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_quotes_and_composite_blocks_derive_depth_and_kind() {
        let q2 = shape("> > deep quote");
        assert_eq!(q2.kind, BlockKind::Quote);
        assert_eq!(q2.quote_depth, 2);
        assert_eq!(&"> > deep quote"[q2.content], "deep quote");

        let ql = shape("> - quoted item");
        assert_eq!(ql.kind, BlockKind::Bullet);
        assert_eq!(ql.quote_depth, 1);
        assert_eq!(&"> - quoted item"[ql.marker], "> - ");
        assert_eq!(&"> - quoted item"[ql.content], "quoted item");

        let qo = shape("> 12) ordered in quote");
        assert_eq!(qo.kind, BlockKind::Ordered);
        assert_eq!(qo.quote_depth, 1);
        assert_eq!(qo.ordered_numeral("> 12) ordered in quote"), Some("12)"));

        let qh = shape("> ## Heading in quote");
        assert_eq!(qh.kind, BlockKind::Heading { level: 2 });
        assert_eq!(qh.quote_depth, 1);
        assert_eq!(&"> ## Heading in quote"[qh.content], "Heading in quote");
    }

    #[test]
    fn atx_heading_optional_closing_hashes_are_separated() {
        let s = shape("## Title ###  ");
        assert_eq!(s.kind, BlockKind::Heading { level: 2 });
        assert_eq!(&"## Title ###  "[s.content], "Title");
        assert_eq!(
            s.close.as_ref().map(|r| &"## Title ###  "[r.clone()]),
            Some(" ###  ")
        );

        // No space before `#` keeps it as part of the title (e.g. `C#`).
        let csharp = shape("# C#");
        assert_eq!(&"# C#"[csharp.content], "C#");
        assert_eq!(csharp.close, None);
    }

    #[test]
    fn heading_closers_and_dividers_never_cross_explicit_rows() {
        for sep in [
            "\n", "\r", "\r\n", "\u{000b}", "\u{000c}", "\u{0085}", "\u{2028}", "\u{2029}",
        ] {
            let heading = format!("# title{sep}row ###");
            let parsed = shape(&heading);
            assert_eq!(parsed.close, None, "{heading:?}");
            assert_eq!(&heading[parsed.content], &heading[2..]);
            assert_eq!(shape(&format!("--{sep}-")).kind, BlockKind::Paragraph);
        }
    }

    #[test]
    fn only_pipes_outside_inline_code_and_escapes_can_form_a_table() {
        for header in ["`a|b`", "text ``a|b``", r"a\|b"] {
            assert!(parse_table(&format!("{header}\n|---|")).is_none());
        }
        let source = "a\\|b|`x|y`\n---|---\n漢字|42";
        let table = parse_table(source).unwrap();
        let cells = table
            .header
            .cells
            .iter()
            .map(|r| &source[r.clone()])
            .collect::<Vec<_>>();
        assert_eq!(cells, ["a\\|b", "`x|y`"]);
    }

    #[test]
    fn unmatched_backticks_keep_following_table_columns_editable() {
        let src = "|a`|b|\n|--|--|\n|use ``|`a|b`|";
        let table = parse_table(src).unwrap();
        assert_eq!(table.header.cells.len(), 2);
        let cells = table.rows[0]
            .cells
            .iter()
            .map(|r| &src[r.clone()])
            .collect::<Vec<_>>();
        assert_eq!(cells, ["use ``", "`a|b`"]);
    }

    #[test]
    fn gfm_table_parses_alignments_and_exact_cell_ranges() {
        let src = "| Name | Score | Notes |\n| :--- | :---: | ---: |\n| Alice | 98 | **top** |\n| Bob | 85 | `ok` |";
        let s = shape(src);
        assert_eq!(s.kind, BlockKind::Table);
        let t = parse_table(src).expect("table");
        assert_eq!(
            t.alignments,
            vec![TableAlign::Left, TableAlign::Center, TableAlign::Right]
        );
        let header: Vec<&str> = t.header.cells.iter().map(|r| &src[r.clone()]).collect();
        assert_eq!(header, vec!["Name", "Score", "Notes"]);
        assert_eq!(t.rows.len(), 2);
        let row0: Vec<&str> = t.rows[0].cells.iter().map(|r| &src[r.clone()]).collect();
        assert_eq!(row0, vec!["Alice", "98", "**top**"]);
    }

    #[test]
    fn code_body_preserves_source_whitespace_without_a_fence_newline() {
        for (source, expected) in [
            ("~~~sh\n  echo 你好  \n~~~", Some("  echo 你好  ")),
            ("~~~\n\tfoo\n\n~~~", Some("\tfoo\n")),
            ("~~~\na\n", Some("a\n")),
            ("~~~\na\r\n~~~", Some("a")),
            ("~~~\n~~~", None),
            ("~~~\n\n~~~", None),
            ("~~~rust", None),
            ("$$\nx\n$$", None),
            ("plain", None),
        ] {
            assert_eq!(shape(source).code_body(source), expected);
        }
    }

    #[test]
    fn fence_has_body_newline_distinguishes_open_from_multiline() {
        let open = shape("```rust");
        assert!(!open.has_body_newline("```rust"));
        let multi = shape("```rust\nlet x = 1;\n```");
        assert!(multi.has_body_newline("```rust\nlet x = 1;\n```"));
    }
}
