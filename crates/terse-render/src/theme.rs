//! Visual theme: the multi-tier surface & ink tokens Terse paints with.
//!
//! Two calm, layered studio presets (light and dark) with clear depth
//! separation between the activity rail, sidebar panel, writing canvas,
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
    /// Soft translucent accent fill for active rows / pills.
    pub accent_soft: Rgba,
    /// Selection highlight (semi-transparent over background).
    pub selection: Rgba,
    /// Code-block / inline-code background.
    pub code_bg: Rgba,

    // Multi-tier chrome surfaces:
    /// Leftmost activity rail (deepest recessed surface).
    pub rail: Rgba,
    /// Secondary panel / page backdrop (notes list, Today/Inbox/Library backdrop).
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
            text: Rgba::hex(0x181A1F),
            text_secondary: Rgba::hex(0x5A6270),
            muted: Rgba::hex(0x8C93A1),
            accent: Rgba::hex(0x2F6FED),
            accent_soft: Rgba::hex(0x2F6FED).with_alpha(26),
            selection: Rgba::hex(0x2F6FED).with_alpha(64),
            code_bg: Rgba::hex(0xF3F4F7),
            rail: Rgba::hex(0xECEEF2),
            sidebar: Rgba::hex(0xF5F6F8),
            status_bar: Rgba::hex(0xF5F6F8),
            border: Rgba::hex(0x181A1F).with_alpha(24),
            card: Rgba::hex(0xFFFFFF),
            surface_sunken: Rgba::hex(0xECEEF2),
            hover: Rgba::hex(0x181A1F).with_alpha(12),
            active: Rgba::hex(0x2F6FED).with_alpha(24),
        }
    }

    /// A layered, low-glare slate dark theme with distinct surface hierarchy.
    pub const fn dark() -> Self {
        Self {
            background: Rgba::hex(0x1B1D23),
            text: Rgba::hex(0xECEEF2),
            text_secondary: Rgba::hex(0x9BA2B0),
            muted: Rgba::hex(0x6C7382),
            accent: Rgba::hex(0x5B9BFF),
            accent_soft: Rgba::hex(0x5B9BFF).with_alpha(36),
            selection: Rgba::hex(0x5B9BFF).with_alpha(78),
            code_bg: Rgba::hex(0x23262F),
            rail: Rgba::hex(0x111317),
            sidebar: Rgba::hex(0x16181E),
            status_bar: Rgba::hex(0x16181E),
            border: Rgba::hex(0xFFFFFF).with_alpha(22),
            card: Rgba::hex(0x22252E),
            surface_sunken: Rgba::hex(0x13151A),
            hover: Rgba::hex(0xFFFFFF).with_alpha(14),
            active: Rgba::hex(0x5B9BFF).with_alpha(34),
        }
    }

    /// Whether this theme is the dark variant.
    pub fn is_dark(self) -> bool {
        self.background.is_dark()
    }

    /// Caret stays vibrant accent blue across themes so the insertion point is
    /// always crisp and immediately legible.
    pub fn caret(self) -> Rgba {
        Rgba::hex(0x3B82F6)
    }

    /// Semantic status tints for badges, indicators, and alerts.
    pub const fn success(self) -> Rgba {
        Rgba::hex(0x10B981) // emerald green
    }
    pub const fn warning(self) -> Rgba {
        Rgba::hex(0xF59E0B) // amber
    }
    pub const fn danger(self) -> Rgba {
        Rgba::hex(0xEF4444) // red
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
            assert_ne!(t.rail, t.sidebar);
            assert_ne!(t.sidebar, t.background);
        }
    }
}
