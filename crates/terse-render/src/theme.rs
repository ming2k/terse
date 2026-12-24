//! Visual theme: the multi-tier surface & ink tokens Terse paints with.
//!
//! Two calm, layered studio presets (light and dark) with clear depth
//! separation between sidebar panel, writing canvas,
//! elevated cards, and sunken input wells.

use crate::color::Rgba;

/// The palette the editor and chrome draw with.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    /// Page / editor writing canvas background.
    pub background: Rgba,
    /// Primary body ink.
    pub text: Rgba,
    /// Secondary UI text (subtitles, metadata, counts).
    pub text_secondary: Rgba,
    /// De-emphasised text (hints, markup scaffolding, timestamps).
    pub muted: Rgba,
    /// Primary interactive accent (links, caret, primary actions, active markers).
    pub accent: Rgba,
    /// Selection highlight (semi-transparent over background).
    pub selection: Rgba,
    /// Code-block / inline-code background.
    pub code_bg: Rgba,

    // Multi-tier chrome surfaces:
    /// Notes sidebar background.
    pub sidebar: Rgba,
    /// Bottom status bar fill.
    pub status_bar: Rgba,
    /// Crisp hairline border between regions and around cards.
    pub border: Rgba,
    /// Elevated card / modal / popover surface.
    pub card: Rgba,
    /// Recessed surface for inputs, search wells, and segmented tracks.
    pub surface_sunken: Rgba,
    /// Subtle hover fill for chrome controls and list rows.
    pub hover: Rgba,
    /// Active / selected row fill.
    pub active: Rgba,
}

impl Theme {
    /// A crisp, calm daylight studio theme.
    pub const fn light() -> Self {
        Self {
            background: Rgba::hex(0xFFFFFF),
            text: Rgba::hex(0x252621),
            text_secondary: Rgba::hex(0x565952),
            muted: Rgba::hex(0x6C7068),
            accent: Rgba::hex(0x236B60),
            selection: Rgba::hex(0x236B60).with_alpha(64),
            code_bg: Rgba::hex(0xF3F3EF),
            sidebar: Rgba::hex(0xF7F7F4),
            status_bar: Rgba::hex(0xFFFFFF),
            border: Rgba::hex(0x252621).with_alpha(24),
            card: Rgba::hex(0xFFFFFF),
            surface_sunken: Rgba::hex(0xEFEFEB),
            hover: Rgba::hex(0x252621).with_alpha(12),
            active: Rgba::hex(0x236B60).with_alpha(24),
        }
    }

    /// A layered, low-glare slate dark theme with distinct surface hierarchy.
    pub const fn dark() -> Self {
        Self {
            background: Rgba::hex(0x202221),
            text: Rgba::hex(0xEFEFEB),
            text_secondary: Rgba::hex(0xBCC1BC),
            muted: Rgba::hex(0x989F99),
            accent: Rgba::hex(0x83CABE),
            selection: Rgba::hex(0x83CABE).with_alpha(78),
            code_bg: Rgba::hex(0x2B2E2C),
            sidebar: Rgba::hex(0x1C1E1D),
            status_bar: Rgba::hex(0x202221),
            border: Rgba::hex(0xFFFFFF).with_alpha(22),
            card: Rgba::hex(0x292C2A),
            surface_sunken: Rgba::hex(0x171918),
            hover: Rgba::hex(0xFFFFFF).with_alpha(14),
            active: Rgba::hex(0x83CABE).with_alpha(34),
        }
    }

    /// Whether this theme is the dark variant.
    pub fn is_dark(self) -> bool {
        self.background.is_dark()
    }

    /// Caret stays vibrant jade across themes so the insertion point is
    /// always crisp and immediately legible.
    pub fn caret(self) -> Rgba {
        Rgba::hex(0x339687)
    }

    /// Semantic status tints for badges, indicators, and alerts.
    pub const fn success(self) -> Rgba {
        Rgba::hex(0x398673) // emerald green
    }
    pub const fn warning(self) -> Rgba {
        Rgba::hex(0xCB892B) // amber
    }
    pub fn danger(self) -> Rgba {
        Rgba::hex(if self.is_dark() { 0xFF938B } else { 0xB73934 }) // red
    }
    pub const fn info(self) -> Rgba {
        Rgba::hex(0x6366F1) // indigo
    }
    pub const fn violet(self) -> Rgba {
        Rgba::hex(0x8B5CF6) // violet
    }
    pub const fn pink(self) -> Rgba {
        Rgba::hex(0xEC4899) // pink
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_is_not_dark() {
        assert!(!Theme::light().is_dark());
        assert!(Theme::dark().is_dark());
    }

    #[test]
    fn caret_constant_across_themes() {
        assert_eq!(Theme::light().caret(), Theme::dark().caret());
    }

    #[test]
    fn semantic_tints_differ() {
        let t = Theme::light();
        assert_ne!(t.success(), t.warning());
        assert_ne!(t.danger(), t.info());
    }

    #[test]
    fn surface_hierarchy_is_distinct() {
        for t in [Theme::light(), Theme::dark()] {
            assert_ne!(t.sidebar, t.background);
        }
    }
}
