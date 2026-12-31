//! User-facing preferences, persisted in the workspace database (`settings`
//! table).

/// The body text size, in logical pixels, the editor starts at.
pub const DEFAULT_FONT_SIZE: f32 = 16.0;
/// The smallest / largest body text size the UI offers.
pub const MIN_FONT_SIZE: f32 = 12.0;
pub const MAX_FONT_SIZE: f32 = 28.0;

/// Body leading presets shared by validation and the preferences panel.
pub const LINE_HEIGHTS: [f32; 4] = [1.4, 1.5, 1.7, 2.0];

/// How the colour scheme is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Always use the light theme.
    #[default]
    Light,
    /// Always use the dark theme.
    Dark,
    /// Follow the operating system's light/dark preference, falling back to
    /// light when the platform does not report one.
    Auto,
}

impl ThemeMode {
    /// Resolve to a concrete light/dark choice given the system preference
    /// (`Some(true)` = system is dark).
    pub fn resolve(self, system_dark: Option<bool>) -> bool {
        match self {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::Auto => system_dark.unwrap_or(false),
        }
    }

    /// Serialize for the `settings` table.
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::Auto => "auto",
        }
    }

    /// Parse from the `settings` table. Unknown values return `None` so the
    /// caller falls back to the default.
    pub fn parse(s: &str) -> Option<ThemeMode> {
        match s {
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            "auto" => Some(ThemeMode::Auto),
            _ => None,
        }
    }
}

/// Generic body families supported by the text shaper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BodyFont {
    #[default]
    Sans,
    Serif,
    Mono,
}

/// User-facing preferences. `Copy` (no heap fields) so it can be passed by
/// value through per-frame layout code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Which colour scheme the editor uses.
    pub theme_mode: ThemeMode,
    /// Body text size in logical pixels (see MIN/MAX bounds).
    pub font_size: f32,
    pub body_font: BodyFont,
    pub line_height: f32,
    pub wide_page: bool,
    pub compact_headings: bool,
    pub accent_quotes: bool,
    pub code_background: bool,
    pub continue_markers: bool,
    pub open_sidebar: bool,
    pub show_counts: bool,
    pub blink_caret: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme_mode: ThemeMode::default(),
            font_size: DEFAULT_FONT_SIZE,
            body_font: BodyFont::Sans,
            line_height: 1.5,
            wide_page: false,
            compact_headings: false,
            accent_quotes: false,
            code_background: true,
            continue_markers: true,
            open_sidebar: true,
            show_counts: true,
            blink_caret: true,
        }
    }
}

impl Settings {
    /// Clamp every field into its legal range (defensive: callers may build
    /// a `Settings` from raw strings).
    pub fn clamped(mut self) -> Settings {
        self.font_size = if self.font_size.is_finite() {
            self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
        } else {
            DEFAULT_FONT_SIZE
        };
        if !LINE_HEIGHTS.contains(&self.line_height) {
            self.line_height = Self::default().line_height;
        }
        self
    }

    /// Serialize into `(key, value)` pairs for the `settings` table. Iterating
    /// this (rather than hand-writing SQL per field) is what keeps
    /// [`Settings::apply_pair`] load/store symmetric.
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("settings.theme_mode", self.theme_mode.as_str().to_string()),
            ("settings.font_size", self.font_size.to_string()),
            (
                "settings.body_font",
                match self.body_font {
                    BodyFont::Sans => "sans",
                    BodyFont::Serif => "serif",
                    BodyFont::Mono => "mono",
                }
                .into(),
            ),
            ("settings.line_height", self.line_height.to_string()),
            ("settings.wide_page", self.wide_page.to_string()),
            (
                "settings.compact_headings",
                self.compact_headings.to_string(),
            ),
            ("settings.accent_quotes", self.accent_quotes.to_string()),
            ("settings.code_background", self.code_background.to_string()),
            (
                "settings.continue_markers",
                self.continue_markers.to_string(),
            ),
            ("settings.open_sidebar", self.open_sidebar.to_string()),
            ("settings.show_counts", self.show_counts.to_string()),
            ("settings.blink_caret", self.blink_caret.to_string()),
        ]
    }

    /// Apply one `(key, value)` pair. Unknown keys and malformed values are
    /// ignored — forward/backward compatibility over strictness.
    pub fn apply_pair(&mut self, key: &str, value: &str) {
        match key {
            "settings.theme_mode" => {
                if let Some(mode) = ThemeMode::parse(value) {
                    self.theme_mode = mode;
                }
            }
            "settings.font_size" => {
                if let Ok(size) = value.trim().parse::<f32>() {
                    self.font_size = size;
                }
            }
            "settings.body_font" => {
                self.body_font = match value {
                    "sans" => BodyFont::Sans,
                    "serif" => BodyFont::Serif,
                    "mono" => BodyFont::Mono,
                    _ => return,
                }
            }
            "settings.line_height" => {
                if let Ok(v) = value.parse() {
                    self.line_height = v;
                }
            }
            "settings.wide_page" => {
                if let Ok(v) = value.parse() {
                    self.wide_page = v;
                }
            }
            "settings.compact_headings" => {
                if let Ok(v) = value.parse() {
                    self.compact_headings = v;
                }
            }
            "settings.accent_quotes" => {
                if let Ok(v) = value.parse() {
                    self.accent_quotes = v;
                }
            }
            "settings.code_background" => {
                if let Ok(v) = value.parse() {
                    self.code_background = v;
                }
            }
            "settings.continue_markers" => {
                if let Ok(v) = value.parse() {
                    self.continue_markers = v;
                }
            }
            "settings.open_sidebar" => {
                if let Ok(v) = value.parse() {
                    self.open_sidebar = v;
                }
            }
            "settings.show_counts" => {
                if let Ok(v) = value.parse() {
                    self.show_counts = v;
                }
            }
            "settings.blink_caret" => {
                if let Ok(v) = value.parse() {
                    self.blink_caret = v;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_in_range() {
        let s = Settings::default();
        assert!((MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&s.font_size));
    }

    #[test]
    fn round_trip_via_pairs() {
        let s = Settings {
            theme_mode: ThemeMode::Dark,
            font_size: 20.0,
            body_font: BodyFont::Mono,
            line_height: 2.0,
            wide_page: true,
            compact_headings: true,
            accent_quotes: true,
            code_background: false,
            continue_markers: false,
            open_sidebar: false,
            show_counts: false,
            blink_caret: false,
        };
        let mut loaded = Settings::default();
        for (k, v) in s.to_pairs() {
            loaded.apply_pair(k, &v);
        }
        assert_eq!(s, loaded.clamped());
    }

    #[test]
    fn unknown_keys_and_garbage_values_are_ignored() {
        let mut s = Settings::default();
        s.apply_pair("settings.future_thing", "whatever");
        s.apply_pair("settings.font_size", "not-a-number");
        s.apply_pair("settings.theme_mode", "neon");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn out_of_range_font_size_is_clamped() {
        let mut s = Settings::default();
        s.apply_pair("settings.font_size", "9999.0");
        assert_eq!(s.clamped().font_size, MAX_FONT_SIZE);
        s.apply_pair("settings.font_size", "0.5");
        assert_eq!(s.clamped().font_size, MIN_FONT_SIZE);
    }

    #[test]
    fn theme_mode_resolves_against_system() {
        assert!(!ThemeMode::Auto.resolve(None));
        assert!(ThemeMode::Auto.resolve(Some(true)));
        assert!(ThemeMode::Dark.resolve(Some(false)));
        assert!(!ThemeMode::Light.resolve(Some(true)));
    }
}
