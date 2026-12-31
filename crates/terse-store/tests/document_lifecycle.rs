//! Deterministic end-to-end exercise of the editor's commit protocol.
use terse_editor::editor::Position;
use terse_editor::{BlockId, Command, Doc, DocId, Editor, History, Selection, Transaction};
use terse_store::{BlobHash, SaveOutcome, Store, StoreError};

// Keep the oracle independent of Doc, history snapshots and store projections.
// Only source rows go on the undo stack. Version and identity never rewind.
type Rows = Vec<(u64, String)>;

#[derive(Clone)]
struct Reference {
    id: DocId,
    version: u64,
    next: u64,
    rows: Rows,
    trashed: bool,
}

impl Reference {
    fn check_doc(&self, doc: &Doc) {
        assert_eq!(doc.id, self.id);
        assert_eq!(doc.base_version, self.version);
        assert_eq!(doc.next_block_id(), BlockId(self.next));
        assert_eq!(doc.blocks.len(), self.rows.len());
        for (actual, (id, text)) in doc.blocks.iter().zip(&self.rows) {
            assert_eq!(actual.id, BlockId(*id));
            assert_eq!(&actual.text, text);
        }
    }

    fn check_store(&self, store: &Store, hash: &BlobHash) {
        self.check_doc(&store.load_document(self.id).unwrap().unwrap());
        let title = self.rows[0].1.strip_prefix("# ").unwrap();
        let attached = self.rows.iter().any(|(_, s)| s.contains("photoanchor"));
        for (in_trash, list) in [
            (false, store.list_documents().unwrap()),
            (true, store.list_trashed().unwrap()),
        ] {
            let found = list.iter().find(|d| d.id == self.id);
            assert_eq!(
                found.map(|d| d.title.as_str()),
                (in_trash == self.trashed).then_some(title)
            );
        }
        let temporary = self.rows.iter().any(|(_, s)| s == "temporary");
        for (term, present) in [
            (title, true),
            ("photoanchor", attached),
            ("temporary", temporary),
        ] {
            let hits = store.search_documents(term).unwrap();
            assert_eq!(hits.len(), usize::from(present && !self.trashed));
            if let Some(hit) = hits.first() {
                assert_eq!(hit.id, self.id.0);
                assert_eq!(hit.title, title);
            }
        }
        let refs = store.document_blobs(self.id).unwrap();
        assert_eq!(
            refs.as_slice(),
            if attached {
                std::slice::from_ref(hash)
            } else {
                &[]
            }
        );
    }
}

enum Step<'a> {
    Title(&'a str),
    Append(&'a str),
    Split,
    Delete,
    Undo,
    Redo,
}

fn edit_round(store: &Store, expected: &mut Reference, hash: &BlobHash, round: usize) -> Editor {
    use Step::*;
    let mut editor = Editor::new(store.load_active_document(expected.id).unwrap().unwrap());
    let mut history = History::new();
    let (mut undo, mut redo) = (Vec::<Rows>::new(), Vec::<Rows>::new());
    let heading = format!("# ledger{round:02}");
    let body = format!("期次 {round}  e\u{301} 📌");
    let photo = format!("photoanchor ![图]({})", hash.uri());
    // A new split after undo forks history and must skip the abandoned ID.
    // Delete and undo toggle attachment retention across save boundaries.
    let steps = [
        Title(&heading),
        Split,
        Append(&body),
        Undo,
        Redo,
        Split,
        Undo,
        Split,
        Append(&photo),
        Undo,
        Redo,
        Delete,
        Undo,
        Redo,
        Undo,
        Split,
        Append("temporary"),
        Undo,
        Undo,
        Redo,
        Delete,
    ];
    for step in steps {
        let mut stale = editor.doc().clone();
        match step {
            Undo | Redo => {
                let (doc, sel) = if matches!(step, Undo) {
                    redo.push(std::mem::replace(&mut expected.rows, undo.pop().unwrap()));
                    history.undo().unwrap()
                } else {
                    undo.push(std::mem::replace(&mut expected.rows, redo.pop().unwrap()));
                    history.redo().unwrap()
                };
                *editor.doc_mut() = doc;
                editor.set_selection(sel);
            }
            _ => {
                undo.push(expected.rows.clone());
                redo.clear();
                let (last, text) = expected.rows.last().unwrap();
                let end = Position::new(BlockId(*last), text.len());
                editor.set_selection(Selection::caret(end));
                let command = match step {
                    Title(heading) => {
                        let (id, text) = &mut expected.rows[0];
                        editor.set_selection(Selection {
                            anchor: Position::new(BlockId(*id), 0),
                            focus: Position::new(BlockId(*id), text.len()),
                        });
                        *text = heading.into();
                        Command::InsertText {
                            text: heading.into(),
                        }
                    }
                    Append(text) => {
                        expected.rows.last_mut().unwrap().1.push_str(text);
                        Command::InsertText { text: text.into() }
                    }
                    Split => {
                        expected.rows.push((expected.next, String::new()));
                        expected.next += 1;
                        Command::SplitBlock {
                            continue_markers: false,
                        }
                    }
                    Delete => {
                        let (id, _) = expected.rows.pop().unwrap();
                        Command::RemoveBlock { id: BlockId(id) }
                    }
                    Undo | Redo => unreachable!(),
                };
                history.break_coalesce();
                history.push(Transaction::apply(&mut editor, command).unwrap());
            }
        }
        assert_eq!(history.can_undo(), !undo.is_empty());
        assert_eq!(history.can_redo(), !redo.is_empty());
        assert!(editor.doc().revision > stale.revision);
        expected.check_doc(editor.doc());

        // Simulate losing the first acknowledgement. A different draft at
        // exactly the same base still cannot replace this commit.
        let version = expected.version + 1;
        assert_eq!(
            store.save_document(editor.doc()).unwrap(),
            SaveOutcome::Saved { version }
        );
        stale.blocks[0].text = "divergent".into();
        assert!(matches!(
            store.save_document(&stale),
            Err(StoreError::Conflict(_))
        ));
        let replay = store.save_document(editor.doc()).unwrap();
        assert_eq!(replay, SaveOutcome::Unchanged { version });
        expected.version = version;
        editor.doc_mut().mark_persisted(replay.version());
        history.mark_persisted(replay.version());
        expected.check_store(store, hash);
    }
    editor
}

#[test]
fn document_lifecycle_matches_reference_across_reopens_and_restores() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.sqlite");
    let mut store = Store::create(&path).unwrap();
    let workspace = store.workspace_id().to_owned();
    let id = store.create_document().unwrap();
    let bytes = b"synthetic attachment";
    let hash = store.put_blob(bytes, "text/plain", None).unwrap().hash;
    let mut expected = Reference {
        id,
        version: 0,
        next: 2,
        rows: vec![(1, String::new())],
        trashed: false,
    };

    for round in 0..12 {
        let mut editor = edit_round(&store, &mut expected, &hash, round);
        store.reindex().unwrap();
        store.rebuild_blob_refs().unwrap();
        expected.check_store(&store, &hash);
        let snapshot = expected.clone();
        let original_draft = editor.doc().clone();
        let backup = dir.path().join(format!("backup-{round}.sqlite"));
        store.backup_to(&backup).unwrap();

        // Trash the open document with a pending edit that drops its only
        // attachment. Both the edit and the lifecycle change must commit,
        // leaving the workspace empty without synthesizing a replacement.
        assert!(store.delete_document_forever(id).is_err());
        let last = expected.rows.pop().unwrap().0;
        Transaction::apply(&mut editor, Command::RemoveBlock { id: BlockId(last) }).unwrap();
        let replacement = store.trash_open_document(editor.doc()).unwrap();
        assert!(replacement.is_none());
        assert!(store.list_documents().unwrap().is_empty());
        expected.version += 2;
        expected.trashed = true;
        store.trash_document(id).unwrap();
        expected.check_store(&store, &hash);
        let preview = store.load_document(id).unwrap().unwrap();
        store.restore_document(id).unwrap();
        expected.version += 1;
        expected.trashed = false;
        for stale in [editor.doc(), &preview] {
            assert!(matches!(
                store.trash_open_document(stale),
                Err(StoreError::Conflict(_))
            ));
        }
        let old_session = store.load_active_document(id).unwrap().unwrap();
        drop(store);
        store = Store::open_existing(&path).unwrap();
        assert_eq!(store.workspace_id(), workspace);
        assert!(matches!(
            store.save_document(&old_session),
            Err(StoreError::Conflict(_))
        ));
        expected.check_store(&store, &hash);

        let restored = dir.path().join(format!("restored-{round}.sqlite"));
        Store::restore_from(&backup, &restored).unwrap();
        assert!(Store::verify_file(&restored).unwrap().is_clean());
        let fork = Store::open_existing(&restored).unwrap();
        assert_eq!(fork.workspace_id(), workspace);
        assert_eq!(fork.read_blob(&hash).unwrap(), bytes);
        // The restored copy has the exact same identity and content, but
        // cannot accept an acknowledgement or a write from another session.
        assert!(matches!(
            fork.save_document(&original_draft),
            Err(StoreError::Conflict(_))
        ));
        snapshot.check_store(&fork, &hash);
    }

    let stale = store.load_active_document(id).unwrap().unwrap();
    store.trash_document(id).unwrap();
    store.delete_document_forever(id).unwrap();
    assert!(store.create_document().unwrap().0 > id.0);
    assert!(matches!(
        store.save_document(&stale),
        Err(StoreError::NotFound)
    ));
    assert!(store.load_document(id).unwrap().is_none());
    assert!(store.search_documents("ledger11").unwrap().is_empty());
    drop(store);
    assert!(Store::verify_file(&path).unwrap().is_clean());
}
