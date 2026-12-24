//! Workspace preferences. Edits are persisted together at the end of the frame.
use crate::app::App;
use optics_app::Frame;
use optics_ui::{Align, Color};
use terse_store::{Settings, ThemeMode, settings::BodyFont};

pub fn page(f: &mut Frame, app: &mut App) {
    let mut s = app.settings;
    let width = (app.display_size.0 - crate::chrome::RAIL).max(1.);
    let inset = ((width - 620.) / 2.).max(18.);
    let bg = f.theme().surface_elevated();
    let muted = f.theme().fg().with_alpha(185);
    f.column()
        .flex(1.)
        .bg(bg)
        .cross(Align::Stretch)
        .gap(0.)
        .show(|f| {
            f.row().padding_xy(inset, 18.).items_center().show(|f| {
                f.text("Settings").size(22.).weight(650.).show();
                f.row().flex(1.).empty();
                if f.action("Done")
                    .id("settings-close")
                    .primary()
                    .show()
                    .clicked
                {
                    app.settings_open = false;
                }
            });
            if let Some(message) = app.notice.as_deref() {
                f.row().padding_xy(inset, 4.).show(|f| {
                    f.text(message).flex(1.).size(12.).wrap(true).show();
                });
            }
            f.scroll_area("settings-page")
                .flex(1.)
                .padding_xy(inset, 8.)
                .autohide(true)
                .show(|f| {
                    f.column().cross(Align::Stretch).gap(14.).show_flat(|f| {
                        section(f, "Appearance", muted);
                        choice(
                            f,
                            width < 410.,
                            "Theme",
                            &mut s.theme_mode,
                            [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Auto],
                            ["Light", "Dark", "System"],
                        );
                        choice(
                            f,
                            width < 410.,
                            "Editor font",
                            &mut s.body_font,
                            [BodyFont::Sans, BodyFont::Serif, BodyFont::Mono],
                            ["Sans", "Serif", "Mono"],
                        );
                        f.row().items_center().show(|f| {
                            f.label("Font size");
                            f.row().flex(1.).empty();
                            if f.action("−").id("font-down").subtle().show().clicked {
                                s.font_size -= 1.;
                            }
                            f.label(&format!("{} px", s.font_size));
                            if f.action("+").id("font-up").subtle().show().clicked {
                                s.font_size += 1.;
                            }
                        });
                        choice(
                            f,
                            width < 410.,
                            "Line height",
                            &mut s.line_height,
                            [1.4, 1.7, 2.0],
                            ["1.4", "1.7", "2.0"],
                        );
                        switch(f, "Use full editor width", &mut s.wide_page);
                        f.spacer(6.);
                        section(f, "Markdown", muted);
                        switch(f, "Compact headings", &mut s.compact_headings);
                        switch(f, "Use accent color for quote bars", &mut s.accent_quotes);
                        switch(f, "Shade code and math blocks", &mut s.code_background);
                        switch(
                            f,
                            "Continue lists and quotes on Enter",
                            &mut s.continue_markers,
                        );
                        f.spacer(6.);
                        section(f, "Application", muted);
                        switch(f, "Open sidebar at startup", &mut s.open_sidebar);
                        switch(f, "Show word and character counts", &mut s.show_counts);
                        switch(f, "Blink text cursor", &mut s.blink_caret);
                        f.spacer(8.);
                        f.row().items_center().show(|f| {
                            if f.action("Restore defaults")
                                .id("reset-settings")
                                .subtle()
                                .show()
                                .clicked
                            {
                                s = Settings::default();
                            }
                        });
                        f.spacer(24.);
                    });
                });
        });
    if s != app.settings {
        app.set_settings(s);
    }
}

fn section(f: &mut Frame, label: &str, color: Color) {
    f.text(label).size(13.).weight(650.).color(color).show();
}
fn switch(f: &mut Frame, label: &str, value: &mut bool) {
    f.row().items_center().show(|f| {
        f.text(label).flex(1.).wrap(true).show();
        f.switch(&format!("##{label}"), value);
    });
}
fn choice<T: Copy + PartialEq>(
    f: &mut Frame,
    narrow: bool,
    label: &str,
    value: &mut T,
    options: [T; 3],
    labels: [&str; 3],
) {
    let mut index = options.iter().position(|v| v == value).unwrap_or(0);
    let changed = if narrow {
        f.column().gap(5.).show_flat(|f| {
            f.label(label);
            f.segmented(label, &mut index, &labels)
        })
    } else {
        f.setting_segmented(label, label, "", &mut index, &labels)
    };
    if changed {
        *value = options[index];
    }
}
