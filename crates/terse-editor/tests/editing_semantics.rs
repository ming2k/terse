//! Public editing contracts exercised without a host, fonts or clipboard.
use terse_editor::{
    Command, DocId, Editor, Selection, SpanKind, Transaction, clipboard,
    editor::{Dir, Position, word_range},
    markdown,
};
use unicode_segmentation::UnicodeSegmentation;

fn editor(text: &str) -> Editor {
    Editor::new(markdown::from_source(DocId(1), text))
}

fn select(e: &mut Editor, a: usize, b: usize) {
    let id = e.doc().blocks[0].id;
    e.set_selection(Selection {
        anchor: Position::new(id, a),
        focus: Position::new(id, b),
    });
}

#[test]
fn formatting_does_not_slice_a_multibyte_neighbour() {
    for (kind, mark) in [
        (SpanKind::Bold, "**"),
        (SpanKind::Italic, "*"),
        (SpanKind::Strike, "~~"),
        (SpanKind::Highlight, "=="),
        (SpanKind::Code, "`"),
    ] {
        for (before, content, after) in [
            ("甲", "", "乙"),
            ("甲", "乙", "丙"),
            ("👨‍👩‍👧", "é", "🌷"),
            ("e\u{301}", "甲", "1\u{fe0f}\u{20e3}"),
            (mark, "", "乙"),
        ] {
            let source = format!("{before}{content}{after}");
            let mut e = editor(&source);
            let start = before.len();
            select(&mut e, start + content.len(), start);
            let original = e.selection();
            let tx = Transaction::apply(&mut e, Command::ToggleMark { kind }).unwrap();
            assert_eq!(
                e.doc().body_text(),
                format!("{before}{mark}{content}{mark}{after}")
            );
            tx.undo(&mut e);
            assert_eq!(e.doc().body_text(), source);
            assert_eq!(e.selection(), original);
            tx.redo(&mut e);
            Transaction::apply(&mut e, Command::ToggleMark { kind }).unwrap();
            assert_eq!(e.doc().body_text(), source);
            assert_eq!(e.selection(), original);
        }
    }
}

#[test]
fn word_actions_never_split_a_grapheme() {
    for cluster in [
        "e\u{301}",
        "1\u{fe0f}\u{20e3}",
        "👩🏽‍💻",
        "🇨🇳",
        "नमस्ते",
        "한",
        "👨‍👩‍👧‍👦",
        "क्षि",
    ] {
        let mut e = editor(cluster);
        assert_eq!(word_range(cluster, 0), (0, cluster.len()), "{cluster}");
        assert_eq!(word_range(cluster, cluster.len()), (0, cluster.len()));
        e.move_word(Dir::Right);
        assert_eq!(clipboard::copy(&e).as_deref(), Some(cluster));
        e.move_word(Dir::Left);
        assert_eq!(e.caret().offset, 0);
        for (at, command) in [
            (0, Command::DeleteWord),
            (cluster.len(), Command::BackspaceWord),
        ] {
            select(&mut e, at, at);
            let tx = Transaction::apply(&mut e, command).unwrap();
            assert_eq!(e.doc().body_text(), "");
            tx.undo(&mut e);
            assert_eq!(e.doc().body_text(), cluster);
        }
    }
}

#[test]
fn navigation_and_double_click_only_return_grapheme_stops() {
    let source = " e\u{301}_1\u{fe0f}\u{20e3} 中👨‍👩‍👦!\r\nक्षि🇦🇧🇨🇩🇪🇫\u{2028}हिन्दी";
    let stops: Vec<_> = source
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([source.len()])
        .collect();
    for byte in 0..=source.len() {
        let (a, b) = word_range(source, byte);
        assert!(a < b && stops.contains(&a) && stops.contains(&b));
        for dir in [Dir::Left, Dir::Right] {
            assert!(stops.contains(&Editor::move_offset(source, byte, dir)));
            assert!(stops.contains(&Editor::move_word_offset(source, byte, dir)));
        }
    }
}

#[test]
fn copy_delete_and_undo_agree_at_every_selection_boundary() {
    // Mix a block-local LF with consecutive block boundaries and an empty
    // last block. Byte positions in flat source give an independent oracle.
    let mut ed = editor("甲\n\n👩🏽‍💻e\u{301}\n");
    select(&mut ed, "甲".len(), "甲".len());
    Transaction::apply(&mut ed, Command::InsertLineBreak).unwrap();
    Transaction::apply(&mut ed, Command::InsertText { text: "乙".into() }).unwrap();
    let original = ed.doc().blocks.clone();
    let source = ed.doc().body_text();
    let mut stops = Vec::new();
    let mut base = 0;
    for b in &original {
        for local in b
            .text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([b.text.len()])
        {
            stops.push((base + local, Position::new(b.id, local)));
        }
        base += b.text.len() + 1;
    }
    for &(a, anchor) in &stops {
        for &(b, focus) in &stops {
            ed.set_selection(Selection { anchor, focus });
            let range = a.min(b)..a.max(b);
            let copied = clipboard::copy(&ed);
            assert_eq!(copied.as_deref(), (a != b).then(|| &source[range.clone()]));
            if a == b {
                continue;
            }
            {
                let fragment = ed.selection().fragments(ed.doc());
                let mut painted = String::new();
                for (i, block) in original.iter().enumerate() {
                    if let Some(f) = fragment(i, block) {
                        painted.push_str(
                            &block.text[f.selection.anchor.offset..f.selection.focus.offset],
                        );
                        if f.includes_boundary {
                            painted.push('\n');
                        }
                    }
                }
                assert_eq!(Some(painted), copied);
            }
            for cmd in [
                Command::Delete,
                Command::Backspace,
                Command::BackspaceWord,
                Command::DeleteWord,
            ] {
                let tx = Transaction::apply(&mut ed, cmd).unwrap();
                let mut expected = source.clone();
                expected.replace_range(range.clone(), "");
                assert_eq!(ed.doc().body_text(), expected);
                tx.undo(&mut ed);
                assert_eq!(ed.doc().blocks, original);
                assert_eq!(ed.selection(), Selection { anchor, focus });
            }
        }
    }
}

#[test]
fn replacing_a_boundary_cannot_move_the_insert_before_a_newly_combined_character() {
    for replacement in ["x", "y\nz"] {
        let mut e = editor("a\n\u{301}b");
        let left = Position::new(e.doc().blocks[0].id, 1);
        let right = Position::new(e.doc().blocks[1].id, 0);
        e.set_selection(Selection {
            anchor: right,
            focus: left,
        });
        let tx = Transaction::apply(
            &mut e,
            Command::Paste {
                text: replacement.into(),
            },
        )
        .unwrap();
        assert_eq!(e.doc().body_text(), format!("a{replacement}\u{301}b"));
        tx.undo(&mut e);
        assert_eq!(clipboard::copy(&e).as_deref(), Some("\n"));
    }
}

#[test]
fn adjacent_selection_and_direct_deletion_use_the_same_motion() {
    let original = editor("A_1 e\u{301}...中文\n\n🏳️‍🌈\t👨🏾‍💻");
    for b in &original.doc().blocks {
        for at in b
            .text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([b.text.len()])
        {
            for (dir, word, command) in [
                (Dir::Left, false, Command::Backspace),
                (Dir::Right, false, Command::Delete),
                (Dir::Left, true, Command::BackspaceWord),
                (Dir::Right, true, Command::DeleteWord),
            ] {
                let mut e = original.clone();
                e.set_selection(Selection::caret(Position::new(b.id, at)));
                let mut selected = e.clone();
                if word {
                    selected.move_word(dir)
                } else {
                    selected.move_focus(dir)
                }
                selected.delete_selection();
                Transaction::apply(&mut e, command).unwrap();
                assert_eq!(e.doc().blocks, selected.doc().blocks);
                assert_eq!(e.selection(), selected.selection());
            }
        }
    }
}

#[test]
fn multiline_paste_preserves_surviving_edge_ids_and_allocates_only_new_blocks() {
    for (payload, expected) in [("x\ny", "甲x\ny乙"), ("# 标题", "甲\n# 标题\n乙")] {
        let mut e = editor("甲a\n...\nb乙");
        let before = e.doc().blocks.clone();
        let selection = Selection {
            anchor: Position::new(before[2].id, 1),
            focus: Position::new(before[0].id, 3),
        };
        e.set_selection(selection);
        let next = e.doc().next_block_id();
        let tx = Transaction::apply(
            &mut e,
            Command::Paste {
                text: payload.into(),
            },
        )
        .unwrap();
        assert_eq!(e.doc().body_text(), expected);
        assert_eq!(e.doc().blocks[0].id, before[0].id);
        assert_eq!(e.doc().blocks.last().unwrap().id, before[2].id);
        if e.doc().len() == 3 {
            assert_eq!(e.doc().blocks[1].id, next);
        } else {
            assert_eq!(e.doc().next_block_id(), next);
        }
        let after = e.doc().blocks.clone();
        tx.undo(&mut e);
        assert_eq!(e.doc().blocks, before);
        assert_eq!(e.selection(), selection);
        tx.redo(&mut e);
        assert_eq!(e.doc().blocks, after);
    }
}

#[test]
fn every_format_at_every_byte_of_mixed_source_replays_exactly() {
    let src = "甲**e\u{301}**👩🏽‍💻 [中](https://example.com)क्षि🇦🇧🇨🇩~~字~~☆";
    let stops = src
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([src.len()])
        .collect::<Vec<_>>();
    for at in 0..=src.len() {
        for kind in [
            SpanKind::Bold,
            SpanKind::Italic,
            SpanKind::Code,
            SpanKind::Highlight,
            SpanKind::Strike,
            SpanKind::Math,
            SpanKind::Image,
            SpanKind::Link,
        ] {
            let mut e = editor(src);
            select(&mut e, at, at);
            let before = e.caret();
            assert!(stops.contains(&before.offset));
            let tx = Transaction::apply(&mut e, Command::ToggleMark { kind }).unwrap();
            let after = e.doc().body_text();
            let caret = e.caret();
            assert!(
                after
                    .grapheme_indices(true)
                    .map(|(i, _)| i)
                    .chain([after.len()])
                    .any(|i| i == caret.offset)
            );
            tx.undo(&mut e);
            assert_eq!(e.doc().body_text(), src);
            assert_eq!(e.caret(), before);
            tx.redo(&mut e);
            assert_eq!(e.doc().body_text(), after);
            assert_eq!(e.caret(), caret);
        }
    }
}

#[test]
fn enter_splices_at_the_selected_separator_before_unicode_resegmentation() {
    for (left, right) in [("a", "\u{301}b"), ("👨‍", "👩"), ("🇨", "🇳")] {
        for reverse in [false, true] {
            let source = format!("{left}\n{right}");
            let mut e = editor(&source);
            let a = Position::new(e.doc().blocks[0].id, left.len());
            let b = Position::new(e.doc().blocks[1].id, 0);
            e.set_selection(if reverse {
                Selection {
                    anchor: b,
                    focus: a,
                }
            } else {
                Selection {
                    anchor: a,
                    focus: b,
                }
            });
            let before = e.selection();
            let tx = Transaction::apply(
                &mut e,
                Command::SplitBlock {
                    continue_markers: true,
                },
            )
            .unwrap();
            assert_eq!(e.doc().body_text(), source);
            assert_eq!(e.caret(), Position::new(e.doc().blocks[1].id, 0));
            tx.undo(&mut e);
            assert_eq!(e.selection(), before);
            tx.redo(&mut e);
            assert_eq!(e.doc().body_text(), source);
        }
    }
}

#[test]
fn inserting_before_a_combining_tail_keeps_the_next_keystroke_after_the_cluster() {
    for replacement in ["x", "y\nx"] {
        let mut e = editor("a\n\u{301}b");
        e.set_selection(Selection {
            anchor: Position::new(e.doc().blocks[1].id, 0),
            focus: Position::new(e.doc().blocks[0].id, 1),
        });
        let tx = Transaction::apply(
            &mut e,
            Command::Paste {
                text: replacement.into(),
            },
        )
        .unwrap();
        e.insert_text("z");
        assert_eq!(e.doc().body_text(), format!("a{replacement}\u{301}zb"));
        let mut replay = Editor::new(tx.after_doc.clone());
        tx.undo(&mut replay);
        tx.redo(&mut replay);
        replay.insert_text("z");
        assert_eq!(e.doc().body_text(), replay.doc().body_text());
    }

    // Inserting a single ZWJ combines its neighbours. The next character
    // must follow the newly formed emoji.
    let mut e = editor("👩💻");
    select(&mut e, 4, 4);
    e.insert_text("\u{200d}");
    e.insert_text("!");
    assert_eq!(e.doc().body_text(), "👩‍💻!");
}

#[test]
fn table_enter_preserves_the_header_delimiter_pair_and_whole_line_endings() {
    for nl in ["\n", "\r\n"] {
        let prefix = format!("| 甲 | 乙 |{nl}| --- | --- |");
        let source = format!("{prefix}{nl}| x | y |");
        for byte in [0, 4, prefix.len()] {
            let mut e = editor(&source);
            select(&mut e, byte, byte);
            e.split_block();
            assert_eq!(
                e.doc().body_text(),
                format!("{prefix}{nl}|  |  |{nl}| x | y |")
            );
            assert_eq!(e.doc().blocks[0].kind(), terse_editor::BlockKind::Table);
            e.insert_text("1");
            assert_eq!(
                e.doc().body_text(),
                format!("{prefix}{nl}| 1 |  |{nl}| x | y |")
            );
        }
        let source = format!("{prefix}{nl}|  |  |");
        let mut e = editor(&source);
        select(&mut e, source.len(), source.len());
        e.split_block();
        assert_eq!(e.doc().blocks[0].text, prefix);
    }
}

#[test]
fn exiting_a_fence_removes_the_whole_blank_row_without_touching_the_delimiter() {
    for fence in ["```", "$$"] {
        for nl in ["\n", "\r\n"] {
            let input = format!("{fence}{nl}foo{nl}  \t{nl}{fence}");
            let mut e = editor(&input);
            let offset = input.len() - fence.len() - nl.len();
            select(&mut e, offset, offset);
            e.split_block();
            assert_eq!(e.doc().len(), 2);
            assert_eq!(e.doc().blocks[0].text, format!("{fence}{nl}foo{nl}{fence}"));
            assert!(e.doc().blocks[0].shape().close.is_some());
        }
    }
}

#[test]
fn enter_after_a_divider_keeps_the_rule_and_opens_a_paragraph() {
    for rule in ["---", "***", "___", "  * * *"] {
        let mut e = editor(rule);
        select(&mut e, rule.len(), rule.len());
        e.split_block();
        assert_eq!(e.doc().body_text(), format!("{rule}\n"));
        assert_eq!(e.caret(), Position::new(e.doc().blocks[1].id, 0));
    }
}

#[test]
fn a_detached_selection_cannot_copy_or_delete_half_of_a_new_cluster() {
    let mut e = editor("ex");
    select(&mut e, 0, 1);
    e.doc_mut().blocks[0].text.insert(1, '\u{301}');
    assert!(clipboard::copy(&e).is_none());
    assert!(!e.delete_selection());
    assert_eq!(e.doc().body_text(), "e\u{301}x");
}

#[test]
fn indent_keeps_the_caret_outside_a_leading_combining_sequence() {
    let mut e = editor("\u{301}z");
    e.indent(false);
    assert_eq!(e.caret().offset, "  \u{301}".len());
    e.insert_text("x");
    assert_eq!(e.doc().body_text(), "  \u{301}xz");
}

#[test]
fn unmatched_backticks_keep_following_table_columns_editable() {
    let src = "|a`|b|\n|--|--|\n|use ``|`a|b`|";
    let table = magimark::parse_table(src).unwrap();
    assert_eq!(table.header.cells.len(), 2);
    let cells = table.rows[0]
        .cells
        .iter()
        .map(|r| &src[r.clone()])
        .collect::<Vec<_>>();
    assert_eq!(cells, ["use ``", "`a|b`"]);
}

#[test]
fn heading_closers_and_dividers_never_cross_explicit_rows() {
    for sep in [
        "\n", "\r", "\r\n", "\u{000b}", "\u{000c}", "\u{0085}", "\u{2028}", "\u{2029}",
    ] {
        let heading = format!("# title{sep}row ###");
        let parsed = magimark::shape(&heading);
        assert_eq!(parsed.close, None, "{heading:?}");
        assert_eq!(&heading[parsed.content], &heading[2..]);
        assert_eq!(
            magimark::shape(&format!("--{sep}-")).kind,
            magimark::BlockKind::Paragraph
        );
    }
}

#[test]
fn reveal_checks_at_most_one_touched_atom_per_source_atom() {
    let src = "**x** ".repeat(8192);
    let proj = magimark::Projection::with_focus(&src, Some(0..src.len()));
    assert_eq!(proj.text, src);
    assert_eq!(proj.spans.len(), 8192);
    assert_eq!(proj.touched.len(), 8192);
    assert!(proj.matches_focus(&src, Some(0..src.len())));
    let runs = proj.styled_runs(0, proj.text.len());
    assert_eq!(runs.len(), 4 * 8192);
}
