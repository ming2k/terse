//! Bounded undo and redo over document and selection snapshots.
//!
//! Consecutive typing, backspace or deletion can form one history entry.
//! Selection replacement, IME commits and explicit breaks end the run.
//! Both stacks count toward the byte budget. Always keep the newest entry
//! so a single large paste can still be undone.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::Revision;
use crate::editor::Selection;
use crate::model::{BlockId, Doc};
use crate::tx::{EditRun, Transaction, restore_snapshot};

/// Maximum undo entries retained.
const CAP: usize = 500;
/// Approximate memory budget for retained snapshots; the oldest undo entries
/// are evicted once the estimate exceeds this.
const CAP_BYTES: usize = 32 * 1024 * 1024;
/// Rough per-block overhead for identity, text metadata and allocation.
const BLOCK_OVERHEAD: usize = 96;
/// Two inserts coalesce only if they arrive within this window — keeps a
/// deliberate pause from being glued to the next keystroke.
const COALESCE_WINDOW: Duration = Duration::from_millis(750);

#[derive(Debug)]
struct Snapshot {
    doc: Doc,
    selection: Selection,
    bytes: usize,
}

impl Snapshot {
    fn new(doc: Doc, selection: Selection) -> Self {
        let bytes = doc
            .blocks
            .iter()
            .map(|b| b.text.capacity() + BLOCK_OVERHEAD)
            .sum();
        Self {
            doc,
            selection,
            bytes,
        }
    }
}

#[derive(Debug)]
struct Entry {
    before: Snapshot,
    after: Snapshot,
}

impl Entry {
    fn bytes(&self) -> usize {
        self.before.bytes + self.after.bytes
    }
}

/// Undo/redo stacks plus a coalescing timer.
#[derive(Debug)]
pub struct History {
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    /// Estimated bytes retained across both stacks.
    retained_bytes: usize,
    /// Highest doc revision seen in any recorded transaction; restored
    /// snapshots are stamped above it to keep revisions monotonic.
    high_water: Revision,
    base_version: u64,
    next_block_id: BlockId,
    last_run: Option<(EditRun, Instant)>,
}

impl History {
    pub fn new() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            retained_bytes: 0,
            high_water: 0,
            base_version: 0,
            next_block_id: BlockId::FIRST,
            last_run: None,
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

    /// Saves can occur between any two commands, including undo and redo.
    pub fn mark_persisted(&mut self, version: u64) {
        self.base_version = self.base_version.max(version);
    }

    /// Add an applied edit, or extend an uninterrupted sequence of keystrokes.
    pub fn push(&mut self, tx: Transaction) {
        // After undoing all edits, only redo identifies the previous session.
        if self
            .undo
            .back()
            .or_else(|| self.redo.last())
            .is_some_and(|entry| {
                !entry.after.doc.same_origin(&tx.before_doc)
                    || tx.before_doc.revision != self.high_water
            })
        {
            self.clear();
        }

        // Account for the abandoned branch before testing the budget. Otherwise
        // its snapshots can evict still-reachable undo steps.
        for entry in self.redo.drain(..) {
            self.retained_bytes -= entry.bytes();
        }
        self.high_water = tx.before_doc.revision.max(tx.after_doc.revision);
        self.mark_persisted(tx.after_doc.base_version);
        self.next_block_id = self
            .next_block_id
            .max(tx.before_doc.next_block_id())
            .max(tx.after_doc.next_block_id());

        let now = Instant::now();
        let run = tx.command.edit_run();
        let adjacent = self.last_run.is_some_and(|(kind, time)| {
            Some(kind) == run && now.duration_since(time) <= COALESCE_WINDOW
        });
        self.last_run = run.map(|kind| (kind, now));
        let after = Snapshot::new(tx.after_doc, tx.after_sel);
        if let Some(top) = self.undo.back_mut().filter(|top| {
            adjacent
                && tx.before_sel.is_caret()
                && top.before.selection.is_caret()
                && top.after.selection == tx.before_sel
                && top.after.doc.revision == tx.before_doc.revision
        }) {
            self.retained_bytes = self.retained_bytes - top.after.bytes + after.bytes;
            top.after = after;
        } else {
            let before = Snapshot::new(tx.before_doc, tx.before_sel);
            self.retained_bytes += before.bytes + after.bytes;
            self.undo.push_back(Entry { before, after });
        }
        while self.undo.len() > CAP || (self.retained_bytes > CAP_BYTES && self.undo.len() > 1) {
            let oldest = self.undo.pop_front().unwrap();
            self.retained_bytes -= oldest.bytes();
        }
    }

    /// Undo the top entry and return the document and selection to display.
    pub fn undo(&mut self) -> Option<(Doc, Selection)> {
        let entry = self.undo.pop_back()?;
        let state = self.restored(&entry.before);
        self.redo.push(entry);
        Some(state)
    }

    /// Redo the most recently undone entry.
    pub fn redo(&mut self) -> Option<(Doc, Selection)> {
        let entry = self.redo.pop()?;
        let state = self.restored(&entry.after);
        self.undo.push_back(entry);
        Some(state)
    }

    fn restored(&mut self, snapshot: &Snapshot) -> (Doc, Selection) {
        self.break_coalesce();
        let doc = restore_snapshot(
            &snapshot.doc,
            self.high_water,
            self.base_version,
            self.next_block_id,
        );
        self.high_water = doc.revision;
        (doc, snapshot.selection)
    }

    /// Start a new undo step after a focus change or an IME commit.
    pub fn break_coalesce(&mut self) {
        self.last_run = None;
    }

    /// Reset history (e.g. when switching documents).
    pub fn clear(&mut self) {
        *self = Self::new();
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
    fn abandoned_redo_branch_cannot_evict_reachable_undo_steps() {
        // Two entries fit (four snapshots). Including a discarded third
        // entry would exceed the budget and evict the original edit.
        let mut e = ed();
        let mut h = History::new();
        let size = CAP_BYTES / 5;
        e.doc_mut().blocks[0].text = "x".repeat(size);
        for text in ["a", "b"] {
            h.push(Transaction::apply(&mut e, Command::Paste { text: text.into() }).unwrap());
        }
        let (doc, sel) = h.undo().unwrap();
        *e.doc_mut() = doc;
        e.set_selection(sel);
        h.push(Transaction::apply(&mut e, Command::Paste { text: "c".into() }).unwrap());
        assert!(!h.can_redo());
        assert_eq!(
            h.retained_bytes,
            h.undo.iter().map(Entry::bytes).sum::<usize>()
        );
        assert_eq!(h.undo().unwrap().0.total_bytes(), size + 1);
        assert_eq!(h.undo().unwrap().0.total_bytes(), size);
        assert!(!h.can_undo());
    }

    #[test]
    fn split_does_not_coalesce_with_insert() {
        let mut e = ed();
        let mut h = History::new();
        h.push(Transaction::apply(&mut e, Command::InsertText { text: "a".into() }).unwrap());
        h.push(
            Transaction::apply(
                &mut e,
                Command::SplitBlock {
                    continue_markers: true,
                },
            )
            .unwrap(),
        );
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
    fn history_keeps_the_latest_ack_and_allocation_cursor() {
        let mut e = ed();
        let mut h = History::new();
        e.doc_mut().mark_persisted(8);
        h.push(
            Transaction::apply(
                &mut e,
                Command::SplitBlock {
                    continue_markers: false,
                },
            )
            .unwrap(),
        );
        let next = e.doc().next_block_id();
        h.mark_persisted(9);
        let (mut doc, _) = h.undo().unwrap();
        assert_eq!(doc.base_version, 9);
        assert_eq!(doc.reserve_id(), next);
        h.mark_persisted(10);
        let (doc, _) = h.redo().unwrap();
        assert_eq!(doc.base_version, 10);
        assert_eq!(doc.next_block_id(), next);
    }

    #[test]
    fn reused_history_cannot_transfer_receipts_or_undo_across_sessions() {
        let loaded = |session, version| {
            Editor::new(Doc::from_loaded(
                DocId(1),
                vec![crate::Block::new_paragraph(BlockId::FIRST)],
                version,
                BlockId(2),
                [session; 16],
            ))
        };
        for undo_all in [false, true] {
            let mut history = History::new();
            let mut a = loaded(1, 42);
            history.push(
                Transaction::apply(
                    &mut a,
                    Command::SplitBlock {
                        continue_markers: false,
                    },
                )
                .unwrap(),
            );
            if undo_all {
                history.undo().unwrap();
            }
            let mut b = loaded(2, 3);
            // Colliding edit counters must not hide a change of session.
            b.doc_mut().revision = history.high_water;
            b.doc_mut().mark_persisted(2);
            assert_eq!(b.doc().base_version, 3);
            history.push(
                Transaction::apply(&mut b, Command::InsertText { text: "b".into() }).unwrap(),
            );
            let (restored, _) = history.undo().unwrap();
            assert!(restored.belongs_to([2; 16]));
            assert_eq!(restored.base_version, 3);
            assert_eq!(restored.next_block_id(), BlockId(2));
            assert!(!history.can_undo());
        }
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
