//! Customizable Markdown document palette with WCAG-verified light and dark
//! presets.
//!
//! Application-chrome surfaces (sidebars, navigation rails, status bars, modal
//! cards) deliberately live outside this crate so any Optics host can pair
//! [`DocumentTheme`] with its own window chrome.

use crate::color::Rgba;

/// Colour tokens for rendering a Markdown document.
///
/// Every token is an explicit field so callers can customise individual colours
/// or supply an entirely custom theme (sepia, Solarized, Nord, etc.) while
/// [`DocumentTheme::light`] and [`DocumentTheme::dark`] provide neutral,
/// WCAG-checked defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentTheme {
    /// Writing / reading surface background.
    pub background: Rgba,
    /// Primary body ink.
    pub text: Rgba,
    /// Heading ink (levels 1–5; level 6 uses `muted`).
    pub heading: Rgba,
    /// De-emphasised ink (scaffolding, delimiters, hints, quote text, H6).
    pub muted: Rgba,
    /// Primary interactive accent (links, active task ticks, math rail).
    pub accent: Rgba,
    /// Opaque selection behind glyphs, including highlighted and syntax runs.
    pub selection: Rgba,
    /// Insertion caret stroke.
    pub caret: Rgba,
    /// Hairline border around embedded image previews.
    pub border: Rgba,
    /// Default blockquote vertical rule (when `DocumentStyle::accent_quotes` is false).
    pub quote_rule: Rgba,
    /// Overlay scrollbar thumb.
    pub scrollbar_thumb: Rgba,
    /// Fenced code and display-math card background.
    pub code_bg: Rgba,
    /// Inline and fenced code foreground ink.
    pub code_text: Rgba,
    /// Inline code pill background.
    pub inline_code_bg: Rgba,
    /// Subtle warm highlight fill for `==highlighted==` spans.
    pub highlight_bg: Rgba,
    /// Header row tint for rendered GFM tables.
    pub table_header_bg: Rgba,
    /// Crisp grid rule for rendered GFM tables.
    pub table_border: Rgba,
    /// Lexical syntax-highlighting ink tokens.
    pub syntax_keyword: Rgba,
    pub syntax_type: Rgba,
    pub syntax_string: Rgba,
    pub syntax_number: Rgba,
    pub syntax_comment: Rgba,
    pub syntax_macro: Rgba,
}

impl DocumentTheme {
    pub const fn light() -> Self {
        let muted = Rgba::hex(0x565F6D);
        let accent = Rgba::hex(0x245B94);
        Self {
            background: Rgba::hex(0xFCFCFD),
            text: Rgba::hex(0x292E36),
            heading: Rgba::hex(0x181B21),
            muted,
            accent,
            selection: Rgba::hex(0xC0DCFC),
            caret: accent,
            border: Rgba::hex(0xDFE2E7),
            quote_rule: Rgba::hex(0xB7C1CD),
            scrollbar_thumb: Rgba::hex(0x838A94),
            code_bg: Rgba::hex(0xF1F3F6),
            code_text: Rgba::hex(0x313943),
            inline_code_bg: Rgba::hex(0xE9ECF1),
            highlight_bg: Rgba::hex(0xF8EDB8),
            table_header_bg: Rgba::hex(0xEEF1F5),
            table_border: Rgba::hex(0xD3D8DF),
            syntax_keyword: Rgba::hex(0x782B82),
            syntax_type: Rgba::hex(0x1E5863),
            syntax_string: Rgba::hex(0x215F31),
            syntax_number: Rgba::hex(0x8E4708),
            syntax_comment: muted,
            syntax_macro: accent,
        }
    }

    pub const fn dark() -> Self {
        let muted = Rgba::hex(0xA9B0BC);
        let accent = Rgba::hex(0x9BBCDE);
        Self {
            background: Rgba::hex(0x202226),
            text: Rgba::hex(0xD9DCE1),
            heading: Rgba::hex(0xF1F2F5),
            muted,
            accent,
            selection: Rgba::hex(0x29405B),
            caret: accent,
            border: Rgba::hex(0x373B43),
            quote_rule: Rgba::hex(0x636F80),
            scrollbar_thumb: Rgba::hex(0x737D89),
            code_bg: Rgba::hex(0x181A1E),
            code_text: Rgba::hex(0xCDD2DA),
            inline_code_bg: Rgba::hex(0x30353D),
            highlight_bg: Rgba::hex(0x463B24),
            table_header_bg: Rgba::hex(0x292D33),
            table_border: Rgba::hex(0x434951),
            syntax_keyword: Rgba::hex(0xCDA8E9),
            syntax_type: Rgba::hex(0x8EC7D0),
            syntax_string: Rgba::hex(0xA0C894),
            syntax_number: Rgba::hex(0xE3BC7E),
            syntax_comment: muted,
            syntax_macro: accent,
        }
    }

    /// Whether this theme uses a dark background surface.
    pub const fn is_dark(self) -> bool {
        self.background.is_dark()
    }
}

impl Default for DocumentTheme {
    fn default() -> Self {
        Self::light()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // WCAG relative luminance. Rgba::luminance is only a fast theme classifier.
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
    fn light_is_not_dark() {
        assert!(!DocumentTheme::light().is_dark());
        assert!(DocumentTheme::dark().is_dark());
    }

    #[test]
    fn caret_stays_distinct_on_editing_surfaces() {
        for t in [DocumentTheme::light(), DocumentTheme::dark()] {
            assert_ne!(t.caret, t.text);
            for surface in [
                t.background,
                t.code_bg,
                t.inline_code_bg,
                t.selection,
                t.highlight_bg,
            ] {
                assert_contrast(t.caret, surface, 4.5);
            }
        }
    }

    #[test]
    fn body_and_code_ink_meet_wcag_aaa_contrast() {
        for t in [DocumentTheme::light(), DocumentTheme::dark()] {
            for ink in [t.heading, t.text, t.code_text] {
                assert_contrast(ink, t.background, 7.);
            }
            assert_contrast(t.code_text, t.code_bg, 7.);
            assert_contrast(t.code_text, t.inline_code_bg, 7.);
            assert_contrast(t.scrollbar_thumb, t.background, 3.);
        }
    }

    #[test]
    fn document_ink_stays_readable_when_selected_or_unshaded() {
        for t in [DocumentTheme::light(), DocumentTheme::dark()] {
            for surface in [t.background, t.code_bg, t.selection] {
                for ink in [
                    t.code_text,
                    t.muted,
                    t.syntax_keyword,
                    t.syntax_type,
                    t.syntax_string,
                    t.syntax_number,
                    t.syntax_comment,
                    t.syntax_macro,
                ] {
                    assert_contrast(ink, surface, 4.5);
                }
            }
            for surface in [t.selection, t.highlight_bg, t.table_header_bg] {
                for ink in [t.text, t.muted, t.accent, t.heading] {
                    assert_contrast(ink, surface, 4.5);
                }
            }
        }
    }
}
