use super::tests::{doc_of_editor, ink};
use super::*;
use terse_render::DocumentTheme as Theme;
use terse_render::markdown::block::{IMAGE_MAX_H, NEST_INDENT, fit_image_box};
use terse_render::markdown::runs::line_visual_width;
use terse_render::style as typography;
use terse_render::text::Family;

const W: u32 = 640;
const H: u32 = 240;

fn frame(
    device: &optics_gfx::Device,
    engine: &TextEngine,
    texts: &[&str],
    offset: usize,
) -> Option<Vec<u8>> {
    render_frame(
        device,
        engine,
        texts,
        offset,
        false,
        &mut EditorView::new(),
        Theme::light(),
    )
}

fn render_frame(
    device: &optics_gfx::Device,
    engine: &TextEngine,
    texts: &[&str],
    offset: usize,
    show_caret: bool,
    view: &mut EditorView,
    theme: Theme,
) -> Option<Vec<u8>> {
    let sel = Selection::caret(Position::new(BlockId(texts.len() as u64), offset));
    render_selection(device, engine, texts, sel, show_caret, view, theme)
}

fn render_selection(
    device: &optics_gfx::Device,
    engine: &TextEngine,
    texts: &[&str],
    sel: Selection,
    show_caret: bool,
    view: &mut EditorView,
    theme: Theme,
) -> Option<Vec<u8>> {
    let surface = optics_gfx::Surface::offscreen_readback(device, W, H).ok()?;
    let mut canvas = optics_gfx::Canvas::new(&surface).ok()?;
    let ed = doc_of_editor(texts);
    let scale = engine.scale();
    let mut encoder = optics_gfx::Encoder::new().ok()?;
    encoder.scale(scale, scale);
    view.paint_with_images(
        &mut encoder,
        engine,
        theme,
        ed.doc(),
        show_caret.then_some(sel.focus),
        sel,
        None,
        W as f32 / scale,
        H as f32 / scale,
        None,
    );
    let dl = encoder.finish().ok()?;

    let mut f = surface.begin_frame().ok()?;
    f.request_readback().ok()?;
    let session = canvas
        .begin_session(
            &mut f,
            optics_gfx::CanvasPassOptions {
                clear: Some(theme.background.to_packed()),
                ..Default::default()
            },
        )
        .ok()?;
    session.submit_display_list(&dl).ok()?;
    session.end().ok()?;
    f.submit().ok()?.present().ok()?;

    let mut px = vec![0u8; (W * H * 4) as usize];
    surface.read_pixels(&mut px).ok()?;
    Some(px)
}

#[test]
fn selected_separators_paint_once_even_when_both_local_ranges_are_empty() {
    let Some(device) = test_device() else { return };
    let engine = TextEngine::new(&device).unwrap();
    let theme = Theme::light();
    let start = Position::new(BlockId(1), 1);
    for (texts, end, count) in [
        (vec!["a\nb"], Position::new(BlockId(1), 2), 1),
        (vec!["a", "b"], Position::new(BlockId(2), 0), 1),
        (vec!["a\n", "", "b"], Position::new(BlockId(3), 0), 3),
    ] {
        let mut view = EditorView::new();
        let mut render = |selection| {
            render_selection(&device, &engine, &texts, selection, false, &mut view, theme).unwrap()
        };
        let before = render(Selection::caret(start));
        let after = render(Selection {
            anchor: start,
            focus: end,
        });
        assert_eq!(
            after,
            render(Selection {
                anchor: end,
                focus: start
            })
        );
        let changed: Vec<_> = before
            .chunks_exact(4)
            .zip(after.chunks_exact(4))
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| ((i as u32 % W) as f32, (i as u32 / W) as f32))
            .collect();
        assert!(!changed.is_empty());
        let rows: Vec<_> = view
            .layout
            .blocks()
            .iter()
            .flat_map(|b| {
                b.lines().iter().map(move |line| {
                    (
                        b.text_x() + line_visual_width(line),
                        b.y() + line.top,
                        line.height,
                    )
                })
            })
            .take(count)
            .collect();
        for &(x, y, h) in &rows {
            assert!(
                changed
                    .iter()
                    .any(|&(u, v)| (u - x).abs() < 2. && (v - y - h * 0.5).abs() < 2.)
            );
        }
        assert!(changed.iter().all(|&(u, v)| rows.iter().any(|&(x, y, h)| {
            (x - 1.0..x + 8.).contains(&u) && (y - 1.0..y + h).contains(&v)
        })));
    }
}

fn line_extents(mask: &[u8]) -> Vec<(u32, u32)> {
    let row_ink = |y: u32| (0..W).any(|x| mask[(y * W + x) as usize] != 0);
    let mut out = Vec::new();
    let mut y = 0u32;
    while y < H {
        if !row_ink(y) {
            y += 1;
            continue;
        }
        let top = y;
        while y < H && row_ink(y) {
            y += 1;
        }
        let cols: Vec<u32> = (0..W)
            .filter(|&x| (top..y).any(|r| mask[(r * W + x) as usize] != 0))
            .collect();
        if let (Some(lo), Some(hi)) = (cols.first(), cols.last()) {
            out.push((*lo, *hi));
        }
    }
    out
}

#[test]
fn blink_preserves_overhangs_and_keeps_mixed_script_strokes_on_the_pixel_grid() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).unwrap();
    engine.set_default_family(Family::OPTICS_TEXT_FAMILY_SANS);
    let theme = Theme::dark();
    let mut view = EditorView::new();
    view.configure(terse_store::Settings {
        font_size: 17.,
        ..Default::default()
    });
    let text = ["sfa题库 sdf我需要继续的对话："];
    for (scale, width) in [
        (2., 1),
        (1., 1),
        (1.25, 1),
        (1.5, 1),
        (1.75, 1),
        (2.5, 2),
        (3., 2),
    ] {
        engine.set_scale(scale);
        let hidden = render_frame(&device, &engine, &text, 2, false, &mut view, theme).unwrap();
        // Compare all positions with the same hidden frame. Any
        // glyph shift outside the stroke would widen the changed area.
        for byte in [2, 3, 6, text[0].find('我').unwrap()] {
            let visible =
                render_frame(&device, &engine, &text, byte, true, &mut view, theme).unwrap();
            let (x, top, _, height) = view.caret_rect().unwrap();
            let axis = x * scale;
            let first = (top * scale).round() as usize;
            let rows = (height * scale).round() as usize;
            let mut left = W;
            let mut right = 0;
            for (i, (before, after)) in hidden
                .chunks_exact(4)
                .zip(visible.chunks_exact(4))
                .enumerate()
            {
                if before == after {
                    continue;
                }
                assert!((first..first + rows).contains(&(i / W as usize)));
                let x = i as u32 % W;
                left = left.min(x);
                right = right.max(x);
                // The dark palette separates paper, caret and text in
                // the red channel. Allow one step for sRGB quantisation.
                let solid = after[0].abs_diff(theme.caret.r) <= 1;
                let ink = before[0].abs_diff(theme.background.r);
                if ink <= 1 {
                    assert!(solid, "blurred edge at {x}, byte {byte} at {scale}x");
                } else if ink > theme.text.r.abs_diff(theme.background.r) / 4 {
                    assert!(!solid, "occluded ink at {x}, byte {byte} at {scale}x");
                    if before[0].abs_diff(theme.text.r) <= 1 {
                        assert!(after[0].abs_diff(theme.text.r) <= 1);
                    }
                }
            }
            assert!(left <= right);
            assert_eq!(right - left + 1, width);
            let centre = (left + right + 1) as f32 * 0.5;
            // At most half a logical pixel of optical adjustment plus
            // half a device pixel of rounding.
            assert!((centre - axis).abs() <= 0.5 * scale + 0.501);
            let clear = |lo, hi| {
                // At high scales a continuation row may occupy the same columns.
                hidden
                    .chunks_exact(W as usize * 4)
                    .skip(first)
                    .take(rows)
                    .all(|row| {
                        (lo..=hi).all(|x| row[x as usize * 4].abs_diff(theme.background.r) <= 1)
                    })
            };
            // Require only the clearance the hidden text actually offers.
            // A projecting f may leave no full column for the stroke.
            let nominal = axis - width as f32 * 0.5;
            let min = (nominal - 0.5 * scale).round() as u32;
            let max = (nominal + 0.5 * scale).round() as u32;
            for margin in [0, 1] {
                if (min..=max).any(|x| clear(x - margin, x + width - 1 + margin)) {
                    assert!(
                        clear(left - margin, right + margin),
                        "unused clearance at byte {byte}, {scale}×, x={left}"
                    );
                }
            }
        }
    }
}

#[test]
fn blink_is_confined_to_the_active_marker_or_visual_row() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).unwrap();
    engine.set_scale(1.);
    let theme = Theme::light();
    let check = |view: &mut EditorView, s: &str, byte| {
        let off = render_frame(&device, &engine, &[s], byte, false, view, theme).unwrap();
        let rect = view.caret_rect().unwrap();
        let on = render_frame(&device, &engine, &[s], byte, true, view, theme).unwrap();
        assert_eq!(view.caret_rect(), Some(rect));
        let (x, y, _, h) = rect;
        let mut count = 0;
        for (i, (a, b)) in off.chunks_exact(4).zip(on.chunks_exact(4)).enumerate() {
            if a == b {
                continue;
            }
            count += 1;
            let col = (i as u32 % W) as f32 + 0.5;
            let row = (i as u32 / W) as f32;
            assert!((col - x).abs() <= 1.01);
            assert!((y.round()..y.round() + h.round()).contains(&row));
        }
        assert!(count > 0, "no visible caret at byte {byte} in {s:?}");
        y
    };

    for (s, byte) in [
        ("", 0),
        ("- item", 1),
        ("```rust", 5),
        ("==sfa题==", 4),
        ("a  b", 2),
    ] {
        check(&mut EditorView::new(), s, byte);
    }
    let s = "alpha beta gamma ".repeat(10);
    let mut view = EditorView::new();
    check(&mut view, &s, 0);
    let byte = view.layout.blocks()[0].lines()[1].lo;
    let downstream = check(&mut view, &s, byte);
    view.set_upstream(true);
    let upstream = check(&mut view, &s, byte);
    assert!(upstream < downstream);
}

#[test]
fn bullet_reveal_preserves_body_pixels() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).unwrap();
    let active = ink(&frame(&device, &engine, &["- sdf"], 5).unwrap());
    let idle = ink(&frame(&device, &engine, &["- sdf", ""], 0).unwrap());
    let x = (typography::column(W as f32, &Default::default()).0
        + engine
            .measure(
                "- ",
                &style(
                    terse_store::settings::DEFAULT_FONT_SIZE,
                    Theme::light().muted,
                ),
            )
            .width)
        .floor() as usize;
    let body = |mask: &[u8]| {
        mask.chunks_exact(W as usize)
            .flat_map(|row| row[x..].iter().copied())
            .collect::<Vec<_>>()
    };
    assert!(body(&active).contains(&1));
    assert!(body(&active) == body(&idle), "body pixels moved on focus");
    assert_ne!(active, idle, "the marker should change");
}

#[test]
fn list_prefix_starts_where_a_plain_dash_starts() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).expect("graphics text engine");
    let render = |src: &str, offset| ink(&frame(&device, &engine, &[src], offset).unwrap());
    let plain = render("-", 1);
    let entered = render("- dfsdf", 0);
    let end = render("- dfsdf", 7);
    assert_eq!(entered, end);
    assert_eq!(line_extents(&plain)[0].0, line_extents(&end)[0].0);
}

#[test]
fn revealing_a_top_level_marker_does_not_make_it_look_nested() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).expect("graphics text engine");
    let render = |src: &str| {
        let pixels = frame(&device, &engine, &["- sibling", src], src.len()).unwrap();
        line_extents(&ink(&pixels))
    };
    let plain = render("- nested");
    let nested = render("  - nested");
    assert_eq!(plain.len(), 2);
    assert_eq!(nested.len(), 2);
    assert_eq!(plain[0], nested[0]);
    let indent = NEST_INDENT;
    for (x0, x1) in [(plain[1].0, nested[1].0), (plain[1].1, nested[1].1)] {
        assert!((x1 as f32 - x0 as f32 - indent).abs() <= 1.0);
    }
}

#[test]
fn ordered_list_numeral_aligns_vertically_with_item_text() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).expect("graphics text engine");
    let pixels = frame(&device, &engine, &["1. HHHH", "other"], 0).unwrap();
    let mask = ink(&pixels);
    // Find vertical ink span of the numeral column (left of text_x) vs body
    // text ("HHHH") on block 0: their bottoms (baselines) must match within 2px.
    let mut left_ys = Vec::new();
    let mut right_ys = Vec::new();
    for y in 25..75u32 {
        for x in 20..56u32 {
            if mask[(y * W + x) as usize] != 0 {
                left_ys.push(y);
            }
        }
        for x in 56..140u32 {
            if mask[(y * W + x) as usize] != 0 {
                right_ys.push(y);
            }
        }
    }
    let (&l_bot, &r_bot) = (
        left_ys.iter().max().unwrap(),
        right_ys.iter().max().unwrap(),
    );
    assert!(
        l_bot.abs_diff(r_bot) <= 2,
        "ordered numeral baseline ({l_bot}) must align with body text ({r_bot})"
    );
}

#[test]
fn fit_image_box_preserves_aspect_ratio_and_clamps_bounds() {
    let (w, h) = fit_image_box(Some((1600, 800)), 600.0);
    assert!((w - 600.0).abs() < 0.01);
    assert!((h - 300.0).abs() < 0.01);

    let (w, h) = fit_image_box(Some((600, 1200)), 600.0);
    assert!((h - IMAGE_MAX_H).abs() < 0.01);
    assert!((w - IMAGE_MAX_H * 0.5).abs() < 0.01);

    let (w, h) = fit_image_box(Some((64, 48)), 600.0);
    assert!((w - 64.0).abs() < 0.01);
    assert!((h - 48.0).abs() < 0.01);
}

#[test]
fn inline_blob_image_reserves_box_and_updates_when_dims_arrive() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).expect("graphics text engine");
    let hash = BlobHash::of_bytes(b"fake-png-bytes");
    let src = format!("Figure: ![diagram]({})", hash.uri());
    let ed = doc_of_editor(&[&src]);
    let mut view = EditorView::new();
    let mut encoder = optics_gfx::Encoder::new().unwrap();
    view.paint_with_images(
        &mut encoder,
        &engine,
        Theme::light(),
        ed.doc(),
        None,
        Selection::caret(Position::new(BlockId(1), 0)),
        None,
        640.0,
        400.0,
        None,
    );
    assert_eq!(view.visible_images().len(), 1);
    let placeholder_h = view.visible_images()[0].h;

    view.set_image_dims(hash, (800, 200));
    let mut encoder = optics_gfx::Encoder::new().unwrap();
    view.paint_with_images(
        &mut encoder,
        &engine,
        Theme::light(),
        ed.doc(),
        None,
        Selection::caret(Position::new(BlockId(1), 0)),
        None,
        640.0,
        400.0,
        None,
    );
    assert_eq!(view.visible_images().len(), 1);
    let real = &view.visible_images()[0];
    assert!((real.w / real.h - 4.0).abs() < 0.05);
    assert!((real.h - placeholder_h).abs() > 1.0);
}

#[test]
fn unfocused_blob_image_with_alt_renders_actual_pixels_without_alt_chip() {
    let Some(device) = test_device() else {
        return;
    };
    let engine = TextEngine::new(&device).expect("graphics text engine");
    let store = terse_store::Store::open_memory().unwrap();
    let img_buf = image::ImageBuffer::from_pixel(160, 80, image::Rgba([30u8, 190, 70, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    img_buf.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let meta = store
        .put_blob(&png.into_inner(), "image/png", Some((160, 80)))
        .unwrap();

    let mut cache = ImageCache::new();
    cache.set_active_window([meta.hash.clone()]);
    cache.request(&store, &meta.hash);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !matches!(cache.render_state(&meta.hash), ImageRender::Ready(_)) {
        cache.poll_uploads(Some(&device));
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for background image decode");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let src = format!("![image]({})", meta.hash.uri());
    let ed = doc_of_editor(&["intro", &src]);
    let mut view = EditorView::new();
    view.set_image_dims(meta.hash.clone(), (160, 80));

    let surface = optics_gfx::Surface::offscreen_readback(&device, W, H).unwrap();
    let mut canvas = optics_gfx::Canvas::new(&surface).unwrap();
    let mut encoder = optics_gfx::Encoder::new().unwrap();
    view.paint_with_images(
        &mut encoder,
        &engine,
        Theme::light(),
        ed.doc(),
        None,
        Selection::caret(Position::new(BlockId(1), 0)),
        None,
        W as f32,
        H as f32,
        Some(&mut cache),
    );
    let dl = encoder.finish().unwrap();

    let lb = &view.layout.blocks()[1];
    assert!(
        lb.collapse_empty_text(),
        "unfocused ![image](blob://...) must collapse its alt line so no text chip appears above the image"
    );
    assert_eq!(lb.images()[0].y_off, 0.0);
    assert_eq!(view.visible_images().len(), 1);
    let vis = view.visible_images()[0].clone();

    let mut f = surface.begin_frame().unwrap();
    f.request_readback().unwrap();
    let session = canvas
        .begin_session(
            &mut f,
            optics_gfx::CanvasPassOptions {
                clear: Some(optics_gfx::rgba(255, 255, 255, 255)),
                ..Default::default()
            },
        )
        .unwrap();
    session.submit_display_list(&dl).unwrap();
    session.end().unwrap();
    f.submit().unwrap().present().unwrap();

    let mut px = vec![0u8; (W * H * 4) as usize];
    surface.read_pixels(&mut px).unwrap();
    let cx = (vis.x + vis.w * 0.5).round() as u32;
    let cy = (vis.y + vis.h * 0.5).round() as u32;
    let i = ((cy * W + cx) * 4) as usize;
    let rgb = [px[i], px[i + 1], px[i + 2], px[i + 3]];
    assert!(
        rgb[1] > 150 && rgb[0] < 65 && rgb[2] < 100,
        "rendered image box center ({cx},{cy}) must show green image pixels, got {rgb:?}"
    );

    // Moving down from block 1 enters the image block at the end of the atom, revealing source.
    let (next_pos, _, _) = view
        .visual_vertical(
            Some(&engine),
            ed.doc(),
            Position::new(BlockId(1), 0),
            false,
            None,
        )
        .unwrap();
    assert_eq!(next_pos, Position::new(BlockId(2), src.len()));
}
