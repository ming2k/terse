//! One outstanding request matches the host's single paste slot. Image
//! helpers run off the UI thread. Only the original selection may consume a
//! result, and only the UI thread may archive it or edit the document.
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use portico_app::{Application, Frame};
use terse_editor::{Command, Editor, Revision, Selection, clipboard};
use terse_store::BlobMeta;

use super::App;
use crate::media;

mod transport;

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);
// The Portico Wayland reader can post to the shared queue until its own
// five-second deadline (WP_PASTE_TIMEOUT_MS). After cancellation or a UI
// timeout, drain that reply before reusing the slot.
const HOST_TIMEOUT: Duration = if cfg!(target_os = "linux") {
    Duration::from_secs(5)
} else {
    RESPONSE_TIMEOUT
};

pub(super) struct Paste {
    started: Instant,
    target: Option<(Revision, Selection)>,
    delivery: Delivery,
}

enum Delivery {
    Probe(Receiver<Option<Vec<u8>>>),
    Text,
    // The host can issue a primary-selection offer during a text request.
    // Seeing one reply does not prove the other has already arrived.
    #[cfg(target_os = "linux")]
    Overlap,
}

impl Paste {
    fn new(editor: &Editor, probe: Option<Receiver<Option<Vec<u8>>>>) -> Self {
        Self {
            started: Instant::now(),
            target: Some((editor.doc().revision, editor.selection())),
            delivery: probe.map_or(Delivery::Text, Delivery::Probe),
        }
    }

    fn slot_timeout(&self) -> Duration {
        match self.delivery {
            Delivery::Probe(_) => RESPONSE_TIMEOUT,
            _ => HOST_TIMEOUT,
        }
    }

    fn occupies_slot(&self) -> bool {
        self.started.elapsed() < self.slot_timeout()
    }

    pub(super) fn remaining(&self) -> Duration {
        let timeout = if self.target.is_some() {
            RESPONSE_TIMEOUT
        } else {
            self.slot_timeout()
        };
        timeout.saturating_sub(self.started.elapsed())
    }
}

fn probe_image() -> Option<Receiver<Option<Vec<u8>>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("terse-clipboard".into())
        .spawn(move || {
            if tx.send(media::read_clipboard_image()).is_ok() {
                Application::request_frame();
            }
        })
        .ok()?;
    Some(rx)
}

impl App {
    pub(super) fn selection_text(&self) -> Option<String> {
        clipboard::copy(&self.open.as_ref()?.editor)
    }

    pub(super) fn copy_selection(&mut self, frame: &mut Frame, cut: bool) {
        let Some(text) = self.selection_text() else {
            return;
        };
        if cut && transport::validate(&text).is_err() {
            self.set_notice(
                "Selection too large to paste back safely. Cut cancelled. Selection unchanged.",
            );
            return;
        }
        frame.copy(&text);
        if cut {
            self.apply_command(Command::Backspace);
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn expect_primary_selection(&mut self) {
        let Some(open) = &self.open else { return };
        if let Some(paste) = self.pending_paste.as_mut().filter(|p| p.occupies_slot()) {
            // A private image result can simply be dropped. Two native
            // requests share a queue, so discard both for the full window.
            if !matches!(paste.delivery, Delivery::Probe(_)) {
                paste.delivery = Delivery::Overlap;
                paste.started = Instant::now();
                paste.target = None;
                self.set_notice("Clipboard requests overlapped. Paste cancelled.");
                return;
            }
        }
        self.pending_paste = Some(Paste::new(&open.editor, None));
    }

    pub(super) fn request_paste(&mut self, frame: &mut Frame) {
        let Some(open) = &self.open else { return };
        if self
            .pending_paste
            .as_ref()
            .is_some_and(Paste::occupies_slot)
        {
            self.set_notice("A clipboard request is still pending.");
            return;
        }
        let probe = if clipboard::literal_context(&open.editor) {
            None
        } else {
            probe_image()
        };
        if probe.is_none() {
            transport::request_text(frame);
        }
        self.pending_paste = Some(Paste::new(&open.editor, probe));
    }

    pub(super) fn cancel_paste(&mut self) {
        // An outstanding host reply has no request ID. Keep its slot until
        // drained or expired so a second paste cannot adopt the old response.
        if let Some(paste) = &mut self.pending_paste {
            paste.target = None;
        }
    }

    pub(super) fn poll_paste(&mut self, frame: &mut Frame) {
        let Some(mut paste) = self.pending_paste.take() else {
            return;
        };
        let active = self.editor_owns_input() && !frame.has_open_overlay();
        if paste.target.is_some() && paste.remaining().is_zero() {
            paste.target = None;
            self.set_notice("Paste timed out. The note is unchanged.");
        }
        let current = self
            .open
            .as_ref()
            .filter(|o| active && o.view.preedit().is_none())
            .map(|o| (o.editor.doc().revision, o.editor.selection()));
        if paste.target.is_some() && current != paste.target {
            paste.target = None;
            self.set_notice("Paste cancelled because the editing target changed.");
        }
        #[cfg(target_os = "linux")]
        if matches!(paste.delivery, Delivery::Overlap) {
            let _ = frame.take_paste();
            if paste.occupies_slot() {
                self.pending_paste = Some(paste);
            }
            return;
        }
        if let Delivery::Probe(probe) = &paste.delivery {
            // An image result has a private channel and can be dropped immediately.
            if paste.target.is_none() {
                return;
            }
            match probe.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.pending_paste = Some(paste);
                    return;
                }
                Ok(Some(bytes)) => {
                    self.insert_image(media::ingest_image_bytes(&self.store, &bytes, ""));
                    return;
                }
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    paste.delivery = Delivery::Text;
                    paste.started = Instant::now();
                    transport::request_text(frame);
                }
            }
        }
        // An outstanding editor request owns this delivery even after losing
        // focus. Otherwise a newly focused native search field can consume the
        // cancelled editor payload during the chrome build in this frame.
        if let Some(text) = frame.take_paste() {
            if paste.target.is_some() {
                self.handle_pasted_text(text);
            }
            return;
        }
        if paste.occupies_slot() {
            self.pending_paste = Some(paste);
        }
    }

    fn handle_pasted_text(&mut self, text: String) {
        if let Err(message) = transport::validate(&text) {
            self.set_notice(message);
            return;
        }
        let Some(open) = &self.open else { return };
        if !clipboard::literal_context(&open.editor) {
            if let Some(image) = media::try_ingest_pasted_image_path(&self.store, &text) {
                self.insert_image(image);
                return;
            }
        }
        self.apply_command(Command::Paste { text });
    }

    pub(super) fn insert_image(&mut self, result: Result<(BlobMeta, String), String>) {
        match result {
            Ok((meta, text)) => {
                self.apply_command(Command::Paste { text });
                self.set_notice(format!("Image archived ({} bytes).", meta.byte_len));
            }
            Err(e) => self.set_notice(format!("Could not insert image: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portico_ui::{Input, Ui};
    use terse_editor::{DocId, editor::Position, markdown};
    use terse_store::Store;

    fn document(source: &str) -> App {
        let mut app = App::new_for_test(Store::open_memory().unwrap());
        app.install_document(markdown::from_source(DocId(1), source));
        app
    }

    fn queue(app: &mut App, probe: Option<Receiver<Option<Vec<u8>>>>) {
        app.pending_paste = Some(Paste::new(&app.open.as_ref().unwrap().editor, probe));
    }

    #[test]
    fn literal_blocks_request_text_and_preserve_image_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let image = tmp.path().join("a.svg");
        std::fs::write(&image, b"<svg></svg>").unwrap();
        let path = image.to_str().unwrap();
        let mut ui = Ui::headless().unwrap();
        let input = Input::new((640., 480.), 0.016);
        for fence in ["```", "$$"] {
            let mut app = document(&format!("{fence}\nfoo\n{fence}"));
            let editor = &mut app.open.as_mut().unwrap().editor;
            editor.set_selection(Selection::caret(Position::new(
                editor.caret().block,
                fence.len() + 1,
            )));
            ui.frame(&input, |f| app.request_paste(f));
            assert!(matches!(
                app.pending_paste.as_ref().unwrap().delivery,
                Delivery::Text
            ));
            ui.paste(path);
            ui.frame(&input, |f| app.poll_paste(f));
            assert_eq!(
                app.open.as_ref().unwrap().editor.doc().body_text(),
                format!("{fence}\n{path}foo\n{fence}")
            );
            assert_eq!(app.store.blob_stats().unwrap().total_blobs, 0);
        }
        let mut app = document("");
        app.handle_pasted_text(format!("{path}\r\n"));
        assert_eq!(
            app.open.as_ref().unwrap().editor.doc().body_text(),
            format!("{path}\n")
        );
        assert_eq!(app.store.blob_stats().unwrap().total_blobs, 0);
        app.handle_pasted_text(path.into());
        assert_eq!(app.store.blob_stats().unwrap().total_blobs, 1);
    }

    #[test]
    fn oversized_cut_and_host_paste_leave_selection_and_history_intact() {
        let source = "x".repeat(1024 * 1024);
        let mut app = document(&source);
        let editor = &mut app.open.as_mut().unwrap().editor;
        editor.move_document_edge(false);
        let selected = editor.selection();
        assert!(!selected.is_caret());
        let mut ui = Ui::headless().unwrap();
        let input = Input::new((640., 480.), 0.016);
        ui.frame(&input, |f| app.copy_selection(f, true));
        assert!(app.notice.as_deref().unwrap().contains("Cut cancelled"));
        queue(&mut app, None);
        ui.paste(&source);
        ui.frame(&input, |f| app.poll_paste(f));
        assert!(app.notice.as_deref().unwrap().contains("paste limit"));
        let open = app.open.as_ref().unwrap();
        assert_eq!(open.editor.doc().body_text(), source);
        assert_eq!(open.editor.selection(), selected);
        assert!(open.history.is_empty());
    }

    #[test]
    fn probe_falls_back_to_host_once_and_expired_or_stale_requests_do_not_edit() {
        let mut app = document("abc");
        let mut ui = Ui::headless().unwrap();
        let input = Input::new((640., 480.), 0.016);
        let (tx, rx) = mpsc::channel();
        queue(&mut app, Some(rx));
        tx.send(None).unwrap();
        ui.frame(&input, |f| app.poll_paste(f));
        assert!(matches!(
            app.pending_paste.as_ref().unwrap().delivery,
            Delivery::Text
        ));
        ui.paste("ok");
        ui.frame(&input, |f| app.poll_paste(f));
        assert_eq!(app.open.as_ref().unwrap().editor.doc().body_text(), "okabc");
        assert!(app.pending_paste.is_none());

        queue(&mut app, None);
        app.pending_paste.as_mut().unwrap().started -= Duration::from_secs(3);
        ui.paste("late");
        ui.frame(&input, |f| app.poll_paste(f));
        assert!(app.pending_paste.is_none());
        assert!(app.notice.as_deref().unwrap().contains("timed out"));
        ui.frame(&input, |f| assert!(f.take_paste().is_none()));
        queue(&mut app, None);
        app.open.as_mut().unwrap().editor.doc_mut().bump();
        ui.paste("stale");
        ui.frame(&input, |f| app.poll_paste(f));
        assert_eq!(app.open.as_ref().unwrap().editor.doc().body_text(), "okabc");
        assert!(app.pending_paste.is_none());
    }

    #[test]
    fn delayed_responses_cannot_move_to_another_selection_or_session() {
        let mut app = document("abc");
        let mut ui = Ui::headless().unwrap();
        let input = Input::new((640., 480.), 0.016);
        queue(&mut app, None);
        app.open.as_mut().unwrap().editor.move_document_edge(false);
        ui.paste("late");
        ui.frame(&input, |f| app.poll_paste(f));
        assert_eq!(app.selection_text().as_deref(), Some("abc"));
        assert!(app.pending_paste.is_none());
        let (tx, rx) = mpsc::channel();
        queue(&mut app, Some(rx));
        ui.frame(&input, |f| app.poll_paste(f));
        assert!(app.pending_paste.is_some());
        app.install_document(markdown::from_source(DocId(1), "abc"));
        app.open.as_mut().unwrap().editor.move_document_edge(false);
        tx.send(Some(b"<svg></svg>".to_vec())).unwrap();
        ui.frame(&input, |f| app.poll_paste(f));
        assert!(app.pending_paste.is_none());
        assert_eq!(app.selection_text().as_deref(), Some("abc"));
        assert_eq!(app.store.blob_stats().unwrap().total_blobs, 0);
    }

    #[test]
    fn new_text_requests_discard_replies_already_queued_by_an_older_request() {
        let mut ui = Ui::headless().unwrap();
        let input = Input::new((640., 480.), 0.016);
        for literal in [false, true] {
            let source = if literal { "```\nabc\n```" } else { "abc" };
            let mut app = document(source);
            if literal {
                queue(&mut app, None);
                app.pending_paste.as_mut().unwrap().started -= HOST_TIMEOUT;
            } else {
                let (tx, rx) = mpsc::channel();
                queue(&mut app, Some(rx));
                tx.send(None).unwrap();
            }
            ui.paste("old");
            ui.frame(&input, |f| {
                if literal {
                    app.request_paste(f);
                }
                app.poll_paste(f);
            });
            assert_eq!(app.open.as_ref().unwrap().editor.doc().body_text(), source);
            assert!(matches!(
                app.pending_paste.as_ref().unwrap().delivery,
                Delivery::Text
            ));
            ui.paste("new");
            ui.frame(&input, |f| app.poll_paste(f));
            let open = app.open.as_ref().unwrap();
            assert_eq!(open.editor.doc().body_text(), format!("new{source}"));
            assert!(app.pending_paste.is_none());
        }
    }

    #[test]
    fn native_host_cut_paste_and_undo_restore_source_and_selection() {
        use portico_app::{Config, HeadlessApp, HeadlessConfig};
        use portico_ui::{key, mods};
        use std::cell::RefCell;

        let source = "```\n甲\n乙\n```";
        let mut app = document(source);
        let editor = &mut app.open.as_mut().unwrap().editor;
        let id = editor.caret().block;
        let selection = Selection {
            anchor: Position::new(id, source.rfind('\n').unwrap()),
            focus: Position::new(id, source.find('甲').unwrap()),
        };
        editor.set_selection(selection);
        let state = RefCell::new(app);
        // This host implements the real clipboard callbacks with an in-memory
        // selection. No native clipboard utilities or injected UI replies.
        let mut host = HeadlessApp::builder(
            Config::new("Terse").unwrap().size(640, 480),
            HeadlessConfig::cpu(),
        )
        .start(|frame, input| {
            let mut app = state.borrow_mut();
            app.consume_input(frame, input);
            app.poll_paste(frame);
        })
        .unwrap();
        let body = || {
            state
                .borrow()
                .open
                .as_ref()
                .unwrap()
                .editor
                .doc()
                .body_text()
        };
        host.step(0.016).unwrap();
        host.press_key(key::char('x'), mods::CTRL).unwrap();
        assert_eq!(body(), "```\n\n```");
        host.press_key(key::char('v'), mods::CTRL).unwrap();
        assert_eq!(body(), source);
        host.press_key(key::char('z'), mods::CTRL).unwrap();
        assert_eq!(body(), "```\n\n```");
        host.press_key(key::char('z'), mods::CTRL).unwrap();
        assert_eq!(body(), source);
        assert_eq!(
            state.borrow().open.as_ref().unwrap().editor.selection(),
            selection
        );
    }

    #[test]
    fn focus_or_motion_in_one_input_batch_invalidates_a_delayed_paste() {
        use portico_ui::{key, mods};
        let mut ui = Ui::headless().unwrap();
        for search in [false, true] {
            let mut app = document("abc");
            let mut input = Input::new((640., 480.), 0.016);
            queue(&mut app, None);
            if search {
                input
                    .set_mods(mods::CTRL)
                    .push_key(key::char('f'), true, false);
            } else {
                input
                    .push_key(key::RIGHT, true, false)
                    .push_key(key::LEFT, true, false);
            }
            ui.paste("late");
            ui.frame(&input, |frame| {
                app.consume_input(frame, &input);
                app.poll_paste(frame);
                crate::chrome::build(frame, &mut app);
            });
            assert!(app.search_buf.as_str().is_empty());
            assert_eq!(app.open.as_ref().unwrap().editor.caret().offset, 0);
            assert_eq!(app.open.as_ref().unwrap().editor.doc().body_text(), "abc");
            assert!(app.open.as_ref().unwrap().history.is_empty());
        }
    }

    #[test]
    fn a_cancelled_editor_reply_cannot_land_in_a_focused_search_field() {
        use portico_ui::{key, mods};
        let mut ui = Ui::headless().unwrap();
        let mut app = document("abc");
        queue(&mut app, None);
        let mut focus = Input::new((640., 480.), 0.016);
        focus
            .set_mods(mods::CTRL)
            .push_key(key::char('f'), true, false);
        let idle = Input::new((640., 480.), 0.016);
        let mut step = |input: &Input, reply: Option<&str>| {
            if let Some(text) = reply {
                ui.paste(text);
            }
            ui.frame(input, |frame| {
                app.consume_input(frame, input);
                app.poll_paste(frame);
                crate::chrome::build(frame, &mut app);
            });
            assert!(app.search_focused);
            app.search_buf.as_str().into_owned()
        };
        assert_eq!(step(&focus, None), "");
        assert_eq!(step(&idle, Some("late")), "");
        assert_eq!(step(&idle, Some("search text")), "search text");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_timeout_does_not_let_a_retry_adopt_a_late_reply() {
        let mut ui = Ui::headless().unwrap();
        let input = Input::new((640., 480.), 0.016);
        let mut app = document("```\nabc\n```");
        queue(&mut app, None);
        app.pending_paste.as_mut().unwrap().started -= RESPONSE_TIMEOUT;
        ui.frame(&input, |frame| app.poll_paste(frame));
        assert!(app.notice.as_deref().unwrap().contains("timed out"));
        ui.paste("late");
        ui.frame(&input, |frame| {
            app.request_paste(frame);
            app.poll_paste(frame);
        });
        assert!(app.notice.as_deref().unwrap().contains("pending"));
        assert!(app.pending_paste.is_none());
        assert!(app.open.as_ref().unwrap().history.is_empty());
        ui.frame(&input, |frame| app.request_paste(frame));
        ui.paste("new");
        ui.frame(&input, |frame| app.poll_paste(frame));
        assert_eq!(
            app.open.as_ref().unwrap().editor.doc().body_text(),
            "new```\nabc\n```"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn overlapping_native_offers_cannot_supply_the_next_request() {
        let mut app = document("abc");
        let mut ui = Ui::headless().unwrap();
        let input = Input::new((640., 480.), 0.016);
        queue(&mut app, None);
        app.expect_primary_selection();
        for reply in ["first", "second"] {
            ui.paste(reply);
            ui.frame(&input, |f| {
                app.request_paste(f);
                app.poll_paste(f);
            });
            assert!(app.pending_paste.is_some());
            assert!(app.open.as_ref().unwrap().history.is_empty());
        }
        app.pending_paste.as_mut().unwrap().started -= HOST_TIMEOUT;
        ui.frame(&input, |f| app.poll_paste(f));
        assert!(app.pending_paste.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_middle_press_in_the_editor_accepts_a_primary_selection() {
        use portico_ui::{MouseButton, Rect};
        let mut ui = Ui::headless().unwrap();
        let mut app = document("abc");
        app.editor_rect = Rect {
            x: 50.,
            y: 0.,
            w: 500.,
            h: 300.,
        };
        for x in [10., 100.] {
            let mut click = Input::new((640., 480.), 0.016);
            click
                .set_cursor(x, 20.)
                .set_mouse_pressed(MouseButton::Middle, true);
            ui.frame(&click, |frame| app.consume_input(frame, &click));
            ui.paste("primary");
            let idle = Input::new((640., 480.), 0.016);
            ui.frame(&idle, |frame| app.poll_paste(frame));
            let expected = if x < 50. { "abc" } else { "primaryabc" };
            assert_eq!(
                app.open.as_ref().unwrap().editor.doc().body_text(),
                expected
            );
        }
    }
}
