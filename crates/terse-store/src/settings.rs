//! User-facing preferences, persisted in the workspace database (`meta`
//! table) — ADR-0013.

/// The body text size, in logical pixels, the editor starts at.
pub const DEFAULT_FONT_SIZE: f32 = 17.0;
/// The smallest / largest body text size the UI offers.
pub const MIN_FONT_SIZE: f32 = 12.0;
pub const MAX_FONT_SIZE: f32 = 28.0;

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

    /// Serialize for the `meta` table.
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::Auto => "auto",
        }
    }

    /// Parse from the `meta` table. Unknown values return `None` so the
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

/// User-facing preferences. `Copy` (no heap fields) so it can be passed by
/// value through per-frame layout code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Which colour scheme the editor uses.
    pub theme_mode: ThemeMode,
    /// Body text size in logical pixels (see MIN/MAX bounds).
    pub font_size: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme_mode: ThemeMode::default(),
            font_size: DEFAULT_FONT_SIZE,
        }
    }
}

impl Settings {
    /// Clamp every field into its legal range (defensive: callers may build
    /// a `Settings` from raw strings).
    pub fn clamped(mut self) -> Settings {
        self.font_size = self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        self
    }

    /// Serialize into `(key, value)` pairs for the `meta` table. Iterating
    /// this (rather than hand-writing SQL per field) is what keeps
    /// [`Settings::apply_pair`] load/store symmetric.
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("settings.theme_mode", self.theme_mode.as_str().to_string()),
            ("settings.font_size", format!("{}", self.font_size)),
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
