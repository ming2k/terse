//! Inline span scanning with atomic integrity.
//!
//! The block text is the single authority for inline syntax: delimiters are
//! real, user-visible characters. A *span* is a balanced, boundary-valid
//! delimiter pair; it exists only while the text keeps it intact. Breaking a
//! pair (`*a*` → `*a`) removes the span on the next scan, so the remnant
//! renders literally — with zero special cases.

use std::ops::Range;

/// Inline formatting vocabulary. The kind names the *rendered* form of a span,
/// never a stored range: ranges derive from [`scan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SpanKind {
    Bold,
    Italic,
    Strike,
    Code,
    Link,
    /// Inline image `![alt](url)`: the destination may be a managed `blob://`
    /// URI or an external URL.
    Image,
    /// Inline math `$E = mc^2$`: the covered text is LaTeX source.
    Math,
}

impl SpanKind {
    /// The opener delimiter for this kind. Links have a special opener `[`,
    /// images `![`; the closer is `](url)` (see [`Span::close`]).
    pub fn opener(self) -> &'static str {
        match self {
            SpanKind::Bold => "**",
            SpanKind::Italic => "*",
            SpanKind::Strike => "~~",
            SpanKind::Code => "`",
            SpanKind::Link => "[",
            SpanKind::Image => "![",
            SpanKind::Math => "$",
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
    /// For `Link`, the destination URL parsed from the closer `](url)`.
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

    /// True when both `open` and `close` are within `[lo, hi]` (used to pick
    /// the innermost stable delimiter for wrapping-free toggles).
    pub fn contains_pos(&self, pos: usize) -> bool {
        self.start <= pos && pos <= self.end
    }

    /// The same span with every range shifted right by `delta`. Used when a
    /// scan ran over a slice (a block's content) but the caller needs source
    /// coordinates (block-then-inline ordering).
    pub fn shifted(mut self, delta: usize) -> Span {
        self.start += delta;
        self.end += delta;
        self.inner = self.inner.start + delta..self.inner.end + delta;
        self
    }
}

/// Scan `text` for balanced spans, left to right, greedily by delimiter
/// priority (`**`, `~~`, `[..](..)`, `*`, `` ` ``, `$`). Overlaps never occur:
/// a match consumes its whole byte range before scanning continues.
///
/// Guards (all deliberately integrity-first; pathological delimiter runs such
/// as `***x***` fall back to literal text rather than half-matching):
/// - escaped delimiters (`\*`) never open or close;
/// - a delimiter inside a longer run of the same character is never a
///   standalone delimiter (no `*` inside `**`);
/// - inner text must be non-empty and not whitespace-padded;
/// - a link's URL must be non-empty and whitespace-free.
pub fn scan(text: &str) -> Vec<Span> {
    let b = text.as_bytes();
    let mut out: Vec<Span> = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 2; // escaped char: skip both bytes
            continue;
        }
        let Some(span) = match_at(text, b, i) else {
            i += 1;
            continue;
        };
        i = span.end.max(i + 1);
        out.push(span);
    }
    out
}

/// Does `text[..pos]` end with an unescaped, standalone delimiter run that is
/// still *open* (an unmatched opener)? Used by rendering to style the span
/// being typed as it forms. Returns the opener start when found.
pub fn open_span_at(text: &str, pos: usize) -> Option<(SpanKind, usize)> {
    let cut = floor_boundary(text, pos);
    let spans = scan(text);
    // A span covering `cut` means the position is inside a complete atom.
    if spans.iter().any(|s| s.start < cut && cut < s.end) {
        return None;
    }
    // Look for an unmatched opener whose byte range ends at/just before cut.
    for (delim, kind) in [
        ("**", SpanKind::Bold),
        ("~~", SpanKind::Strike),
        ("*", SpanKind::Italic),
        ("`", SpanKind::Code),
        ("$", SpanKind::Math),
    ] {
        let mut from = 0usize;
        while let Some(rel) = text[from..cut].find(delim) {
            let start = from + rel;
            from = start + 1;
            if is_escaped(text, start) {
                continue;
            }
            if !standalone(text, start, delim.len()) {
                continue;
            }
            let after = start + delim.len();
            if after > cut {
                continue;
            }
            let inner = &text[after..cut];
            if inner.is_empty() || inner.ends_with(char::is_whitespace) {
                continue;
            }
            // No closer already consumed this opener.
            let closed = spans
                .iter()
                .any(|s| s.kind == kind && s.start == start && s.end <= cut);
            if !closed {
                return Some((kind, start));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Toggle grammar (wrap / unwrap are plain text edits)
// ---------------------------------------------------------------------------

/// Wrap `range` in `kind`'s delimiters. Returns the byte delta applied before
/// the caret when the caret sits at `caret`.
pub fn wrap(text: &mut String, range: Range<usize>, kind: SpanKind) -> i64 {
    let (open, close) = delimiters(kind, None);
    text.insert_str(range.end, &close);
    text.insert_str(range.start, &open);
    (open.len() + close.len()) as i64
}

/// Unwrap an existing span (remove both delimiters). Returns the byte delta
/// applied before the caret.
pub fn unwrap(text: &mut String, span: &Span) -> i64 {
    let close = span.close();
    text.replace_range(close.clone(), "");
    let open = span.open();
    text.replace_range(open.clone(), "");
    -((close.len() + open.len()) as i64)
}

/// Delimiter pair for `kind`; links carry their URL in the closer.
pub fn delimiters(kind: SpanKind, url: Option<&str>) -> (String, String) {
    match kind {
        SpanKind::Bold => ("**".into(), "**".into()),
        SpanKind::Italic => ("*".into(), "*".into()),
        SpanKind::Code => ("`".into(), "`".into()),
        SpanKind::Strike => ("~~".into(), "~~".into()),
        SpanKind::Link => ("[".into(), format!("]({})", url.unwrap_or(""))),
        SpanKind::Image => ("![".into(), format!("]({})", url.unwrap_or(""))),
        SpanKind::Math => ("$".into(), "$".into()),
    }
}

// ---------------------------------------------------------------------------
// Scanner internals
// ---------------------------------------------------------------------------

fn match_at(text: &str, b: &[u8], i: usize) -> Option<Span> {
    if i >= b.len() {
        return None;
    }
    if b[i] == b'*' {
        if let Some(s) = match_pair(text, i, "**", SpanKind::Bold) {
            return Some(s);
        }
        return match_pair(text, i, "*", SpanKind::Italic);
    }
    if b[i] == b'~' {
        return match_pair(text, i, "~~", SpanKind::Strike);
    }
    if b[i] == b'`' {
        return match_pair(text, i, "`", SpanKind::Code);
    }
    if b[i] == b'$' {
        return match_pair(text, i, "$", SpanKind::Math);
    }
    if b[i] == b'!' && i + 1 < b.len() && b[i + 1] == b'[' {
        return match_image(text, b, i);
    }
    if b[i] == b'[' {
        return match_link(text, b, i);
    }
    None
}

/// Symmetric delimiter pair starting at `open`.
fn match_pair(text: &str, open: usize, delim: &str, kind: SpanKind) -> Option<Span> {
    let d = delim.len();
    if !standalone(text, open, d) {
        return None;
    }
    let inner_start = open + d;
    let mut j = inner_start;
    let b = text.as_bytes();
    while j + d <= b.len() {
        if &b[j..j + d] == delim.as_bytes() && standalone(text, j, d) {
            let inner = &text[inner_start..j];
            if valid_inner(inner) {
                return Some(Span {
                    kind,
                    start: open,
                    end: j + d,
                    inner: inner_start..j,
                    url: None,
                });
            }
        }
        j += 1;
    }
    None
}

/// `![alt](url)` starting at `open` (where `b[open] == b'!'` and `b[open + 1] == b'['`).
///
/// Unlike links, images allow an empty alt text (`![](blob://...)`), because
/// pasted screenshots commonly omit a caption.
fn match_image(text: &str, b: &[u8], open: usize) -> Option<Span> {
    if b[open] != b'!' || open + 1 >= b.len() || b[open + 1] != b'[' || is_escaped(text, open) {
        return None;
    }
    let inner_start = open + 2;
    let mut i = inner_start;
    while i + 1 < b.len() {
        if b[i] == b']' && b[i + 1] == b'(' {
            let alt = &text[inner_start..i];
            if !alt.is_empty() && !valid_inner(alt) {
                return None;
            }
            let mut k = i + 2;
            while k < b.len() && b[k] != b')' {
                if b[k] == b'\n' {
                    return None;
                }
                k += 1;
            }
            if k >= b.len() {
                return None;
            }
            let url = &text[i + 2..k];
            if url.is_empty() || url.chars().any(char::is_whitespace) {
                return None;
            }
            return Some(Span {
                kind: SpanKind::Image,
                start: open,
                end: k + 1,
                inner: inner_start..i,
                url: Some(url.to_string()),
            });
        }
        if b[i] == b'\n' || b[i] == b'[' {
            return None;
        }
        i += 1;
    }
    None
}

/// `[label](url)` starting at `open`.
fn match_link(text: &str, b: &[u8], open: usize) -> Option<Span> {
    if b[open] != b'[' || is_escaped(text, open) {
        return None;
    }
    // Find the first `](` after the opener, then the closing `)`.
    let mut i = open + 1;
    while i + 1 < b.len() {
        if b[i] == b']' && b[i + 1] == b'(' {
            let label = &text[open + 1..i];
            if !valid_inner(label) {
                return None;
            }
            // URL runs to the first `)` with no whitespace inside.
            let mut k = i + 2;
            while k < b.len() && b[k] != b')' {
                if b[k] == b'\n' {
                    return None;
                }
                k += 1;
            }
            if k >= b.len() {
                return None;
            }
            let url = &text[i + 2..k];
            if url.is_empty() || url.chars().any(char::is_whitespace) {
                return None;
            }
            return Some(Span {
                kind: SpanKind::Link,
                start: open,
                end: k + 1,
                inner: open + 1..i,
                url: Some(url.to_string()),
            });
        }
        if b[i] == b'\n' || b[i] == b'[' {
            return None; // labels do not span lines or nest
        }
        i += 1;
    }
    None
}

/// `text[i..i+len]` is a delimiter that is not escaped and not part of a
/// longer run of the same byte on either side.
fn standalone(text: &str, i: usize, len: usize) -> bool {
    if is_escaped(text, i) {
        return false;
    }
    let b = text.as_bytes();
    let ch = b[i];
    if i > 0 && b[i - 1] == ch {
        return false;
    }
    let after = i + len;
    !(after < b.len() && b[after] == ch)
}

fn is_escaped(text: &str, i: usize) -> bool {
    let b = text.as_bytes();
    let mut back = 0;
    let mut k = i;
    while k > 0 && b[k - 1] == b'\\' {
        back += 1;
        k -= 1;
    }
    back % 2 == 1
}

/// Enclosed content must be non-empty and not padded with whitespace.
fn valid_inner(s: &str) -> bool {
    !s.is_empty()
        && !s.chars().next().is_some_and(char::is_whitespace)
        && !s.chars().next_back().is_some_and(char::is_whitespace)
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    if i > s.len() {
        i = s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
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
    fn scans_bold_italic_code_strike() {
        assert_eq!(kinds("**b**"), vec![(SpanKind::Bold, 0, 5)]);
        assert_eq!(kinds("*i*"), vec![(SpanKind::Italic, 0, 3)]);
        assert_eq!(kinds("`c`"), vec![(SpanKind::Code, 0, 3)]);
        assert_eq!(kinds("~~s~~"), vec![(SpanKind::Strike, 0, 5)]);
        assert_eq!(kinds("$x$"), vec![(SpanKind::Math, 0, 3)]);
    }

    #[test]
    fn spans_inside_text() {
        let s = scan("hello *a* world");
        assert_eq!(s.len(), 1);
        assert_eq!(
            (s[0].start, s[0].inner.start, s[0].inner.end, s[0].end),
            (6, 7, 8, 9)
        );
    }

    #[test]
    fn broken_pair_is_literal() {
        // The user deleted the closer: nothing is styled, `*a` stays literal.
        assert!(scan("*a").is_empty());
        assert!(scan("a*").is_empty());
        assert!(scan("**a*").is_empty());
        assert!(scan("***x***").is_empty());
    }

    #[test]
    fn escaped_delimiters_are_literal() {
        assert!(scan(r"\*a\*").is_empty());
        assert!(scan(r"\\*a*").len() == 1); // escaped backslash, live star pair
    }

    #[test]
    fn padded_inner_stays_literal() {
        assert!(scan("** a **").is_empty());
        assert!(scan("* a*").is_empty());
    }

    #[test]
    fn links_parse_with_url() {
        let s = scan("see [docs](https://x.rs) end");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].kind, SpanKind::Link);
        assert_eq!(s[0].url.as_deref(), Some("https://x.rs"));
        assert_eq!(&"see [docs](https://x.rs) end"[s[0].inner.clone()], "docs");
    }

    #[test]
    fn images_parse_with_and_without_alt_text() {
        let hash = "a".repeat(64);
        let src = format!("before ![arch](blob://{hash}) and ![](blob://{hash}) after");
        let s = scan(&src);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].kind, SpanKind::Image);
        assert_eq!(&src[s[0].inner.clone()], "arch");
        assert_eq!(s[0].url.as_deref(), Some(format!("blob://{hash}").as_str()));

        assert_eq!(s[1].kind, SpanKind::Image);
        assert_eq!(&src[s[1].inner.clone()], "");
        assert_eq!(s[1].url.as_deref(), Some(format!("blob://{hash}").as_str()));

        // Escaped `!` degrades to a link on `[alt](url)`, not an image.
        let esc = format!(r"\![alt](blob://{hash})");
        let es = scan(&esc);
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].kind, SpanKind::Link);
    }

    #[test]
    fn greedy_left_to_right_no_overlap() {
        let s = scan("*a* *b*");
        assert_eq!(s.len(), 2);
        assert!(s[0].end <= s[1].start);
    }

    #[test]
    fn multibyte_inner_offsets_are_byte_exact() {
        let s = scan("前 *斜体* 后");
        assert_eq!(s.len(), 1);
        assert_eq!(&"前 *斜体* 后"[s[0].inner.clone()], "斜体");
    }

    #[test]
    fn open_span_at_reports_unmatched_opener() {
        assert_eq!(open_span_at("*a", 2), Some((SpanKind::Italic, 0)));
        assert_eq!(open_span_at("**a", 3), Some((SpanKind::Bold, 0)));
        assert_eq!(open_span_at("*a*", 3), None); // already a complete pair
    }
}
