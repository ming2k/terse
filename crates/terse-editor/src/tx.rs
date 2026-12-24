//! Editing commands and transactions (plan §11.3).
//!
//! The editor mutates a [`Doc`] + [`Selection`] directly via its high-level
//! methods. A [`Transaction`] snapshots the *selection before* the edit and
//! a clone of the *document before* the edit, so undo/redo can restore exact
//! state without re-deriving it. This is simpler and more obviously correct
//! than inverse-command replay for an MVP, at the cost of memory — acceptable
//! because the working set is the currently-open document.

use crate::Revision;
use crate::editor::{Editor, Position, Selection};
use crate::markdown;
use crate::model::{Block, BlockId, BlockKind, Doc, DocId};
use crate::span::SpanKind as MarkKind;

/// A user-intent editing command. The history layer groups consecutive
/// `InsertText`s that arrive within the same coalescing window into one undo
/// step (plan §11.3: "连续输入合并为一个撤销单位").
#[derive(Debug, Clone)]
pub enum Command {
    /// Insert `text` at the caret, replacing any selection.
    InsertText { text: String },
    /// Backspace one grapheme (or merge with previous block at offset 0).
    Backspace,
    /// Forward-delete one grapheme.
    Delete,
    /// Backspace one word backward (or merge with previous block at offset 0).
    BackspaceWord,
    /// Forward-delete one word.
    DeleteWord,
    /// Enter: split the block at the caret.
    SplitBlock { continue_markers: bool },
    /// Change the focused block's kind.
    SetBlockKind { kind: BlockKind },
    /// Indent the focused block in or out.
    Indent { out: bool },
    /// Toggle a mark over the active selection.
    ToggleMark { kind: MarkKind },
    /// Paste a chunk of (possibly multi-line) text. Outside code blocks the
    /// text is parsed as Markdown first, so structure and inline marks
    /// survive the clipboard round-trip.
    Paste { text: String },
    /// Drop a block by id, structurally (its text is discarded, not merged
    /// into neighbours). Used by the toolbar/gutter.
    RemoveBlock { id: BlockId },
    /// Set the selection (movement only — no document change, but we still
    /// push it as its own transaction so redo restores the caret).
    SetSelection { sel: Selection },
}

impl Command {
    /// Whether two consecutive commands of the same family should coalesce
    /// into a single undo entry (plan §11.3).
    pub fn coalesces_with(&self, prev: &Command) -> bool {
        match (self, prev) {
            // run of plain text inserts with no intervening selection change
            (Command::InsertText { text: a }, Command::InsertText { text: b }) => {
                // A newline (LF or CR, on either side) breaks the run.
                !a.contains('\n') && !b.contains('\n') && !a.contains('\r') && !b.contains('\r')
            }
            (Command::Backspace, Command::Backspace) => true,
            // Forward-delete joins its runs the same way Backspace does —
            // holding either key is one undo step, not one per repeat.
            (Command::Delete, Command::Delete) => true,
            _ => false,
        }
    }

    /// Does this command mutate the document (vs just moving the caret)?
    pub fn mutates_doc(&self) -> bool {
        !matches!(self, Command::SetSelection { .. })
    }
}

/// Outcome of applying a command: the editor state plus the resulting doc
/// revision, so the caller can decide whether to persist.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub revision: Revision,
}

/// Error returned by [`Transaction::apply`] when a command is rejected (e.g.
/// the targeted block id is gone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    UnknownBlock,
}

/// A committed unit of editing: the pre-edit `Doc` + `Selection` snapshots
/// and the post-edit `Doc` + `Selection`, plus the originating command for
/// debugging.
///
/// We snapshot full state rather than computing inverse deltas: it is the
/// obviously-correct option for a single-document MVP, and the doc is small
/// enough that the clone cost is negligible against a 16 ms frame budget.
#[derive(Debug, Clone)]
pub struct Transaction {
    pub command: Command,
    pub before_doc: Doc,
    pub before_sel: Selection,
    pub after_doc: Doc,
    pub after_sel: Selection,
}

impl Transaction {
    /// Apply `cmd` to `editor`, producing a transaction describing the change.
    pub fn apply(editor: &mut Editor, cmd: Command) -> Result<Transaction, EditError> {
        let before_doc = editor.doc().clone();
        let before_sel = editor.selection();
        apply_command(editor, &cmd)?;
        let after_doc = editor.doc().clone();
        let after_sel = editor.selection();
        Ok(Transaction {
            command: cmd,
            before_doc,
            before_sel,
            after_doc,
            after_sel,
        })
    }

    pub fn undo(&self, editor: &mut Editor) {
        Self::restore(editor, &self.after_doc, &self.before_doc, self.before_sel);
    }

    pub fn redo(&self, editor: &mut Editor) {
        Self::restore(editor, &self.before_doc, &self.after_doc, self.after_sel);
    }

    /// Direct replay, like History, restores only the content and selection.
    /// A stale transaction cannot replace intervening edits or another note.
    fn restore(editor: &mut Editor, expected: &Doc, target: &Doc, sel: Selection) {
        let doc = editor.doc_mut();
        if !doc.same_origin(expected)
            || !doc.same_origin(target)
            || doc.revision < expected.revision
            || doc.blocks != expected.blocks
        {
            return;
        }
        doc.blocks.clone_from(&target.blocks);
        doc.retain_block_ids(target.next_block_id());
        doc.bump();
        editor.set_selection(sel);
    }
}

fn apply_command(editor: &mut Editor, cmd: &Command) -> Result<(), EditError> {
    match cmd {
        Command::InsertText { text } => editor.insert_text(text),
        Command::Paste { text } => paste(editor, text),
        Command::Backspace => editor.backspace(),
        Command::Delete => editor.delete_forward(),
        Command::BackspaceWord => editor.backspace_word(),
        Command::DeleteWord => editor.delete_word(),
        Command::SplitBlock { continue_markers } => {
            editor.split_with_continuation(*continue_markers)
        }
        Command::SetBlockKind { kind } => editor.set_block_kind(*kind),
        Command::Indent { out } => editor.indent(*out),
        Command::ToggleMark { kind } => editor.toggle_mark(*kind),
        Command::RemoveBlock { id } => remove_block(editor, *id)?,
        Command::SetSelection { sel } => editor.set_selection(*sel),
    }
    editor.sanitize();
    Ok(())
}

// ---------------------------------------------------------------------------
// Paste
// ---------------------------------------------------------------------------

/// Pasted Markdown already contains all of its delimiters. Preserve the
/// source without interpreting annotations or discarding blank lines.
fn paste(editor: &mut Editor, text: &str) {
    // Clipboard text may carry CRLF (or lone CR) line endings; normalize
    // before parsing so no stray '\r' survives in blocks.
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.is_empty() {
        return;
    }
    let in_literal = editor
        .doc()
        .get(editor.caret().block)
        .is_some_and(|b| b.kind().is_literal());
    if in_literal {
        paste_literal(editor, &normalized);
        return;
    }
    let parsed = markdown::from_source(DocId(0), &normalized);
    let blocks = parsed.blocks;
    if blocks.len() == 1 && blocks[0].kind() == BlockKind::Paragraph {
        paste_inline(editor, &blocks[0]);
    } else {
        paste_blocks(editor, blocks);
    }
}

/// Literal paste (code blocks): the first line merges at the caret, each
/// following line becomes its own block.
fn paste_literal(editor: &mut Editor, text: &str) {
    let mut lines = text.split('\n');
    if let Some(first) = lines.next() {
        editor.insert_text(first);
    }
    for line in lines {
        editor.split_block();
        if !line.is_empty() {
            editor.insert_text(line);
        }
    }
}

/// Single-paragraph paste: the parsed inline *source* is inserted verbatim,
/// so delimiters land as real characters.
fn paste_inline(editor: &mut Editor, incoming: &Block) {
    if !editor.selection().is_caret() {
        editor.delete_selection();
    }
    editor.insert_text(&incoming.text);
}

/// Multi-block paste: a wholly empty current block is replaced; otherwise
/// the current block splits at the caret and the parsed blocks land between
/// head and tail. Every incoming block is re-id'd from the target doc's
/// allocator — `markdown::from_source` hands out ids from `BlockId::FIRST`, which
/// would collide with the live document. The caret ends at the end of the
/// last pasted block.
fn paste_blocks(editor: &mut Editor, blocks: Vec<Block>) {
    if blocks.is_empty() {
        return;
    }
    if !editor.selection().is_caret() {
        editor.delete_selection();
    }
    let caret = editor.caret();
    let Some(cur_idx) = editor.doc().index_of(caret.block) else {
        return;
    };
    let replacing_empty = editor.doc().blocks[cur_idx].text.is_empty();
    if !replacing_empty {
        editor.split_block();
    }
    let insert_at = if replacing_empty {
        cur_idx
    } else {
        cur_idx + 1
    };
    let count = blocks.len();
    let mut last: Option<(BlockId, usize)> = None;
    for (i, mut b) in blocks.into_iter().enumerate() {
        let id = editor.doc_mut().reserve_id();
        b.id = id;
        last = Some((id, b.text.len()));
        editor.doc_mut().insert(insert_at + i, b);
    }
    if replacing_empty {
        // The original empty block sits right after the pasted run.
        editor.doc_mut().remove(insert_at + count);
    }
    if let Some((id, end)) = last {
        editor.set_selection(Selection::caret(Position::new(id, end)));
    }
}

/// Remove a block *structurally*: its text is discarded, never merged into a
/// neighbour. The caret lands at the end of the previous block, or at the
/// start of the next block when the removed block was the first. Removing the
/// document's only block keeps one empty paragraph in its place (the editor
/// always needs a caret home); the surviving paragraph keeps the block's id.
fn remove_block(editor: &mut Editor, id: BlockId) -> Result<(), EditError> {
    let Some(idx) = editor.doc().index_of(id) else {
        return Err(EditError::UnknownBlock);
    };
    if editor.doc().len() <= 1 {
        let doc = editor.doc_mut();
        // Clearing the source leaves a plain empty paragraph.
        doc.blocks[idx].text.clear();
        doc.bump();
        editor.set_selection(Selection::caret(Position::new(id, 0)));
        return Ok(());
    }
    let caret = {
        let doc = editor.doc();
        if idx > 0 {
            let prev = &doc.blocks[idx - 1];
            Position::new(prev.id, prev.text.len())
        } else {
            Position::new(doc.blocks[idx + 1].id, 0)
        }
    };
    editor.doc_mut().remove(idx);
    editor.set_selection(Selection::caret(caret));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Position;
    use crate::model::DocId;

    #[test]
    fn coalesce_runs_of_inserts() {
        let a = Command::InsertText { text: "a".into() };
        let b = Command::InsertText { text: "b".into() };
        assert!(b.coalesces_with(&a));
        let nl = Command::InsertText { text: "x\n".into() };
        assert!(!nl.coalesces_with(&a)); // newline breaks the run
    }

    #[test]
    fn transaction_undo_restores_state() {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = "hi".into();
        let mut e = Editor::new(d);
        let id = e.doc().blocks[0].id;
        e.set_selection(Selection::caret(Position::new(id, 2)));
        let rev0 = e.doc().revision;
        let tx = Transaction::apply(&mut e, Command::InsertText { text: "!".into() }).unwrap();
        assert_eq!(e.doc().blocks[0].text, "hi!");
        assert_ne!(e.doc().revision, rev0);
        tx.undo(&mut e);
        assert_eq!(e.doc().blocks[0].text, "hi");
        assert_eq!(e.selection(), tx.before_sel);
        e.insert_text(" other");
        tx.redo(&mut e);
        assert_eq!(e.doc().body_text(), "hi other");
    }

    #[test]
    fn direct_replay_preserves_origin_version_and_allocator() {
        let loaded = |session| {
            Editor::new(Doc::from_loaded(
                DocId(7),
                vec![Block::new_paragraph(BlockId::FIRST)],
                8,
                BlockId(2),
                [session; 16],
            ))
        };
        let mut e = loaded(1);
        let tx = Transaction::apply(
            &mut e,
            Command::SplitBlock {
                continue_markers: false,
            },
        )
        .unwrap();
        let rev = e.doc().revision;
        e.doc_mut().mark_persisted(9);
        tx.undo(&mut e);
        assert_eq!(e.doc().len(), 1);
        assert!(e.doc().revision > rev);
        assert_eq!(e.doc().base_version, 9);
        assert_eq!(e.doc().next_block_id(), BlockId(3));

        let mut other = loaded(2);
        tx.redo(&mut other);
        assert!(other.doc().belongs_to([2; 16]));
        assert_eq!(other.doc().len(), 1);

        let rev = e.doc().revision;
        e.doc_mut().mark_persisted(10);
        tx.redo(&mut e);
        assert_eq!(e.doc().len(), 2);
        assert!(e.doc().revision > rev);
        assert_eq!(e.doc().base_version, 10);
        assert_eq!(e.doc().next_block_id(), BlockId(3));
    }

    // -- RemoveBlock: structural removal (no byte-counted backspace loop) -----

    fn ed_with(texts: &[&str]) -> Editor {
        let mut d = Doc::empty(DocId(1));
        d.blocks[0].text = texts[0].into();
        for t in &texts[1..] {
            let id = d.reserve_id();
            d.push(crate::model::Block::new_paragraph(id));
            d.get_mut(id).unwrap().text = (*t).into();
        }
        Editor::new(d)
    }

    fn texts(e: &Editor) -> Vec<String> {
        e.doc().blocks.iter().map(|b| b.text.clone()).collect()
    }

    fn ids(e: &Editor) -> Vec<BlockId> {
        e.doc().blocks.iter().map(|b| b.id).collect()
    }

    #[test]
    fn remove_block_middle_lands_on_previous_end() {
        let mut e = ed_with(&["a", "b", "c"]);
        let ids = ids(&e);
        Transaction::apply(&mut e, Command::RemoveBlock { id: ids[1] }).unwrap();
        assert_eq!(texts(&e), ["a", "c"]);
        assert_eq!(e.caret().block, ids[0]);
        assert_eq!(e.caret().offset, 1); // end of the previous block
    }

    #[test]
    fn remove_block_cjk_does_not_eat_previous_block() {
        let mut e = ed_with(&["你好", "世界"]);
        let ids = ids(&e);
        Transaction::apply(&mut e, Command::RemoveBlock { id: ids[1] }).unwrap();
        // The old byte-counted backspace loop kept deleting into "你好".
        assert_eq!(texts(&e), ["你好"]);
        assert_eq!(e.caret().block, ids[0]);
        assert_eq!(e.caret().offset, "你好".len());
    }

    #[test]
    fn remove_first_block_lands_on_next_start() {
        let mut e = ed_with(&["a", "b"]);
        let ids = ids(&e);
        Transaction::apply(&mut e, Command::RemoveBlock { id: ids[0] }).unwrap();
        assert_eq!(texts(&e), ["b"]);
        assert_eq!(e.caret().block, ids[1]);
        assert_eq!(e.caret().offset, 0);
    }

    #[test]
    fn remove_only_block_keeps_empty_paragraph() {
        let mut e = ed_with(&["hi"]);
        let id = e.doc().blocks[0].id;
        Transaction::apply(&mut e, Command::RemoveBlock { id }).unwrap();
        assert_eq!(e.doc().len(), 1);
        assert_eq!(e.doc().blocks[0].text, "");
        assert!(matches!(e.doc().blocks[0].kind(), BlockKind::Paragraph));
        assert_eq!(e.doc().blocks[0].id, id); // id is preserved
        assert_eq!(e.caret().block, id);
        assert_eq!(e.caret().offset, 0);
    }

    #[test]
    fn remove_block_unknown_id_is_rejected() {
        let mut e = ed_with(&["a"]);
        let err = Transaction::apply(&mut e, Command::RemoveBlock { id: BlockId(99) }).unwrap_err();
        assert_eq!(err, EditError::UnknownBlock);
        assert_eq!(texts(&e), ["a"]);
    }

    // -- Paste: CRLF/CR normalization -----------------------------------------

    #[test]
    fn paste_normalizes_crlf_and_lone_cr() {
        let mut e = Editor::new(Doc::empty(DocId(1)));
        Transaction::apply(
            &mut e,
            Command::Paste {
                text: "a\r\nb\rc".into(),
            },
        )
        .unwrap();
        assert_eq!(texts(&e), ["a", "b", "c"]);
        assert!(!e.doc().body_text().contains('\r'));
    }

    // -- Paste: Markdown-aware paths ------------------------------------------

    #[test]
    fn paste_markdown_blocks_lands_verbatim_source() {
        // A pasted line keeps its own marker, and the kinds follow
        // from those bytes.
        let mut e = Editor::new(Doc::empty(DocId(1)));
        Transaction::apply(
            &mut e,
            Command::Paste {
                text: "# Title

- one
- two"
                    .into(),
            },
        )
        .unwrap();
        assert_eq!(texts(&e), ["# Title", "", "- one", "- two"]);
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Heading { level: 1 });
        assert_eq!(e.doc().blocks[2].kind(), BlockKind::Bullet);
    }

    #[test]
    fn paste_preserves_a_recovery_drafts_blank_lines_and_comments() {
        let source = "\n<!-- id:b9 -->\n  \n<!-- id:b1 --> 正文\n\n";
        let mut e = Editor::new(Doc::empty(DocId(1)));
        Transaction::apply(
            &mut e,
            Command::Paste {
                text: source.into(),
            },
        )
        .unwrap();
        assert_eq!(e.doc().body_text(), source);
    }

    #[test]
    fn paste_structural_splits_at_caret() {
        let mut e = ed_with(&["hello world"]);
        let id = e.doc().blocks[0].id;
        e.set_selection(Selection::caret(Position::new(id, 6)));
        Transaction::apply(
            &mut e,
            Command::Paste {
                text: "# H

para"
                    .into(),
            },
        )
        .unwrap();
        // Pasted source lands verbatim, between head and tail.
        assert_eq!(texts(&e), ["hello ", "# H", "", "para", "world"]);
    }

    #[test]
    fn paste_inline_carries_source_delimiters() {
        let mut e = ed_with(&["ab"]);
        let id = e.doc().blocks[0].id;
        e.set_selection(Selection::caret(Position::new(id, 1)));
        Transaction::apply(
            &mut e,
            Command::Paste {
                text: "**b**".into(),
            },
        )
        .unwrap();
        // Delimiters land as real characters; the scanner styles them.
        assert_eq!(texts(&e), ["a**b**b"]);
        assert_eq!(e.doc().blocks[0].spans().len(), 1);
    }

    #[test]
    fn paste_inside_code_block_stays_literal() {
        let mut e = Editor::new(Doc::empty(DocId(1)));
        e.doc_mut().blocks[0].text = "```

```"
        .into();
        // Caret inside the fence body.
        let id = e.doc().blocks[0].id;
        e.set_selection(Selection::caret(Position::new(id, 4)));
        Transaction::apply(
            &mut e,
            Command::Paste {
                text: "# not a heading".into(),
            },
        )
        .unwrap();
        assert_eq!(
            texts(&e),
            ["```
# not a heading
```"]
        );
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Code);
    }

    #[test]
    fn paste_replaces_selection() {
        let mut e = ed_with(&["abcd"]);
        let id = e.doc().blocks[0].id;
        e.set_selection(Selection {
            anchor: Position::new(id, 1),
            focus: Position::new(id, 3),
        });
        Transaction::apply(&mut e, Command::Paste { text: "Z".into() }).unwrap();
        assert_eq!(texts(&e), ["aZd"]);
    }

    // -- Coalescing: CR on either side breaks the run --------------------------

    #[test]
    fn coalesce_breaks_on_cr_either_side() {
        let cr = Command::InsertText { text: "x\r".into() };
        let plain = Command::InsertText { text: "y".into() };
        assert!(!plain.coalesces_with(&cr)); // previous insert ended with CR
        assert!(!cr.coalesces_with(&plain)); // new insert contains CR
    }

    #[test]
    fn typing_inside_delimiters_styles_when_the_pair_closes() {
        let mut e = Editor::new(Doc::empty(DocId(1)));
        Transaction::apply(&mut e, Command::InsertText { text: "*".into() }).unwrap();
        Transaction::apply(&mut e, Command::InsertText { text: "*".into() }).unwrap();
        let id = e.doc().blocks[0].id;
        e.set_selection(Selection::caret(Position::new(id, 1)));
        Transaction::apply(
            &mut e,
            Command::InsertText {
                text: "hello".into(),
            },
        )
        .unwrap();
        // The delimiters stay in the text; the syntax is styled as it closes.
        assert_eq!(e.doc().blocks[0].text, "*hello*");
        assert_eq!(e.doc().blocks[0].spans().len(), 1);
        assert_eq!(e.caret().offset, 6);
    }
}
