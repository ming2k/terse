//! The application: owns store + editor state, drives the `optics-app`
//! lifecycle and routes input between the sidebar and the editor.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use optics_app::{Application, Config, Frame, Input, StartHost, StopHost};
// Only the debug build arms the developer instrument, so the mode type must not
// be imported in release builds where the `cfg(debug_assertions)` arm is gone.
#[cfg(debug_assertions)]
use optics_app::DevtoolsMode;
use optics_ui::{Color, MouseButton, Rect, Shadow, TextBuf, Theme, key, mods};
use optics_window::PickError;

use terse_editor::editor::{Dir, Selection, SourceColumn};
use terse_editor::history::History;
use terse_editor::span::SpanKind;
use terse_editor::tx::{Command, Transaction};
use terse_editor::{BlockKind, Doc, DocId, Editor};
use terse_render::{Rgba, TextEngine};
use terse_store::{DocumentSummary, SearchHit, Settings, Store, ThemeMode};

use crate::chrome;
use crate::editor_view::EditorView;
use crate::icons::ChromeIcons;
use crate::image_cache::ImageCache;
use crate::media;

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
/// - `Saved` → `Modified` on any edit ([`App::mark_dirty`]).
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

/// The whole application state. Held in an `Rc<RefCell<>>` because `optics-app`
/// takes the build and record closures separately.
pub struct App {
    pub settings_open: bool,
    pub sidebar: Sidebar,
    pub store: Store,

    /// Whether the Editor's notes list panel is expanded (`Ctrl+\` toggles).
    pub sidebar_open: bool,

    /// Resolved dark flag for this session: the persisted theme mode
    /// resolved against the system preference. Kept as a plain
    /// bool because every paint site only ever asks "dark or light".
    pub dark: bool,
    /// Persisted user preferences (theme mode, font size). Mutated via
    /// [`App::set_settings`], which re-resolves [`App::dark`] and writes
    /// through to the store's `settings` table.
    pub settings: Settings,

    // Document / editor
    pub editor: Editor,
    history: History,
    note_counts: Option<(usize, usize)>,
    pub current_doc_id: Option<DocId>,
    pub docs: Vec<DocumentSummary>,
    pub save_state: SaveState,
    dirty_since: Option<Instant>,
    last_edit_at: Option<Instant>,
    last_save_attempt: Option<Instant>,

    // Search
    pub search_buf: TextBuf,
    pub search_hits: Vec<SearchHit>,
    pub search_focused: bool,
    pub focus_search: bool,
    /// Non-owning context handle provided by StartHost, released in StopHost.
    pub ui: Option<optics_ui::Ui>,

    pub trashed: Vec<DocumentSummary>,
    /// A destructive "delete forever" awaiting confirmation in the modal.
    pub confirm_delete: Option<DocId>,

    // Renderer (created in StartHost, released in StopHost)
    engine: Option<TextEngine>,
    /// Borrowed GPU device handle valid from `on_start` until `on_stop`
    /// (`[INV-APP-02]`), used to upload asynchronously decoded inline images.
    gfx_device: Option<optics_gfx::Device>,
    /// Asynchronous off-thread image decoder and bounded GPU texture cache.
    pub image_cache: ImageCache,
    /// `(doc_id, revision)` of the last document blob-reference scan so
    /// [`App::pump_images`] avoids rescanning unchanged documents every frame.
    last_blob_scan: Option<(Option<DocId>, u64)>,
    /// Chrome glyphs registered on the window's `optics-ui` context in
    /// `StartHost` (Optics ADR-0174: icons are per-context, not process-global).
    pub icons: ChromeIcons,
    pub editor_view: EditorView,
    /// Cached immutable display list for the embedded editor viewport (Optics ADR-0181).
    pub cached_editor_dl: Option<optics_gfx::DisplayList>,
    /// Monotonic revision passed to `Frame::viewport` for localized damage tracking.
    pub editor_dl_revision: u64,
    /// Fingerprint of the inputs used to record `cached_editor_dl`.
    editor_dl_signature: Option<u64>,
    /// Last solved viewport rect in logical UI coordinates (from `Response::rect`).
    pub editor_rect: Rect,

    // Autosave + pending IO
    pending: Pending,
    pub notice: Option<String>,
    notice_at: Option<Instant>,

    // Display + pointer (mirrored from input each frame)
    pub display_size: (f32, f32),
    pub cursor: (f32, f32),

    // Editor pointer/keyboard interaction state
    /// Left-button drag anchor while a selection drag is in flight.
    drag_anchor: Option<terse_editor::editor::Position>,
    /// Last left-press (time, position) for double/triple-click detection.
    last_click: Option<(Instant, terse_editor::editor::Position)>,
    /// 1 = single, 2 = word, 3 = block.
    click_count: u8,
    /// Goal column for vertical caret motion (kept across consecutive
    /// up/down presses, cleared by any other interaction).
    goal_column: Option<SourceColumn>,
    /// Set when Ctrl+V asked the host for clipboard text; the build closure
    /// drains the paste queue only while a request we made is outstanding
    /// (with a timeout), so a payload meant for a UI text widget is never
    /// stolen, and a payload arriving on a later frame (Win32/Cocoa) still
    /// lands.
    paste_requested_at: Option<Instant>,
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
        let dark = settings
            .theme_mode
            .resolve(Some(optics_window::system_prefers_dark()));
        // Note creation and note browsing are first-class citizens:
        // Default startup screen is the note editor. If a note exists, load the latest;
        // if none exist, initialize a fresh note ready for immediate writing.
        let id = match docs.first() {
            Some(first) => first.id,
            None => store.create_document()?,
        };
        let doc = store
            .load_active_document(id)?
            .ok_or(terse_store::StoreError::NotFound)?;
        let editor = Editor::new(doc);
        let current_doc_id = Some(id);
        let notice = recovery_notice(&recovery_dirs(&store));
        let docs = store.list_documents()?;
        let trashed = store.list_trashed()?;
        Ok(Self {
            store,

            sidebar_open: settings.open_sidebar,
            settings_open: false,
            sidebar: Sidebar::Notes,
            dark,
            settings,
            editor,
            history: History::new(),
            note_counts: None,
            current_doc_id,
            docs,
            save_state: SaveState::Saved,
            dirty_since: None,
            last_edit_at: None,
            last_save_attempt: None,

            search_buf: TextBuf::new(128, ""),
            search_hits: Vec::new(),
            search_focused: false,
            focus_search: false,
            ui: None,
            trashed,
            confirm_delete: None,

            engine: None,
            gfx_device: None,
            image_cache: ImageCache::new(),
            last_blob_scan: None,
            icons: ChromeIcons::default(),
            editor_view: EditorView::new(),
            cached_editor_dl: None,
            editor_dl_revision: 0,
            editor_dl_signature: None,
            editor_rect: Rect::ZERO,
            pending: Pending::None,
            notice,
            notice_at: None,
            // Matches the configured window size in `run`; corrected from
            // real input on the first frame.
            display_size: (1080.0, 720.0),
            cursor: (0.0, 0.0),
            drag_anchor: None,
            last_click: None,
            click_count: 0,
            goal_column: None,
            paste_requested_at: None,
        })
    }

    /// Entry point: open the store, seed state, and run the optics-app loop.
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
        let dark = app.borrow().dark;

        let mut config = Config::new("Terse")?
            .app_id("io.terse.Terse")?
            .size(1080, 720);
        if dark {
            config = config.force_dark();
        }
        #[cfg(debug_assertions)]
        {
            config = config.devtools(DevtoolsMode::On);
        }

        let build = {
            let app = Rc::clone(&app);
            let backups = backups.clone();
            move |frame: &mut Frame, input: &Input| {
                let mut app = app.borrow_mut();
                if let Some(message) = backups
                    .as_deref()
                    .and_then(crate::workspace::BackupWorker::take_notice)
                {
                    app.set_notice(message);
                }
                app.consume_input(frame, input);
                app.apply_pending();
                app.pump_images();
                app.maybe_autosave();
                app.expire_notice();

                // Clipboard + IME plumbing for the custom editor surface
                // (it renders no optics-ui text widgets, so it drains the paste
                // queue itself, publishes its surrounding-text context so
                // Wayland text-input-v3 activates, and reports its caret rect).
                if !app.settings_open && !app.search_focused && app.confirm_delete.is_none() {
                    if let Some(t) = app.paste_requested_at {
                        if t.elapsed() > Duration::from_secs(2) {
                            app.paste_requested_at = None;
                        } else if let Some(text) = frame.take_paste() {
                            app.paste_requested_at = None;
                            app.handle_pasted_text(text);
                        }
                    }
                }

                // Build unified scene graph (chrome + embedded editor viewport).
                chrome::build(frame, &mut app);
                if !app.settings_open && !app.search_focused && app.confirm_delete.is_none() {
                    let caret = app.editor.caret();
                    let surrounding = app
                        .editor
                        .doc()
                        .get(caret.block)
                        .map(|b| b.text.as_str())
                        .unwrap_or("");
                    let cursor_byte = caret.offset.min(surrounding.len()) as u32;
                    frame.set_text_context(surrounding, cursor_byte, true);
                    if let Some((x, y, w, h)) = app.editor_view.caret_rect() {
                        let origin = app.editor_rect;
                        frame.set_caret_rect(Rect {
                            x: x + origin.x,
                            y: y + origin.y,
                            w,
                            h,
                        });
                    }
                }

                // Demand-driven one-shot wakeup (Optics ADR-0178): keep idle
                // CPU at 0% while still hitting exact caret blink, autosave,
                // and notice expiry deadlines.
                if let Some(delay_ms) = app.next_wake_ms(frame.has_open_overlay()) {
                    optics_window::schedule_wake_ms(delay_ms);
                }
            }
        };

        let start = {
            let app = Rc::clone(&app);
            move |host: StartHost| -> bool {
                let mut app = app.borrow_mut();
                let device = host.optics_gfx_device();
                match TextEngine::new(&device) {
                    Ok(e) => {
                        app.engine = Some(e);
                        app.gfx_device = Some(device);
                    }
                    Err(e) => {
                        log::error!("text engine init failed: {e}");
                        return false;
                    }
                }
                // Chrome glyphs are registered on the ui context window owns;
                // the generational ids stay valid until the context is torn
                // down (Optics ADR-0174).
                app.icons = ChromeIcons::register(&mut host.ui());
                app.ui = Some(host.ui());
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
                app.ui = None;
            }
        };

        let result = Application::builder(config)
            .on_start(start)
            .on_stop(stop)
            .run(build);
        // Optics close events cannot be vetoed. A failed final save must
        // preserve a separate copy and still fail the process exit status.
        app.borrow_mut().finish_saving()?;
        result?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Input consumption (via safe `optics_ui::Input` read accessors).
    // ------------------------------------------------------------------

    /// Whether `(x, y)` falls inside the solved editor viewport bounds.
    fn point_in_editor(&self, x: f32, y: f32) -> bool {
        let r = self.editor_rect;
        r.w > 0.0 && r.h > 0.0 && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
    }

    fn consume_input(&mut self, frame: &mut Frame, input: &Input) {
        self.display_size = input.display_size();
        self.cursor = input.cursor();

        // When a popup menu or modal dialog is open, all input belongs to the
        // overlay — never leak clicks or keystrokes into the underlying editor.
        if self.confirm_delete.is_some() {
            if input.pressed_keys().any(|ev| ev.key == key::ESCAPE) {
                self.confirm_delete = None;
            }
            return;
        }
        let overlay_open = frame.has_open_overlay();
        if self.settings_open {
            if !overlay_open
                && input.pressed_keys().any(|e| {
                    e.key == key::ESCAPE
                        || (e.key == b',' as i32 && input.mods() & (mods::CTRL | mods::SUPER) != 0)
                })
            {
                self.settings_open = false;
            }
            return;
        }

        // Wheel scroll over the editor viewport scrolls the document; over the
        // notes panel the wheel belongs to `optics-ui`'s scroll widget.
        if !overlay_open {
            if self.point_in_editor(self.cursor.0, self.cursor.1) {
                let (_, scroll_px_y) = input.scroll_pixels();
                let (_, scroll_y) = input.scroll();
                if scroll_px_y != 0.0 {
                    self.editor_view.scroll_by(scroll_px_y);
                }
                if scroll_y != 0.0 {
                    self.editor_view.scroll_by(scroll_y * WHEEL_LINE_PX);
                }
            }
            if self.editor_view.preedit().is_none() && input.preedit().is_none() {
                self.consume_mouse(input);
            }
        }

        // The native search field owns text, IME and editing shortcuts while focused.
        if overlay_open {
            return;
        }
        let m = input.mods();
        let ctrl = m & (mods::CTRL | mods::SUPER) != 0;
        if self.search_focused {
            if input.preedit().is_none() && input.pressed_keys().any(|ev| ev.key == key::ESCAPE) {
                self.sidebar = Sidebar::Notes;
                if let Some(ui) = &mut self.ui {
                    ui.clear_focus();
                }
                return;
            }
            if ctrl && input.preedit().is_none() {
                for ev in input.pressed_keys() {
                    self.global_shortcut(ev.key);
                }
            }
            return;
        }
        let was_composing = self.editor_view.preedit().is_some();
        let text = strip_control_chars(input.text());
        if !text.is_empty() {
            if was_composing {
                self.history.break_coalesce();
            }
            self.apply_command(Command::InsertText { text });
            if was_composing {
                self.history.break_coalesce();
            }
        }
        // IME preedit is painted by the editor view; nothing to commit here.
        let new_preedit = input.preedit().map(|(s, c)| (s.to_string(), c));
        let composing = was_composing || new_preedit.is_some();
        if self.editor_view.preedit() != new_preedit.as_ref() {
            self.editor_view.set_preedit(new_preedit);
        }

        // Keys. `optics-ui` does not filter key events while an IME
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
            self.handle_key(frame, ev.key, ctrl, shift, alt);
        }
    }

    fn global_shortcut(&mut self, key_code: i32) -> bool {
        if key_code == b',' as i32 {
            self.settings_open = true;
            return true;
        }
        if key_code == b'f' as i32 {
            self.sidebar = Sidebar::Search;
            self.focus_search = true;
            self.sidebar_open = true;
            return true;
        }
        if key_code == b's' as i32 {
            self.save_now();
            return true;
        }
        // Ctrl+L toggles light/dark.
        if key_code == b'l' as i32 {
            self.toggle_theme();
            return true;
        }
        // Ctrl+\ toggles the notes sidebar for focus writing.
        if key_code == b'\\' as i32 {
            self.toggle_sidebar();
            return true;
        }
        // Ctrl+= / Ctrl+- adjusts editor body font size.
        if key_code == b'=' as i32 || key_code == b'+' as i32 {
            self.adjust_font_size(1.0);
            return true;
        }
        if key_code == b'-' as i32 {
            self.adjust_font_size(-1.0);
            return true;
        }
        if key_code == b'n' as i32 {
            self.new_document();
            return true;
        }
        false
    }
    fn handle_key(&mut self, frame: &mut Frame, key_code: i32, ctrl: bool, shift: bool, alt: bool) {
        // Vertical motion keeps a goal column; anything else resets it.
        if key_code != key::UP && key_code != key::DOWN {
            self.goal_column = None;
        }

        if ctrl && self.global_shortcut(key_code) {
            return;
        }
        let word_mod = if cfg!(target_os = "macos") {
            alt || ctrl
        } else {
            ctrl
        };
        // Ctrl+Z undo; Ctrl+Shift+Z or Ctrl+Y redo. The shift case must be
        // decided inside the `z` arm: testing `ctrl && key == z` alone
        // first would swallow Ctrl+Shift+Z and undo instead of redo.
        if ctrl && key_code == b'z' as i32 {
            if shift {
                self.redo();
            } else {
                self.undo();
            }
            return;
        }
        if ctrl && key_code == b'y' as i32 {
            self.redo();
            return;
        }
        if ctrl && key_code == b'b' as i32 {
            self.apply_command(Command::ToggleMark {
                kind: SpanKind::Bold,
            });
            return;
        }
        if ctrl && key_code == b'i' as i32 {
            self.apply_command(Command::ToggleMark {
                kind: SpanKind::Italic,
            });
            return;
        }
        if ctrl && key_code == b'a' as i32 {
            self.move_home_end(true, true, false);
            self.move_home_end(false, true, true);
            return;
        }
        if ctrl && key_code == b'c' as i32 {
            self.copy_selection(frame, false);
            return;
        }
        if ctrl && key_code == b'x' as i32 {
            self.copy_selection(frame, true);
            return;
        }
        if ctrl && key_code == b'v' as i32 {
            if let Some(bytes) = media::read_clipboard_image() {
                self.paste_image_bytes(&bytes, "image");
                return;
            }
            frame.request_paste();
            self.paste_requested_at = Some(Instant::now());
            return;
        }
        if ctrl && key_code == b'e' as i32 {
            // toggle code style on the focused block (paragraph <-> code)
            let is_code = self
                .editor
                .doc()
                .get(self.editor.caret().block)
                .is_some_and(|b| b.kind() == BlockKind::Code);
            let kind = if is_code {
                BlockKind::Paragraph
            } else {
                BlockKind::Code
            };
            self.apply_command(Command::SetBlockKind { kind });
            return;
        }
        if ctrl && key_code == b'm' as i32 {
            if shift {
                self.insert_image_pick();
                return;
            }
            // toggle display math on the focused block (paragraph <-> math)
            let is_math = matches!(
                self.editor
                    .doc()
                    .get(self.editor.caret().block)
                    .map(|b| b.kind()),
                Some(BlockKind::Math)
            );
            let kind = if is_math {
                BlockKind::Paragraph
            } else {
                BlockKind::Math
            };
            self.apply_command(Command::SetBlockKind { kind });
            return;
        }

        match key_code {
            key::TAB => self.apply_command(Command::Indent { out: !shift }),
            key::RETURN => {
                if shift {
                    self.apply_command(Command::InsertText {
                        text: "\n".to_string(),
                    });
                } else {
                    self.apply_command(Command::SplitBlock {
                        continue_markers: self.settings.continue_markers,
                    });
                }
            }
            key::BACKSPACE => {
                if word_mod {
                    self.apply_command(Command::BackspaceWord);
                } else {
                    self.apply_command(Command::Backspace);
                }
            }
            key::DELETE => {
                if word_mod {
                    self.apply_command(Command::DeleteWord);
                } else {
                    self.apply_command(Command::Delete);
                }
            }
            key::LEFT => self.move_focus(Dir::Left, shift, word_mod),
            key::RIGHT => self.move_focus(Dir::Right, shift, word_mod),
            key::UP => self.move_vertical(true, shift),
            key::DOWN => self.move_vertical(false, shift),
            key::HOME => self.move_home_end(true, ctrl, shift),
            key::END => self.move_home_end(false, ctrl, shift),
            key::ESCAPE => self.editor_view.set_preedit(None),
            _ => {}
        }
    }

    /// Set the caret, or extend the selection from the existing anchor.
    fn set_caret(&mut self, pos: terse_editor::editor::Position, extend: bool) {
        if extend {
            let anchor = self.editor.selection().anchor;
            self.editor.set_selection(Selection { anchor, focus: pos });
        } else {
            self.editor.set_selection(Selection::caret(pos));
        }
        self.editor_view.reset_blink();
    }

    /// The goal survives a short row and consecutive Shift+Up/Down presses.
    fn move_vertical(&mut self, up: bool, extend: bool) {
        if let Some((pos, goal, upstream)) = self.editor_view.visual_vertical(
            self.editor.doc(),
            self.editor.caret(),
            up,
            self.goal_column,
        ) {
            self.editor_view.set_upstream(upstream);
            self.goal_column = Some(goal);
            self.set_caret(pos, extend);
        }
    }

    /// Home/End move to the visual line's edges; with Ctrl, to the
    /// document's edges.
    fn move_home_end(&mut self, to_start: bool, doc_edge: bool, extend: bool) {
        if doc_edge {
            self.editor_view.set_upstream(false);
            self.editor.move_document_edge(to_start);
            let focus = self.editor.caret();
            self.set_caret(focus, extend);
            return;
        }
        let caret = self.editor.caret();
        match self.editor_view.visual_line_range(self.editor.doc(), caret) {
            Some((lo, hi)) => {
                self.editor_view.set_upstream(!to_start);
                let off = if to_start { lo } else { hi };
                self.set_caret(
                    terse_editor::editor::Position::new(caret.block, off),
                    extend,
                );
            }
            None => {
                self.editor.move_line_end(to_start);
                if !extend {
                    self.editor.collapse();
                }
                self.editor_view.reset_blink();
            }
        }
    }

    /// Copy the current selection to the system clipboard; with `cut`, also
    /// delete it (as an ordinary undoable edit).
    fn copy_selection(&mut self, frame: &mut Frame, cut: bool) {
        let Some(text) = self.selection_text() else {
            return;
        };
        frame.copy(&text);
        if cut {
            // Backspace with an active range is exactly "delete selection".
            self.apply_command(Command::Backspace);
        }
    }

    /// Plain-text extraction of the active selection across blocks.
    fn selection_text(&self) -> Option<String> {
        let sel = self.editor.selection();
        if sel.is_caret() {
            return None;
        }
        let doc = self.editor.doc();
        let coverage = sel.coverage(doc);
        let mut out = String::new();
        let mut first = true;
        for (i, block) in doc.blocks.iter().enumerate() {
            let Some(range) = coverage(i, block) else {
                continue;
            };
            if !first {
                out.push('\n');
            }
            out.push_str(block.text.get(range.anchor.offset..range.focus.offset)?);
            first = false;
        }
        Some(out)
    }

    /// Mouse interaction over the document canvas: click to place the caret,
    /// drag to select, double-click for word, triple-click for block.
    fn consume_mouse(&mut self, input: &Input) {
        let (cx, cy) = self.cursor;
        let pressed = input.mouse_pressed(MouseButton::Left);
        let down = input.mouse_down(MouseButton::Left);
        let released = input.mouse_released(MouseButton::Left);
        let origin = self.editor_rect;

        if pressed {
            if !self.point_in_editor(cx, cy) {
                return;
            }
            self.goal_column = None;
            let Some(pos) = self.hit_at(cx - origin.x, cy - origin.y) else {
                return;
            };
            let now = Instant::now();
            let repeated = self.last_click.is_some_and(|(t, p)| {
                now.duration_since(t) < Duration::from_millis(500) && p == pos
            });
            self.click_count = if repeated {
                (self.click_count % 3) + 1
            } else {
                1
            };
            self.last_click = Some((now, pos));
            let shift = input.mods() & mods::SHIFT != 0;
            match self.click_count {
                1 => {
                    if shift {
                        // Shift+click extends from the current anchor.
                        let anchor = self.editor.selection().anchor;
                        self.editor.set_selection(Selection { anchor, focus: pos });
                        self.drag_anchor = Some(anchor);
                    } else {
                        self.editor.set_selection(Selection::caret(pos));
                        self.drag_anchor = Some(pos);
                    }
                }
                2 => {
                    if let Some(b) = self.editor.doc().get(pos.block) {
                        let (s, e) = terse_editor::editor::word_range(&b.text, pos.offset);
                        self.editor.set_selection(Selection {
                            anchor: terse_editor::editor::Position::new(pos.block, s),
                            focus: terse_editor::editor::Position::new(pos.block, e),
                        });
                    }
                    self.drag_anchor = None;
                }
                _ => {
                    if let Some(b) = self.editor.doc().get(pos.block) {
                        self.editor.set_selection(Selection {
                            anchor: terse_editor::editor::Position::new(pos.block, 0),
                            focus: terse_editor::editor::Position::new(pos.block, b.text.len()),
                        });
                    }
                    self.drag_anchor = None;
                }
            }
            self.editor_view.reset_blink();
        } else if down {
            // Drag: extend the selection from the press anchor. Coordinates
            // outside the viewport clamp to the nearest edge, so dragging past
            // the window edges keeps working.
            if let Some(anchor) = self.drag_anchor {
                if let Some(focus) = self.hit_at(cx - origin.x, cy - origin.y) {
                    if focus != self.editor.selection().focus {
                        self.editor.set_selection(Selection { anchor, focus });
                        self.editor_view.reset_blink();
                    }
                }
            }
        } else if released {
            self.drag_anchor = None;
        }
    }

    /// Hit-test a viewport-space point through the last painted layout.
    fn hit_at(&mut self, x: f32, y: f32) -> Option<terse_editor::editor::Position> {
        let engine = self.engine.as_ref()?;
        let (pos, upstream) = self.editor_view.hit_test(engine, self.editor.doc(), x, y)?;
        self.editor_view.set_upstream(upstream);
        Some(pos)
    }

    fn move_focus(&mut self, dir: Dir, extend: bool, word: bool) {
        self.editor_view.set_upstream(dir == Dir::Left);
        if !extend && !self.editor.selection().is_caret() && !word {
            let (start, end) = self.editor.selection().ordered(self.editor.doc());
            self.set_caret(if dir == Dir::Left { start } else { end }, false);
            return;
        }
        if word {
            self.editor.move_word(dir);
        } else {
            self.editor.move_focus(dir);
        }
        if !extend {
            self.editor.collapse();
        }
        self.editor_view.reset_blink();
    }

    // ------------------------------------------------------------------
    // Editing + history
    // ------------------------------------------------------------------

    fn apply_command(&mut self, cmd: Command) {
        // SetSelection is caret-only movement; not pushed as doc-mutating tx.
        if let Command::SetSelection { sel } = &cmd {
            self.editor_view.set_upstream(false);
            self.editor.set_selection(*sel);
            self.editor_view.reset_blink();
            self.goal_column = None;
            return;
        }
        let rev_before = self.editor.doc().revision;
        let tx = match Transaction::apply(&mut self.editor, cmd) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("edit rejected: {e:?}");
                return;
            }
        };
        if tx.after_doc.revision == rev_before {
            // Caret-state-only command (e.g. arming a pending mark at a
            // collapsed caret): no undo entry, no autosave trigger.
            return;
        }
        self.history.push(tx);
        self.mark_dirty();
        self.editor_view.invalidate_layout();
        self.goal_column = None;
    }

    fn undo(&mut self) {
        if let Some((doc, sel)) = self.history.undo() {
            *self.editor.doc_mut() = doc;
            self.editor.set_selection(sel);
            self.editor.sanitize();
            self.editor_view.invalidate_layout();
            self.mark_dirty();
        }
    }

    fn redo(&mut self) {
        if let Some((doc, sel)) = self.history.redo() {
            *self.editor.doc_mut() = doc;
            self.editor.set_selection(sel);
            self.editor.sanitize();
            self.editor_view.invalidate_layout();
            self.mark_dirty();
        }
    }

    /// Recount only after a document change, never on caret or wheel frames.
    pub fn note_counts(&mut self) -> (usize, usize) {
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

    fn mark_dirty(&mut self) {
        self.note_counts = None;
        let now = Instant::now();
        self.dirty_since.get_or_insert(now);
        self.last_edit_at = Some(now);
        // More input during a failed save must not bypass the retry backoff.
        if self.save_state != SaveState::Error {
            self.save_state = SaveState::Modified;
        }
    }

    // ------------------------------------------------------------------
    // Document lifecycle
    // ------------------------------------------------------------------

    fn install_document(&mut self, doc: Doc) {
        self.note_counts = None;
        self.current_doc_id = Some(doc.id);
        self.editor = Editor::new(doc);
        self.history = History::new();
        self.editor_view = EditorView::new();
        self.editor_dl_signature = None;
        self.last_blob_scan = None;
        self.image_cache.clear_failures();
        self.goal_column = None;
        self.drag_anchor = None;
        self.last_click = None;
        self.paste_requested_at = None;
        self.dirty_since = None;
        self.last_edit_at = None;
        self.last_save_attempt = None;
        self.save_state = SaveState::Saved;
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

    /// Move a note to trash (soft delete). The open note being trashed gets
    /// a clean replacement (the next note, else a fresh one) so the editor
    /// never shows a document the store just hid.
    pub fn trash_note(&mut self, id: DocId) {
        let outcome = if self.current_doc_id != Some(self.editor.doc().id) {
            Err(terse_store::StoreError::Conflict(
                "active note and edit buffer disagree",
            ))
        } else if self.current_doc_id == Some(id) {
            self.store.trash_open_document(self.editor.doc()).map(Some)
        } else {
            self.store.trash_document(id).map(|()| None)
        };
        match outcome {
            Ok(replacement) => {
                log::info!("trashed document {}", id.0);
                if let Some(doc) = replacement {
                    self.install_document(doc);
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
    pub fn restore_note(&mut self, id: DocId) {
        match self.store.restore_document(id) {
            Ok(()) => {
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

    /// Ask the host for a save path and export `id` as Markdown there.
    /// Returns false when the user cancelled the picker.
    pub fn export_note_pick(&mut self, id: DocId) -> bool {
        let title = if self.current_doc_id == Some(id) {
            self.editor.doc().title()
        } else {
            self.docs
                .iter()
                .chain(&self.trashed)
                .find(|d| d.id == id)
                .map(|d| d.title.clone())
                .unwrap_or_default()
        };
        let title = if title.is_empty() { "untitled" } else { &title };
        let default_name = format!("{}.md", export_file_stem(title));
        match optics_window::FileDialog::new()
            .title("Export note as Markdown")
            .pick_save_path(Some(&default_name))
        {
            Ok(uri) => {
                // file:// URI → local path; the picker already ensured a
                // user-chosen destination, so an unmappable URI is the only
                // failure and it surfaces as a notice.
                match optics_window::file_uri_to_path(&uri) {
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
        match optics_window::FileDialog::new()
            .title("Insert image")
            .pick_path()
        {
            Ok(uri) => match optics_window::file_uri_to_path(&uri) {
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

    /// Ingest raw image bytes (e.g. from the OS clipboard) into the blob store
    /// and insert the resulting `![alt](blob://<hash>)` snippet as a normal
    /// undoable edit.
    fn paste_image_bytes(&mut self, bytes: &[u8], alt: &str) {
        match media::ingest_image_bytes(&self.store, bytes, alt) {
            Ok((meta, md)) => {
                self.apply_command(Command::Paste { text: md });
                self.set_notice(format!("Image archived ({} bytes).", meta.byte_len));
            }
            Err(e) => self.set_notice(format!("Could not paste image: {e}")),
        }
    }

    /// Handle pasted text from `optics-ui`. If the text is a single-line local
    /// image file path or `file://` URI, archive the image into the blob store
    /// instead of inserting a fragile local path.
    fn handle_pasted_text(&mut self, text: String) {
        if let Some(res) = media::try_ingest_pasted_image_path(&self.store, &text) {
            match res {
                Ok((meta, md)) => {
                    self.apply_command(Command::Paste { text: md });
                    self.set_notice(format!("Image archived ({} bytes).", meta.byte_len));
                }
                Err(e) => self.set_notice(format!("Could not paste image: {e}")),
            }
            return;
        }
        self.apply_command(Command::Paste { text });
    }

    // ------------------------------------------------------------------
    // Persistence / autosave
    // ------------------------------------------------------------------

    fn autosave_remaining(&self) -> Option<Duration> {
        autosave_delay(
            self.save_state,
            self.last_edit_at.map(|t| t.elapsed()),
            self.dirty_since.map(|t| t.elapsed()),
            self.last_save_attempt.map(|t| t.elapsed()),
        )
    }

    fn maybe_autosave(&mut self) {
        if self.autosave_remaining() == Some(Duration::ZERO) {
            self.save_now();
        }
    }

    fn save_now(&mut self) {
        let _ = self.try_save();
    }

    /// Persist the current buffer. On success the state becomes `Saved`;
    /// on failure `Error`, and the message is returned so callers deciding
    /// whether the buffer may be dropped can refuse (it never may).
    fn try_save(&mut self) -> Result<(), String> {
        let was_error = self.save_state == SaveState::Error;
        self.save_state = SaveState::Saving;
        self.last_save_attempt = None;
        let result = if self.current_doc_id == Some(self.editor.doc().id) {
            self.store.save_document(self.editor.doc())
        } else {
            Err(terse_store::StoreError::Conflict(
                "active note and edit buffer disagree",
            ))
        };
        match result {
            Ok(receipt) => {
                self.editor.doc_mut().mark_persisted(receipt.version());
                self.history.mark_persisted(receipt.version());
                self.dirty_since = None;
                self.last_edit_at = None;
                self.save_state = SaveState::Saved;
                if was_error {
                    // Replace the stale "Save failed" notice left by the
                    // previous attempt.
                    self.set_notice("Saved again.");
                }
                self.refresh_docs();
                Ok(())
            }
            Err(e) => {
                // A stale draft cannot become current just by waiting. Keep it
                // available for export and explicit retries without a timer loop.
                self.last_save_attempt = e.is_transient().then(Instant::now);
                log::error!("save failed: {e}");
                self.save_state = SaveState::Error;
                self.set_notice(format!("Save failed — your edit is kept. {e}"));
                Err(e.to_string())
            }
        }
    }

    /// Save now if there is anything unsaved — `Modified`, or `Error` from
    /// a previous failed attempt. `Ok(())` means the buffer is durable (or
    /// was already clean); `Err` means it is still unsaved and the caller
    /// must not drop it.
    fn flush_if_dirty(&mut self) -> Result<(), String> {
        if matches!(self.save_state, SaveState::Modified | SaveState::Error) {
            self.try_save()
        } else {
            Ok(())
        }
    }

    fn finish_saving(&mut self) -> Result<(), String> {
        let Err(save_error) = self.flush_if_dirty() else {
            return Ok(());
        };
        let recovery =
            write_recovery_copy(&self.store, self.editor.doc(), &recovery_dirs(&self.store));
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

    /// Surface a transient status-bar message (expires after NOTICE_TTL).
    fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some(msg.into());
        self.notice_at = Some(Instant::now());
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
                let document = if self.current_doc_id == Some(id) {
                    Ok(Some(self.editor.doc().clone()))
                } else {
                    self.store.load_document(id)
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
            Pending::InsertImage { path } => match media::ingest_image_file(&self.store, &path) {
                Ok((meta, md)) => {
                    self.apply_command(Command::Paste { text: md });
                    self.set_notice(format!("Image archived ({} bytes).", meta.byte_len));
                }
                Err(e) => self.set_notice(format!("Could not insert image: {e}")),
            },
        }
    }

    // ------------------------------------------------------------------
    // Paint
    // ------------------------------------------------------------------

    /// The caret this frame paints, or `None` while the blink phase is off.
    ///
    /// One function so the painted pixels and the repaint signature cannot
    /// disagree: `canvas_signature` hashes exactly this value.
    fn canvas_caret(&self) -> Option<terse_editor::editor::Position> {
        if self.search_focused || self.confirm_delete.is_some() || self.settings_open {
            return None;
        }
        // Always pass the caret while composing: the preedit is painted at the
        // caret position and would otherwise disappear mid-composition.
        if !self.settings.blink_caret
            || self.editor_view.caret_visible()
            || self.editor_view.preedit().is_some()
        {
            Some(self.editor.caret())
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
    fn canvas_signature(&self) -> u64 {
        self.editor_signature(self.display_size.0, self.display_size.1, 1.0)
    }

    fn editor_signature(&self, viewport_w: f32, viewport_h: f32, scale: f32) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |bytes: &[u8]| {
            for b in bytes {
                h ^= *b as u64;
                h = h.wrapping_mul(0x1000_0000_01b3);
            }
        };
        let selection = self.editor.selection();
        mix(&self.editor.doc().id.0.to_le_bytes());
        mix(&[self.editor_view.upstream() as u8]);
        mix(&self.editor.doc().revision.to_le_bytes());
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
        mix(&self.editor_view.scroll_offset().to_bits().to_le_bytes());
        if let Some((text, cursor)) = self.editor_view.preedit() {
            mix(&[2]);
            mix(&(*cursor as u64).to_le_bytes());
            mix(text.as_bytes());
        }
        mix(&viewport_w.to_bits().to_le_bytes());
        mix(&viewport_h.to_bits().to_le_bytes());
        mix(&scale.to_bits().to_le_bytes());
        mix(&self.settings.font_size.to_bits().to_le_bytes());
        mix(&self.image_cache.generation().to_le_bytes());
        mix(&[u8::from(self.dark)]);
        h
    }

    /// Drain finished background image decodes into GPU textures and queue any
    /// newly referenced `blob://` images in the current document.
    pub fn pump_images(&mut self) {
        let uploaded = self.image_cache.poll_uploads(self.gfx_device.as_ref());
        let scan_key = (self.current_doc_id, self.editor.doc().revision);
        if uploaded || self.last_blob_scan != Some(scan_key) {
            self.last_blob_scan = Some(scan_key);
            let refs = terse_store::blobs::extract_doc_blob_refs(self.editor.doc());
            for hash in refs {
                self.image_cache.request(&self.store, &hash);
                if let Some(dims) = self.image_cache.dims_of(&hash) {
                    self.editor_view.set_image_dims(hash, dims);
                }
            }
        }
    }

    /// Ensure `cached_editor_dl` reflects the current document, selection,
    /// caret, scroll, theme, scale, and viewport bounds (Optics ADR-0181).
    ///
    /// When the derived input fingerprint matches `editor_dl_signature`, this
    /// is an O(1) cache hit: no encoding runs and `editor_dl_revision` stays
    /// unchanged so `optics-ui` skips editor repainting completely.
    pub fn ensure_editor_display_list(&mut self, viewport_w: f32, viewport_h: f32, scale: f32) {
        let scale = scale.max(0.1);
        let viewport_w = viewport_w.max(1.0);
        let viewport_h = viewport_h.max(1.0);
        let sig = self.editor_signature(viewport_w, viewport_h, scale);
        if self.editor_dl_signature == Some(sig) && self.cached_editor_dl.is_some() {
            return;
        }

        let caret = self.canvas_caret();
        let Some(engine) = self.engine.as_ref() else {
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
        self.editor_view.configure(self.settings);

        let Ok(mut encoder) = optics_gfx::Encoder::new() else {
            return;
        };

        let theme = if self.dark {
            terse_render::Theme::dark()
        } else {
            terse_render::Theme::light()
        };
        let selection = self.editor.selection();
        let body_px = self.settings.font_size;
        let preedit: Option<(String, u32)> =
            self.editor_view.preedit().map(|(t, c)| (t.clone(), *c));
        let preedit_ref = preedit.as_ref().map(|(t, c)| (t.as_str(), *c));

        // Pure local logical coordinates (0, 0, viewport_w, viewport_h):
        // optics-ui applies origin translation, viewport clipping, and HiDPI scale.
        // Bracket in an `optics-text` upload batch (Optics ADR-0193) so all glyph
        // rasterisations for this frame coalesce into a single per-page GPU upload.
        engine.batch(|| {
            self.editor_view.paint_with_images(
                &mut encoder,
                engine,
                theme,
                self.editor.doc(),
                caret,
                selection,
                preedit_ref,
                viewport_w,
                viewport_h,
                body_px,
                Some(&mut self.image_cache),
            )
        });

        if let Ok(dl) = encoder.finish() {
            self.cached_editor_dl = Some(dl);
            self.editor_dl_signature = Some(self.editor_signature(viewport_w, viewport_h, scale));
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

        if self.settings.blink_caret
            && !self.settings_open
            && !overlay_open
            && !self.search_focused
            && self.confirm_delete.is_none()
        {
            if let Some(blink_ms) = self.editor_view.next_blink_ms() {
                arm(blink_ms);
            }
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
        self.dark = settings
            .theme_mode
            .resolve(Some(optics_window::system_prefers_dark()));
    }

    /// Share the editor palette with native controls.
    pub fn ui_theme(&self) -> Theme {
        let base = if self.dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let t = if self.dark {
            terse_render::Theme::dark()
        } else {
            terse_render::Theme::light()
        };
        let overlay_alpha = if self.dark { 0x58 } else { 0x26 };
        base.with_bg(rgba_to_color(t.sidebar))
            .with_fg(rgba_to_color(t.text))
            .with_accent(rgba_to_color(t.accent))
            .with_border(rgba_to_color(t.border))
            .with_hover(rgba_to_color(t.hover))
            .with_active(rgba_to_color(t.active))
            .with_surface(rgba_to_color(t.card))
            .with_surface_sunken(rgba_to_color(t.surface_sunken))
            .with_surface_elevated(rgba_to_color(t.card))
            .with_success(rgba_to_color(t.success()))
            .with_warning(rgba_to_color(t.warning()))
            .with_error(rgba_to_color(t.danger()))
            .with_overlay_shadow(Shadow::new(
                0.0,
                8.0,
                20.0,
                0.0,
                Color::rgba(0, 0, 0, overlay_alpha),
            ))
            .with_corner_radius(5.0)
            .with_border_width(0.0)
            .with_padding(10.0)
    }
}

fn rgba_to_color(c: Rgba) -> Color {
    Color::rgba(c.r, c.g, c.b, c.a)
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

/// Drop control characters a platform text path must never deliver: the C0
/// range and DEL (U+007F). Newline is kept (`Shift+Enter` delivers `"\n"`),
/// and C1 controls (U+0080..=U+009F) pass through as valid IME/clipboard text.
pub(crate) fn strip_control_chars(text: &str) -> String {
    if !text.chars().any(|c| c.is_ascii_control() && c != '\n') {
        return text.to_string();
    }
    text.chars()
        .filter(|c| !(c.is_ascii_control() && *c != '\n'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- control-character stripping at the platform text boundary ----------
    // The Delete-key regression: an older Optics window backend delivered
    // "\x7f" as committed text alongside the (correct) key event, so every
    // Delete press inserted an invisible byte into the document.

    #[test]
    fn strip_keeps_plain_and_multibyte_text() {
        assert_eq!(strip_control_chars("hello"), "hello");
        assert_eq!(strip_control_chars("héllo—世界"), "héllo—世界");
        assert_eq!(strip_control_chars(""), "");
    }

    #[test]
    fn strip_drops_del_byte() {
        assert_eq!(strip_control_chars("a\u{7f}b"), "ab");
        // the exact payload a Delete press produced pre-fix
        assert_eq!(strip_control_chars("\u{7f}"), "");
    }

    #[test]
    fn strip_drops_c0_but_keeps_newline() {
        assert_eq!(strip_control_chars("a\u{8}b\u{9}c"), "abc"); // BS, HT
        assert_eq!(strip_control_chars("a\rb"), "ab"); // CR
        assert_eq!(strip_control_chars("a\u{1b}b"), "ab"); // ESC
        // Shift+Enter inserts "\n" via the key path; it must survive.
        assert_eq!(strip_control_chars("a\nb"), "a\nb");
    }

    #[test]
    fn strip_keeps_c1_controls_as_ime_text() {
        // C1 (U+0080..=U+009F) arrives as good-faith IME/clipboard text
        // (e.g. U+0085 NEL); only the ASCII controls are stripped.
        assert_eq!(strip_control_chars("a\u{85}b"), "a\u{85}b");
        assert_eq!(strip_control_chars("a\u{9f}b"), "a\u{9f}b");
    }

    #[test]
    fn strip_mixed_payload_loses_only_controls() {
        // A composed frame's text_utf8 after the fix would never carry
        // these, but if it ever does, only the controls vanish.
        assert_eq!(strip_control_chars("你\u{7f}好"), "你好");
        assert_eq!(strip_control_chars("a\u{0}b\u{7f}c"), "abc");
    }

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

    fn test_app() -> App {
        App::new(Store::open_memory().unwrap()).unwrap()
    }

    #[test]
    fn continuous_edits_save_at_the_dirty_age_limit() {
        let mut app = test_app();
        app.apply_command(Command::InsertText { text: "A".into() });
        app.dirty_since = Some(Instant::now() - MAX_DIRTY_AGE);
        app.apply_command(Command::InsertText { text: "B".into() });
        assert_eq!(app.next_wake_ms(false), Some(1));
        app.maybe_autosave();
        assert_eq!(app.save_state, SaveState::Saved);
        assert_eq!(app.dirty_since, None);
        let loaded = app
            .store
            .load_document(app.editor.doc().id)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.body_text(), "AB");
        assert_eq!(loaded.base_version, app.editor.doc().base_version);
    }

    #[test]
    fn saved_edits_undo_and_redo_use_the_latest_version() {
        let mut app = test_app();
        app.apply_command(Command::SplitBlock {
            continue_markers: false,
        });
        let next = app.editor.doc().next_block_id();
        app.flush_if_dirty().unwrap();
        app.undo();
        assert_eq!(app.editor.doc().next_block_id(), next);
        app.flush_if_dirty().unwrap();
        app.redo();
        app.flush_if_dirty().unwrap();
        let loaded = app
            .store
            .load_document(app.editor.doc().id)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.base_version, 3);
        assert_eq!(loaded.next_block_id(), next);
        assert_eq!(loaded.blocks, app.editor.doc().blocks);
    }

    #[test]
    fn conflict_on_exit_saves_a_discoverable_draft_without_overwriting_the_note() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("notes.sqlite");
        let mut app = App::new(Store::create(&db).unwrap()).unwrap();
        let id = app.editor.doc().id;
        let mut other = app.store.load_document(id).unwrap().unwrap();
        other.blocks[0].text = "stored".into();
        app.store.save_document(&other).unwrap();
        app.apply_command(Command::InsertText {
            text: "unsaved".into(),
        });
        app.new_document();
        assert_eq!(app.current_doc_id, Some(id));
        assert_eq!(app.save_state, SaveState::Error);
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
        assert_eq!(reopened.editor.doc().body_text(), "stored");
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
        let copy = write_recovery_copy(&app.store, app.editor.doc(), &dirs).unwrap();
        assert!(copy.starts_with(&dirs[1]));
        assert_eq!(std::fs::read(file).unwrap(), b"untouched");
    }

    #[test]
    fn recovery_preserves_source_even_when_an_attachment_is_unavailable() {
        let app = test_app();
        let root = tempfile::tempdir().unwrap();
        let dirs = [root.path().join("recovery")];
        let mut draft = app.editor.doc().clone();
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
        let id = app.editor.doc().id;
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
        assert_eq!(app.save_state, SaveState::Modified);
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
        let id = app.current_doc_id.unwrap();
        app.trash_note(id);
        app.sidebar = Sidebar::Trash;
        app.confirm_delete = Some(id);
        let mut ui = optics_ui::Ui::headless().unwrap();
        app.icons = ChromeIcons::register(&mut ui);
        let mut input = Input::new((800., 600.), 0.016);
        for _ in 0..2 {
            ui.frame(&input, |f| chrome::build(f, &mut app));
        }
        assert_eq!(app.confirm_delete, Some(id));
        input.push_key(key::ESCAPE, true, false);
        ui.frame(&input, |f| app.consume_input(f, &input));
        assert!(app.confirm_delete.is_none());
        assert_eq!(app.store.list_trashed().unwrap()[0].id, id);
    }

    #[test]
    fn search_shortcut_focuses_field_and_settings_leave_note_untouched() {
        use optics_app::{HeadlessApp, HeadlessConfig};
        let state = RefCell::new(test_app());
        let mut host = HeadlessApp::builder(
            Config::new("Terse").unwrap().size(980, 700),
            HeadlessConfig::cpu(),
        )
        .on_start(|host| {
            let mut app = state.borrow_mut();
            app.icons = ChromeIcons::register(&mut host.ui());
            app.ui = Some(host.ui());
            true
        })
        .on_stop(|_| state.borrow_mut().ui = None)
        .start(|f, i| {
            let mut app = state.borrow_mut();
            app.consume_input(f, i);
            chrome::build(f, &mut app);
        })
        .unwrap();
        host.step_frames(2, 0.016).unwrap();
        host.press_key(b'f' as i32, mods::CTRL).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(state.borrow().search_focused);
        host.type_text("sunrise").unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert_eq!(state.borrow().search_buf.as_str(), "sunrise");
        host.press_key(b',' as i32, mods::CTRL).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(state.borrow().settings_open);
        host.click(optics_ui::A11yRole::Button, "+").unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert_eq!(state.borrow().settings.font_size, 18.);
        assert_eq!(state.borrow().store.load_settings().unwrap().font_size, 18.);
        host.type_text("ignored").unwrap();
        host.press_key(key::ESCAPE, 0).unwrap();
        host.step_frames(2, 0.016).unwrap();
        assert!(!state.borrow().settings_open);
        assert!(state.borrow().editor.doc().body_text().is_empty());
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
        app.editor.insert_text("- apples");
        let mut ui = optics_ui::Ui::headless().unwrap();
        let mut input = Input::new((980., 700.), 0.016);
        input.push_key(key::RETURN, true, false);
        ui.frame(&input, |f| app.consume_input(f, &input));
        assert_eq!(app.editor.doc().body_text(), "- apples\n");
        app.undo();
        assert_eq!(app.editor.doc().body_text(), "- apples");
        app.redo();
        assert_eq!(app.editor.doc().body_text(), "- apples\n");
    }

    #[test]
    fn sidebar_search_owns_typing_and_deletion() {
        let mut app = test_app();
        let mut ui = optics_ui::Ui::headless().unwrap();
        app.editor.insert_text("draft");
        app.search_focused = true;
        assert!(app.canvas_caret().is_none());
        let mut input = Input::new((800., 600.), 0.016);
        input
            .set_text("search")
            .push_key(key::BACKSPACE, true, false);
        ui.frame(&input, |f| app.consume_input(f, &input));
        assert_eq!(app.editor.doc().body_text(), "draft");
    }

    #[test]
    fn sidebar_search_tracks_notes_and_trash_across_restart() {
        let mut app = test_app();
        let id = app.current_doc_id.unwrap();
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
        app.editor.insert_text("- sdfads");
        let first = app.editor.caret().block;
        app.editor.split_block();
        let anchor = app.editor.caret();
        assert_eq!(anchor.offset, 2);
        app.move_vertical(true, true);
        assert_eq!(app.editor.selection().anchor, anchor);
        assert_eq!(
            app.editor.caret(),
            terse_editor::editor::Position::new(first, 2)
        );
        app.move_vertical(false, true);
        assert_eq!(app.editor.selection(), Selection::caret(anchor));
    }

    /// The full note-deletion lifecycle against a real (in-memory) store:
    /// trash removes the note from the list and swaps in a replacement
    /// editor target; restore brings it back; delete-forever needs the
    /// trashed status and removes it for good.
    #[test]
    fn trash_restore_delete_forever_lifecycle() {
        let mut app = test_app();
        app.new_document();
        app.new_document();
        assert!(app.docs.len() >= 2);

        // Trash the newest note (the one the editor holds).
        let victim = app.current_doc_id.unwrap();
        app.trash_note(victim);
        assert!(!app.docs.iter().any(|d| DocId(d.id.0) == victim));
        assert_eq!(app.trashed.len(), 1);
        // The editor never keeps the trashed note open.
        assert_ne!(app.current_doc_id, Some(victim));
        assert_eq!(app.save_state, SaveState::Saved);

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
    }

    #[test]
    fn a_stale_open_request_cannot_install_a_trash_preview() {
        let mut app = test_app();
        let removed = app.editor.doc().id;
        app.trash_note(removed);
        let replacement = app.editor.doc().id;
        app.apply_command(Command::InsertText {
            text: "keep".into(),
        });
        app.open_document(removed);
        assert_eq!(app.current_doc_id, Some(replacement));
        assert_eq!(app.editor.doc().body_text(), "keep");
        assert!(app.history.can_undo());
        assert_eq!(app.store.list_trashed().unwrap()[0].id, removed);
        app.restore_note(removed);
        app.open_document(removed);
        assert_eq!(app.current_doc_id, Some(removed));
        assert!(!app.history.can_undo());
    }

    #[test]
    fn failed_replacement_keeps_the_active_draft_and_rolls_back_the_trash() {
        let mut app = test_app();
        let original = app.editor.doc().id;
        app.apply_command(Command::InsertText {
            text: "stored".into(),
        });
        app.flush_if_dirty().unwrap();
        let version = app.editor.doc().base_version;
        app.apply_command(Command::InsertText {
            text: " edit".into(),
        });
        app.store
            .conn()
            .execute_batch(
                "CREATE TRIGGER no_replacement BEFORE INSERT ON documents
             BEGIN SELECT RAISE(ABORT, 'could not allocate a note'); END;",
            )
            .unwrap();

        app.trash_note(original);
        assert_eq!(app.current_doc_id, Some(original));
        assert_eq!(app.editor.doc().body_text(), "stored edit");
        assert_eq!(app.save_state, SaveState::Modified);
        assert!(app.notice.as_deref().unwrap().contains("Could not trash"));
        assert!(app.store.list_trashed().unwrap().is_empty());
        assert_eq!(app.store.list_documents().unwrap()[0].id, original);
        assert_eq!(app.store.search_documents("stored").unwrap().len(), 1);
        let persisted = app.store.load_document(original).unwrap().unwrap();
        assert_eq!(persisted.base_version, version);
        assert_eq!(persisted.body_text(), "stored");

        app.store
            .conn()
            .execute_batch("DROP TRIGGER no_replacement")
            .unwrap();
        app.trash_note(original);
        assert_ne!(app.current_doc_id, Some(original));
        assert_eq!(app.save_state, SaveState::Saved);
        let trashed = app.store.load_document(original).unwrap().unwrap();
        assert_eq!(trashed.body_text(), "stored edit");
        assert_eq!(trashed.base_version, version + 2);
        assert_eq!(app.store.list_trashed().unwrap()[0].id, original);
    }

    /// Trashing the last remaining note seeds a fresh one so the editor is
    /// never left without a document.
    #[test]
    fn trashing_last_note_seeds_a_fresh_one() {
        let mut app = test_app();
        let only = app.current_doc_id.unwrap();
        // Empty the workspace down to this one note.
        for d in app.docs.clone() {
            let id = DocId(d.id.0);
            if id != only {
                app.trash_note(id);
            }
        }
        assert_eq!(app.docs.len(), 1);

        app.trash_note(only);
        assert!(app.trashed.iter().any(|d| DocId(d.id.0) == only));
        // A replacement exists immediately.
        assert_eq!(app.docs.len(), 1);
        let fresh = app.current_doc_id.unwrap();
        assert_ne!(fresh, only);
        assert_eq!(app.save_state, SaveState::Saved);
    }

    /// Edits survive a failed flush: the document switch aborts and the
    /// buffer is still there once the store recovers.
    #[test]
    fn failed_flush_aborts_document_switch() {
        let mut app = test_app();
        app.new_document();
        let original_id = app.current_doc_id.unwrap();
        app.apply_command(Command::InsertText {
            text: "keep me".into(),
        });
        assert_eq!(app.save_state, SaveState::Modified);

        // An unrelated active id must never redirect writes to another note.
        app.current_doc_id = Some(DocId(1_000_000));
        app.new_document();

        // Switch aborted: same editor, same doc id, error surfaced.
        assert_eq!(app.current_doc_id, Some(DocId(1_000_000)));
        assert_eq!(app.save_state, SaveState::Error);
        assert!(app.editor.doc().body_text().contains("keep me"));
        assert!(
            app.notice
                .as_deref()
                .is_some_and(|n| n.contains("staying here"))
        );

        // The store is healthy again: the buffer flushes, nothing lost.
        app.current_doc_id = Some(original_id);
        assert!(app.flush_if_dirty().is_ok());
        assert_eq!(app.save_state, SaveState::Saved);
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
        let original_id = app.editor.doc().id;
        app.apply_command(Command::InsertText {
            text: "retry me".into(),
        });
        app.store.conn().busy_timeout(Duration::ZERO).unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        app.last_edit_at = Some(Instant::now() - Duration::from_secs(2));
        app.maybe_autosave();
        assert_eq!(app.save_state, SaveState::Error);

        // Within the backoff window there is no immediate retry...
        app.maybe_autosave();
        assert_eq!(app.save_state, SaveState::Error);

        // ...but after it (and with a healthy store) the retry lands.
        assert!(app.autosave_remaining().is_some());
        other.execute_batch("ROLLBACK").unwrap();
        app.last_save_attempt = Some(Instant::now() - SAVE_RETRY_DELAY - Duration::from_millis(50));
        app.maybe_autosave();
        assert_eq!(app.save_state, SaveState::Saved);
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
        let mut last = app.canvas_signature();

        // Typing.
        app.apply_command(Command::InsertText {
            text: "alpha".into(),
        });
        let after_typing = app.canvas_signature();
        assert_ne!(after_typing, last, "typing must change the signature");
        last = after_typing;

        // Deleting.
        app.apply_command(Command::Backspace);
        let after_delete = app.canvas_signature();
        assert_ne!(after_delete, last, "deleting must change the signature");
        last = after_delete;

        // Undo and redo reach the document directly, not via apply_command.
        app.undo();
        let after_undo = app.canvas_signature();
        assert_ne!(after_undo, last, "undo must change the signature");
        last = after_undo;
        app.redo();
        let after_redo = app.canvas_signature();
        assert_ne!(after_redo, last, "redo must change the signature");
        last = after_redo;

        // Caret motion alone changes the painted caret position.
        app.move_focus(Dir::Left, false, false);
        assert_ne!(app.canvas_signature(), last, "caret motion must be visible");

        // Scrolling changes which text is under the viewport. `scroll_by`
        // subtracts from the offset, so scrolling down needs a negative delta.
        let before_scroll = app.canvas_signature();
        app.editor_view.scroll_by(-32.0);
        assert_ne!(
            app.canvas_signature(),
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
        let baseline = app.canvas_signature();
        // Repeat the read: the signature must be a pure function of state.
        assert_eq!(baseline, app.canvas_signature());
        // Reading the document, listing docs, or checking save state must not
        // perturb it — they are not canvas inputs.
        let _ = app.store.list_documents();
        let _ = app.editor.doc().body_text();
        assert_eq!(baseline, app.canvas_signature());
    }

    /// A caret that blinks must reach the signature, because the blink changes
    /// two pixels of accent. This is the property that keeps the caret visible
    /// *without* a permanently-true dirty flag.
    #[test]
    fn canvas_signature_tracks_the_caret_phase() {
        let mut app = test_app();
        app.new_document();
        // Two signatures one blink half-cycle apart must differ: the caret is
        // either painted or not.
        let first = app.canvas_signature();
        app.editor_view.reset_blink();
        // `reset_blink` pins the phase visible, so re-reading is stable...
        assert_eq!(first, app.canvas_signature());
        // ...and the composed caret (after an edit) is a different value from
        // the hidden one, which is what the signature hashes.
        app.apply_command(Command::InsertText { text: "x".into() });
        assert_ne!(first, app.canvas_signature());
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
        app.editor_view.reset_blink();
        let on = app.canvas_signature();
        assert_eq!(on, app.canvas_signature());
        assert!(
            app.canvas_caret().is_some(),
            "a fresh blink is in its visible half"
        );

        // Wait past the half-cycle: the phase flips, so the painted caret
        // disappears and the signature must move.
        std::thread::sleep(std::time::Duration::from_millis(560));
        let off = app.canvas_signature();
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
        assert_eq!(app.editor.doc().blocks[0].text, "alpha beta gamma");
        assert_eq!(app.editor.caret().offset, 16);

        // Word backspace: removes "gamma"
        app.apply_command(Command::BackspaceWord);
        assert_eq!(app.editor.doc().blocks[0].text, "alpha beta ");
        assert_eq!(app.editor.caret().offset, 11);

        // Word move left: jumps to "beta" (offset 6)
        app.move_focus(Dir::Left, false, true);
        assert_eq!(app.editor.caret().offset, 6);

        // Word move left with extend: selects "alpha " from anchor 6 to focus 0
        app.move_focus(Dir::Left, true, true);
        assert_eq!(app.editor.selection().anchor.offset, 6);
        assert_eq!(app.editor.selection().focus.offset, 0);

        // Collapse to start
        app.editor.collapse();
        assert_eq!(app.editor.caret().offset, 0);

        // Word delete forward: removes "alpha"
        app.apply_command(Command::DeleteWord);
        assert_eq!(app.editor.doc().blocks[0].text, " beta ");
        assert_eq!(app.editor.caret().offset, 0);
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
        let mut ui = optics_ui::Ui::headless().unwrap();
        ui.frame(&Input::new((640., 480.), 0.016), |frame| {
            app.handle_key(frame, b'a' as i32, true, false, false);
        });
        let original = app.editor.selection();
        assert_eq!(app.selection_text().as_deref(), Some("**one**\n中文"));
        let counts = app.note_counts();
        app.apply_command(Command::InsertText { text: "x".into() });
        assert_eq!(app.note_counts(), (1, 1));
        app.undo();
        assert_eq!(app.editor.selection(), original);
        assert_eq!(app.note_counts(), counts);
        app.redo();
        assert_eq!(app.editor.doc().body_text(), "x");
        assert_eq!(app.editor.caret().offset, 1);
    }

    #[test]
    fn ime_commit_is_one_undo_step_and_return_does_not_split_the_block() {
        let mut app = test_app();
        let mut ui = optics_ui::Ui::headless().unwrap();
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
        assert_eq!(app.editor.doc().body_text(), "a中b");
        app.undo();
        assert_eq!(app.editor.doc().body_text(), "a中");
        app.undo();
        assert_eq!(app.editor.doc().body_text(), "a");
        assert_eq!(app.editor.caret().offset, 1);
    }

    #[test]
    fn switching_documents_drops_transient_view_state() {
        let mut app = test_app();
        let first = app.editor.doc().id;
        let signature = app.canvas_signature();
        app.editor_view.set_preedit(Some(("未提交".into(), 3)));
        app.editor_view.scroll_by(-300.);
        app.goal_column = Some(SourceColumn::at("abc", 2));
        app.new_document();
        assert_ne!(app.editor.doc().id, first);
        assert_ne!(app.canvas_signature(), signature);
        assert!(app.editor_view.preedit().is_none());
        assert_eq!(app.editor_view.scroll_offset(), 0.);
        assert!(app.goal_column.is_none());
    }
}
