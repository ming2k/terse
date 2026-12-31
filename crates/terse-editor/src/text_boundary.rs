//! Byte positions for editing. Only extended grapheme boundaries are
//! addressable. Word movement groups adjacent graphemes by their first scalar.

pub use magimark::line::{has_line_break, logical_lines};
use unicode_segmentation::UnicodeSegmentation;

/// A zero-based column in the original Markdown. Each extended grapheme
/// cluster occupies one stop, including indentation and syntax characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceColumn(usize);

impl SourceColumn {
    pub fn at(line: &str, offset: usize) -> Self {
        Self(line[..floor_boundary(line, offset)].graphemes(true).count())
    }

    /// Clamp only the destination. The original column survives short lines.
    pub fn offset(self, line: &str) -> usize {
        line.grapheme_indices(true)
            .nth(self.0)
            .map_or(line.len(), |(i, _)| i)
    }
}

/// Horizontal movement direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
}

/// Snap `offset` down to a grapheme boundary in `text`, clamped to
/// `text.len()`.
#[inline]
pub(crate) fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut off = offset.min(text.len());
    while off > 0 && !text.is_char_boundary(off) {
        off -= 1;
    }
    let mut cursor = unicode_segmentation::GraphemeCursor::new(off, text.len(), true);
    if cursor.is_boundary(text, 0) == Ok(false) {
        return cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0);
    }
    off
}

/// A splice may combine text on both sides into one grapheme. The caret
/// follows the resulting cluster so the next keystroke cannot precede
/// the text just inserted. Pointer input continues to snap down.
pub(crate) fn after_splice(text: &str, offset: usize) -> usize {
    let start = floor_boundary(text, offset);
    if start == offset {
        start
    } else {
        next_boundary(text, start)
    }
}

fn next_boundary(text: &str, start: usize) -> usize {
    text[start..]
        .graphemes(true)
        .next()
        .map_or(start, |g| start + g.len())
}

pub(crate) fn move_offset(text: &str, offset: usize, dir: Dir) -> usize {
    let offset = floor_boundary(text, offset);
    match dir {
        Dir::Left => text[..offset]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0),
        Dir::Right => next_boundary(text, offset),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Space,
    Word,
    Punct,
}

#[inline]
fn word_class(grapheme: &str) -> WordClass {
    let c = grapheme.chars().next().expect("graphemes are nonempty");
    if c.is_whitespace() {
        WordClass::Space
    } else if c.is_alphanumeric() || c == '_' {
        WordClass::Word
    } else {
        WordClass::Punct
    }
}

/// Number of bytes in a run, optionally including preceding whitespace in
/// the direction of travel. All increments are whole graphemes.
fn run_bytes<'a>(clusters: impl Iterator<Item = &'a str>, skip_space: bool) -> usize {
    let mut bytes = 0;
    let mut class = None;
    for g in clusters {
        let next = word_class(g);
        match class {
            Some(current) if current != next => break,
            None if !skip_space || next != WordClass::Space => class = Some(next),
            _ => {}
        }
        bytes += g.len();
    }
    bytes
}

pub(crate) fn move_word_offset(text: &str, offset: usize, dir: Dir) -> usize {
    let at = floor_boundary(text, offset);
    match dir {
        Dir::Left => at - run_bytes(text[..at].graphemes(true).rev(), true),
        Dir::Right => at + run_bytes(text[at..].graphemes(true), true),
    }
}

/// The same-class run under the pointer, or the last run at end of text.
pub fn word_range(text: &str, offset: usize) -> (usize, usize) {
    let at = floor_boundary(text, offset);
    let end = at + run_bytes(text[at..].graphemes(true), false);
    (
        end - run_bytes(text[..end].graphemes(true).rev(), false),
        end,
    )
}
