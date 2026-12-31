//! Editor state: document + selection + primitive editing & navigation ops.
//!
//! Because a block is its Markdown source, every editing
//! primitive operates directly on UTF-8 byte offsets within `Block::text` and
//! snaps to char / grapheme boundaries so slicing can never panic.

use crate::model::{Block, BlockId, BlockKind, Doc};
use crate::selection::SelectionBounds;
pub use crate::selection::{Position, Selection};
use crate::text_boundary::{self, after_splice, floor_boundary};
pub use crate::text_boundary::{Dir, SourceColumn, word_range};
use magimark::block::{self, BlockShape};
use magimark::span::{self, SpanKind};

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
        self.sel = sel;
        self.sanitize();
    }

    /// Collapse the selection onto the focus (caret).
    pub fn collapse(&mut self) {
        self.sel.anchor = self.sel.focus;
    }

    /// Caret position (== collapsed focus), or the focus if there's a range.
    pub fn caret(&self) -> Position {
        self.sel.focus
    }

    /// Keep both endpoints on grapheme boundaries. A stale anchor must
    /// never extend a selection into an unrelated block.
    pub fn sanitize(&mut self) {
        let snap = |p: Position| {
            let block = self.doc.get(p.block)?;
            Some(Position::new(
                p.block,
                floor_boundary(&block.text, p.offset),
            ))
        };
        if let Some(focus) = snap(self.sel.focus) {
            let anchor = if self.sel.is_caret() {
                focus
            } else {
                snap(self.sel.anchor).unwrap_or(focus)
            };
            self.sel = Selection { anchor, focus };
        } else {
            let first = self
                .doc
                .blocks
                .first()
                .map(|b| b.id)
                .unwrap_or(BlockId::ROOT);
            self.sel = Selection::caret(Position::new(first, 0));
        }
    }

    // ----------------- queries used by the renderer -----------------

    /// Byte offset after moving one grapheme in `dir` inside `block`'s text.
    /// A non-boundary or out-of-range `offset` is snapped/clamped first.
    pub fn move_offset(text: &str, offset: usize, dir: Dir) -> usize {
        text_boundary::move_offset(text, offset, dir)
    }

    /// Move to the previous or next word boundary without splitting a cluster.
    pub fn move_word_offset(text: &str, offset: usize, dir: Dir) -> usize {
        text_boundary::move_word_offset(text, offset, dir)
    }

    // ----------------- navigation -----------------

    /// Move one grapheme, crossing one block boundary at either edge.
    pub fn move_focus(&mut self, dir: Dir) {
        self.move_horizontal(dir, text_boundary::move_offset);
    }

    /// Move one word, with the same inter-block stops as grapheme motion.
    pub fn move_word(&mut self, dir: Dir) {
        self.move_horizontal(dir, text_boundary::move_word_offset);
    }

    fn move_horizontal(&mut self, dir: Dir, step: fn(&str, usize, Dir) -> usize) {
        let p = self.sel.focus;
        let Some(idx) = self.doc.index_of(p.block) else {
            return;
        };
        let text = &self.doc.blocks[idx].text;
        self.sel.focus = match dir {
            Dir::Left if p.offset == 0 && idx > 0 => {
                let prev = &self.doc.blocks[idx - 1];
                Position::new(prev.id, prev.text.len())
            }
            Dir::Right if p.offset == text.len() && idx + 1 < self.doc.len() => {
                Position::new(self.doc.blocks[idx + 1].id, 0)
            }
            _ => Position::new(p.block, step(text, p.offset, dir)),
        };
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

    /// Delete exactly the range used for copying, including its separators.
    pub fn delete_selection(&mut self) -> bool {
        !self.sel.is_caret() && self.replace_text("")
    }

    /// Insert text at the current focus (replacing any active selection).
    pub fn insert_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.replace_text(text);
        }
    }

    fn replace_text(&mut self, text: &str) -> bool {
        let Some((index, mut caret)) = self.splice_selection(text) else {
            return false;
        };
        caret.offset = after_splice(&self.doc.blocks[index].text, caret.offset);
        self.sel = Selection::caret(caret);
        self.doc.bump();
        true
    }

    /// Return the exact insertion point, even if the two sides temporarily
    /// form a grapheme. The caller finishes the edit before placing the
    /// caret and committing the revision.
    fn splice_selection(&mut self, text: &str) -> Option<(usize, Position)> {
        let SelectionBounds {
            first,
            last,
            start,
            end,
        } = self.sel.bounds(&self.doc)?;
        if first == last {
            self.doc.blocks[first]
                .text
                .replace_range(start.offset..end.offset, text);
        } else {
            let (left, right) = self.doc.blocks.split_at_mut(last);
            let head = &mut left[first].text;
            head.truncate(start.offset);
            head.push_str(text);
            head.push_str(&right[0].text[end.offset..]);
            self.doc.blocks.drain(first + 1..=last);
        }
        Some((first, Position::new(start.block, start.offset + text.len())))
    }

    /// Replace the selection with grouped source in a single splice.
    /// Plain fragments join the surrounding text. Structural fragments need
    /// their own block boundaries so that markers remain at column zero.
    pub(crate) fn insert_source_blocks(&mut self, mut parts: Vec<String>, structural: bool) {
        if parts.is_empty() {
            return;
        }
        let doc = &mut self.doc;
        let Some(SelectionBounds {
            first,
            last: through,
            start,
            end,
        }) = self.sel.bounds(doc)
        else {
            return;
        };
        let head = &doc.blocks[first].text[..start.offset];
        let tail = &doc.blocks[through].text[end.offset..];
        // Keep structured Markdown standalone. Never simulate Enter here: it
        // continues markers, exits containers and can rewrite the surrounding text.
        if structural && !head.is_empty() {
            parts.insert(0, head.to_owned());
        } else {
            parts[0].insert_str(0, head);
        }
        let last = parts.len() - 1;
        let offset = parts[last].len();
        if structural && !tail.is_empty() {
            parts.push(tail.to_owned());
        } else {
            parts[last].push_str(tail);
        }
        // Preserve the identity of surviving edges. When splitting one
        // block the left fragment owns its ID, except for a standalone
        // insertion before the entire original block.
        let retain_right =
            !tail.is_empty() && (first != through || (structural && head.is_empty()));
        let right = parts.len() - 1;
        let blocks: Vec<_> = parts
            .into_iter()
            .enumerate()
            .map(|(i, source)| {
                let id = if retain_right && i == right {
                    end.block
                } else if i == 0 && (!retain_right || first != through) {
                    start.block
                } else {
                    doc.reserve_id()
                };
                Block::new(id, source)
            })
            .collect();
        let caret = Position::new(blocks[last].id, after_splice(&blocks[last].text, offset));
        doc.blocks.splice(first..=through, blocks);
        doc.bump();
        self.sel = Selection::caret(caret);
    }

    /// Extend a caret by one movement step, then delete that selection.
    /// This keeps deletion and Shift+arrow selection on the same boundaries.
    fn delete_step(&mut self, dir: Dir, step: fn(&str, usize, Dir) -> usize) {
        if self.sel.is_caret() {
            self.move_horizontal(dir, step);
        }
        self.delete_selection();
    }

    pub fn backspace(&mut self) {
        self.delete_step(Dir::Left, text_boundary::move_offset);
    }

    pub fn delete_forward(&mut self) {
        self.delete_step(Dir::Right, text_boundary::move_offset);
    }

    pub fn backspace_word(&mut self) {
        self.delete_step(Dir::Left, text_boundary::move_word_offset);
    }

    pub fn delete_word(&mut self) {
        self.delete_step(Dir::Right, text_boundary::move_word_offset);
    }

    /// Commit the second block of a split, including exits from containers.
    fn insert_after(&mut self, index: usize, source: String, offset: usize) {
        let id = self.doc.reserve_id();
        let caret = Position::new(id, after_splice(&source, offset));
        self.doc.blocks.insert(index + 1, Block::new(id, source));
        self.sel = Selection::caret(caret);
        self.doc.bump();
    }

    /// Split the current block at the caret (Enter).
    pub fn split_block(&mut self) {
        self.split_with_continuation(true);
    }
    pub(crate) fn split_with_continuation(&mut self, continue_markers: bool) {
        let Some((idx, p)) = self.splice_selection("") else {
            return;
        };
        let shape = self.doc.blocks[idx].shape();
        let text = self.doc.blocks[idx].text.clone();

        if shape.literal {
            // Pressing Enter on or after the closing fence line cleanly exits
            // the fenced block into a new paragraph below it instead of
            // appending a trailing newline that destroys `shape.close`.
            if let Some(close) = &shape.close {
                if p.offset >= close.start {
                    self.insert_after(idx, String::new(), 0);
                    return;
                }
            }
            // The final physical line can include spaces or tabs. Remove
            // the whole blank row, including its LF or CRLF, so that none
            // of its indentation becomes part of the closing fence.
            let body = shape.body(&text);
            let last = body.rfind('\n').map_or(0, |i| i + 1);
            let row_start = shape.content.start + last;
            if shape.close.is_some() && p.offset >= row_start && body[last..].trim().is_empty() {
                self.doc.blocks[idx]
                    .text
                    .drain(row_start..shape.content.end);
                self.insert_after(idx, String::new(), 0);
                return;
            }
            let b = &mut self.doc.blocks[idx];
            b.text.insert(p.offset, '\n');
            self.sel = Selection::caret(Position::new(p.block, p.offset + 1));
            self.doc.bump();
            return;
        }

        // Inside a GFM table block, Enter adds a clean template row after the
        // current row, or strips an empty trailing row and exits into a new
        // paragraph (matching lists and fenced blocks).
        if shape.kind == BlockKind::Table {
            if let Some(table) = block::parse_table(&text) {
                let ncols = table.alignments.len();
                let template = empty_table_row(ncols);
                // Check if the caret is on an empty final data row -> exit table.
                if let Some((last_row, previous)) = table.rows.split_last() {
                    let row_empty = last_row
                        .cells
                        .iter()
                        .all(|r| text[r.clone()].trim().is_empty());
                    if row_empty && p.offset >= last_row.line.start {
                        let trim_from = previous
                            .last()
                            .map_or(table.delimiter_line.end, |row| row.line.end);
                        self.doc.blocks[idx].text.truncate(trim_from);
                        self.insert_after(idx, String::new(), 0);
                        return;
                    }
                }
                // The header and delimiter form an indivisible pair.
                // Starting on either opens the first data row. Keep
                // imported CRLF pairs intact when appending or exiting.
                let line_end = table
                    .rows
                    .iter()
                    .rev()
                    .find(|row| row.line.start <= p.offset)
                    .map_or(table.delimiter_line.end, |row| row.line.end);
                let newline = &text[table.header.line.end..table.delimiter_line.start];
                let insert = format!("{newline}{template}");
                self.doc.blocks[idx].text.insert_str(line_end, &insert);
                let first_cell = line_end + newline.len() + 2;
                self.sel = Selection::caret(Position::new(p.block, first_cell));
                self.doc.bump();
                return;
            }
        }

        // Typing a GFM table line-by-line: pressing Enter on a valid delimiter
        // row (`| --- | --- |`) right beneath a matching pipe header row merges
        // both into one `BlockKind::Table` block and opens the first data row.
        if continue_markers
            && idx > 0
            && p.offset == text.len()
            && block::is_table_delimiter_row(&text).is_some()
        {
            let prev_text = self.doc.blocks[idx - 1].text.clone();
            let candidate = format!("{prev_text}\n{text}");
            if let Some(table) = block::parse_table(&candidate) {
                let template = empty_table_row(table.alignments.len());
                let prev_id = self.doc.blocks[idx - 1].id;
                let caret_off = candidate.len() + 3; // after `\n| `
                self.doc.blocks[idx - 1].text = format!("{candidate}\n{template}");
                self.doc.blocks.remove(idx);
                self.sel = Selection::caret(Position::new(prev_id, caret_off));
                self.doc.bump();
                return;
            }
        }

        // Enter exits an empty text item. A divider has no body by
        // design, so its entire marker must survive an ordinary split.
        if shape.kind.is_text_bearing() && shape.content.is_empty() && shape.is_structured() {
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
        let cut = p.offset;
        let tail_str = text[cut..].to_string();
        self.doc.blocks[idx].text.truncate(cut);

        // Continue list / quote markers when splitting inside content.
        let prefix = if continue_markers && cut >= shape.content.start {
            continuation_prefix(&text, &shape)
        } else {
            String::new()
        };
        self.insert_after(idx, format!("{prefix}{tail_str}"), prefix.len());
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
        let content = shape.body(&b.text).to_owned();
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
            BlockKind::Table => (
                format!("| {} |  |\n| --- | --- |\n|  |  |", content.trim()),
                2,
            ),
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
            self.sel.focus.offset = after_splice(&b.text, p.offset + 2);
            self.sel.anchor = self.sel.focus;
            self.doc.bump();
        }
    }

    /// Toggle a task block's checkbox state (`- [ ] ` ↔ `- [x] `) directly in
    /// its Markdown source while preserving indentation, quote prefixes and the
    /// current selection.
    pub fn toggle_task(&mut self, block: BlockId) -> bool {
        let Some(b) = self.doc.get_mut(block) else {
            return false;
        };
        let shape = b.shape();
        let BlockKind::Task { done } = shape.kind else {
            return false;
        };
        // `inner_marker` is `- [ ] ` / `* [x] ` / `+ [X] `; the check byte sits
        // at `inner_marker.start + 3`.
        let check_pos = shape.inner_marker.start + 3;
        if b.text.as_bytes().get(check_pos).is_none() {
            return false;
        }
        let replacement = if done { " " } else { "x" };
        b.text.replace_range(check_pos..check_pos + 1, replacement);
        self.doc.bump();
        true
    }

    /// Toggle an inline delimiter pair around the active selection (or unwrap
    /// an enclosing span of the same kind when the caret or selection already
    /// sits inside or exactly covers one).
    pub fn toggle_mark(&mut self, kind: SpanKind) {
        let (from, to) = self.sel.ordered(&self.doc);
        if from.block != to.block {
            return;
        }
        let Some(b) = self.doc.get_mut(from.block) else {
            return;
        };
        let a = floor_boundary(&b.text, from.offset);
        let z = floor_boundary(&b.text, to.offset);

        let enclosing = b
            .spans()
            .into_iter()
            .rev()
            .find(|s| s.kind == kind && s.start <= a && z <= s.end);
        let (lo, hi) = if let Some(sp) = enclosing {
            // A selection can include either delimiter. Map those positions
            // to the nearest retained edge of the inner text.
            let map = |pos: usize| pos.clamp(sp.inner.start, sp.inner.end) - sp.open().len();
            span::unwrap(&mut b.text, &sp);
            (map(a), map(z))
        } else {
            let (open, close) = span::delimiters(kind, Some("url"));
            // Empty delimiter pairs have no parsed span. Only a and z are
            // known UTF-8 boundaries until both ASCII delimiters match.
            if b.text[..a].ends_with(&open) && b.text[z..].starts_with(&close) {
                b.text.drain(z..z + close.len());
                b.text.drain(a - open.len()..a);
                (a - open.len(), z - open.len())
            } else {
                b.text.insert_str(z, &close);
                b.text.insert_str(a, &open);
                (a + open.len(), z + open.len())
            }
        };
        let (anchor, focus) = if self.sel.anchor.offset > self.sel.focus.offset {
            (hi, lo)
        } else {
            (lo, hi)
        };
        self.doc.bump();
        self.set_selection(Selection {
            anchor: Position::new(from.block, anchor),
            focus: Position::new(from.block, focus),
        });
    }
}

/// Build an empty GFM table row with `ncols` cells (`|  |  |`).
fn empty_table_row(ncols: usize) -> String {
    let mut s = String::from("|");
    for _ in 0..ncols.max(1) {
        s.push_str("  |");
    }
    s
}

/// Marker prefix carried onto the new block when splitting a list or quote.
fn continuation_prefix(text: &str, shape: &BlockShape) -> String {
    let indent = &text[shape.indent_range.clone()];
    let quote_prefix = if shape.quote_depth > 0 {
        &text[shape.marker.start..shape.inner_marker.start]
    } else {
        ""
    };
    match shape.kind {
        BlockKind::Bullet => {
            let m = &text[shape.inner_marker.clone()];
            format!("{indent}{quote_prefix}{m}")
        }
        BlockKind::Task { .. } => format!("{indent}{quote_prefix}- [ ] "),
        BlockKind::Ordered => {
            if let Some(num) = shape.ordered_numeral(text) {
                let digits_len = num.bytes().take_while(|b| b.is_ascii_digit()).count();
                let punct = &num[digits_len..];
                let n: u64 = num[..digits_len].parse().unwrap_or(1);
                format!("{indent}{quote_prefix}{}{punct} ", n.saturating_add(1))
            } else {
                format!("{indent}{quote_prefix}1. ")
            }
        }
        BlockKind::Quote => {
            let m = &text[shape.marker.clone()];
            format!("{indent}{m}")
        }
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
