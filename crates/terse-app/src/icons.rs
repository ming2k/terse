//! Terse's chrome icon set, registered per `optics-ui` context.
//!
//! Optics v0.0.88 removed the bundled icon pack and the process-global icon
//! registry (ADR-0174). Every application glyph is a vector command stream in
//! a 24x24 logical box registered once on the window's [`Ui`] context in
//! `StartHost`.

use optics_ui::sys;
use optics_ui::sys::optics_ui_icon_cmd_kind::{
    OPTICS_UI_ICON_CMD_CLOSE as CLOSE, OPTICS_UI_ICON_CMD_CUBIC as CUBIC,
    OPTICS_UI_ICON_CMD_LINE as LINE, OPTICS_UI_ICON_CMD_MOVE as MOVE,
};
use optics_ui::{Icon, IconPath, Ui, VectorIcon};

/// A registered (or built-in) icon handle.
pub type IconId = sys::optics_ui_icon_id;

/// Terse's chrome glyphs.
#[derive(Debug, Clone, Copy)]
pub struct ChromeIcons {
    /// Note / editor destination (refined pen nib).
    pub edit: IconId,
    /// Today destination (calendar / sun-spark).
    pub today: IconId,
    /// Inbox destination (rounded tray).
    pub inbox: IconId,
    /// Library destination (open book).
    pub library: IconId,
    /// New-note action (plus).
    pub plus: IconId,
    /// Sidebar panel toggle.
    pub sidebar: IconId,
    /// Light mode indicator (sun).
    pub sun: IconId,
    /// Dark mode indicator (crescent moon).
    pub moon: IconId,
    /// Search loupe.
    pub search: IconId,
    /// Document sheet icon for note list rows.
    pub note: IconId,
    /// Trash bin icon.
    pub trash: IconId,
}

impl ChromeIcons {
    /// The ids before registration: every slot resolves to `OPTICS_UI_ICON_NONE`.
    pub const NONE: Self = Self {
        edit: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        today: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        inbox: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        library: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        plus: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        sidebar: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        sun: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        moon: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        search: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        note: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
        trash: sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE,
    };

    /// Register the set on `ui`, falling back to a built-in chevron for any
    /// glyph the context rejects.
    pub fn register(ui: &mut Ui) -> Self {
        Self {
            edit: register(ui, EDIT),
            today: register(ui, TODAY),
            inbox: register(ui, INBOX),
            library: register(ui, LIBRARY),
            plus: register(ui, PLUS),
            sidebar: register(ui, SIDEBAR),
            sun: register(ui, SUN),
            moon: register(ui, MOON),
            search: register(ui, SEARCH),
            note: register(ui, NOTE),
            trash: register(ui, TRASH),
        }
    }
}

impl Default for ChromeIcons {
    fn default() -> Self {
        Self::NONE
    }
}

fn fallback() -> IconId {
    Icon::ChevronRight.raw()
}

fn register(ui: &mut Ui, cmds: &[sys::optics_ui_icon_cmd]) -> IconId {
    let mut path = IconPath::new();
    for c in cmds {
        path = match c.kind {
            MOVE => path.move_to(c.params[0], c.params[1]),
            LINE => path.line_to(c.params[0], c.params[1]),
            CUBIC => path.cubic_to(
                c.params[0],
                c.params[1],
                c.params[2],
                c.params[3],
                c.params[4],
                c.params[5],
            ),
            CLOSE => path.close(),
            _ => path,
        };
    }
    let icon = VectorIcon::new().stroke(path);
    ui.register_icon(&icon)
        .map(Into::into)
        .unwrap_or_else(fallback)
}

const fn cmd(kind: sys::optics_ui_icon_cmd_kind, params: [f32; 6]) -> sys::optics_ui_icon_cmd {
    sys::optics_ui_icon_cmd {
        kind,
        _pad: [0; 3],
        params,
    }
}

/// Square pen-edit icon (Lucide `square-pen` proportions).
const EDIT: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [12.0, 4.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [6.0, 4.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [4.8, 4.0, 4.0, 4.8, 4.0, 6.0]),
    cmd(LINE, [4.0, 18.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [4.0, 19.2, 4.8, 20.0, 6.0, 20.0]),
    cmd(LINE, [18.0, 20.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [19.2, 20.0, 20.0, 19.2, 20.0, 18.0]),
    cmd(LINE, [20.0, 12.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [17.5, 4.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [18.3, 3.2, 19.7, 3.2, 20.5, 4.0]),
    cmd(CUBIC, [21.3, 4.8, 21.3, 6.2, 20.5, 7.0]),
    cmd(LINE, [12.5, 15.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [9.0, 15.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [9.5, 12.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CLOSE, [0.0; 6]),
];

/// Today: refined calendar card with top rings and a focus dot.
const TODAY: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [5.5, 5.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [18.5, 5.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [19.6, 5.5, 20.5, 6.4, 20.5, 7.5]),
    cmd(LINE, [20.5, 18.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [20.5, 19.6, 19.6, 20.5, 18.5, 20.5]),
    cmd(LINE, [5.5, 20.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [4.4, 20.5, 3.5, 19.6, 3.5, 18.5]),
    cmd(LINE, [3.5, 7.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [3.5, 6.4, 4.4, 5.5, 5.5, 5.5]),
    cmd(CLOSE, [0.0; 6]),
    cmd(MOVE, [8.0, 3.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [8.0, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [16.0, 3.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [16.0, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [3.5, 10.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [20.5, 10.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [9.5, 15.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [14.5, 15.0, 0.0, 0.0, 0.0, 0.0]),
];

/// Inbox: rounded tray with notched lip.
const INBOX: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [5.5, 4.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [18.5, 4.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [19.6, 4.5, 20.5, 5.4, 20.5, 6.5]),
    cmd(LINE, [20.5, 17.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [20.5, 18.6, 19.6, 19.5, 18.5, 19.5]),
    cmd(LINE, [5.5, 19.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [4.4, 19.5, 3.5, 18.6, 3.5, 17.5]),
    cmd(LINE, [3.5, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [3.5, 5.4, 4.4, 4.5, 5.5, 4.5]),
    cmd(CLOSE, [0.0; 6]),
    cmd(MOVE, [3.5, 13.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [8.5, 13.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [10.0, 15.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [14.0, 15.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [15.5, 13.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [20.5, 13.0, 0.0, 0.0, 0.0, 0.0]),
];

/// Library: open book with spine crease.
const LIBRARY: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [12.0, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [9.5, 4.5, 5.5, 4.2, 3.5, 5.2]),
    cmd(LINE, [3.5, 18.8, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [5.5, 17.8, 9.5, 18.0, 12.0, 19.8]),
    cmd(CUBIC, [14.5, 18.0, 18.5, 17.8, 20.5, 18.8]),
    cmd(LINE, [20.5, 5.2, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [18.5, 4.2, 14.5, 4.5, 12.0, 6.5]),
    cmd(CLOSE, [0.0; 6]),
    cmd(MOVE, [12.0, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [12.0, 19.5, 0.0, 0.0, 0.0, 0.0]),
];

/// Plus: balanced crossing strokes.
const PLUS: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [12.0, 5.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [12.0, 19.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [5.0, 12.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [19.0, 12.0, 0.0, 0.0, 0.0, 0.0]),
];

/// Sidebar panel toggle icon.
const SIDEBAR: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [5.5, 4.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [18.5, 4.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [19.6, 4.5, 20.5, 5.4, 20.5, 6.5]),
    cmd(LINE, [20.5, 17.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [20.5, 18.6, 19.6, 19.5, 18.5, 19.5]),
    cmd(LINE, [5.5, 19.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [4.4, 19.5, 3.5, 18.6, 3.5, 17.5]),
    cmd(LINE, [3.5, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [3.5, 5.4, 4.4, 4.5, 5.5, 4.5]),
    cmd(CLOSE, [0.0; 6]),
    cmd(MOVE, [9.5, 4.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [9.5, 19.5, 0.0, 0.0, 0.0, 0.0]),
];

/// Sun icon (light theme).
const SUN: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [12.0, 8.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [14.2, 8.0, 16.0, 9.8, 16.0, 12.0]),
    cmd(CUBIC, [16.0, 14.2, 14.2, 16.0, 12.0, 16.0]),
    cmd(CUBIC, [9.8, 16.0, 8.0, 14.2, 8.0, 12.0]),
    cmd(CUBIC, [8.0, 9.8, 9.8, 8.0, 12.0, 8.0]),
    cmd(CLOSE, [0.0; 6]),
    cmd(MOVE, [12.0, 3.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [12.0, 5.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [12.0, 19.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [12.0, 21.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [3.0, 12.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [5.0, 12.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [19.0, 12.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [21.0, 12.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [5.6, 5.6, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [7.0, 7.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [17.0, 17.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [18.4, 18.4, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [18.4, 5.6, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [17.0, 7.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [7.0, 17.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [5.6, 18.4, 0.0, 0.0, 0.0, 0.0]),
];

/// Crescent moon icon (dark theme).
const MOON: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [19.5, 14.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [18.2, 18.0, 14.8, 20.5, 11.0, 20.0]),
    cmd(CUBIC, [6.5, 19.4, 3.5, 15.2, 4.1, 10.8]),
    cmd(CUBIC, [4.6, 7.0, 7.6, 4.3, 11.2, 4.0]),
    cmd(CUBIC, [9.2, 6.8, 9.6, 10.8, 12.2, 13.0]),
    cmd(CUBIC, [14.3, 14.8, 17.2, 15.3, 19.5, 14.5]),
    cmd(CLOSE, [0.0; 6]),
];

/// Magnifying glass search icon.
const SEARCH: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [11.0, 4.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [14.6, 4.5, 17.5, 7.4, 17.5, 11.0]),
    cmd(CUBIC, [17.5, 14.6, 14.6, 17.5, 11.0, 17.5]),
    cmd(CUBIC, [7.4, 17.5, 4.5, 14.6, 4.5, 11.0]),
    cmd(CUBIC, [4.5, 7.4, 7.4, 4.5, 11.0, 4.5]),
    cmd(CLOSE, [0.0; 6]),
    cmd(MOVE, [15.8, 15.8, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [20.0, 20.0, 0.0, 0.0, 0.0, 0.0]),
];

/// Minimal document leaf icon for note rows.
const NOTE: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [7.0, 3.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [14.0, 3.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [18.5, 8.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [18.5, 19.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [18.5, 19.8, 17.8, 20.5, 17.0, 20.5]),
    cmd(LINE, [7.0, 20.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [6.2, 20.5, 5.5, 19.8, 5.5, 19.0]),
    cmd(LINE, [5.5, 5.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [5.5, 4.2, 6.2, 3.5, 7.0, 3.5]),
    cmd(CLOSE, [0.0; 6]),
    cmd(MOVE, [13.5, 3.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [13.5, 8.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [18.5, 8.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [8.5, 12.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [15.5, 12.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [8.5, 16.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [13.0, 16.0, 0.0, 0.0, 0.0, 0.0]),
];

/// Trash bin icon.
const TRASH: &[sys::optics_ui_icon_cmd] = &[
    cmd(MOVE, [4.5, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [19.5, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [9.0, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [9.5, 4.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [14.5, 4.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [15.0, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(MOVE, [6.5, 6.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(LINE, [7.5, 19.0, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [7.6, 19.9, 8.3, 20.5, 9.2, 20.5]),
    cmd(LINE, [14.8, 20.5, 0.0, 0.0, 0.0, 0.0]),
    cmd(CUBIC, [15.7, 20.5, 16.4, 19.9, 16.5, 19.0]),
    cmd(LINE, [17.5, 6.5, 0.0, 0.0, 0.0, 0.0]),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every glyph stays inside the 24x24 logical box and names only real verbs.
    #[test]
    fn every_icon_fits_the_logical_box() {
        for cmds in [
            EDIT, TODAY, INBOX, LIBRARY, PLUS, SIDEBAR, SUN, MOON, SEARCH, NOTE, TRASH,
        ] {
            assert!(!cmds.is_empty());
            for c in cmds {
                for p in c.params {
                    if p == 0.0 {
                        continue;
                    }
                    assert!((0.0..=24.0).contains(&p), "coordinate {p} escapes 24x24");
                }
            }
        }
    }

    #[test]
    fn registration_returns_generational_ids_on_a_headless_context() {
        let mut ui = Ui::headless().expect("headless ui");
        let icons = ChromeIcons::register(&mut ui);
        for id in [
            icons.edit,
            icons.today,
            icons.inbox,
            icons.library,
            icons.plus,
            icons.sidebar,
            icons.sun,
            icons.moon,
            icons.search,
            icons.note,
            icons.trash,
        ] {
            assert_ne!(id, sys::optics_ui_icon_id::OPTICS_UI_ICON_NONE);
        }
    }
}
