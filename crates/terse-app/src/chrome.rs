//! Notes sidebar, editor viewport and document status.

use crate::app::{App, ConfirmDelete, NoteContextMenu, NoteMenuKind, SaveState, Sidebar};
use crate::theme::AppTheme;
use portico_app::Frame;
use portico_ui::patterns::{
    Dialog, DialogSize, MenuItem, Palette, PaletteCommand, PopupMenu, SplitOpts, split_handle,
};
use portico_ui::{
    Color, CursorPolicy, DEFAULT_CARET_BLINK_PERIOD_S, KeyConvention, Rect, Shadow, Style,
    TextSpan, Theme,
};
use terse_editor::DocId;
use terse_render::Rgba;

/// Default width of the collapsible notes-list panel beside the editor (logical px).
pub const PANEL_W: f32 = 212.0;
const MIN_PANEL_W: f32 = 136.0;
const MAX_PANEL_W: f32 = 420.0;
/// Height of the bottom status bar (logical px).
pub const STATUS_BAR_H: f32 = 28.0;

/// Width of the leftmost navigation rail (logical px).
pub(crate) const RAIL: f32 = 44.0;
const PANEL_HEADER_H: f32 = 44.0;
const PANEL_PAD_H: f32 = 8.0;
const NOTE_INSET: f32 = 6.0;
const NOTE_ROW_H: f32 = 32.0;
const META_SIZE: f32 = 12.0;
const NOTE_MENU_ID: &str = "note-context-menu";

/// Build the unified scene graph for the current frame.
pub fn build(f: &mut Frame, app: &mut App) {
    f.set_theme(ui_theme(app.render_theme()));
    f.set_control_cursor_policy(CursorPolicy::Arrow);
    f.set_caret_blink(if app.settings.blink_caret {
        DEFAULT_CARET_BLINK_PERIOD_S
    } else {
        0.0
    });
    if let Some((text, priority)) = app.take_announcement() {
        f.announce(&text, priority);
    }
    app.search_focused = false;
    reconcile_note_menu(f, app);

    f.row().flex(1.).gap(0.).items_stretch().show(|f| {
        tools(f, app);
        if app.settings_open {
            crate::preferences::page(f, app);
        } else {
            if app.sidebar_open {
                notes_panel(f, app);
                sidebar_splitter(f, app);
            }
            f.column().flex(1.).gap(0.).items_stretch().show(|f| {
                editor_viewport(f, app);
                code_action(f, app);
                status_bar(f, app);
            });
        }
    });
    note_context_menu(f, app);
    confirm_delete_modal(f, app);
    command_palette(f, app);
}

fn new_note_hint(keys: KeyConvention) -> &'static str {
    match keys {
        KeyConvention::Mac => "New note (Cmd+N)",
        KeyConvention::Pc => "New note (Ctrl+N)",
    }
}

fn tools(f: &mut Frame, app: &mut App) {
    let t = app.render_theme();
    let icons = app.icons;
    let keys = f.key_convention();
    let (search_hint, settings_hint) = match keys {
        KeyConvention::Mac => ("Search notes (Cmd+F)", "Settings (Cmd+,)"),
        KeyConvention::Pc => ("Search notes (Ctrl+F)", "Settings (Ctrl+,)"),
    };
    let button = |f: &mut Frame, id: &str, label: &str, icon, active: bool| {
        // Portico uses the pressed fill for a latched subtle button. Giving
        // it a resting background would derive a brighter fill from the ink.
        let style = Style::new()
            .with_fg(rgba(if active { t.doc.accent } else { t.doc.muted }))
            .with_bg_hover(rgba(t.hover))
            .with_bg_pressed(rgba(t.active))
            .with_corner_radius(6.)
            .with_icon_size(17.)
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
        .padding_xy(6., 6.)
        .gap(6.)
        .bg(rgba(t.rail))
        .show(|f| {
            for (panel, id, title, icon) in [
                (Sidebar::Notes, "notes-panel", "Notes", icons.sidebar),
                (Sidebar::Search, "search-panel", search_hint, icons.search),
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
            if !app.sidebar_open
                && !app.settings_open
                && button(f, "new", new_note_hint(keys), icons.plus, false)
            {
                app.new_document();
            }
            f.column().flex(1.).empty();
            if button(
                f,
                "preferences",
                settings_hint,
                icons.settings,
                app.settings_open,
            ) {
                app.settings_open = !app.settings_open;
            }
        });
}

/// The permanent-deletion confirmation modal (single trashed note or Empty Trash).
fn confirm_delete_modal(f: &mut Frame, app: &mut App) {
    let Some(target) = app.confirm_delete else {
        return;
    };

    enum Decision {
        Keep,
        Confirm,
    }

    let mut decision = None;
    let t = app.render_theme();

    match target {
        ConfirmDelete::Note(id) => {
            let Some(title) = app
                .trashed
                .iter()
                .find(|d| d.id == id)
                .map(|d| display_title(&d.title).to_owned())
            else {
                app.confirm_delete = None;
                return;
            };
            let result = Dialog::new("confirm-delete", "Delete note permanently?")
                .size(DialogSize::new(420., 190.))
                .close_icon(app.icons.close)
                .show(f, app.display_size, |f| {
                    f.rich_text(&[
                        TextSpan::new("“"),
                        TextSpan::new(&title).bold().color(rgba(t.doc.text)),
                        TextSpan::new(
                            "” will be removed with all its blocks. This cannot be undone.",
                        ),
                    ])
                    .size(13.5)
                    .color(rgba(t.text_secondary))
                    .wrap(true)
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
                            .style(Style::new().with_accent(rgba(t.danger)))
                            .show()
                            .clicked
                        {
                            decision = Some(Decision::Confirm);
                        }
                    });
                });
            if result.is_some_and(|(chrome, _)| chrome.close_clicked) {
                decision = Some(Decision::Keep);
            }
            if let Some(choice) = decision {
                app.confirm_delete = None;
                if matches!(choice, Decision::Confirm) {
                    app.delete_note_forever(id);
                }
            }
        }
        ConfirmDelete::EmptyTrash => {
            let count = app.trashed.len();
            if count == 0 {
                app.confirm_delete = None;
                return;
            }
            let count_label = if count == 1 {
                "1 note".to_owned()
            } else {
                format!("{count} notes")
            };
            let result = Dialog::new("confirm-empty-trash", "Empty Trash?")
                .size(DialogSize::new(420., 190.))
                .close_icon(app.icons.close)
                .show(f, app.display_size, |f| {
                    f.rich_text(&[
                        TextSpan::new(if count == 1 { "" } else { "All " }),
                        TextSpan::new(&count_label).bold().color(rgba(t.doc.text)),
                        TextSpan::new(
                            " in Trash will be permanently deleted with all blocks. This cannot be undone.",
                        ),
                    ])
                    .size(13.5)
                    .color(rgba(t.text_secondary))
                    .wrap(true)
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
                        if f.action("Empty Trash")
                            .id("modal-empty-trash")
                            .primary()
                            .style(Style::new().with_accent(rgba(t.danger)))
                            .show()
                            .clicked
                        {
                            decision = Some(Decision::Confirm);
                        }
                    });
                });
            if result.is_some_and(|(chrome, _)| chrome.close_clicked) {
                decision = Some(Decision::Keep);
            }
            if let Some(choice) = decision {
                app.confirm_delete = None;
                if matches!(choice, Decision::Confirm) {
                    app.empty_trash();
                }
            }
        }
    }
}

fn max_panel_width(display_w: f32) -> f32 {
    (display_w - RAIL - 180.0).clamp(MIN_PANEL_W, MAX_PANEL_W)
}

fn panel_width(app: &App) -> f32 {
    let max_w = max_panel_width(app.display_size.0);
    app.sidebar_width.clamp(MIN_PANEL_W, max_w)
}

fn sidebar_splitter(f: &mut Frame, app: &mut App) {
    let max_w = max_panel_width(app.display_size.0);
    let opts = SplitOpts {
        min_size: MIN_PANEL_W,
        max_size: max_w,
        ..SplitOpts::default()
    };
    let mut width = panel_width(app);
    if split_handle(f, "sidebar-split", &mut width, &opts) {
        app.sidebar_width = width;
    }
}

fn editor_column_width(app: &App) -> f32 {
    let sidebar_w = if app.sidebar_open {
        panel_width(app)
    } else {
        0.0
    };
    (app.display_size.0 - RAIL - sidebar_w).max(1.0)
}

/// Deferred sidebar row interaction so the list renders directly from borrowed
/// slices via `Frame::for_each` with zero per-frame allocations.
enum NoteAction {
    Open(DocId),
    ContextMenu {
        id: DocId,
        kind: NoteMenuKind,
        anchor: Rect,
    },
}

/// The collapsible notes list beside the editor viewport.
fn notes_panel(f: &mut Frame, app: &mut App) {
    let t = app.render_theme();
    let mut action: Option<NoteAction> = None;

    f.column()
        .width(panel_width(app))
        .gap(0.0)
        .bg(rgba(t.sidebar))
        .items_stretch()
        .show(|f| {
            // Header: title + count + panel action (New note, or Empty in Trash).
            f.row()
                .height(PANEL_HEADER_H)
                .padding_xy(PANEL_PAD_H + NOTE_INSET, 0.0)
                .gap(6.0)
                .items_center()
                .show(|f| {
                    f.text(match app.sidebar {
                        Sidebar::Notes => "Notes",
                        Sidebar::Search => "Search",
                        Sidebar::Trash => "Trash",
                    })
                    .size(14.0)
                    .weight(600.0)
                    .color(rgba(t.doc.heading))
                    .show();
                    let count = if app.sidebar == Sidebar::Trash {
                        app.trashed.len()
                    } else if app.sidebar == Sidebar::Search
                        && !app.search_buf.as_str().trim().is_empty()
                    {
                        app.search_hits.len()
                    } else {
                        app.docs.len()
                    };
                    let mut count_buf = [0u8; 20];
                    count_label(f, fmt_usize(&mut count_buf, count), t);
                    f.row().flex(1.0).empty();

                    if app.sidebar == Sidebar::Trash {
                        let empty = app.trashed.is_empty();
                        let empty_style = Style::new()
                            .with_fg(rgba(if empty { t.doc.muted } else { t.danger }))
                            .with_bg_hover(rgba(t.hover))
                            .with_corner_radius(5.0)
                            .with_font_size(META_SIZE)
                            .with_padding(4.0);
                        if f.action("Empty")
                            .id("panel-empty-trash")
                            .height(28.)
                            .tooltip(if empty {
                                "Trash is empty"
                            } else {
                                "Empty Trash…"
                            })
                            .subtle()
                            .disabled(empty)
                            .style(empty_style)
                            .show()
                            .clicked
                            && !empty
                        {
                            app.confirm_delete = Some(ConfirmDelete::EmptyTrash);
                        }
                    } else {
                        let btn_style = Style::new()
                            .with_fg(rgba(t.text_secondary))
                            .with_bg_hover(rgba(t.hover))
                            .with_corner_radius(5.0)
                            .with_icon_size(16.0)
                            .with_padding(6.0);
                        let tip = new_note_hint(f.key_convention());
                        if f.icon_action("panel-new-note", app.icons.plus)
                            .tooltip(tip)
                            .size(28.0, 28.0)
                            .style(btn_style)
                            .show()
                            .clicked
                        {
                            app.new_document();
                        }
                    }
                });

            if app.sidebar == Sidebar::Search {
                f.row()
                    .padding_xy(PANEL_PAD_H, 0.)
                    .gap(4.)
                    .items_center()
                    .show(|f| {
                        let focus_now = std::mem::take(&mut app.focus_search);
                        if focus_now {
                            f.focus("search");
                        }
                        let response = f
                            .field("search", &mut app.search_buf)
                            .flex(1.)
                            .leading(app.icons.search, 14.0)
                            .select_all_on_focus(true)
                            .placeholder("Search notes")
                            .show();
                        app.search_focused = response.focused || focus_now;
                        if response.changed {
                            app.run_search();
                            f.scroll_to("note-list", 0., 0.);
                        }
                        if !app.search_buf.as_str().is_empty() {
                            let clear_style = Style::new()
                                .with_fg(rgba(t.doc.muted))
                                .with_bg_hover(rgba(t.hover))
                                .with_corner_radius(4.0)
                                .with_icon_size(13.0)
                                .with_padding(4.0);
                            if f.icon_action("clear-search", app.icons.close)
                                .tooltip("Clear search")
                                .size(24.0, 24.0)
                                .style(clear_style)
                                .show()
                                .clicked
                            {
                                app.search_buf.set("");
                                app.run_search();
                                f.scroll_to("note-list", 0., 0.);
                                f.focus("search");
                                app.search_focused = true;
                            }
                        }
                    });
                f.spacer(8.);
            }

            let trash = app.sidebar == Sidebar::Trash;
            let searching =
                app.sidebar == Sidebar::Search && !app.search_buf.as_str().trim().is_empty();
            let current = app.current_doc_id();
            let menu_target_key = app.note_menu.map(|m| (m.kind, m.doc_id));
            let cursor = app.cursor;
            let icons = app.icons;

            let kind = if trash {
                NoteMenuKind::Trashed
            } else {
                NoteMenuKind::Active
            };
            let mut render_row = |f: &mut Frame, id: DocId, title: &str| {
                let selected = !trash && current == Some(id);
                let menu_target = menu_target_key == Some((kind, id));
                let mut style = Style::new()
                    .with_fg(rgba(if selected || menu_target {
                        t.doc.text
                    } else {
                        t.text_secondary
                    }))
                    .with_bg_hover(rgba(t.hover))
                    .with_bg_pressed(rgba(t.active))
                    .with_corner_radius(5.)
                    .with_font_size(13.)
                    .with_gap(6.)
                    .with_padding(NOTE_INSET);
                if menu_target {
                    style = style.with_border(rgba(t.doc.accent)).with_border_width(1.);
                }
                let resp = f
                    .item(display_title(title))
                    .id(if trash { "trash-doc" } else { "note-doc" })
                    .selected(selected)
                    .icon(icons.note, 14.)
                    .height(NOTE_ROW_H)
                    .ellipsis()
                    .style(style)
                    .show();
                if resp.right_clicked {
                    action = Some(NoteAction::ContextMenu {
                        id,
                        kind,
                        anchor: context_menu_anchor(cursor, resp.rect),
                    });
                } else if !trash && resp.clicked && !selected {
                    action = Some(NoteAction::Open(id));
                }
            };

            f.scroll_area(if trash { "trash-list" } else { "note-list" })
                .flex(1.)
                .padding_xy(PANEL_PAD_H, 4.)
                .autohide(true)
                .show(|f| {
                    f.column().gap(0.).items_stretch().show_flat(|f| {
                        if trash {
                            if app.trashed.is_empty() {
                                empty_list_label(f, "Trash is empty", t);
                            } else {
                                f.for_each(
                                    &app.trashed,
                                    |d| d.id.0,
                                    |f, d| render_row(f, d.id, &d.title),
                                );
                            }
                        } else if searching {
                            if app.search_hits.is_empty() {
                                empty_list_label(f, "No matching notes", t);
                            } else {
                                f.for_each(
                                    &app.search_hits,
                                    |hit| hit.id,
                                    |f, hit| render_row(f, DocId(hit.id), &hit.title),
                                );
                            }
                        } else if app.docs.is_empty() {
                            empty_list_label(f, "No notes yet", t);
                        } else {
                            f.for_each(&app.docs, |d| d.id.0, |f, d| render_row(f, d.id, &d.title));
                        }
                    });
                });
        });

    if let Some(act) = action {
        match act {
            NoteAction::Open(id) => app.open_document(id),
            NoteAction::ContextMenu { id, kind, anchor } => {
                app.note_menu = Some(NoteContextMenu {
                    doc_id: id,
                    kind,
                    anchor,
                    open_requested: true,
                });
            }
        }
    }
}

fn empty_list_label(f: &mut Frame, text: &str, t: AppTheme) {
    f.text(text).size(13.).color(rgba(t.doc.muted)).show();
}

fn empty_editor_state(f: &mut Frame, app: &mut App) {
    let t = app.render_theme();
    let avail_w = editor_column_width(app);
    let content_w = (avail_w - 32.0).clamp(120.0, 320.0);
    let (heading, subtitle) = if app.docs.is_empty() && app.trashed.is_empty() {
        ("No notes yet", "Create a note to start writing.")
    } else if app.docs.is_empty() {
        (
            "No active notes",
            "Create a new note or restore one from Trash.",
        )
    } else {
        (
            "No note open",
            "Select a note from the sidebar or create a new one.",
        )
    };
    let show_trash_action = app.docs.is_empty()
        && !app.trashed.is_empty()
        && !(app.sidebar_open && app.sidebar == Sidebar::Trash);
    let mut create_note = false;
    let mut open_trash = false;

    f.column()
        .flex(1.0)
        .bg(rgba(t.doc.background))
        .items_center()
        .gap(0.0)
        .show(|f| {
            f.column().flex(1.0).empty();
            f.column()
                .width(content_w)
                .gap(8.0)
                .items_stretch()
                .show(|f| {
                    f.text(heading)
                        .size(18.0)
                        .weight(600.0)
                        .color(rgba(t.doc.heading))
                        .wrap(true)
                        .show();
                    f.text(subtitle)
                        .size(13.0)
                        .color(rgba(t.doc.muted))
                        .wrap(true)
                        .show();
                    f.spacer(4.0);
                    let tip = new_note_hint(f.key_convention());
                    if show_trash_action && content_w < 230.0 {
                        f.column().gap(6.0).items_stretch().show(|f| {
                            if f.action("New note")
                                .id("empty-new-note")
                                .tooltip(tip)
                                .primary()
                                .show()
                                .clicked
                            {
                                create_note = true;
                            }
                            if f.action("Open Trash")
                                .id("empty-open-trash")
                                .subtle()
                                .show()
                                .clicked
                            {
                                open_trash = true;
                            }
                        });
                    } else {
                        f.row().gap(8.0).items_center().show(|f| {
                            if f.action("New note")
                                .id("empty-new-note")
                                .tooltip(tip)
                                .primary()
                                .show()
                                .clicked
                            {
                                create_note = true;
                            }
                            if show_trash_action
                                && f.action("Open Trash")
                                    .id("empty-open-trash")
                                    .subtle()
                                    .show()
                                    .clicked
                            {
                                open_trash = true;
                            }
                        });
                    }
                });
            f.column().flex(1.0).empty();
        });

    if create_note {
        app.new_document();
    } else if open_trash {
        app.sidebar_open = true;
        app.sidebar = Sidebar::Trash;
    }
}

fn editor_viewport(f: &mut Frame, app: &mut App) {
    if app.open.is_none() {
        app.editor_rect = Rect::ZERO;
        empty_editor_state(f, app);
        return;
    }
    let t = app.render_theme();
    let fallback_x = RAIL
        + if app.sidebar_open {
            panel_width(app)
        } else {
            0.0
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
        .bg(rgba(t.doc.background))
        .cursor(app.editor_cursor)
        .focusable()
        .show();

    if resp.rect.w > 1.0 && resp.rect.h > 1.0 {
        if (resp.rect.w - target_w).abs() > 0.5 || (resp.rect.h - target_h).abs() > 0.5 {
            portico_app::Application::request_frame();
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

fn code_action(f: &mut Frame, app: &mut App) {
    let Some((id, rect)) = app.hovered_code_action() else {
        return;
    };
    let opts = portico_ui::PlaceOpts {
        band: portico_ui::Band::Chrome,
        interactive: true,
        ..portico_ui::PlaceOpts::exact(rect)
    };
    let action = format!("copy-code-{}", id.0);
    let clicked = f.place("code-header", &opts, |f| {
        f.icon_action(&action, app.icons.copy)
            .tooltip("Copy code")
            .skip_tab(true)
            .size(rect.w, rect.h)
            .style(
                Style::new()
                    .with_padding(4.)
                    .with_icon_size(15.)
                    .with_fg(rgba(app.render_theme().doc.muted)),
            )
            .show()
            .clicked
    });
    if clicked == Some(true) {
        app.copy_code(f, id);
    }
}

fn status_bar(f: &mut Frame, app: &mut App) {
    let t = app.render_theme();
    let avail_w = editor_column_width(app);
    f.row()
        .height(STATUS_BAR_H)
        .padding_xy(14.0, 0.0)
        .gap(10.0)
        .items_center()
        .bg(rgba(t.status_bar))
        .show(|f| {
            let status = match app.save_state() {
                None | Some(SaveState::Saved) => None,
                Some(SaveState::Modified) => Some((t.doc.muted, "Modified", None)),
                Some(SaveState::Saving) => Some((t.doc.muted, "Saving…", None)),
                Some(SaveState::Error) => Some((
                    t.danger,
                    "Save error",
                    Some("Last save failed; your edits remain in memory and will retry."),
                )),
            };
            if let Some((color, label, tip)) = status {
                let mut builder = f.text(label).size(META_SIZE).color(rgba(color));
                if let Some(tip) = tip {
                    builder = builder.tooltip(tip);
                }
                builder.show();
            }

            if let Some(notice) = &app.notice {
                f.text(notice)
                    .flex(1.0)
                    .ellipsis()
                    .tooltip(notice)
                    .size(META_SIZE)
                    .weight(500.0)
                    .color(rgba(t.doc.accent))
                    .show();
            } else {
                f.row().flex(1.0).empty();
            }

            if app.settings.show_counts
                && avail_w > 340.0
                && app.notice.is_none()
                && let Some((words, chars)) = app.note_counts()
            {
                let word_unit = if words == 1 { "word" } else { "words" };
                let char_unit = if chars == 1 { "char" } else { "chars" };
                count_label(f, &format!("{words} {word_unit} · {chars} {char_unit}"), t);
            }
        });
}

fn count_label(f: &mut Frame, text: &str, t: AppTheme) {
    f.text(text).size(META_SIZE).color(rgba(t.doc.muted)).show();
}

fn note_menu_valid(app: &App, menu: NoteContextMenu) -> bool {
    if app.settings_open || app.palette_open || !app.sidebar_open || app.confirm_delete.is_some() {
        return false;
    }
    match menu.kind {
        NoteMenuKind::Active => {
            app.sidebar != Sidebar::Trash && app.docs.iter().any(|d| d.id == menu.doc_id)
        }
        NoteMenuKind::Trashed => {
            app.sidebar == Sidebar::Trash && app.trashed.iter().any(|d| d.id == menu.doc_id)
        }
    }
}

/// Sync `app.note_menu` with Portico's transient open-set before building the
/// sidebar so the target-row outline drops immediately after Escape or
/// click-outside dismissal.
fn reconcile_note_menu(f: &mut Frame, app: &mut App) {
    let Some(menu) = app.note_menu else {
        return;
    };
    if menu.open_requested {
        return;
    }
    if !note_menu_valid(app, menu) {
        f.place_close(NOTE_MENU_ID);
        app.note_menu = None;
    } else if !f.place_is_open(NOTE_MENU_ID) {
        app.note_menu = None;
    }
}

/// Anchor a pointer-triggered context menu at the cursor point so it opens at
/// the click location and does not treat the entire row as a toggle trigger.
/// Falls back to `fallback` when the pointer is outside the row (e.g. keyboard
/// invocation).
fn context_menu_anchor(cursor: (f32, f32), fallback: Rect) -> Rect {
    let (x, y) = cursor;
    if x.is_finite()
        && y.is_finite()
        && x >= fallback.x
        && x < fallback.x + fallback.w
        && y >= fallback.y
        && y < fallback.y + fallback.h
    {
        Rect {
            x,
            y,
            w: 0.0,
            h: 0.0,
        }
    } else {
        fallback
    }
}

fn note_context_menu(f: &mut Frame, app: &mut App) {
    let Some(mut menu) = app.note_menu else {
        return;
    };
    if !note_menu_valid(app, menu) {
        f.place_close(NOTE_MENU_ID);
        app.note_menu = None;
        return;
    }
    if menu.open_requested {
        menu.open_requested = false;
        app.note_menu = Some(menu);
        // Close before reopening so a same-frame right-click while a menu is
        // already open gets a fresh `opened_frame` (preserving same-frame
        // dismissal grace) and resets PopupMenu's internal hover/focus state.
        f.place_close(NOTE_MENU_ID);
        f.place_open(NOTE_MENU_ID);
    } else if !f.place_is_open(NOTE_MENU_ID) {
        app.note_menu = None;
        return;
    }

    let icons = app.icons;
    match menu.kind {
        NoteMenuKind::Active => {
            let is_current = app.current_doc_id() == Some(menu.doc_id);
            let items = [
                MenuItem::new("Open").icon(icons.note).checked(is_current),
                MenuItem::new("Export as Markdown…").icon(icons.export),
                MenuItem::separator(),
                MenuItem::new("Move to Trash").icon(icons.trash),
            ];
            if let Some(idx) = PopupMenu::new(NOTE_MENU_ID).show(f, menu.anchor, &items) {
                app.note_menu = None;
                match idx {
                    0 => app.open_document(menu.doc_id),
                    1 => {
                        app.export_note_pick(menu.doc_id);
                    }
                    3 => app.trash_note(menu.doc_id),
                    _ => {}
                }
            }
        }
        NoteMenuKind::Trashed => {
            let items = [
                MenuItem::new("Restore").icon(icons.restore),
                MenuItem::separator(),
                MenuItem::new("Delete forever…").icon(icons.trash),
            ];
            if let Some(idx) = PopupMenu::new(NOTE_MENU_ID).show(f, menu.anchor, &items) {
                app.note_menu = None;
                match idx {
                    0 => app.restore_note(menu.doc_id),
                    2 => app.confirm_delete = Some(ConfirmDelete::Note(menu.doc_id)),
                    _ => {}
                }
            }
        }
    }
}

/// Quick command & note-switcher overlay (`Ctrl+K` / `Cmd+K`), powered by
/// `portico_ui::patterns::Palette` (Optics ADR-0188).
fn command_palette(f: &mut Frame, app: &mut App) {
    if !app.palette_open {
        return;
    }

    enum PaletteAction {
        NewNote,
        ToggleSidebar,
        SearchNotes,
        ToggleTheme,
        SaveNote,
        CopyCode(terse_editor::BlockId),
        ExportCurrent,
        InsertImage,
        EmptyTrash,
        OpenSettings,
        OpenNote(DocId),
    }

    let mod_prefix = match f.key_convention() {
        KeyConvention::Mac => "Cmd",
        KeyConvention::Pc => "Ctrl",
    };
    let icons = app.icons;
    let mut commands = Vec::with_capacity(10 + app.docs.len());
    let mut actions = Vec::with_capacity(10 + app.docs.len());

    let mut push = |cmd: PaletteCommand, act: PaletteAction| {
        commands.push(cmd);
        actions.push(act);
    };

    push(
        PaletteCommand::new("New note")
            .hint(format!("{mod_prefix}+N"))
            .icon(icons.plus),
        PaletteAction::NewNote,
    );
    push(
        PaletteCommand::new("Toggle sidebar")
            .hint(format!("{mod_prefix}+\\"))
            .icon(icons.sidebar),
        PaletteAction::ToggleSidebar,
    );
    push(
        PaletteCommand::new("Search notes")
            .hint(format!("{mod_prefix}+F"))
            .icon(icons.search),
        PaletteAction::SearchNotes,
    );
    push(
        PaletteCommand::new("Toggle theme")
            .hint(format!("{mod_prefix}+L"))
            .icon(if app.dark { icons.sun } else { icons.moon }),
        PaletteAction::ToggleTheme,
    );
    let has_open_note = app.current_doc_id().is_some();
    if let Some(id) = app.code_at_caret() {
        push(
            PaletteCommand::new("Copy code").icon(icons.copy),
            PaletteAction::CopyCode(id),
        );
    }
    push(
        PaletteCommand::new("Save note")
            .hint(format!("{mod_prefix}+S"))
            .icon(icons.note)
            .disabled(!has_open_note),
        PaletteAction::SaveNote,
    );
    push(
        PaletteCommand::new("Export current note as Markdown…")
            .icon(icons.export)
            .disabled(!has_open_note),
        PaletteAction::ExportCurrent,
    );
    push(
        PaletteCommand::new("Insert image…")
            .hint(format!("{mod_prefix}+Shift+M"))
            .icon(icons.image)
            .disabled(!has_open_note),
        PaletteAction::InsertImage,
    );
    push(
        PaletteCommand::new("Empty Trash…")
            .icon(icons.trash)
            .disabled(app.trashed.is_empty()),
        PaletteAction::EmptyTrash,
    );
    push(
        PaletteCommand::new("Settings")
            .hint(format!("{mod_prefix}+,"))
            .icon(icons.settings),
        PaletteAction::OpenSettings,
    );

    let current_id = app.current_doc_id();
    for doc in &app.docs {
        let hint = if current_id == Some(doc.id) {
            "Current note"
        } else {
            "Note"
        };
        push(
            PaletteCommand::new(display_title(&doc.title))
                .hint(hint)
                .icon(icons.note),
            PaletteAction::OpenNote(doc.id),
        );
    }

    let result = Palette::new("command-palette")
        .label("Command palette")
        .placeholder("Jump to note or run a command…")
        .empty_text("No matching notes or commands")
        .width(520.0)
        .max_height(380.0)
        .show(f, &commands, &mut app.palette_open, &mut app.palette_query);

    if let Ok(idx) = usize::try_from(result.activated)
        && let Some(action) = actions.get(idx)
    {
        match *action {
            PaletteAction::NewNote => app.new_document(),
            PaletteAction::ToggleSidebar => app.toggle_sidebar(),
            PaletteAction::SearchNotes => {
                app.settings_open = false;
                app.sidebar = Sidebar::Search;
                app.sidebar_open = true;
                app.focus_search = true;
            }
            PaletteAction::ToggleTheme => app.toggle_theme(),
            PaletteAction::SaveNote => app.save_now(),
            PaletteAction::CopyCode(id) => app.copy_code(f, id),
            PaletteAction::ExportCurrent => {
                if let Some(id) = app.current_doc_id() {
                    app.export_note_pick(id);
                }
            }
            PaletteAction::InsertImage => {
                app.insert_image_pick();
            }
            PaletteAction::EmptyTrash => {
                if !app.trashed.is_empty() {
                    app.confirm_delete = Some(ConfirmDelete::EmptyTrash);
                }
            }
            PaletteAction::OpenSettings => app.settings_open = true,
            PaletteAction::OpenNote(id) => {
                app.settings_open = false;
                app.open_document(id);
            }
        }
    }
}

fn fmt_usize(buf: &mut [u8; 20], mut n: usize) -> &str {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    // SAFETY: `buf[i..]` contains only ASCII digits `'0'..='9'`.
    std::str::from_utf8(&buf[i..]).expect("ASCII digits")
}

/// Share the editor palette with native controls.
fn ui_theme(t: AppTheme) -> Theme {
    let base = if t.is_dark() {
        Theme::dark()
    } else {
        Theme::light()
    };
    let overlay_alpha = if t.is_dark() { 0x58 } else { 0x26 };
    base.with_bg(rgba(t.sidebar))
        .with_fg(rgba(t.doc.text))
        .with_accent(rgba(t.doc.accent))
        .with_border(rgba(t.doc.border))
        .with_hover(rgba(t.hover))
        .with_active(rgba(t.active))
        .with_scrollbar_thumb_color(rgba(t.doc.scrollbar_thumb))
        .with_surface(rgba(t.card))
        .with_surface_sunken(rgba(t.surface_sunken))
        .with_surface_elevated(rgba(t.card))
        .with_success(rgba(t.success))
        .with_warning(rgba(t.warning))
        .with_error(rgba(t.danger))
        .with_overlay_shadow(Shadow::new(
            0.0,
            8.0,
            20.0,
            0.0,
            Color::rgba(0, 0, 0, overlay_alpha),
        ))
        .with_corner_radius(5.0)
        .with_border_width(0.0)
        .with_padding(10.0)
}

pub(crate) fn rgba(c: Rgba) -> Color {
    Color::rgba(c.r, c.g, c.b, c.a)
}

fn display_title(title: &str) -> &str {
    if title.is_empty() { "Untitled" } else { title }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::ChromeIcons;
    use portico_ui::{A11yRole, Input, MouseButton, Ui};
    use terse_store::Store;

    #[test]
    fn rail_and_selected_note_paint_the_same_quiet_selection() {
        use optics_gfx::{Canvas, CanvasPassOptions};

        for dark in [false, true] {
            let mut ui = Ui::headless().unwrap();
            let mut app = App::new_for_test(Store::open_memory().unwrap());
            app.icons = ChromeIcons::register(&mut ui);
            app.dark = dark;
            app.new_document();
            let size = (640., 320.);
            let row = note_rows(&mut ui, &mut app, size)[0];
            ui.frame(&Input::new(size, 0.016), |f| build(f, &mut app));
            let snap = ui.snapshot().unwrap();
            let mut canvas = Canvas::new_cpu(size.0 as u32, size.1 as u32, 1.).unwrap();
            let pass = canvas
                .begin_session((), CanvasPassOptions::default())
                .unwrap();
            // SAFETY: pass holds the CPU canvas exclusively until end().
            // This headless frame has no GPU resources.
            unsafe { snap.submit(pass.as_raw() as *mut _) }.unwrap();
            pass.end().unwrap();
            let (_, _, stride, pixels) = canvas.read_pixels().unwrap();
            let pixel = |x: f32, y: f32| {
                let i = y as usize * stride as usize + x as usize * 4;
                Rgba::rgb(pixels[i], pixels[i + 1], pixels[i + 2])
            };
            let t = app.render_theme();
            // Sample inside flat fills, clear of the icons and rounded edges.
            assert_eq!(pixel(10., PANEL_HEADER_H / 2.), t.active);
            assert_eq!(pixel(row.x + 3., row.y + row.h / 2.), t.active);
            assert_eq!(pixel(10., 60.), t.rail);
        }
    }

    #[test]
    fn preferences_expose_clickable_switch_rows_and_selected_options() {
        use portico_ui::a11y_flags;
        for size in [(320., 560.), (1200., 900.)] {
            let mut ui = Ui::headless().unwrap();
            let mut app = App::new_for_test(Store::open_memory().unwrap());
            app.icons = ChromeIcons::register(&mut ui);
            app.settings_open = true;
            let input = Input::new(size, 0.016);
            pump_frame(&mut ui, &mut app, &input);
            ui.frame(&input, |f| build(f, &mut app));
            assert_eq!(ui.stats().overflow, portico_ui::Overflow::default());
            let snap = ui.snapshot().unwrap();
            let nodes = snap.accessibility_nodes();
            let switches = nodes.iter().filter(|n| n.role == A11yRole::Checkbox);
            let mut full_width = None;
            for node in switches {
                let name = node.name.as_deref().expect("switch must have a name");
                assert!(!name.is_empty());
                assert!(node.bounds.w >= 200. && node.bounds.h >= 32., "{node:?}");
                if name == "Full-width editor" {
                    full_width = Some(node.bounds);
                }
            }
            let dark = nodes
                .iter()
                .find(|n| n.role == A11yRole::Radio && n.name.as_deref() == Some("Dark"))
                .expect("dark theme option");
            assert_eq!(dark.flags & a11y_flags::CHECKED, 0);
            ui.activate(&snap).unwrap();
            let mut label = full_width.expect("full width preference");
            label.w = 40.;
            let previous = app.settings.wide_page;
            left_click(&mut ui, &mut app, size, label);
            assert_ne!(app.settings.wide_page, previous);
            left_click(&mut ui, &mut app, size, dark.bounds);
            assert!(app.dark);
            assert_eq!(app.settings, app.store.load_settings().unwrap());

            ui.frame(&input, |f| build(f, &mut app));
            let snap = ui.snapshot().unwrap();
            let active = snap
                .accessibility_nodes()
                .into_iter()
                .filter(|n| n.role == A11yRole::Radio && n.flags & a11y_flags::CHECKED != 0)
                .filter_map(|n| n.name)
                .collect::<Vec<_>>();
            assert_eq!(active, ["Dark", "Sans", "1.5"]);
        }
    }

    fn pump_frame(ui: &mut Ui, app: &mut App, input: &Input) -> (Option<Rect>, bool) {
        app.display_size = input.display_size();
        app.cursor = input.cursor();
        let mut menu_open = false;
        ui.frame(input, |f| {
            build(f, app);
            menu_open = f.place_is_open(NOTE_MENU_ID);
        });
        let snap = ui.snapshot().expect("snapshot must build");
        let menu_rect = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Menu)
            .map(|n| n.bounds);
        ui.activate(&snap).expect("snapshot must activate");
        (menu_rect, menu_open)
    }

    fn note_rows(ui: &mut Ui, app: &mut App, size: (f32, f32)) -> Vec<Rect> {
        let input = Input::new(size, 0.016);
        app.display_size = size;
        app.cursor = input.cursor();
        let mut rows = Vec::new();
        for _ in 0..2 {
            ui.frame(&input, |f| build(f, app));
            let snap = ui.snapshot().expect("snapshot must build");
            rows = snap
                .accessibility_nodes()
                .into_iter()
                .filter(|n| n.name.as_deref() == Some("Untitled") && n.bounds.w > 80.0)
                .map(|n| n.bounds)
                .collect();
            ui.activate(&snap).expect("snapshot must activate");
        }
        rows
    }

    fn right_click(
        ui: &mut Ui,
        app: &mut App,
        size: (f32, f32),
        x: f32,
        y: f32,
    ) -> (Option<Rect>, bool) {
        let mut press = Input::new(size, 0.016);
        press
            .set_cursor(x, y)
            .set_mouse_down(MouseButton::Right, true)
            .set_mouse_pressed(MouseButton::Right, true);
        pump_frame(ui, app, &press);

        let mut release = Input::new(size, 0.016);
        release
            .set_cursor(x, y)
            .set_mouse_released(MouseButton::Right, true);
        pump_frame(ui, app, &release)
    }

    #[test]
    fn context_menu_anchor_uses_cursor_inside_row_and_falls_back_outside() {
        let row = Rect {
            x: 54.0,
            y: 80.0,
            w: 200.0,
            h: 30.0,
        };
        assert_eq!(
            context_menu_anchor((180.0, 92.0), row),
            Rect {
                x: 180.0,
                y: 92.0,
                w: 0.0,
                h: 0.0,
            }
        );
        assert_eq!(context_menu_anchor((10.0, 92.0), row), row);
        assert_eq!(context_menu_anchor((180.0, 120.0), row), row);
        assert_eq!(context_menu_anchor((f32::NAN, 92.0), row), row);
        assert_eq!(context_menu_anchor((180.0, f32::INFINITY), row), row);
    }

    #[test]
    fn note_context_menu_follows_cursor_and_stays_anchored() {
        let mut ui = Ui::headless().expect("headless ui");
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        let size = (1200.0, 800.0);

        let row = note_rows(&mut ui, &mut app, size)[0];
        let cx = row.x + row.w * 0.75;
        let cy = row.y + row.h * 0.5;
        let (menu_rect, open) = right_click(&mut ui, &mut app, size, cx, cy);
        assert!(open, "context menu must be open after right-click");
        let rect = menu_rect.expect("context menu must have solved bounds");
        assert!(
            (rect.x - cx).abs() < 1.0 && (rect.y - cy).abs() < 1.0,
            "expected menu origin near cursor ({cx}, {cy}), got ({}, {}) (row was {:?})",
            rect.x,
            rect.y,
            row
        );

        // Moving the pointer afterwards must NOT drag the open menu along.
        let mut moved = Input::new(size, 0.016);
        moved.set_cursor(cx + 40.0, cy + 35.0);
        let (after_move, still_open) = pump_frame(&mut ui, &mut app, &moved);
        assert!(still_open);
        let after_move = after_move.expect("menu bounds after move");
        assert!(
            (after_move.x - rect.x).abs() < 0.5 && (after_move.y - rect.y).abs() < 0.5,
            "open menu must stay anchored when pointer moves"
        );
    }

    #[test]
    fn note_context_menu_moves_on_second_right_click_including_same_frame() {
        let mut ui = Ui::headless().expect("headless ui");
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        app.new_document();
        let size = (1200.0, 800.0);
        let first_id = app.docs[0].id;
        let second_id = app.docs[1].id;

        let rows = note_rows(&mut ui, &mut app, size);
        assert_eq!(rows.len(), 2);
        let (row0, row1) = (rows[0], rows[1]);

        // Open on first note (right side).
        let (x0, y0) = (row0.x + row0.w * 0.75, row0.y + row0.h * 0.4);
        let (rect0, open0) = right_click(&mut ui, &mut app, size, x0, y0);
        assert!(open0);
        assert_eq!(app.note_menu.map(|m| m.doc_id), Some(first_id));
        let rect0 = rect0.expect("first menu rect");
        assert!((rect0.x - x0).abs() < 1.0 && (rect0.y - y0).abs() < 1.0);

        // Two-frame right-click on second note to the left of the open menu.
        let (x1, y1) = (row1.x + 20.0, row1.y + row1.h * 0.5);
        let (rect1, open1) = right_click(&mut ui, &mut app, size, x1, y1);
        assert!(open1, "menu must reopen on second note");
        assert_eq!(app.note_menu.map(|m| m.doc_id), Some(second_id));
        let rect1 = rect1.expect("second menu rect");
        assert!((rect1.x - x1).abs() < 1.0 && (rect1.y - y1).abs() < 1.0);

        // Same-frame right press+release back on first note (outside current menu).
        let (x2, y2) = (row0.x + 30.0, row0.y + row0.h * 0.5);
        let mut same_frame = Input::new(size, 0.016);
        same_frame
            .set_cursor(x2, y2)
            .set_mouse_pressed(MouseButton::Right, true)
            .set_mouse_released(MouseButton::Right, true);
        pump_frame(&mut ui, &mut app, &same_frame);

        let mut idle = Input::new(size, 0.016);
        idle.set_cursor(x2, y2);
        let (rect2, open2) = pump_frame(&mut ui, &mut app, &idle);
        assert!(
            open2,
            "same-frame right-click must keep newly positioned menu open"
        );
        assert_eq!(app.note_menu.map(|m| m.doc_id), Some(first_id));
        let rect2 = rect2.expect("third menu rect");
        assert!((rect2.x - x2).abs() < 1.0 && (rect2.y - y2).abs() < 1.0);
    }

    #[test]
    fn note_context_menu_dismisses_on_left_click_on_same_row_outside_menu() {
        let mut ui = Ui::headless().expect("headless ui");
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        let size = (1200.0, 800.0);

        let row = note_rows(&mut ui, &mut app, size)[0];
        let (cx, cy) = (row.x + row.w * 0.75, row.y + row.h * 0.5);
        let (_, open) = right_click(&mut ui, &mut app, size, cx, cy);
        assert!(open);

        // Left-click the same row to the left of the open popup.
        let mut click = Input::new(size, 0.016);
        click
            .set_cursor(row.x + 12.0, row.y + row.h * 0.5)
            .set_mouse_down(MouseButton::Left, true)
            .set_mouse_pressed(MouseButton::Left, true);
        pump_frame(&mut ui, &mut app, &click);

        let idle = Input::new(size, 0.016);
        let (_, still_open) = pump_frame(&mut ui, &mut app, &idle);
        assert!(
            !still_open,
            "clicking same row outside menu must dismiss it"
        );
        assert!(
            app.note_menu.is_none(),
            "app.note_menu must sync after dismiss"
        );
    }

    #[test]
    fn note_context_menu_stays_within_viewport_near_bottom_edge() {
        let mut ui = Ui::headless().expect("headless ui");
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        for _ in 0..5 {
            app.new_document();
        }
        let size = (640.0, 220.0);
        let rows = note_rows(&mut ui, &mut app, size);
        let row = *rows
            .iter()
            .filter(|r| r.y + r.h <= size.1)
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .expect("visible bottom note row");
        let (cx, cy) = (row.x + row.w * 0.6, row.y + row.h * 0.5);
        let (rect, open) = right_click(&mut ui, &mut app, size, cx, cy);
        assert!(open);
        let rect = rect.expect("clamped menu rect");
        assert!(
            rect.x >= 0.0 && rect.y >= 0.0,
            "menu went negative: {rect:?}"
        );
        assert!(
            rect.x + rect.w <= size.0 + 0.5 && rect.y + rect.h <= size.1 + 0.5,
            "menu overflowed viewport {size:?}: {rect:?}"
        );
    }

    #[test]
    fn note_context_menu_closes_when_view_or_target_invalidates() {
        let mut ui = Ui::headless().expect("headless ui");
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        app.new_document();
        let size = (1200.0, 800.0);
        let target = app.docs[0].id;
        let row = note_rows(&mut ui, &mut app, size)[0];

        let (_, open) = right_click(&mut ui, &mut app, size, row.x + 80.0, row.y + 15.0);
        assert!(open);

        // Trashing the target note must close the menu immediately.
        app.trash_note(target);
        let (_, open_after_trash) = pump_frame(&mut ui, &mut app, &Input::new(size, 0.016));
        assert!(!open_after_trash);
        assert!(app.note_menu.is_none());

        // Switching to Settings while open must also close it.
        let row = note_rows(&mut ui, &mut app, size)[0];
        let (_, open) = right_click(&mut ui, &mut app, size, row.x + 80.0, row.y + 15.0);
        assert!(open);
        app.settings_open = true;
        let (_, open_in_settings) = pump_frame(&mut ui, &mut app, &Input::new(size, 0.016));
        assert!(!open_in_settings);
        assert!(app.note_menu.is_none());
    }

    #[test]
    fn note_context_menu_dispatches_action_for_right_clicked_note_and_closes() {
        let mut ui = Ui::headless().expect("headless ui");
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        app.new_document();
        let size = (1200.0, 800.0);
        assert_eq!(app.docs.len(), 2);
        let target_id = app.docs[1].id;
        assert_ne!(
            app.current_doc_id(),
            Some(target_id),
            "target note should be unselected to verify menu acts on right-clicked row"
        );

        let rows = note_rows(&mut ui, &mut app, size);
        let row = rows[1];
        let (_, open) = right_click(&mut ui, &mut app, size, row.x + 110.0, row.y + 15.0);
        assert!(open);
        assert_eq!(app.note_menu.map(|m| m.doc_id), Some(target_id));

        // Find the "Move to Trash" menu item in the published accessibility tree.
        let idle = Input::new(size, 0.016);
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let trash_item = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::MenuItem && n.name.as_deref() == Some("Move to Trash"))
            .expect("Move to Trash menu item must exist");
        ui.activate(&snap).expect("snapshot must activate");

        let ix = trash_item.bounds.x + trash_item.bounds.w * 0.5;
        let iy = trash_item.bounds.y + trash_item.bounds.h * 0.5;
        let mut press = Input::new(size, 0.016);
        press
            .set_cursor(ix, iy)
            .set_mouse_down(MouseButton::Left, true)
            .set_mouse_pressed(MouseButton::Left, true);
        pump_frame(&mut ui, &mut app, &press);

        let mut release = Input::new(size, 0.016);
        release
            .set_cursor(ix, iy)
            .set_mouse_released(MouseButton::Left, true);
        let (_, open_after) = pump_frame(&mut ui, &mut app, &release);
        assert!(!open_after, "menu must close after selecting an item");
        assert!(app.note_menu.is_none());
        assert!(
            app.trashed.iter().any(|d| d.id == target_id),
            "Move to Trash must trash the right-clicked note"
        );
    }

    #[test]
    fn chrome_builds_all_views_without_duplicate_ids_or_overflow() {
        let mut ui = Ui::headless().expect("headless ui");
        ui.set_panic_on_duplicate_id(true);
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);

        let input = Input::new((1200.0, 800.0), 0.016);
        // Exercise the completely empty workspace (0 active, 0 trashed) at normal & narrow sizes.
        for dark in [false, true] {
            app.dark = dark;
            for size in [(1200.0, 800.0), (370.0, 560.0)] {
                app.display_size = size;
                for open in [false, true] {
                    app.sidebar_open = open;
                    ui.frame(&Input::new(size, 0.016), |f| build(f, &mut app));
                    assert_eq!(ui.stats().duplicate_count, 0);
                    assert_eq!(
                        ui.stats().overflow,
                        portico_ui::Overflow::default(),
                        "empty workspace overflow size={size:?} sidebar_open={open} dark={dark}"
                    );
                }
            }
        }
        app.display_size = input.display_size();
        app.sidebar_open = true;

        // Exercise empty active list with trashed notes (shows Open Trash button in empty state).
        app.new_document();
        let trashed_id = app.docs[0].id;
        app.trash_note(trashed_id);
        for dark in [false, true] {
            app.dark = dark;
            for size in [(1200.0, 800.0), (370.0, 560.0)] {
                app.display_size = size;
                for open in [false, true] {
                    app.sidebar_open = open;
                    app.sidebar = Sidebar::Notes;
                    ui.frame(&Input::new(size, 0.016), |f| build(f, &mut app));
                    assert_eq!(ui.stats().duplicate_count, 0);
                    assert_eq!(
                        ui.stats().overflow,
                        portico_ui::Overflow::default(),
                        "empty-with-trash overflow size={size:?} sidebar_open={open} dark={dark}"
                    );
                }
            }
        }
        app.display_size = input.display_size();
        app.sidebar_open = true;

        // Create an active note so the open-document views are exercised too.
        app.new_document();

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
                    portico_ui::Overflow::default(),
                    "ui overflow in {panel:?} settings={settings} dark={dark}"
                );
                let snap = ui.snapshot().expect("snapshot must build");
                ui.activate(&snap).expect("snapshot must activate");
            }
            // Exercise delete confirmation dialogs (single note + empty trash) and command palette.
            app.settings_open = false;
            app.sidebar = Sidebar::Trash;
            app.confirm_delete = Some(ConfirmDelete::Note(trashed_id));
            ui.frame(&input, |f| build(f, &mut app));
            assert_eq!(ui.stats().overflow, portico_ui::Overflow::default());
            app.confirm_delete = Some(ConfirmDelete::EmptyTrash);
            ui.frame(&input, |f| build(f, &mut app));
            assert_eq!(ui.stats().overflow, portico_ui::Overflow::default());
            app.confirm_delete = None;

            app.sidebar = Sidebar::Notes;
            app.palette_open = true;
            ui.frame(&input, |f| build(f, &mut app));
            assert_eq!(ui.stats().overflow, portico_ui::Overflow::default());
            app.palette_open = false;

            app.open.as_mut().unwrap().save_state = SaveState::Error;
            app.display_size = (370., 560.);
            for panel in [Sidebar::Notes, Sidebar::Trash] {
                app.sidebar = panel;
                for open in [false, true] {
                    app.sidebar_open = open;
                    ui.frame(&Input::new(app.display_size, 0.016), |f| build(f, &mut app));
                    assert_eq!(ui.stats().duplicate_count, 0);
                    assert_eq!(
                        ui.stats().overflow,
                        portico_ui::Overflow::default(),
                        "narrow overflow panel={panel:?} sidebar_open={open} dark={dark}"
                    );
                }
            }
            app.sidebar_open = false;
            app.display_size = input.display_size();
            app.open.as_mut().unwrap().save_state = SaveState::Saved;
            app.sidebar = Sidebar::Notes;
            ui.frame(&input, |f| build(f, &mut app));
            let st = ui.stats();
            assert_eq!(st.duplicate_count, 0, "duplicate id with collapsed sidebar");
            assert_eq!(st.overflow, portico_ui::Overflow::default());
            app.sidebar_open = true;
        }
    }

    #[test]
    fn empty_workspace_new_note_button_creates_and_opens_note() {
        let mut ui = Ui::headless().expect("headless ui");
        ui.set_panic_on_duplicate_id(true);
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        assert!(app.open.is_none());
        assert!(app.docs.is_empty());

        let size = (1200.0, 800.0);
        let idle = Input::new(size, 0.016);
        for _ in 0..2 {
            pump_frame(&mut ui, &mut app, &idle);
        }
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let new_btn = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("New note"))
            .expect("empty state must expose New note button")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");

        left_click(&mut ui, &mut app, size, new_btn);
        assert!(app.open.is_some());
        assert_eq!(app.docs.len(), 1);

        // Trashing the sole note returns cleanly to the empty state and offers Open Trash.
        let only = app.current_doc_id().unwrap();
        app.trash_note(only);
        assert!(app.open.is_none());
        assert!(app.docs.is_empty());
        assert_eq!(app.trashed.len(), 1);

        for _ in 0..2 {
            pump_frame(&mut ui, &mut app, &idle);
        }
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let trash_btn = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Open Trash"))
            .expect("empty state with trashed notes must expose Open Trash button")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");

        left_click(&mut ui, &mut app, size, trash_btn);
        assert_eq!(app.sidebar, Sidebar::Trash);
        assert!(app.sidebar_open);
    }

    fn left_click(ui: &mut Ui, app: &mut App, size: (f32, f32), rect: Rect) {
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let mut press = Input::new(size, 0.016);
        press
            .set_cursor(cx, cy)
            .set_mouse_down(MouseButton::Left, true)
            .set_mouse_pressed(MouseButton::Left, true);
        pump_frame(ui, app, &press);

        let mut release = Input::new(size, 0.016);
        release
            .set_cursor(cx, cy)
            .set_mouse_released(MouseButton::Left, true);
        pump_frame(ui, app, &release);
    }

    #[test]
    fn trash_panel_hides_new_note_and_inline_row_actions_and_exposes_empty_button() {
        let mut ui = Ui::headless().expect("headless ui");
        ui.set_panic_on_duplicate_id(true);
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        let victim = app.docs[0].id;
        app.trash_note(victim);
        app.sidebar = Sidebar::Trash;

        let size = (1200.0, 800.0);
        let idle = Input::new(size, 0.016);
        for _ in 0..2 {
            pump_frame(&mut ui, &mut app, &idle);
        }
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let nodes = snap.accessibility_nodes();

        assert!(
            !nodes
                .iter()
                .any(|n| n.name.as_deref() == Some("New note (Ctrl+N)")),
            "Trash panel header must not show New note button"
        );
        assert!(
            !nodes
                .iter()
                .any(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Restore")),
            "Trash rows must not show inline Restore buttons"
        );
        assert!(
            !nodes
                .iter()
                .any(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Delete forever…")),
            "Trash rows must not show inline Delete buttons"
        );
        assert!(
            nodes
                .iter()
                .any(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Empty")),
            "Trash panel header must expose the Empty button"
        );
        ui.activate(&snap).expect("snapshot must activate");
    }

    #[test]
    fn trash_context_menu_restores_and_deletes_forever_and_closes_on_panel_switch() {
        let mut ui = Ui::headless().expect("headless ui");
        ui.set_panic_on_duplicate_id(true);
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        app.new_document();
        let first_trashed = app.docs[0].id;
        let second_trashed = app.docs[1].id;
        app.trash_note(first_trashed);
        app.trash_note(second_trashed);
        app.sidebar = Sidebar::Trash;

        let size = (1200.0, 800.0);
        let rows = note_rows(&mut ui, &mut app, size);
        assert_eq!(rows.len(), 2);
        let top_id = app.trashed[0].id;
        let second_id = app.trashed[1].id;

        // Right-click the top trashed row: opens Trash context menu with Restore & Delete forever.
        let (_, open) = right_click(
            &mut ui,
            &mut app,
            size,
            rows[0].x + 60.0,
            rows[0].y + rows[0].h * 0.5,
        );
        assert!(open, "trash row right-click must open context menu");
        assert_eq!(
            app.note_menu.map(|m| (m.kind, m.doc_id)),
            Some((NoteMenuKind::Trashed, top_id))
        );

        // Right-click the second trashed row while open: retargets menu to the second note.
        let (_, open_second) = right_click(
            &mut ui,
            &mut app,
            size,
            rows[1].x + 20.0,
            rows[1].y + rows[1].h * 0.5,
        );
        assert!(
            open_second,
            "right-clicking another trash row must retarget menu"
        );
        assert_eq!(
            app.note_menu.map(|m| (m.kind, m.doc_id)),
            Some((NoteMenuKind::Trashed, second_id))
        );

        // Switching back to Notes while the trash menu is open must close it immediately.
        app.sidebar = Sidebar::Notes;
        let (_, open_after_switch) = pump_frame(&mut ui, &mut app, &Input::new(size, 0.016));
        assert!(!open_after_switch);
        assert!(app.note_menu.is_none());

        // Return to Trash, right-click top row, and click "Restore".
        app.sidebar = Sidebar::Trash;
        let rows = note_rows(&mut ui, &mut app, size);
        let (_, open) = right_click(
            &mut ui,
            &mut app,
            size,
            rows[0].x + 60.0,
            rows[0].y + rows[0].h * 0.5,
        );
        assert!(open);

        let idle = Input::new(size, 0.016);
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let menu_items: Vec<_> = snap
            .accessibility_nodes()
            .into_iter()
            .filter(|n| n.role == A11yRole::MenuItem)
            .collect();
        let restore_item = menu_items
            .iter()
            .find(|n| n.name.as_deref() == Some("Restore"))
            .expect("Restore menu item must exist")
            .bounds;
        assert!(
            menu_items
                .iter()
                .any(|n| n.name.as_deref() == Some("Delete forever…")),
            "Delete forever… menu item must exist"
        );
        assert!(
            !menu_items
                .iter()
                .any(|n| n.name.as_deref() == Some("Move to Trash")),
            "Trash menu must not offer Move to Trash"
        );
        ui.activate(&snap).expect("snapshot must activate");

        left_click(&mut ui, &mut app, size, restore_item);
        assert!(app.note_menu.is_none());
        assert!(app.docs.iter().any(|d| d.id == top_id));
        assert!(!app.trashed.iter().any(|d| d.id == top_id));

        // Right-click the remaining trashed note and click "Delete forever…".
        let rows = note_rows(&mut ui, &mut app, size);
        assert_eq!(rows.len(), 1);
        let (_, open) = right_click(
            &mut ui,
            &mut app,
            size,
            rows[0].x + 60.0,
            rows[0].y + rows[0].h * 0.5,
        );
        assert!(open);

        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let delete_item = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::MenuItem && n.name.as_deref() == Some("Delete forever…"))
            .expect("Delete forever… menu item must exist")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");

        left_click(&mut ui, &mut app, size, delete_item);
        assert!(app.note_menu.is_none());
        assert_eq!(app.confirm_delete, Some(ConfirmDelete::Note(second_id)));

        // Cancel leaves the trashed note intact.
        pump_frame(&mut ui, &mut app, &idle);
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let cancel_btn = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Cancel"))
            .expect("Cancel modal button must exist")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");
        left_click(&mut ui, &mut app, size, cancel_btn);
        assert!(app.confirm_delete.is_none());
        assert_eq!(app.trashed.len(), 1);

        // Re-open Delete forever… and confirm permanent deletion in the modal.
        let rows = note_rows(&mut ui, &mut app, size);
        let (_, open) = right_click(
            &mut ui,
            &mut app,
            size,
            rows[0].x + 60.0,
            rows[0].y + rows[0].h * 0.5,
        );
        assert!(open);
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let delete_item = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::MenuItem && n.name.as_deref() == Some("Delete forever…"))
            .expect("Delete forever… menu item must exist")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");
        left_click(&mut ui, &mut app, size, delete_item);
        assert_eq!(app.confirm_delete, Some(ConfirmDelete::Note(second_id)));

        pump_frame(&mut ui, &mut app, &idle);
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let confirm_btn = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Delete forever"))
            .expect("Delete forever modal button must exist")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");

        left_click(&mut ui, &mut app, size, confirm_btn);
        assert!(app.confirm_delete.is_none());
        assert!(app.trashed.is_empty());
        assert!(app.store.load_document(second_id).unwrap().is_none());
    }

    #[test]
    fn trash_empty_button_confirms_and_empties_all_trashed_notes() {
        let mut ui = Ui::headless().expect("headless ui");
        ui.set_panic_on_duplicate_id(true);
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        app.new_document();
        app.new_document();
        app.new_document();
        let t1 = app.docs[0].id;
        let t2 = app.docs[1].id;
        app.trash_note(t1);
        app.trash_note(t2);
        let active_count = app.docs.len();
        assert!(active_count >= 1);
        app.sidebar = Sidebar::Trash;

        let size = (1200.0, 800.0);
        let idle = Input::new(size, 0.016);
        for _ in 0..2 {
            pump_frame(&mut ui, &mut app, &idle);
        }

        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let empty_btn = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Empty"))
            .expect("Empty button must exist in Trash header")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");

        left_click(&mut ui, &mut app, size, empty_btn);
        assert_eq!(app.confirm_delete, Some(ConfirmDelete::EmptyTrash));

        // Cancel leaves all trashed notes intact.
        pump_frame(&mut ui, &mut app, &idle);
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let cancel_btn = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Cancel"))
            .expect("Cancel modal button must exist")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");
        left_click(&mut ui, &mut app, size, cancel_btn);
        assert!(app.confirm_delete.is_none());
        assert_eq!(app.trashed.len(), 2);

        // Click Empty again and confirm permanent deletion of all trashed notes.
        left_click(&mut ui, &mut app, size, empty_btn);
        assert_eq!(app.confirm_delete, Some(ConfirmDelete::EmptyTrash));

        pump_frame(&mut ui, &mut app, &idle);
        ui.frame(&idle, |f| build(f, &mut app));
        let snap = ui.snapshot().expect("snapshot must build");
        let confirm_btn = snap
            .accessibility_nodes()
            .into_iter()
            .find(|n| n.role == A11yRole::Button && n.name.as_deref() == Some("Empty Trash"))
            .expect("Empty Trash modal button must exist")
            .bounds;
        ui.activate(&snap).expect("snapshot must activate");

        left_click(&mut ui, &mut app, size, confirm_btn);
        assert!(app.confirm_delete.is_none());
        assert!(app.trashed.is_empty());
        assert_eq!(app.docs.len(), active_count);
        assert!(app.store.list_trashed().unwrap().is_empty());

        // Clicking the now-disabled Empty button must not reopen the modal.
        for _ in 0..2 {
            pump_frame(&mut ui, &mut app, &idle);
        }
        left_click(&mut ui, &mut app, size, empty_btn);
        assert!(app.confirm_delete.is_none());
    }

    #[test]
    fn sidebar_splitter_resizes_panel_width_within_bounds() {
        let mut ui = Ui::headless().expect("headless ui");
        ui.set_panic_on_duplicate_id(true);
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.icons = ChromeIcons::register(&mut ui);
        app.sidebar_open = true;
        let size = (1200.0, 800.0);
        let initial_w = app.sidebar_width;
        assert_eq!(initial_w, PANEL_W);

        pump_frame(&mut ui, &mut app, &Input::new(size, 0.016));
        let handle_x = RAIL + initial_w;
        let handle_y = size.1 * 0.5;

        let mut press = Input::new(size, 0.016);
        press
            .set_cursor(handle_x, handle_y)
            .set_mouse_down(MouseButton::Left, true)
            .set_mouse_pressed(MouseButton::Left, true);
        pump_frame(&mut ui, &mut app, &press);

        let mut drag = Input::new(size, 0.016);
        drag.set_cursor(handle_x + 60.0, handle_y)
            .set_mouse_down(MouseButton::Left, true);
        pump_frame(&mut ui, &mut app, &drag);

        let mut release = Input::new(size, 0.016);
        release
            .set_cursor(handle_x + 60.0, handle_y)
            .set_mouse_released(MouseButton::Left, true);
        pump_frame(&mut ui, &mut app, &release);

        assert!(
            app.sidebar_width > initial_w + 40.0,
            "dragging split_handle must widen sidebar (was {initial_w}, now {})",
            app.sidebar_width
        );
        assert!(app.sidebar_width <= MAX_PANEL_W);
    }
}
