//! Unified Optics scene graph for Terse: activity rail, collapsible notes
//! sidebar, compositional DisplayList editor viewport, card-based Today /
//! Inbox / Library pages, confirmation modal, and status bar.
//!
//! Uses Optics's native fluent descriptor-backed builders (`f.text`,
//! `f.action`, `f.icon_action`, `f.item`, `f.field`, `f.viewport`) with zero
//! floating `push_id` / `size_next` / `flex()` / `response()` state.

use optics_app::Frame;
use optics_ui::patterns::{ComboBox, ComboBoxItem, MenuItem, PopupMenu};
use optics_ui::{
    Align, Band, BorderEdges, Color, CornerRadii, CursorHint, Insets, LayoutOpts, PlaceMode,
    PlaceOpts, Rect, Shadow, Style,
};
use terse_editor::DocId;
use terse_render::{Rgba, Theme as RenderTheme};
use terse_store::{CaptureIntent, CaptureStatus};

use crate::app::{App, Nav, SaveState};
use crate::icons::IconId;

/// Width of the always-visible activity rail (logical px).
pub const STRIP_W: f32 = 52.0;
/// Width of the collapsible notes-list panel beside the editor (logical px).
pub const PANEL_W: f32 = 248.0;
/// Height of the bottom status bar (logical px).
pub const STATUS_BAR_H: f32 = 28.0;

const PANEL_HEADER_H: f32 = 46.0;
const PANEL_PAD_H: f32 = 10.0;
const NOTE_ROW_H: f32 = 34.0;
const PAGE_MAX_W: f32 = 760.0;
const CARD_RADIUS: f32 = 12.0;
const CARD_CURVATURE: f32 = 0.6;
const LIST_ROW_H: f32 = 36.0;

fn render_theme(dark: bool) -> RenderTheme {
    if dark {
        RenderTheme::dark()
    } else {
        RenderTheme::light()
    }
}

fn card_shadow(dark: bool) -> Shadow {
    let alpha = if dark { 0x38 } else { 0x16 };
    Shadow::new(0.0, 2.0, 10.0, 0.0, Color::rgba(0, 0, 0, alpha))
}

fn modal_shadow(dark: bool) -> Shadow {
    let alpha = if dark { 0x68 } else { 0x30 };
    Shadow::new(0.0, 12.0, 28.0, 0.0, Color::rgba(0, 0, 0, alpha))
}

/// Build the unified scene graph for the current frame.
pub fn build(f: &mut Frame, app: &mut App) {
    let theme = app.ui_theme();
    f.set_theme(theme);

    f.row().flex(1.0).gap(0.0).show(|f| {
        activity_rail(f, app);
        if app.nav == Nav::Editor && app.sidebar_open {
            notes_panel(f, app);
        }
        if app.nav == Nav::Editor {
            editor_viewport(f, app);
        } else {
            content_panel(f, app);
        }
    });

    status_bar(f, app);

    // Built unconditionally: optics-ui retains the modal's open state by id.
    confirm_delete_modal(f, app);
}

/// The "delete forever" confirmation modal.
fn confirm_delete_modal(f: &mut Frame, app: &mut App) {
    let Some(target) = app.confirm_delete else {
        return;
    };
    if !app.confirm_modal_shown {
        f.place_open("confirm-delete");
        app.confirm_modal_shown = true;
    }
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
    let dark = app.dark;
    let t = render_theme(dark);
    let opts = PlaceOpts {
        band: Band::Modal,
        mode: PlaceMode::Centered,
        transient: true,
        interactive: true,
        layout: LayoutOpts {
            width: 396.0,
            bg: rgba(t.card),
            border: rgba(t.border),
            border_width: 1.0,
            corner_radii: CornerRadii::uniform(14.0),
            corner_curvature: 0.7,
            shadow: modal_shadow(dark),
            padding: Insets::xy(22.0, 20.0),
            gap: 14.0,
            cross: Align::Stretch,
            ..Default::default()
        },
        ..Default::default()
    };
    f.place("confirm-delete", &opts, |f| {
        f.text("Delete note permanently?")
            .size(16.0)
            .weight(600.0)
            .color(rgba(t.text))
            .show();
        f.text(&format!(
            "“{title}” will be removed with all its blocks. This cannot be undone."
        ))
        .size(13.5)
        .color(rgba(t.text_secondary))
        .wrap(true)
        .max_width(352.0)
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

    if !f.place_is_open("confirm-delete") {
        app.confirm_delete = None;
        app.confirm_modal_shown = false;
        return;
    }
    match decision {
        Some(Decision::Keep) => {
            app.confirm_delete = None;
            app.confirm_modal_shown = false;
            f.place_close("confirm-delete");
        }
        Some(Decision::Delete) => {
            app.confirm_delete = None;
            app.confirm_modal_shown = false;
            app.delete_note_forever(target);
            f.place_close("confirm-delete");
        }
        None => {}
    }
}

/// Leftmost navigation rail with tooltips, active accent pill, sidebar toggle,
/// theme switcher, and quick new-note action.
fn activity_rail(f: &mut Frame, app: &mut App) {
    let t = render_theme(app.dark);
    let icons = app.icons;
    f.column()
        .width(STRIP_W)
        .bg(rgba(t.rail))
        .border(rgba(t.border))
        .border_width(1.0)
        .border_edges(BorderEdges::RIGHT)
        .padding_xy(0.0, 12.0)
        .gap(6.0)
        .cross(Align::Center)
        .show(|f| {
            if rail_nav_item(
                f,
                "nav-editor",
                "Notes",
                app.nav == Nav::Editor,
                icons.edit,
                t,
            ) {
                app.nav = Nav::Editor;
                app.refresh_docs();
            }
            if rail_nav_item(
                f,
                "nav-today",
                "Today",
                app.nav == Nav::Today,
                icons.today,
                t,
            ) {
                app.nav = Nav::Today;
                app.refresh_captures();
                app.refresh_docs();
            }
            if rail_nav_item(
                f,
                "nav-inbox",
                "Inbox",
                app.nav == Nav::Inbox,
                icons.inbox,
                t,
            ) {
                app.nav = Nav::Inbox;
                app.refresh_captures();
            }
            if rail_nav_item(
                f,
                "nav-library",
                "Library",
                app.nav == Nav::Library,
                icons.library,
                t,
            ) {
                app.nav = Nav::Library;
                app.refresh_docs();
            }

            f.column().flex(1.0).empty();

            if app.nav == Nav::Editor {
                let tip = if app.sidebar_open {
                    "Hide notes sidebar (Ctrl+\\)"
                } else {
                    "Show notes sidebar (Ctrl+\\)"
                };
                if rail_action_item(f, "rail-sidebar", tip, app.sidebar_open, icons.sidebar, t) {
                    app.toggle_sidebar();
                }
            }

            let (theme_icon, theme_tip) = if app.dark {
                (icons.sun, "Switch to light theme (Ctrl+L)")
            } else {
                (icons.moon, "Switch to dark theme (Ctrl+L)")
            };
            if rail_action_item(f, "rail-theme", theme_tip, false, theme_icon, t) {
                app.toggle_theme();
            }

            if rail_action_item(
                f,
                "strip-new-note",
                "New note (Ctrl+N)",
                false,
                icons.plus,
                t,
            ) {
                app.new_document();
            }
        });
}

fn rail_nav_item(
    f: &mut Frame,
    id: &str,
    tooltip: &str,
    active: bool,
    icon: IconId,
    t: RenderTheme,
) -> bool {
    let mut clicked = false;
    f.row()
        .width(STRIP_W)
        .height(36.0)
        .gap(0.0)
        .items_center()
        .show(|f| {
            let bar_color = if active {
                rgba(t.accent)
            } else {
                Color::TRANSPARENT
            };
            f.column()
                .width(3.0)
                .height(20.0)
                .bg(bar_color)
                .corner_radii(CornerRadii::new(0.0, 2.0, 2.0, 0.0))
                .empty();

            f.spacer(5.0);

            let style = if active {
                Style::new()
                    .with_fg(rgba(t.accent))
                    .with_bg(rgba(t.accent_soft))
                    .with_bg_hover(rgba(t.accent_soft))
                    .with_corner_radius(9.0)
                    .with_icon_size(18.0)
                    .with_padding(8.0)
            } else {
                Style::new()
                    .with_fg(rgba(t.text_secondary))
                    .with_bg_hover(rgba(t.hover))
                    .with_corner_radius(9.0)
                    .with_icon_size(18.0)
                    .with_padding(8.0)
            };
            clicked = f
                .icon_action(id, icon)
                .active(active)
                .tooltip(tooltip)
                .size(36.0, 36.0)
                .style(style)
                .show()
                .clicked;
        });
    clicked
}

fn rail_action_item(
    f: &mut Frame,
    id: &str,
    tooltip: &str,
    active: bool,
    icon: IconId,
    t: RenderTheme,
) -> bool {
    let style = Style::new()
        .with_fg(rgba(if active { t.text } else { t.text_secondary }))
        .with_bg_hover(rgba(t.hover))
        .with_corner_radius(9.0)
        .with_icon_size(17.0)
        .with_padding(8.0);
    f.icon_action(id, icon)
        .tooltip(tooltip)
        .size(36.0, 36.0)
        .style(style)
        .show()
        .clicked
}

/// The collapsible notes list beside the editor viewport.
fn notes_panel(f: &mut Frame, app: &mut App) {
    let t = render_theme(app.dark);
    f.column()
        .width(PANEL_W)
        .gap(0.0)
        .bg(rgba(t.sidebar))
        .border(rgba(t.border))
        .border_width(1.0)
        .border_edges(BorderEdges::RIGHT)
        .cross(Align::Stretch)
        .show(|f| {
            // Header: title + count pill + subtle new-note button.
            f.row()
                .height(PANEL_HEADER_H)
                .padding_xy(14.0, 0.0)
                .gap(8.0)
                .items_center()
                .border(rgba(t.border))
                .border_width(1.0)
                .border_edges(BorderEdges::BOTTOM)
                .show(|f| {
                    f.text("Notes")
                        .size(13.5)
                        .weight(600.0)
                        .color(rgba(t.text))
                        .show();
                    count_pill(f, &app.docs.len().to_string(), t);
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

            // Scrollable notes list (stretched cleanly — zero hardcoded row width).
            f.column()
                .flex(1.0)
                .padding_xy(PANEL_PAD_H, 8.0)
                .cross(Align::Stretch)
                .show(|f| {
                    scroll_column(
                        f,
                        "note-list",
                        &LayoutOpts {
                            gap: 2.0,
                            cross: Align::Stretch,
                            ..Default::default()
                        },
                        |f| {
                            if app.docs.is_empty() {
                                f.column().padding_xy(8.0, 12.0).show(|f| {
                                    f.text("No notes yet")
                                        .size(13.0)
                                        .color(rgba(t.muted))
                                        .show();
                                });
                            }
                            let current = app.current_doc_id;
                            let docs: Vec<(DocId, String)> = app
                                .docs
                                .iter()
                                .map(|d| (DocId(d.id.0), display_title(&d.title)))
                                .collect();
                            for (id, title) in docs {
                                let selected = current == Some(id);
                                let row_style = Style::new()
                                    .with_fg(rgba(if selected { t.text } else { t.text_secondary }))
                                    .with_bg_hover(rgba(t.hover))
                                    .with_bg_pressed(rgba(t.active))
                                    .with_corner_radius(8.0)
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
                        },
                    );
                });
        });
}

fn content_panel(f: &mut Frame, app: &mut App) {
    match app.nav {
        Nav::Today => today_panel(f, app),
        Nav::Inbox => inbox_panel(f, app),
        Nav::Library => library_panel(f, app),
        Nav::Editor => {}
    }
}

/// First-class compositional DisplayList viewport for the document editor
/// (Optics ADR-0181): participates directly in layout, clipping, focus,
/// cursor hints, and localized regional damage tracking.
fn editor_viewport(f: &mut Frame, app: &mut App) {
    let t = render_theme(app.dark);
    let fallback_x = if app.sidebar_open {
        STRIP_W + PANEL_W
    } else {
        STRIP_W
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
            optics_window::request_animation_frame();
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

/// Centered max-width studio page wrapper used by Today, Inbox, and Library.
fn page_shell(f: &mut Frame, id: &str, app: &mut App, body: impl FnOnce(&mut Frame, &mut App)) {
    let t = render_theme(app.dark);
    f.column()
        .flex(1.0)
        .bg(rgba(t.sidebar))
        .cross(Align::Stretch)
        .show(|f| {
            scroll_column(
                f,
                id,
                &LayoutOpts {
                    padding: Insets::xy(28.0, 28.0),
                    cross: Align::Center,
                    ..Default::default()
                },
                |f| {
                    f.column()
                        .max_width(PAGE_MAX_W)
                        .min_width(360.0)
                        .flex(1.0)
                        .gap(20.0)
                        .cross(Align::Stretch)
                        .show(|f| body(f, app));
                },
            );
        });
}

fn today_panel(f: &mut Frame, app: &mut App) {
    page_shell(f, "today", app, |f, app| {
        let dark = app.dark;
        let t = render_theme(dark);

        f.column().gap(4.0).show(|f| {
            f.text("Today")
                .size(26.0)
                .weight(600.0)
                .color(rgba(t.text))
                .show();
            f.text("A calm overview of your notes and untriaged captures.")
                .size(14.0)
                .color(rgba(t.text_secondary))
                .show();
        });

        let inbox_count = app
            .captures
            .iter()
            .filter(|c| matches!(c.status, CaptureStatus::Inbox))
            .count();
        let notes_count = app.docs.len();

        f.grid(3).gap(12.0).cross(Align::Stretch).show(|f| {
            metric_card(
                f,
                dark,
                "NOTES",
                &notes_count.to_string(),
                "Active documents",
                t.accent,
            );
            metric_card(
                f,
                dark,
                "INBOX",
                &inbox_count.to_string(),
                if inbox_count == 0 {
                    "All triaged"
                } else {
                    "Ready to review"
                },
                if inbox_count > 0 {
                    t.warning()
                } else {
                    t.success()
                },
            );
            metric_card(f, dark, "REVIEWS", "0", "Nothing due today", t.success());
        });

        if inbox_count > 0 {
            elevated_card(f, dark, Insets::xy(18.0, 14.0), 10.0, |f| {
                f.row().gap(12.0).items_center().show(|f| {
                    f.column().flex(1.0).gap(2.0).show(|f| {
                        f.text("Untriaged captures waiting")
                            .size(14.5)
                            .weight(600.0)
                            .color(rgba(t.text))
                            .show();
                        f.text(&format!(
                            "You have {inbox_count} item(s) in your inbox ready to promote or archive."
                        ))
                        .size(13.0)
                        .color(rgba(t.text_secondary))
                        .show();
                    });
                    if f.action("Open Inbox")
                        .id("today-go-inbox")
                        .primary()
                        .show()
                        .clicked
                    {
                        app.nav = Nav::Inbox;
                    }
                });
            });
        }

        elevated_card(f, dark, Insets::xy(16.0, 16.0), 10.0, |f| {
            f.row().items_center().gap(8.0).show(|f| {
                f.text("Recent notes")
                    .size(15.0)
                    .weight(600.0)
                    .color(rgba(t.text))
                    .show();
                f.row().flex(1.0).empty();
                if f.action("+ New note")
                    .id("today-new-note")
                    .subtle()
                    .show()
                    .clicked
                {
                    app.new_document();
                }
            });

            let recent: Vec<(DocId, String)> = app
                .docs
                .iter()
                .take(6)
                .map(|d| (DocId(d.id.0), display_title(&d.title)))
                .collect();

            if recent.is_empty() {
                f.column().padding_xy(4.0, 10.0).show(|f| {
                    f.text("No notes yet. Click “+ New note” to start writing.")
                        .size(13.5)
                        .color(rgba(t.muted))
                        .show();
                });
            } else {
                f.column().gap(2.0).cross(Align::Stretch).show(|f| {
                    for (id, title) in recent {
                        let row_id = format!("recent-note-{}", id.0);
                        let menu_id = format!("recent-menu-{}", id.0);
                        let resp = f
                            .item(&title)
                            .id(&row_id)
                            .icon(app.icons.note, 15.0)
                            .height(LIST_ROW_H)
                            .ellipsis()
                            .show();
                        if resp.right_clicked {
                            f.place_open(&menu_id);
                        }
                        note_context_menu(f, app, &menu_id, resp.rect, id);
                        if resp.clicked {
                            app.open_document(id);
                        }
                    }
                });
            }
        });
    });
}

fn inbox_panel(f: &mut Frame, app: &mut App) {
    page_shell(f, "inbox", app, |f, app| {
        let dark = app.dark;
        let t = render_theme(dark);

        f.column().gap(4.0).show(|f| {
            f.text("Inbox")
                .size(26.0)
                .weight(600.0)
                .color(rgba(t.text))
                .show();
            f.text("Capture thoughts without friction. Triage into notes when ready.")
                .size(14.0)
                .color(rgba(t.text_secondary))
                .show();
        });

        // Quick Capture Composer Card
        elevated_card(f, dark, Insets::xy(18.0, 16.0), 12.0, |f| {
            f.text("Quick capture")
                .size(13.5)
                .weight(600.0)
                .color(rgba(t.text))
                .show();
            let input_style = Style::new()
                .with_bg(rgba(t.surface_sunken))
                .with_border(rgba(t.border))
                .with_border_width(1.0)
                .with_corner_radius(8.0);
            f.field("capture", &mut app.capture_buf)
                .multiline(true)
                .height(104.0)
                .placeholder("Jot down an idea, quote, or task…")
                .style(input_style)
                .show();

            f.row().gap(10.0).items_center().show(|f| {
                f.text("Intent")
                    .size(13.0)
                    .weight(500.0)
                    .color(rgba(t.text_secondary))
                    .show();
                let mut sel = match app.capture_intent {
                    CaptureIntent::JustSave => 0,
                    CaptureIntent::NeedsReading => 1,
                    CaptureIntent::SolveProblem => 2,
                    CaptureIntent::CurrentProject => 3,
                    CaptureIntent::NeedToRemember => 4,
                    CaptureIntent::Unknown(_) => 0,
                };
                let items = [
                    ComboBoxItem::new("Just save"),
                    ComboBoxItem::new("Needs reading"),
                    ComboBoxItem::new("Solve a problem"),
                    ComboBoxItem::new("Current project"),
                    ComboBoxItem::new("Need to remember"),
                ];
                let cb = ComboBox::new("intent")
                    .width(196.0)
                    .height(0.0)
                    .show(f, &items, &mut sel);
                if cb.changed {
                    app.capture_intent = match sel {
                        1 => CaptureIntent::NeedsReading,
                        2 => CaptureIntent::SolveProblem,
                        3 => CaptureIntent::CurrentProject,
                        4 => CaptureIntent::NeedToRemember,
                        _ => CaptureIntent::JustSave,
                    };
                }

                f.row().flex(1.0).empty();
                if f.action("Capture  (Ctrl+Enter)")
                    .id("inbox-capture-btn")
                    .primary()
                    .show()
                    .clicked
                {
                    app.commit_capture();
                }
            });
        });

        f.row().gap(8.0).items_center().show(|f| {
            f.text("Captures")
                .size(15.0)
                .weight(600.0)
                .color(rgba(t.text))
                .show();
            count_pill(f, &app.captures.len().to_string(), t);
        });

        if app.captures.is_empty() {
            elevated_card(f, dark, Insets::xy(20.0, 24.0), 6.0, |f| {
                f.text("Inbox is clear.")
                    .size(14.5)
                    .weight(500.0)
                    .color(rgba(t.text))
                    .show();
                f.text("Anything you capture above will appear here for later triage.")
                    .size(13.0)
                    .color(rgba(t.muted))
                    .show();
            });
        } else {
            let rows: Vec<(i64, String, CaptureStatus, String)> = app
                .captures
                .iter()
                .map(|c| {
                    (
                        c.id,
                        c.content.lines().next().unwrap_or("").to_string(),
                        c.status.clone(),
                        c.created_at.clone(),
                    )
                })
                .collect();

            f.column().gap(10.0).cross(Align::Stretch).show(|f| {
                for (id, first_line, status, when) in rows {
                    f.push_id(&format!("cap-card-{id}"));
                    elevated_card(f, dark, Insets::xy(16.0, 12.0), 8.0, |f| {
                        f.row().gap(10.0).items_center().show(|f| {
                            f.text(&first_line)
                                .id(&format!("cap-text-{id}"))
                                .flex(1.0)
                                .size(14.5)
                                .weight(500.0)
                                .color(rgba(t.text))
                                .ellipsis()
                                .show();
                            f.text(&when)
                                .id(&format!("cap-when-{id}"))
                                .size(11.5)
                                .color(rgba(t.muted))
                                .show();
                        });
                        f.row().gap(8.0).items_center().show(|f| {
                            status_pill(f, status_label(&status), &status, t);
                            f.row().flex(1.0).empty();
                            if f.action("Promote to note")
                                .id(&format!("cap-promote-{id}"))
                                .subtle()
                                .show()
                                .clicked
                            {
                                app.promote_capture(id);
                            }
                            if f.action("Archive")
                                .id(&format!("cap-archive-{id}"))
                                .subtle()
                                .show()
                                .clicked
                            {
                                app.archive_capture(id);
                            }
                        });
                    });
                    f.pop_id();
                }
            });
        }
    });
}

fn library_panel(f: &mut Frame, app: &mut App) {
    page_shell(f, "library", app, |f, app| {
        let dark = app.dark;
        let t = render_theme(dark);

        f.row().gap(12.0).items_center().show(|f| {
            f.column().flex(1.0).gap(4.0).show(|f| {
                f.text("Library")
                    .size(26.0)
                    .weight(600.0)
                    .color(rgba(t.text))
                    .show();
                f.text("Search, organize, export, or restore your notes.")
                    .size(14.0)
                    .color(rgba(t.text_secondary))
                    .show();
            });
            let active_lbl = format!("Notes ({})", app.docs.len());
            let trash_lbl = format!("Trash ({})", app.trashed.len());
            let tabs = [active_lbl.as_str(), trash_lbl.as_str()];
            f.segmented("library-tab", &mut app.library_tab, &tabs);
        });

        // Search card
        elevated_card(f, dark, Insets::xy(14.0, 10.0), 0.0, |f| {
            f.row().gap(10.0).items_center().show(|f| {
                f.push_style(Style::new().with_fg(rgba(t.muted)));
                f.icon(app.icons.search, 16.0);
                f.pop_style();

                let field_resp = f
                    .field("search", &mut app.search_buf)
                    .flex(1.0)
                    .placeholder("Search notes and captures…")
                    .submit_on_enter(true)
                    .style(
                        Style::new()
                            .with_bg(rgba(t.surface_sunken))
                            .with_border(rgba(t.border))
                            .with_border_width(1.0)
                            .with_corner_radius(8.0),
                    )
                    .show();
                app.search_focused = field_resp.focused;

                if field_resp.submitted
                    || f.action("Search").id("search-go").primary().show().clicked
                {
                    app.run_search();
                }
            });
        });

        if !app.search_hits.is_empty() {
            elevated_card(f, dark, Insets::xy(16.0, 14.0), 8.0, |f| {
                f.row().gap(8.0).items_center().show(|f| {
                    f.text("Search results")
                        .size(14.5)
                        .weight(600.0)
                        .color(rgba(t.text))
                        .show();
                    count_pill(f, &app.search_hits.len().to_string(), t);
                });
                let hits: Vec<(terse_store::SearchKind, i64, String)> = app
                    .search_hits
                    .iter()
                    .map(|h| (h.kind, h.id, h.title.clone()))
                    .collect();
                f.column().gap(2.0).cross(Align::Stretch).show(|f| {
                    for (kind, id, title) in hits {
                        let prefix = match kind {
                            terse_store::SearchKind::Document => "Note",
                            terse_store::SearchKind::Capture => "Capture",
                        };
                        let row_id = format!("search-{prefix}-{id}");
                        let text = format!("{prefix} · {}", display_title(&title));
                        let resp = f
                            .item(&text)
                            .id(&row_id)
                            .height(LIST_ROW_H)
                            .ellipsis()
                            .show();
                        if matches!(kind, terse_store::SearchKind::Document) {
                            let menu_id = format!("search-menu-doc-{id}");
                            if resp.right_clicked {
                                f.place_open(&menu_id);
                            }
                            note_context_menu(f, app, &menu_id, resp.rect, DocId(id));
                        }
                        if resp.clicked {
                            if matches!(kind, terse_store::SearchKind::Document) {
                                app.open_document(DocId(id));
                            } else {
                                app.nav = Nav::Inbox;
                            }
                        }
                    }
                });
            });
        }

        if app.library_tab == 0 {
            elevated_card(f, dark, Insets::xy(16.0, 14.0), 8.0, |f| {
                f.row().gap(8.0).items_center().show(|f| {
                    f.text("All documents")
                        .size(15.0)
                        .weight(600.0)
                        .color(rgba(t.text))
                        .show();
                    f.row().flex(1.0).empty();
                    if f.action("+ New note")
                        .id("lib-new-note")
                        .subtle()
                        .show()
                        .clicked
                    {
                        app.new_document();
                    }
                });

                let docs: Vec<(DocId, String)> = app
                    .docs
                    .iter()
                    .map(|d| (DocId(d.id.0), display_title(&d.title)))
                    .collect();
                if docs.is_empty() {
                    f.column().padding_xy(4.0, 12.0).show(|f| {
                        f.text("No documents yet. Click “+ New note” to create one.")
                            .size(13.5)
                            .color(rgba(t.muted))
                            .show();
                    });
                } else {
                    f.column().gap(2.0).cross(Align::Stretch).show(|f| {
                        for (id, title) in docs {
                            let row_id = format!("lib-doc-{}", id.0);
                            let menu_id = format!("lib-menu-{}", id.0);
                            let resp = f
                                .item(&title)
                                .id(&row_id)
                                .selected(app.selected_doc == Some(id))
                                .icon(app.icons.note, 15.0)
                                .height(LIST_ROW_H)
                                .ellipsis()
                                .show();
                            if resp.clicked {
                                app.selected_doc = Some(id);
                                app.open_document(id);
                            } else if resp.right_clicked {
                                app.selected_doc = Some(id);
                                f.place_open(&menu_id);
                            }
                            note_context_menu(f, app, &menu_id, resp.rect, id);
                        }
                    });
                }
            });
        } else {
            elevated_card(f, dark, Insets::xy(16.0, 14.0), 10.0, |f| {
                f.row().gap(8.0).items_center().show(|f| {
                    f.push_style(Style::new().with_fg(rgba(t.muted)));
                    f.icon(app.icons.trash, 16.0);
                    f.pop_style();
                    f.text("Trash")
                        .size(15.0)
                        .weight(600.0)
                        .color(rgba(t.text))
                        .show();
                });
                f.text("Trashed notes stay hidden from search and lists until restored.")
                    .size(13.0)
                    .color(rgba(t.text_secondary))
                    .show();

                if app.trashed.is_empty() {
                    f.column().padding_xy(4.0, 10.0).show(|f| {
                        f.text("Trash is empty.")
                            .size(13.5)
                            .color(rgba(t.muted))
                            .show();
                    });
                } else {
                    let rows: Vec<(DocId, String)> = app
                        .trashed
                        .iter()
                        .map(|d| (DocId(d.id.0), display_title(&d.title)))
                        .collect();
                    f.column().gap(6.0).cross(Align::Stretch).show(|f| {
                        for (id, title) in rows {
                            f.row()
                                .gap(8.0)
                                .padding_xy(10.0, 6.0)
                                .bg(rgba(t.surface_sunken))
                                .corner_radii(CornerRadii::uniform(8.0))
                                .items_center()
                                .show(|f| {
                                    f.text(&title)
                                        .id(&format!("trash-title-{}", id.0))
                                        .flex(1.0)
                                        .size(14.0)
                                        .weight(500.0)
                                        .color(rgba(t.text))
                                        .ellipsis()
                                        .show();
                                    if f.action("Restore")
                                        .id(&format!("trash-restore-{}", id.0))
                                        .subtle()
                                        .show()
                                        .clicked
                                    {
                                        app.restore_note(id);
                                    }
                                    if f.action("Delete forever…")
                                        .id(&format!("trash-delete-{}", id.0))
                                        .subtle()
                                        .style(Style::new().with_fg(rgba(t.danger())))
                                        .show()
                                        .clicked
                                    {
                                        app.confirm_delete = Some(id);
                                    }
                                });
                        }
                    });
                }
            });
        }
    });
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
            let (dot_color, save_text) = match app.save_state {
                SaveState::Saved => (t.success(), "Saved"),
                SaveState::Modified => (t.warning(), "Modified"),
                SaveState::Saving => (t.accent, "Saving…"),
                SaveState::Error => (t.danger(), "Save error"),
            };

            f.row().gap(6.0).items_center().show(|f| {
                f.column()
                    .width(7.0)
                    .height(7.0)
                    .bg(rgba(dot_color))
                    .corner_radii(CornerRadii::uniform(3.5))
                    .empty();
                f.text(save_text)
                    .size(11.5)
                    .weight(500.0)
                    .color(rgba(t.text_secondary))
                    .show();
            });

            if app.nav == Nav::Editor {
                let (words, chars) = count(app);
                f.text(&format!("{words} words · {chars} chars"))
                    .size(11.5)
                    .color(rgba(t.muted))
                    .show();
            }

            f.row().flex(1.0).empty();

            if let Some(notice) = &app.notice {
                f.text(notice)
                    .size(11.5)
                    .weight(500.0)
                    .color(rgba(t.accent))
                    .show();
            }

            if app.nav == Nav::Editor {
                f.row().gap(4.0).items_center().show(|f| {
                    let zoom_style = Style::new()
                        .with_fg(rgba(t.text_secondary))
                        .with_font_size(11.5)
                        .with_padding(4.0)
                        .with_corner_radius(5.0);
                    if f.action("A-")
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
                    if f.action("A+")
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

            f.text(app.nav.label())
                .size(11.5)
                .weight(500.0)
                .color(rgba(t.muted))
                .show();
        });
}

// ---------------------------------------------------------------------------
// Reusable studio primitives
// ---------------------------------------------------------------------------

fn elevated_card(
    f: &mut Frame,
    dark: bool,
    pad: Insets,
    gap: f32,
    body: impl FnOnce(&mut Frame),
) {
    let t = render_theme(dark);
    f.column()
        .padding(pad)
        .gap(gap)
        .cross(Align::Stretch)
        .bg(rgba(t.card))
        .border(rgba(t.border))
        .border_width(1.0)
        .corner_radii(CornerRadii::uniform(CARD_RADIUS))
        .corner_curvature(CARD_CURVATURE)
        .shadow(card_shadow(dark))
        .show(body);
}

fn metric_card(
    f: &mut Frame,
    dark: bool,
    eyebrow: &str,
    value: &str,
    caption: &str,
    dot_tint: Rgba,
) {
    let t = render_theme(dark);
    elevated_card(f, dark, Insets::xy(16.0, 14.0), 6.0, |f| {
        f.row().gap(6.0).items_center().show(|f| {
            f.column()
                .width(6.0)
                .height(6.0)
                .bg(rgba(dot_tint))
                .corner_radii(CornerRadii::uniform(3.0))
                .empty();
            f.text(eyebrow)
                .size(11.0)
                .weight(600.0)
                .color(rgba(t.muted))
                .show();
        });
        f.text(value)
            .size(24.0)
            .weight(600.0)
            .color(rgba(t.text))
            .show();
        f.text(caption)
            .size(12.0)
            .color(rgba(t.text_secondary))
            .show();
    });
}

fn count_pill(f: &mut Frame, text: &str, t: RenderTheme) {
    f.badge(text, rgba(t.text_secondary).raw(), true);
}

fn status_pill(f: &mut Frame, text: &str, status: &CaptureStatus, t: RenderTheme) {
    let tone = match status {
        CaptureStatus::Inbox => t.accent,
        CaptureStatus::Converted => t.success(),
        CaptureStatus::LinkedToProject => t.info(),
        CaptureStatus::Archived | CaptureStatus::Unknown(_) => t.muted,
    };
    f.badge(text, rgba(tone).raw(), true);
}

fn scroll_column<R>(
    f: &mut Frame,
    id: &str,
    opts: &LayoutOpts,
    body: impl FnOnce(&mut Frame) -> R,
) -> R {
    f.scroll_area(id)
        .flex(1.0)
        .autohide(true)
        .show(|f| f.column().with_opts(opts).show_flat(body))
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

fn count(app: &App) -> (usize, usize) {
    let body = app.editor.doc().body_text();
    let chars = body.chars().count();
    let words = body.split_whitespace().count();
    (words, chars)
}

fn status_label(s: &CaptureStatus) -> &'static str {
    use CaptureStatus::*;
    match s {
        Inbox => "Inbox",
        Archived => "Archived",
        Converted => "Promoted",
        LinkedToProject => "Linked",
        Unknown(_) => "Other",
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
        app.capture_buf.set("Test capture item");
        app.commit_capture();
        app.capture_buf.set("Second capture item");
        app.commit_capture();

        let input = Input::new((1200.0, 800.0), 0.016);
        for dark in [false, true] {
            app.dark = dark;
            for nav in [Nav::Editor, Nav::Today, Nav::Inbox, Nav::Library] {
                app.nav = nav;
                app.library_tab = 0;
                ui.frame(&input, |f| build(f, &mut app));
                let st = ui.stats();
                assert_eq!(
                    st.duplicate_count, 0,
                    "duplicate widget id in nav={nav:?} dark={dark}"
                );
                assert_eq!(
                    st.overflow,
                    optics_ui::Overflow::default(),
                    "ui overflow in nav={nav:?} dark={dark}"
                );
                let snap = ui.snapshot().expect("snapshot must build");
                ui.activate(&snap).expect("snapshot must activate");
            }
            app.nav = Nav::Library;
            app.library_tab = 1;
            ui.frame(&input, |f| build(f, &mut app));
            let st = ui.stats();
            assert_eq!(st.duplicate_count, 0, "duplicate id in Library trash");
            assert_eq!(st.overflow, optics_ui::Overflow::default());

            app.nav = Nav::Editor;
            app.sidebar_open = false;
            ui.frame(&input, |f| build(f, &mut app));
            let st = ui.stats();
            assert_eq!(st.duplicate_count, 0, "duplicate id with collapsed rail");
            assert_eq!(st.overflow, optics_ui::Overflow::default());
            app.sidebar_open = true;
        }
    }
}
