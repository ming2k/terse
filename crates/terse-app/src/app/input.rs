//! Stateless editing shortcuts. The host handles IME gating, navigation,
//! clipboard I/O and actions that require application state.
use portico_ui::{Input, key};
use terse_editor::{BlockKind, Command, SpanKind};

/// Drop control characters a platform text path must never deliver: the C0
/// range and DEL (U+007F). Newline is kept for multiline commits,
/// and C1 controls (U+0080..=U+009F) pass through as valid IME/clipboard text.
fn strip_control_chars(text: &str) -> String {
    if !text.chars().any(|c| c.is_ascii_control() && c != '\n') {
        return text.to_string();
    }
    text.chars()
        .filter(|c| !(c.is_ascii_control() && *c != '\n'))
        .collect()
}

/// Some hosts deliver Return twice, once as a key and once as committed
/// LF. Only suppress a matching batch of bare echoes. IME commits and
/// multiline text with content remain authoritative.
pub(super) fn committed_text(input: &Input, composing: bool) -> String {
    let text = strip_control_chars(input.text());
    if !composing
        && !text.is_empty()
        && text.bytes().all(|b| b == b'\n')
        && input
            .pressed_keys()
            .filter(|ev| ev.key == key::RETURN)
            .count()
            == text.len()
    {
        return String::new();
    }
    text
}

pub(super) fn edit_command(
    code: i32,
    primary: bool,
    shift: bool,
    word: bool,
    continue_markers: bool,
) -> Option<Command> {
    use Command::*;
    Some(match code {
        key::RETURN if shift => InsertLineBreak,
        key::RETURN => SplitBlock { continue_markers },
        key::TAB => Indent { out: shift },
        key::BACKSPACE if word => BackspaceWord,
        key::BACKSPACE => Backspace,
        key::DELETE if word => DeleteWord,
        key::DELETE => Delete,
        k if primary && k == key::char('e') => ToggleBlockKind {
            kind: BlockKind::Code,
        },
        k if primary && !shift && k == key::char('m') => ToggleBlockKind {
            kind: BlockKind::Math,
        },
        _ if primary => ToggleMark {
            kind: match code {
                k if k == key::char('b') => SpanKind::Bold,
                k if k == key::char('i') => SpanKind::Italic,
                k if k == key::char('`') => SpanKind::Code,
                k if shift && k == key::char('h') => SpanKind::Highlight,
                k if shift && k == key::char('x') => SpanKind::Strike,
                _ => return None,
            },
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use terse_editor::{
        DocId, Editor, Selection, Transaction, clipboard, editor::Position, markdown,
    };

    // -- control-character stripping at the platform text boundary ----------
    // The Delete-key regression: an older Optics window backend delivered
    // "\x7f" as committed text alongside the (correct) key event, so every
    // Delete press inserted an invisible byte into the document.

    #[test]
    fn strip_keeps_plain_and_multibyte_text() {
        assert_eq!(strip_control_chars("hello"), "hello");
        assert_eq!(strip_control_chars("héllo—世界"), "héllo—世界");
        assert_eq!(strip_control_chars(""), "");
    }

    #[test]
    fn strip_drops_del_byte() {
        assert_eq!(strip_control_chars("a\u{7f}b"), "ab");
        // the exact payload a Delete press produced pre-fix
        assert_eq!(strip_control_chars("\u{7f}"), "");
    }

    #[test]
    fn strip_drops_c0_but_keeps_newline() {
        assert_eq!(strip_control_chars("a\u{8}b\u{9}c"), "abc"); // BS, HT
        assert_eq!(strip_control_chars("a\rb"), "ab"); // CR
        assert_eq!(strip_control_chars("a\u{1b}b"), "ab"); // ESC
        // Committed multiline text keeps its LF.
        assert_eq!(strip_control_chars("a\nb"), "a\nb");
    }

    #[test]
    fn strip_keeps_c1_controls_as_ime_text() {
        // C1 (U+0080..=U+009F) arrives as good-faith IME/clipboard text
        // (e.g. U+0085 NEL); only the ASCII controls are stripped.
        assert_eq!(strip_control_chars("a\u{85}b"), "a\u{85}b");
        assert_eq!(strip_control_chars("a\u{9f}b"), "a\u{9f}b");
    }

    #[test]
    fn strip_mixed_payload_loses_only_controls() {
        // A composed frame's text_utf8 after the fix would never carry
        // these, but if it ever does, only the controls vanish.
        assert_eq!(strip_control_chars("你\u{7f}好"), "你好");
        assert_eq!(strip_control_chars("a\u{0}b\u{7f}c"), "abc");
    }

    #[test]
    fn enter_and_shift_enter_differ_in_structure_but_copy_the_same_source() {
        for shift in [false, true] {
            let mut editor = Editor::new(markdown::from_source(DocId(1), "甲乙"));
            let first = editor.caret().block;
            editor.set_selection(Selection::caret(Position::new(first, 3)));
            let command = edit_command(key::RETURN, false, shift, false, true).unwrap();
            Transaction::apply(&mut editor, command).unwrap();
            assert_eq!(editor.doc().len(), if shift { 1 } else { 2 });
            let last = editor.doc().blocks.last().unwrap();
            let end = Position::new(last.id, last.text.len());
            editor.set_selection(Selection {
                anchor: end,
                focus: Position::new(first, 0),
            });
            assert_eq!(clipboard::copy(&editor).as_deref(), Some("甲\n乙"));
        }
    }

    #[test]
    fn toggling_fences_twice_preserves_explicit_breaks_and_the_caret() {
        assert!(edit_command(key::char('m'), true, true, false, true).is_none());
        for key in ['e', 'm'] {
            for source in ["", "甲", "甲\n乙", "甲\n"] {
                let mut e = Editor::new(markdown::from_source(DocId(1), ""));
                e.insert_text(source);
                let initial = e.caret();
                for _ in 0..2 {
                    let command = edit_command(key::char(key), true, false, false, true).unwrap();
                    Transaction::apply(&mut e, command).unwrap();
                }
                assert_eq!(e.doc().body_text(), source);
                assert_eq!(e.caret(), initial);
            }
        }
    }

    #[test]
    fn shortcut_precedence_and_marker_preference() {
        let key_command = |k, shift| edit_command(k, true, shift, false, false);
        assert!(matches!(
            key_command(key::RETURN, false),
            Some(Command::SplitBlock {
                continue_markers: false
            })
        ));
        assert!(matches!(
            key_command(key::RETURN, true),
            Some(Command::InsertLineBreak)
        ));
        assert!(key_command(key::char('x'), false).is_none());
        assert!(matches!(
            key_command(key::char('x'), true),
            Some(Command::ToggleMark {
                kind: SpanKind::Strike
            })
        ));
        assert!(matches!(
            edit_command(key::BACKSPACE, false, false, true, true),
            Some(Command::BackspaceWord)
        ));
    }
}
