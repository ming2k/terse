//! Application chrome palette pairing [`terse_render::DocumentTheme`] with
//! Terse's window-chrome surfaces (navigation rail, notes sidebar, status bar,
//! elevated cards, recessed wells, and semantic status tints).

use terse_render::{DocumentTheme, Rgba};

/// Complete Terse desktop theme: document rendering tokens plus window chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppTheme {
    /// Document surface, prose, code, syntax, table, and caret tokens.
    pub doc: DocumentTheme,
    /// Secondary UI text (subtitles, metadata, counts).
    pub text_secondary: Rgba,
    /// Leftmost navigation rail background.
    pub rail: Rgba,
    /// Notes sidebar background.
    pub sidebar: Rgba,
    /// Bottom status bar fill.
    pub status_bar: Rgba,
    /// Elevated card / modal / popover surface.
    pub card: Rgba,
    /// Recessed surface for inputs, search wells, and segmented tracks.
    pub surface_sunken: Rgba,
    /// Subtle hover fill for chrome controls and list rows.
    pub hover: Rgba,
    /// Active / selected row fill.
    pub active: Rgba,
    /// Semantic status tints for badges, indicators, and alerts.
    pub success: Rgba,
    pub warning: Rgba,
    pub danger: Rgba,
    pub info: Rgba,
    pub violet: Rgba,
    pub pink: Rgba,
}

impl AppTheme {
    pub const fn light() -> Self {
        let doc = DocumentTheme::light();
        let sidebar = Rgba::hex(0xF4F5F7);
        Self {
            doc,
            text_secondary: Rgba::hex(0x49515D),
            rail: sidebar,
            sidebar,
            status_bar: doc.background,
            card: Rgba::hex(0xFFFFFF),
            surface_sunken: Rgba::hex(0xE9ECF1),
            hover: Rgba::hex(0x214170).with_alpha(21),
            active: Rgba::hex(0xDFE6F0),
            success: Rgba::hex(0x1C6653),
            warning: Rgba::hex(0x874F09),
            danger: Rgba::hex(0xA43232),
            info: Rgba::hex(0x464390),
            violet: Rgba::hex(0x74389E),
            pink: Rgba::hex(0x9B3866),
        }
    }

    pub const fn dark() -> Self {
        let doc = DocumentTheme::dark();
        let sidebar = Rgba::hex(0x1A1C20);
        Self {
            doc,
            text_secondary: Rgba::hex(0xB7BFCA),
            rail: sidebar,
            sidebar,
            status_bar: doc.background,
            card: Rgba::hex(0x292C32),
            surface_sunken: Rgba::hex(0x17191D),
            // Optics blends in linear light. A small alpha is enough on charcoal.
            hover: Rgba::hex(0x99B5DE).with_alpha(8),
            active: Rgba::hex(0x2C323C),
            success: Rgba::hex(0x83C5AA),
            warning: Rgba::hex(0xE9BB76),
            danger: Rgba::hex(0xFFA29B),
            info: Rgba::hex(0xA8B7F1),
            violet: Rgba::hex(0xC5A5EB),
            pink: Rgba::hex(0xE59EC0),
        }
    }

    pub const fn is_dark(self) -> bool {
        self.doc.is_dark()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Rgba) -> f64 {
        fn channel(byte: u8) -> f64 {
            let v = byte as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }

    fn assert_contrast(ink: Rgba, surface: Rgba, minimum: f64) {
        assert_eq!((ink.a, surface.a), (255, 255));
        let (a, b) = (luminance(ink), luminance(surface));
        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(
            ratio >= minimum,
            "{ink:?} on {surface:?} has contrast {ratio:.2}:1, expected at least {minimum}:1",
        );
    }

    #[test]
    fn semantic_tints_differ() {
        for t in [AppTheme::light(), AppTheme::dark()] {
            assert_ne!(t.success, t.warning);
            assert_ne!(t.danger, t.info);
        }
    }

    #[test]
    fn navigation_shares_a_surface_and_hover_is_quieter_than_selection() {
        for t in [AppTheme::light(), AppTheme::dark()] {
            assert_eq!(t.rail, t.sidebar);
            assert_eq!(t.status_bar, t.doc.background);
            assert_contrast(t.doc.scrollbar_thumb, t.doc.background, 3.);
            assert_contrast(t.doc.scrollbar_thumb, t.sidebar, 3.);
            assert_ne!(t.sidebar, t.doc.background);
            // Luminance interpolates linearly under Optics' source-over blend.
            let rest = luminance(t.sidebar);
            let hover_delta = (luminance(t.hover) - rest) * (t.hover.a as f64 / 255.);
            let active_delta = luminance(t.active) - rest;
            assert_eq!(hover_delta.signum(), active_delta.signum());
            assert!(hover_delta.abs() > 0. && hover_delta.abs() < active_delta.abs());
        }
    }

    #[test]
    fn chrome_ink_meets_small_text_contrast_on_navigation_and_controls() {
        for t in [AppTheme::light(), AppTheme::dark()] {
            assert_contrast(t.text_secondary, t.doc.background, 7.);
            for surface in [
                t.doc.background,
                t.sidebar,
                t.active,
                t.card,
                t.surface_sunken,
            ] {
                for ink in [
                    t.doc.text,
                    t.text_secondary,
                    t.doc.muted,
                    t.doc.accent,
                    t.success,
                    t.warning,
                    t.danger,
                    t.info,
                    t.violet,
                    t.pink,
                ] {
                    assert_contrast(ink, surface, 4.5);
                }
            }
        }
    }
}
