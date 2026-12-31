use super::*;
use magimark::projection::{Chrome, Projection, Slot, SourceRange};
use magimark::span::SpanKind;
use magimark::syntax::TokenKind;
use terse_editor::DocId;
use terse_editor::editor::{Editor, Position, Selection};
use terse_editor::model::{BlockId, Doc};
use terse_render::DocumentTheme as Theme;
use terse_render::markdown::block::{
    CODE_PAD_H, COPY_SIZE, marker_width, slot_widths as render_slot_widths,
};
use terse_render::markdown::runs::{
    INLINE_CODE_PAD_H, RunInk, block_items, compose_style, inline_items, run_specs_for, run_style,
};
use terse_render::markdown::table::{TABLE_CELL_PAD_X, TABLE_CELL_PAD_Y, table_cell_line_x};
use terse_render::markdown::{BlockSelection, CaretTarget, columns};
use terse_render::style::BODY_WEIGHT;
use terse_render::text::{Family, InkEdges, style_mono};

fn line_items(proj: &Projection, lo: usize, hi: usize) -> Vec<terse_render::markdown::DrawItem> {
    inline_items(proj, lo, hi)
}

fn slot_widths(engine: &TextEngine, doc: &Doc, body_px: f32) -> Vec<f32> {
    let sources: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
    render_slot_widths(engine, &sources, body_px)
}

fn to_block_sel(fragment: terse_editor::SelectionFragment) -> BlockSelection {
    let block = fragment.selection.anchor.block;
    BlockSelection {
        range: fragment.selection.local_range(block).unwrap_or(0..0),
        includes_boundary: fragment.includes_boundary,
        composing: false,
    }
}

fn caret(off: usize) -> Selection {
    Selection::caret(Position::new(BlockId(1), off))
}

fn paint_frame(
    view: &mut EditorView,
    engine: &TextEngine,
    doc: &Doc,
    caret: Position,
    viewport: (f32, f32),
) {
    let mut encoder = optics_gfx::Encoder::new().expect("encoder");
    view.paint_with_images(
        &mut encoder,
        engine,
        Theme::light(),
        doc,
        Some(caret),
        Selection::caret(caret),
        None,
        viewport.0,
        viewport.1,
        None,
    );
}

#[test]
fn logical_breaks_match_painted_rows_navigation_and_prefix_reveal() {
    // The renderer is independent of the editor. Verify that all three
    // consumers use the same row boundaries, even before the first paint.
    let src = "- A\r\nB\rC\nD\u{000b}E\u{000c}F\u{0085}G\u{2028}H\u{2029}";
    let Some((engine, _device, ed, view)) = laid_out(&[src]) else {
        return;
    };
    let empty_view = EditorView::new();
    let lb = &view.layout.blocks()[0];
    let expected: Vec<_> = logical_lines(src).collect();
    assert_eq!(expected.len(), 9);
    assert_eq!(lb.lines().len(), expected.len());
    for (i, row) in expected.iter().enumerate() {
        let pos = Position::new(BlockId(lb.id()), row.start);
        for v in [&view, &empty_view] {
            assert_eq!(
                v.visual_line_range(ed.doc(), pos),
                Some((row.start, row.end))
            );
        }
        let focused = Projection::with_focus(
            &ed.doc().blocks[0].text,
            Selection::caret(pos).local_range(ed.doc().blocks[0].id),
        );
        assert_eq!(focused.head().revealed(), i == 0);
        if let Some(next) = expected.get(i + 1) {
            let source = empty_view
                .visual_vertical(None, ed.doc(), pos, false, None)
                .unwrap()
                .0;
            assert_eq!(source.offset, next.start);
            let painted = view
                .visual_vertical(Some(&engine), ed.doc(), pos, false, None)
                .unwrap()
                .0;
            assert_eq!(painted, source);
        }
    }
}

#[test]
fn explicit_break_uses_line_leading_and_block_boundary_adds_prose_gap() {
    let Some((_engine, _device, editor, view)) = laid_out(&["甲\n乙", "丙"]) else {
        return;
    };
    let first = &view.layout.blocks()[0];
    assert_eq!(first.lines().len(), 2);
    assert_eq!((first.lines()[0].hi, first.lines()[1].lo), (3, 4));
    let line_height = first.lines()[0].height;
    assert!((first.height() - 2.0 * line_height).abs() < 0.01);
    assert!(
        (view.layout.blocks()[1].y() - first.y() - first.height() - first.body_px() * 0.25).abs()
            < 0.01
    );
    assert_eq!(editor.doc().body_text(), "甲\n乙\n丙");
}

#[test]
fn pasted_lines_and_explicit_blanks_use_one_boundary_gap() {
    let Some((engine, _device, _, mut view)) = laid_out(&[""]) else {
        return;
    };
    let src = "$ run\nDisconnected.\nTo reconnect, run\n  resume\n\n   \nToken usage";
    let doc = terse_editor::markdown::from_source(DocId(2), src);
    view.invalidate_layout();
    paint_frame(
        &mut view,
        &engine,
        &doc,
        Position::new(doc.blocks[0].id, 0),
        (640., 480.),
    );
    assert_eq!(doc.body_text(), src);
    assert_eq!(view.layout.blocks().len(), 7);
    for (i, pair) in view.layout.blocks().windows(2).enumerate() {
        let step = pair[1].y() - pair[0].y();
        let expected = if i < 3 { 28. } else { 24. };
        assert!((step - expected).abs() < 0.01, "line {i} advanced {step}");
    }
}

#[test]
fn code_runs_use_mono_with_or_without_syntax_colours() {
    let ink = Theme::dark().text;
    for label in ["", "log", "rust"] {
        let src = format!("```{label}\nlet count = 42;\n```");
        let projection = proj(&src, None);
        let runs = block_items(&projection, &src);
        let specs = run_specs_for(&runs, 16., BODY_WEIGHT, projection.shape.literal);
        assert_eq!(
            runs.iter().any(|r| matches!(r.ink, RunInk::Syntax(_))),
            label == "rust"
        );
        for (item, spec) in runs.iter().zip(specs) {
            let painted = run_style(16., BODY_WEIGHT, true, ink, item);
            assert_eq!(spec.style.family, Family::OPTICS_TEXT_FAMILY_MONO);
            assert_eq!(painted.family, spec.style.family);
        }
    }
    assert_eq!(
        compose_style(17., ink, &[SpanKind::Code], BODY_WEIGHT).family,
        Family::OPTICS_TEXT_FAMILY_MONO
    );
    assert_eq!(
        compose_style(17., ink, &[], BODY_WEIGHT).family,
        Family::OPTICS_TEXT_FAMILY_DEFAULT
    );
}

#[test]
fn code_body_and_next_block_stay_fixed_when_the_header_is_focused() {
    for src in ["```\noutput\n```", "```sh\noutput\n```"] {
        let Some((engine, _device, ed, mut view)) = laid_out(&[src, "after"]) else {
            return;
        };
        let coords = |view: &EditorView| {
            let code = &view.layout.blocks()[0];
            (
                code.y() + code.band_height() + code.lines()[0].baseline,
                view.layout.blocks()[1].y(),
            )
        };
        let active = coords(&view);
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(BlockId(2), 0),
            (640., 240.),
        );
        assert_eq!(active, coords(&view));
        let code = &view.layout.blocks()[0];
        assert!(
            (code.height() - (21. + code.band_height() + code.lines().last().unwrap().height))
                .abs()
                < 0.01
        );
        assert!((view.layout.blocks()[1].y() - code.y() - code.height() - 16.).abs() < 0.01);
    }
}

#[test]
fn typography_changes_reflow_without_changing_source_positions() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["# Title", "Body"]) else {
        return;
    };
    let doc = ed.doc();
    let pos = Position::new(doc.blocks[1].id, 2);
    paint_frame(&mut view, &engine, doc, pos, (1200., 700.));
    let (width, title, body) = (
        view.layout.page_w(),
        view.layout.blocks()[0].font_size(),
        view.layout.blocks()[1].lines()[0].height,
    );
    view.configure(terse_store::Settings {
        wide_page: true,
        compact_headings: true,
        line_height: 2.,
        ..Default::default()
    });
    paint_frame(&mut view, &engine, doc, pos, (1200., 700.));
    assert!(view.layout.page_w() > width);
    assert!(view.layout.blocks()[0].font_size() < title);
    assert!(view.layout.blocks()[1].lines()[0].height > body);
    let (x, y, _, h) = view.caret_rect().unwrap();
    assert_eq!(view.hit_test(&engine, doc, x, y + h / 2.).unwrap().0, pos);
}

#[test]
fn paint_only_settings_preserve_retained_layout_cache() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["alpha", "beta"]) else {
        return;
    };
    let doc = ed.doc();
    let pos = Position::new(doc.blocks[0].id, 0);
    paint_frame(&mut view, &engine, doc, pos, (640., 240.));
    let ptr = view.layout.blocks()[0].lines().as_ptr();
    view.configure(terse_store::Settings {
        theme_mode: terse_store::ThemeMode::Dark,
        accent_quotes: true,
        code_background: false,
        blink_caret: false,
        ..Default::default()
    });
    paint_frame(&mut view, &engine, doc, pos, (640., 240.));
    assert_eq!(
        view.layout.blocks()[0].lines().as_ptr(),
        ptr,
        "paint-only settings must not discard laid-out blocks"
    );
}

#[test]
fn caret_stroke_is_centred_and_sharp_across_device_scales() {
    for (scale, pixels) in [
        (1., 1.),
        (1.25, 1.),
        (1.5, 1.),
        (1.75, 1.),
        (2., 1.),
        (2.5, 2.),
        (3., 2.),
    ] {
        for x in [32., 32.25, 32.5, 32.75, 57.78125] {
            let anchor = CaretAnchor::in_row(CaretTarget::Empty, x, 27.12, 26., 17.);
            let (left, top, w, h) = anchor.stroke(scale, InkEdges::default());
            assert_eq!(w * scale, pixels);
            for edge in [left, top, left + w, top + h] {
                let px = edge * scale;
                assert!((px - px.round()).abs() < 0.001);
            }
            assert!(((left + w * 0.5) - x).abs() * scale <= 0.501);
        }
    }
}

#[test]
fn stroke_balances_visible_margins_within_the_insertion_tolerance() {
    let a = CaretAnchor::in_row(CaretTarget::Empty, 15.25, 10., 26., 17.);
    let left = |l, r| {
        let ink = InkEdges { left: l, right: r };
        a.stroke(2., ink).0 * 2.
    };
    assert_eq!(left(None, Some(14.)), 30.); // blank neighbour
    assert_eq!(left(Some(13.5), Some(16.)), 29.); // 3:1 becomes 2:2
    assert_eq!(left(Some(14.5), Some(17.)), 31.); // 1:3 becomes 2:2
    assert_eq!(left(Some(14.), Some(16.)), 30.); // odd spare pixel
    assert_eq!(left(Some(15.), Some(16.)), 30.); // tie
    assert_eq!(left(Some(15.5), Some(16.)), 31.); // exactly fits
    assert_eq!(left(Some(14.5), Some(15.)), 29.);
    assert_eq!(left(Some(15.5), Some(24.)), 31.); // bounded
    assert_eq!(left(Some(16.), Some(14.5)), 30.); // symmetric overlap
    assert_eq!(a.x, 15.25);
}

#[test]
fn mixed_script_ime_and_vertical_goal_use_the_unsnapped_insertion_axis() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["sfa题库"; 2]) else {
        return;
    };
    for scale in [1., 1.25, 1.5, 2.] {
        engine.set_scale(scale);
        for byte in [2, 3, 6] {
            let pos = Position::new(BlockId(1), byte);
            paint_frame(&mut view, &engine, ed.doc(), pos, (640., 240.));
            let (x, y, w, h) = view.caret_rect().unwrap();
            let lb = &view.layout.blocks()[0];
            let row = &lb.lines()[0];
            assert_eq!(
                x,
                lb.text_x() + row.caret_x(engine.shaper(), &lb.projection().text, byte)
            );
            assert!(w >= 1.0);
            let ink = row.caret_ink(engine.shaper(), &lb.projection().text, byte, lb.text_x());
            let (left, _, width, _) = view.caret_anchor.unwrap().stroke(scale, ink);
            let hit = view.hit_test(&engine, ed.doc(), left + width * 0.5, y + h * 0.5);
            assert_eq!(hit, Some((pos, false)));
            let (next, goal, _) = view
                .visual_vertical(Some(&engine), ed.doc(), pos, false, None)
                .unwrap();
            assert_eq!(next, Position::new(BlockId(2), byte));
            assert_eq!(goal, VerticalGoal::Pixel(x));
        }
    }
}

#[test]
fn code_continuation_uses_the_same_indent_for_ink_hits_and_caret() {
    let src = "```sh\n  echo \"alpha beta gamma delta epsilon zeta eta theta\"\nexit\n```";
    let Some((engine, _device, ed, mut view)) = laid_out(&[src]) else {
        return;
    };
    let doc = ed.doc();
    let id = doc.blocks[0].id;
    for scale in [1., 1.5, 2.] {
        engine.set_scale(scale);
        let size = (270., 440.);
        paint_frame(&mut view, &engine, doc, Position::new(id, 0), size);
        let lb = &view.layout.blocks()[0];
        let line = &lb.lines()[1];
        assert_eq!(line.lo, lb.lines()[0].hi);
        let expected = engine
            .measure("    ", &style_mono(lb.font_size(), Theme::dark().text))
            .width;
        let pos = Position::new(id, lb.to_doc(line.lo));
        let x = lb.text_x() + line.pieces[0].x;
        assert!((x - lb.text_x() - expected).abs() < 0.1);
        let y = lb.y() + lb.band_height() + line.top + line.height * 0.5;
        for hit in [x, lb.text_x(), x - 1.] {
            assert_eq!(view.hit_test(&engine, doc, hit, y), Some((pos, false)));
        }
        paint_frame(&mut view, &engine, doc, pos, size);
        assert!((view.caret_rect().unwrap().0 - x).abs() < 0.01);
        assert_eq!(view.visual_line_range(doc, pos).unwrap().0, pos.offset);
        assert_eq!(doc.body_text(), src);
    }
}

#[test]
fn soft_wrap_has_two_distinct_reachable_caret_positions() {
    let Some((engine, _device, mut ed, mut view)) =
        laid_out(&["alpha beta gamma delta epsilon zeta eta theta"])
    else {
        return;
    };
    let source = ed.doc().body_text();
    let doc = ed.doc();
    let id = doc.blocks[0].id;
    let size = (176., 320.);
    paint_frame(&mut view, &engine, doc, Position::new(id, 0), size);
    let lb = &view.layout.blocks()[0];
    let (lo, hi, lh) = (lb.lines()[1].lo, lb.lines()[1].hi, lb.lines()[1].height);
    assert_eq!(lo, lb.lines()[0].hi, "{:?}", lb.lines());
    let start = Position::new(id, lo);
    let x = lb.text_x();
    let y = lb.y() + lb.lines()[0].height + lh * 0.5;
    assert_eq!(view.hit_test(&engine, doc, x, y), Some((start, false)));
    assert_eq!(
        view.hit_test(&engine, doc, x + 500., y - lh),
        Some((start, true))
    );
    assert_eq!(view.visual_line_range(doc, start), Some((lo, hi)));
    paint_frame(&mut view, &engine, doc, start, size);
    let (cx, cy, _, _) = view.caret_rect().unwrap();
    assert_eq!(cx, x);
    view.set_upstream(true);
    paint_frame(&mut view, &engine, doc, start, size);
    let (ex, ey, _, _) = view.caret_rect().unwrap();
    assert!(ex > cx && ey < cy);
    assert_eq!(view.visual_line_range(doc, start), Some((0, lo)));
    ed.set_selection(Selection {
        anchor: Position::new(id, 0),
        focus: Position::new(id, source.len()),
    });
    let fragment = ed.selection().fragments(ed.doc())(0, &ed.doc().blocks[0]).unwrap();
    let lb = &view.layout.blocks()[0];
    assert!((0..lb.lines().len()).all(|row| !lb.selected_break(row, &to_block_sel(fragment))));
    assert_eq!(terse_editor::clipboard::copy(&ed), Some(source));
}

#[test]
fn a_selected_opening_fence_break_belongs_to_the_header() {
    let Some((_engine, _device, ed, view)) = laid_out(&["```\nbody", "```", "tail"]) else {
        return;
    };
    let sel = Selection {
        anchor: Position::new(BlockId(1), 3),
        focus: Position::new(BlockId(3), 0),
    };
    let fragments = sel.fragments(ed.doc());
    for i in [0, 1] {
        let fragment = fragments(i, &ed.doc().blocks[i]).unwrap();
        let lb = &view.layout.blocks()[i];
        assert!(lb.selected_band_break(&to_block_sel(fragment)));
        // Only the first block actually has a body row.
        assert_eq!(lb.selected_break(0, &to_block_sel(fragment)), i == 0);
    }
}

#[test]
fn un_newlined_fence_keeps_caret_inside_header_band() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["```rust"]) else {
        return;
    };
    let doc = ed.doc();
    let pos = Position::new(BlockId(1), 7);
    paint_frame(&mut view, &engine, doc, pos, (640., 240.));
    let lb = &view.layout.blocks()[0];
    let (cx, cy, _, ch) = view.caret_rect().unwrap();
    assert!(
        cy + ch * 0.5 < lb.y() + lb.band_height(),
        "caret while typing ```rust must stay inside header band (band_h={}), got cy={cy}",
        lb.band_height()
    );
    assert_eq!(lb.height(), lb.band_height());
    assert!(
        cx > lb.text_x(),
        "caret must sit after ```rust, got cx={cx}"
    );
}

#[test]
fn visual_line_range_respects_concealed_long_link_url() {
    let src =
        "See [docs](https://very-long-domain.example.com/path/to/a/very/long/page/index.html) now";
    let Some((engine, _device, ed, mut view)) = laid_out(&[src]) else {
        return;
    };
    let doc = ed.doc();
    let end = Position::new(BlockId(1), src.len());
    paint_frame(&mut view, &engine, doc, end, (640., 240.));
    assert_eq!(view.layout.blocks()[0].lines().len(), 1);
    assert_eq!(view.visual_line_range(doc, end), Some((0, src.len())));
}

#[test]
fn every_grapheme_has_geometry_after_wrapping_and_reveal() {
    use terse_editor::editor::Dir;
    let texts = [
        "# 中文 **粗体** hello world  你好 1234567 中文",
        "- [ ] \u{1F469}\u{200D}\u{1F4BB}  e\u{301}  \nnext\n\nlast\n",
        "```rust\nlet foo = 10;\n\nfoo\n```",
        "hello   ",
    ];
    let Some((engine, _device, ed, mut view)) = laid_out(&texts) else {
        return;
    };
    for block in &ed.doc().blocks {
        let mut offset = 0;
        loop {
            let pos = Position::new(block.id, offset);
            paint_frame(&mut view, &engine, ed.doc(), pos, (180., 115.));
            let Some((x, y, _, h)) = view.caret_rect() else {
                panic!(
                    "missing caret at {pos:?} {:?}",
                    view.layout
                        .blocks()
                        .iter()
                        .find(|b| b.id() == pos.block.0)
                        .unwrap()
                        .lines()
                )
            };
            assert!(
                (0.0..180.0).contains(&x) && y >= 0. && y + h <= 115.01,
                "{pos:?} rect {x} {y} {h}"
            );
            if offset == block.text.len() {
                break;
            }
            offset = Editor::move_offset(&block.text, offset, Dir::Right);
        }
    }
}

#[test]
fn scroll_follows_a_jump_before_culling_but_respects_manual_scrolling() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["some text"; 80]) else {
        return;
    };
    let end = Position::new(BlockId(80), 9);
    paint_frame(&mut view, &engine, ed.doc(), end, (300., 120.));
    let (_, y, _, h) = view.caret_rect().unwrap();
    assert!(view.scroll_offset() > 1000. && y >= 0. && y + h <= 120.);
    view.scroll_by(10000.);
    paint_frame(&mut view, &engine, ed.doc(), end, (300., 120.));
    assert_eq!(view.scroll_offset(), 0.);
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(BlockId(79), 0),
        (300., 120.),
    );
    assert!(view.scroll_offset() > 1000.);
}

#[test]
fn preedit_replaces_backward_selection_without_mutating_the_document() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["start A", "**middle**", "B end"])
    else {
        return;
    };
    let sel = Selection {
        anchor: Position::new(BlockId(3), 1),
        focus: Position::new(BlockId(1), 6),
    };
    for input in [Some(("中文输入法测试", 6)), None] {
        let mut encoder = Encoder::new().unwrap();
        view.paint_with_images(
            &mut encoder,
            &engine,
            Theme::light(),
            ed.doc(),
            Some(sel.focus),
            sel,
            input,
            150.,
            240.,
            None,
        );
        if input.is_some() {
            assert_eq!(view.layout.blocks().len(), 1);
            assert_eq!(
                view.layout.blocks()[0].projection().text,
                "start 中文输入法测试 end"
            );
            assert!(view.layout.blocks()[0].lines().len() > 1);
            assert!(view.caret_rect().is_some());
        } else {
            assert_eq!(view.layout.blocks().len(), 3);
            assert_eq!(view.layout.blocks()[1].projection().text, "**middle**");
            let coverage = sel.coverage(ed.doc());
            let offsets: Vec<_> = ed
                .doc()
                .blocks
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    let s = coverage(i, b).unwrap();
                    (s.anchor.offset, s.focus.offset)
                })
                .collect();
            assert_eq!(offsets, [(6, 7), (0, 10), (0, 1)]);
        }
    }
    assert_eq!(ed.doc().blocks[0].text, "start A");
    assert_eq!(ed.doc().blocks[2].text, "B end");
}

#[test]
fn moving_within_an_atom_reuses_the_actual_wrapped_lines() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["**alpha**"]) else {
        return;
    };
    let ptr = view.layout.blocks()[0].lines().as_ptr();
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(BlockId(1), 4),
        (640., 240.),
    );
    assert_eq!(view.layout.blocks()[0].lines().as_ptr(), ptr);
}

#[test]
fn concealed_markdown_hits_the_source_at_both_mixed_script_edges() {
    let src = "sfa**题库**tips";
    let Some((engine, _device, ed, view)) = laid_out(&["intro", src]) else {
        return;
    };
    let lb = &view.layout.blocks()[1];
    assert_eq!(lb.projection().text, "sfa题库tips");
    let line = &lb.lines()[0];
    assert_eq!(line.pieces.len(), 3);
    for (pair, offset) in line.pieces.windows(2).zip([5, 13]) {
        let edge = (pair[0].x + pair[0].metrics.width + pair[1].x) * 0.5;
        assert!(
            (line.caret_x(
                engine.shaper(),
                &lb.projection().text,
                lb.to_layout_caret(offset)
            ) - edge)
                .abs()
                < 0.01
        );
        let hit = view.hit_test(
            &engine,
            ed.doc(),
            lb.text_x() + edge,
            lb.y() + line.height * 0.5,
        );
        assert_eq!(hit, Some((Position::new(BlockId(lb.id()), offset), false)));
    }
}

#[test]
fn wrapped_line_coordinates_use_the_local_run_origin() {
    let Some((engine, _device, ed, mut view)) =
        laid_out(&["one two three four five six seven eight nine ten eleven twelve"])
    else {
        return;
    };
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(BlockId(1), 0),
        (170., 400.),
    );
    let b = &view.layout.blocks()[0];
    for line in &b.lines()[1..] {
        let (lo, hi) = (line.lo, line.hi);
        assert_eq!(line.caret_x(engine.shaper(), &b.projection().text, lo), 0.);
        for at in lo..hi {
            let x = line.caret_x(engine.shaper(), &b.projection().text, at);
            assert_eq!(
                line.caret_byte(engine.shaper(), &b.projection().text, x),
                at,
                "line {lo}..{hi} x={x}"
            );
        }
    }
}

#[test]
fn a_keystroke_re_wraps_only_the_edited_block() {
    let Some((engine, _device, mut ed, mut view)) = laid_out(&[
        "first paragraph",
        "second *paragraph* with a `code` bit",
        "third paragraph",
    ]) else {
        return;
    };
    let ids: Vec<BlockId> = ed.doc().blocks.iter().map(|b| b.id).collect();
    let focus = Position::new(ids[1], 6);
    paint_frame(&mut view, &engine, ed.doc(), focus, (640.0, 240.0));
    let before = view.layout.blocks().to_vec();

    ed.set_selection(Selection::caret(focus));
    ed.insert_text("X");
    paint_frame(&mut view, &engine, ed.doc(), focus, (640.0, 240.0));
    let after = view.layout.blocks().to_vec();

    assert_eq!(after.len(), before.len());
    for i in [0usize, 2] {
        assert_eq!(after[i].projection().text, before[i].projection().text);
        assert_eq!(after[i].lines(), before[i].lines());
        assert_eq!(after[i].y(), before[i].y());
        assert!(after[i].has_same_layout_inputs(&before[i]));
    }
    assert!(!after[1].has_same_layout_inputs(&before[1]));
    assert!(after[1].projection().text.contains('X'));
}

#[test]
fn a_caret_move_reuses_every_block() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["alpha", "beta", "gamma", "delta"])
    else {
        return;
    };
    let ids: Vec<BlockId> = ed.doc().blocks.iter().map(|b| b.id).collect();
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(ids[0], 5),
        (640.0, 240.0),
    );
    let before = view.layout.blocks().to_vec();
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(ids[0], 0),
        (640.0, 240.0),
    );
    let after = view.layout.blocks().to_vec();
    for i in 1..before.len() {
        assert!(after[i].has_same_layout_inputs(&before[i]));
        assert_eq!(after[i].lines(), before[i].lines());
    }
}

#[test]
fn a_geometry_change_re_wraps_unchanged_blocks() {
    let Some((engine, _device, ed, mut view)) = laid_out(&[
        "a paragraph long enough to wrap when the column is narrow",
        "another paragraph, also wide enough to wrap at some widths",
    ]) else {
        return;
    };
    let caret = Position::new(ed.doc().blocks[0].id, 0);
    paint_frame(&mut view, &engine, ed.doc(), caret, (640.0, 240.0));
    let wide = view.layout.blocks().to_vec();

    paint_frame(&mut view, &engine, ed.doc(), caret, (320.0, 240.0));
    let narrow = view.layout.blocks().to_vec();
    assert_ne!(wide[0].avail(), narrow[0].avail());
    assert_eq!(narrow[0].source(), wide[0].source());
    assert_ne!(wide[0].lines(), narrow[0].lines());

    engine.set_scale(2.0);
    paint_frame(&mut view, &engine, ed.doc(), caret, (320.0, 240.0));
    assert_eq!(view.layout.blocks()[0].scale(), 2.0);
    engine.set_scale(1.0);
}

#[test]
fn revealing_an_atom_re_derives_its_block() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["a *word* here", "next"]) else {
        return;
    };
    let id = ed.doc().blocks[0].id;
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(id, 13),
        (640.0, 240.0),
    );
    let concealed = view.layout.blocks().to_vec();
    assert!(!concealed[0].projection().text.contains('*'));
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(id, 4),
        (640.0, 240.0),
    );
    let revealed = view.layout.blocks().to_vec();
    assert!(revealed[0].projection().text.contains('*'));
    assert!(!revealed[0].has_same_layout_inputs(&concealed[0]));
}

#[test]
fn unfocused_gfm_table_renders_grid_and_hits_exact_cell_and_link() {
    let table = "| Name | Link |\n| --- | ---: |\n| Alice | [Docs](https://example.com) |";
    let Some((engine, _device, ed, mut view)) = laid_out(&["intro", table]) else {
        return;
    };
    let doc = ed.doc();
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(1), 0),
        (640., 400.),
    );
    let lb = &view.layout.blocks()[1];
    let lt = lb.table().expect("unfocused table must render grid");
    assert_eq!(lt.rows.len(), 2);
    // Click inside cell (row 1, col 0 -> "Alice").
    let r1 = &lt.rows[1];
    let c0 = &r1.cells[0];
    let hit = view
        .hit_test(
            &engine,
            doc,
            lb.text_x() + c0.x_off + TABLE_CELL_PAD_X + 2.0,
            lb.y() + r1.y_off + TABLE_CELL_PAD_Y + 4.0,
        )
        .unwrap()
        .0;
    assert_eq!(hit.block, BlockId(2));
    assert!(
        c0.src_range.contains(&hit.offset) || hit.offset == c0.src_range.end,
        "click must land in Alice cell {:?}, got {}",
        c0.src_range,
        hit.offset
    );
    // Ctrl+Click link hit inside cell (row 1, col 1 -> `[Docs](https://example.com)`).
    let c1 = &r1.cells[1];
    let line_x = table_cell_line_x(c1, &c1.lines[0]);
    let url = view.hit_link(
        &engine,
        doc,
        lb.text_x() + line_x + 4.0,
        lb.y() + r1.y_off + TABLE_CELL_PAD_Y + 4.0,
    );
    assert_eq!(url.as_deref(), Some("https://example.com"));
}

#[test]
fn unfocused_display_math_renders_preview_and_focus_reveals_latex_source() {
    let src = "$$\n\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n$$";
    let Some((engine, _device, ed, mut view)) = laid_out(&["intro", src]) else {
        return;
    };
    let doc = ed.doc();
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(1), 0),
        (640., 400.),
    );
    assert!(view.layout.blocks()[1].math_preview().is_some());
    // Focusing the math block reveals the source with LaTeX syntax highlighting.
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(2), 5),
        (640., 400.),
    );
    assert!(view.layout.blocks()[1].math_preview().is_none());
    assert!(
        view.layout.blocks()[1]
            .runs()
            .iter()
            .any(|r| r.ink == RunInk::Syntax(TokenKind::Keyword))
    );

    // Wide display math scales down to fit narrow cards, and nth-root frac renders cleanly.
    let wide_math = "$$\n\\sqrt[3]{\\frac{a + b + c + d + e + f + g + h}{x + y + z}} = \\sum_{i=1}^{n} \\alpha_i x_i^2\n$$";
    let Some((eng2, _dev2, ed2, mut v2)) = laid_out(&["intro", wide_math]) else {
        return;
    };
    paint_frame(
        &mut v2,
        &eng2,
        ed2.doc(),
        Position::new(BlockId(1), 0),
        (260., 400.),
    );
    let mp = v2.layout.blocks()[1].math_preview().expect("math preview");
    assert!(
        mp.size < v2.settings.font_size * 1.12,
        "wide equation should scale down to fit narrow card"
    );
}

#[test]
fn focused_table_caret_motion_reuses_layout_and_sparse_row_hits_row_end() {
    let table = "| A | B | C |\n|---|---|---|\n| 1 |";
    let Some((engine, _device, ed, mut view)) = laid_out(&["intro", table]) else {
        return;
    };
    let doc = ed.doc();
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(1), 0),
        (640., 400.),
    );
    // Clicking the missing 3rd cell of row 1 must land on row 1, never byte 0 of header.
    let lb = &view.layout.blocks()[1];
    let lt = lb.table().expect("table preview");
    let r1 = &lt.rows[1];
    let c2 = &r1.cells[2];
    let hit = view
        .hit_test(
            &engine,
            doc,
            lb.text_x() + c2.x_off + 10.0,
            lb.y() + r1.y_off + 10.0,
        )
        .unwrap()
        .0;
    assert!(
        hit.offset >= table.rfind('|').unwrap(),
        "got {}",
        hit.offset
    );

    // Moving caret inside a focused table reuses its wrapped lines pointer.
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(2), 2),
        (640., 400.),
    );
    let ptr = view.layout.blocks()[1].lines().as_ptr();
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(2), 5),
        (640., 400.),
    );
    assert_eq!(view.layout.blocks()[1].lines().as_ptr(), ptr);
}

#[test]
fn revealed_inline_code_suppresses_padding_next_to_backticks() {
    let idle = proj("a `code` b", None);
    let idle_runs = inline_items(&idle, 0, idle.text.len());
    let idle_specs = run_specs_for(&idle_runs, 17.0, BODY_WEIGHT, false);
    assert_eq!(idle_specs[1].pad_l, INLINE_CODE_PAD_H);
    assert_eq!(idle_specs[1].pad_r, INLINE_CODE_PAD_H);

    let rev = proj("a `code` b", Some(caret(4)));
    let rev_runs = inline_items(&rev, 0, rev.text.len());
    let rev_specs = run_specs_for(&rev_runs, 17.0, BODY_WEIGHT, false);
    // rev_runs: "a ", "`", "code", "`", " b"
    assert_eq!(rev_specs[2].pad_l, 0.0);
    assert_eq!(rev_specs[2].pad_r, 0.0);
}

#[test]
fn task_gutters_stay_aligned_and_clicks_on_text_never_toggle() {
    let Some((engine, _device, ed, view)) = laid_out(&["intro", "- [ ] open", "- [x] done"]) else {
        return;
    };
    let open = &view.layout.blocks()[1];
    let done = &view.layout.blocks()[2];
    assert_eq!(open.text_x(), done.text_x());
    for b in [open, done] {
        let y = b.y() + b.first_line_height() * 0.5;
        assert_eq!(view.hit_checkbox(b.text_x(), y), None);
        assert_eq!(
            view.hit_checkbox(b.text_x() - 22., y),
            Some(BlockId(b.id()))
        );
        assert_eq!(
            view.hit_test(&engine, ed.doc(), b.text_x(), y)
                .unwrap()
                .0
                .offset,
            6
        );
    }
    let widths = slot_widths(&engine, &doc_of(&["- [ ] item", "", "- [x] item"]), 16.);
    assert_eq!(widths[0], widths[2]);
}

#[test]
fn a_short_page_does_not_scroll_into_unused_bottom_space() {
    let Some((_, _device, _, view)) = laid_out(&["line"; 6]) else {
        return;
    };
    assert!(view.scrollbar_thumb_rect(640., 240.).is_none());
    assert!(view.scrollbar_thumb_rect(640., 180.).is_some());
}

#[test]
fn code_action_stays_clear_of_source_and_clipped_headers() {
    let Some((engine, _device, _, mut view)) = laid_out(&["~~~\ntext\n~~~", "~~~\n~~~", "prose"])
    else {
        return;
    };
    let y = view.layout.blocks()[0].y();
    let (_, rect) = view.code_action(&engine, 100., y + 1.).unwrap();
    assert!(
        rect.x >= view.layout.blocks()[0].text_x() + view.layout.blocks()[0].marker_width(&engine)
    );
    assert!(rect.y + rect.h <= y + view.layout.blocks()[0].band_height());
    assert!(view.code_action(&engine, 100., y - 1.).is_none());
    for b in &view.layout.blocks()[1..] {
        assert!(view.code_action(&engine, 100., b.y() + 5.).is_none());
    }
    view.scroll_y = y + 1.;
    assert!(view.code_action(&engine, 100., 5.).is_none());
}

#[test]
fn hit_checkbox_and_hit_link_identify_interactive_targets() {
    let Some((engine, _device, ed, mut view)) = laid_out(&[
        "intro",
        "- [ ] ship feature",
        "see [Terse](https://terse.dev) now",
    ]) else {
        return;
    };
    let doc = ed.doc();
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(1), 0),
        (640., 400.),
    );
    let (bx, by, bw, bh) = view.layout.blocks()[1]
        .checkbox_doc_rect()
        .expect("checkbox rect");
    assert_eq!(
        view.hit_checkbox(bx + bw * 0.5, by + bh * 0.5),
        Some(BlockId(2))
    );
    let lb2 = &view.layout.blocks()[2];
    let link_x = lb2.text_x() + lb2.lines()[0].caret_x(engine.shaper(), &lb2.projection().text, 5);
    let link_y = lb2.y() + lb2.band_height() + 8.0;
    assert_eq!(
        view.hit_link(&engine, doc, link_x, link_y).as_deref(),
        Some("https://terse.dev")
    );
}

#[test]
fn empty_alt_image_collapses_blank_line_and_click_hits_image_span() {
    let hash = BlobHash::of_bytes(b"screenshot");
    let src = format!("![]({})", hash.uri());
    let Some((engine, _device, ed, mut view)) = laid_out(&["intro", &src]) else {
        return;
    };
    let doc = ed.doc();
    view.set_image_dims(hash.clone(), (400, 200));
    paint_frame(
        &mut view,
        &engine,
        doc,
        Position::new(BlockId(1), 0),
        (640., 400.),
    );
    let lb = &view.layout.blocks()[1];
    assert!(lb.collapse_empty_text());
    assert_eq!(
        lb.images()[0].y_off,
        0.0,
        "no blank line gap above standalone image"
    );
    let hit_left = view
        .hit_test(&engine, doc, lb.text_x() + 20.0, lb.y() + 40.0)
        .unwrap()
        .0;
    assert_eq!(hit_left, Position::new(BlockId(2), 0));
    let hit_right = view
        .hit_test(
            &engine,
            doc,
            lb.text_x() + lb.images()[0].w - 10.0,
            lb.y() + 40.0,
        )
        .unwrap()
        .0;
    assert_eq!(hit_right, Position::new(BlockId(2), src.len()));
}

#[test]
fn visible_image_hashes_respects_viewport_and_prefetch_window() {
    let mut texts = Vec::new();
    let h_top = BlobHash::of_bytes(b"top-img");
    let h_bot = BlobHash::of_bytes(b"bot-img");
    texts.push(format!("![top]({})", h_top.uri()));
    for _ in 0..80 {
        texts.push("filler paragraph line".to_string());
    }
    texts.push(format!("![bot]({})", h_bot.uri()));
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let Some((engine, _device, ed, mut view)) = laid_out(&refs) else {
        return;
    };
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(BlockId(1), 0),
        (640., 240.),
    );
    let vis = view.visible_image_hashes(100.0);
    assert!(vis.contains(&h_top));
    assert!(!vis.contains(&h_bot));
    let first = view.take_changed_image_window().unwrap();
    assert!(!first.contains(&h_bot));
    assert!(view.take_changed_image_window().is_none());
    let caret = Position::new(BlockId(1), 0);
    paint_frame(&mut view, &engine, ed.doc(), caret, (640., 1600.));
    assert_eq!(view.scroll_offset(), 0.);
    assert!(view.take_changed_image_window().unwrap().contains(&h_bot));
    paint_frame(&mut view, &engine, ed.doc(), caret, (640., 1600.));
    assert!(view.take_changed_image_window().is_none());
    paint_frame(&mut view, &engine, ed.doc(), caret, (320., 1600.));
    assert!(view.take_changed_image_window().is_some());
}

fn proj(text: &str, sel: Option<Selection>) -> Projection {
    Projection::with_focus(text, sel.and_then(|s| s.local_range(BlockId(1))))
}

pub(super) fn ink(px: &[u8]) -> Vec<u8> {
    px.chunks_exact(4)
        .map(|p| u8::from(p[0] < 250 || p[1] < 250 || p[2] < 250))
        .collect()
}

pub(super) fn laid_out(
    texts: &[&str],
) -> Option<(TextEngine, optics_gfx::Device, Editor, EditorView)> {
    let device = test_device()?;
    let engine = TextEngine::new(&device).expect("graphics text engine");
    let ed = doc_of_editor(texts);
    let mut view = EditorView::new();
    view.invalidate_layout();
    let mut encoder = optics_gfx::Encoder::new().expect("graphics encoder");
    view.paint_with_images(
        &mut encoder,
        &engine,
        Theme::light(),
        ed.doc(),
        None,
        Selection::caret(Position::new(BlockId(1), 0)),
        None,
        640.0,
        240.0,
        None,
    );
    Some((engine, device, ed, view))
}

pub(super) fn doc_of_editor(texts: &[&str]) -> Editor {
    let mut ed = Editor::new(Doc::empty(DocId(1)));
    ed.doc_mut().blocks.clear();
    for (i, t) in texts.iter().enumerate() {
        ed.doc_mut()
            .blocks
            .push(Block::new(BlockId(i as u64 + 1), *t));
    }
    ed
}

fn doc_of(texts: &[&str]) -> Doc {
    let blocks = texts
        .iter()
        .enumerate()
        .map(|(i, t)| Block::new(BlockId(i as u64 + 1), *t))
        .collect();
    Doc::from_parts(
        terse_editor::DocId(1),
        blocks,
        0,
        BlockId(texts.len() as u64 + 1),
    )
}

#[test]
fn run_sweep_matches_nested_and_clipped_style_membership() {
    let src = r"***hi*** [**a** and *b*](url) \* ~~c~~ ==d==";
    let all = Selection {
        anchor: caret(0).anchor,
        focus: caret(src.len()).focus,
    };
    for sel in [None, Some(caret(1)), Some(all)] {
        let p = proj(src, sel);
        for (lo, hi) in [(0, p.text.len()), (1, p.text.len() - 1)] {
            let mut start = lo;
            for item in inline_items(&p, lo, hi) {
                assert!(lo + item.end > start);
                for at in start..lo + item.end {
                    assert_eq!(item.is_delimiter(), p.is_scaffolding(at));
                    if !item.is_delimiter() {
                        assert_eq!(item.kinds, p.kinds_at_display(at));
                    }
                }
                start = lo + item.end;
            }
            assert_eq!(start, hi);
        }
    }
}

#[test]
fn large_selected_block_emits_one_run_per_delimiter_and_content_interval() {
    let src = "**x** ".repeat(16_384);
    let all = Selection {
        anchor: caret(0).anchor,
        focus: caret(src.len()).focus,
    };
    let p = proj(&src, Some(all));
    let runs = inline_items(&p, 0, p.text.len());
    assert_eq!(runs.len(), 4 * 16_384);
    assert_eq!(runs.last().unwrap().end, src.len());
}

#[test]
fn concealed_atom_is_one_plain_run() {
    let p = proj("a *b* c", Some(caret(0)));
    assert_eq!(p.text, "a b c");
    let items = line_items(&p, 0, p.text.len());
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|i| !i.is_delimiter()));
    assert_eq!(items[1].kinds, vec![SpanKind::Italic]);
}

#[test]
fn revealed_delimiters_split_into_scaffolding_runs() {
    let p = proj("*b*", Some(caret(1)));
    let kinds: Vec<(bool, Vec<SpanKind>)> = line_items(&p, 0, p.text.len())
        .iter()
        .map(|i| (i.is_delimiter(), i.kinds.clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (true, vec![]),
            (false, vec![SpanKind::Italic]),
            (true, vec![]),
        ]
    );
}

#[test]
fn nested_bold_italic_merges_span_kinds_in_sweep_line() {
    let p = proj("a ***x*** b", None);
    assert_eq!(p.text, "a x b");
    let items = line_items(&p, 0, p.text.len());
    assert_eq!(items.len(), 3);
    assert!(items[1].kinds.contains(&SpanKind::Bold));
    assert!(items[1].kinds.contains(&SpanKind::Italic));
}

#[test]
fn plain_text_is_a_single_content_run() {
    let p = proj("hello", None);
    let items = line_items(&p, 0, p.text.len());
    assert_eq!(items.len(), 1);
    assert!(!items[0].is_delimiter());
    assert!(items[0].kinds.is_empty());
}

#[test]
fn a_revealed_heading_keeps_its_prefix_outside_body_runs() {
    let p = proj("## Title", Some(caret(0)));
    assert_eq!(p.text, "Title");
    assert_eq!(p.head().outside_flow().unwrap().as_range(), &(0..3));
    let items = line_items(&p, 0, p.text.len());
    assert_eq!(items.len(), 1);
    assert!(!items[0].is_delimiter());
}

#[test]
fn concealed_marker_offers_chrome_instead_of_a_run() {
    let p = proj("- item", None);
    assert_eq!(p.text, "item");
    assert_eq!(p.chrome(), Some(Chrome::Bullet));
    let items = line_items(&p, 0, p.text.len());
    assert_eq!(items.len(), 1);
    assert!(!items[0].is_delimiter());
}

#[test]
fn chrome_and_revealed_marker_are_mutually_exclusive() {
    for off in 0..=3 {
        let p = proj("- x", Some(caret(off)));
        assert_eq!(p.chrome(), None);
    }
    assert_eq!(proj("- x", None).chrome(), Some(Chrome::Bullet));
}

#[test]
fn fenced_language_comes_from_the_source_info_string() {
    let src = "```c++\nint main(){}\n```";
    let shape = magimark::block::shape(src);
    assert_eq!(shape.language(src), "c++");
}

#[test]
fn prefix_reveal_preserves_body_geometry_and_caret_stops() {
    let texts = [
        "- sdf",
        "- [x] task",
        "- [ ] task",
        "9. number",
        "123. number",
        "> quote",
        "## heading",
        "  - nested",
        "> > - 中文 hello world wrap this line",
        "> ## heading",
        "###### title",
        "+ hello",
        "* hello",
        "plain",
    ];
    let Some((engine, _device, ed, mut view)) = laid_out(&texts) else {
        return;
    };
    let doc = ed.doc();
    let geometry = |lb: &LaidBlock| {
        (
            lb.text_x(),
            lb.avail(),
            lb.y(),
            lb.height(),
            lb.lines()
                .iter()
                .map(|l| (l.lo, l.hi, l.top, l.baseline))
                .collect::<Vec<_>>(),
        )
    };
    for size in [(190., 900.), (640., 900.)] {
        paint_frame(
            &mut view,
            &engine,
            doc,
            Position::new(doc.blocks.last().unwrap().id, 0),
            size,
        );
        let idle: Vec<_> = view.layout.blocks().iter().map(geometry).collect();
        for (i, block) in doc.blocks.iter().enumerate().take(texts.len() - 1) {
            paint_frame(&mut view, &engine, doc, Position::new(block.id, 0), size);
            assert_eq!(
                view.layout
                    .blocks()
                    .iter()
                    .map(geometry)
                    .collect::<Vec<_>>(),
                idle,
                "{}",
                block.text
            );
            let lb = &view.layout.blocks()[i];
            assert_eq!(lb.projection().slot(), Slot::Gutter);
            assert_eq!(lb.marker(), &block.text[block.shape().head()]);
            assert_eq!(lb.projection().text, block.text[block.shape().content]);
            for off in 0..=lb.marker().len() {
                let pos = Position::new(BlockId(lb.id()), off);
                let x = view.caret_anchor_for(&engine, lb, pos).unwrap().x - lb.text_x();
                assert_eq!(lb.line_byte(&engine, 0, x), off, "{}", block.text);
            }
        }
    }
}

#[test]
fn source_line_reveal_survives_soft_wrap_and_stops_at_newline() {
    let src = "- abc def ghi jkl mno pqr\ncontinuation";
    let Some((engine, _device, ed, mut view)) = laid_out(&[src]) else {
        return;
    };
    for (off, shown) in [
        (0, true),
        (src.find('\n').unwrap(), true),
        (src.len(), false),
        (5, true),
    ] {
        paint_frame(
            &mut view,
            &engine,
            ed.doc(),
            Position::new(BlockId(1), off),
            (150., 320.),
        );
        let lb = &view.layout.blocks()[0];
        assert!(lb.lines().len() > 2);
        assert_eq!(lb.projection().head().revealed(), shown);
        assert_eq!(
            lb.projection().chrome(),
            if shown { None } else { Some(Chrome::Bullet) }
        );
        assert!((lb.prefix_x() - view.layout.page_x()).abs() < 0.01);
    }
}

#[test]
fn a_container_has_padding_and_no_gutter() {
    let cols = columns(&magimark::block::shape("```rust"), 0., 0., 680.);
    assert_eq!(cols.text_x, CODE_PAD_H);
    assert_eq!(cols.avail, 680.0 - 2.0 * CODE_PAD_H);
}

#[test]
fn an_ordered_ornament_says_exactly_what_the_source_says() {
    for (src, want) in [
        ("1. a", "1."),
        ("1) a", "1)"),
        ("12. a", "12."),
        ("007. a", "007."),
    ] {
        let p = proj(src, None);
        assert_eq!(p.chrome(), Some(Chrome::Number));
        assert_eq!(p.shape.ordered_numeral(src), Some(want));
    }
}

fn engine() -> Option<TextEngine> {
    let device = test_device()?;
    Some(TextEngine::new(&device).expect("graphics text engine"))
}

#[test]
fn quote_reveals_its_prefix_at_the_end_of_the_line() {
    let src = "> quoted text";
    let p = proj(src, Some(caret(src.len())));
    assert_eq!(p.head().outside_flow().unwrap().as_range(), &(0..2));
    assert_eq!(p.text, "quoted text");
    assert_eq!(proj(src, None).chrome(), Some(Chrome::QuoteBar));
}

#[test]
fn a_list_run_shares_one_gutter_wide_enough_for_its_widest_marker() {
    let Some(engine) = engine() else { return };
    let texts = ["1. one", "9. nine", "10. ten"];
    let doc = doc_of(&texts);
    let widths = slot_widths(&engine, &doc, 17.0);
    assert!(widths.windows(2).all(|w| w[0] == w[1]));
    let widest = marker_width(&engine, "10. ten", &doc.blocks[2].shape(), 17.0);
    assert_eq!(widths[0], widest.required);
}

#[test]
fn arrow_up_from_an_empty_list_item_stays_after_the_prefix() {
    let Some((engine, _device, ed, mut view)) = laid_out(&["- sdfaf", "- sdfads", "- "]) else {
        return;
    };
    let doc = ed.doc();
    let mut pos = Position::new(BlockId(3), 2);
    paint_frame(&mut view, &engine, doc, pos, (640., 240.));
    let x = view.caret_rect().unwrap().0;
    let mut goal = None;
    for (up, id) in [(true, 2), (true, 1), (false, 2), (false, 3)] {
        let (next, g, upstream) = view
            .visual_vertical(Some(&engine), doc, pos, up, goal)
            .unwrap();
        assert_eq!(next, Position::new(BlockId(id), 2));
        view.set_upstream(upstream);
        paint_frame(&mut view, &engine, doc, next, (640., 240.));
        assert!((view.caret_rect().unwrap().0 - x).abs() < 0.01);
        pos = next;
        goal = Some(g);
    }
}

#[test]
fn code_header_reserves_a_target_and_footer_uses_a_compact_row() {
    let Some((_, _, _, view)) = laid_out(&["```rust\nbody\n```"]) else {
        return;
    };
    let lb = &view.layout.blocks()[0];
    assert!(lb.band_height() > 0.0);
    assert_eq!(lb.band_height(), COPY_SIZE);
    let below = lb.height() - (lb.band_height() + lb.lines()[0].height);
    assert!(below < lb.band_height());
    assert_eq!(lb.lines().last().unwrap().height, below);
}

#[test]
fn fence_header_preserves_editable_spaces_and_never_splits_crlf() {
    let src = "  ```rust  \r\nbody\r\n```";
    let Some((engine, _device, ed, mut view)) = laid_out(&[src, "after"]) else {
        return;
    };
    let end = src.find('\r').unwrap();
    let id = ed.doc().blocks[0].id;
    let start = Position::new(id, 0);
    for v in [&view, &EditorView::new()] {
        assert_eq!(v.visual_line_range(ed.doc(), start), Some((0, end)));
    }
    let lb = &view.layout.blocks()[0];
    let mut previous = f32::NEG_INFINITY;
    for offset in 0..=end {
        let pos = Position::new(id, offset);
        let x = view.caret_anchor_for(&engine, lb, pos).unwrap().x;
        assert!(x > previous, "invisible stop at {offset}");
        assert_eq!(
            view.hit_test(&engine, ed.doc(), x, lb.y() + 4.).unwrap().0,
            pos
        );
        previous = x;
    }
    let right = lb.text_x() + 300.;
    let pos = Position::new(id, end);
    assert_eq!(lb.band_byte_for_goal(&engine, right), end);
    paint_frame(
        &mut view,
        &engine,
        ed.doc(),
        Position::new(BlockId(2), 0),
        (640., 240.),
    );
    let lb = &view.layout.blocks()[0];
    assert!(!lb.projection().head().revealed());
    assert_eq!(
        view.hit_test(&engine, ed.doc(), right, lb.y() + 4.)
            .unwrap()
            .0,
        pos
    );
}

#[test]
fn clicking_a_band_reaches_the_opening_line_and_the_body_stays_the_body() {
    let Some((engine, _device, ed, view)) = laid_out(&["```rust\nbody text\n```"]) else {
        return;
    };
    let lb = &view.layout.blocks()[0];
    let head = lb.projection().shape.head();
    assert_eq!(&ed.doc().blocks[0].text[head.clone()], "```rust\n");

    let band_y = lb.y() + 6.0;
    let left = view
        .hit_test(&engine, ed.doc(), lb.text_x() - 8.0, band_y)
        .expect("hit")
        .0
        .offset;
    assert_eq!(left, head.start);
    // Clicking right of ` ```rust ` lands at the end of ` ```rust ` (before `\n`).
    let right = view
        .hit_test(
            &engine,
            ed.doc(),
            lb.text_x() + lb.marker_width(&engine) + 10.0,
            band_y,
        )
        .expect("hit")
        .0
        .offset;
    assert_eq!(right, head.end - 1);

    let body = view
        .hit_test(
            &engine,
            ed.doc(),
            lb.text_x() + 4.0,
            lb.y() + lb.band_height() + 4.0,
        )
        .expect("hit")
        .0
        .offset;
    assert!(body >= lb.projection().shape.content.start);
}

#[test]
fn typed_indent_has_distinct_caret_stops() {
    let Some((engine, _device, ed, view)) = laid_out(&["  - nested"]) else {
        return;
    };
    let lb = &view.layout.blocks()[0];
    assert_eq!(
        view.visual_line_range(ed.doc(), Position::new(BlockId(lb.id()), 5))
            .unwrap()
            .0,
        0
    );
    let mut previous = f32::NEG_INFINITY;
    for off in 0..=4 {
        let pos = Position::new(BlockId(lb.id()), off);
        let x = view.caret_anchor_for(&engine, lb, pos).unwrap().x - lb.text_x();
        assert!(x > previous);
        assert_eq!(
            view.hit_test(&engine, ed.doc(), lb.text_x() + x, lb.y() + 10.)
                .unwrap()
                .0
                .offset,
            off
        );
        previous = x;
    }
}

#[test]
fn a_fence_keeps_its_body_and_puts_the_opening_line_in_the_band() {
    let src = "```rust\nfn main() {}\n```";
    let idle = proj(src, None);
    let focused = proj(src, Some(caret(0)));
    assert_eq!(idle.text, "fn main() {}\n```");
    assert_eq!(focused.text, idle.text);
    assert_eq!(focused.head(), &Head::Band(SourceRange(0..8)));
    assert_eq!(focused.slot(), Slot::Band);
}
