//! Editor state: document + selection + primitive editing & navigation ops.
//!
//! Because a block is its Markdown source, every editing
//! primitive operates directly on UTF-8 byte offsets within `Block::text` and
//! snaps to char / grapheme boundaries so slicing can never panic.

use unicode_segmentation::UnicodeSegmentation;

use crate::model::{Block, BlockId, BlockKind, Doc};
use crate::span::SpanKind;

/// A position inside a document: a block id plus a UTF-8 byte offset within
/// that block's `text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    pub block: BlockId,
    pub offset: usize,
}

impl Position {
    #[inline]
    pub const fn new(block: BlockId, offset: usize) -> Self {
        Self { block, offset }
    }
}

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

/// An anchor–focus selection. When `anchor == focus`, the selection is a
/// collapsed caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Selection {
    pub anchor: Position,
    pub focus: Position,
}

impl Selection {
    #[inline]
    pub const fn caret(pos: Position) -> Self {
        Self {
            anchor: pos,
            focus: pos,
        }
    }

    #[inline]
    pub fn is_caret(&self) -> bool {
        self.anchor == self.focus
    }

    /// Resolve document order once, then clip to each block in constant time.
    pub fn coverage(self, doc: &Doc) -> impl Fn(usize, &crate::model::Block) -> Option<Selection> {
        let (start, end) = self.ordered(doc);
        let bounds = doc.index_of(start.block).zip(doc.index_of(end.block));
        move |i, block| {
            let (a, b) = bounds?;
            (a <= i && i <= b).then(|| Selection {
                anchor: Position::new(block.id, if i == a { start.offset } else { 0 }),
                focus: Position::new(block.id, if i == b { end.offset } else { block.text.len() }),
            })
        }
    }

    /// Return `(start, end)` ordered in document order.
    pub fn ordered(&self, doc: &Doc) -> (Position, Position) {
        if self.anchor.block == self.focus.block {
            if self.anchor.offset <= self.focus.offset {
                (self.anchor, self.focus)
            } else {
                (self.focus, self.anchor)
            }
        } else {
            let ai = doc.index_of(self.anchor.block).unwrap_or(0);
            let fi = doc.index_of(self.focus.block).unwrap_or(0);
            if ai <= fi {
                (self.anchor, self.focus)
            } else {
                (self.focus, self.anchor)
            }
        }
    }
}

/// Horizontal movement direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Space,
    Word,
    Punct,
}

#[inline]
fn word_class(c: char) -> WordClass {
    if c.is_whitespace() {
        WordClass::Space
    } else if c.is_alphanumeric() || c == '_' {
        WordClass::Word
    } else {
        WordClass::Punct
    }
}

/// Snap `offset` down to a valid UTF-8 char boundary in `text`, clamped to
/// `text.len()`.
#[inline]
fn floor_boundary(text: &str, offset: usize) -> usize {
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

/// Return the `(start, end)` UTF-8 byte range of the word (or contiguous
/// same-class run) surrounding `offset` in `text`. Used for double-click word
/// selection.
pub fn word_range(text: &str, offset: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let off = floor_boundary(text, offset);
    let (probe, ch) = if let Some(c) = text[off..].chars().next() {
        (off, c)
    } else if let Some((i, c)) = text[..off].char_indices().next_back() {
        (i, c)
    } else {
        return (0, 0);
    };
    let cls = word_class(ch);
    let mut start = probe;
    while let Some((i, c)) = text[..start].char_indices().next_back() {
        if word_class(c) == cls {
            start = i;
        } else {
            break;
        }
    }
    let mut end = probe + ch.len_utf8();
    while let Some(c) = text[end..].chars().next() {
        if word_class(c) == cls {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    (start, end)
}

/// Remove up to `levels` indentation levels (each 2 spaces or 1 tab) from the
/// start of `block.text`. Returns the number of bytes removed.
fn shed_indent(block: &mut Block, levels: u8) -> usize {
    let mut removed = 0usize;
    for _ in 0..levels {
        if block.text.starts_with("  ") {
            block.text.drain(..2);
            removed += 2;
        } else if block.text.starts_with('\t') || block.text.starts_with(' ') {
            block.text.drain(..1);
            removed += 1;
        } else {
            break;
        }
    }
    removed
}

/// Headless editor holding the live [`Doc`] and [`Selection`].
#[derive(Debug, Clone)]
pub struct Editor {
    doc: Doc,
    sel: Selection,
}

impl Editor {
    pub fn new(doc: Doc) -> Self {
        let first = doc.blocks.first().map(|b| b.id).unwrap_or(BlockId::ROOT);
        let mut ed = Self {
            doc,
            sel: Selection::caret(Position::new(first, 0)),
        };
        ed.sanitize();
        ed
    }

    #[inline]
    pub fn doc(&self) -> &Doc {
        &self.doc
    }

    #[inline]
    pub fn doc_mut(&mut self) -> &mut Doc {
        &mut self.doc
    }

    #[inline]
    pub fn selection(&self) -> Selection {
        self.sel
    }

    pub fn set_selection(&mut self, sel: Selection) {
        self.sel.focus = self.snap_position(sel.focus);
        self.sel.anchor = self.snap_position(sel.anchor);
    }

    /// Collapse the selection onto the focus (caret).
    pub fn collapse(&mut self) {
        self.sel.anchor = self.sel.focus;
    }

    /// Clamp a position's offset to its block's text and snap it down to a
    /// char boundary. Unknown blocks pass through (sanitize() drops them).
    fn snap_position(&self, p: Position) -> Position {
        let Some(b) = self.doc.get(p.block) else {
            return p;
        };
        Position {
            offset: floor_boundary(&b.text, p.offset),
            ..p
        }
    }

    /// Caret position (== collapsed focus), or the focus if there's a range.
    pub fn caret(&self) -> Position {
        self.sel.focus
    }

    /// Ensure the selection is a valid caret inside a real block; if not,
    /// drop it to the start of the first block. Offsets are also snapped down
    /// to char boundaries so later edits never slice mid-char.
    pub fn sanitize(&mut self) {
        let Some(b) = self.doc.get(self.sel.focus.block) else {
            let first = self
                .doc
                .blocks
                .first()
                .map(|b| b.id)
                .unwrap_or(BlockId::ROOT);
            self.sel = Selection::caret(Position::new(first, 0));
            return;
        };
        let off = floor_boundary(&b.text, self.sel.focus.offset);
        self.sel.focus.offset = off;
        let off2 = self
            .doc
            .get(self.sel.anchor.block)
            .map(|b| floor_boundary(&b.text, self.sel.anchor.offset))
            .unwrap_or(0);
        self.sel.anchor.offset = off2;
    }

    // ----------------- queries used by the renderer -----------------

    /// Byte offset after moving one grapheme in `dir` inside `block`'s text.
    /// A non-boundary or out-of-range `offset` is snapped/clamped first.
    pub fn move_offset(text: &str, offset: usize, dir: Dir) -> usize {
        let offset = floor_boundary(text, offset);
        match dir {
            Dir::Left => text[..offset]
                .grapheme_indices(true)
                .next_back()
                .map(|(i, _)| i)
                .unwrap_or(0),
            Dir::Right => text[offset..]
                .graphemes(true)
                .next()
                .map(|g| offset + g.len())
                .unwrap_or(offset),
        }
    }

    /// Move an offset within a block to the previous or next word boundary.
    pub fn move_word_offset(text: &str, offset: usize, dir: Dir) -> usize {
        let offset = floor_boundary(text, offset);
        match dir {
            Dir::Left => {
                if offset == 0 {
                    return 0;
                }
                let mut cur = offset;
                while let Some((i, c)) = text[..cur].char_indices().next_back() {
                    if word_class(c) == WordClass::Space {
                        cur = i;
                    } else {
                        break;
                    }
                }
                if cur == 0 {
                    return 0;
                }
                let Some((i, c)) = text[..cur].char_indices().next_back() else {
                    return 0;
                };
                let target_class = word_class(c);
                cur = i;
                while let Some((i, c)) = text[..cur].char_indices().next_back() {
                    if word_class(c) == target_class {
                        cur = i;
                    } else {
                        break;
                    }
                }
                cur
            }
            Dir::Right => {
                if offset >= text.len() {
                    return text.len();
                }
                let mut cur = offset;
                while let Some(c) = text[cur..].chars().next() {
                    if word_class(c) == WordClass::Space {
                        cur += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if cur >= text.len() {
                    return text.len();
                }
                let Some(c) = text[cur..].chars().next() else {
                    return text.len();
                };
                let target_class = word_class(c);
                cur += c.len_utf8();
                while let Some(c) = text[cur..].chars().next() {
                    if word_class(c) == target_class {
                        cur += c.len_utf8();
                    } else {
                        break;
                    }
                }
                cur
            }
        }
    }

    // ----------------- navigation -----------------

    /// Move the focus one grapheme left or right (crossing block boundaries).
    pub fn move_focus(&mut self, dir: Dir) {
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        let text = &self.doc.blocks[idx].text;
        match dir {
            Dir::Left => {
                if p.offset > 0 {
                    self.sel.focus.offset = Self::move_offset(text, p.offset, Dir::Left);
                } else if idx > 0 {
                    let prev = &self.doc.blocks[idx - 1];
                    self.sel.focus = Position::new(prev.id, prev.text.len());
                }
            }
            Dir::Right => {
                if p.offset < text.len() {
                    self.sel.focus.offset = Self::move_offset(text, p.offset, Dir::Right);
                } else if idx + 1 < self.doc.blocks.len() {
                    let next = &self.doc.blocks[idx + 1];
                    self.sel.focus = Position::new(next.id, 0);
                }
            }
        }
    }

    /// Move the focus one word left or right (crossing block boundaries).
    pub fn move_word(&mut self, dir: Dir) {
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        let text = &self.doc.blocks[idx].text;
        match dir {
            Dir::Left => {
                if p.offset > 0 {
                    self.sel.focus.offset = Self::move_word_offset(text, p.offset, Dir::Left);
                } else if idx > 0 {
                    let prev = &self.doc.blocks[idx - 1];
                    self.sel.focus = Position::new(prev.id, prev.text.len());
                }
            }
            Dir::Right => {
                if p.offset < text.len() {
                    self.sel.focus.offset = Self::move_word_offset(text, p.offset, Dir::Right);
                } else if idx + 1 < self.doc.blocks.len() {
                    let next = &self.doc.blocks[idx + 1];
                    self.sel.focus = Position::new(next.id, 0);
                }
            }
        }
    }

    /// Move focus to the adjacent block (`up == true` -> previous, else next).
    pub fn move_block(&mut self, up: bool) {
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        if up {
            if idx > 0 {
                let target = &self.doc.blocks[idx - 1];
                self.sel.focus = Position::new(
                    target.id,
                    SourceColumn::at(&self.doc.blocks[idx].text, p.offset).offset(&target.text),
                );
            } else {
                self.sel.focus.offset = 0;
            }
        } else if idx + 1 < self.doc.blocks.len() {
            let target = &self.doc.blocks[idx + 1];
            self.sel.focus = Position::new(
                target.id,
                SourceColumn::at(&self.doc.blocks[idx].text, p.offset).offset(&target.text),
            );
        } else {
            self.sel.focus.offset = self.doc.blocks[idx].text.len();
        }
    }

    /// Move focus to start (`to_start == true`) or end of the current block.
    pub fn move_line_end(&mut self, to_start: bool) {
        let p = self.sel.focus;
        let Some(b) = self.doc.get(p.block) else {
            return;
        };
        self.sel.focus.offset = if to_start { 0 } else { b.text.len() };
    }

    /// Move focus to the very start or very end of the document.
    pub fn move_document_edge(&mut self, to_start: bool) {
        if to_start {
            if let Some(first) = self.doc.blocks.first() {
                self.sel.focus = Position::new(first.id, 0);
            }
        } else if let Some(last) = self.doc.blocks.last() {
            self.sel.focus = Position::new(last.id, last.text.len());
        }
    }

    // ----------------- mutations -----------------

    /// Delete the active selection range (single-block or multi-block).
    /// Returns `true` if the document was modified.
    pub fn delete_selection(&mut self) -> bool {
        if self.sel.is_caret() {
            return false;
        }
        let (from, to) = self.sel.ordered(&self.doc);
        if from.block == to.block {
            let mut changed = false;
            if let Some(b) = self.doc.get_mut(from.block) {
                let a = floor_boundary(&b.text, from.offset);
                let z = floor_boundary(&b.text, to.offset);
                if a < z {
                    b.text.drain(a..z);
                    changed = true;
                }
            }
            self.sel = Selection::caret(from);
            if changed {
                self.doc.bump();
            }
            return changed;
        }
        // Multi-block: merge text between the two blocks, drop the in-between.
        let from_idx = self.doc.index_of(from.block);
        let to_idx = self.doc.index_of(to.block);
        if let (Some(fi), Some(ti)) = (from_idx, to_idx) {
            let tail = self.doc.blocks[ti].text[to.offset..].to_string();
            let head = self.doc.blocks[fi].text[..from.offset].to_string();
            self.doc.blocks[fi].text = format!("{head}{tail}");
            let _removed: Vec<Block> = self.doc.blocks.drain(fi + 1..=ti).collect();
            if self.doc.blocks.is_empty() {
                let id = self.doc.reserve_id();
                self.doc.blocks.push(Block::new_paragraph(id));
            }
            self.doc.bump();
            self.sel = Selection::caret(from);
            return true;
        }
        false
    }

    /// Insert text at the current focus (replacing any active selection).
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.sel.is_caret() {
            self.delete_selection();
        }
        let p = self.sel.focus;
        let Some(b) = self.doc.get_mut(p.block) else {
            return;
        };
        let at = floor_boundary(&b.text, p.offset);
        b.text.insert_str(at, text);
        let new_off = at + text.len();
        self.sel = Selection::caret(Position::new(p.block, new_off));
        self.doc.bump();
    }

    /// Backspace one grapheme (or merge with the previous block at offset 0).
    pub fn backspace(&mut self) {
        if !self.sel.is_caret() {
            self.delete_selection();
            return;
        }
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        if p.offset > 0 {
            let b = &mut self.doc.blocks[idx];
            let prev = Self::move_offset(&b.text, p.offset, Dir::Left);
            b.text.drain(prev..p.offset);
            self.sel = Selection::caret(Position::new(p.block, prev));
            self.doc.bump();
            return;
        }
        // At offset 0: merge with previous block if any.
        if idx > 0 {
            let cur_text = self.doc.blocks.remove(idx).text;
            let prev = &mut self.doc.blocks[idx - 1];
            let join_off = prev.text.len();
            prev.text.push_str(&cur_text);
            let prev_id = prev.id;
            self.sel = Selection::caret(Position::new(prev_id, join_off));
            self.doc.bump();
        }
    }

    /// Forward-delete one grapheme (or merge with the next block at block end).
    pub fn delete_forward(&mut self) {
        if !self.sel.is_caret() {
            self.delete_selection();
            return;
        }
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        let len = self.doc.blocks[idx].text.len();
        if p.offset < len {
            let b = &mut self.doc.blocks[idx];
            let next = Self::move_offset(&b.text, p.offset, Dir::Right);
            b.text.drain(p.offset..next);
            self.doc.bump();
            return;
        }
        if idx + 1 < self.doc.blocks.len() {
            let next_text = self.doc.blocks.remove(idx + 1).text;
            self.doc.blocks[idx].text.push_str(&next_text);
            self.doc.bump();
        }
    }

    /// Delete one word backward (or merge with previous block at offset 0).
    pub fn backspace_word(&mut self) {
        if !self.sel.is_caret() {
            self.delete_selection();
            return;
        }
        let p = self.sel.focus;
        if p.offset == 0 {
            self.backspace();
            return;
        }
        let Some(b) = self.doc.get_mut(p.block) else {
            return;
        };
        let prev = Self::move_word_offset(&b.text, p.offset, Dir::Left);
        if prev < p.offset {
            b.text.drain(prev..p.offset);
            self.sel = Selection::caret(Position::new(p.block, prev));
            self.doc.bump();
        }
    }

    /// Delete one word forward (or merge with next block at block end).
    pub fn delete_word(&mut self) {
        if !self.sel.is_caret() {
            self.delete_selection();
            return;
        }
        let p = self.sel.focus;
        let Some(b) = self.doc.get_mut(p.block) else {
            return;
        };
        if p.offset >= b.text.len() {
            self.delete_forward();
            return;
        }
        let next = Self::move_word_offset(&b.text, p.offset, Dir::Right);
        if next > p.offset {
            b.text.drain(p.offset..next);
            self.doc.bump();
        }
    }

    /// Split the current block at the caret (Enter).
    pub fn split_block(&mut self) {
        self.split_with_continuation(true);
    }
    pub(crate) fn split_with_continuation(&mut self, continue_markers: bool) {
        if !self.sel.is_caret() {
            self.delete_selection();
        }
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        let shape = self.doc.blocks[idx].shape();
        let text = self.doc.blocks[idx].text.clone();

        if shape.literal {
            let content_start = shape.content.start;
            let content_end = shape.content.end;
            let body = &text[shape.content.clone()];
            let caret_in_body = p.offset >= content_start && p.offset <= content_end;
            let caret_line = if caret_in_body {
                let rel = p.offset - content_start;
                let line_start = body[..rel].rfind('\n').map_or(0, |i| i + 1);
                let line_end = body[rel..].find('\n').map_or(body.len(), |i| rel + i);
                Some((&body[line_start..line_end], line_end + 1 == body.len()))
            } else {
                None
            };
            let on_final_empty_line = shape.close.is_some()
                && body.ends_with('\n')
                && caret_line.is_some_and(|(line, is_last)| line.trim().is_empty() && is_last);
            if on_final_empty_line {
                let b = &mut self.doc.blocks[idx];
                b.text.remove(content_end - 1);
                let new_id = self.doc.reserve_id();
                self.doc
                    .blocks
                    .insert(idx + 1, Block::new_paragraph(new_id));
                self.sel = Selection::caret(Position::new(new_id, 0));
                self.doc.bump();
                return;
            }
            let b = &mut self.doc.blocks[idx];
            b.text.insert(p.offset, '\n');
            self.sel = Selection::caret(Position::new(p.block, p.offset + 1));
            self.doc.bump();
            return;
        }

        // Enter in an empty structured block exits the structure.
        let content_is_empty = shape.content.is_empty();
        if content_is_empty && shape.is_structured() {
            let b = &mut self.doc.blocks[idx];
            if shape.indent > 0 {
                let removed = shed_indent(b, 1);
                self.sel =
                    Selection::caret(Position::new(p.block, p.offset.saturating_sub(removed)));
            } else {
                b.text.drain(shape.indent_range.start..shape.marker.end);
                self.sel = Selection::caret(Position::new(p.block, 0));
            }
            self.doc.bump();
            return;
        }

        // Standard split at caret offset.
        let cut = floor_boundary(&text, p.offset);
        let tail_str = text[cut..].to_string();
        self.doc.blocks[idx].text.truncate(cut);

        // Continue list / quote markers when splitting inside content.
        let prefix = if continue_markers && cut >= shape.content.start {
            continuation_prefix(&text, &shape)
        } else {
            String::new()
        };
        let caret_off = prefix.len();
        let new_text = format!("{prefix}{tail_str}");
        let new_id = self.doc.reserve_id();
        self.doc
            .blocks
            .insert(idx + 1, Block::new(new_id, new_text));
        self.sel = Selection::caret(Position::new(new_id, caret_off));
        self.doc.bump();
    }

    /// Change the focused block's kind by rewriting its marker prefix.
    pub fn set_block_kind(&mut self, kind: BlockKind) {
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        let b = &mut self.doc.blocks[idx];
        let shape = b.shape();
        if shape.kind == kind {
            return;
        }
        let indent_str = b.text[shape.indent_range.clone()].to_string();
        let content = b.text[shape.content.clone()].to_string();
        let old_content_start = shape.content.start;

        let (new_text, new_content_start) = match kind {
            BlockKind::Paragraph => (content, 0),
            BlockKind::Heading { level } => {
                let hashes = "#".repeat(level.clamp(1, BlockKind::MAX_HEADING) as usize);
                let pref = format!("{hashes} ");
                let cs = pref.len();
                (format!("{pref}{content}"), cs)
            }
            BlockKind::Quote => {
                let pref = format!("{indent_str}> ");
                let cs = pref.len();
                (format!("{pref}{content}"), cs)
            }
            BlockKind::Bullet => {
                let pref = format!("{indent_str}- ");
                let cs = pref.len();
                (format!("{pref}{content}"), cs)
            }
            BlockKind::Ordered => {
                let pref = format!("{indent_str}1. ");
                let cs = pref.len();
                (format!("{pref}{content}"), cs)
            }
            BlockKind::Task { done } => {
                let mark = if done { "x" } else { " " };
                let pref = format!("{indent_str}- [{mark}] ");
                let cs = pref.len();
                (format!("{pref}{content}"), cs)
            }
            BlockKind::Code => {
                let pref = "```\n";
                let cs = pref.len();
                (format!("{pref}{content}\n```"), cs)
            }
            BlockKind::Math => {
                let pref = "$$\n";
                let cs = pref.len();
                (format!("{pref}{content}\n$$"), cs)
            }
            BlockKind::Divider => ("---".to_string(), 3),
        };

        let rel = p.offset.saturating_sub(old_content_start);
        let new_off = floor_boundary(&new_text, new_content_start + rel);
        b.text = new_text;
        self.sel = Selection::caret(Position::new(p.block, new_off));
        self.doc.bump();
    }

    /// Indent or outdent the focused block by one level (2 spaces).
    pub fn indent(&mut self, out: bool) {
        let p = self.sel.focus;
        let Some(b) = self.doc.get_mut(p.block) else {
            return;
        };
        if out {
            let removed = shed_indent(b, 1);
            if removed > 0 {
                self.sel.focus.offset = p.offset.saturating_sub(removed);
                self.sel.anchor = self.sel.focus;
                self.doc.bump();
            }
        } else {
            b.text.insert_str(0, "  ");
            self.sel.focus.offset = p.offset + 2;
            self.sel.anchor = self.sel.focus;
            self.doc.bump();
        }
    }

    /// Toggle an inline delimiter pair around the active selection (or insert
    /// an empty pair at the caret).
    pub fn toggle_mark(&mut self, kind: SpanKind) {
        let (open, close) = match kind {
            SpanKind::Bold => ("**", "**"),
            SpanKind::Italic => ("*", "*"),
            SpanKind::Strike => ("~~", "~~"),
            SpanKind::Code => ("`", "`"),
            SpanKind::Link => ("[", "](url)"),
            SpanKind::Image => ("![", "](url)"),
            SpanKind::Math => ("$", "$"),
        };

        let (from, to) = self.sel.ordered(&self.doc);
        if from.block != to.block {
            return;
        }
        let Some(b) = self.doc.get_mut(from.block) else {
            return;
        };
        let a = floor_boundary(&b.text, from.offset);
        let z = floor_boundary(&b.text, to.offset);

        // If already wrapped immediately outside [a, z), unwrap.
        if a >= open.len()
            && z + close.len() <= b.text.len()
            && &b.text[a - open.len()..a] == open
            && &b.text[z..z + close.len()] == close
        {
            b.text.drain(z..z + close.len());
            b.text.drain(a - open.len()..a);
            self.sel = Selection {
                anchor: Position::new(from.block, a - open.len()),
                focus: Position::new(from.block, z - open.len()),
            };
            self.doc.bump();
            return;
        }

        // Otherwise wrap [a, z).
        b.text.insert_str(z, close);
        b.text.insert_str(a, open);
        self.sel = Selection {
            anchor: Position::new(from.block, a + open.len()),
            focus: Position::new(from.block, z + open.len()),
        };
        self.doc.bump();
    }
}

/// Marker prefix carried onto the new block when splitting a list or quote.
fn continuation_prefix(text: &str, shape: &crate::block::BlockShape) -> String {
    let indent = &text[shape.indent_range.clone()];
    match shape.kind {
        BlockKind::Bullet => {
            let m = &text[shape.marker.clone()];
            format!("{indent}{m}")
        }
        BlockKind::Task { .. } => format!("{indent}- [ ] "),
        BlockKind::Ordered => {
            if let Some(num) = shape.ordered_numeral(text) {
                let digits_len = num.bytes().take_while(|b| b.is_ascii_digit()).count();
                let punct = &num[digits_len..];
                let n: u64 = num[..digits_len].parse().unwrap_or(1);
                format!("{indent}{}{punct} ", n.saturating_add(1))
            } else {
                format!("{indent}1. ")
            }
        }
        BlockKind::Quote => format!("{indent}> "),
        _ => String::new(),
    }
}

#[cfg(test)]
mod caret_tests {
    use super::*;
    #[test]
    fn pointer_offsets_never_split_combining_or_joined_graphemes() {
        for grapheme in ["e\u{301}", "👩‍💻", "🇨🇳"] {
            let text = format!("a{grapheme}b");
            for byte in 1..=grapheme.len() {
                assert_eq!(floor_boundary(&text, byte), 1);
            }
            assert_eq!(
                Editor::move_offset(&text, 1, Dir::Right),
                1 + grapheme.len()
            );
        }
    }
}
