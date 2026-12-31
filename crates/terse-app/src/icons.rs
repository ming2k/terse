//! Per-window vector glyphs in the Portico 24 × 24 logical coordinate space.

use portico_ui::{IconId, IconPath, UiContext, VectorIcon};

/// Terse's chrome glyphs.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChromeIcons {
    /// New-note action (plus).
    pub plus: IconId,
    /// Dismiss / clear action (cross).
    pub close: IconId,
    /// Sidebar panel toggle.
    pub sidebar: IconId,
    pub settings: IconId,
    /// Light mode indicator (sun).
    pub sun: IconId,
    /// Dark mode indicator (crescent moon).
    pub moon: IconId,
    /// Search loupe.
    pub search: IconId,
    /// Document sheet icon for note list rows.
    pub note: IconId,
    /// Export / share-out arrow icon.
    pub export: IconId,
    /// Image attachment icon.
    pub image: IconId,
    pub copy: IconId,
    /// Counter-clockwise restore arrow icon.
    pub restore: IconId,
    /// Trash bin icon.
    pub trash: IconId,
}

impl ChromeIcons {
    pub fn register(ui: &mut UiContext<'_>) -> Self {
        Self {
            plus: register(ui, plus()),
            close: register(ui, close()),
            sidebar: register(ui, sidebar()),
            settings: register(ui, settings()),
            sun: register(ui, sun()),
            moon: register(ui, moon()),
            search: register(ui, search()),
            note: register(ui, note()),
            export: register(ui, export()),
            image: register(ui, image()),
            copy: register(ui, copy()),
            restore: register(ui, restore()),
            trash: register(ui, trash()),
        }
    }
}

fn register(ui: &mut UiContext<'_>, path: IconPath) -> IconId {
    ui.register_icon(&VectorIcon::new().stroke(path))
        .expect("valid Terse icon")
}

fn copy() -> IconPath {
    IconPath::new()
        .rect(8., 8., 12., 13.)
        .move_to(5., 16.)
        .line_to(3., 16.)
        .line_to(3., 3.)
        .line_to(15., 3.)
        .line_to(15., 5.)
}

fn settings() -> IconPath {
    IconPath::new()
        .move_to(3., 7.)
        .line_to(7., 7.)
        .circle(9.5, 7., 2.5)
        .move_to(12., 7.)
        .line_to(21., 7.)
        .move_to(3., 17.)
        .line_to(12., 17.)
        .circle(14.5, 17., 2.5)
        .move_to(17., 17.)
        .line_to(21., 17.)
}

/// Plus: balanced crossing strokes.
fn plus() -> IconPath {
    IconPath::new()
        .move_to(12.0, 5.0)
        .line_to(12.0, 19.0)
        .move_to(5.0, 12.0)
        .line_to(19.0, 12.0)
}

/// Close / clear cross.
fn close() -> IconPath {
    IconPath::new()
        .move_to(6.0, 6.0)
        .line_to(18.0, 18.0)
        .move_to(18.0, 6.0)
        .line_to(6.0, 18.0)
}

/// Sidebar panel toggle icon.
fn sidebar() -> IconPath {
    IconPath::new()
        .move_to(5.5, 4.5)
        .line_to(18.5, 4.5)
        .cubic_to(19.6, 4.5, 20.5, 5.4, 20.5, 6.5)
        .line_to(20.5, 17.5)
        .cubic_to(20.5, 18.6, 19.6, 19.5, 18.5, 19.5)
        .line_to(5.5, 19.5)
        .cubic_to(4.4, 19.5, 3.5, 18.6, 3.5, 17.5)
        .line_to(3.5, 6.5)
        .cubic_to(3.5, 5.4, 4.4, 4.5, 5.5, 4.5)
        .close()
        .move_to(9.5, 4.5)
        .line_to(9.5, 19.5)
}

/// Sun icon (light theme).
fn sun() -> IconPath {
    IconPath::new()
        .move_to(12.0, 8.0)
        .cubic_to(14.2, 8.0, 16.0, 9.8, 16.0, 12.0)
        .cubic_to(16.0, 14.2, 14.2, 16.0, 12.0, 16.0)
        .cubic_to(9.8, 16.0, 8.0, 14.2, 8.0, 12.0)
        .cubic_to(8.0, 9.8, 9.8, 8.0, 12.0, 8.0)
        .close()
        .move_to(12.0, 3.0)
        .line_to(12.0, 5.0)
        .move_to(12.0, 19.0)
        .line_to(12.0, 21.0)
        .move_to(3.0, 12.0)
        .line_to(5.0, 12.0)
        .move_to(19.0, 12.0)
        .line_to(21.0, 12.0)
        .move_to(5.6, 5.6)
        .line_to(7.0, 7.0)
        .move_to(17.0, 17.0)
        .line_to(18.4, 18.4)
        .move_to(18.4, 5.6)
        .line_to(17.0, 7.0)
        .move_to(7.0, 17.0)
        .line_to(5.6, 18.4)
}

/// Crescent moon icon (dark theme).
fn moon() -> IconPath {
    IconPath::new()
        .move_to(19.5, 14.5)
        .cubic_to(18.2, 18.0, 14.8, 20.5, 11.0, 20.0)
        .cubic_to(6.5, 19.4, 3.5, 15.2, 4.1, 10.8)
        .cubic_to(4.6, 7.0, 7.6, 4.3, 11.2, 4.0)
        .cubic_to(9.2, 6.8, 9.6, 10.8, 12.2, 13.0)
        .cubic_to(14.3, 14.8, 17.2, 15.3, 19.5, 14.5)
        .close()
}

/// Magnifying glass search icon.
fn search() -> IconPath {
    IconPath::new()
        .move_to(11.0, 4.5)
        .cubic_to(14.6, 4.5, 17.5, 7.4, 17.5, 11.0)
        .cubic_to(17.5, 14.6, 14.6, 17.5, 11.0, 17.5)
        .cubic_to(7.4, 17.5, 4.5, 14.6, 4.5, 11.0)
        .cubic_to(4.5, 7.4, 7.4, 4.5, 11.0, 4.5)
        .close()
        .move_to(15.8, 15.8)
        .line_to(20.0, 20.0)
}

/// Minimal document leaf icon for note rows.
fn note() -> IconPath {
    IconPath::new()
        .move_to(7.0, 3.5)
        .line_to(14.0, 3.5)
        .line_to(18.5, 8.0)
        .line_to(18.5, 19.0)
        .cubic_to(18.5, 19.8, 17.8, 20.5, 17.0, 20.5)
        .line_to(7.0, 20.5)
        .cubic_to(6.2, 20.5, 5.5, 19.8, 5.5, 19.0)
        .line_to(5.5, 5.0)
        .cubic_to(5.5, 4.2, 6.2, 3.5, 7.0, 3.5)
        .close()
        .move_to(13.5, 3.5)
        .line_to(13.5, 8.5)
        .line_to(18.5, 8.5)
        .move_to(8.5, 12.5)
        .line_to(15.5, 12.5)
        .move_to(8.5, 16.0)
        .line_to(13.0, 16.0)
}

/// Export arrow leaving a tray.
fn export() -> IconPath {
    IconPath::new()
        .move_to(12.0, 4.0)
        .line_to(12.0, 15.0)
        .move_to(8.0, 8.0)
        .line_to(12.0, 4.0)
        .line_to(16.0, 8.0)
        .move_to(4.5, 14.5)
        .line_to(4.5, 18.5)
        .cubic_to(4.5, 19.3, 5.2, 20.0, 6.0, 20.0)
        .line_to(18.0, 20.0)
        .cubic_to(18.8, 20.0, 19.5, 19.3, 19.5, 18.5)
        .line_to(19.5, 14.5)
}

/// Framed picture glyph for image insertion.
fn image() -> IconPath {
    IconPath::new()
        .move_to(5.5, 4.5)
        .line_to(18.5, 4.5)
        .cubic_to(19.6, 4.5, 20.5, 5.4, 20.5, 6.5)
        .line_to(20.5, 17.5)
        .cubic_to(20.5, 18.6, 19.6, 19.5, 18.5, 19.5)
        .line_to(5.5, 19.5)
        .cubic_to(4.4, 19.5, 3.5, 18.6, 3.5, 17.5)
        .line_to(3.5, 6.5)
        .cubic_to(3.5, 5.4, 4.4, 4.5, 5.5, 4.5)
        .close()
        .circle(8.5, 9.5, 1.5)
        .move_to(4.5, 17.0)
        .line_to(9.5, 12.5)
        .line_to(13.0, 15.5)
        .line_to(15.5, 13.0)
        .line_to(19.5, 17.0)
}

/// Counter-clockwise restore arrow icon.
fn restore() -> IconPath {
    IconPath::new()
        .move_to(5.5, 5.5)
        .line_to(5.5, 9.5)
        .line_to(9.5, 9.5)
        .move_to(6.2, 9.2)
        .cubic_to(7.8, 5.8, 12.0, 4.6, 15.5, 6.4)
        .cubic_to(18.8, 8.1, 19.8, 12.4, 17.8, 15.8)
        .cubic_to(15.8, 19.1, 11.4, 20.0, 8.2, 17.8)
        .cubic_to(7.2, 17.1, 6.5, 16.2, 6.0, 15.2)
}

/// Trash bin icon.
fn trash() -> IconPath {
    IconPath::new()
        .move_to(4.5, 6.5)
        .line_to(19.5, 6.5)
        .move_to(9.0, 6.5)
        .line_to(9.5, 4.0)
        .line_to(14.5, 4.0)
        .line_to(15.0, 6.5)
        .move_to(6.5, 6.5)
        .line_to(7.5, 19.0)
        .cubic_to(7.6, 19.9, 8.3, 20.5, 9.2, 20.5)
        .line_to(14.8, 20.5)
        .cubic_to(15.7, 20.5, 16.4, 19.9, 16.5, 19.0)
        .line_to(17.5, 6.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_have_geometry() {
        for path in [
            plus(),
            close(),
            sidebar(),
            settings(),
            sun(),
            moon(),
            search(),
            note(),
            export(),
            image(),
            restore(),
            trash(),
        ] {
            assert!(!path.is_empty());
        }
    }

    #[test]
    fn registration_returns_generational_ids_on_a_headless_context() {
        let mut ui = portico_ui::Ui::headless().expect("headless ui");
        let icons = ChromeIcons::register(&mut ui);
        for id in [
            icons.plus,
            icons.close,
            icons.sidebar,
            icons.settings,
            icons.sun,
            icons.moon,
            icons.search,
            icons.note,
            icons.export,
            icons.image,
            icons.restore,
            icons.trash,
        ] {
            assert!(!id.is_none());
        }
    }
}
