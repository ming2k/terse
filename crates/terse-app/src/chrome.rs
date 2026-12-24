//! Notes sidebar, editor viewport and document status.

use crate::app::{App, SaveState, Sidebar};
use optics_app::Frame;
use optics_ui::patterns::{Dialog, DialogSize, MenuItem, PopupMenu};
use optics_ui::{Align, BorderEdges, Color, CornerRadii, CursorHint, Rect, Style};
use terse_editor::DocId;
use terse_render::{Rgba, Theme as RenderTheme};

/// Width of the collapsible notes-list panel beside the editor (logical px).
pub const PANEL_W: f32 = 228.0;
/// Height of the bottom status bar (logical px).
pub const STATUS_BAR_H: f32 = 28.0;

pub(crate) const RAIL: f32 = 46.;
const PANEL_HEADER_H: f32 = 52.0;
const PANEL_PAD_H: f32 = 10.0;
const NOTE_ROW_H: f32 = 32.0;

fn render_theme(dark: bool) -> RenderTheme {
    if dark {
        RenderTheme::dark()
    } else {
        RenderTheme::light()
    }
}

/// Build the unified scene graph for the current frame.
pub fn build(f: &mut Frame, app: &mut App) {
    let theme = app.ui_theme();
    f.set_theme(theme);
    app.search_focused = false;

    f.row().flex(1.).gap(0.).cross(Align::Stretch).show(|f| {
        tools(f, app);
        if app.settings_open {
            crate::preferences::page(f, app);
        } else {
            f.column().flex(1.).gap(0.).cross(Align::Stretch).show(|f| {
                f.row().flex(1.).gap(0.).show(|f| {
                    if app.sidebar_open {
                        notes_panel(f, app);
                    }
                    editor_viewport(f, app);
                });
                status_bar(f, app);
            });
        }
    });
    confirm_delete_modal(f, app);
}

fn tools(f: &mut Frame, app: &mut App) {
    let t = render_theme(app.dark);
    let icons = app.icons;
    let button = |f: &mut Frame, id: &str, label: &str, icon, active: bool| {
        let style = Style::new()
            .with_fg(rgba(if active { t.accent } else { t.text_secondary }))
            .with_bg(rgba(if active { t.active } else { t.sidebar }))
            .with_bg_hover(rgba(t.hover))
            .with_corner_radius(6.)
            .with_icon_size(18.)
            .with_padding(5.);
        f.icon_action(id, icon)
            .tooltip(label)
            .active(active)
            .style(style)
            .size(32., 32.)
            .show()
            .clicked
    };
    f.column()
        .width(RAIL)
        .padding_xy(7., 10.)
        .gap(6.)
        .bg(rgba(t.sidebar))
        .border(rgba(t.border))
        .border_edges(BorderEdges::RIGHT)
        .border_width(1.)
        .show(|f| {
            for (panel, id, title, icon) in [
                (Sidebar::Notes, "notes-panel", "Notes", icons.sidebar),
                (
                    Sidebar::Search,
                    "search-panel",
                    "Search notes (Ctrl+F)",
                    icons.search,
                ),
                (Sidebar::Trash, "trash-panel", "Trash", icons.trash),
            ] {
                let active = app.sidebar_open && !app.settings_open && app.sidebar == panel;
                if button(f, id, title, icon, active) {
                    app.settings_open = false;
                    app.sidebar_open = !active;
                    app.sidebar = panel;
                    app.focus_search = panel == Sidebar::Search && app.sidebar_open;
                }
            }
            f.column().flex(1.).empty();
            if button(
                f,
                "preferences",
                "Settings (Ctrl+,)",
                icons.settings,
                app.settings_open,
            ) {
                app.settings_open = !app.settings_open;
            }
        });
}

/// The "delete forever" confirmation modal.
fn confirm_delete_modal(f: &mut Frame, app: &mut App) {
    let Some(target) = app.confirm_delete else {
        return;
    };
    let title = app
        .trashed
        .iter()
        .find(|d| d.id == target)
        .map(|d| display_title(&d.title))
        .unwrap_or_default();

    enum Decision {
        Keep,
        Delete,
    }
    let mut decision = None;
    let t = render_theme(app.dark);
    let result = Dialog::new("confirm-delete", "Delete note permanently?")
        .size(DialogSize::new(420., 190.))
        .show(f, app.display_size, |f| {
            f.text(&format!(
                "“{title}” will be removed with all its blocks. This cannot be undone."
            ))
            .size(13.5)
            .color(rgba(t.text_secondary))
            .wrap(true)
            .max_width((app.display_size.0 - 76.0).clamp(160., 352.))
            .show();
            f.spacer(4.0);
            f.row().gap(8.0).items_center().show(|f| {
                f.row().flex(1.0).empty();
                if f.action("Cancel")
                    .id("modal-cancel")
                    .subtle()
                    .show()
                    .clicked
                {
                    decision = Some(Decision::Keep);
                }
                if f.action("Delete forever")
                    .id("modal-delete")
                    .primary()
                    .style(Style::new().with_accent(rgba(t.danger())))
                    .show()
                    .clicked
                {
                    decision = Some(Decision::Delete);
                }
            });
        });

    if result.is_some_and(|(chrome, _)| chrome.close_clicked) {
        decision = Some(Decision::Keep);
    }
    if let Some(choice) = decision {
        app.confirm_delete = None;
        if matches!(choice, Decision::Delete) {
            app.delete_note_forever(target);
        }
    }
}

fn panel_width(app: &App) -> f32 {
    (app.display_size.0 * 0.30).clamp(136., PANEL_W)
}

/// The collapsible notes list beside the editor viewport.
fn notes_panel(f: &mut Frame, app: &mut App) {
    let t = render_theme(app.dark);
    f.column()
        .width(panel_width(app))
        .gap(0.0)
        .bg(rgba(t.sidebar))
        .border(rgba(t.border))
        .border_width(1.0)
        .border_edges(BorderEdges::RIGHT)
        .cross(Align::Stretch)
        .show(|f| {
            // Header: title + count + subtle new-note button.
            f.row()
                .height(PANEL_HEADER_H)
                .padding_xy(14.0, 0.0)
                .gap(8.0)
                .items_center()
                .show(|f| {
                    f.text(match app.sidebar {
                        Sidebar::Notes => "Notes",
                        Sidebar::Search => "Search",
                        Sidebar::Trash => "Trash",
                    })
                    .size(13.5)
                    .weight(600.0)
                    .color(rgba(t.text))
                    .show();
                    count_label(
                        f,
                        &(if app.sidebar == Sidebar::Trash {
                            app.trashed.len()
                        } else if app.sidebar == Sidebar::Search
                            && !app.search_buf.as_str().trim().is_empty()
                        {
                            app.search_hits.len()
                        } else {
                            app.docs.len()
                        })
                        .to_string(),
                        t,
                    );
                    f.row().flex(1.0).empty();

                    let btn_style = Style::new()
                        .with_fg(rgba(t.text_secondary))
                        .with_bg_hover(rgba(t.hover))
                        .with_corner_radius(7.0)
                        .with_icon_size(15.0)
                        .with_padding(6.0);
                    if f.icon_action("panel-new-note", app.icons.plus)
                        .tooltip("New note (Ctrl+N)")
                        .size(28.0, 28.0)
                        .style(btn_style)
                        .show()
                        .clicked
                    {
                        app.new_document();
                    }
                });

            if app.sidebar == Sidebar::Search {
                f.row()
                    .padding_xy(PANEL_PAD_H, 0.)
                    .gap(6.)
                    .items_center()
                    .show(|f| {
                        let response = f
                            .field("search", &mut app.search_buf)
                            .flex(1.)
                            .placeholder("Search notes")
                            .show();
                        app.search_focused = response.focused;
                        if std::mem::take(&mut app.focus_search)
                            && let Some(ui) = &mut app.ui
                        {
                            app.search_focused = ui.focus("search");
                        }
                        if response.changed {
                            app.run_search();
                            f.scroll_to("note-list", 0., 0.);
                        }
                    });
                f.spacer(8.);
            }
            let trash = app.sidebar == Sidebar::Trash;
            let searching =
                app.sidebar == Sidebar::Search && !app.search_buf.as_str().trim().is_empty();
            let docs: Vec<_> = if !trash && searching {
                app.search_hits
                    .iter()
                    .map(|hit| (DocId(hit.id), display_title(&hit.title)))
                    .collect()
            } else {
                (if trash { &app.trashed } else { &app.docs })
                    .iter()
                    .map(|d| (d.id, display_title(&d.title)))
                    .collect()
            };
            f.scroll_area(if trash { "trash-list" } else { "note-list" })
                .flex(1.)
                .padding_xy(PANEL_PAD_H, 4.)
                .autohide(true)
                .show(|f| {
                    f.column().gap(2.).cross(Align::Stretch).show_flat(|f| {
                        if docs.is_empty() {
                            f.text(if trash {
                                "Trash is empty"
                            } else if searching {
                                "No matching notes"
                            } else {
                                "No notes yet"
                            })
                            .size(13.)
                            .color(rgba(t.muted))
                            .show();
                        }
                        let current = app.current_doc_id;
                        for (id, title) in docs {
                            if trash {
                                f.row().items_center().gap(3.).height(NOTE_ROW_H).show(|f| {
                                    f.text(&title)
                                        .flex(1.)
                                        .ellipsis()
                                        .size(13.)
                                        .color(rgba(t.text))
                                        .show();
                                    if f.action("Restore")
                                        .id(&format!("restore-{}", id.0))
                                        .subtle()
                                        .show()
                                        .clicked
                                    {
                                        app.restore_note(id);
                                    }
                                    if f.icon_action(&format!("delete-{}", id.0), app.icons.trash)
                                        .tooltip("Delete forever…")
                                        .size(24., 24.)
                                        .show()
                                        .clicked
                                    {
                                        app.confirm_delete = Some(id);
                                    }
                                });
                                continue;
                            }
                            let selected = current == Some(id);
                            let row_style = Style::new()
                                .with_fg(rgba(if selected { t.text } else { t.text_secondary }))
                                .with_bg_hover(rgba(t.hover))
                                .with_bg_pressed(rgba(t.active))
                                .with_corner_radius(5.0)
                                .with_font_size(13.5);
                            let widget_id = format!("note-doc-{}", id.0);
                            let resp = f
                                .item(&title)
                                .id(&widget_id)
                                .selected(selected)
                                .icon(app.icons.note, 14.0)
                                .height(NOTE_ROW_H)
                                .ellipsis()
                                .style(row_style)
                                .show();

                            let menu_id = format!("note-menu-{}", id.0);
                            if resp.right_clicked {
                                f.place_open(&menu_id);
                            }
                            note_context_menu(f, app, &menu_id, resp.rect, id);
                            if resp.clicked && current != Some(id) {
                                app.open_document(id);
                            }
                        }
                    });
                });
        });
}

fn editor_viewport(f: &mut Frame, app: &mut App) {
    let t = render_theme(app.dark);
    let fallback_x = RAIL
        + if app.sidebar_open {
            panel_width(app)
        } else {
            0.
        };
    let solved = f
        .node_bounds("editor-viewport")
        .filter(|r| r.w > 1.0 && r.h > 1.0);
    let target_w = solved
        .map(|r| r.w)
        .unwrap_or_else(|| (app.display_size.0 - fallback_x).max(1.0));
    let target_h = solved
        .map(|r| r.h)
        .unwrap_or_else(|| (app.display_size.1 - STATUS_BAR_H).max(1.0));

    app.ensure_editor_display_list(target_w, target_h, f.scale());

    let resp = f
        .viewport(
            "editor-viewport",
            app.cached_editor_dl.as_ref(),
            app.editor_dl_revision,
        )
        .flex(1.0)
        .bg(rgba(t.background))
        .cursor(CursorHint::Text)
        .focusable()
        .show();

    if resp.rect.w > 1.0 && resp.rect.h > 1.0 {
        if (resp.rect.w - target_w).abs() > 0.5 || (resp.rect.h - target_h).abs() > 0.5 {
            optics_app::Application::request_frame();
        }
        app.editor_rect = resp.rect;
    } else if app.editor_rect.w <= 0.0 {
        app.editor_rect = Rect {
            x: fallback_x,
            y: 0.0,
            w: target_w,
            h: target_h,
        };
    }
}

fn status_bar(f: &mut Frame, app: &mut App) {
    let t = render_theme(app.dark);
    f.row()
        .height(STATUS_BAR_H)
        .padding_xy(14.0, 0.0)
        .gap(12.0)
        .items_center()
        .bg(rgba(t.status_bar))
        .border(rgba(t.border))
        .border_width(1.0)
        .border_edges(BorderEdges::TOP)
        .show(|f| {
            let button = Style::new()
                .with_fg(rgba(t.text_secondary))
                .with_icon_size(15.)
                .with_padding(3.)
                .with_corner_radius(4.);
            if !app.sidebar_open
                && f.icon_action("new", app.icons.plus)
                    .tooltip("New note (Ctrl+N)")
                    .style(button)
                    .size(23., 23.)
                    .show()
                    .clicked
            {
                app.new_document();
            }
            let (dot_color, save_text) = match app.save_state {
                SaveState::Saved => (t.muted, "Saved"),
                SaveState::Modified => (t.warning(), "Modified"),
                SaveState::Saving => (t.accent, "Saving…"),
                SaveState::Error => (t.danger(), "Save error"),
            };

            f.row().gap(6.0).items_center().show(|f| {
                f.column()
                    .width(5.0)
                    .height(5.0)
                    .bg(rgba(dot_color))
                    .corner_radii(CornerRadii::uniform(2.5))
                    .empty();
                f.text(save_text)
                    .size(11.5)
                    .weight(500.0)
                    .color(rgba(t.text_secondary))
                    .show();
            });

            if app.settings.show_counts && app.display_size.0 > 520.0 && app.notice.is_none() {
                let (words, chars) = app.note_counts();
                f.text(&format!("{words} words · {chars} chars"))
                    .size(11.5)
                    .color(rgba(t.muted))
                    .show();
            }

            f.row().flex(1.0).empty();

            if let Some(notice) = &app.notice {
                f.text(notice)
                    .flex(1.0)
                    .ellipsis()
                    .size(11.5)
                    .weight(500.0)
                    .color(rgba(t.accent))
                    .show();
            }

            if app.display_size.0 > 380. {
                f.row().gap(4.0).items_center().show(|f| {
                    let zoom_style = Style::new()
                        .with_fg(rgba(t.text_secondary))
                        .with_font_size(11.5)
                        .with_padding(4.0)
                        .with_corner_radius(5.0);
                    if f.action("−")
                        .id("status-font-dec")
                        .subtle()
                        .style(zoom_style)
                        .show()
                        .clicked
                    {
                        app.adjust_font_size(-1.0);
                    }
                    f.text(&format!("{}px", app.settings.font_size.round() as i32))
                        .size(11.5)
                        .weight(500.0)
                        .color(rgba(t.muted))
                        .show();
                    if f.action("+")
                        .id("status-font-inc")
                        .subtle()
                        .style(zoom_style)
                        .show()
                        .clicked
                    {
                        app.adjust_font_size(1.0);
                    }
                });
            }

            if f.icon_action(
                "theme",
                if app.dark {
                    app.icons.sun
                } else {
                    app.icons.moon
                },
            )
            .tooltip("Toggle theme (Ctrl+L)")
            .style(button)
            .size(23., 23.)
            .show()
            .clicked
            {
                app.toggle_theme();
            }
        });
}

fn count_label(f: &mut Frame, text: &str, t: RenderTheme) {
    f.text(text).size(12.0).color(rgba(t.muted)).show();
}

fn note_context_menu(f: &mut Frame, app: &mut App, menu_id: &str, anchor: Rect, id: DocId) {
    let items = [
        MenuItem::new("Open"),
        MenuItem::new("Export as Markdown…"),
        MenuItem::separator(),
        MenuItem::new("Move to Trash"),
    ];
    if let Some(idx) = PopupMenu::new(menu_id).show(f, anchor, &items) {
        match idx {
            0 => app.open_document(id),
            1 => {
                app.export_note_pick(id);
            }
            3 => app.trash_note(id),
            _ => {}
        }
    }
}

fn rgba(c: Rgba) -> Color {
    Color::rgba(c.r, c.g, c.b, c.a)
}

fn display_title(title: &str) -> String {
    if title.is_empty() {
        "Untitled".to_string()
    } else {
        title.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::ChromeIcons;
    use optics_ui::{Input, Ui};
    use terse_store::Store;

    #[test]
    fn chrome_builds_all_views_without_duplicate_ids_or_overflow() {
        let mut ui = Ui::headless().expect("headless ui");
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.new_document();
        app.trash_note(app.docs[0].id);

        let input = Input::new((1200.0, 800.0), 0.016);
        for dark in [false, true] {
            app.dark = dark;
            for (panel, settings) in [
                (Sidebar::Notes, false),
                (Sidebar::Search, false),
                (Sidebar::Trash, false),
                (Sidebar::Notes, true),
            ] {
                app.sidebar = panel;
                app.settings_open = settings;
                ui.frame(&input, |f| build(f, &mut app));
                let st = ui.stats();
                assert_eq!(
                    st.duplicate_count, 0,
                    "duplicate widget id in {panel:?} settings={settings} dark={dark}"
                );
                assert_eq!(
                    st.overflow,
                    optics_ui::Overflow::default(),
                    "ui overflow in {panel:?} settings={settings} dark={dark}"
                );
                let snap = ui.snapshot().expect("snapshot must build");
                ui.activate(&snap).expect("snapshot must activate");
            }
            app.display_size = (370., 560.);
            ui.frame(&Input::new(app.display_size, 0.016), |f| build(f, &mut app));
            assert_eq!(ui.stats().duplicate_count, 0);
            assert_eq!(ui.stats().overflow, optics_ui::Overflow::default());
            app.display_size = input.display_size();
            app.settings_open = false;
            app.sidebar = Sidebar::Notes;
            app.sidebar_open = false;
            ui.frame(&input, |f| build(f, &mut app));
            let st = ui.stats();
            assert_eq!(st.duplicate_count, 0, "duplicate id with collapsed sidebar");
            assert_eq!(st.overflow, optics_ui::Overflow::default());
            app.sidebar_open = true;
        }
    }
}
