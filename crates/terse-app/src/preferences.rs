//! Workspace preferences. Edits are persisted together at the end of the frame.
use crate::app::App;
use crate::chrome::{RAIL, rgba};
use portico_app::Frame;
use portico_ui::{Align, Style};
use terse_store::settings::{LINE_HEIGHTS, MAX_FONT_SIZE, MIN_FONT_SIZE};
use terse_store::{Settings, ThemeMode, settings::BodyFont};

const ROW_H: f32 = 44.;
const CONTROL_H: f32 = 32.;

pub fn page(f: &mut Frame, app: &mut App) {
    let mut s = app.settings;
    let width = (app.display_size.0 - RAIL).max(1.);
    let inset = ((width - 600.) / 2.).max(14.);
    let t = app.render_theme();
    let stacked = width < 390.;
    f.column()
        .flex(1.)
        .bg(rgba(t.doc.background))
        .items_stretch()
        .gap(0.)
        .show(|f| {
            f.row().padding_xy(inset, 14.).items_center().show(|f| {
                f.text("Settings")
                    .size(22.)
                    .weight(600.)
                    .color(rgba(t.doc.heading))
                    .show();
                f.row().flex(1.).empty();
                if f.icon_action("settings-close", app.icons.close)
                    .tooltip("Close settings (Esc)")
                    .subtle()
                    .size(CONTROL_H, CONTROL_H)
                    .style(
                        Style::new()
                            .with_fg(rgba(t.text_secondary))
                            .with_icon_size(17.)
                            .with_corner_radius(6.),
                    )
                    .show()
                    .clicked
                {
                    app.settings_open = false;
                }
            });
            if let Some(message) = app.notice.as_deref() {
                f.row().padding_xy(inset, 4.).show(|f| {
                    f.text(message)
                        .flex(1.)
                        .size(12.)
                        .color(rgba(t.doc.accent))
                        .wrap(true)
                        .show();
                });
            }
            f.scroll_area("settings-page")
                .flex(1.)
                .padding_xy(inset, 2.)
                .autohide(true)
                .show(|f| {
                    f.column().items_stretch().gap(20.).show_flat(|f| {
                        section(f, "Appearance", |f| {
                            choice(
                                f,
                                stacked,
                                "Theme",
                                &mut s.theme_mode,
                                [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Auto],
                                ["Light", "Dark", "System"],
                            );
                            divider(f);
                            choice(
                                f,
                                stacked,
                                "Editor font",
                                &mut s.body_font,
                                [BodyFont::Sans, BodyFont::Serif, BodyFont::Mono],
                                ["Sans", "Serif", "Mono"],
                            );
                            divider(f);
                            font_size(f, &mut s.font_size);
                            divider(f);
                            choice(
                                f,
                                stacked,
                                "Line height",
                                &mut s.line_height,
                                LINE_HEIGHTS,
                                ["1.4", "1.5", "1.7", "2.0"],
                            );
                            divider(f);
                            switch(f, "Full-width editor", &mut s.wide_page);
                        });
                        section(f, "Markdown", |f| {
                            switch(f, "Compact headings", &mut s.compact_headings);
                            divider(f);
                            switch(f, "Accent quote bars", &mut s.accent_quotes);
                            divider(f);
                            switch(f, "Shade code and math", &mut s.code_background);
                            divider(f);
                            switch(f, "Continue lists and quotes", &mut s.continue_markers);
                        });
                        section(f, "Application", |f| {
                            switch(f, "Open sidebar at startup", &mut s.open_sidebar);
                            divider(f);
                            switch(f, "Word & character counts", &mut s.show_counts);
                            divider(f);
                            switch(f, "Blink text cursor", &mut s.blink_caret);
                        });
                        f.row().items_center().show(|f| {
                            if f.action("Restore defaults")
                                .id("reset-settings")
                                .icon(app.icons.restore)
                                .disabled(s == Settings::default())
                                .tooltip("Reset all workspace preferences to defaults")
                                .subtle()
                                .show()
                                .clicked
                            {
                                s = Settings::default();
                            }
                        });
                        f.spacer(2.);
                    });
                });
        });
    if s != app.settings {
        app.set_settings(s);
    }
}

fn section(f: &mut Frame, title: &str, body: impl FnOnce(&mut Frame)) {
    let theme = f.theme();
    f.column().items_stretch().gap(8.).show_flat(|f| {
        f.text(title).size(15.).weight(600.).show();
        f.column()
            .items_stretch()
            .gap(0.)
            .padding_xy(14., 2.)
            .bg(theme.surface_elevated())
            .corner_radii(8.)
            .border(theme.border())
            .border_width(1.)
            .show_flat(body);
    });
}

fn divider(f: &mut Frame) {
    let line = f.theme().border();
    f.row().height(1.).bg(line).empty();
}

fn setting(f: &mut Frame, label: &str, stacked: bool, control: impl FnOnce(&mut Frame)) {
    if stacked {
        f.column()
            .padding_xy(0., 8.)
            .gap(6.)
            .items_stretch()
            .show_flat(|f| {
                f.text(label).size(14.).show();
                control(f);
            });
    } else {
        f.row()
            .min_height(ROW_H)
            .gap(14.)
            .padding_xy(0., 6.)
            .items_center()
            .show_flat(|f| {
                f.text(label).size(14.).flex(1.).wrap(true).show();
                control(f);
            });
    }
}

fn font_size(f: &mut Frame, value: &mut f32) {
    setting(f, "Font size", false, |f| {
        let track = f.theme().surface_sunken();
        f.row()
            .items_center()
            .gap(6.)
            .bg(track)
            .corner_radii(6.)
            .show_flat(|f| {
                if f.action("−")
                    .id("font-down")
                    .tooltip("Decrease editor font size")
                    .disabled(*value <= MIN_FONT_SIZE)
                    .subtle()
                    .size(CONTROL_H, CONTROL_H)
                    .show()
                    .clicked
                {
                    *value -= 1.;
                }
                f.text(&format!("{value} px")).size(14.).weight(500.).show();
                if f.action("+")
                    .id("font-up")
                    .tooltip("Increase editor font size")
                    .disabled(*value >= MAX_FONT_SIZE)
                    .subtle()
                    .size(CONTROL_H, CONTROL_H)
                    .show()
                    .clicked
                {
                    *value += 1.;
                }
            });
    });
}

fn switch(f: &mut Frame, label: &str, value: &mut bool) {
    // A single named control owns the label, focus ring and full row hit area.
    // Portico also uses this hover colour as the off-track fill, where a
    // translucent list hover would make the switch disappear under the pointer.
    let track = f.theme().disabled();
    f.push_style(
        Style::new()
            .with_bg(track)
            .with_bg_hover(track.with_alpha(165)),
    );
    f.size_next(0., ROW_H);
    f.switch(label, value);
    f.pop_style();
}

fn choice<T: Copy + PartialEq, const N: usize>(
    f: &mut Frame,
    stacked: bool,
    label: &str,
    value: &mut T,
    options: [T; N],
    labels: [&str; N],
) {
    let mut index = options.iter().position(|v| v == value).unwrap_or(0) as i32;
    setting(f, label, stacked, |f| {
        // Radios expose the selected value to assistive technology, with a
        // persistent shape cue and full-contrast labels in both themes.
        let grid = f.grid(N as u32).align(Align::Stretch).height(CONTROL_H);
        let group = if stacked { grid } else { grid.width(240.) };
        group.show(|f| {
            for (i, text) in labels.iter().enumerate() {
                if f.radio(text, &mut index, i as i32) {
                    *value = options[i];
                }
            }
        });
    });
}
