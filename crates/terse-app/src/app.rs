//! The application: owns store + editor state, drives the `optics-app`
//! lifecycle (start / build / record / stop) closures, and routes input to
//! whichever view is active.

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

use terse_editor::editor::{Dir, Selection};
use terse_editor::history::History;
use terse_editor::markdown;
use terse_editor::span::SpanKind;
use terse_editor::tx::{Command, Transaction};
use terse_editor::{BlockKind, Doc, DocId, Editor};
use terse_render::{Rgba, TextEngine};
use terse_store::{
    CaptureIntent, CaptureStatus, DocumentSummary, SearchHit, Settings, Store, ThemeMode,
};

use crate::chrome;
use crate::editor_view::{EditorMetrics, EditorView};
use crate::icons::ChromeIcons;

/// The four top-level destinations (plan §7.1). Note/Editor is the primary destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Editor,
    Today,
    Inbox,
    Library,
}

impl Nav {
    pub fn label(self) -> &'static str {
        match self {
            Nav::Editor => "Note",
            Nav::Today => "Today",
            Nav::Inbox => "Inbox",
            Nav::Library => "Library",
        }
    }
}

/// Save state shown in the status bar.
///
/// The edit buffer stays authoritative until a save lands; the machine is
/// built so a failed save can never silently drop edits:
///
/// - `Saved` → `Modified` on any edit ([`App::mark_dirty`]).
/// - `Modified` → `Saving` once the buffer has been idle for
///   [`AUTOSAVE_DELAY`], on Ctrl+S, or on a flush (doc switch / exit).
/// - `Error` → `Saving` when retried: [`SAVE_RETRY_DELAY`] after the last
///   failed attempt, or immediately on Ctrl+S / flush.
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
    /// Export doc id → write it as markdown at the path.
    Export {
        id: DocId,
        path: PathBuf,
    },
}

/// The whole application state. Held in an `Rc<RefCell<>>` because `optics-app`
/// takes the build and record closures separately.
pub struct App {
    pub store: Store,
    pub nav: Nav,
    /// Whether the Editor's notes list panel is expanded (`Ctrl+\` toggles).
    pub sidebar_open: bool,
    /// Active segment in Library (`0` = Documents, `1` = Trash).
    pub library_tab: usize,
    /// Resolved dark flag for this session: the persisted theme mode
    /// (ADR-0013) resolved against the system preference. Kept as a plain
    /// bool because every paint site only ever asks "dark or light".
    pub dark: bool,
    /// Persisted user preferences (theme mode, font size). Mutated via
    /// [`App::set_settings`], which re-resolves [`App::dark`] and writes
    /// through to the store's `meta` table.
    pub settings: Settings,

    // Document / editor
    pub editor: Editor,
    history: History,
    pub current_doc_id: Option<DocId>,
    pub docs: Vec<DocumentSummary>,
    pub save_state: SaveState,
    last_edit_at: Option<Instant>,
    last_save_attempt: Option<Instant>,

    // Inbox
    pub captures: Vec<terse_store::CaptureRow>,

    // Search
    pub search_buf: TextBuf,
    pub search_hits: Vec<SearchHit>,
    pub search_focused: bool,

    // Library selection + trash
    /// Selected note in the Library documents list, tracked by doc id (the
    /// list reorders on every save — an index could go stale and point at
    /// the wrong note). This row is the Delete-key target.
    pub selected_doc: Option<DocId>,
    /// Trashed documents shown in the Library's Trash section.
    pub trashed: Vec<DocumentSummary>,
    /// A destructive "delete forever" awaiting confirmation in the modal.
    /// Kept as app state, not popup state, so the modal body is built
    /// unconditionally every frame (`optics-ui` retains open/close by id).
    pub confirm_delete: Option<DocId>,
    /// Whether the confirm modal has already been opened for the current
    /// [`App::confirm_delete`]. `optics-ui` dismisses transients (Escape,
    /// outside click) in its *post-build* pass, so an unconditional
    /// `place_open` would instantly reopen a dialog the user just dismissed.
    pub(crate) confirm_modal_shown: bool,

    // Capture composer
    pub capture_buf: TextBuf,
    pub capture_intent: CaptureIntent,
    /// Ctrl/Cmd+Enter in the Inbox requests a capture commit; honoured
    /// after the frame's chrome build (see the build closure in `run`).
    capture_commit_requested: bool,
    /// A bare Delete press in the Library requested "trash the selected
    /// note". Honoured after the chrome build so the search field's focus
    /// state is fresh (a focused textfield owns its Delete presses).
    library_delete_requested: bool,

    // Renderer (created in StartHost, released in StopHost)
    engine: Option<TextEngine>,
    /// Chrome glyphs registered on the window's `optics-ui` context in
    /// `StartHost` (Optics ADR-0174: icons are per-context, not process-global).
    pub icons: ChromeIcons,
    pub editor_view: EditorView,
    /// Cached immutable display list for the embedded editor viewport (Optics ADR-0181).
    pub cached_editor_dl: Option<optics_gfx::DisplayList>,
    /// Monotonic revision passed to `Frame::viewport` for localized damage tracking.
    pub editor_dl_revision: u64,
    /// Fingerprint of the inputs used to record `cached_editor_dl` (ADR-0026).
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
    goal_x: Option<f32>,
    /// Set when Ctrl+V asked the host for clipboard text; the build closure
    /// drains the paste queue only while a request we made is outstanding
    /// (with a timeout), so a payload meant for a UI text widget is never
    /// stolen, and a payload arriving on a later frame (Win32/Cocoa) still
    /// lands.
    paste_requested_at: Option<Instant>,
}

const AUTOSAVE_DELAY: Duration = Duration::from_millis(800);
/// Backoff before autosave retries a failed save.
const SAVE_RETRY_DELAY: Duration = Duration::from_secs(5);
/// How long a status-bar notice stays visible.
const NOTICE_TTL: Duration = Duration::from_secs(6);
/// Wheel-step → pixel multiplier.
const WHEEL_LINE_PX: f32 = 48.0;

impl App {
    /// Resolve the workspace path under the user's data dir and open the store.    ///
    /// Open the workspace at `db` (already resolved by the CLI layer) with
    /// integrity self-heal. A corrupt database (failed open/migrate, or a
    /// failed integrity check) is moved aside and recreated once — a
    /// GUI-launched user otherwise sees only a silent exit with no recovery
    /// path. If the retry also fails the error propagates and the app exits
    /// as before.
    fn open_store(db: &Path) -> Result<crate::workspace::Opened, Box<dyn std::error::Error>> {
        let opened = crate::workspace::open(db, |_| false)?;
        log::info!("workspace at {}", db.display());
        Ok(opened)
    }

    /// Keep a small rotation of consistent database snapshots under
    /// `backups/` (plan §12.1, §12.3). At most one snapshot per ~day; prune
    /// to the newest few. Best-effort: a failed backup only logs, it never
    /// blocks startup.
    #[cfg(test)]
    fn rolling_backup(store: &Store, data_dir: &Path) {
        const KEEP: usize = 5;
        /// Minimum age of the newest snapshot before another one is taken.
        const MIN_INTERVAL_SECS: u64 = 20 * 3600;
        let dir = data_dir.join("backups");
        let mut snaps: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("workspace-") && n.ends_with(".sqlite"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        snaps.sort();
        if let Some(newest) = snaps.last() {
            // Gate on the timestamp embedded in the filename (not mtime,
            // which file copies can falsify).
            let fresh = newest
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("workspace-"))
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|ts| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    now.saturating_sub(ts) < MIN_INTERVAL_SECS
                });
            if fresh {
                return;
            }
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log::warn!("backup: cannot create {}: {e}", dir.display());
            return;
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let dest = dir.join(format!("workspace-{ts}.sqlite"));
        if let Err(e) = store.backup_to(&dest) {
            log::warn!("backup to {} failed: {e}", dest.display());
            return;
        }
        log::info!("workspace backup at {}", dest.display());
        snaps.push(dest);
        while snaps.len() > KEEP {
            let oldest = snaps.remove(0);
            if let Err(e) = std::fs::remove_file(&oldest) {
                log::warn!("backup: cannot prune {}: {e}", oldest.display());
            }
        }
    }

    /// Move a suspect database (and its `-wal`/`-shm` siblings) aside to
    /// `<name>.corrupt-<unix-ts>` and open a fresh, empty database in its
    /// place. The old files are kept on disk for manual recovery.
    #[cfg(test)]
    fn quarantine_and_reopen(db: &Path) -> Result<Store, Box<dyn std::error::Error>> {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        for suffix in ["", "-wal", "-shm"] {
            let mut raw = db.as_os_str().to_os_string();
            raw.push(suffix);
            let path = PathBuf::from(raw);
            if !path.exists() {
                continue;
            }
            let mut aside = path.as_os_str().to_os_string();
            aside.push(format!(".corrupt-{ts}"));
            let aside = PathBuf::from(aside);
            std::fs::rename(&path, &aside)?;
            log::error!(
                "moved corrupt database {} to {}",
                path.display(),
                aside.display()
            );
            eprintln!(
                "terse: the database at {} appears corrupt; moved it to {} and started fresh",
                path.display(),
                aside.display()
            );
        }
        Ok(Store::open(db)?)
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(store: Store) -> Self {
        Self::new(store).expect("in-memory store app init")
    }

    fn new(store: Store) -> Result<Self, Box<dyn std::error::Error>> {
        let docs = store.list_documents()?;
        let captures = store.list_captures()?;
        // Persisted preferences (ADR-0013): the theme mode comes from the
        // workspace, resolved against the system preference; unknown or
        // missing values already fell back to defaults in the loader.
        let settings = store.load_settings().unwrap_or_default();
        let dark = settings
            .theme_mode
            .resolve(Some(optics_window::system_prefers_dark()));
        // Note creation and note browsing are first-class citizens:
        // Default startup screen is the note editor. If a note exists, load the latest;
        // if none exist, initialize a fresh note ready for immediate writing.
        let (editor, current_doc_id) = if let Some(first) = docs.first() {
            let doc = store
                .load_document(DocId(first.id.0))?
                .unwrap_or_else(|| Doc::empty(DocId(first.id.0)));
            (Editor::new(doc), Some(DocId(first.id.0)))
        } else {
            let id = store.create_document("Untitled")?;
            let doc = store.load_document(id)?.unwrap_or_else(|| Doc::empty(id));
            (Editor::new(doc), Some(id))
        };
        let docs = store.list_documents()?;
        Ok(Self {
            store,
            nav: Nav::Editor,
            sidebar_open: true,
            library_tab: 0,
            dark,
            settings,
            editor,
            history: History::new(),
            current_doc_id,
            docs,
            save_state: SaveState::Saved,
            last_edit_at: None,
            last_save_attempt: None,
            captures,
            search_buf: TextBuf::new(128, ""),
            search_hits: Vec::new(),
            search_focused: false,
            selected_doc: None,
            trashed: Vec::new(),
            confirm_delete: None,
            confirm_modal_shown: false,
            capture_buf: TextBuf::new(4096, ""),
            capture_intent: CaptureIntent::JustSave,
            capture_commit_requested: false,
            library_delete_requested: false,
            engine: None,
            icons: ChromeIcons::NONE,
            editor_view: EditorView::new(),
            cached_editor_dl: None,
            editor_dl_revision: 0,
            editor_dl_signature: None,
            editor_rect: Rect::ZERO,
            pending: Pending::None,
            notice: None,
            notice_at: None,
            // Matches the configured window size in `run`; corrected from
            // real input on the first frame.
            display_size: (1080.0, 720.0),
            cursor: (0.0, 0.0),
            drag_anchor: None,
            last_click: None,
            click_count: 0,
            goal_x: None,
            paste_requested_at: None,
        })
    }

    /// Entry point: open the store, seed state, and run the optics-app loop.
    pub fn run(db_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let opened = Self::open_store(db_path)?;
        let store = opened.store;
        if !opened.notice.is_empty() {
            log::warn!("{}", opened.notice);
        }
        let app: Rc<RefCell<App>> = Rc::new(RefCell::new(App::new(store)?));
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
            move |frame: &mut Frame, input: &Input| {
                let mut app = app.borrow_mut();
                app.consume_input(frame, input);
                app.apply_pending();
                app.maybe_autosave();
                app.expire_notice();

                // Clipboard + IME plumbing for the custom editor surface
                // (it renders no optics-ui text widgets, so it drains the paste
                // queue itself, publishes its surrounding-text context so
                // Wayland text-input-v3 activates, and reports its caret rect).
                if app.nav == Nav::Editor {
                    if let Some(t) = app.paste_requested_at {
                        if t.elapsed() > Duration::from_secs(2) {
                            app.paste_requested_at = None;
                        } else if let Some(text) = frame.take_paste() {
                            app.paste_requested_at = None;
                            app.apply_command(Command::Paste { text });
                        }
                    }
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

                // Build unified scene graph (chrome + embedded editor viewport).
                chrome::build(frame, &mut app);

                // A capture commit requested via Ctrl/Cmd+Enter runs after
                // the chrome build, so the textarea can't re-insert the
                // Return as a newline into the freshly cleared buffer.
                if std::mem::take(&mut app.capture_commit_requested) {
                    app.commit_capture();
                }

                // A Library Delete runs after the chrome build: by then the
                // search field has been rebuilt, so its focus state (and
                // only its) decides whether the key belonged to it.
                if std::mem::take(&mut app.library_delete_requested) && !app.search_focused {
                    app.trash_selected_note();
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
                true
            }
        };

        let stop = {
            let app = Rc::clone(&app);
            move |_host: StopHost| {
                let mut app = app.borrow_mut();
                app.cached_editor_dl = None;
                app.editor_dl_signature = None;
                app.engine = None;
                app.icons = ChromeIcons::NONE;
            }
        };

        let result = Application::builder(config)
            .on_start(start)
            .on_stop(stop)
            .run(build);
        // Flush any dirty buffer on exit (crash-recovery hygiene). An
        // earlier failed save (Error state) is retried here too; if it
        // still fails, say so — the UI is already gone at this point.
        if let Err(e) = app.borrow_mut().flush_if_dirty() {
            log::error!("could not save on exit: {e}");
            eprintln!("terse: unsaved changes could not be written: {e}");
        }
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
        let overlay_open = frame.has_open_overlay();

        // Wheel scroll over the editor viewport scrolls the document; over the
        // notes panel the wheel belongs to `optics-ui`'s scroll widget.
        if self.nav == Nav::Editor && !overlay_open {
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
            self.consume_mouse(input);
        }

        // Text input (committed UTF-8) → editor when in Editor nav and no overlay is active.
        if self.nav == Nav::Editor && !overlay_open {
            let text = strip_control_chars(input.text());
            if !text.is_empty() {
                self.apply_command(Command::InsertText { text });
            }
            // IME preedit is painted by the editor view; nothing to commit here.
            let new_preedit = input.preedit().map(|(s, c)| (s.to_string(), c));
            let composing = new_preedit.is_some();
            if self.editor_view.preedit() != new_preedit.as_ref() {
                self.editor_view.set_preedit(new_preedit);
            }

            // Keys. `optics-ui` does not filter key events while an IME
            // composition is active, so swallow them here: Return,
            // Backspace and the arrows belong to the IME's candidate
            // window. Only Escape passes through (it cancels the
            // preedit). Committed text still arrives via `input.text()`.
            let m = input.mods();
            let ctrl = m & (mods::CTRL | mods::SUPER) != 0;
            let shift = m & mods::SHIFT != 0;
            let alt = m & mods::ALT != 0;
            for ev in input.pressed_keys() {
                if composing && ev.key != key::ESCAPE {
                    continue;
                }
                self.handle_key(frame, ev.key, ctrl, shift, alt);
            }
        }

        // Ctrl/Cmd+Enter commits the capture composer. The commit is deferred
        // to after this frame's chrome build: the textarea would otherwise
        // insert this Return as a newline into the freshly cleared buffer.
        if self.nav == Nav::Inbox {
            let ctrl = input.mods() & (mods::CTRL | mods::SUPER) != 0;
            for ev in input.pressed_keys() {
                if ctrl && ev.key == key::RETURN {
                    self.capture_commit_requested = true;
                }
            }
        }

        // Delete in the Library trashes the selected note (restore lives in
        // the Trash section). Deferred like the capture commit: UI text
        // widgets (the search field) also listen for Delete, so the key must
        // not be double-applied before the frame's chrome build runs.
        if self.nav == Nav::Library {
            for ev in input.pressed_keys() {
                if ev.key != key::DELETE {
                    continue;
                }
                if input.mods() & (mods::CTRL | mods::SUPER | mods::SHIFT | mods::ALT) != 0 {
                    continue;
                }
                self.library_delete_requested = true;
                break;
            }
        }
    }

    fn handle_key(&mut self, frame: &mut Frame, key_code: i32, ctrl: bool, shift: bool, alt: bool) {
        // Vertical motion keeps a goal column; anything else resets it.
        if key_code != key::UP && key_code != key::DOWN {
            self.goal_x = None;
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
        if ctrl && key_code == b's' as i32 {
            self.save_now();
            return;
        }
        // Ctrl+L toggles light/dark (ADR-0013).
        if ctrl && key_code == b'l' as i32 {
            self.toggle_theme();
            return;
        }
        // Ctrl+\ toggles the notes sidebar for focus writing.
        if ctrl && key_code == b'\\' as i32 {
            self.toggle_sidebar();
            return;
        }
        // Ctrl+= / Ctrl+- adjusts editor body font size.
        if ctrl && (key_code == b'=' as i32 || key_code == b'+' as i32) {
            self.adjust_font_size(1.0);
            return;
        }
        if ctrl && key_code == b'-' as i32 {
            self.adjust_font_size(-1.0);
            return;
        }
        if ctrl && key_code == b'n' as i32 {
            self.new_document();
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
        if ctrl && key_code == b'c' as i32 {
            self.copy_selection(frame, false);
            return;
        }
        if ctrl && key_code == b'x' as i32 {
            self.copy_selection(frame, true);
            return;
        }
        if ctrl && key_code == b'v' as i32 {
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
                    self.apply_command(Command::SplitBlock);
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

    /// Up/down move by *visual* line through the retained layout, keeping a
    /// goal column across consecutive presses. Falls back to block-wise
    /// motion before the first paint (no text engine yet).
    fn move_vertical(&mut self, up: bool, extend: bool) {
        let caret = self.editor.caret();
        let moved = self.engine.as_ref().and_then(|engine| {
            self.editor_view
                .visual_vertical(engine, self.editor.doc(), caret, up, self.goal_x)
        });
        match moved {
            Some((pos, goal)) => {
                self.goal_x = Some(goal);
                self.set_caret(pos, extend);
            }
            None if self.engine.is_none() => {
                self.editor.move_block(up);
                if !extend {
                    self.editor.collapse();
                }
                self.editor_view.reset_blink();
            }
            // At the first/last visual line: stay put.
            None => {}
        }
    }

    /// Home/End move to the visual line's edges; with Ctrl, to the
    /// document's edges.
    fn move_home_end(&mut self, to_start: bool, doc_edge: bool, extend: bool) {
        if doc_edge {
            self.editor.move_document_edge(to_start);
            let focus = self.editor.caret();
            self.set_caret(focus, extend);
            return;
        }
        let caret = self.editor.caret();
        match self.editor_view.visual_line_range(caret) {
            Some((lo, hi)) => {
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
        let (from, to) = sel.ordered(doc);
        if from.block == to.block {
            return doc
                .get(from.block)
                .and_then(|b| b.text.get(from.offset..to.offset))
                .map(|s| s.to_string());
        }
        let fi = doc.index_of(from.block)?;
        let ti = doc.index_of(to.block)?;
        let mut out = String::new();
        for (i, idx) in (fi..=ti).enumerate() {
            let Some(b) = doc.get_index(idx) else {
                continue;
            };
            let piece = if idx == fi {
                b.text.get(from.offset..).unwrap_or("")
            } else if idx == ti {
                b.text.get(..to.offset).unwrap_or("")
            } else {
                b.text.as_str()
            };
            if i > 0 {
                out.push('\n');
            }
            out.push_str(piece);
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
            self.goal_x = None;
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
    fn hit_at(&self, x: f32, y: f32) -> Option<terse_editor::editor::Position> {
        let engine = self.engine.as_ref()?;
        self.editor_view.hit_test(engine, self.editor.doc(), x, y)
    }

    fn move_focus(&mut self, dir: Dir, extend: bool, word: bool) {
        let before = self.editor.selection().focus;
        if word {
            self.editor.move_word(dir);
        } else {
            self.editor.move_focus(dir);
        }
        if !extend {
            self.editor.collapse();
        } else {
            // keep anchor; only focus moved
            self.editor.set_selection(Selection {
                anchor: self.editor.selection().anchor,
                focus: self.editor.caret(),
            });
            let _ = before;
        }
        self.editor_view.reset_blink();
    }

    // ------------------------------------------------------------------
    // Editing + history
    // ------------------------------------------------------------------

    fn apply_command(&mut self, cmd: Command) {
        // SetSelection is caret-only movement; not pushed as doc-mutating tx.
        if let Command::SetSelection { sel } = &cmd {
            self.editor.set_selection(*sel);
            self.editor_view.reset_blink();
            self.goal_x = None;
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
        self.goal_x = None;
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

    fn mark_dirty(&mut self) {
        self.last_edit_at = Some(Instant::now());
        self.save_state = SaveState::Modified;
    }

    // ------------------------------------------------------------------
    // Document lifecycle
    // ------------------------------------------------------------------

    pub fn new_document(&mut self) {
        // Flush the current doc first; if it can't be saved the buffer is
        // still authoritative — stay put instead of dropping the edits.
        if let Err(e) = self.flush_if_dirty() {
            self.set_notice(format!("Couldn't save current note — staying here. {e}"));
            return;
        }
        match self.store.create_document("Untitled") {
            Ok(id) => match self.store.load_document(id) {
                Ok(Some(doc)) => {
                    self.editor = Editor::new(doc);
                    self.history = History::new();
                    self.current_doc_id = Some(id);
                    self.nav = Nav::Editor;
                    self.refresh_docs();
                    self.save_state = SaveState::Saved;
                    self.editor_view.invalidate_layout();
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
        match self.store.load_document(id) {
            Ok(Some(doc)) => {
                self.editor = Editor::new(doc);
                self.history = History::new();
                self.current_doc_id = Some(id);
                self.nav = Nav::Editor;
                self.editor_view.invalidate_layout();
                self.save_state = SaveState::Saved;
                // Keep the sidebar list in sync with whatever the store
                // holds (captures promoted elsewhere, external edits).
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
        // A selected note that vanished (trashed elsewhere, deleted) just
        // deselects; ids stay valid across reordering.
        if let Some(id) = self.selected_doc {
            if !self.docs.iter().any(|d| DocId(d.id.0) == id) {
                self.selected_doc = None;
            }
        }
    }

    pub fn refresh_captures(&mut self) {
        match self.store.list_captures() {
            Ok(caps) => self.captures = caps,
            Err(e) => log::warn!("could not list captures: {e}"),
        }
    }

    // ------------------------------------------------------------------
    // Note lifecycle: trash / restore / delete forever / export
    // ------------------------------------------------------------------

    /// Move a note to trash (soft delete). The open note being trashed gets
    /// a clean replacement (the next note, else a fresh one) so the editor
    /// never shows a document the store just hid.
    pub fn trash_note(&mut self, id: DocId) {
        if self.current_doc_id == Some(id) {
            // The buffer would otherwise re-activate the trashed doc on its
            // next autosave (save_document re-adds the FTS row).
            if let Err(e) = self.flush_if_dirty() {
                self.set_notice(format!(
                    "Couldn't save before trashing — nothing deleted. {e}"
                ));
                return;
            }
        }
        match self.store.trash_document(id) {
            Ok(()) => {
                log::info!("trashed document {}", id.0);
                self.refresh_docs();
                if self.current_doc_id == Some(id) {
                    self.open_replacement_after_delete();
                }
                self.set_notice("Note moved to trash (Library → Trash to restore).");
            }
            Err(e) => self.set_notice(format!("Could not trash note: {e}")),
        }
    }

    /// Trash the Library's selected note (the Delete key's target). No-op
    /// without a selection — Delete then just falls through.
    pub fn trash_selected_note(&mut self) {
        let Some(id) = self.selected_doc else {
            return;
        };
        self.trash_note(id);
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

    /// After a delete of the open note, load a neighbouring note, or seed a
    /// fresh one when nothing is left (mirrors the startup rule: the editor
    /// always holds a document).
    fn open_replacement_after_delete(&mut self) {
        let next = self.docs.first().map(|d| DocId(d.id.0));
        match next {
            Some(id) => self.open_document(id),
            None => {
                match self.store.create_document("Untitled") {
                    Ok(id) => match self.store.load_document(id) {
                        Ok(Some(doc)) => {
                            self.editor = Editor::new(doc);
                            self.history = History::new();
                            self.current_doc_id = Some(id);
                            self.save_state = SaveState::Saved;
                            self.editor_view.invalidate_layout();
                        }
                        Ok(None) => log::warn!("fresh note {} missing right after create", id.0),
                        Err(e) => log::warn!("could not load fresh note: {e}"),
                    },
                    Err(e) => {
                        log::warn!("could not create a fresh note: {e}");
                        // Keep the previous (now trashed) doc loaded rather
                        // than leaving the editor empty-handed.
                    }
                }
                self.refresh_docs();
            }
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
        let title = self
            .docs
            .iter()
            .chain(self.trashed.iter())
            .find(|d| d.id == id)
            .map(|d| {
                if d.title.is_empty() {
                    "untitled".to_string()
                } else {
                    d.title.clone()
                }
            })
            .unwrap_or_else(|| "untitled".to_string());
        let default_name = format!("{}.md", export_file_stem(&title));
        match optics_window::pick_save_path(Some("Export note as Markdown"), Some(&default_name)) {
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

    // ------------------------------------------------------------------
    // Persistence / autosave
    // ------------------------------------------------------------------

    fn maybe_autosave(&mut self) {
        if autosave_due(
            self.save_state,
            self.last_edit_at.map(|t| t.elapsed()),
            self.last_save_attempt.map(|t| t.elapsed()),
        ) {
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
        let Some(id) = self.current_doc_id else {
            return Ok(());
        };
        let mut doc = self.editor.doc().clone();
        doc.id = id;
        let was_error = self.save_state == SaveState::Error;
        self.save_state = SaveState::Saving;
        self.last_save_attempt = Some(Instant::now());
        match self.store.save_document(&doc) {
            Ok(terse_store::SaveOutcome::Saved | terse_store::SaveOutcome::Unchanged) => {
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
    // Capture / inbox
    // ------------------------------------------------------------------

    pub fn commit_capture(&mut self) {
        let text = self.capture_buf.as_str().to_string();
        if text.trim().is_empty() {
            return;
        }
        match self.store.add_capture(&text, self.capture_intent.clone()) {
            Ok(_) => {
                self.capture_buf.set("");
                self.refresh_captures();
                self.set_notice("Captured.");
            }
            Err(e) => self.set_notice(format!("Capture failed: {e}")),
        }
    }

    pub fn archive_capture(&mut self, id: i64) {
        match self.store.set_capture_status(id, CaptureStatus::Archived) {
            Ok(()) => self.refresh_captures(),
            Err(e) => {
                log::warn!("could not archive capture {id}: {e}");
                self.set_notice(format!("Could not archive capture: {e}"));
            }
        }
    }

    pub fn promote_capture(&mut self, id: i64) {
        match self.store.capture_to_document(id) {
            Ok(doc_id) => {
                self.refresh_captures();
                self.open_document(doc_id);
            }
            Err(e) => self.set_notice(format!("Could not promote capture: {e}")),
        }
    }

    // ------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------

    pub fn run_search(&mut self) {
        let q = self.search_buf.as_str().trim().to_string();
        if q.is_empty() {
            self.search_hits.clear();
            return;
        }
        // FTS5 needs terms; quote to keep simple queries safe.
        let query = q.replace('"', "\"\"");
        let fts = format!("\"{query}\"");
        match self.store.search(&fts) {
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
                // Export by id, not by "current": the request came from a
                // context menu that may have targeted another note (or a
                // trashed one). Load from the authority store.
                match self.store.load_document(id) {
                    Ok(Some(doc)) => {
                        let md = markdown::render(&doc);
                        // Atomic write (ported from wisp): a crash mid-export
                        // leaves the previous file or the new one — never a
                        // half-written note on the user's disk.
                        if let Err(e) = terse_store::write_atomic(&path, md.as_bytes()) {
                            self.set_notice(format!("Export failed: {e}"));
                        } else {
                            self.set_notice(format!("Exported to {}", path.display()));
                        }
                    }
                    Ok(None) => self.set_notice("Note not found."),
                    Err(e) => self.set_notice(format!("Could not load note for export: {e}")),
                }
            }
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
        // Always pass the caret while composing: the preedit is painted at the
        // caret position and would otherwise disappear mid-composition.
        if self.editor_view.caret_visible() || self.editor_view.preedit().is_some() {
            Some(self.editor.caret())
        } else {
            None
        }
    }

    /// Fingerprint of every input the canvas paint depends on (ADR-0026).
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
        mix(&[u8::from(self.dark)]);
        h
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
        let metrics: EditorMetrics = engine.batch(|| {
            self.editor_view.paint(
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
            )
        });
        self.editor_view.publish_metrics(metrics);
        self.editor_view.ensure_caret_visible(viewport_h);

        if let Ok(dl) = encoder.finish() {
            self.cached_editor_dl = Some(dl);
            self.editor_dl_signature = Some(sig);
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

        if self.nav == Nav::Editor && !overlay_open {
            if let Some(blink_ms) = self.editor_view.next_blink_ms() {
                arm(blink_ms);
            }
        }
        match self.save_state {
            SaveState::Modified => {
                if let Some(t) = self.last_edit_at {
                    let rem = AUTOSAVE_DELAY.saturating_sub(t.elapsed());
                    arm(rem.as_millis().min(u32::MAX as u128) as u32);
                }
            }
            SaveState::Error => {
                if let Some(t) = self.last_save_attempt {
                    let rem = SAVE_RETRY_DELAY.saturating_sub(t.elapsed());
                    arm(rem.as_millis().min(u32::MAX as u128) as u32);
                }
            }
            SaveState::Saved | SaveState::Saving => {}
        }
        if let Some(t) = self.notice_at {
            let rem = Duration::from_secs(6).saturating_sub(t.elapsed());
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
        self.editor_view.invalidate_layout();
    }

    /// Update persisted preferences: clamp, write through to the store's
    /// `meta` table, and re-resolve [`App::dark`]. A failed write only
    /// logs — settings must never take the editor down.
    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings.clamped();
        self.dark = self
            .settings
            .theme_mode
            .resolve(Some(optics_window::system_prefers_dark()));
        if let Err(e) = self.store.save_settings(&self.settings) {
            log::warn!("settings save failed: {e}");
            self.set_notice(format!("Settings could not be saved: {e}"));
        }
    }

    /// Build an `optics-ui` [`Theme`] derived from Terse's layered studio palette.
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
            .with_corner_radius(8.0)
            .with_border_width(0.0)
            .with_padding(10.0)
    }
}

fn rgba_to_color(c: Rgba) -> Color {
    Color::rgba(c.r, c.g, c.b, c.a)
}

/// The autosave policy, kept pure so it is unit-testable: a `Modified`
/// buffer is saved once it has been idle for [`AUTOSAVE_DELAY`]; an `Error`
/// (failed save) is retried [`SAVE_RETRY_DELAY`] after the last attempt.
fn autosave_due(
    state: SaveState,
    since_edit: Option<Duration>,
    since_attempt: Option<Duration>,
) -> bool {
    match state {
        SaveState::Modified => since_edit.is_some_and(|d| d >= AUTOSAVE_DELAY),
        SaveState::Error => since_attempt.is_some_and(|d| d >= SAVE_RETRY_DELAY),
        SaveState::Saved | SaveState::Saving => false,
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
        let long_ago = Some(Duration::from_secs(60));
        assert!(!autosave_due(SaveState::Saved, long_ago, long_ago));
        assert!(!autosave_due(SaveState::Saving, long_ago, long_ago));
        // Modified: only once the buffer has been idle long enough.
        assert!(!autosave_due(SaveState::Modified, recent, None));
        assert!(!autosave_due(SaveState::Modified, None, None));
        assert!(autosave_due(
            SaveState::Modified,
            Some(AUTOSAVE_DELAY),
            None
        ));
        assert!(autosave_due(SaveState::Modified, long_ago, None));
        // Error: only after the retry backoff.
        assert!(!autosave_due(SaveState::Error, None, recent));
        assert!(!autosave_due(SaveState::Error, None, None));
        assert!(autosave_due(SaveState::Error, None, Some(SAVE_RETRY_DELAY)));
        assert!(autosave_due(SaveState::Error, None, long_ago));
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

        // Break persistence: a document id that does not exist makes the
        // block insert violate the foreign key, so the save fails.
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
        let mut app = test_app();
        app.new_document();
        let original_id = app.current_doc_id.unwrap();
        app.apply_command(Command::InsertText {
            text: "retry me".into(),
        });

        // First attempt fails -> Error.
        app.current_doc_id = Some(DocId(1_000_000));
        app.last_edit_at = Some(Instant::now() - Duration::from_secs(2));
        app.maybe_autosave();
        assert_eq!(app.save_state, SaveState::Error);

        // Within the backoff window there is no immediate retry...
        app.maybe_autosave();
        assert_eq!(app.save_state, SaveState::Error);

        // ...but after it (and with a healthy store) the retry lands.
        app.current_doc_id = Some(original_id);
        app.last_save_attempt = Some(Instant::now() - SAVE_RETRY_DELAY - Duration::from_millis(50));
        app.maybe_autosave();
        assert_eq!(app.save_state, SaveState::Saved);
        let saved = app.store.load_document(original_id).unwrap().unwrap();
        assert!(saved.body_text().contains("retry me"));
    }

    /// A corrupt database file is moved aside and recreated empty.
    #[test]
    fn corrupt_db_is_quarantined_and_recreated() {
        let dir = std::env::temp_dir().join(format!("terse-app-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("workspace.sqlite");
        std::fs::write(&db, b"this is not a sqlite database").unwrap();

        // Sanity check: opening it really does fail.
        assert!(Store::open(&db).is_err());

        let store = App::quarantine_and_reopen(&db).unwrap();
        assert_eq!(store.health().unwrap(), terse_store::Health::Healthy);
        // A fresh db exists at the original path...
        assert!(db.exists());
        // ...and the corrupt file was kept under a .corrupt-<ts> name.
        let moved: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("workspace.sqlite.corrupt-")
            })
            .collect();
        assert_eq!(moved.len(), 1);

        drop(store);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Startup snapshots: written on schedule, skipped while the newest one
    /// is fresh, pruned down to the newest few.
    #[test]
    fn rolling_backup_snapshots_and_prunes() {
        let dir = std::env::temp_dir().join(format!("terse-backup-rot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open_memory().unwrap();
        store.create_document("snap").unwrap();
        let count = |dir: &std::path::Path| {
            std::fs::read_dir(dir.join("backups"))
                .map(|rd| rd.flatten().count())
                .unwrap_or(0)
        };

        // First call writes a snapshot; an immediate second call skips it
        // because the newest snapshot's filename timestamp is fresh.
        App::rolling_backup(&store, &dir);
        assert_eq!(count(&dir), 1);
        App::rolling_backup(&store, &dir);
        assert_eq!(count(&dir), 1);

        // Replace with six ancient snapshots: the gate must pass and the
        // rotation must prune to the newest five (the fresh one wins).
        // Names use 10-digit unix timestamps so lexicographic order matches
        // chronological order.
        std::fs::remove_dir_all(dir.join("backups")).ok();
        let backups = dir.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        for ts in 1_000_000_001u64..=1_000_000_006 {
            std::fs::write(backups.join(format!("workspace-{ts}.sqlite")), b"old").unwrap();
        }
        App::rolling_backup(&store, &dir);
        assert_eq!(count(&dir), 5);
        assert!(!backups.join("workspace-1000000001.sqlite").exists());
        assert!(!backups.join("workspace-1000000002.sqlite").exists());
        assert!(backups.join("workspace-1000000006.sqlite").exists());
        // The newest snapshot is a real, openable database.
        let mut names: Vec<_> = std::fs::read_dir(&backups)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        names.sort();
        let newest = names.last().unwrap();
        assert_eq!(
            Store::open(newest).unwrap().health().unwrap(),
            terse_store::Health::Healthy
        );

        drop(store);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The repaint decision is derived from canvas state, not from a flag each
    /// mutation site has to remember (ADR-0026). Every way a document can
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
}
