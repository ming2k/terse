//! Undo/redo history (plan §11.3, §18.3).
//!
//! Strategy: store committed [`Transaction`]s on a stack. Consecutive commands
//! that [`Command::coalesces_with`] the previous one merge into a single undo
//! entry, so "type a sentence" is one Ctrl+Z, not one per character. An IME
//! commit is its own entry (plan §10.8: "撤销一次应撤销一次提交").
//!
//! The history is bounded two ways: at most `CAP` entries, and at most
//! `CAP_BYTES` approximate retained bytes (each entry holds two full doc
//! clones, so entry count alone says little about memory). Oldest entries are
//! evicted first. Documents are small enough that cloning for undo is cheap;
//! if a very large document ever makes this expensive, the snapshot can be
//! swapped for an inverse-delta encoding without changing the public API.
//!
//! Restoring a snapshot never rolls [`Doc`]'s `revision`
//! backward: undo/redo stamp the returned doc with a fresh revision above
//! everything seen so far, keeping the monotonic-revision contract in
//! `lib.rs` (staleness detection, revision-keyed caches, persisted
//! max(revision)) intact.

use std::time::{Duration, Instant};

use crate::Revision;
use crate::editor::Selection;
use crate::model::Doc;
use crate::tx::{Command, Transaction};

/// Maximum undo entries retained.
const CAP: usize = 500;
/// Approximate memory budget for retained snapshots; the oldest undo entries
/// are evicted once the estimate exceeds this.
const CAP_BYTES: usize = 32 * 1024 * 1024;
/// Rough per-block overhead (id/kind/marks/String header) in the estimate.
const BLOCK_OVERHEAD: usize = 96;
/// Two inserts coalesce only if they arrive within this window — keeps a
/// deliberate pause from being glued to the next keystroke.
const COALESCE_WINDOW: Duration = Duration::from_millis(750);

/// Rough retained-bytes estimate for one doc snapshot.
fn doc_estimate(d: &Doc) -> usize {
    d.blocks.iter().map(|b| b.text.len() + BLOCK_OVERHEAD).sum()
}

fn entry_estimate(tx: &Transaction) -> usize {
    doc_estimate(&tx.before_doc) + doc_estimate(&tx.after_doc)
}

/// Undo/redo stacks plus a coalescing timer.
#[derive(Debug)]
pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    /// Estimated bytes retained across both stacks.
    retained_bytes: usize,
    /// Highest doc revision seen in any recorded transaction; restored
    /// snapshots are stamped above it to keep revisions monotonic.
    high_water: Revision,
    last_command: Option<Command>,
    last_at: Option<Instant>,
}

#[derive(Debug, Clone)]
struct Entry {
    tx: Transaction,
    bytes: usize,
}

impl History {
    pub fn new() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            retained_bytes: 0,
            high_water: 0,
            last_command: None,
            last_at: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Record a freshly-applied transaction. Coalesces with the top of the
    /// undo stack when `cmd.coalesces_with(prev)` is true and the time window
    /// has not elapsed.
    pub fn push(&mut self, tx: Transaction) {
        let now = Instant::now();
        let command = tx.command.clone();
        let after_sel = tx.after_sel;
        self.high_water = self
            .high_water
            .max(tx.before_doc.revision)
            .max(tx.after_doc.revision);
        let mut coalesced = false;
        if let (Some(prev_cmd), Some(last)) = (self.last_command.clone(), self.last_at) {
            if now.duration_since(last) <= COALESCE_WINDOW
                && tx.command.coalesces_with(&prev_cmd)
                && !self.undo.is_empty()
            {
                // Replace the after-state of the top entry; keep its before-state.
                let top = self.undo.last_mut().unwrap();
                let old_after = doc_estimate(&top.tx.after_doc);
                let new_after = doc_estimate(&tx.after_doc);
                top.tx.after_doc = tx.after_doc.clone();
                top.tx.after_sel = after_sel;
                top.bytes = top.bytes - old_after + new_after;
                self.retained_bytes = self.retained_bytes - old_after + new_after;
                coalesced = true;
            }
        }
        if !coalesced {
            let bytes = entry_estimate(&tx);
            self.undo.push(Entry { tx, bytes });
            self.retained_bytes += bytes;
        }
        // Evict the oldest entries beyond either cap (count or retained
        // bytes), always keeping the newest entry.
        while self.undo.len() > CAP || (self.retained_bytes > CAP_BYTES && self.undo.len() > 1) {
            let front = self.undo.remove(0);
            self.retained_bytes = self.retained_bytes.saturating_sub(front.bytes);
        }
        // Any new edit clears the redo stack (standard semantics).
        for entry in self.redo.drain(..) {
            self.retained_bytes = self.retained_bytes.saturating_sub(entry.bytes);
        }
        self.last_command = Some(command);
        self.last_at = Some(now);
    }

    /// Undo the top entry. Returns the `(doc, sel)` to restore, or `None` if
    /// the undo stack is empty.
    pub fn undo(&mut self) -> Option<(Doc, Selection)> {
        let entry = self.undo.pop()?;
        self.last_command = None; // a pause always breaks coalescing
        self.redo.push(entry.clone());
        let doc = self.restored(entry.tx.before_doc.clone());
        Some((doc, entry.tx.before_sel))
    }

    /// Redo the top redo entry. Returns the `(doc, sel)` to restore.
    pub fn redo(&mut self) -> Option<(Doc, Selection)> {
        let entry = self.redo.pop()?;
        self.undo.push(entry.clone());
        let doc = self.restored(entry.tx.after_doc.clone());
        Some((doc, entry.tx.after_sel))
    }

    /// Stamp a restored snapshot with a fresh, still-monotonic revision: the
    /// snapshot's stored revision would roll `Doc.revision` backward and
    /// break revision-keyed staleness detection (see lib.rs).
    fn restored(&mut self, mut doc: Doc) -> Doc {
        let rev = self.high_water.max(doc.revision).saturating_add(1);
        doc.revision = rev;
        self.high_water = rev;
        doc
    }

    /// Mark a hard boundary so the next edit starts a fresh undo entry even
    /// if it would otherwise coalesce (e.g. after a focus change or IME commit).
    pub fn break_coalesce(&mut self) {
        self.last_command = None;
    }

    /// Reset history (e.g. when switching documents).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.retained_bytes = 0;
        self.high_water = 0;
        self.last_command = None;
        self.last_at = None;
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Editor, Position};
    use crate::model::{Doc, DocId};
    use crate::tx::Command;

    fn ed() -> Editor {
        Editor::new(Doc::empty(DocId(1)))
    }

    #[test]
    fn inserts_coalesce_into_one_undo() {
        let mut e = ed();
        let mut h = History::new();
        for ch in "hello".chars() {
            let tx = Transaction::apply(
                &mut e,
                Command::InsertText {
                    text: ch.to_string(),
                },
            )
            .unwrap();
            h.push(tx);
        }
        assert!(h.can_undo());
        // one undo should restore the empty doc
        let (doc, sel) = h.undo().unwrap();
        assert_eq!(doc.blocks[0].text, "");
        assert_eq!(sel.focus.offset, 0);
        assert!(!h.can_undo());
    }

    #[test]
    fn undo_redo_roundtrip() {
        let mut e = ed();
        let mut h = History::new();
        let tx = Transaction::apply(&mut e, Command::InsertText { text: "x".into() }).unwrap();
        h.push(tx);
        let (doc, _) = h.undo().unwrap();
        assert_eq!(doc.blocks[0].text, "");
        let (doc, _) = h.redo().unwrap();
        assert_eq!(doc.blocks[0].text, "x");
    }

    #[test]
    fn backspaces_coalesce() {
        let mut e = ed();
        e.insert_text("abc");
        let mut h = History::new();
        h.break_coalesce();
        for _ in 0..3 {
            let tx = Transaction::apply(&mut e, Command::Backspace).unwrap();
            h.push(tx);
        }
        // a single undo restores "abc"
        let (doc, _) = h.undo().unwrap();
        assert_eq!(doc.blocks[0].text, "abc");
    }

    #[test]
    fn forward_deletes_coalesce() {
        // Mirror of backspaces_coalesce: holding Delete is one undo step.
        let mut e = ed();
        e.insert_text("abc");
        let id = e.doc().blocks[0].id;
        e.set_selection(Selection::caret(Position::new(id, 0)));
        let mut h = History::new();
        h.break_coalesce();
        for _ in 0..3 {
            let tx = Transaction::apply(&mut e, Command::Delete).unwrap();
            h.push(tx);
        }
        assert_eq!(e.doc().blocks[0].text, ""); // "abc" fully forward-deleted
        let (doc, _) = h.undo().unwrap();
        assert_eq!(doc.blocks[0].text, "abc"); // one undo restores it all
    }

    #[test]
    fn new_edit_clears_redo() {
        let mut e = ed();
        let mut h = History::new();
        h.push(Transaction::apply(&mut e, Command::InsertText { text: "a".into() }).unwrap());
        let _ = h.undo();
        assert!(h.can_redo());
        h.push(Transaction::apply(&mut e, Command::InsertText { text: "b".into() }).unwrap());
        assert!(!h.can_redo());
    }

    #[test]
    fn split_does_not_coalesce_with_insert() {
        let mut e = ed();
        let mut h = History::new();
        h.push(Transaction::apply(&mut e, Command::InsertText { text: "a".into() }).unwrap());
        h.push(Transaction::apply(&mut e, Command::SplitBlock).unwrap());
        assert_eq!(h.undo.len(), 2);
    }

    #[test]
    fn revision_never_decreases_across_undo_redo() {
        let mut e = ed();
        let mut h = History::new();
        h.push(Transaction::apply(&mut e, Command::InsertText { text: "a".into() }).unwrap());
        h.break_coalesce();
        h.push(Transaction::apply(&mut e, Command::InsertText { text: "b".into() }).unwrap());
        let mut cur = e.doc().revision;
        // Undoing must not roll Doc.revision back to the snapshot's old value.
        for _ in 0..2 {
            let (doc, _) = h.undo().unwrap();
            assert!(doc.revision > cur, "undo rolled revision backward");
            cur = doc.revision;
            *e.doc_mut() = doc;
        }
        for _ in 0..2 {
            let (doc, _) = h.redo().unwrap();
            assert!(doc.revision > cur, "redo rolled revision backward");
            cur = doc.revision;
            *e.doc_mut() = doc;
        }
        assert_eq!(e.doc().blocks[0].text, "ab");
    }

    #[test]
    fn count_cap_keeps_at_most_cap_entries() {
        let mut e = ed();
        let mut h = History::new();
        for _ in 0..CAP + 10 {
            h.break_coalesce();
            h.push(Transaction::apply(&mut e, Command::InsertText { text: "x".into() }).unwrap());
        }
        assert_eq!(h.undo.len(), CAP);
    }

    #[test]
    fn byte_cap_evicts_oldest_entries() {
        // A ~128 KiB doc: each entry retains ~256 KiB across both snapshots,
        // so 400 entries would hold ~100 MiB without the byte cap.
        let mut e = ed();
        let id = e.doc().blocks[0].id;
        e.doc_mut().blocks[0].text = "x".repeat(128 * 1024);
        let mut h = History::new();
        let entries = 400;
        for _ in 0..entries {
            let tx = Transaction::apply(
                &mut e,
                Command::SetSelection {
                    sel: Selection::caret(Position::new(id, 0)),
                },
            )
            .unwrap();
            h.push(tx);
        }
        assert!(h.undo.len() < entries, "byte cap must evict oldest entries");
        assert!(h.undo.len() > 1, "the newest entries are always kept");
        assert!(h.retained_bytes <= CAP_BYTES);
        assert!(h.can_undo());
    }
}
