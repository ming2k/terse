//! Plain source exchange. Platform clipboard ownership and media live in the app.
//! Only transactions can paste, so selection replacement is one undo step.
use crate::editor::Editor;
use crate::markdown;
use crate::model::{BlockKind, join_source};
use magimark::block;

/// Copy source bytes in document order, including selected empty boundaries.
pub fn copy(editor: &Editor) -> Option<String> {
    let doc = editor.doc();
    let selection = editor.selection();
    if selection.is_caret() {
        return None;
    }
    Some(join_source(selection.bounds(doc)?.source(doc)))
}

/// A replacement begins at the earlier endpoint, regardless of drag
/// direction. Check this before any media detection or source conversion.
pub fn literal_context(editor: &Editor) -> bool {
    let (start, _) = editor.selection().ordered(editor.doc());
    editor
        .doc()
        .get(start.block)
        .is_some_and(|b| b.kind().is_literal())
}

pub(crate) fn paste(editor: &mut Editor, text: &str) {
    if text.is_empty() {
        return;
    }
    let normalized;
    let text = if text.contains('\r') {
        normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        &normalized
    } else {
        text
    };
    if literal_context(editor) {
        editor.insert_text(text);
        return;
    }
    let parts = markdown::source_blocks(text);
    let structural = parts
        .iter()
        .any(|s| block::shape(s).kind != BlockKind::Paragraph);
    if !structural && parts.len() == 1 {
        editor.insert_text(text);
        return;
    }

    editor.insert_source_blocks(parts, structural);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Position, Selection};
    use crate::{Command, DocId, History, Transaction};

    fn editor(source: &str) -> Editor {
        Editor::new(markdown::from_source(DocId(1), source))
    }

    fn position(e: &Editor, index: usize, byte: usize) -> Position {
        Position::new(e.doc().blocks[index].id, byte)
    }

    fn apply_paste(e: &mut Editor, text: &str) -> Transaction {
        Transaction::apply(e, Command::Paste { text: text.into() }).unwrap()
    }

    #[test]
    fn boundary_only_and_reverse_selections_keep_blank_lines_and_source_marks() {
        let mut e = editor("甲\n\n**乙**\n");
        assert_eq!(copy(&e), None);
        for (index, expected) in [(1, "\n"), (2, "\n\n"), (3, "\n\n**乙**\n")] {
            e.set_selection(Selection {
                anchor: position(&e, index, 0),
                focus: position(&e, 0, 3),
            });
            assert_eq!(copy(&e).as_deref(), Some(expected));
        }
    }

    #[test]
    fn line_break_is_an_undo_boundary_and_plain_text_cannot_encode_its_origin() {
        let mut e = editor("");
        let mut history = History::new();
        for cmd in [
            Command::InsertText { text: "a".into() },
            Command::InsertLineBreak,
            Command::InsertText { text: "b".into() },
        ] {
            history.push(Transaction::apply(&mut e, cmd).unwrap());
        }
        assert_eq!(e.doc().len(), 1);
        e.set_selection(Selection {
            anchor: position(&e, 0, 0),
            focus: e.caret(),
        });
        let mut target = editor("");
        apply_paste(&mut target, &copy(&e).unwrap());
        assert_eq!(target.doc().body_text(), "a\nb");
        assert_eq!(target.doc().len(), 2);
        assert_eq!(history.undo().unwrap().0.body_text(), "a\n");
        assert_eq!(history.undo().unwrap().0.body_text(), "a");
        assert_eq!(history.redo().unwrap().0.body_text(), "a\n");
    }

    #[test]
    fn plain_paste_splices_exactly_at_both_edges_and_in_the_middle() {
        for source in ["", "甲乙", "- 甲乙"] {
            for at in source.char_indices().map(|(i, _)| i).chain([source.len()]) {
                for payload in ["a\nb", "\n", "\n\n", "a\r\nb\r", "  \n猫", ""] {
                    let mut e = editor(source);
                    e.set_selection(Selection::caret(position(&e, 0, at)));
                    let normalized = payload.replace("\r\n", "\n").replace('\r', "\n");
                    let mut expected = source.to_string();
                    expected.insert_str(at, &normalized);
                    let tx = apply_paste(&mut e, payload);
                    assert_eq!(e.doc().body_text(), expected);
                    assert_eq!(e.doc().blocks[0].id, tx.before_sel.focus.block);
                    assert_eq!(e.doc().len(), 1 + normalized.matches('\n').count());
                    let (index, offset) = match normalized.rsplit_once('\n') {
                        Some((_, end)) => (e.doc().len() - 1, end.len()),
                        None => (0, at + normalized.len()),
                    };
                    assert_eq!(e.caret(), position(&e, index, offset));
                    tx.undo(&mut e);
                    assert_eq!(e.doc().body_text(), source);
                    tx.redo(&mut e);
                    assert_eq!(e.doc().body_text(), expected);
                }
            }
        }
    }

    #[test]
    fn structural_paste_has_no_synthetic_marker_or_empty_edge_blocks() {
        for (at, expected) in [(0, "# H\n- ab"), (3, "- a\n# H\nb"), (4, "- ab\n# H")] {
            let mut e = editor("- ab");
            e.set_selection(Selection::caret(position(&e, 0, at)));
            let original = e.caret().block;
            apply_paste(&mut e, "# H");
            if at == 0 || at == 4 {
                assert_eq!(e.doc().get(original).unwrap().text, "- ab");
            }
            assert_eq!(e.doc().body_text(), expected);
            assert_eq!(e.doc().get(e.caret().block).unwrap().text, "# H");
        }
    }

    #[test]
    fn replacement_context_depends_on_start_even_when_selection_ends_in_code() {
        for reverse in [false, true] {
            let mut e = editor("abc\n```\nx\n```");
            let mut sel = Selection {
                anchor: position(&e, 0, 1),
                focus: position(&e, 1, 9),
            };
            if reverse {
                std::mem::swap(&mut sel.anchor, &mut sel.focus);
            }
            e.set_selection(sel);
            let tx = apply_paste(&mut e, "x\ny");
            assert_eq!(e.doc().body_text(), "ax\ny");
            assert_eq!(e.doc().len(), 2);
            tx.undo(&mut e);
            assert_eq!(e.selection(), sel);
            assert_eq!(e.doc().blocks, tx.before_doc.blocks);
        }
    }
}
