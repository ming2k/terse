//! Linear-time nested inline Markdown scanner with atomic integrity.
//!
//! `Block::text` is the single authority for inline syntax: delimiters are
//! real, user-visible bytes. [`scan_detailed`] parses balanced spans and
//! backslash escapes in a single $O(N)$ pass, supporting nested formatting
//! (`***bold italic***`, `**bold *italic* `code`**`, `[**bold link**](url)`),
//! CommonMark code spans (multi-backtick, literal backslashes), balanced URL
//! parentheses, autolinks (`<https://...>`), underscore emphasis with
//! intraword protection, highlight (`==...==`), and currency-safe inline math
//! (`$...$`).
//!
//! Atomic integrity (`[INV-SPAN-02]`): breaking an emphasis pair (`**a**` →
//! `**a*`) leaves an unconsumed delimiter in its run and rolls back that span
//! to literal text immediately so typing never flickers through a broken style.

use std::cmp::Reverse;
use std::ops::Range;

/// Inline formatting vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SpanKind {
    Bold,
    Italic,
    Strike,
    Code,
    Link,
    /// Inline image `![alt](url)`: managed `blob://` URI or external/local URL.
    Image,
    /// Inline math `$E = mc^2$`: LaTeX source.
    Math,
    /// Inline highlight `==important==`.
    Highlight,
}

impl SpanKind {
    /// The opener delimiter for this kind.
    pub fn opener(self) -> &'static str {
        match self {
            SpanKind::Bold => "**",
            SpanKind::Italic => "*",
            SpanKind::Strike => "~~",
            SpanKind::Code => "`",
            SpanKind::Link => "[",
            SpanKind::Image => "![",
            SpanKind::Math => "$",
            SpanKind::Highlight => "==",
        }
    }
}

/// One balanced inline atom of source text.
///
/// Byte ranges index the block text: `open` is the opener delimiter,
/// `inner` the styled content, `close` the closer delimiter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub kind: SpanKind,
    /// Whole atom: `open.start .. close.end`.
    pub start: usize,
    pub end: usize,
    /// Styled content.
    pub inner: Range<usize>,
    /// For `Link` and `Image`, the destination URL.
    pub url: Option<String>,
}

impl Span {
    /// Opener delimiter range.
    pub fn open(&self) -> Range<usize> {
        self.start..self.inner.start
    }

    /// Closer delimiter range.
    pub fn close(&self) -> Range<usize> {
        self.inner.end..self.end
    }

    /// True when `pos` falls inside `[start, end]` inclusively.
    pub fn contains_pos(&self, pos: usize) -> bool {
        self.start <= pos && pos <= self.end
    }

    /// Shift every byte range right by `delta` (content → source coordinates).
    pub fn shifted(mut self, delta: usize) -> Span {
        self.start += delta;
        self.end += delta;
        self.inner = self.inner.start + delta..self.inner.end + delta;
        self
    }
}

/// Output of [`scan_detailed`]: properly nested spans plus backslash-escape
/// byte offsets (pointing at the `\` preceding an ASCII punctuation byte).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanResult {
    pub spans: Vec<Span>,
    pub escapes: Vec<usize>,
}

impl ScanResult {
    /// Shift every span and escape offset right by `delta`.
    pub fn shifted(mut self, delta: usize) -> Self {
        for s in &mut self.spans {
            s.start += delta;
            s.end += delta;
            s.inner = s.inner.start + delta..s.inner.end + delta;
        }
        for e in &mut self.escapes {
            *e += delta;
        }
        self
    }
}

/// Scan `text` for balanced, properly nested inline spans in $O(N)$ time.
pub fn scan(text: &str) -> Vec<Span> {
    scan_detailed(text).spans
}

/// Scan `text` for balanced, properly nested inline spans and ASCII backslash
/// escapes in $O(N)$ time.
pub fn scan_detailed(text: &str) -> ScanResult {
    let b = text.as_bytes();
    let mut spans: Vec<Span> = Vec::new();
    let mut escapes: Vec<usize> = Vec::new();
    let mut delims: Vec<DelimRun> = Vec::new();
    let mut brackets: Vec<BracketEntry> = Vec::new();

    // Linear-time negative caches so unclosed backticks or `$` never cause
    // quadratic rescans to EOF.
    let mut failed_backtick_small = 0u64;
    let mut failed_backtick_large: Vec<usize> = Vec::new();
    let mut math_eof_failed = false;

    let mut i = 0usize;
    while i < b.len() {
        // 1. Backslash escape of ASCII punctuation (outside code/math).
        if b[i] == b'\\' {
            if let Some(&next) = b.get(i + 1) {
                if next.is_ascii_punctuation() {
                    escapes.push(i);
                    i += 2;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        // 2. Code spans (`` `+ ``) — highest precedence, opaque, literal `\`.
        if b[i] == b'`' {
            let run_len = count_byte_run(b, i, b'`');
            let already_failed = if run_len < 64 {
                (failed_backtick_small & (1u64 << run_len)) != 0
            } else {
                failed_backtick_large.contains(&run_len)
            };
            if !already_failed {
                if let Some(close_start) = find_closing_backticks(b, i + run_len, run_len) {
                    let raw_start = i + run_len;
                    let raw_end = close_start;
                    let inner = strip_code_padding(b, raw_start, raw_end);
                    spans.push(Span {
                        kind: SpanKind::Code,
                        start: i,
                        end: close_start + run_len,
                        inner,
                        url: None,
                    });
                    i = close_start + run_len;
                    continue;
                }
                if run_len < 64 {
                    failed_backtick_small |= 1u64 << run_len;
                } else {
                    failed_backtick_large.push(run_len);
                }
            }
            i += run_len;
            continue;
        }

        // 3. Autolinks: `<https://...>`, `<http://...>`, `<mailto:...>`.
        if b[i] == b'<' {
            if let Some(span) = match_autolink(text, b, i) {
                i = span.end;
                spans.push(span);
                continue;
            }
            i += 1;
            continue;
        }

        // 4. Inline math `$...$` — opaque leaf with currency heuristics.
        if b[i] == b'$' {
            let run_len = count_byte_run(b, i, b'$');
            if run_len == 1 && !math_eof_failed {
                match match_inline_math(text, b, i) {
                    MathMatch::Found(span) => {
                        i = span.end;
                        spans.push(span);
                        continue;
                    }
                    MathMatch::ReachedEof => {
                        math_eof_failed = true;
                    }
                    MathMatch::None => {}
                }
            }
            i += run_len;
            continue;
        }

        // 5. Image / Link openers (`![`, `[`) and closer (`](url)`).
        if b[i] == b'!' && b.get(i + 1) == Some(&b'[') {
            brackets.push(BracketEntry {
                is_image: true,
                open_pos: i,
                label_start: i + 2,
                delim_idx: delims.len(),
                active: true,
            });
            i += 2;
            continue;
        }
        if b[i] == b'[' {
            brackets.push(BracketEntry {
                is_image: false,
                open_pos: i,
                label_start: i + 1,
                delim_idx: delims.len(),
                active: true,
            });
            i += 1;
            continue;
        }
        if b[i] == b']' {
            if let Some(entry) = brackets.pop() {
                if entry.active && b.get(i + 1) == Some(&b'(') {
                    let label = &text[entry.label_start..i];
                    let label_ok = !label.contains('\n')
                        && if entry.is_image {
                            label.is_empty() || valid_inner(label)
                        } else {
                            valid_inner(label)
                        };
                    if label_ok {
                        if let Some((url, dest_end)) = parse_link_destination(text, b, i + 2) {
                            resolve_delimiters(&mut delims, entry.delim_idx, &mut spans);
                            delims.truncate(entry.delim_idx);
                            let kind = if entry.is_image {
                                SpanKind::Image
                            } else {
                                SpanKind::Link
                            };
                            spans.push(Span {
                                kind,
                                start: entry.open_pos,
                                end: dest_end,
                                inner: entry.label_start..i,
                                url: Some(url),
                            });
                            // CommonMark: links cannot contain links, though
                            // links may wrap images (`[![alt](img)](url)`).
                            if !entry.is_image {
                                for prev in &mut brackets {
                                    if !prev.is_image {
                                        prev.active = false;
                                    }
                                }
                            }
                            i = dest_end;
                            continue;
                        }
                    }
                }
            }
            i += 1;
            continue;
        }

        // 6. Emphasis / strike / highlight delimiter runs (`*`, `_`, `~~`, `==`).
        if matches!(b[i], b'*' | b'_' | b'~' | b'=') {
            let ch = b[i];
            let run_len = count_byte_run(b, i, ch);
            if let Some(run) = build_delim_run(text, i, run_len, ch) {
                delims.push(run);
            }
            i += run_len;
            continue;
        }

        // Advance cleanly over any non-delimiter byte (skipping full UTF-8 char).
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }

    resolve_delimiters(&mut delims, 0, &mut spans);

    // Deterministic tree order: outer spans first (ascending `start`,
    // descending `end`).
    spans.sort_by_key(|s| (s.start, Reverse(s.end)));
    escapes.sort_unstable();
    ScanResult { spans, escapes }
}

// ---------------------------------------------------------------------------
// Toggle grammar (wrap / unwrap are plain text edits)
// ---------------------------------------------------------------------------

/// Wrap `range` in `kind`'s delimiters. Returns the byte delta.
pub fn wrap(text: &mut String, range: Range<usize>, kind: SpanKind) -> i64 {
    let (open, close) = delimiters(kind, None);
    text.insert_str(range.end, &close);
    text.insert_str(range.start, &open);
    (open.len() + close.len()) as i64
}

/// Unwrap an existing span (remove both delimiters). Returns the byte delta.
pub fn unwrap(text: &mut String, span: &Span) -> i64 {
    let close = span.close();
    text.replace_range(close.clone(), "");
    let open = span.open();
    text.replace_range(open.clone(), "");
    -((close.len() + open.len()) as i64)
}

/// Delimiter pair for `kind`; links and images carry their URL in the closer.
pub fn delimiters(kind: SpanKind, url: Option<&str>) -> (String, String) {
    let open = kind.opener();
    let close = match kind {
        SpanKind::Link | SpanKind::Image => format!("]({})", url.unwrap_or("")),
        _ => open.to_owned(),
    };
    (open.to_owned(), close)
}

// ---------------------------------------------------------------------------
// Scanner internals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct BracketEntry {
    is_image: bool,
    open_pos: usize,
    label_start: usize,
    delim_idx: usize,
    active: bool,
}

#[derive(Debug, Clone, Copy)]
struct DelimRun {
    pos: usize,
    len: usize,
    orig_len: usize,
    ch: u8,
    can_open: bool,
    can_close: bool,
}

impl DelimRun {
    fn end(&self) -> usize {
        self.pos + self.len
    }
}

fn count_byte_run(b: &[u8], start: usize, ch: u8) -> usize {
    let mut k = start;
    while k < b.len() && b[k] == ch {
        k += 1;
    }
    k - start
}

/// Find the next exact-length `run_len` run of backticks starting at or after
/// `from`. Backslashes are literal inside code spans (CommonMark §6.1).
fn find_closing_backticks(b: &[u8], from: usize, run_len: usize) -> Option<usize> {
    let mut j = from;
    while j < b.len() {
        if b[j] == b'`' {
            let n = count_byte_run(b, j, b'`');
            if n == run_len {
                return Some(j);
            }
            j += n;
        } else {
            j += 1;
        }
    }
    None
}

/// CommonMark §6.1 code-span padding: strip one leading and one trailing space
/// when both are present and the span is not all spaces.
fn strip_code_padding(b: &[u8], start: usize, end: usize) -> Range<usize> {
    if end - start >= 2
        && b[start] == b' '
        && b[end - 1] == b' '
        && b[start..end].iter().any(|&c| c != b' ')
    {
        (start + 1)..(end - 1)
    } else {
        start..end
    }
}

/// Autolink `<https://...>`, `<http://...>`, `<mailto:...>`.
fn match_autolink(text: &str, b: &[u8], open: usize) -> Option<Span> {
    let rest = &text[open + 1..];
    let prefix_len = if rest.starts_with("https://") {
        8
    } else if rest.starts_with("http://") || rest.starts_with("mailto:") {
        7
    } else {
        return None;
    };
    let mut k = open + 1 + prefix_len;
    while k < b.len() {
        let c = b[k];
        if c == b'>' {
            if k == open + 1 + prefix_len {
                return None;
            }
            let url = &text[open + 1..k];
            return Some(Span {
                kind: SpanKind::Link,
                start: open,
                end: k + 1,
                inner: (open + 1)..k,
                url: Some(url.to_string()),
            });
        }
        if c <= b' ' || c == b'<' {
            return None;
        }
        k += 1;
    }
    None
}

enum MathMatch {
    Found(Span),
    ReachedEof,
    None,
}

/// Inline math `$...$` with Pandoc/KaTeX currency heuristics:
/// - Opening `$` cannot be preceded by an ASCII digit (`5$...$`) or followed by whitespace.
/// - Closing `$` cannot be preceded by whitespace or followed by an ASCII digit (`$5-$10`).
/// - Cannot cross a blank line (`\n\n`).
fn match_inline_math(text: &str, b: &[u8], open: usize) -> MathMatch {
    if open > 0 && b[open - 1].is_ascii_digit() {
        return MathMatch::None;
    }
    let inner_start = open + 1;
    if inner_start >= b.len() {
        return MathMatch::ReachedEof;
    }
    if text[inner_start..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        return MathMatch::None;
    }

    let mut j = inner_start;
    while j < b.len() {
        if b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == b'\n' && b.get(j + 1) == Some(&b'\n') {
            return MathMatch::None;
        }
        if b[j] == b'$' {
            let run = count_byte_run(b, j, b'$');
            if run == 1 {
                let prev_ws = text[inner_start..j]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                let next_digit = b.get(j + 1).is_some_and(u8::is_ascii_digit);
                if j > inner_start && !prev_ws && !next_digit {
                    return MathMatch::Found(Span {
                        kind: SpanKind::Math,
                        start: open,
                        end: j + 1,
                        inner: inner_start..j,
                        url: None,
                    });
                }
            }
            j += run;
            continue;
        }
        j += 1;
    }
    MathMatch::ReachedEof
}

/// Parse `(url)` starting immediately after `(`. Supports balanced nested
/// parentheses (e.g. Wikipedia URLs), `\)` escapes, and `<...>` angle-bracketed
/// destinations. Returns `(url, byte_offset_after_closing_paren)`.
fn parse_link_destination(text: &str, b: &[u8], start: usize) -> Option<(String, usize)> {
    if start >= b.len() {
        return None;
    }
    // Angle-bracketed destination: `(<https://example.com/a b>)`.
    if b[start] == b'<' {
        let mut k = start + 1;
        while k < b.len() {
            if b[k] == b'\\' && k + 1 < b.len() {
                k += 2;
                continue;
            }
            if b[k] == b'\n' || b[k] == b'<' {
                return None;
            }
            if b[k] == b'>' {
                if b.get(k + 1) != Some(&b')') || k == start + 1 {
                    return None;
                }
                let url = unescape_ascii_punct(&text[start + 1..k]);
                return Some((url, k + 2));
            }
            k += 1;
        }
        return None;
    }

    let mut k = start;
    let mut depth = 0usize;
    while k < b.len() {
        let c = b[k];
        if c == b'\\' && k + 1 < b.len() {
            k += 2;
            continue;
        }
        if c == b'\n' || c == b' ' || c == b'\t' || c == b'\r' {
            return None;
        }
        if c == b'(' {
            depth += 1;
            k += 1;
            continue;
        }
        if c == b')' {
            if depth == 0 {
                if k == start {
                    return None;
                }
                let url = unescape_ascii_punct(&text[start..k]);
                return Some((url, k + 1));
            }
            depth -= 1;
            k += 1;
            continue;
        }
        k += 1;
    }
    None
}

fn unescape_ascii_punct(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1).is_some_and(u8::is_ascii_punctuation) {
            out.push(b[i + 1] as char);
            i += 2;
        } else {
            let Some(ch) = raw[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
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

fn build_delim_run(text: &str, pos: usize, run_len: usize, ch: u8) -> Option<DelimRun> {
    match ch {
        b'*' | b'_' => {
            // Cap runs at 3 (`*`, `**`, `***`) so pathological runs like
            // `****x****` degrade cleanly to literal text.
            if run_len > 3 {
                return None;
            }
        }
        b'~' | b'=' => {
            if run_len != 2 {
                return None;
            }
        }
        _ => return None,
    }
    let prev = text[..pos].chars().next_back();
    let next = text[pos + run_len..].chars().next();
    let prev_ws = prev.is_none_or(char::is_whitespace);
    let next_ws = next.is_none_or(char::is_whitespace);

    let (can_open, can_close) = if ch == b'_' {
        // CommonMark intraword underscore guard: `foo_bar_baz` and accented
        // `café_bar_baz` stay literal, while `_italic_` and `中文_斜体_中文`
        // work naturally.
        let prev_word = prev.is_some_and(|c| c.is_alphanumeric() && !is_cjk_ideograph(c));
        let next_word = next.is_some_and(|c| c.is_alphanumeric() && !is_cjk_ideograph(c));
        (!next_ws && !prev_word, !prev_ws && !next_word)
    } else {
        (!next_ws, !prev_ws)
    };

    if !can_open && !can_close {
        return None;
    }
    Some(DelimRun {
        pos,
        len: run_len,
        orig_len: run_len,
        ch,
        can_open,
        can_close,
    })
}

/// Resolve emphasis / strike / highlight delimiters in `[bottom..]` in linear
/// time using CommonMark's `openers_bottom` table, then enforce `[INV-SPAN-02]`
/// atomic integrity (rolling back any candidate span whose delimiter run was
/// left partially unconsumed, such as `**a*` or `*a**`).
fn resolve_delimiters(delims: &mut [DelimRun], bottom: usize, out: &mut Vec<Span>) {
    if delims.len() <= bottom + 1 {
        return;
    }

    // Track candidates together with their `(opener_idx, closer_idx)` so we
    // can atomically drop spans backed by a partially broken delimiter run.
    let mut candidates: Vec<(usize, usize, Span)> = Vec::new();
    // 4 delimiter chars × 3 length-mod-3 × 2 closer_can_open = 24 slots.
    let mut openers_bottom = [bottom; 24];

    let mut c = bottom;
    while c < delims.len() {
        if !delims[c].can_close || delims[c].len == 0 {
            c += 1;
            continue;
        }
        let ch = delims[c].ch;
        let slot = delim_slot(ch, delims[c].orig_len, delims[c].can_open);
        let floor = openers_bottom[slot].max(bottom);

        let mut found = None;
        let mut o = c;
        while o > floor {
            o -= 1;
            let op = delims[o];
            let cl = delims[c];
            if op.ch != ch || !op.can_open || op.len == 0 {
                continue;
            }
            // Non-empty interior required.
            if op.end() >= cl.pos {
                continue;
            }
            // CommonMark rule of 3 for `*` / `_`.
            if matches!(ch, b'*' | b'_')
                && (op.can_close || cl.can_open)
                && (op.orig_len + cl.orig_len) % 3 == 0
                && (op.orig_len % 3 != 0 || cl.orig_len % 3 != 0)
            {
                continue;
            }
            found = Some(o);
            break;
        }

        if let Some(o_idx) = found {
            let use_len = match ch {
                b'~' | b'=' => 2,
                _ => {
                    if delims[o_idx].len >= 2 && delims[c].len >= 2 {
                        2
                    } else {
                        1
                    }
                }
            };
            let kind = match (ch, use_len) {
                (b'~', _) => SpanKind::Strike,
                (b'=', _) => SpanKind::Highlight,
                (_, 2) => SpanKind::Bold,
                _ => SpanKind::Italic,
            };
            let open_end = delims[o_idx].end();
            let open_start = open_end - use_len;
            let close_start = delims[c].pos;
            let close_end = close_start + use_len;

            candidates.push((
                o_idx,
                c,
                Span {
                    kind,
                    start: open_start,
                    end: close_end,
                    inner: open_end..close_start,
                    url: None,
                },
            ));

            delims[o_idx].len -= use_len;
            delims[c].pos += use_len;
            delims[c].len -= use_len;

            // Deactivate any unmatched delimiters strictly between opener and
            // closer so crossing/overlapping spans can never form.
            for mid in &mut delims[o_idx + 1..c] {
                mid.can_open = false;
                mid.can_close = false;
            }

            if delims[c].len == 0 {
                c += 1;
            }
        } else {
            openers_bottom[slot] = c;
            // Do not zero `delims[c].len` here: keeping the unconsumed count
            // intact lets the atomic-integrity check below detect a half-used
            // closer run such as `*a**`.
            c += 1;
        }
    }

    // Atomic integrity (`[INV-SPAN-02]`): if a delimiter run participated in a
    // match yet still has unconsumed characters (e.g. `**a*` or `*a**`), drop
    // the half-matched span so broken syntax degrades cleanly to literal text.
    let mut bad = vec![false; delims.len()];
    for (i, d) in delims.iter().enumerate().skip(bottom) {
        if d.len > 0 && d.len < d.orig_len {
            bad[i] = true;
        }
    }
    // Propagate: if dropping a span orphans the partner run, mark it too.
    loop {
        let mut changed = false;
        for &(o, cl, _) in &candidates {
            if bad[o] ^ bad[cl] {
                bad[o] = true;
                bad[cl] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for (o, cl, span) in candidates {
        if !bad[o] && !bad[cl] {
            out.push(span);
        }
    }
}

fn delim_slot(ch: u8, orig_len: usize, can_open: bool) -> usize {
    let family = match ch {
        b'*' => 0,
        b'_' => 1,
        b'~' => 2,
        _ => 3,
    };
    family * 6 + (orig_len % 3) * 2 + usize::from(can_open)
}

/// Enclosed content must be non-empty and not padded with whitespace.
fn valid_inner(s: &str) -> bool {
    !s.is_empty()
        && !s.chars().next().is_some_and(char::is_whitespace)
        && !s.chars().next_back().is_some_and(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(SpanKind, usize, usize)> {
        scan(text)
            .iter()
            .map(|s| (s.kind, s.start, s.end))
            .collect()
    }

    #[test]
    fn scans_bold_italic_code_strike_math_highlight() {
        assert_eq!(kinds("**b**"), vec![(SpanKind::Bold, 0, 5)]);
        assert_eq!(kinds("*i*"), vec![(SpanKind::Italic, 0, 3)]);
        assert_eq!(kinds("__b__"), vec![(SpanKind::Bold, 0, 5)]);
        assert_eq!(kinds("_i_"), vec![(SpanKind::Italic, 0, 3)]);
        assert_eq!(kinds("`c`"), vec![(SpanKind::Code, 0, 3)]);
        assert_eq!(kinds("~~s~~"), vec![(SpanKind::Strike, 0, 5)]);
        assert_eq!(kinds("==h=="), vec![(SpanKind::Highlight, 0, 5)]);
        assert_eq!(kinds("$x$"), vec![(SpanKind::Math, 0, 3)]);
    }

    #[test]
    fn nested_and_combined_formatting_parses_cleanly() {
        // Bold + italic `***x***`
        assert_eq!(
            kinds("***x***"),
            vec![(SpanKind::Italic, 0, 7), (SpanKind::Bold, 1, 6)]
        );
        // Bold containing italic and code
        let src = "**bold *italic* `code` end**";
        let s = scan(src);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].kind, SpanKind::Bold);
        assert_eq!(&src[s[0].inner.clone()], "bold *italic* `code` end");
        assert_eq!(s[1].kind, SpanKind::Italic);
        assert_eq!(&src[s[1].inner.clone()], "italic");
        assert_eq!(s[2].kind, SpanKind::Code);
        assert_eq!(&src[s[2].inner.clone()], "code");

        // Bold inside link label
        let link = "[**bold link**](https://example.com)";
        let ls = scan(link);
        assert_eq!(ls.len(), 2);
        assert_eq!(ls[0].kind, SpanKind::Link);
        assert_eq!(ls[1].kind, SpanKind::Bold);
        assert_eq!(&link[ls[1].inner.clone()], "bold link");
    }

    #[test]
    fn broken_pair_is_literal() {
        assert!(scan("*a").is_empty());
        assert!(scan("a*").is_empty());
        assert!(scan("**a*").is_empty());
        assert!(scan("*a**").is_empty());
        assert!(scan("****x****").is_empty());
    }

    #[test]
    fn intraword_underscores_stay_literal_while_cjk_works() {
        assert!(scan("foo_bar_baz").is_empty());
        assert!(scan("café_bar_baz").is_empty());
        assert_eq!(kinds("中文_斜体_中文"), vec![(SpanKind::Italic, 6, 14)]);
        assert_eq!(kinds("中文**“粗体”**中文").len(), 1);
    }

    #[test]
    fn commonmark_code_spans_allow_backslash_and_double_backticks() {
        let s = scan(r"`C:\` and ``a ` b`` and ` `");
        assert_eq!(s.len(), 3);
        assert_eq!(&r"`C:\` and ``a ` b`` and ` `"[s[0].inner.clone()], r"C:\");
        assert_eq!(&r"`C:\` and ``a ` b`` and ` `"[s[1].inner.clone()], "a ` b");
        assert_eq!(&r"`C:\` and ``a ` b`` and ` `"[s[2].inner.clone()], " ");

        // Single-space stripping on `` ` ``
        let padded = scan("`` ` ``");
        assert_eq!(padded.len(), 1);
        assert_eq!(&"`` ` ``"[padded[0].inner.clone()], "`");
    }

    #[test]
    fn escaped_delimiters_are_recorded_and_literal() {
        let r = scan_detailed(r"\*a\*");
        assert!(r.spans.is_empty());
        assert_eq!(r.escapes, vec![0, 3]);

        let r2 = scan_detailed(r"\\*a*");
        assert_eq!(r2.escapes, vec![0]);
        assert_eq!(r2.spans.len(), 1);

        // Escaped non-ASCII never panics or slices mid-char.
        let r3 = scan_detailed(r"\中*a*");
        assert!(r3.escapes.is_empty());
        assert_eq!(r3.spans.len(), 1);
    }

    #[test]
    fn padded_inner_stays_literal() {
        assert!(scan("** a **").is_empty());
        assert!(scan("* a*").is_empty());
    }

    #[test]
    fn links_handle_balanced_parens_escapes_and_autolinks() {
        let wiki = "see [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)) end";
        let s = scan(wiki);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].kind, SpanKind::Link);
        assert_eq!(
            s[0].url.as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust_(programming_language)")
        );

        let auto = "visit <https://example.com/a> now";
        let a = scan(auto);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].kind, SpanKind::Link);
        assert_eq!(a[0].url.as_deref(), Some("https://example.com/a"));

        let escaped = r"[esc](https://example.com/a\(1\))";
        let e = scan(escaped);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].url.as_deref(), Some("https://example.com/a(1)"));
    }

    #[test]
    fn currency_is_not_misread_as_inline_math() {
        assert!(scan("costs $5-$10 or $5+$10 or ($10/$20)").is_empty());
        assert_eq!(kinds("$E = mc^2$"), vec![(SpanKind::Math, 0, 10)]);
        // Underscores inside math stay opaque (not italic).
        let math = scan("$a_1 + b_2$");
        assert_eq!(math.len(), 1);
        assert_eq!(math[0].kind, SpanKind::Math);
    }

    #[test]
    fn images_parse_with_and_without_alt_text() {
        let hash = "a".repeat(64);
        let src = format!("before ![arch](blob://{hash}) and ![](blob://{hash}) after");
        let s = scan(&src);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].kind, SpanKind::Image);
        assert_eq!(&src[s[0].inner.clone()], "arch");
        assert_eq!(s[1].kind, SpanKind::Image);
        assert_eq!(&src[s[1].inner.clone()], "");

        let esc = format!(r"\![alt](blob://{hash})");
        let es = scan(&esc);
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].kind, SpanKind::Link);
    }

    #[test]
    fn pathological_unmatched_delimiters_stay_linear() {
        let mut s = String::new();
        for _ in 0..5000 {
            s.push_str("[tag] * $ ");
        }
        assert!(scan(&s).is_empty());

        // Single unmatched backtick + single unmatched `$` among thousands of
        // words must also stay linear without rescanning to EOF repeatedly.
        let mut s2 = String::from("` ");
        for _ in 0..5000 {
            s2.push_str("word ");
        }
        s2.push_str("$5-$10 ");
        assert!(scan(&s2).is_empty());
    }

    #[test]
    fn multibyte_inner_offsets_are_byte_exact() {
        let s = scan("前 *斜体* 后");
        assert_eq!(s.len(), 1);
        assert_eq!(&"前 *斜体* 后"[s[0].inner.clone()], "斜体");
    }
}
