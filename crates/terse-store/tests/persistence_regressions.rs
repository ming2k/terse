//! Regression tests for the failure modes that motivated the persistence rewrite.
//!
//! Each test names a way a local-first app can lose or misrepresent a user's
//! data, and pins the behaviour that prevents it. They are integration tests
//! rather than unit tests because several of them are about the *boundary*
//! between the store and its callers — exactly where the original bugs lived.

use terse_editor::DocId;
use terse_store::{CaptureIntent, SaveOutcome, Store, StoreError};

fn note(store: &Store, body: &str) -> DocId {
    let id = store.create_document().unwrap();
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = body.into();
    doc.revision += 1;
    store.save_document(&doc).unwrap();
    id
}

// ---------------------------------------------------------------------------
// "Cannot read" must never be reported as "is broken"
// ---------------------------------------------------------------------------

/// A read-only workspace is a permission problem, not corruption. The old
/// behaviour quarantined the file and silently opened an empty database, which
/// the user experiences as every note disappearing.
#[test]
fn a_read_only_workspace_opens_and_reports_read_only_on_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    {
        let store = Store::open(&path).unwrap();
        note(&store, "irreplaceable");
        // Fold the WAL back into the main file so only one file exists.
        store
            .conn()
            .pragma_update(None, "wal_checkpoint", "TRUNCATE")
            .unwrap();
    }

    let original = path.metadata().unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    std::fs::set_permissions(&path, readonly).unwrap();

    let store = Store::open(&path).expect("a read-only file must still open");
    // Reading works…
    assert_eq!(store.list_documents().unwrap().len(), 1);
    // …and the health check either passes or reports "cannot check", never
    // "corrupt", because that is the answer that would move data aside.
    match store.health() {
        Ok(h) => assert!(
            !matches!(h, terse_store::Health::Damaged(_)),
            "a read-only file is not corrupt"
        ),
        Err(e) => assert!(!e.is_corruption(), "must not claim corruption: {e}"),
    }
    // A write fails with a typed reason.
    let id = store.list_documents().unwrap()[0].id;
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = "cannot write".into();
    doc.revision += 1;
    match store.save_document(&doc) {
        Err(StoreError::ReadOnly) => {}
        other => panic!("expected ReadOnly, got {other:?}"),
    }
    drop(store);

    std::fs::set_permissions(&path, original).unwrap();
    let reopened = Store::open_existing(&path).unwrap();
    assert_eq!(
        reopened.load_document(id).unwrap().unwrap().body_text(),
        "irreplaceable"
    );
}

/// Unrecognised input must be reported without replacing the file.
#[test]
fn a_non_database_file_is_reported_as_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    std::fs::write(&path, b"this is definitely not sqlite").unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(StoreError::Unavailable(_))
    ));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"this is definitely not sqlite"
    );
}

/// A workspace written by a newer build must be refused, intact and unmoved.
#[test]
fn a_newer_schema_is_refused_without_touching_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    {
        let store = Store::open(&path).unwrap();
        note(&store, "future content");
        store
            .conn()
            .execute(
                "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
                [(terse_store::SCHEMA_VERSION + 1).to_string()],
            )
            .unwrap();
    }
    let before = std::fs::read(&path).unwrap();

    match Store::open(&path) {
        Err(StoreError::SchemaTooNew { found, supported }) => {
            assert_eq!(found, terse_store::SCHEMA_VERSION + 1);
            assert_eq!(supported, terse_store::SCHEMA_VERSION);
        }
        other => panic!("expected SchemaTooNew, got {other:?}"),
    }
    // The bytes are untouched: refusing is not a reason to rewrite anything.
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

// ---------------------------------------------------------------------------
// Lifecycle decisions belong to the store, not to an edit buffer
// ---------------------------------------------------------------------------

/// Trash, then let the still-open buffer autosave. The note must stay trashed:
/// resurrecting it makes it invisible in the list yet present in search, and
/// blocks restore forever.
#[test]
fn an_autosave_after_trash_does_not_resurrect_the_note() {
    let store = Store::open_memory().unwrap();
    let id = note(&store, "zombieword");
    store.trash_document(id).unwrap();

    let mut stale_buffer = store.load_document(id).unwrap().unwrap();
    stale_buffer.blocks[0].text = "zombieword edited".into();
    stale_buffer.revision += 1;
    assert!(matches!(
        store.save_document(&stale_buffer),
        Err(StoreError::Conflict(_))
    ));

    assert!(store.search("zombieword").unwrap().is_empty());
    assert!(store.list_documents().unwrap().iter().all(|d| d.id != id));
    // Restore is still available: the row was never put into a bad state.
    store.restore_document(id).unwrap();
    assert_eq!(store.search("zombieword").unwrap().len(), 1);
}

/// Permanently deleting must leave no search entry, however the index got into
/// its current state.
#[test]
fn permanent_deletion_removes_the_index_entry() {
    let store = Store::open_memory().unwrap();
    let id = note(&store, "goneword");
    store.trash_document(id).unwrap();
    // Simulate a workspace where the entry survived (a legacy file, or a repair
    // that reindexed a trashed note).
    store.reindex().unwrap();
    store
        .conn()
        .execute(
            "INSERT OR REPLACE INTO documents_fts (rowid, title, body) VALUES (?1, '', 'goneword')",
            [id.0],
        )
        .unwrap();

    store.delete_document_forever(id).unwrap();
    assert!(store.search("goneword").unwrap().is_empty());
    let rows: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM documents_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

/// A stale buffer must lose to newer stored content rather than overwrite it.
#[test]
fn a_stale_buffer_cannot_overwrite_newer_content() {
    let store = Store::open_memory().unwrap();
    let id = note(&store, "first");

    let mut window_a = store.load_document(id).unwrap().unwrap();
    let mut window_b = store.load_document(id).unwrap().unwrap();

    window_a.blocks[0].text = "written by A".into();
    window_a.revision += 1;
    assert_eq!(
        store.save_document(&window_a).unwrap(),
        SaveOutcome::Saved { version: 2 }
    );

    // B never saw A's save, so its revision is now stale.
    window_b.blocks[0].text = "written by B".into();
    window_b.revision += 1;
    for _ in 0..3 {
        assert!(matches!(
            store.save_document(&window_b),
            Err(StoreError::Conflict(_))
        ));
        window_b.revision += 1;
    }
    assert_eq!(
        store.save_document(&window_a).unwrap(),
        SaveOutcome::Unchanged { version: 2 }
    );

    assert_eq!(
        store.load_document(id).unwrap().unwrap().blocks[0].text,
        "written by A"
    );
}

// ---------------------------------------------------------------------------
// The index is derived, and derived data must never go stale or fork
// ---------------------------------------------------------------------------

/// Archiving a capture takes it out of search; bringing it back restores it.
#[test]
fn capture_lifecycle_drives_visibility() {
    let store = Store::open_memory().unwrap();
    let id = store
        .add_capture("fragmentword", CaptureIntent::JustSave)
        .unwrap();
    assert_eq!(store.search("fragmentword").unwrap().len(), 1);

    store
        .set_capture_status(id, terse_store::CaptureStatus::Archived)
        .unwrap();
    store.reindex().unwrap();
    assert!(store.search("fragmentword").unwrap().is_empty());
    let count: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM captures_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);

    store
        .set_capture_status(id, terse_store::CaptureStatus::Inbox)
        .unwrap();
    assert_eq!(store.search("fragmentword").unwrap().len(), 1);
}

/// Promotion moves the text from the inbox into a note: exactly one hit, and it
/// is the note.
#[test]
fn promotion_moves_the_text_from_capture_to_note() {
    let store = Store::open_memory().unwrap();
    let id = store
        .add_capture("promotedword body", CaptureIntent::JustSave)
        .unwrap();
    let doc = store.capture_to_document(id).unwrap();

    store.reindex().unwrap();
    assert_eq!(store.capture_to_document(id).unwrap(), doc);
    assert_eq!(store.list_documents().unwrap().len(), 1);
    let hits = store.search("promotedword").unwrap();
    assert_eq!(hits.len(), 1, "hits: {hits:?}");
    assert_eq!(hits[0].kind, terse_store::SearchKind::Document);
    assert_eq!(hits[0].id, doc.0);
}

/// Reindexing is a repair, not a rewrite: it reproduces exactly what incremental
/// updates produce.
#[test]
fn reindex_is_idempotent_and_equivalent_to_incremental_updates() {
    let store = Store::open_memory().unwrap();
    note(&store, "alpha gamma");
    note(&store, "beta gamma");
    store
        .add_capture("captured gamma", CaptureIntent::JustSave)
        .unwrap();

    let before: Vec<(String, i64)> = {
        let mut stmt = store
            .conn()
            .prepare("SELECT title, rowid FROM documents_fts ORDER BY rowid")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    let hits_before = store.search("gamma").unwrap().len();

    store.reindex().unwrap();
    store.reindex().unwrap();

    let after: Vec<(String, i64)> = {
        let mut stmt = store
            .conn()
            .prepare("SELECT title, rowid FROM documents_fts ORDER BY rowid")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(before, after);
    assert_eq!(store.search("gamma").unwrap().len(), hits_before);
}

// ---------------------------------------------------------------------------
// Search must work in the languages the users write in
// ---------------------------------------------------------------------------

#[test]
fn chinese_and_japanese_substrings_are_searchable() {
    let store = Store::open_memory().unwrap();
    note(&store, "持久化设计是本地优先架构的核心");
    note(&store, "データベースの設計について");

    for query in [
        "持久化",
        "设计",
        "本地优先",
        "架构",
        "核心",
        "データベース",
        "設計",
    ] {
        assert_eq!(store.search(query).unwrap().len(), 1, "query {query:?}");
    }
}

#[test]
fn partial_terms_match_while_typing() {
    let store = Store::open_memory().unwrap();
    note(&store, "persistence and durability");
    for query in ["p", "per", "persist", "persistence"] {
        assert_eq!(store.search(query).unwrap().len(), 1, "query {query:?}");
    }
}

// ---------------------------------------------------------------------------
// Titles are derived from source (ADR-0004)
// ---------------------------------------------------------------------------

#[test]
fn titles_strip_structure_and_follow_edits() {
    let store = Store::open_memory().unwrap();
    let id = store.create_document().unwrap();

    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = "## Real heading".into();
    doc.revision += 1;
    store.save_document(&doc).unwrap();
    let title = |s: &Store| {
        s.list_documents()
            .unwrap()
            .into_iter()
            .find(|d| d.id == id)
            .unwrap()
            .title
    };
    assert_eq!(title(&store), "Real heading");

    // Delete the heading: the title follows the new first block.
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = "- a bullet".into();
    doc.revision += 1;
    store.save_document(&doc).unwrap();
    assert_eq!(title(&store), "a bullet");
}

/// A note with nothing nameable gets an empty stored title; the UI supplies its
/// own placeholder rather than the store inventing an English one.
#[test]
fn a_note_with_no_content_has_an_empty_title() {
    let store = Store::open_memory().unwrap();
    let id = note(&store, "---");
    let summary = store
        .list_documents()
        .unwrap()
        .into_iter()
        .find(|d| d.id == id)
        .unwrap();
    assert_eq!(summary.title, "");
}
