//! Editing commands and transactions.
//!
//! A transaction captures document content and selection on both sides of
//! an edit. Replay restores those snapshots while keeping revision, save
//! acknowledgement and block allocation monotonic.

use crate::Revision;
use crate::clipboard;
use crate::editor::{Editor, Position, Selection};
use crate::model::{BlockId, BlockKind, Doc};
use crate::text_boundary::has_line_break;
use magimark::SpanKind as MarkKind;

/// A single editing intent from the host.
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
    /// Shift+Enter: insert one visible LF without contextual Enter rules.
    InsertLineBreak,
    /// Change the focused block's kind.
    SetBlockKind { kind: BlockKind },
    /// Apply the requested kind, or return to prose if already active.
    ToggleBlockKind { kind: BlockKind },
    /// Indent the focused block in or out.
    Indent { out: bool },
    /// Toggle a mark over the active selection.
    ToggleMark { kind: MarkKind },
    /// Toggle a task block's checkbox (`- [ ] ` ↔ `- [x] `).
    ToggleTask { id: BlockId },
    /// Paste plain source. Text carries no block IDs or boundary metadata.
    Paste { text: String },
    /// Drop a block by id, structurally (its text is discarded, not merged
    /// into neighbours). Used by the toolbar/gutter.
    RemoveBlock { id: BlockId },
    /// Change the selection without modifying the document.
    SetSelection { sel: Selection },
}

/// Only these operations may join an existing undo step. No text payload
/// survives in this key, even when the original command contains a long paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditRun {
    Typing,
    Backspace,
    Delete,
}

impl Command {
    pub(crate) fn edit_run(&self) -> Option<EditRun> {
        match self {
            Self::InsertText { text } if !has_line_break(text) => Some(EditRun::Typing),
            Self::Backspace => Some(EditRun::Backspace),
            Self::Delete => Some(EditRun::Delete),
            _ => None,
        }
    }

    /// Eligibility only. History also checks time and selection continuity.
    pub fn coalesces_with(&self, prev: &Command) -> bool {
        self.edit_run()
            .is_some_and(|run| Some(run) == prev.edit_run())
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

/// A committed edit. The command is available to the caller for diagnostics.
/// History retains the snapshots and discards the command payload.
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
        *doc = restore_snapshot(target, doc.revision, doc.base_version, doc.next_block_id());
        editor.set_selection(sel);
    }
}

/// Both direct replay and history preserve the latest save acknowledgement
/// and allocation cursor. Each restoration gets its own cache revision.
pub(crate) fn restore_snapshot(
    snapshot: &Doc,
    revision: Revision,
    base_version: u64,
    next_block_id: BlockId,
) -> Doc {
    let mut doc = snapshot.clone();
    doc.revision = revision.max(doc.revision);
    doc.bump();
    // Only the live editing session can acknowledge a save.
    doc.base_version = base_version;
    doc.retain_block_ids(next_block_id);
    doc
}

fn apply_command(editor: &mut Editor, cmd: &Command) -> Result<(), EditError> {
    match cmd {
        Command::InsertText { text } => editor.insert_text(text),
        Command::Paste { text } => clipboard::paste(editor, text),
        Command::InsertLineBreak => editor.insert_text("\n"),
        Command::Backspace => editor.backspace(),
        Command::Delete => editor.delete_forward(),
        Command::BackspaceWord => editor.backspace_word(),
        Command::DeleteWord => editor.delete_word(),
        Command::SplitBlock { continue_markers } => {
            editor.split_with_continuation(*continue_markers)
        }
        Command::SetBlockKind { kind } => editor.set_block_kind(*kind),
        Command::ToggleBlockKind { kind } => {
            let active = editor
                .doc()
                .get(editor.caret().block)
                .ok_or(EditError::UnknownBlock)?;
            editor.set_block_kind(if active.kind() == *kind {
                BlockKind::Paragraph
            } else {
                *kind
            });
        }
        Command::Indent { out } => editor.indent(*out),
        Command::ToggleMark { kind } => editor.toggle_mark(*kind),
        Command::ToggleTask { id } => {
            editor.toggle_task(*id);
        }
        Command::RemoveBlock { id } => remove_block(editor, *id)?,
        Command::SetSelection { sel } => editor.set_selection(*sel),
    }
    editor.sanitize();
    Ok(())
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
    use crate::model::{Block, DocId};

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

    #[test]
    fn every_explicit_break_ends_a_typing_run_on_both_sides() {
        let plain = Command::InsertText { text: "y".into() };
        for separator in [
            "\n", "\r", "\r\n", "\u{000b}", "\u{000c}", "\u{0085}", "\u{2028}", "\u{2029}",
        ] {
            let multiline = Command::InsertText {
                text: format!("x{separator}z"),
            };
            assert!(!plain.coalesces_with(&multiline));
            assert!(!multiline.coalesces_with(&plain));
        }
        assert!(!plain.coalesces_with(&Command::InsertLineBreak));
        assert!(!Command::InsertLineBreak.coalesces_with(&plain));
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

    #[test]
    fn invalid_table_header_pastes_as_individual_plain_lines() {
        let mut e = ed_with(&["xy"]);
        e.set_selection(Selection::caret(Position::new(BlockId::FIRST, 1)));
        let text = "|a|b|\n|---|\n|1|2|".into();
        Transaction::apply(&mut e, Command::Paste { text }).unwrap();
        assert_eq!(texts(&e), ["x|a|b|", "|---|", "|1|2|y"]);
    }

    #[test]
    fn paste_preserves_fenced_code_and_tables_as_single_blocks() {
        let mut e = Editor::new(Doc::empty(DocId(1)));
        let md = "```rust\nfn main() {}\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |";
        Transaction::apply(&mut e, Command::Paste { text: md.into() }).unwrap();
        assert_eq!(e.doc().len(), 3);
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Code);
        assert_eq!(e.doc().blocks[0].text, "```rust\nfn main() {}\n```");
        assert_eq!(e.doc().blocks[2].kind(), BlockKind::Table);
        assert_eq!(e.doc().body_text(), md);
    }

    #[test]
    fn enter_on_closing_fence_exits_to_new_paragraph_and_literal_paste_stays_inside() {
        let mut e = ed_with(&["```rust\nlet x = 1;\n```"]);
        let id = e.doc().blocks[0].id;
        // Paste leading newline on final empty line must stay inside the code block.
        e.doc_mut().blocks[0].text = "```\nfoo\n\n```".into();
        e.set_selection(Selection::caret(Position::new(id, 8)));
        Transaction::apply(
            &mut e,
            Command::Paste {
                text: "\nbar".into(),
            },
        )
        .unwrap();
        assert_eq!(e.doc().len(), 1);
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Code);
        assert!(e.doc().blocks[0].shape().close.is_some());

        // Enter at the end of the closing fence exits cleanly into a new paragraph.
        let end = e.doc().blocks[0].text.len();
        e.set_selection(Selection::caret(Position::new(id, end)));
        Transaction::apply(
            &mut e,
            Command::SplitBlock {
                continue_markers: true,
            },
        )
        .unwrap();
        assert_eq!(e.doc().len(), 2);
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Code);
        assert!(e.doc().blocks[0].shape().close.is_some());
        assert_eq!(e.doc().blocks[1].kind(), BlockKind::Paragraph);
        assert_eq!(e.caret().block, e.doc().blocks[1].id);
    }

    #[test]
    fn toggle_mark_unwraps_when_caret_inside_or_delimiters_selected() {
        let mut e = ed_with(&["**hello**"]);
        let id = e.doc().blocks[0].id;
        // Caret inside `**he|llo**` unwraps cleanly instead of inserting `****`.
        e.set_selection(Selection::caret(Position::new(id, 4)));
        Transaction::apply(
            &mut e,
            Command::ToggleMark {
                kind: MarkKind::Bold,
            },
        )
        .unwrap();
        assert_eq!(e.doc().blocks[0].text, "hello");
        assert_eq!(e.caret().offset, 2);

        // Selecting including delimiters unwraps cleanly too.
        e.doc_mut().blocks[0].text = "**hello**".into();
        e.set_selection(Selection {
            anchor: Position::new(id, 0),
            focus: Position::new(id, 9),
        });
        Transaction::apply(
            &mut e,
            Command::ToggleMark {
                kind: MarkKind::Bold,
            },
        )
        .unwrap();
        assert_eq!(e.doc().blocks[0].text, "hello");
        assert_eq!(e.selection().anchor.offset, 0);
        assert_eq!(e.selection().focus.offset, 5);
    }

    #[test]
    fn toggle_task_flips_checkbox_as_undoable_transaction() {
        let mut e = ed_with(&["  > - [ ] ship it"]);
        let id = e.doc().blocks[0].id;
        let tx = Transaction::apply(&mut e, Command::ToggleTask { id }).unwrap();
        assert_eq!(e.doc().blocks[0].text, "  > - [x] ship it");
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Task { done: true });
        tx.undo(&mut e);
        assert_eq!(e.doc().blocks[0].text, "  > - [ ] ship it");
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Task { done: false });
    }

    #[test]
    fn typing_gfm_table_line_by_line_merges_adds_rows_and_exits_cleanly() {
        let mut e = Editor::new(Doc::empty(DocId(1)));
        e.insert_text("| Name | Score |");
        e.split_block();
        e.insert_text("| --- | ---: |");
        e.split_block();
        // Header + delimiter merged into one Table block with an empty first data row.
        assert_eq!(e.doc().len(), 1);
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Table);
        assert_eq!(
            e.doc().blocks[0].text,
            "| Name | Score |\n| --- | ---: |\n|  |  |"
        );
        // Type inside cell 0 and press Enter -> appends a second empty row.
        e.insert_text("Alice");
        e.split_block();
        assert_eq!(e.doc().len(), 1);
        assert_eq!(
            e.doc().blocks[0].text,
            "| Name | Score |\n| --- | ---: |\n| Alice |  |\n|  |  |"
        );
        // Press Enter again on the empty trailing row -> removes empty row and exits table.
        e.split_block();
        assert_eq!(e.doc().len(), 2);
        assert_eq!(e.doc().blocks[0].kind(), BlockKind::Table);
        assert_eq!(
            e.doc().blocks[0].text,
            "| Name | Score |\n| --- | ---: |\n| Alice |  |"
        );
        assert_eq!(e.doc().blocks[1].kind(), BlockKind::Paragraph);
        assert_eq!(e.caret().block, e.doc().blocks[1].id);
    }
}
