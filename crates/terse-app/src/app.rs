//! The application: owns store + editor state, drives the `portico-app`
//! lifecycle and routes input between the sidebar and the editor.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use portico_app::{Application, Config, Frame, Input, StartHost, StopHost};
// Only the debug build arms the developer instrument, so the mode type must not
// be imported in release builds where the `cfg(debug_assertions)` arm is gone.
#[cfg(debug_assertions)]
use portico_app::DevtoolsMode;
use portico_ui::{
    AnnouncementPriority, CursorHint, KeyConvention, MouseButton, Rect, TextBuf, key, mods,
};
use portico_window::{ColorScheme, FileFilter, PickError};

use terse_editor::editor::{Dir, Selection};
use terse_editor::history::History;
use terse_editor::tx::{Command, Transaction};
use terse_editor::{BlockId, Doc, DocId, Editor};
use terse_render::TextEngine;
use terse_store::{DocumentSummary, SearchHit, Settings, Store, ThemeMode};

use crate::chrome;
use crate::editor_view::{EditorView, VerticalGoal};
use crate::icons::ChromeIcons;
use crate::image_cache::ImageCache;
use crate::media;

mod clipboard;
mod input;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sidebar {
    Notes,
    Search,
    Trash,
}

/// Save state shown in the status bar.
///
/// The edit buffer stays authoritative until a save lands; the machine is
/// built so a failed save can never silently drop edits:
///
/// - `Saved` → `Modified` on any edit ([`OpenDocument::mark_dirty`]).
/// - `Modified` → `Saving` once the buffer has been idle for
///   [`AUTOSAVE_DELAY`], after [`MAX_DIRTY_AGE`], on Ctrl+S, or on a flush.
/// - `Error` → `Saving` when retried: [`SAVE_RETRY_DELAY`] after the last
///   transient failure, or immediately on Ctrl+S / flush.
/// - `Saving` → `Saved` on success, `Error` on failure. The store call is
///   synchronous, so `Saving` never persists across frames.
///
/// `flush_if_dirty` attempts a save from both `Modified` and `Error` and
/// reports failure; document switches abort while the buffer is still
/// unsaved, so the "edit is kept" notice is never a lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveState {
    Saved,
    Modified,
    Saving,
    Error,
}

/// Pending async action (file picker results land here).
#[derive(Debug)]
enum Pending {
    None,
    /// Export doc id → write it as markdown (plus any referenced blobs) at the path.
    Export {
        id: DocId,
        path: PathBuf,
    },
    /// Ingest a picked local image file into the blob store and insert it at the caret.
    InsertImage {
        path: PathBuf,
    },
}

/// The whole application state. Held in an `Rc<RefCell<>>` because `portico-app`
/// takes the build and record closures separately.
/// Which list a sidebar row context menu targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteMenuKind {
    Active,
    Trashed,
}

/// Active note-list or trash-list context menu, anchored at the right-click cursor position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteContextMenu {
    pub doc_id: DocId,
    pub kind: NoteMenuKind,
    pub anchor: Rect,
    /// Set on the frame a right-click opens/moves the menu so the top-level
    /// menu site refreshes the transient slot in its own ID scope.
    pub open_requested: bool,
}

/// A destructive permanent-deletion action awaiting confirmation in the modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmDelete {
    Note(DocId),
    EmptyTrash,
}

/// All state bound to the currently open document.
///
/// Grouping the editor buffer, undo history, save lifecycle, layout view, and
/// pointer/IME interaction state into one optional struct makes "no note open"
/// a first-class state by construction: closing or trashing the last note drops
/// every transient field at once, and `editor.doc().id` is the single authority
/// for which document is open.
pub struct OpenDocument {
    pub editor: Editor,
    history: History,
    note_counts: Option<(usize, usize)>,
    pub save_state: SaveState,
    dirty_since: Option<Instant>,
    last_edit_at: Option<Instant>,
    last_save_attempt: Option<Instant>,
    pub view: EditorView,
    /// [`App::schedule_viewport_images`] scans blob references once per revision.
    last_blob_scan: Option<u64>,
    /// Left-button drag anchor while a selection drag is in flight.
    drag_anchor: Option<terse_editor::editor::Position>,
    /// True while dragging the custom editor scrollbar thumb.
    dragging_scrollbar: bool,
    /// Last left-press (time, position) for double/triple-click detection.
    last_click: Option<(Instant, terse_editor::editor::Position)>,
    /// 1 = single, 2 = word, 3 = block.
    click_count: u8,
    /// Goal column for vertical caret motion (kept across consecutive
    /// up/down presses, cleared by any other interaction).
    goal_column: Option<VerticalGoal>,
}

impl OpenDocument {
    fn new(doc: Doc) -> Self {
        Self {
            editor: Editor::new(doc),
            history: History::new(),
            note_counts: None,
            save_state: SaveState::Saved,
            dirty_since: None,
            last_edit_at: None,
            last_save_attempt: None,
            view: EditorView::new(),
            last_blob_scan: None,
            drag_anchor: None,
            dragging_scrollbar: false,
            last_click: None,
            click_count: 0,
            goal_column: None,
        }
    }

    pub fn id(&self) -> DocId {
        self.editor.doc().id
    }

    /// Every committed change, including replay, invalidates the same view state.
    fn mark_dirty(&mut self) {
        self.view.invalidate_layout();
        self.goal_column = None;
        self.note_counts = None;
        let now = Instant::now();
        self.dirty_since.get_or_insert(now);
        self.last_edit_at = Some(now);
        // More input during a failed save must not bypass the retry backoff.
        if self.save_state != SaveState::Error {
            self.save_state = SaveState::Modified;
        }
    }

    fn autosave_remaining(&self) -> Option<Duration> {
        autosave_delay(
            self.save_state,
            self.last_edit_at.map(|t| t.elapsed()),
            self.dirty_since.map(|t| t.elapsed()),
            self.last_save_attempt.map(|t| t.elapsed()),
        )
    }

    /// Recount only after a document change, never on caret or wheel frames.
    fn note_counts(&mut self) -> (usize, usize) {
        let blocks = &self.editor.doc().blocks;
        *self.note_counts.get_or_insert_with(|| {
            let words = blocks
                .iter()
                .map(|b| b.text.split_whitespace().count())
                .sum();
            let chars = blocks.iter().map(|b| b.text.chars().count()).sum::<usize>()
                + blocks.len().saturating_sub(1);
            (words, chars)
        })
    }
}

pub struct App {
    pub settings_open: bool,
    pub sidebar: Sidebar,
    pub store: Store,

    /// Whether the Editor's notes list panel is expanded (`Ctrl+\` toggles).
    pub sidebar_open: bool,
    /// User-resized width of the notes sidebar (logical px), driven by `split_handle`.
    pub sidebar_width: f32,
    /// Whether the command palette overlay (`Ctrl+K`) is open.
    pub palette_open: bool,
    /// Persistent filter query for the command palette.
    pub palette_query: TextBuf,

    /// Resolved dark flag for this session: the persisted theme mode
    /// resolved against the system preference. Kept as a plain
    /// bool because every paint site only ever asks "dark or light".
    pub dark: bool,
    /// Last OS dark preference observed via `Application::prefers_dark()`, so
    /// live desktop theme transitions update `dark` when `ThemeMode::Auto`.
    last_os_dark: Option<bool>,
    /// Persisted user preferences (theme mode, font size). Mutated via
    /// [`App::set_settings`], which re-resolves [`App::dark`] and writes
    /// through to the store's `settings` table.
    pub settings: Settings,

    // Document / editor
    /// Currently open document session, or `None` when the workspace has no
    /// open note.
    pub open: Option<OpenDocument>,
    pub docs: Vec<DocumentSummary>,

    // Search
    pub search_buf: TextBuf,
    pub search_hits: Vec<SearchHit>,
    pub search_focused: bool,
    pub focus_search: bool,

    pub trashed: Vec<DocumentSummary>,
    /// A destructive permanent deletion awaiting confirmation in the modal.
    pub confirm_delete: Option<ConfirmDelete>,
    pub note_menu: Option<NoteContextMenu>,

    // Renderer (created in StartHost, released in StopHost)
    engine: Option<TextEngine>,
    /// Borrowed GPU device handle valid from `on_start` until `on_stop`
    /// (`[INV-APP-02]`), used to upload asynchronously decoded inline images.
    gfx_device: Option<optics_gfx::Device>,
    /// Asynchronous off-thread image decoder and bounded GPU texture cache.
    pub image_cache: ImageCache,
    /// Chrome glyphs registered on the window's `portico-ui` context in
    /// `StartHost` (Optics ADR-0174: icons are per-context, not process-global).
    pub icons: ChromeIcons,
    /// Cached immutable display list for the embedded editor viewport (Optics ADR-0181).
    pub cached_editor_dl: Option<optics_gfx::DisplayList>,
    /// Monotonic revision passed to `Frame::viewport` for localized damage tracking.
    pub editor_dl_revision: u64,
    /// Fingerprint of the inputs used to record `cached_editor_dl`.
    editor_dl_signature: Option<u64>,
    /// Last solved viewport rect in logical UI coordinates (from `Response::rect`).
    pub editor_rect: Rect,
    /// Dynamic cursor hint for the editor viewport (pointer over checkboxes,
    /// scrollbar, and Ctrl/Cmd+link; text otherwise).
    pub editor_cursor: CursorHint,

    // Autosave + pending IO
    pending: Pending,
    pending_paste: Option<clipboard::Paste>,
    pub notice: Option<String>,
    notice_at: Option<Instant>,
    pending_announcement: Option<(String, AnnouncementPriority)>,

    // Display + pointer (mirrored from input each frame)
    pub display_size: (f32, f32),
    pub cursor: (f32, f32),
}

const AUTOSAVE_DELAY: Duration = Duration::from_millis(800);
/// Bound the interval between attempts even when the user never pauses.
const MAX_DIRTY_AGE: Duration = Duration::from_secs(5);
/// Backoff before autosave retries a failed save.
const SAVE_RETRY_DELAY: Duration = Duration::from_secs(5);
/// How long a status-bar notice stays visible.
const NOTICE_TTL: Duration = Duration::from_secs(6);
/// Wheel-step → pixel multiplier.
const WHEEL_LINE_PX: f32 = 48.0;

impl App {
    #[cfg(test)]
    pub(crate) fn new_for_test(store: Store) -> Self {
        Self::new(store).expect("in-memory store app init")
    }

    fn new(store: Store) -> Result<Self, Box<dyn std::error::Error>> {
        let docs = store.list_documents()?;

        // Persisted preferences: the theme mode comes from the
        // workspace, resolved against the system preference; unknown or
        // missing values already fell back to defaults in the loader.
        let settings = store.load_settings()?;
        let dark = settings.theme_mode.resolve(system_dark());
        // Startup never mutates the store: if active notes exist, load the
        // newest; if the workspace is empty, open in the empty state.
        let open = match docs.first() {
            Some(first) => {
                let doc = store
                    .load_active_document(first.id)?
                    .ok_or(terse_store::StoreError::NotFound)?;
                Some(OpenDocument::new(doc))
            }
            None => None,
        };
        let notice = recovery_notice(&recovery_dirs(&store));
        let trashed = store.list_trashed()?;
        Ok(Self {
            store,

            sidebar_open: settings.open_sidebar,
            sidebar_width: chrome::PANEL_W,
            palette_open: false,
            palette_query: TextBuf::new(128, ""),
            settings_open: false,
            sidebar: Sidebar::Notes,
            dark,
            last_os_dark: None,
            settings,
            open,
            docs,

            search_buf: TextBuf::new(128, ""),
            search_hits: Vec::new(),
            search_focused: false,
            focus_search: false,
            trashed,
            confirm_delete: None,
            note_menu: None,

            engine: None,
            gfx_device: None,
            image_cache: ImageCache::new(),
            icons: ChromeIcons::default(),
            cached_editor_dl: None,
            editor_dl_revision: 0,
            editor_dl_signature: None,
            editor_rect: Rect::ZERO,
            editor_cursor: CursorHint::Text,
            pending: Pending::None,
            pending_paste: None,
            pending_announcement: notice
                .as_ref()
                .map(|m| (m.clone(), AnnouncementPriority::Polite)),
            notice,
            notice_at: None,
            // Matches the configured window size in `run`; corrected from
            // real input on the first frame.
            display_size: (1080.0, 720.0),
            cursor: (0.0, 0.0),
        })
    }

    pub fn current_doc_id(&self) -> Option<DocId> {
        self.open.as_ref().map(OpenDocument::id)
    }

    pub fn save_state(&self) -> Option<SaveState> {
        self.open.as_ref().map(|d| d.save_state)
    }

    /// Entry point: open the store, seed state, and run the portico-app loop.
    pub fn run(db_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let opened = crate::workspace::open(db_path)?;
        let mut state = App::new(opened.store)?;
        if !opened.notice.is_empty() {
            log::warn!("{}", opened.notice);
            state.notice = Some(match state.notice {
                Some(prior) => format!("{prior} {}", opened.notice),
                None => opened.notice,
            });
        }
        let app = Rc::new(RefCell::new(state));
        // Keep the worker alive until the final editor flush. Closing the
        // window must not delay that flush behind a long-running snapshot.
        let backups = opened.backups.map(Rc::new);

        let config = Config::new("Terse")?
            .app_id("com.hihusky.terse")?
            .size(1080, 720);
        #[cfg(debug_assertions)]
        let config = config.devtools(DevtoolsMode::On);

        let build = {
            let app = Rc::clone(&app);
            let backups = backups.clone();
            move |frame: &mut Frame, input: &Input| {
                let mut app = app.borrow_mut();
                app.sync_system_theme();
                if let Some(message) = backups
                    .as_deref()
                    .and_then(crate::workspace::BackupWorker::take_notice)
                {
                    app.set_notice(message);
                }
                app.consume_input(frame, input);
                app.apply_pending();
                app.poll_image_uploads();
                app.maybe_autosave();
                app.expire_notice();

                // Clipboard + IME plumbing for the custom editor surface
                // (it renders no portico-ui text widgets, so it drains the paste
                // queue itself, publishes its surrounding-text context so
                // Wayland text-input-v3 activates, and reports its caret rect).
                app.poll_paste(frame);

                // Build unified scene graph (chrome + embedded editor viewport).
                chrome::build(frame, &mut app);
                // Schedule image decodes AFTER layout and caret auto-scroll so
                // newly scrolled-into-view or pasted images load immediately on
                // the true viewport window.
                app.schedule_viewport_images();
                if app.editor_owns_input() && !frame.has_open_overlay() {
                    if let Some(open) = app.open.as_ref() {
                        let caret = open.editor.caret();
                        let surrounding = open
                            .editor
                            .doc()
                            .get(caret.block)
                            .map(|b| b.text.as_str())
                            .unwrap_or("");
                        let cursor_byte = caret.offset.min(surrounding.len()) as u32;
                        frame.set_text_context(surrounding, cursor_byte, true);
                        if let Some((x, y, w, h)) = open.view.caret_rect() {
                            let origin = app.editor_rect;
                            frame.set_caret_rect(Rect {
                                x: x + origin.x,
                                y: y + origin.y,
                                w,
                                h,
                            });
                        }
                    }
                }

                // Demand-driven one-shot wakeup (Optics ADR-0178): keep idle
                // CPU at 0% while still hitting exact caret blink, autosave,
                // and notice expiry deadlines. Skip blink wakes while the
                // compositor marks the window suspended (Optics v0.0.127).
                let pause_blink =
                    frame.has_open_overlay() || portico_window::window_state().suspended;
                if let Some(delay_ms) = app.next_wake_ms(pause_blink) {
                    portico_window::schedule_wake_ms(delay_ms);
                }
            }
        };

        let start = {
            let app = Rc::clone(&app);
            move |mut host: StartHost| -> bool {
                let mut app = app.borrow_mut();
                let device = host.optics_gfx_device();
                match TextEngine::new(device) {
                    Ok(e) => {
                        app.engine = Some(e);
                        // SAFETY: the window owns this device through on_stop.
                        // The non-owning upload handle stays private to App and
                        // is cleared in on_stop before the device is destroyed.
                        app.gfx_device =
                            Some(unsafe { optics_gfx::Device::borrow_raw(device.as_raw()) });
                    }
                    Err(e) => {
                        log::error!("text engine init failed: {e}");
                        return false;
                    }
                }
                // Chrome glyphs are registered on the ui context window owns;
                // the generational ids stay valid until the context is torn
                // down (Optics ADR-0174).
                app.icons = ChromeIcons::register(host.ui());
                true
            }
        };

        let stop = {
            let app = Rc::clone(&app);
            move |_host: StopHost| {
                let mut app = app.borrow_mut();
                app.cached_editor_dl = None;
                app.editor_dl_signature = None;
                app.image_cache.clear_gpu();
                app.gfx_device = None;
                app.engine = None;
                app.icons = ChromeIcons::default();
            }
        };

        let result = Application::builder(config)
            .on_start(start)
            .on_stop(stop)
            .run(build);
        // Portico close events cannot be vetoed. A failed final save must
        // preserve a separate copy and still fail the process exit status.
        app.borrow_mut().finish_saving()?;
        result?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Input consumption (via safe `portico_ui::Input` read accessors).
    // ------------------------------------------------------------------

    /// Whether `(x, y)` falls inside the solved editor viewport bounds.
    fn point_in_editor(&self, x: f32, y: f32) -> bool {
        let r = self.editor_rect;
        r.w > 0.0 && r.h > 0.0 && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
    }

    // The search shortcut transfers ownership before the next chrome build
    // reports the new widget focus. Keep paste, IME and blink in sync.
    fn editor_owns_input(&self) -> bool {
        self.open.is_some()
            && !self.settings_open
            && !self.search_focused
            && !self.focus_search
            && !self.palette_open
            && self.confirm_delete.is_none()
    }

    fn consume_input(&mut self, frame: &mut Frame, input: &Input) {
        self.display_size = input.display_size();
        self.cursor = input.cursor();

        let conv = frame.key_convention();
        let m = input.mods();
        let primary = m & conv.shortcut_mod() != 0;

        // When a popup menu or modal dialog is open, all input belongs to the
        // overlay — never leak clicks or keystrokes into the underlying editor.
        if self.confirm_delete.is_some() {
            if input.pressed_keys().any(|ev| ev.key == key::ESCAPE) {
                self.confirm_delete = None;
            }
            return;
        }
        if self.palette_open {
            if primary && input.pressed_keys().any(|ev| ev.key == key::char('k')) {
                self.palette_open = false;
            }
            return;
        }
        let overlay_open = frame.has_open_overlay();
        if self.settings_open {
            if !overlay_open
                && input
                    .pressed_keys()
                    .any(|e| e.key == key::ESCAPE || (primary && e.key == key::char(',')))
            {
                self.settings_open = false;
            }
            return;
        }

        // Wheel scroll over the editor viewport scrolls the document; over the
        // notes panel the wheel belongs to `portico-ui`'s scroll widget.
        if !overlay_open && self.open.is_some() {
            if self.point_in_editor(self.cursor.0, self.cursor.1) {
                let (_, scroll_px_y) = input.scroll_pixels();
                let (_, scroll_y) = input.scroll();
                if let Some(open) = self.open.as_mut() {
                    if scroll_px_y != 0.0 {
                        open.view.scroll_by(scroll_px_y);
                    }
                    if scroll_y != 0.0 {
                        open.view.scroll_by(scroll_y * WHEEL_LINE_PX);
                    }
                }
            }
            let has_preedit = self
                .open
                .as_ref()
                .is_some_and(|o| o.view.preedit().is_some());
            if !has_preedit && input.preedit().is_none() {
                self.consume_mouse(input, primary);
                // Wayland delivers primary selection text to the same queue
                // without an explicit request. Bind it to this user action.
                #[cfg(target_os = "linux")]
                if input.mouse_pressed(MouseButton::Middle)
                    && self.point_in_editor(self.cursor.0, self.cursor.1)
                    && self.editor_owns_input()
                {
                    self.expect_primary_selection();
                }
            }
        }

        // The native search field owns text, IME and editing shortcuts while focused.
        if overlay_open {
            return;
        }
        if self.search_focused {
            if input.preedit().is_none() && input.pressed_keys().any(|ev| ev.key == key::ESCAPE) {
                self.sidebar = Sidebar::Notes;
                self.search_focused = false;
                if self.open.is_some() {
                    frame.focus("editor-viewport");
                }
                return;
            }
            if primary && input.preedit().is_none() {
                for ev in input.pressed_keys() {
                    self.global_shortcut(ev.key);
                }
            }
            return;
        }
        if self.open.is_none() {
            if primary {
                for ev in input.pressed_keys() {
                    self.global_shortcut(ev.key);
                }
            }
            return;
        }

        let was_composing = self
            .open
            .as_ref()
            .is_some_and(|o| o.view.preedit().is_some());
        let composing = was_composing || input.preedit().is_some();
        let text = input::committed_text(input, composing);
        if !text.is_empty() {
            if was_composing {
                if let Some(open) = self.open.as_mut() {
                    open.history.break_coalesce();
                }
            }
            self.apply_command(Command::InsertText { text });
            if was_composing {
                if let Some(open) = self.open.as_mut() {
                    open.history.break_coalesce();
                }
            }
        }
        // IME preedit is painted by the editor view; nothing to commit here.
        let new_preedit = input.preedit().map(|(s, c)| (s.to_string(), c));
        if let Some(open) = self.open.as_mut() {
            if open.view.preedit() != new_preedit.as_ref() {
                open.view.set_preedit(new_preedit);
            }
        }

        // Keys. `portico-ui` does not filter key events while an IME
        // composition is active, so swallow them here: Return,
        // Backspace and the arrows belong to the IME's candidate
        // window. Only Escape passes through (it cancels the
        // preedit). Committed text still arrives via `input.text()`.

        let shift = m & mods::SHIFT != 0;
        let alt = m & mods::ALT != 0;
        for ev in input.pressed_keys() {
            if composing && ev.key != key::ESCAPE {
                continue;
            }
            let before = self
                .open
                .as_ref()
                .map(|o| (o.editor.doc().revision, o.editor.selection()));
            self.handle_key(frame, conv, ev.key, primary, shift, alt);
            if !self.editor_owns_input() {
                self.cancel_paste();
                break;
            }
            // A second event can move back to the same caret within a frame.
            if let (Some((revision, sel)), Some(open)) = (before, self.open.as_mut()) {
                let edited = revision != open.editor.doc().revision;
                if !edited && sel != open.editor.selection() {
                    open.history.break_coalesce();
                }
                if edited || sel != open.editor.selection() {
                    self.cancel_paste();
                }
            }
        }
    }

    fn global_shortcut(&mut self, key_code: i32) -> bool {
        if key_code == key::char(',') {
            self.settings_open = true;
            return true;
        }
        if key_code == key::char('f') {
            self.sidebar = Sidebar::Search;
            self.focus_search = true;
            self.sidebar_open = true;
            return true;
        }
        if key_code == key::char('k') {
            self.toggle_palette();
            return true;
        }
        if key_code == key::char('s') {
            self.save_now();
            return true;
        }
        // Ctrl+L / Cmd+L toggles light/dark.
        if key_code == key::char('l') {
            self.toggle_theme();
            return true;
        }
        // Ctrl+\ / Cmd+\ toggles the notes sidebar for focus writing.
        if key_code == key::char('\\') {
            self.toggle_sidebar();
            return true;
        }
        // Ctrl+= / Ctrl+- adjusts editor body font size.
        if key_code == key::char('=') || key_code == key::char('+') {
            self.adjust_font_size(1.0);
            return true;
        }
        if key_code == key::char('-') {
            self.adjust_font_size(-1.0);
            return true;
        }
        if key_code == key::char('n') {
            self.new_document();
            return true;
        }
        false
    }

    fn handle_key(
        &mut self,
        frame: &mut Frame,
        conv: KeyConvention,
        key_code: i32,
        primary: bool,
        shift: bool,
        alt: bool,
    ) {
        // Vertical motion keeps a goal column; anything else resets it.
        if key_code != key::UP && key_code != key::DOWN {
            if let Some(open) = self.open.as_mut() {
                open.goal_column = None;
            }
        }

        if primary && self.global_shortcut(key_code) {
            return;
        }
        if self.open.is_none() {
            return;
        }
        let word_mod = if conv == KeyConvention::Mac {
            alt
        } else {
            primary
        };
        // Ctrl+Z undo; Ctrl+Shift+Z or Ctrl+Y redo. The shift case must be
        // decided inside the `z` arm: testing `primary && key == z` alone
        // first would swallow Ctrl+Shift+Z and undo instead of redo.
        if primary && key_code == key::char('z') {
            if shift {
                self.redo();
            } else {
                self.undo();
            }
            return;
        }
        if primary && key_code == key::char('y') {
            self.redo();
            return;
        }
        if let Some(command) = input::edit_command(
            key_code,
            primary,
            shift,
            word_mod,
            self.settings.continue_markers,
        ) {
            self.apply_command(command);
            return;
        }
        if primary && key_code == key::char('a') {
            self.move_home_end(true, true, false);
            self.move_home_end(false, true, true);
            return;
        }
        if primary && key_code == key::char('c') {
            self.copy_selection(frame, false);
            return;
        }
        if primary && key_code == key::char('x') {
            self.copy_selection(frame, true);
            return;
        }
        if primary && key_code == key::char('v') {
            self.request_paste(frame);
            return;
        }
        if primary && shift && key_code == key::char('m') {
            self.insert_image_pick();
            return;
        }

        match key_code {
            key::LEFT => self.move_focus(Dir::Left, shift, word_mod),
            key::RIGHT => self.move_focus(Dir::Right, shift, word_mod),
            key::UP => self.move_vertical(true, shift),
            key::DOWN => self.move_vertical(false, shift),
            key::HOME => self.move_home_end(true, primary, shift),
            key::END => self.move_home_end(false, primary, shift),
            key::ESCAPE => {
                if let Some(open) = self.open.as_mut() {
                    open.view.set_preedit(None);
                }
            }
            _ => {}
        }
    }

    /// Set the caret, or extend the selection from the existing anchor.
    fn set_caret(&mut self, pos: terse_editor::editor::Position, extend: bool) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if extend {
            let anchor = open.editor.selection().anchor;
            open.editor.set_selection(Selection { anchor, focus: pos });
        } else {
            open.editor.set_selection(Selection::caret(pos));
        }
        open.view.reset_blink();
    }

    /// The goal survives a short row and consecutive Shift+Up/Down presses.
    fn move_vertical(&mut self, up: bool, extend: bool) {
        let engine = self.engine.as_ref();
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if let Some((pos, goal, upstream)) = open.view.visual_vertical(
            engine,
            open.editor.doc(),
            open.editor.caret(),
            up,
            open.goal_column,
        ) {
            open.view.set_upstream(upstream);
            open.goal_column = Some(goal);
            self.set_caret(pos, extend);
        }
    }

    /// Home/End move to the visual line's edges; with Ctrl, to the
    /// document's edges.
    fn move_home_end(&mut self, to_start: bool, doc_edge: bool, extend: bool) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if doc_edge {
            open.view.set_upstream(false);
            open.editor.move_document_edge(to_start);
            let focus = open.editor.caret();
            self.set_caret(focus, extend);
            return;
        }
        let caret = open.editor.caret();
        match open.view.visual_line_range(open.editor.doc(), caret) {
            Some((lo, hi)) => {
                open.view.set_upstream(!to_start);
                let off = if to_start { lo } else { hi };
                self.set_caret(
                    terse_editor::editor::Position::new(caret.block, off),
                    extend,
                );
            }
            None => {
                open.editor.move_line_end(to_start);
                if !extend {
                    open.editor.collapse();
                }
                open.view.reset_blink();
            }
        }
    }

    /// A native control over the last solved layout. Keep hover out of the
    /// document display-list signature and hide it during selection and IME.
    pub fn hovered_code_action(&self) -> Option<(BlockId, Rect)> {
        let open = self.open.as_ref()?;
        let (x, y) = self.cursor;
        if !self.point_in_editor(x, y)
            || self.palette_open
            || self.confirm_delete.is_some()
            || self.note_menu.is_some()
            || open.drag_anchor.is_some()
            || open.dragging_scrollbar
            || open.view.preedit().is_some()
        {
            return None;
        }
        let origin = self.editor_rect;
        let (id, mut rect) =
            open.view
                .code_action(self.engine.as_ref()?, x - origin.x, y - origin.y)?;
        rect.x += origin.x;
        rect.y += origin.y;
        Some((id, rect))
    }

    pub fn code_at_caret(&self) -> Option<BlockId> {
        let editor = &self.open.as_ref()?.editor;
        let id = editor.caret().block;
        self.code_body(id).map(|_| id)
    }

    fn code_body(&self, id: BlockId) -> Option<&str> {
        let block = self.open.as_ref()?.editor.doc().get(id)?;
        block.shape().code_body(&block.text)
    }

    pub fn copy_code(&mut self, frame: &mut Frame, id: BlockId) {
        if let Some(text) = self.code_body(id) {
            frame.copy(text);
            self.set_notice("Code copied");
        }
    }

    /// Mouse interaction over the document canvas: clickable checkboxes,
    /// `Ctrl/Cmd+Click` links, draggable scrollbar, click to place the caret,
    /// drag to select (with edge auto-scroll), double-click for word,
    /// triple-click for block.
    fn consume_mouse(&mut self, input: &Input, primary: bool) {
        let (cx, cy) = self.cursor;
        let pressed = input.mouse_pressed(MouseButton::Left);
        let down = input.mouse_down(MouseButton::Left);
        let released = input.mouse_released(MouseButton::Left);
        let origin = self.editor_rect;
        let lx = cx - origin.x;
        let ly = cy - origin.y;

        if self
            .hovered_code_action()
            .is_some_and(|(_, r)| cx >= r.x && cx < r.x + r.w && cy >= r.y && cy < r.y + r.h)
        {
            self.editor_cursor = CursorHint::Pointer;
            return;
        }

        self.editor_cursor = if self.point_in_editor(cx, cy) {
            let over_interactive = self.open.as_ref().is_some_and(|open| {
                open.dragging_scrollbar
                    || open.view.hit_scrollbar(lx, ly, origin.w, origin.h)
                    || open.view.hit_checkbox(lx, ly).is_some()
                    || (primary
                        && self.engine.as_ref().is_some_and(|eng| {
                            open.view.hit_link(eng, open.editor.doc(), lx, ly).is_some()
                        }))
            });
            if over_interactive {
                CursorHint::Pointer
            } else {
                CursorHint::Text
            }
        } else {
            CursorHint::Text
        };

        if pressed {
            if !self.point_in_editor(cx, cy) {
                return;
            }
            if let Some(open) = self.open.as_mut() {
                open.goal_column = None;
                open.history.break_coalesce();
                if open.view.hit_scrollbar(lx, ly, origin.w, origin.h) {
                    open.dragging_scrollbar = true;
                    open.view.scroll_to_track_y(ly, origin.h);
                    return;
                }
            }
            if let Some(block_id) = self.open.as_ref().and_then(|o| o.view.hit_checkbox(lx, ly)) {
                self.apply_command(Command::ToggleTask { id: block_id });
                return;
            }
            if primary {
                let link_url = self.engine.as_ref().and_then(|eng| {
                    let open = self.open.as_ref()?;
                    open.view.hit_link(eng, open.editor.doc(), lx, ly)
                });
                if let Some(url) = link_url {
                    if let Err(err) = open_external_url(&url) {
                        self.set_notice(err);
                    }
                    return;
                }
            }
            let Some(pos) = self.hit_at(lx, ly) else {
                return;
            };
            let Some(open) = self.open.as_mut() else {
                return;
            };
            let now = Instant::now();
            let repeated = open.last_click.is_some_and(|(t, p)| {
                now.duration_since(t) < Duration::from_millis(500) && p == pos
            });
            open.click_count = if repeated {
                (open.click_count % 3) + 1
            } else {
                1
            };
            open.last_click = Some((now, pos));
            let shift = input.mods() & mods::SHIFT != 0;
            match open.click_count {
                1 => {
                    if shift {
                        let anchor = open.editor.selection().anchor;
                        open.editor.set_selection(Selection { anchor, focus: pos });
                        open.drag_anchor = Some(anchor);
                    } else {
                        open.editor.set_selection(Selection::caret(pos));
                        open.drag_anchor = Some(pos);
                    }
                }
                2 => {
                    if let Some(b) = open.editor.doc().get(pos.block) {
                        let (s, e) = terse_editor::editor::word_range(&b.text, pos.offset);
                        open.editor.set_selection(Selection {
                            anchor: terse_editor::editor::Position::new(pos.block, s),
                            focus: terse_editor::editor::Position::new(pos.block, e),
                        });
                    }
                    open.drag_anchor = None;
                }
                _ => {
                    if let Some(b) = open.editor.doc().get(pos.block) {
                        open.editor.set_selection(Selection {
                            anchor: terse_editor::editor::Position::new(pos.block, 0),
                            focus: terse_editor::editor::Position::new(pos.block, b.text.len()),
                        });
                    }
                    open.drag_anchor = None;
                }
            }
            open.view.reset_blink();
        } else if down {
            if self.open.as_ref().is_some_and(|o| o.dragging_scrollbar) {
                if let Some(open) = self.open.as_mut() {
                    open.view.scroll_to_track_y(ly, origin.h);
                }
                return;
            }
            let anchor = self.open.as_ref().and_then(|o| o.drag_anchor);
            if let Some(anchor) = anchor {
                if origin.h > 0.0 {
                    if cy < origin.y {
                        if let Some(open) = self.open.as_mut() {
                            open.view
                                .scroll_by_clamped((cy - origin.y).max(-48.0) * 0.35);
                        }
                        Application::request_frame();
                    } else if cy > origin.y + origin.h {
                        if let Some(open) = self.open.as_mut() {
                            open.view
                                .scroll_by_clamped((cy - (origin.y + origin.h)).min(48.0) * 0.35);
                        }
                        Application::request_frame();
                    }
                }
                if let Some(focus) = self.hit_at(lx, ly) {
                    if let Some(open) = self.open.as_mut() {
                        if focus != open.editor.selection().focus {
                            open.editor.set_selection(Selection { anchor, focus });
                            open.view.reset_blink();
                        }
                    }
                }
            }
        } else if released {
            if let Some(open) = self.open.as_mut() {
                open.drag_anchor = None;
                open.dragging_scrollbar = false;
            }
        }
    }

    /// Hit-test a viewport-space point through the last painted layout.
    fn hit_at(&mut self, x: f32, y: f32) -> Option<terse_editor::editor::Position> {
        let engine = self.engine.as_ref()?;
        let open = self.open.as_mut()?;
        let (pos, upstream) = open.view.hit_test(engine, open.editor.doc(), x, y)?;
        open.view.set_upstream(upstream);
        Some(pos)
    }

    fn move_focus(&mut self, dir: Dir, extend: bool, word: bool) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.view.set_upstream(dir == Dir::Left);
        if !extend && !open.editor.selection().is_caret() && !word {
            let (start, end) = open.editor.selection().ordered(open.editor.doc());
            self.set_caret(if dir == Dir::Left { start } else { end }, false);
            return;
        }
        if word {
            open.editor.move_word(dir);
        } else {
            open.editor.move_focus(dir);
        }
        if !extend {
            open.editor.collapse();
        }
        open.view.reset_blink();
    }

    // ------------------------------------------------------------------
    // Editing + history
    // ------------------------------------------------------------------

    fn apply_command(&mut self, cmd: Command) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        // SetSelection is caret-only movement; not pushed as doc-mutating tx.
        if let Command::SetSelection { sel } = &cmd {
            open.view.set_upstream(false);
            open.editor.set_selection(*sel);
            open.view.reset_blink();
            open.goal_column = None;
            return;
        }
        let rev_before = open.editor.doc().revision;
        let tx = match Transaction::apply(&mut open.editor, cmd) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("edit rejected: {e:?}");
                return;
            }
        };
        if tx.after_doc.revision == rev_before {
            // A no-op has no history entry and never schedules a save.
            return;
        }
        open.history.push(tx);
        open.mark_dirty();
    }

    fn undo(&mut self) {
        self.replay(History::undo);
    }

    fn redo(&mut self) {
        self.replay(History::redo);
    }

    fn replay(&mut self, step: fn(&mut History) -> Option<(Doc, Selection)>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if let Some((doc, sel)) = step(&mut open.history) {
            *open.editor.doc_mut() = doc;
            open.editor.set_selection(sel);
            open.view.set_upstream(false);
            open.mark_dirty();
        }
    }

    /// Recount only after a document change, never on caret or wheel frames.
    pub fn note_counts(&mut self) -> Option<(usize, usize)> {
        self.open.as_mut().map(OpenDocument::note_counts)
    }

    // ------------------------------------------------------------------
    // Document lifecycle
    // ------------------------------------------------------------------

    fn install_document(&mut self, doc: Doc) {
        self.cancel_paste();
        self.open = Some(OpenDocument::new(doc));
        self.cached_editor_dl = None;
        self.editor_dl_signature = None;
        self.image_cache.clear_failures();
    }

    fn close_document(&mut self) {
        self.cancel_paste();
        self.open = None;
        self.cached_editor_dl = None;
        self.editor_dl_signature = None;
        self.editor_rect = Rect::ZERO;
        self.image_cache.clear_failures();
    }

    pub fn new_document(&mut self) {
        // Flush the current doc first; if it can't be saved the buffer is
        // still authoritative — stay put instead of dropping the edits.
        if let Err(e) = self.flush_if_dirty() {
            self.set_notice(format!("Couldn't save current note — staying here. {e}"));
            return;
        }
        match self.store.create_document() {
            Ok(id) => match self.store.load_active_document(id) {
                Ok(Some(doc)) => {
                    self.install_document(doc);
                    self.sidebar = Sidebar::Notes;
                    self.search_buf.set("");
                    self.search_hits.clear();
                    self.refresh_docs();
                }
                Ok(None) => {
                    log::warn!("new note {} missing right after create", id.0);
                    self.set_notice("Note created but could not be loaded.");
                }
                Err(e) => {
                    log::warn!("could not load new note: {e}");
                    self.set_notice(format!("Note created but could not be opened: {e}"));
                }
            },
            Err(e) => self.set_notice(format!("Could not create note: {e}")),
        }
    }

    pub fn open_document(&mut self, id: DocId) {
        // Same guard as new_document: never swap the editor out from under
        // an unsaved buffer.
        if let Err(e) = self.flush_if_dirty() {
            self.set_notice(format!("Couldn't save current note — staying here. {e}"));
            return;
        }
        match self.store.load_active_document(id) {
            Ok(Some(doc)) => {
                self.install_document(doc);

                self.refresh_docs();
            }
            Ok(None) => self.set_notice("Note not found."),
            Err(e) => self.set_notice(format!("Could not open note: {e}")),
        }
    }

    pub fn refresh_docs(&mut self) {
        match self.store.list_documents() {
            Ok(docs) => self.docs = docs,
            // Keep the stale list; the next refresh retries.
            Err(e) => log::warn!("could not list documents: {e}"),
        }
        match self.store.list_trashed() {
            Ok(t) => self.trashed = t,
            Err(e) => log::warn!("could not list trashed documents: {e}"),
        }
        self.run_search();
    }
    // ------------------------------------------------------------------
    // Note lifecycle: trash / restore / delete forever / export
    // ------------------------------------------------------------------

    /// Move a note to trash (soft delete). Trashing the open note saves its
    /// pending edits and switches to the next active note if one exists, or
    /// closes the editor into the empty workspace state when it was the last
    /// active note.
    pub fn trash_note(&mut self, id: DocId) {
        enum TrashOutcome {
            Background,
            Replaced(Option<Doc>),
        }
        let outcome = match self.open.as_ref() {
            Some(open) if open.id() == id => self
                .store
                .trash_open_document(open.editor.doc())
                .map(TrashOutcome::Replaced),
            _ => self
                .store
                .trash_document(id)
                .map(|()| TrashOutcome::Background),
        };
        match outcome {
            Ok(result) => {
                log::info!("trashed document {}", id.0);
                if let TrashOutcome::Replaced(replacement) = result {
                    match replacement {
                        Some(doc) => self.install_document(doc),
                        None => self.close_document(),
                    }
                }
                // Even if the subsequent refresh fails, the old row must
                // never offer to reopen a trashed document for editing.
                self.docs.retain(|d| d.id != id);
                self.refresh_docs();
                self.set_notice("Note moved to trash.");
            }
            Err(e) => self.set_notice(format!("Could not trash note: {e}")),
        }
    }

    /// Restore a trashed note back to active, searchable state.
    ///
    /// If no note is currently open, opens the restored note immediately so
    /// restoring into an empty workspace lands back in the editor without
    /// changing the active sidebar tab.
    pub fn restore_note(&mut self, id: DocId) {
        match self.store.restore_document(id) {
            Ok(()) => {
                if self.open.is_none() {
                    match self.store.load_active_document(id) {
                        Ok(Some(doc)) => self.install_document(doc),
                        Ok(None) => log::warn!("restored note {} could not be loaded", id.0),
                        Err(e) => log::warn!("could not open restored note {}: {e}", id.0),
                    }
                }
                self.refresh_docs();
                self.set_notice("Note restored.");
            }
            Err(e) => self.set_notice(format!("Could not restore note: {e}")),
        }
    }

    /// Execute a confirmed "delete forever". Only trashed notes ever reach
    /// here (the modal is only offered for trashed rows).
    pub fn delete_note_forever(&mut self, id: DocId) {
        match self.store.delete_document_forever(id) {
            Ok(()) => {
                log::info!("permanently deleted document {}", id.0);
                self.refresh_docs();
                self.set_notice("Note deleted permanently.");
            }
            Err(e) => self.set_notice(format!("Could not delete note: {e}")),
        }
    }

    /// Execute a confirmed "empty trash", permanently deleting every trashed
    /// note in one atomic store transaction.
    pub fn empty_trash(&mut self) {
        match self.store.empty_trash() {
            Ok(0) => {
                self.refresh_docs();
            }
            Ok(1) => {
                log::info!("emptied trash (1 document)");
                self.refresh_docs();
                self.set_notice("Trash emptied (1 note deleted).");
            }
            Ok(n) => {
                log::info!("emptied trash ({n} documents)");
                self.refresh_docs();
                self.set_notice(format!("Trash emptied ({n} notes deleted)."));
            }
            Err(e) => self.set_notice(format!("Could not empty trash: {e}")),
        }
    }

    /// Ask the host for a save path and export `id` as Markdown there.
    /// Returns false when the user cancelled the picker.
    pub fn export_note_pick(&mut self, id: DocId) -> bool {
        let title = match self.open.as_ref() {
            Some(open) if open.id() == id => open.editor.doc().title(),
            _ => self
                .docs
                .iter()
                .chain(&self.trashed)
                .find(|d| d.id == id)
                .map(|d| d.title.clone())
                .unwrap_or_default(),
        };
        let title = if title.is_empty() { "untitled" } else { &title };
        let default_name = format!("{}.md", export_file_stem(title));
        match portico_window::FileDialog::new()
            .title("Export note as Markdown")
            .filter(FileFilter {
                name: Some("Markdown"),
                pattern: "*.md;*.markdown",
            })
            .pick_save_path(Some(&default_name))
        {
            Ok(uri) => {
                // file:// URI → local path; the picker already ensured a
                // user-chosen destination, so an unmappable URI is the only
                // failure and it surfaces as a notice.
                match portico_window::file_uri_to_path(&uri) {
                    Some(path) => {
                        self.pending = Pending::Export {
                            id,
                            path: path.into(),
                        };
                        true
                    }
                    None => {
                        self.set_notice("Could not turn that location into a file path.");
                        false
                    }
                }
            }
            Err(PickError::Cancelled) => false,
            Err(e) => {
                self.set_notice(format!("Export picker unavailable: {e}"));
                false
            }
        }
    }

    /// Open a native file picker to ingest a local image into the blob store
    /// and insert `![name](blob://<hash>)` at the caret (`Ctrl+Shift+M`).
    pub fn insert_image_pick(&mut self) -> bool {
        if self.open.is_none() {
            return false;
        }
        match portico_window::FileDialog::new()
            .title("Insert image")
            .filter(FileFilter {
                name: Some("Images"),
                pattern: "*.png;*.jpg;*.jpeg;*.gif;*.webp;*.bmp;*.svg",
            })
            .pick_path()
        {
            Ok(uri) => match portico_window::file_uri_to_path(&uri) {
                Some(path) => {
                    self.pending = Pending::InsertImage { path: path.into() };
                    true
                }
                None => {
                    self.set_notice("Could not turn that location into a file path.");
                    false
                }
            },
            Err(PickError::Cancelled) => false,
            Err(e) => {
                self.set_notice(format!("Image picker unavailable: {e}"));
                false
            }
        }
    }

    // ------------------------------------------------------------------
    // Persistence / autosave
    // ------------------------------------------------------------------

    fn autosave_remaining(&self) -> Option<Duration> {
        self.open
            .as_ref()
            .and_then(OpenDocument::autosave_remaining)
    }

    fn maybe_autosave(&mut self) {
        if self.autosave_remaining() == Some(Duration::ZERO) {
            self.save_now();
        }
    }

    pub fn save_now(&mut self) {
        let _ = self.try_save();
    }

    /// Persist the current buffer. On success the state becomes `Saved`;
    /// on failure `Error`, and the message is returned so callers deciding
    /// whether the buffer may be dropped can refuse (it never may).
    fn try_save(&mut self) -> Result<(), String> {
        let (was_error, result) = {
            let Some(open) = self.open.as_mut() else {
                return Ok(());
            };
            let was_error = open.save_state == SaveState::Error;
            open.save_state = SaveState::Saving;
            open.last_save_attempt = None;
            let result = self.store.save_document(open.editor.doc());
            match &result {
                Ok(receipt) => {
                    open.editor.doc_mut().mark_persisted(receipt.version());
                    open.history.mark_persisted(receipt.version());
                    open.dirty_since = None;
                    open.last_edit_at = None;
                    open.save_state = SaveState::Saved;
                }
                Err(e) => {
                    // A stale draft cannot become current just by waiting. Keep it
                    // available for export and explicit retries without a timer loop.
                    open.last_save_attempt = e.is_transient().then(Instant::now);
                    open.save_state = SaveState::Error;
                }
            }
            (was_error, result)
        };
        match result {
            Ok(_) => {
                if was_error {
                    // Replace the stale "Save failed" notice left by the
                    // previous attempt.
                    self.set_notice("Saved again.");
                }
                self.refresh_docs();
                Ok(())
            }
            Err(e) => {
                log::error!("save failed: {e}");
                self.set_error_notice(format!("Save failed — your edit is kept. {e}"));
                Err(e.to_string())
            }
        }
    }

    /// Save now if there is anything unsaved — `Modified`, or `Error` from
    /// a previous failed attempt. `Ok(())` means the buffer is durable (or
    /// was already clean); `Err` means it is still unsaved and the caller
    /// must not drop it.
    fn flush_if_dirty(&mut self) -> Result<(), String> {
        if matches!(
            self.save_state(),
            Some(SaveState::Modified | SaveState::Error)
        ) {
            self.try_save()
        } else {
            Ok(())
        }
    }

    fn finish_saving(&mut self) -> Result<(), String> {
        let Err(save_error) = self.flush_if_dirty() else {
            return Ok(());
        };
        let Some(open) = self.open.as_ref() else {
            return Ok(());
        };
        let recovery =
            write_recovery_copy(&self.store, open.editor.doc(), &recovery_dirs(&self.store));
        let report = match recovery {
            Ok(path) => format!("recovery copy written to {}", path.display()),
            Err(error) => format!("recovery copy FAILED ({error})"),
        };
        Err(format!(
            "Could not save before exit ({save_error}). {report}"
        ))
    }

    // ------------------------------------------------------------------
    // Status-bar notice
    // ------------------------------------------------------------------

    /// Surface a transient status-bar message (expires after NOTICE_TTL) and
    /// queue a polite live-region announcement for assistive technology.
    fn set_notice(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        self.pending_announcement = Some((text.clone(), AnnouncementPriority::Polite));
        self.notice = Some(text);
        self.notice_at = Some(Instant::now());
    }

    /// Surface an error status-bar message with an assertive live-region
    /// announcement.
    fn set_error_notice(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        self.pending_announcement = Some((text.clone(), AnnouncementPriority::Assertive));
        self.notice = Some(text);
        self.notice_at = Some(Instant::now());
    }

    /// Drain any pending live-region announcement for `Frame::announce`.
    pub fn take_announcement(&mut self) -> Option<(String, AnnouncementPriority)> {
        self.pending_announcement.take()
    }

    /// Clear the notice once it has been shown long enough.
    fn expire_notice(&mut self) {
        if self.notice_at.is_some_and(|t| t.elapsed() >= NOTICE_TTL) {
            self.notice = None;
            self.notice_at = None;
        }
    }

    // ------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------

    pub fn run_search(&mut self) {
        match self.store.search_documents(&self.search_buf.as_str()) {
            Ok(hits) => self.search_hits = hits,
            Err(e) => {
                self.search_hits.clear();
                log::warn!("search error: {e}");
            }
        }
    }

    // ------------------------------------------------------------------
    // Pending async IO (file picker results)
    // ------------------------------------------------------------------

    fn apply_pending(&mut self) {
        let pending = std::mem::replace(&mut self.pending, Pending::None);
        match pending {
            Pending::None => {}
            Pending::Export { id, path } => {
                // The current buffer includes edits made since the last
                // save, including a draft the user is trying to rescue.
                let document = match self.open.as_ref() {
                    Some(open) if open.id() == id => Ok(Some(open.editor.doc().clone())),
                    _ => self.store.load_document(id),
                };
                match document {
                    Ok(Some(doc)) => {
                        match media::export_markdown_with_assets(&self.store, &doc, &path) {
                            Ok(0) => self.set_notice(format!("Exported to {}", path.display())),
                            Ok(n) => self.set_notice(format!(
                                "Exported to {} (+{n} asset{})",
                                path.display(),
                                if n == 1 { "" } else { "s" }
                            )),
                            Err(e) => self.set_notice(e),
                        }
                    }
                    Ok(None) => self.set_notice("Note not found."),
                    Err(e) => self.set_notice(format!("Could not load note for export: {e}")),
                }
            }
            Pending::InsertImage { path } => {
                if self.open.is_none() {
                    return;
                }
                self.insert_image(media::ingest_image_file(&self.store, &path));
            }
        }
    }

    // ------------------------------------------------------------------
    // Paint
    // ------------------------------------------------------------------

    /// The caret this frame paints, or `None` while the blink phase is off
    /// or no document is open.
    ///
    /// One function so the painted pixels and the repaint signature cannot
    /// disagree: `canvas_signature` hashes exactly this value.
    fn canvas_caret(&self) -> Option<terse_editor::editor::Position> {
        let open = self.open.as_ref()?;
        if !self.editor_owns_input() {
            return None;
        }
        // Always pass the caret while composing: the preedit is painted at the
        // caret position and would otherwise disappear mid-composition.
        if !self.settings.blink_caret || open.view.caret_visible() || open.view.preedit().is_some()
        {
            Some(open.editor.caret())
        } else {
            None
        }
    }

    /// Fingerprint of every input the canvas paint depends on.
    ///
    /// The repaint decision compares this against [`Self::painted_signature`].
    /// Deriving the answer beats maintaining a `dirty` boolean at every
    /// mutation site: a flag is a promise each call site has to keep, and the
    /// site that forgets it drops a frame the user asked for. That is not
    /// hypothetical — typing reaches the document through `apply_command`,
    /// `undo`, `redo` and the paste drain, and a flag marked at only some of
    /// them leaves the screen stale until the next unrelated event.
    ///
    /// Every term is an input the painter is handed: the document revision
    /// (text, spans, block kinds), the selection and caret, the scroll offset,
    /// the IME preedit, the viewport geometry and the palette.
    #[cfg(test)]
    fn canvas_signature(&self) -> Option<u64> {
        self.editor_signature(self.display_size.0, self.display_size.1, 1.0)
    }

    fn editor_signature(&self, viewport_w: f32, viewport_h: f32, scale: f32) -> Option<u64> {
        let open = self.open.as_ref()?;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |bytes: &[u8]| {
            for b in bytes {
                h ^= *b as u64;
                h = h.wrapping_mul(0x1000_0000_01b3);
            }
        };
        let selection = open.editor.selection();
        mix(&open.editor.doc().id.0.to_le_bytes());
        mix(&[open.view.upstream() as u8]);
        mix(&open.editor.doc().revision.to_le_bytes());
        mix(&selection.anchor.block.0.to_le_bytes());
        mix(&(selection.anchor.offset as u64).to_le_bytes());
        mix(&selection.focus.block.0.to_le_bytes());
        mix(&(selection.focus.offset as u64).to_le_bytes());
        match self.canvas_caret() {
            Some(p) => {
                mix(&[1]);
                mix(&p.block.0.to_le_bytes());
                mix(&(p.offset as u64).to_le_bytes());
            }
            None => mix(&[0]),
        }
        mix(&open.view.scroll_offset().to_bits().to_le_bytes());
        if let Some((text, cursor)) = open.view.preedit() {
            mix(&[2]);
            mix(&(*cursor as u64).to_le_bytes());
            mix(text.as_bytes());
        }
        mix(&viewport_w.to_bits().to_le_bytes());
        mix(&viewport_h.to_bits().to_le_bytes());
        mix(&scale.to_bits().to_le_bytes());
        mix(&self.settings.font_size.to_bits().to_le_bytes());
        mix(&[self.settings.body_font as u8]);
        mix(&self.settings.line_height.to_bits().to_le_bytes());
        mix(&[
            u8::from(self.settings.wide_page),
            u8::from(self.settings.compact_headings),
            u8::from(self.settings.accent_quotes),
            u8::from(self.settings.code_background),
        ]);
        mix(&self.image_cache.generation().to_le_bytes());
        mix(&[u8::from(self.dark)]);
        Some(h)
    }

    /// Phase 1 (before display-list recording): drain finished background
    /// decodes into GPU textures and propagate newly decoded dimensions so
    /// this frame paints ready images immediately.
    pub fn poll_image_uploads(&mut self) {
        let uploaded = self.image_cache.poll_uploads(self.gfx_device.as_ref());
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if uploaded {
            open.view.invalidate_image_window();
            for hash in open.view.image_window() {
                if let Some(dims) = self.image_cache.dims_of(&hash) {
                    open.view.set_image_dims(hash, dims);
                }
            }
        }
    }

    /// Phase 2 (after layout & caret auto-scroll): fetch lightweight SQLite
    /// metadata dimensions on document change and enqueue decodes strictly for
    /// images inside the live viewport + prefetch window (`[INV-APP-06]`).
    pub fn schedule_viewport_images(&mut self) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let rev = open.editor.doc().revision;
        let generation = self.image_cache.generation();
        let mut dims_updated = false;
        if open.last_blob_scan != Some(rev) {
            open.last_blob_scan = Some(rev);
            for hash in terse_store::blobs::extract_doc_blob_refs(open.editor.doc()) {
                if let Some(dims) = self.image_cache.query_dims(&self.store, &hash) {
                    dims_updated |= open.view.set_image_dims(hash, dims);
                }
            }
        }

        if let Some(window) = open.view.take_changed_image_window() {
            self.image_cache.set_active_window(window.iter().cloned());
            for hash in window {
                self.image_cache.request(&self.store, &hash);
                if let Some(dims) = self.image_cache.dims_of(&hash) {
                    dims_updated |= open.view.set_image_dims(hash, dims);
                }
            }
        }

        if dims_updated || self.image_cache.generation() != generation {
            // Metadata and synchronous failures arrive after painting. No
            // worker will wake an idle editor to replace these placeholders.
            self.editor_dl_signature = None;
            Application::request_frame();
        }
    }

    /// Ensure `cached_editor_dl` reflects the current document, selection,
    /// caret, scroll, theme, scale, and viewport bounds (Optics ADR-0181).
    ///
    /// When the derived input fingerprint matches `editor_dl_signature`, this
    /// is an O(1) cache hit: no encoding runs and `editor_dl_revision` stays
    /// unchanged so `portico-ui` skips editor repainting completely.
    pub fn ensure_editor_display_list(&mut self, viewport_w: f32, viewport_h: f32, scale: f32) {
        let scale = scale.max(0.1);
        let viewport_w = viewport_w.max(1.0);
        let viewport_h = viewport_h.max(1.0);
        let Some(sig) = self.editor_signature(viewport_w, viewport_h, scale) else {
            return;
        };
        if self.editor_dl_signature == Some(sig) && self.cached_editor_dl.is_some() {
            return;
        }

        let theme = self.render_theme();
        let caret = self.canvas_caret();
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        let Some(open) = self.open.as_mut() else {
            return;
        };
        engine.set_scale(scale);
        use terse_render::text::Family;
        use terse_store::settings::BodyFont;
        engine.set_default_family(match self.settings.body_font {
            BodyFont::Sans => Family::OPTICS_TEXT_FAMILY_SANS,
            BodyFont::Serif => Family::OPTICS_TEXT_FAMILY_SERIF,
            BodyFont::Mono => Family::OPTICS_TEXT_FAMILY_MONO,
        });
        open.view.configure(self.settings);

        let Ok(mut encoder) = optics_gfx::Encoder::new() else {
            return;
        };

        let selection = open.editor.selection();
        let preedit: Option<(String, u32)> = open.view.preedit().map(|(t, c)| (t.clone(), *c));
        let preedit_ref = preedit.as_ref().map(|(t, c)| (t.as_str(), *c));

        // Pure local logical coordinates (0, 0, viewport_w, viewport_h):
        // portico-ui applies origin translation, viewport clipping, and HiDPI scale.
        // Bracket in an `optics-text` upload batch (Optics ADR-0193) so all glyph
        // rasterisations for this frame coalesce into a single per-page GPU upload.
        engine.batch(|| {
            open.view.paint_with_images(
                &mut encoder,
                engine,
                theme.doc,
                open.editor.doc(),
                caret,
                selection,
                preedit_ref,
                viewport_w,
                viewport_h,
                Some(&mut self.image_cache),
            )
        });

        if let Ok(dl) = encoder.finish() {
            self.cached_editor_dl = Some(dl);
            self.editor_dl_signature = self.editor_signature(viewport_w, viewport_h, scale);
            self.editor_dl_revision = self.editor_dl_revision.wrapping_add(1).max(1);
        }
    }

    // ------------------------------------------------------------------
    // Helpers used by chrome
    // ------------------------------------------------------------------

    /// Earliest deadline (in ms) when the app next needs a frame even without
    /// user input: caret blink phase flip, debounced autosave, save retry, or
    /// transient notice expiry (Optics ADR-0178).
    fn next_wake_ms(&self, overlay_open: bool) -> Option<u32> {
        let mut earliest: Option<u32> = None;
        let mut arm = |ms: u32| {
            let ms = ms.max(1);
            earliest = Some(earliest.map_or(ms, |cur| cur.min(ms)));
        };

        if let Some(open) = self.open.as_ref() {
            if self.settings.blink_caret && !overlay_open && self.editor_owns_input() {
                if let Some(blink_ms) = open.view.next_blink_ms() {
                    arm(blink_ms);
                }
            }
        }
        if let Some(paste) = &self.pending_paste {
            arm(paste.remaining().as_millis() as u32);
        }
        if let Some(rem) = self.autosave_remaining() {
            arm(rem.as_millis().min(u32::MAX as u128) as u32);
        }
        if let Some(t) = self.notice_at {
            let rem = NOTICE_TTL.saturating_sub(t.elapsed());
            arm(rem.as_millis().min(u32::MAX as u128) as u32);
        }
        earliest
    }

    /// Toggle the command palette overlay (`Ctrl+K` / `Cmd+K`).
    pub fn toggle_palette(&mut self) {
        self.palette_open = !self.palette_open;
        if self.palette_open {
            self.palette_query.set("");
        }
    }

    /// Follow live OS light/dark transitions reported by `portico-app` when
    /// `ThemeMode::Auto` is active (O(1) field read, zero platform polling).
    fn sync_system_theme(&mut self) {
        let os_dark = Application::prefers_dark();
        if self.last_os_dark.replace(os_dark) == Some(!os_dark)
            && self.settings.theme_mode == ThemeMode::Auto
        {
            self.dark = os_dark;
            self.editor_dl_signature = None;
        }
    }

    /// Toggle light / dark theme mode and persist.
    pub fn toggle_theme(&mut self) {
        let mut settings = self.settings;
        settings.theme_mode = if self.dark {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        self.set_settings(settings);
    }

    /// Toggle the Editor notes sidebar for focus writing.
    pub fn toggle_sidebar(&mut self) {
        self.sidebar_open = !self.sidebar_open;
    }

    /// Step the persisted editor body font size up or down.
    pub fn adjust_font_size(&mut self, delta: f32) {
        let mut settings = self.settings;
        settings.font_size += delta;
        self.set_settings(settings);
    }

    /// Only adopt the new preferences after the complete settings write commits.
    pub fn set_settings(&mut self, settings: Settings) {
        let settings = settings.clamped();
        if let Err(e) = self.store.save_settings(&settings) {
            log::warn!("settings save failed: {e}");
            self.set_notice(format!("Settings could not be saved: {e}"));
            return;
        }
        self.settings = settings;
        self.editor_dl_signature = None;
        self.dark = settings.theme_mode.resolve(system_dark());
    }

    pub fn render_theme(&self) -> crate::theme::AppTheme {
        if self.dark {
            crate::theme::AppTheme::dark()
        } else {
            crate::theme::AppTheme::light()
        }
    }
}

fn system_dark() -> Option<bool> {
    match portico_window::query_system_color_scheme() {
        ColorScheme::PreferDark => Some(true),
        ColorScheme::PreferLight => Some(false),
        ColorScheme::NoPreference => None,
    }
}

/// Prefer the workspace volume. If it became unwritable, a private per-user
/// directory may still be available. Memory-only stores have no recovery path.
fn recovery_dirs(store: &Store) -> Vec<PathBuf> {
    let Some(parent) = store.database_path().and_then(Path::parent) else {
        return Vec::new();
    };
    let relative = Path::new("recovery").join(store.workspace_id());
    let mut dirs = vec![parent.join(&relative)];
    if let Some(project) = directories::ProjectDirs::from("io", "terse", "Terse") {
        dirs.push(project.data_local_dir().join(relative));
        dirs.dedup();
    }
    dirs
}

/// Surface recovery copies until the user moves or removes them. A conflict
/// must never automatically replace the stored note with the local draft.
fn recovery_notice(dirs: &[PathBuf]) -> Option<String> {
    let found: Vec<_> = dirs
        .iter()
        .filter(|dir| {
            std::fs::read_dir(dir).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|entry| entry.path().join("draft.md").is_file())
            })
        })
        .map(|path| path.display().to_string())
        .collect();
    if found.is_empty() {
        return None;
    }
    let message = format!("Unsaved drafts available in {}", found.join(", "));
    log::warn!("{message}");
    Some(message)
}

/// Write source bytes first so a missing attachment or database failure can
/// never prevent text recovery. Keep each attempt in a new private directory.
fn write_recovery_copy(store: &Store, doc: &Doc, dirs: &[PathBuf]) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("note-{}-v{}-{stamp}", doc.id.0, doc.base_version);
    let mut failures = Vec::new();
    for root in dirs {
        let dir = root.join(&name);
        let draft = dir.join("draft.md");
        let save = || -> std::io::Result<()> {
            std::fs::create_dir_all(root)?;
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&dir)?;
            terse_store::write_atomic(&draft, doc.body_text().as_bytes())?;
            #[cfg(unix)]
            for ancestor in root.ancestors().take(3) {
                std::fs::File::open(if ancestor.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    ancestor
                })?
                .sync_all()?;
            }
            Ok(())
        };
        if let Err(e) = save() {
            failures.push(format!("{} ({e})", draft.display()));
            continue;
        }
        if !terse_store::blobs::extract_doc_blob_refs(doc).is_empty() {
            if let Err(e) = media::export_markdown_with_assets(store, doc, &dir.join("portable.md"))
            {
                log::warn!("recovered text only, could not export all attachments: {e}");
            }
        }
        return Ok(draft);
    }
    if failures.is_empty() {
        return Err("no recovery directory available".into());
    }
    Err(failures.join(", "))
}

/// Use the same policy for frame scheduling and for deciding when to save.
fn autosave_delay(
    state: SaveState,
    since_edit: Option<Duration>,
    dirty_age: Option<Duration>,
    since_attempt: Option<Duration>,
) -> Option<Duration> {
    match state {
        SaveState::Modified => [
            since_edit.map(|d| AUTOSAVE_DELAY.saturating_sub(d)),
            dirty_age.map(|d| MAX_DIRTY_AGE.saturating_sub(d)),
        ]
        .into_iter()
        .flatten()
        .min(),
        SaveState::Error => since_attempt.map(|d| SAVE_RETRY_DELAY.saturating_sub(d)),
        SaveState::Saved | SaveState::Saving => None,
    }
}

/// Turn a note title into a safe default filename stem for the export
/// picker: whitespace and path separators become `-`, and the stem is
/// capped at 48 chars. Kept pure for unit tests.
pub(crate) fn export_file_stem(title: &str) -> String {
    title
        .chars()
        .map(|c| {
            if c.is_whitespace() || c == '/' {
                '-'
            } else {
                c
            }
        })
        .take(48)
        .collect()
}

fn validate_external_url(url: &str) -> Result<&str, String> {
    let trimmed = url.trim();
    if trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("mailto:")
    {
        Ok(trimmed)
    } else {
        Err(format!("Unsupported link scheme: {trimmed}"))
    }
}

fn open_external_url(url: &str) -> Result<(), String> {
    let url = validate_external_url(url)?;
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not open link: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autosave_policy() {
        let recent = Some(Duration::from_millis(10));
        let old = Some(Duration::from_secs(60));
        let due = |state, idle, age, retry| {
            autosave_delay(state, idle, age, retry) == Some(Duration::ZERO)
        };
        assert!(!due(SaveState::Saved, old, old, old));
        assert!(!due(SaveState::Saving, old, old, old));
        assert!(!due(SaveState::Modified, recent, recent, None));
        assert!(!due(SaveState::Modified, None, None, None));
        assert!(due(SaveState::Modified, Some(AUTOSAVE_DELAY), recent, None));
        assert!(due(SaveState::Modified, recent, Some(MAX_DIRTY_AGE), None));
        assert!(!due(SaveState::Error, old, old, recent));
        assert!(!due(SaveState::Error, old, old, None));
        assert!(due(SaveState::Error, None, None, Some(SAVE_RETRY_DELAY)));
    }

    #[test]
    fn export_stem_sanitizes_and_truncates() {
        assert_eq!(export_file_stem("My note"), "My-note");
        assert_eq!(export_file_stem("a/b c"), "a-b-c");
        // 48-char cap counts chars, not bytes.
        let long = "ß".repeat(60);
        assert_eq!(export_file_stem(&long).chars().count(), 48);
        // Multibyte titles are preserved as-is (only separators change).
        assert_eq!(export_file_stem("知识管理 notes"), "知识管理-notes");
        assert_eq!(export_file_stem(""), "");
    }

    impl App {
        fn open_doc(&self) -> &OpenDocument {
            self.open.as_ref().expect("expected an open document")
        }

        fn open_doc_mut(&mut self) -> &mut OpenDocument {
            self.open.as_mut().expect("expected an open document")
        }
    }

    fn empty_test_app() -> App {
        App::new(Store::open_memory().unwrap()).unwrap()
    }

    fn test_app() -> App {
        let mut app = empty_test_app();
        app.new_document();
        app
    }

    #[test]
    fn copy_code_action_uses_the_visible_header_without_moving_the_caret() {
        use portico_app::{HeadlessApp, HeadlessConfig};
        let mut app = test_app();
        let src = "~~~shell\n  echo 你好\n~~~\nAfter";
        app.apply_command(Command::Paste {
            text: src.to_owned(),
        });
        app.settings.blink_caret = false;
        assert_eq!(app.code_at_caret(), None);
        let state = RefCell::new(app);
        let host = HeadlessApp::builder(
            Config::new("Terse").unwrap().size(1080, 720),
            HeadlessConfig::gpu(),
        )
        .on_start(|mut host| {
            let mut app = state.borrow_mut();
            app.engine = Some(TextEngine::new(host.optics_gfx_device()).unwrap());
            app.icons = ChromeIcons::register(host.ui());
            true
        })
        .on_stop(|_| {
            let mut app = state.borrow_mut();
            app.cached_editor_dl = None;
            app.engine = None;
        })
        .start(|f, i| {
            let mut app = state.borrow_mut();
            app.consume_input(f, i);
            chrome::build(f, &mut app);
        });
        let mut host = match host {
            Ok(h) => h,
            Err(err)
                if std::env::var("TERSE_REQUIRE_GRAPHICS_TESTS").as_deref() != Ok("1")
                    && std::env::var_os("OPTICS_TEST_REQUIRE_GPU").is_none() =>
            {
                eprintln!("skipping headless GPU test: {err}");
                return;
            }
            Err(err) => panic!("headless GPU: {err}"),
        };
        host.step_frames(3, 0.016).unwrap();
        let (id, rect) = {
            let mut app = state.borrow_mut();
            let origin = app.editor_rect;
            app.cursor = (origin.x + origin.w * 0.5, origin.y + 50.);
            app.hovered_code_action().expect("hovered code block")
        };
        let caret = state.borrow().open_doc().editor.caret();
        host.click_at(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
            .unwrap();
        host.step_frames(2, 0.016).unwrap();
        {
            let app = state.borrow();
            assert_eq!(app.open_doc().editor.caret(), caret);
            assert_eq!(app.notice.as_deref(), Some("Code copied"));
            assert_eq!(app.code_body(id), Some("  echo 你好"));
            assert_eq!(app.open_doc().editor.doc().body_text(), src);
        }
        // The same action works by keyboard without a pointer on the card.
        {
            let mut app = state.borrow_mut();
            app.notice = None;
            app.set_caret(terse_editor::editor::Position::new(id, 10), false);
            assert_eq!(app.code_at_caret(), Some(id));
        }
        host.press_key(key::char('k'), mods::CTRL).unwrap();
        host.step_frames(2, 0.016).unwrap();
        host.type_text("Copy code").unwrap();
        host.step_frames(2, 0.016).unwrap();
        host.press_key(key::RETURN, 0).unwrap();
        host.step_frames(2, 0.016).unwrap();
        let app = state.borrow();
        assert_eq!(app.notice.as_deref(), Some("Code copied"));
        assert_eq!(app.open_doc().editor.doc().body_text(), src);
    }

    #[test]
    fn empty_workspace_opens_without_creating_a_note() {
        let app = empty_test_app();
        assert!(app.open.is_none());
        assert!(app.current_doc_id().is_none());
        assert!(app.save_state().is_none());
        assert!(app.docs.is_empty());
        assert!(app.store.list_documents().unwrap().is_empty());
        assert!(app.canvas_caret().is_none());
        assert!(app.canvas_signature().is_none());

        // Even a read-only empty workspace opens cleanly because startup
        // never synthesizes a document.
        let store = Store::open_memory().unwrap();
        store
            .conn()
            .execute_batch("PRAGMA query_only = ON")
            .unwrap();
        let ro = App::new(store).unwrap();
        assert!(ro.open.is_none());
        assert!(ro.docs.is_empty());
    }

    #[test]
    fn empty_workspace_has_no_blink_or_autosave_wakeups() {
        let mut app = empty_test_app();
        assert_eq!(app.next_wake_ms(false), None);
        assert!(app.autosave_remaining().is_none());
        // save_now and finish_saving are clean no-ops with no open note.
        app.save_now();
        assert!(app.finish_saving().is_ok());
        assert!(app.open.is_none());
    }

    #[test]
    fn empty_workspace_accepts_global_shortcuts_and_ignores_editor_input() {
        let mut app = empty_test_app();
        let mut ui = portico_ui::Ui::headless().unwrap();

        // Typing and editor shortcuts without an open note must be harmless no-ops.
        let mut typing = Input::new((800., 600.), 0.016);
        typing
            .set_text("hello")
            .push_key(key::BACKSPACE, true, false)
            .push_key(key::RETURN, true, false);
        ui.frame(&typing, |f| app.consume_input(f, &typing));
        assert!(app.open.is_none());
        assert!(app.store.list_documents().unwrap().is_empty());
        assert!(!app.insert_image_pick());

        // Ctrl+N still works globally and creates/opens a real note.
        let mut new_note = Input::new((800., 600.), 0.016);
        new_note
            .set_mods(mods::CTRL)
            .push_key(key::char('n'), true, false);
        ui.frame(&new_note, |f| app.consume_input(f, &new_note));
        assert!(app.open.is_some());
        assert_eq!(app.docs.len(), 1);
    }

    #[test]
    fn continuous_edits_save_at_the_dirty_age_limit() {
        let mut app = test_app();
        app.apply_command(Command::InsertText { text: "A".into() });
        app.open_doc_mut().dirty_since = Some(Instant::now() - MAX_DIRTY_AGE);
        app.apply_command(Command::InsertText { text: "B".into() });
        assert_eq!(app.next_wake_ms(false), Some(1));
        app.maybe_autosave();
        assert_eq!(app.save_state(), Some(SaveState::Saved));
        assert_eq!(app.open_doc().dirty_since, None);
        let loaded = app
            .store
            .load_document(app.open_doc().id())
            .unwrap()
            .unwrap();
        assert_eq!(loaded.body_text(), "AB");
        assert_eq!(
            loaded.base_version,
            app.open_doc().editor.doc().base_version
        );
    }

    #[test]
    fn saved_edits_undo_and_redo_use_the_latest_version() {
        let mut app = test_app();
        app.apply_command(Command::SplitBlock {
            continue_markers: false,
        });
        let next = app.open_doc().editor.doc().next_block_id();
        app.flush_if_dirty().unwrap();
        app.undo();
        assert_eq!(app.open_doc().editor.doc().next_block_id(), next);
        app.flush_if_dirty().unwrap();
        app.redo();
        app.flush_if_dirty().unwrap();
        let loaded = app
            .store
            .load_document(app.open_doc().id())
            .unwrap()
            .unwrap();
        assert_eq!(loaded.base_version, 3);
        assert_eq!(loaded.next_block_id(), next);
        assert_eq!(loaded.blocks, app.open_doc().editor.doc().blocks);
    }

    #[test]
    fn conflict_on_exit_saves_a_discoverable_draft_without_overwriting_the_note() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("notes.sqlite");
        let mut app = App::new(Store::create(&db).unwrap()).unwrap();
        app.new_document();
        let id = app.open_doc().id();
        let mut other = app.store.load_document(id).unwrap().unwrap();
        other.blocks[0].text = "stored".into();
        app.store.save_document(&other).unwrap();
        app.apply_command(Command::InsertText {
            text: "unsaved".into(),
        });
        app.new_document();
        assert_eq!(app.current_doc_id(), Some(id));
        assert_eq!(app.save_state(), Some(SaveState::Error));
        assert!(app.autosave_remaining().is_none());
        let error = app.finish_saving().unwrap_err();
        let recovery_dir = recovery_dirs(&app.store).remove(0);
        let bundle = std::fs::read_dir(&recovery_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let draft = bundle.join("draft.md");
        assert!(error.contains(&draft.display().to_string()));
        assert_eq!(std::fs::read_to_string(draft).unwrap(), "unsaved");
        drop(app);
        let reopened = App::new(Store::open_existing(&db).unwrap()).unwrap();
        assert_eq!(reopened.open_doc().editor.doc().body_text(), "stored");
        assert!(
            reopened
                .notice
                .unwrap()
                .contains(&recovery_dir.display().to_string())
        );
    }

    #[test]
    fn recovery_falls_back_if_the_workspace_dir_is_unwritable() {
        let app = test_app();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("file");
        std::fs::write(&file, b"untouched").unwrap();
        let dirs = [file.clone(), root.path().join("fallback")];
        let copy = write_recovery_copy(&app.store, app.open_doc().editor.doc(), &dirs).unwrap();
        assert!(copy.starts_with(&dirs[1]));
        assert_eq!(std::fs::read(file).unwrap(), b"untouched");
    }

    #[test]
    fn recovery_preserves_source_even_when_an_attachment_is_unavailable() {
        let app = test_app();
        let root = tempfile::tempdir().unwrap();
        let dirs = [root.path().join("recovery")];
        let mut draft = app.open_doc().editor.doc().clone();
        let hash = app
            .store
            .put_blob(b"image", "image/png", None)
            .unwrap()
            .hash;
        draft.blocks[0].text = format!("## 笔记\n\n![image]({})", hash.uri());
        let copy = write_recovery_copy(&app.store, &draft, &dirs).unwrap();
        let assets_dir = copy.parent().unwrap().join("portable_assets");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), draft.body_text());
        assert_eq!(
            std::fs::read(assets_dir.join(format!("{hash}.png"))).unwrap(),
            b"image"
        );
        draft.blocks[0]
            .text
            .push_str(&format!("\n![missing](blob://{})", "a".repeat(64)));
        let next = write_recovery_copy(&app.store, &draft, &dirs).unwrap();
        assert_eq!(std::fs::read_to_string(next).unwrap(), draft.body_text());
        assert!(!std::fs::read_to_string(copy).unwrap().contains("missing"));
    }

    #[test]
    fn an_export_of_the_open_note_includes_unsaved_changes() {
        let mut app = test_app();
        let id = app.open_doc().id();
        app.apply_command(Command::InsertText {
            text: "unsaved".into(),
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.md");
        app.pending = Pending::Export {
            id,
            path: path.clone(),
        };
        app.apply_pending();
        assert!(std::fs::read_to_string(path).unwrap().contains("unsaved"));
        assert_eq!(app.save_state(), Some(SaveState::Modified));
        assert!(
            app.store
                .load_document(id)
                .unwrap()
                .unwrap()
                .body_text()
                .is_empty()
        );
    }

    #[test]
    fn failed_settings_write_preserves_the_committed_preferences() {
        let mut app = test_app();
        let old = app.settings;
        app.store
            .conn()
            .execute_batch("PRAGMA query_only = ON")
            .unwrap();
        app.adjust_font_size(1.);
        assert_eq!(app.settings.font_size, old.font_size);
        assert!(app.notice.unwrap().contains("could not be saved"));
    }

    #[test]
    fn escape_dismisses_delete_dialog_without_touching_the_note() {
        let mut app = test_app();
        let id = app.current_doc_id().unwrap();
        app.trash_note(id);
        app.sidebar = Sidebar::Trash;
        app.confirm_delete = Some(ConfirmDelete::Note(id));
        let mut ui = portico_ui::Ui::headless().unwrap();
        app.icons = ChromeIcons::register(&mut ui);
        let mut input = Input::new((800., 600.), 0.016);
        for _ in 0..2 {
            ui.frame(&input, |f| chrome::build(f, &mut app));
        }
        assert_eq!(app.confirm_delete, Some(ConfirmDelete::Note(id)));
        input.push_key(key::ESCAPE, true, false);
        ui.frame(&input, |f| app.consume_input(f, &input));
        assert!(app.confirm_delete.is_none());
        assert_eq!(app.store.list_trashed().unwrap()[0].id, id);

        app.confirm_delete = Some(ConfirmDelete::EmptyTrash);
        let idle = Input::new((800., 600.), 0.016);
        for _ in 0..2 {
            ui.frame(&idle, |f| chrome::build(f, &mut app));
        }
        assert_eq!(app.confirm_delete, Some(ConfirmDelete::EmptyTrash));
        ui.frame(&input, |f| app.consume_input(f, &input));
        assert!(app.confirm_delete.is_none());
        assert_eq!(app.store.list_trashed().unwrap()[0].id, id);
    }

    #[test]
    fn search_shortcut_focuses_field_and_settings_leave_note_untouched() {
        use portico_app::{HeadlessApp, HeadlessConfig};
        let state = RefCell::new(test_app());
        let mut host = HeadlessApp::builder(
            Config::new("Terse").unwrap().size(980, 700),
            HeadlessConfig::cpu(),
        )
        .on_start(|mut host| {
            let mut app = state.borrow_mut();
            app.icons = ChromeIcons::register(host.ui());
            true
        })
        .start(|f, i| {
            let mut app = state.borrow_mut();
            app.consume_input(f, i);
            chrome::build(f, &mut app);
        })
        .unwrap();
        host.step_frames(2, 0.016).unwrap();
        host.press_key(key::char('f'), mods::CTRL).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(state.borrow().search_focused);
        host.type_text("sunrise").unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert_eq!(state.borrow().search_buf.as_str(), "sunrise");
        host.press_key(key::char(','), mods::CTRL).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(state.borrow().settings_open);
        let larger = state.borrow().settings.font_size + 1.;
        host.click(portico_ui::A11yRole::Button, "+").unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert_eq!(state.borrow().settings.font_size, larger);
        assert_eq!(
            state.borrow().store.load_settings().unwrap().font_size,
            larger
        );
        host.type_text("ignored").unwrap();
        host.press_key(key::ESCAPE, 0).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(!state.borrow().settings_open);
        assert!(
            state
                .borrow()
                .open_doc()
                .editor
                .doc()
                .body_text()
                .is_empty()
        );

        // Refocus search, then Escape returns to Notes and shifts focus back to editor.
        host.press_key(key::char('f'), mods::CTRL).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(state.borrow().search_focused);
        host.press_key(key::ESCAPE, 0).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert_eq!(state.borrow().sidebar, Sidebar::Notes);
        assert!(!state.borrow().search_focused);
    }

    #[test]
    fn command_palette_opens_with_ctrl_k_and_executes_command() {
        use portico_app::{HeadlessApp, HeadlessConfig};
        let state = RefCell::new(test_app());
        let initial_dark = state.borrow().dark;
        let mut host = HeadlessApp::builder(
            Config::new("Terse").unwrap().size(980, 700),
            HeadlessConfig::cpu(),
        )
        .on_start(|mut host| {
            let mut app = state.borrow_mut();
            app.icons = ChromeIcons::register(host.ui());
            true
        })
        .start(|f, i| {
            let mut app = state.borrow_mut();
            app.consume_input(f, i);
            chrome::build(f, &mut app);
        })
        .unwrap();

        host.step_frames(2, 0.016).unwrap();
        host.press_key(key::char('k'), mods::CTRL).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(state.borrow().palette_open);

        host.type_text("Toggle theme").unwrap();
        host.step_frames(2, 0.016).unwrap();
        host.press_key(key::RETURN, 0).unwrap();
        host.step_frames(2, 0.016).unwrap();

        assert!(!state.borrow().palette_open);
        assert_ne!(state.borrow().dark, initial_dark);
        assert!(
            state
                .borrow()
                .open_doc()
                .editor
                .doc()
                .body_text()
                .is_empty(),
            "palette typing must never leak into the editor"
        );
    }

    #[test]
    fn workspace_preferences_survive_reopening_and_enter_is_undoable() {
        let mut app = test_app();
        let settings = Settings {
            continue_markers: false,
            open_sidebar: false,
            blink_caret: false,
            body_font: terse_store::settings::BodyFont::Serif,
            ..app.settings
        };
        app.set_settings(settings);
        let mut app = App::new_for_test(app.store);
        assert_eq!(app.settings, settings);
        assert!(!app.sidebar_open);
        app.open_doc_mut().editor.insert_text("- apples");
        let mut ui = portico_ui::Ui::headless().unwrap();
        let mut input = Input::new((980., 700.), 0.016);
        input.push_key(key::RETURN, true, false);
        ui.frame(&input, |f| app.consume_input(f, &input));
        assert_eq!(app.open_doc().editor.doc().body_text(), "- apples\n");
        app.undo();
        assert_eq!(app.open_doc().editor.doc().body_text(), "- apples");
        app.redo();
        assert_eq!(app.open_doc().editor.doc().body_text(), "- apples\n");
    }

    #[test]
    fn sidebar_search_owns_typing_and_deletion() {
        let mut app = test_app();
        let mut ui = portico_ui::Ui::headless().unwrap();
        app.open_doc_mut().editor.insert_text("draft");
        app.search_focused = true;
        assert!(app.canvas_caret().is_none());
        let mut input = Input::new((800., 600.), 0.016);
        input
            .set_text("search")
            .push_key(key::BACKSPACE, true, false);
        ui.frame(&input, |f| app.consume_input(f, &input));
        assert_eq!(app.open_doc().editor.doc().body_text(), "draft");
    }

    #[test]
    fn sidebar_search_tracks_notes_and_trash_across_restart() {
        let mut app = test_app();
        let id = app.current_doc_id().unwrap();
        app.apply_command(Command::InsertText {
            text: "Springtime".into(),
        });
        app.save_now();
        app.store
            .add_capture("Springtime", terse_store::CaptureIntent::JustSave)
            .unwrap();
        app.search_buf.set("Spr");
        app.run_search();
        assert_eq!(app.search_hits.len(), 1);
        assert_eq!(app.search_hits[0].id, id.0);
        app.new_document();
        app.search_buf.set("Spr");
        app.run_search();
        app.trash_note(id);
        assert!(app.search_hits.is_empty());
        let mut app = App::new_for_test(app.store);
        assert_eq!(app.trashed[0].id, id);
        app.search_buf.set("Spr");
        app.restore_note(id);
        assert_eq!(app.search_hits.len(), 1);
        assert_eq!(app.store.list_captures().unwrap().len(), 1);
    }

    #[test]
    fn shift_up_after_list_continuation_preserves_anchor_before_layout() {
        let mut app = test_app();
        app.open_doc_mut().editor.insert_text("- sdfads");
        let first = app.open_doc().editor.caret().block;
        app.open_doc_mut().editor.split_block();
        let anchor = app.open_doc().editor.caret();
        assert_eq!(anchor.offset, 2);
        app.move_vertical(true, true);
        assert_eq!(app.open_doc().editor.selection().anchor, anchor);
        assert_eq!(
            app.open_doc().editor.caret(),
            terse_editor::editor::Position::new(first, 2)
        );
        app.move_vertical(false, true);
        assert_eq!(app.open_doc().editor.selection(), Selection::caret(anchor));
    }

    /// The full note-deletion lifecycle against a real (in-memory) store:
    /// trash removes the note from the list and swaps in a replacement
    /// editor target when another note exists; restore brings it back;
    /// delete-forever needs the trashed status and removes it for good.
    #[test]
    fn trash_restore_delete_forever_lifecycle() {
        let mut app = test_app();
        app.new_document();
        app.new_document();
        assert!(app.docs.len() >= 2);

        // Trash the newest note (the one the editor holds).
        let victim = app.current_doc_id().unwrap();
        app.trash_note(victim);
        assert!(!app.docs.iter().any(|d| DocId(d.id.0) == victim));
        assert_eq!(app.trashed.len(), 1);
        // The editor never keeps the trashed note open.
        assert_ne!(app.current_doc_id(), Some(victim));
        assert_eq!(app.save_state(), Some(SaveState::Saved));

        // Restore: back in the active list, out of the trash.
        app.restore_note(victim);
        assert!(app.docs.iter().any(|d| DocId(d.id.0) == victim));
        assert!(app.trashed.is_empty());

        // Delete-forever refuses an active note (two-step safety).
        app.delete_note_forever(victim);
        assert!(app.docs.iter().any(|d| DocId(d.id.0) == victim));

        // Trash then delete-forever: gone from every view.
        app.trash_note(victim);
        app.delete_note_forever(victim);
        assert!(!app.docs.iter().any(|d| DocId(d.id.0) == victim));
        assert!(app.trashed.is_empty());
        assert!(
            app.store.load_document(victim).unwrap().is_none(),
            "rows are gone (cascade), not just hidden"
        );

        // Trash multiple notes then empty trash: all trashed gone, active kept.
        app.new_document();
        let t1 = app.current_doc_id().unwrap();
        app.trash_note(t1);
        app.new_document();
        let t2 = app.current_doc_id().unwrap();
        app.trash_note(t2);
        let active_count = app.docs.len();
        assert_eq!(app.trashed.len(), 2);
        app.empty_trash();
        assert!(app.trashed.is_empty());
        assert_eq!(app.docs.len(), active_count);
        assert!(app.store.load_document(t1).unwrap().is_none());
        assert!(app.store.load_document(t2).unwrap().is_none());
    }

    #[test]
    fn a_stale_open_request_cannot_install_a_trash_preview() {
        let mut app = test_app();
        app.new_document();
        let removed = app.open_doc().id();
        app.trash_note(removed);
        let replacement = app.open_doc().id();
        app.apply_command(Command::InsertText {
            text: "keep".into(),
        });
        app.open_document(removed);
        assert_eq!(app.current_doc_id(), Some(replacement));
        assert_eq!(app.open_doc().editor.doc().body_text(), "keep");
        assert!(app.open_doc().history.can_undo());
        assert_eq!(app.store.list_trashed().unwrap()[0].id, removed);
        app.restore_note(removed);
        app.open_document(removed);
        assert_eq!(app.current_doc_id(), Some(removed));
        assert!(!app.open_doc().history.can_undo());
    }

    #[test]
    fn failed_replacement_keeps_the_active_draft_and_rolls_back_the_trash() {
        let mut app = test_app();
        let neighbor = app.open_doc().id();
        app.new_document();
        let original = app.open_doc().id();
        app.apply_command(Command::InsertText {
            text: "stored".into(),
        });
        app.flush_if_dirty().unwrap();
        let version = app.open_doc().editor.doc().base_version;
        app.apply_command(Command::InsertText {
            text: " edit".into(),
        });
        // Corrupt the replacement neighbor's blocks so loading it fails inside
        // the same transaction that saves and trashes `original`.
        app.store
            .conn()
            .execute("DELETE FROM blocks WHERE document_id = ?1", [neighbor.0])
            .unwrap();

        app.trash_note(original);
        assert_eq!(app.current_doc_id(), Some(original));
        assert_eq!(app.open_doc().editor.doc().body_text(), "stored edit");
        assert_eq!(app.save_state(), Some(SaveState::Modified));
        assert!(app.notice.as_deref().unwrap().contains("Could not trash"));
        assert!(app.store.list_trashed().unwrap().is_empty());
        assert!(
            app.store
                .list_documents()
                .unwrap()
                .iter()
                .any(|d| d.id == original)
        );
        assert_eq!(app.store.search_documents("stored").unwrap().len(), 1);
        let persisted = app.store.load_document(original).unwrap().unwrap();
        assert_eq!(persisted.base_version, version);
        assert_eq!(persisted.body_text(), "stored");

        // Once the neighbor is valid again, trashing `original` commits both
        // its final edit and the lifecycle change and opens `neighbor`.
        app.store
            .conn()
            .execute(
                "INSERT INTO blocks (document_id, id, ord, text, revision) VALUES (?1, 1, 0, 'neighbor', 0)",
                [neighbor.0],
            )
            .unwrap();
        app.trash_note(original);
        assert_eq!(app.current_doc_id(), Some(neighbor));
        assert_eq!(app.open_doc().editor.doc().body_text(), "neighbor");
        assert_eq!(app.save_state(), Some(SaveState::Saved));
        let trashed = app.store.load_document(original).unwrap().unwrap();
        assert_eq!(trashed.body_text(), "stored edit");
        assert_eq!(trashed.base_version, version + 2);
        assert_eq!(app.store.list_trashed().unwrap()[0].id, original);
    }

    /// Trashing the last remaining note saves its pending edits, moves it to
    /// Trash, and leaves the workspace cleanly empty without synthesizing a
    /// blank replacement.
    #[test]
    fn trashing_last_note_leaves_empty_workspace() {
        let mut app = test_app();
        let only = app.current_doc_id().unwrap();
        app.apply_command(Command::InsertText {
            text: "last note".into(),
        });
        assert_eq!(app.docs.len(), 1);

        app.trash_note(only);
        assert!(app.trashed.iter().any(|d| d.id == only));
        assert!(app.docs.is_empty());
        assert!(app.open.is_none());
        assert!(app.current_doc_id().is_none());
        assert!(app.save_state().is_none());
        assert!(app.store.list_documents().unwrap().is_empty());
        assert_eq!(
            app.store.load_document(only).unwrap().unwrap().body_text(),
            "last note"
        );

        // Reopening the emptied workspace stays empty.
        let reopened = App::new_for_test(app.store);
        assert!(reopened.open.is_none());
        assert!(reopened.docs.is_empty());
        assert_eq!(reopened.trashed.len(), 1);
    }

    /// Restoring a trashed note into an empty workspace opens it in the editor
    /// while leaving the sidebar view untouched.
    #[test]
    fn restoring_note_into_empty_workspace_opens_it() {
        let mut app = test_app();
        let id = app.current_doc_id().unwrap();
        app.apply_command(Command::InsertText {
            text: "comeback".into(),
        });
        app.trash_note(id);
        assert!(app.open.is_none());

        app.sidebar = Sidebar::Trash;
        app.restore_note(id);
        assert_eq!(app.sidebar, Sidebar::Trash);
        assert_eq!(app.current_doc_id(), Some(id));
        assert_eq!(app.open_doc().editor.doc().body_text(), "comeback");
        assert_eq!(app.docs.len(), 1);
        assert!(app.trashed.is_empty());
    }

    /// Edits survive a failed flush: the document switch aborts and the
    /// buffer is still there once the store recovers.
    #[test]
    fn failed_flush_aborts_document_switch() {
        let mut app = test_app();
        app.new_document();
        let original_id = app.current_doc_id().unwrap();
        app.apply_command(Command::InsertText {
            text: "keep me".into(),
        });
        assert_eq!(app.save_state(), Some(SaveState::Modified));

        // Block writes so flushing before creating a new note fails.
        app.store
            .conn()
            .execute_batch("PRAGMA query_only = ON")
            .unwrap();
        app.new_document();

        // Switch aborted: same editor, same doc id, error surfaced.
        assert_eq!(app.current_doc_id(), Some(original_id));
        assert_eq!(app.save_state(), Some(SaveState::Error));
        assert!(app.open_doc().editor.doc().body_text().contains("keep me"));
        assert!(
            app.notice
                .as_deref()
                .is_some_and(|n| n.contains("staying here"))
        );

        // The store is healthy again: the buffer flushes, nothing lost.
        app.store
            .conn()
            .execute_batch("PRAGMA query_only = OFF")
            .unwrap();
        assert!(app.flush_if_dirty().is_ok());
        assert_eq!(app.save_state(), Some(SaveState::Saved));
        let saved = app.store.load_document(original_id).unwrap().unwrap();
        assert!(saved.body_text().contains("keep me"));
    }

    /// After a failed save the autosave backs off, then retries from the
    /// `Error` state and recovers.
    #[test]
    fn autosave_retries_from_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locked.sqlite");
        let mut app = App::new(Store::create(&path).unwrap()).unwrap();
        app.new_document();
        let original_id = app.open_doc().id();
        app.apply_command(Command::InsertText {
            text: "retry me".into(),
        });
        app.store.conn().busy_timeout(Duration::ZERO).unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        app.open_doc_mut().last_edit_at = Some(Instant::now() - Duration::from_secs(2));
        app.maybe_autosave();
        assert_eq!(app.save_state(), Some(SaveState::Error));

        // Within the backoff window there is no immediate retry...
        app.maybe_autosave();
        assert_eq!(app.save_state(), Some(SaveState::Error));

        // ...but after it (and with a healthy store) the retry lands.
        assert!(app.autosave_remaining().is_some());
        other.execute_batch("ROLLBACK").unwrap();
        app.open_doc_mut().last_save_attempt =
            Some(Instant::now() - SAVE_RETRY_DELAY - Duration::from_millis(50));
        app.maybe_autosave();
        assert_eq!(app.save_state(), Some(SaveState::Saved));
        let saved = app.store.load_document(original_id).unwrap().unwrap();
        assert!(saved.body_text().contains("retry me"));
    }

    /// The repaint decision is derived from canvas state, not from a flag each
    /// mutation site has to remember. Every way a document can
    /// change must move the signature — including the ones that reach the
    /// document *without* going through `apply_command`.
    #[test]
    fn canvas_signature_covers_every_way_the_document_changes() {
        let mut app = test_app();
        app.new_document();
        let mut last = app.canvas_signature().unwrap();

        // Typing.
        app.apply_command(Command::InsertText {
            text: "alpha".into(),
        });
        let after_typing = app.canvas_signature().unwrap();
        assert_ne!(after_typing, last, "typing must change the signature");
        last = after_typing;

        // Deleting.
        app.apply_command(Command::Backspace);
        let after_delete = app.canvas_signature().unwrap();
        assert_ne!(after_delete, last, "deleting must change the signature");
        last = after_delete;

        // Undo and redo reach the document directly, not via apply_command.
        app.undo();
        let after_undo = app.canvas_signature().unwrap();
        assert_ne!(after_undo, last, "undo must change the signature");
        last = after_undo;
        app.redo();
        let after_redo = app.canvas_signature().unwrap();
        assert_ne!(after_redo, last, "redo must change the signature");
        last = after_redo;

        // Caret motion alone changes the painted caret position.
        app.move_focus(Dir::Left, false, false);
        assert_ne!(
            app.canvas_signature().unwrap(),
            last,
            "caret motion must be visible"
        );

        // Scrolling changes which text is under the viewport. `scroll_by`
        // subtracts from the offset, so scrolling down needs a negative delta.
        let before_scroll = app.canvas_signature().unwrap();
        app.open_doc_mut().view.scroll_by(-32.0);
        assert_ne!(
            app.canvas_signature().unwrap(),
            before_scroll,
            "scroll must be visible"
        );
    }

    /// The converse property, and the one that makes quiescence reachable: a
    /// frame that changes nothing the painter reads must produce the same
    /// signature, or the host can never declare itself static.
    #[test]
    fn canvas_signature_is_stable_when_nothing_painted_changes() {
        let mut app = test_app();
        app.new_document();
        app.apply_command(Command::InsertText {
            text: "stable".into(),
        });
        let baseline = app.canvas_signature().unwrap();
        // Repeat the read: the signature must be a pure function of state.
        assert_eq!(baseline, app.canvas_signature().unwrap());
        // Reading the document, listing docs, or checking save state must not
        // perturb it — they are not canvas inputs.
        let _ = app.store.list_documents();
        let _ = app.open_doc().editor.doc().body_text();
        assert_eq!(baseline, app.canvas_signature().unwrap());
    }

    /// Blink changes the painted stroke while leaving its IME anchor intact.
    /// Its phase must therefore reach the display-list signature.
    #[test]
    fn canvas_signature_tracks_the_caret_phase() {
        let mut app = test_app();
        app.new_document();
        // Two signatures one blink half-cycle apart must differ: the caret is
        // either painted or not.
        let first = app.canvas_signature().unwrap();
        app.open_doc_mut().view.reset_blink();
        // `reset_blink` pins the phase visible, so re-reading is stable...
        assert_eq!(first, app.canvas_signature().unwrap());
        // ...and the composed caret (after an edit) is a different value from
        // the hidden one, which is what the signature hashes.
        app.apply_command(Command::InsertText { text: "x".into() });
        assert_ne!(first, app.canvas_signature().unwrap());
    }

    /// The blink must be visible as a *phase*, not as a permanent difference:
    /// within one half-cycle the signature is stable, and across a flip it
    /// changes. This is the app-side half of the correction that made a focused
    /// caret stop pinning the compositor (Optics ADR-0151).
    #[test]
    fn the_caret_blink_changes_the_signature_only_when_it_flips() {
        let mut app = test_app();
        app.new_document();
        app.apply_command(Command::InsertText { text: "abc".into() });

        // Same phase, repeated reads: stable. A permanently-changing signature
        // here would mean the canvas repaints with no visible cause.
        app.open_doc_mut().view.reset_blink();
        let on = app.canvas_signature().unwrap();
        assert_eq!(on, app.canvas_signature().unwrap());
        assert!(
            app.canvas_caret().is_some(),
            "a fresh blink is in its visible half"
        );

        // Wait past the half-cycle: the phase flips, so the painted caret
        // disappears and the signature must move.
        std::thread::sleep(std::time::Duration::from_millis(560));
        let off = app.canvas_signature().unwrap();
        assert_ne!(on, off, "a blink flip must change the signature");
        assert!(
            app.canvas_caret().is_none(),
            "the flipped phase paints no caret"
        );
    }

    #[test]
    fn app_word_navigation_and_deletion() {
        let mut app = test_app();
        app.new_document();

        // Insert text: "alpha beta gamma"
        app.apply_command(Command::InsertText {
            text: "alpha beta gamma".into(),
        });
        assert_eq!(
            app.open_doc().editor.doc().blocks[0].text,
            "alpha beta gamma"
        );
        assert_eq!(app.open_doc().editor.caret().offset, 16);

        // Word backspace: removes "gamma"
        app.apply_command(Command::BackspaceWord);
        assert_eq!(app.open_doc().editor.doc().blocks[0].text, "alpha beta ");
        assert_eq!(app.open_doc().editor.caret().offset, 11);

        // Word move left: jumps to "beta" (offset 6)
        app.move_focus(Dir::Left, false, true);
        assert_eq!(app.open_doc().editor.caret().offset, 6);

        // Word move left with extend: selects "alpha " from anchor 6 to focus 0
        app.move_focus(Dir::Left, true, true);
        assert_eq!(app.open_doc().editor.selection().anchor.offset, 6);
        assert_eq!(app.open_doc().editor.selection().focus.offset, 0);

        // Collapse to start
        app.open_doc_mut().editor.collapse();
        assert_eq!(app.open_doc().editor.caret().offset, 0);

        // Word delete forward: removes "alpha"
        app.apply_command(Command::DeleteWord);
        assert_eq!(app.open_doc().editor.doc().blocks[0].text, " beta ");
        assert_eq!(app.open_doc().editor.caret().offset, 0);
    }

    #[test]
    fn cut_and_undo_restore_both_kinds_of_break_and_the_selection() {
        let mut app = test_app();
        let mut ui = portico_ui::Ui::headless().unwrap();
        ui.frame(&Input::new((640., 480.), 0.016), |frame| {
            let conv = frame.key_convention();
            for (text, shift) in [("one", true), ("two", false)] {
                app.apply_command(Command::InsertText { text: text.into() });
                app.handle_key(frame, conv, key::RETURN, false, shift, false);
            }
            app.apply_command(Command::InsertText { text: "三".into() });
            app.handle_key(frame, conv, key::char('a'), true, false, false);
            assert_eq!(app.selection_text().as_deref(), Some("one\ntwo\n三"));
            let original = app.open_doc().editor.doc().blocks.clone();
            assert_eq!(original.len(), 2);
            assert_eq!(original[0].text, "one\ntwo");
            let selection = app.open_doc().editor.selection();
            app.handle_key(frame, conv, key::char('x'), true, false, false);
            assert_eq!(app.open_doc().editor.doc().body_text(), "");
            app.undo();
            assert_eq!(app.open_doc().editor.doc().blocks, original);
            assert_eq!(app.open_doc().editor.selection(), selection);
        });
    }

    #[test]
    fn select_all_copy_replace_and_undo_keep_source_and_focus() {
        let mut app = test_app();
        app.apply_command(Command::InsertText {
            text: "**one**".into(),
        });
        app.apply_command(Command::SplitBlock {
            continue_markers: true,
        });
        app.apply_command(Command::InsertText {
            text: "中文".into(),
        });
        let mut ui = portico_ui::Ui::headless().unwrap();
        ui.frame(&Input::new((640., 480.), 0.016), |frame| {
            let conv = frame.key_convention();
            app.handle_key(frame, conv, key::char('a'), true, false, false);
        });
        let original = app.open_doc().editor.selection();
        assert_eq!(app.selection_text().as_deref(), Some("**one**\n中文"));
        let counts = app.note_counts();
        app.apply_command(Command::InsertText { text: "x".into() });
        assert_eq!(app.note_counts(), Some((1, 1)));
        app.undo();
        assert_eq!(app.open_doc().editor.selection(), original);
        assert_eq!(app.note_counts(), counts);
        app.redo();
        assert_eq!(app.open_doc().editor.doc().body_text(), "x");
        assert_eq!(app.open_doc().editor.caret().offset, 1);
    }

    #[test]
    fn return_echo_is_one_edit_and_preserves_the_kind_of_break() {
        let mut ui = portico_ui::Ui::headless().unwrap();
        for shift in [false, true] {
            let mut app = test_app();
            let mut input = Input::new((640., 480.), 0.016);
            input.set_text("\r\n").push_key(key::RETURN, true, false);
            if shift {
                input.set_mods(mods::SHIFT);
            }
            ui.frame(&input, |frame| app.consume_input(frame, &input));
            let doc = app.open_doc().editor.doc();
            assert_eq!(doc.body_text(), "\n");
            assert_eq!(doc.len(), if shift { 1 } else { 2 });
            app.undo();
            assert_eq!(app.open_doc().editor.doc().body_text(), "");
            assert!(app.open_doc().history.is_empty());
        }
        let mut app = test_app();
        let mut input = Input::new((640., 480.), 0.016);
        input.set_text("\n");
        ui.frame(&input, |frame| app.consume_input(frame, &input));
        assert_eq!(app.open_doc().editor.doc().body_text(), "\n");
        assert_eq!(app.open_doc().editor.doc().len(), 1);
    }

    #[test]
    fn navigating_back_to_the_same_caret_starts_a_new_undo_step() {
        let mut app = test_app();
        app.apply_command(Command::InsertText { text: "a".into() });
        let mut ui = portico_ui::Ui::headless().unwrap();
        let mut input = Input::new((640., 480.), 0.016);
        input
            .push_key(key::LEFT, true, false)
            .push_key(key::RIGHT, true, false);
        ui.frame(&input, |frame| app.consume_input(frame, &input));
        app.apply_command(Command::InsertText { text: "b".into() });
        app.undo();
        assert_eq!(app.open_doc().editor.doc().body_text(), "a");
    }

    #[test]
    fn ime_commit_is_one_undo_step_and_return_does_not_split_the_block() {
        let mut app = test_app();
        let mut ui = portico_ui::Ui::headless().unwrap();
        for (text, preedit) in [("a", ""), ("", "zhong"), ("中", ""), ("b", "")] {
            let mut input = Input::new((640., 480.), 0.016);
            input
                .set_text(text)
                .set_preedit(preedit, preedit.len() as u32, 0, 0);
            if text == "中" {
                input.push_key(key::RETURN, true, false);
            }
            ui.frame(&input, |frame| app.consume_input(frame, &input));
        }
        assert_eq!(app.open_doc().editor.doc().body_text(), "a中b");
        app.undo();
        assert_eq!(app.open_doc().editor.doc().body_text(), "a中");
        app.undo();
        assert_eq!(app.open_doc().editor.doc().body_text(), "a");
        assert_eq!(app.open_doc().editor.caret().offset, 1);
    }

    #[test]
    fn switching_documents_drops_transient_view_state() {
        let mut app = test_app();
        let first = app.open_doc().id();
        let signature = app.canvas_signature();
        app.open_doc_mut()
            .view
            .set_preedit(Some(("未提交".into(), 3)));
        app.open_doc_mut().view.scroll_by(-300.);
        app.open_doc_mut().goal_column = Some(VerticalGoal::Source(
            terse_editor::editor::SourceColumn::at("abc", 2),
        ));
        app.new_document();
        assert_ne!(app.open_doc().id(), first);
        assert_ne!(app.canvas_signature(), signature);
        assert!(app.open_doc().view.preedit().is_none());
        assert_eq!(app.open_doc().view.scroll_offset(), 0.);
        assert!(app.open_doc().goal_column.is_none());
    }

    #[test]
    fn tab_indents_and_shift_tab_outdents_and_extra_mark_shortcuts_work() {
        let mut app = test_app();
        app.apply_command(Command::InsertText {
            text: "- item".into(),
        });
        let mut ui = portico_ui::Ui::headless().unwrap();
        ui.frame(&Input::new((640., 480.), 0.016), |frame| {
            let conv = frame.key_convention();
            app.handle_key(frame, conv, key::TAB, false, false, false);
            assert_eq!(app.open_doc().editor.doc().blocks[0].text, "  - item");
            app.handle_key(frame, conv, key::TAB, false, true, false);
            assert_eq!(app.open_doc().editor.doc().blocks[0].text, "- item");
        });

        let id = app.open_doc().editor.doc().blocks[0].id;
        app.open_doc_mut().editor.set_selection(Selection {
            anchor: terse_editor::editor::Position::new(id, 2),
            focus: terse_editor::editor::Position::new(id, 6),
        });
        ui.frame(&Input::new((640., 480.), 0.016), |frame| {
            let conv = frame.key_convention();
            app.handle_key(frame, conv, key::char('x'), true, true, false);
            assert_eq!(app.open_doc().editor.doc().blocks[0].text, "- ~~item~~");
            app.handle_key(frame, conv, key::char('x'), true, true, false);
            assert_eq!(app.open_doc().editor.doc().blocks[0].text, "- item");
            app.handle_key(frame, conv, key::char('`'), true, false, false);
            assert_eq!(app.open_doc().editor.doc().blocks[0].text, "- `item`");
            app.handle_key(frame, conv, key::char('`'), true, false, false);
            app.handle_key(frame, conv, key::char('h'), true, true, false);
            assert_eq!(app.open_doc().editor.doc().blocks[0].text, "- ==item==");
        });
    }

    #[test]
    fn editor_signature_tracks_all_paint_affecting_settings() {
        let mut app = test_app();
        let base = app.canvas_signature().unwrap();
        app.settings.body_font = terse_store::settings::BodyFont::Serif;
        assert_ne!(app.canvas_signature().unwrap(), base);
        let s1 = app.canvas_signature().unwrap();
        app.settings.line_height = 2.0;
        assert_ne!(app.canvas_signature().unwrap(), s1);
        let s2 = app.canvas_signature().unwrap();
        app.settings.wide_page = true;
        assert_ne!(app.canvas_signature().unwrap(), s2);
        let s3 = app.canvas_signature().unwrap();
        app.settings.compact_headings = true;
        assert_ne!(app.canvas_signature().unwrap(), s3);
        let s4 = app.canvas_signature().unwrap();
        app.settings.accent_quotes = true;
        assert_ne!(app.canvas_signature().unwrap(), s4);
        let s5 = app.canvas_signature().unwrap();
        app.settings.code_background = false;
        assert_ne!(app.canvas_signature().unwrap(), s5);
    }

    #[test]
    fn external_url_validation_allows_only_safe_schemes() {
        assert!(validate_external_url("https://example.com").is_ok());
        assert!(validate_external_url("http://example.com").is_ok());
        assert!(validate_external_url("mailto:hi@example.com").is_ok());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///etc/passwd").is_err());
    }
}
