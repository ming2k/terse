//! Integration tests for content-addressed multimedia blob persistence,
//! derived document references, integrity verification, and grace-period GC
//! in the workspace SQLite database.

use std::time::Duration;

use terse_editor::DocId;
use terse_store::{BlobHash, CaptureIntent, DEFAULT_GC_GRACE, Store, StoreError};

fn save_body(store: &Store, id: DocId, body: &str) {
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = body.into();
    doc.revision += 1;
    store.save_document(&doc).unwrap();
}

#[test]
fn put_deduplicates_by_sha256_and_round_trips_bytes() {
    let store = Store::open_memory().unwrap();

    let payload = b"\x89PNG\r\n\x1a\nfake-png-bytes";
    let m1 = store
        .put_blob(payload, "image/png", Some((640, 480)))
        .unwrap();
    let m2 = store.put_blob(payload, "image/png", None).unwrap();

    assert_eq!(m1.hash, m2.hash);
    assert_eq!(m2.width, Some(640));
    assert_eq!(m2.height, Some(480));
    assert_eq!(m2.byte_len, payload.len() as u64);
    assert_eq!(store.read_blob(&m1.hash).unwrap(), payload);

    // Newly ingested blobs start with `unreferenced_at` stamped until saved
    // into a document, so abandoned pastes do not leak forever.
    assert!(m1.unreferenced_at.is_some());
    assert_eq!(store.blob_stats().unwrap().total_blobs, 1);
}

#[test]
fn undo_revives_an_unreferenced_blob_within_grace_period() {
    let store = Store::open_memory().unwrap();

    let meta = store
        .put_blob(b"diagram-v1", "image/png", Some((100, 50)))
        .unwrap();
    let id = store.create_document().unwrap();

    // Save note referencing the image -> becomes referenced (`unreferenced_at = None`).
    save_body(&store, id, &format!("![diagram]({})", meta.hash.uri()));
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_none()
    );
    assert_eq!(store.document_blobs(id).unwrap(), vec![meta.hash.clone()]);

    // User deletes the image and autosave fires -> stamped unreferenced, NOT deleted.
    save_body(&store, id, "deleted the image");
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_some()
    );
    assert!(store.document_blobs(id).unwrap().is_empty());

    // GC with default 7-day grace must preserve it.
    let report = store.gc_blobs(DEFAULT_GC_GRACE).unwrap();
    assert_eq!(report.reaped_blobs, 0);
    assert_eq!(report.skipped_in_grace, 1);
    assert_eq!(store.read_blob(&meta.hash).unwrap(), b"diagram-v1");

    // User hits Ctrl+Z and autosave fires -> blob revives cleanly.
    save_body(&store, id, &format!("![diagram]({})", meta.hash.uri()));
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_none()
    );
    assert_eq!(store.gc_blobs(Duration::ZERO).unwrap().reaped_blobs, 0);
}

#[test]
fn trashed_documents_protect_their_blobs_until_deleted_forever() {
    let store = Store::open_memory().unwrap();

    let meta = store
        .put_blob(b"important-photo", "image/jpeg", None)
        .unwrap();
    let id = store.create_document().unwrap();
    save_body(&store, id, &format!("![]({})", meta.hash.uri()));

    // Trashing a document must NOT release its blobs, because restore is possible.
    store.trash_document(id).unwrap();
    let report = store.gc_blobs(Duration::ZERO).unwrap();
    assert_eq!(report.reaped_blobs, 0);
    assert_eq!(store.read_blob(&meta.hash).unwrap(), b"important-photo");

    // Permanently deleting releases the blob into the unreferenced state.
    store.delete_document_forever(id).unwrap();
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_some()
    );

    // The foreign-key cascade removes the payload in the metadata transaction.
    let report = store.gc_blobs(Duration::ZERO).unwrap();
    assert_eq!(report.reaped_blobs, 1);
    assert_eq!(report.reaped_bytes, b"important-photo".len() as u64);
    let count: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM blob_payloads", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    assert!(store.blob_meta(&meta.hash).unwrap().is_none());
}

#[test]
fn empty_trash_releases_unshared_blobs_and_preserves_active_references() {
    let store = Store::open_memory().unwrap();

    let trash_only = store
        .put_blob(b"trashed-photo", "image/jpeg", None)
        .unwrap();
    let shared = store.put_blob(b"shared-photo", "image/jpeg", None).unwrap();

    let active_id = store.create_document().unwrap();
    save_body(&store, active_id, &format!("![]({})", shared.hash.uri()));

    let trashed_1 = store.create_document().unwrap();
    save_body(
        &store,
        trashed_1,
        &format!("![]({}) ![]({})", trash_only.hash.uri(), shared.hash.uri()),
    );
    let trashed_2 = store.create_document().unwrap();
    save_body(
        &store,
        trashed_2,
        &format!("![]({})", trash_only.hash.uri()),
    );

    store.trash_document(trashed_1).unwrap();
    store.trash_document(trashed_2).unwrap();

    assert_eq!(store.empty_trash().unwrap(), 2);
    assert!(
        store
            .blob_meta(&trash_only.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_some()
    );
    assert!(
        store
            .blob_meta(&shared.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_none()
    );

    let report = store.gc_blobs(Duration::ZERO).unwrap();
    assert_eq!(report.reaped_blobs, 1);
    assert!(store.blob_meta(&trash_only.hash).unwrap().is_none());
    assert_eq!(store.read_blob(&shared.hash).unwrap(), b"shared-photo");
}

#[test]
fn shared_blob_survives_until_last_referencing_document_is_gone() {
    let store = Store::open_memory().unwrap();

    let meta = store.put_blob(b"shared-logo", "image/png", None).unwrap();
    let uri = format!("![logo]({})", meta.hash.uri());

    let d1 = store.create_document().unwrap();
    let d2 = store.create_document().unwrap();
    save_body(&store, d1, &uri);
    save_body(&store, d2, &uri);

    // Permanently delete d1: d2 still holds a reference.
    store.trash_document(d1).unwrap();
    store.delete_document_forever(d1).unwrap();
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_none()
    );
    assert_eq!(store.gc_blobs(Duration::ZERO).unwrap().reaped_blobs, 0);

    // Remove from d2: now it becomes unreferenced and GC can reap it.
    save_body(&store, d2, "no more logo");
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_some()
    );
    assert_eq!(store.gc_blobs(Duration::ZERO).unwrap().reaped_blobs, 1);
}

#[test]
fn snapshot_keeps_media_after_collection_and_never_touches_sibling_files() {
    let dir = tempfile::tempdir().unwrap();
    let first = Store::open(&dir.path().join("one.sqlite")).unwrap();
    let second = Store::open(&dir.path().join("two.sqlite")).unwrap();
    let meta = first
        .put_blob(b"same directory", "text/plain", None)
        .unwrap();
    let id = first.create_document().unwrap();
    save_body(&first, id, &meta.hash.uri());
    let snapshot_dir = tempfile::tempdir().unwrap();
    let backup = snapshot_dir.path().join("backup.sqlite");
    first.backup_to(&backup).unwrap();

    assert!(!dir.path().join("blobs").exists());
    std::fs::create_dir(dir.path().join("blobs")).unwrap();
    let unrelated = dir.path().join("blobs/unrelated.tersetmp");
    std::fs::write(&unrelated, b"leave me alone").unwrap();
    second.gc_blobs(Duration::ZERO).unwrap();
    assert!(matches!(
        second.read_blob(&meta.hash),
        Err(StoreError::NotFound)
    ));
    assert_eq!(first.read_blob(&meta.hash).unwrap(), b"same directory");
    save_body(&first, id, "removed");
    assert_eq!(first.gc_blobs(Duration::ZERO).unwrap().reaped_blobs, 1);
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"leave me alone");
    drop(first);
    drop(second);
    dir.close().unwrap();

    let restored = Store::open(&backup).unwrap();
    assert_eq!(restored.read_blob(&meta.hash).unwrap(), b"same directory");
    assert_eq!(restored.document_blobs(id).unwrap(), vec![meta.hash]);
    assert!(restored.verify_blobs().unwrap().is_clean());
}

#[test]
fn verify_detects_missing_corrupt_and_dangling_without_blocking_saves() {
    let store = Store::open_memory().unwrap();

    let ok_blob = store.put_blob(b"healthy", "image/png", None).unwrap();
    let corrupt_blob = store
        .put_blob(b"original-bytes", "image/png", None)
        .unwrap();
    let missing_blob = store.put_blob(b"will-vanish", "image/png", None).unwrap();
    let phantom = BlobHash::of_bytes(b"never-ingested");

    // A document containing a dangling reference (`phantom`) MUST still save
    // cleanly — Markdown source is never rejected for referencing an unknown hash.
    let id = store.create_document().unwrap();
    save_body(
        &store,
        id,
        &format!(
            "{} {} {} {}",
            ok_blob.hash.uri(),
            corrupt_blob.hash.uri(),
            missing_blob.hash.uri(),
            phantom.uri()
        ),
    );

    // Simulate same-length damage and a lost payload.
    store
        .conn()
        .execute(
            "UPDATE blob_payloads SET data = ?1 WHERE hash = ?2",
            rusqlite::params![b"tampered-bytes".as_slice(), corrupt_blob.hash.as_str()],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "DELETE FROM blob_payloads WHERE hash = ?1",
            [missing_blob.hash.as_str()],
        )
        .unwrap();

    // Reading the tampered blob reports `BlobCorrupt`, which is NOT workspace corruption.
    let err = store.read_blob(&corrupt_blob.hash).unwrap_err();
    assert!(matches!(err, StoreError::BlobCorrupt { .. }));
    assert!(!err.is_corruption());

    let audit = store.verify_blobs().unwrap();
    assert_eq!(audit.checked, 3);
    assert_eq!(audit.corrupt, vec![corrupt_blob.hash.clone()]);
    assert_eq!(audit.missing, vec![missing_blob.hash.clone()]);
    assert_eq!(audit.dangling_refs, vec![(id, phantom)]);

    let stale_snapshot = store.load_blob_payload(&corrupt_blob.hash).unwrap();
    for data in [
        b"original-bytes".as_slice(),
        b"will-vanish",
        b"never-ingested",
    ] {
        let repaired = store.put_blob(data, "image/png", None).unwrap();
        assert!(repaired.unreferenced_at.is_none());
        assert_eq!(store.read_blob(&repaired.hash).unwrap(), data);
    }
    assert!(matches!(
        stale_snapshot.into_verified_bytes(),
        Err(StoreError::BlobCorrupt { .. })
    ));
    assert!(store.verify_blobs().unwrap().is_clean());
}

#[test]
fn rebuild_blob_refs_and_capture_promotion_keep_refs_authoritative() {
    let store = Store::open_memory().unwrap();

    let meta = store.put_blob(b"captured-img", "image/png", None).unwrap();
    let cap_id = store
        .add_capture(
            &format!("Quick snap ![snap]({})", meta.hash.uri()),
            CaptureIntent::JustSave,
        )
        .unwrap();
    let doc_id = store.capture_to_document(cap_id).unwrap();

    assert_eq!(
        store.document_blobs(doc_id).unwrap(),
        vec![meta.hash.clone()]
    );
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_none()
    );

    // Wipe the derived table and verify `rebuild_blob_refs` restores it identically.
    store
        .conn()
        .execute("DELETE FROM document_blobs", [])
        .unwrap();
    store
        .conn()
        .execute(
            "UPDATE blobs SET unreferenced_at = '2000-01-01 00:00:00'",
            [],
        )
        .unwrap();

    store.rebuild_blob_refs().unwrap();
    assert_eq!(
        store.document_blobs(doc_id).unwrap(),
        vec![meta.hash.clone()]
    );
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_none()
    );
}

#[test]
fn inbox_captures_protect_their_blobs_from_gc() {
    let store = Store::open_memory().unwrap();

    let meta = store
        .put_blob(b"inbox-screenshot", "image/png", None)
        .unwrap();
    store
        .add_capture(
            &format!("Remember ![snap]({})", meta.hash.uri()),
            CaptureIntent::NeedsReading,
        )
        .unwrap();

    // Even with zero grace, a blob referenced by a capture must survive GC.
    let report = store.gc_blobs(Duration::ZERO).unwrap();
    assert_eq!(report.reaped_blobs, 0);
    assert_eq!(store.read_blob(&meta.hash).unwrap(), b"inbox-screenshot");
    assert!(
        store
            .blob_meta(&meta.hash)
            .unwrap()
            .unwrap()
            .unreferenced_at
            .is_none()
    );
}

#[test]
fn failed_ingest_and_gc_roll_back_metadata_and_payload_together() {
    let store = Store::open_memory().unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TRIGGER refuse_insert BEFORE INSERT ON blob_payloads
         BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;",
        )
        .unwrap();
    assert!(store.put_blob(b"media", "text/plain", None).is_err());
    assert_eq!(store.blob_stats().unwrap().total_blobs, 0);
    store
        .conn()
        .execute_batch("DROP TRIGGER refuse_insert")
        .unwrap();
    let meta = store.put_blob(b"media", "text/plain", None).unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_delete BEFORE DELETE ON blob_payloads
         BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;",
        )
        .unwrap();
    let error = store.gc_blobs(Duration::ZERO).unwrap_err();
    assert!(
        error.to_string().contains("simulated write failure"),
        "{error}"
    );
    assert_eq!(store.read_blob(&meta.hash).unwrap(), b"media");
    assert!(store.verify_blobs().unwrap().is_clean());
}

#[test]
fn gc_repairs_stale_index_from_markdown_before_deleting_anything() {
    let store = Store::open_memory().unwrap();
    let a = store
        .put_blob(b"document image", "image/png", None)
        .unwrap();
    let b = store.put_blob(b"capture image", "image/png", None).unwrap();
    let id = store.create_document().unwrap();
    let incomplete = format!("blob://{}中", "a".repeat(63));
    save_body(&store, id, &format!("{incomplete} \0 {}", a.hash.uri()));
    store
        .add_capture(
            &format!("{incomplete} \0 {}", b.hash.uri()),
            CaptureIntent::JustSave,
        )
        .unwrap();
    store
        .conn()
        .execute_batch(
            "DELETE FROM document_blobs;
         UPDATE blobs SET unreferenced_at = '2000-01-01 00:00:00';",
        )
        .unwrap();
    assert_eq!(store.verify_blobs().unwrap().reference_mismatches, 1);
    assert!(!store.gc_blobs(Duration::ZERO).unwrap().did_work());
    assert_eq!(store.document_blobs(id).unwrap(), vec![a.hash.clone()]);
    assert_eq!(store.read_blob(&a.hash).unwrap(), b"document image");
    assert_eq!(store.read_blob(&b.hash).unwrap(), b"capture image");
    assert!(store.verify_blobs().unwrap().is_clean());
}

#[test]
fn partial_capture_uris_do_not_generate_noop_collection_images() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::create(&dir.path().join("notes")).unwrap();
    let retained = store.put_blob(b"kept", "image/png", None).unwrap().hash;
    let partial = format!("my{} {}f", retained.uri(), retained.uri());
    store
        .add_capture(&partial, CaptureIntent::JustSave)
        .unwrap();
    for _ in 0..2 {
        let report = store.gc_blobs(Duration::ZERO).unwrap();
        assert_eq!(report.reaped_blobs, 0);
        assert!(report.recovery_image.is_none());
    }
    assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".pre-gc-")
    }));
    store.put_blob(b"detached", "image/png", None).unwrap();
    let report = store.gc_blobs(Duration::ZERO).unwrap();
    assert_eq!(report.reaped_blobs, 1);
    assert!(report.recovery_image.is_some());
    assert_eq!(store.read_blob(&retained).unwrap(), b"kept");
}

#[test]
fn destructive_collection_keeps_a_verified_standalone_preimage() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("note.sqlite");
    let store = Store::create(&db).unwrap();
    let hash = store.put_blob(b"undoable", "image/png", None).unwrap().hash;
    let skipped = store.gc_blobs(DEFAULT_GC_GRACE).unwrap();
    assert!(skipped.recovery_image.is_none());
    let report = store.gc_blobs(Duration::ZERO).unwrap();
    assert_eq!(report.reaped_blobs, 1);
    assert!(matches!(store.read_blob(&hash), Err(StoreError::NotFound)));
    let before = report.recovery_image.unwrap();
    assert!(Store::verify_file(&before).unwrap().is_clean());
    let recovered = dir.path().join("recovered.sqlite");
    Store::restore_from(&before, &recovered).unwrap();
    let copy = Store::open_existing(&recovered).unwrap();
    assert_eq!(store.workspace_id(), copy.workspace_id());
    assert_eq!(copy.read_blob(&hash).unwrap(), b"undoable");
}

#[test]
fn failed_preimage_verification_blocks_collection_and_rolls_back_its_repairs() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("note.sqlite");
    let store = Store::create(&db).unwrap();
    let candidate = store
        .put_blob(b"candidate", "image/png", None)
        .unwrap()
        .hash;
    let held = store.put_blob(b"in use", "image/png", None).unwrap().hash;
    let id = store.create_document().unwrap();
    save_body(&store, id, &held.uri());
    // GC can rebuild a stale reference set inside the transaction. Its
    // independent preimage must also pass verification before deletion.
    store
        .conn()
        .execute_batch("DELETE FROM document_blobs")
        .unwrap();
    assert!(store.gc_blobs(Duration::ZERO).is_err());
    assert!(store.document_blobs(id).unwrap().is_empty());
    assert_eq!(store.read_blob(&candidate).unwrap(), b"candidate");
    store.rebuild_blob_refs().unwrap();
    assert_eq!(store.gc_blobs(Duration::ZERO).unwrap().reaped_blobs, 1);
    assert_eq!(store.read_blob(&held).unwrap(), b"in use");
}

#[test]
fn damaged_or_unresolved_media_prevents_unrelated_deletions() {
    let store = Store::open_memory().unwrap();
    let candidate = store
        .put_blob(b"candidate", "image/png", None)
        .unwrap()
        .hash;
    let phantom = BlobHash::of_bytes(b"missing");
    let id = store.create_document().unwrap();
    save_body(&store, id, &phantom.uri());
    assert!(matches!(
        store.gc_blobs(Duration::ZERO),
        Err(StoreError::Conflict(_))
    ));
    store.put_blob(b"missing", "image/png", None).unwrap();
    store
        .conn()
        .execute(
            "UPDATE blob_payloads SET data = x'00' WHERE hash=?1",
            [phantom.as_str()],
        )
        .unwrap();
    assert!(matches!(
        store.gc_blobs(Duration::ZERO),
        Err(StoreError::BlobCorrupt { .. })
    ));
    assert_eq!(store.read_blob(&candidate).unwrap(), b"candidate");
}
