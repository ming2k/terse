//! On-disk contracts for admission, publication, locking and crash recovery.
use rusqlite::Connection;
use std::{fs, process::Command};
use tempfile::tempdir;
use terse_store::{Health, SCHEMA_VERSION, Store, StoreError};

#[test]
fn unrelated_and_future_databases_are_rejected_byte_for_byte() {
    let dir = tempdir().unwrap();
    for (i,sql) in [
        "CREATE TABLE important(id INTEGER)",
        "CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL); INSERT INTO meta VALUES('schema_version','9999')",
        "CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL); INSERT INTO meta VALUES('schema_version','7')",
        "CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL); INSERT INTO meta VALUES('schema_version','-1')",
        "",
    ].iter().enumerate() {
        let db=dir.path().join(i.to_string());
        Connection::open(&db).unwrap().execute_batch(sql).unwrap();
        let before=fs::read(&db).unwrap();
        assert!(matches!(Store::open(&db),Err(StoreError::SchemaUnrecognised|StoreError::SchemaTooNew{..})));
        assert_eq!(fs::read(&db).unwrap(),before);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 5);
}

#[test]
fn writer_lease_is_per_file_and_missing_workspaces_are_not_silently_replaced() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("first");
    assert!(Store::open_existing(&db).is_err());
    assert!(!db.exists());
    let a = Store::create(&db).unwrap();
    let b = Store::create(&dir.path().join("second")).unwrap();
    assert_ne!(a.workspace_id(), b.workspace_id());
    assert!(matches!(Store::open_existing(&db), Err(StoreError::Busy)));
    drop(a);
    drop(Store::open_existing(&db).unwrap());
    fs::rename(&db, dir.path().join("moved")).unwrap();
    assert!(Store::open(&db).is_err());
    assert!(!db.exists());
    // An explicit create may reuse an unlocked marker at a missing path.
    let fresh = Store::create(&db).unwrap();
    assert_ne!(fresh.workspace_id(), b.workspace_id());
    let detached = dir.path().join("detached");
    fs::write(dir.path().join("detached-wal"), b"do not touch").unwrap();
    assert!(Store::create(&detached).is_err());
    assert!(!detached.exists());
}

#[test]
fn settings_cannot_change_version_and_storage_errors_are_not_defaults() {
    let s = Store::open_memory().unwrap();
    assert!(s.set_setting("schema_version", "1").is_err());
    assert_eq!(s.get_setting("schema_version").unwrap(), None);
    let v: String = s
        .conn()
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION.to_string());
    s.conn().execute_batch("DROP TABLE settings").unwrap();
    assert!(s.get_setting("settings.test").is_err());
    assert!(s.load_settings().is_err());
}

#[test]
fn index_drift_and_foreign_key_damage_are_not_healthy() {
    let s = Store::open_memory().unwrap();
    s.create_document().unwrap();
    s.conn().execute("DELETE FROM documents_fts", []).unwrap();
    assert_eq!(s.health().unwrap(), Health::IndexNeedsRebuild);
    s.reindex().unwrap();
    assert_eq!(s.health().unwrap(), Health::Healthy);
    s.conn()
        .execute_batch(
            "PRAGMA foreign_keys=OFF; INSERT INTO blocks (id,document_id,ord) VALUES (1,47,0)",
        )
        .unwrap();
    assert!(matches!(s.health(), Err(StoreError::ForeignKey)));
}

#[test]
fn verified_restore_includes_committed_wal_and_assets_and_never_overwrites() {
    let dir = tempdir().unwrap();
    let backup_dir = tempdir().unwrap();
    let db = dir.path().join("db");
    let snap = backup_dir.path().join("snapshot");
    let dst = backup_dir.path().join("restored");
    let s = Store::create(&db).unwrap();
    let policy: (String, i64, bool) = s
        .conn()
        .query_row(
            "SELECT * FROM pragma_journal_mode,pragma_synchronous,pragma_foreign_keys",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(policy, ("wal".into(), 2, true));
    let id = s.create_document().unwrap();
    let hash = s.put_blob(b"contents", "image/png", None).unwrap().hash;
    let mut doc = s.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = format!("# 测试 ![image]({})", hash.uri());
    s.save_document(&doc).unwrap();
    s.backup_reader().unwrap().backup_to(&snap).unwrap();
    assert_eq!(fs::read_dir(backup_dir.path()).unwrap().count(), 1);
    s.trash_document(id).unwrap();
    s.delete_document_forever(id).unwrap();
    s.gc_blobs(std::time::Duration::ZERO).unwrap();
    drop(s);
    dir.close().unwrap();
    let bytes = fs::read(&snap).unwrap();
    assert!(Store::verify_file(&snap).unwrap().is_clean());
    Store::restore_from(&snap, &dst).unwrap();
    assert!(Store::restore_from(&snap, &dst).is_err());
    assert_eq!(fs::read(&snap).unwrap(), bytes);
    let restored = Store::open_existing(&dst).unwrap();
    assert_eq!(restored.read_blob(&hash).unwrap(), b"contents");
    assert_eq!(restored.search("测试").unwrap()[0].title, "测试 image");
    assert_eq!(
        restored.load_document(id).unwrap().unwrap().blocks,
        doc.blocks
    );
}

#[test]
fn failed_validation_never_publishes_a_snapshot_or_consumes_the_destination() {
    let dir = tempdir().unwrap();
    let s = Store::open_memory().unwrap();
    s.put_blob(b"real", "image/png", None).unwrap();
    s.conn()
        .execute("UPDATE blob_payloads SET data=?1", [&b"fake"[..]])
        .unwrap();
    let snap = dir.path().join("snapshot");
    assert!(matches!(
        s.backup_to(&snap),
        Err(StoreError::BlobCorrupt { .. })
    ));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    fs::write(&snap, []).unwrap();
    assert!(Store::open_memory().unwrap().backup_to(&snap).is_err());
    assert_eq!(fs::metadata(snap).unwrap().len(), 0);
}

#[test]
fn abrupt_process_exit_preserves_committed_content_and_discards_partial_edits() {
    const CHILD: &str = "TERSE_TEST_EXIT_CHILD";
    const PREFIX: &str = "terse-crash-test-";
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    if std::env::var_os(CHILD).as_deref() == Some(cwd.as_os_str())
        && cwd.parent() == Some(tmp.as_path())
        && cwd
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(PREFIX)
    {
        let work = cwd.join("child");
        fs::create_dir(&work).unwrap();
        let store = Store::create(&work.join("crash.sqlite")).unwrap();
        let id = store.create_document().unwrap();
        let mut doc = store.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "durable".into();
        store.save_document(&doc).unwrap();
        store
            .conn()
            .execute_batch("BEGIN IMMEDIATE; DELETE FROM blocks; DELETE FROM documents_fts;")
            .unwrap();
        // Do not unwind or checkpoint. The parent must recover via SQLite.
        std::process::exit(71);
    }
    let dir = tempfile::Builder::new()
        .prefix(PREFIX)
        .tempdir_in(tmp)
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "abrupt_process_exit_preserves_committed_content_and_discards_partial_edits",
        ])
        .current_dir(&root)
        .env(CHILD, &root)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(71), "child output {:?}", result);
    let store = Store::open_existing(&root.join("child/crash.sqlite")).unwrap();
    assert_eq!(store.health().unwrap(), Health::Healthy);
    let id = store.list_documents().unwrap()[0].id;
    assert_eq!(
        store.load_document(id).unwrap().unwrap().blocks[0].text,
        "durable"
    );
    assert_eq!(store.search("durable").unwrap().len(), 1);
}

#[test]
fn exports_cannot_replace_a_workspace_or_its_journals() {
    let temp = tempdir().unwrap();
    let db = temp.path().join("notes");
    let s = Store::create(&db).unwrap();
    let note = s.create_document().unwrap();
    for name in [
        "notes",
        "notes-wal",
        "notes-shm",
        "notes-journal",
        "notes.terse-lock",
    ] {
        assert!(s.write_export(&temp.path().join(name), b"oops").is_err());
    }
    drop(s);
    assert!(
        Store::open_existing(&db)
            .unwrap()
            .load_document(note)
            .unwrap()
            .is_some()
    );
}

#[test]
fn verification_checks_the_actual_indexed_text_and_derived_titles() {
    let temp = tempdir().unwrap();
    let db = temp.path().join("notes");
    let s = Store::create(&db).unwrap();
    s.create_document().unwrap();
    s.conn()
        .execute("UPDATE documents_fts SET body='stale'", [])
        .unwrap();
    assert!(Store::verify_file(&db).is_err());
    s.reindex().unwrap();
    s.conn()
        .execute("UPDATE documents SET title='unrelated'", [])
        .unwrap();
    assert!(Store::verify_file(&db).is_err());
    s.reindex().unwrap();
    assert!(Store::verify_file(&db).unwrap().is_clean());
}

#[test]
fn sqlite_full_rolls_back_the_document_and_allows_retry() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bounded.sqlite");
    let store = Store::create(&path).unwrap();
    let id = store.create_document().unwrap();
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = "Committed".into();
    store.save_document(&doc).unwrap();
    let saved = store.load_document(id).unwrap().unwrap();
    let mut draft = saved.clone();
    draft.blocks[0].text = "More content ".repeat(100_000);
    // Lower the page budget to the current size. Force SQLite itself to
    // return SQLITE_FULL without filling the machine's filesystem.
    store
        .conn()
        .execute_batch("PRAGMA max_page_count=1")
        .unwrap();
    assert!(matches!(
        store.save_document(&draft),
        Err(StoreError::DiskFull)
    ));
    assert!(store.conn().is_autocommit());
    let actual = store.load_document(id).unwrap().unwrap();
    assert_eq!(actual.base_version, saved.base_version);
    assert_eq!(actual.blocks, saved.blocks);
    assert_eq!(store.search("Committed").unwrap().len(), 1);
    assert!(Store::verify_file(&path).unwrap().is_clean());
    store
        .conn()
        .execute_batch("PRAGMA max_page_count=100000")
        .unwrap();
    assert_eq!(
        store.save_document(&draft).unwrap().version(),
        saved.base_version + 1
    );
    drop(store);
    assert_eq!(
        Store::open_existing(&path)
            .unwrap()
            .load_document(id)
            .unwrap()
            .unwrap()
            .blocks,
        draft.blocks
    );
}

#[test]
fn background_backup_reads_the_last_commit_during_a_write() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("active.sqlite");
    let snapshot = dir.path().join("snapshot.sqlite");
    let store = Store::create(&path).unwrap();
    let id = store.create_document().unwrap();
    let hash = store
        .put_blob(b"published", "image/png", None)
        .unwrap()
        .hash;
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = format!("Confirmed ![image]({})", hash.uri());
    store.save_document(&doc).unwrap();

    // Deliberately inconsistent mid-transaction. The background connection
    // must see all three projections and payloads from the same old commit.
    let reader = store.backup_reader().unwrap();
    store
        .conn()
        .execute_batch(
            "BEGIN IMMEDIATE;
         DELETE FROM document_blobs;
         DELETE FROM blobs;
         DELETE FROM documents_fts;
         UPDATE blocks SET text = 'uncommitted';",
        )
        .unwrap();
    std::thread::scope(|scope| {
        let dest = &snapshot;
        scope
            .spawn(move || reader.backup_to(dest))
            .join()
            .unwrap()
            .unwrap();
    });
    store.conn().execute_batch("ROLLBACK").unwrap();
    let copy = Store::open_existing(&snapshot).unwrap();
    assert_eq!(copy.load_document(id).unwrap().unwrap().blocks, doc.blocks);
    assert_eq!(copy.document_blobs(id).unwrap(), vec![hash.clone()]);
    assert_eq!(copy.read_blob(&hash).unwrap(), b"published");
    assert_eq!(copy.search("Confirmed").unwrap().len(), 1);
}

#[test]
fn protected_names_stay_unused_even_when_targets_are_missing() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("notes");
    let s = Store::create(&db).unwrap();
    let reader = s.backup_reader().unwrap();
    let snap = reader.rolling_snapshot(101).unwrap();
    let folder = reader.rolling_directory().unwrap();
    let old = dir.path().join("old");
    drop(Store::create(&old).unwrap());
    fs::remove_file(&old).unwrap();

    for target in [
        dir.path().join("notes-journal"),
        dir.path().join("neighbour-wal"),
        dir.path().join("neighbour-shm"),
        dir.path().join("neighbour.terse-lock"),
        dir.path().join("notes.pre-v6-deadbeef01234567.sqlite"),
        dir.path().join("neighbour.pre-gc-deadbeef01234567.sqlite"),
        folder.join("snapshot-00000000000000000102.sqlite"),
        folder.join("extra.md"),
    ] {
        assert!(
            s.write_export(&target, b"oops").is_err(),
            "{}",
            target.display()
        );
        assert!(s.backup_to(&target).is_err());
        assert!(reader.backup_to(&target).is_err());
        assert!(Store::restore_from(&snap, &target).is_err());
        assert!(Store::open(&target).is_err());
        assert!(Store::create(&target).is_err());
        assert!(!target.exists());
    }
    assert!(s.write_export(&old, b"oops").is_err());
    assert!(s.backup_to(&old).is_err());
    assert!(Store::restore_from(&snap, &old).is_err());
    assert!(!old.exists());
    assert!(Store::verify_file(&snap).unwrap().is_clean());
}

#[test]
fn exports_preserve_neighbours_and_recovery_images_but_can_replace_markdown() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("db");
    let s = Store::create(&db).unwrap();
    let adjacent = dir.path().join("neighbour.md");
    let other = Store::create(&adjacent).unwrap();
    other.create_document().unwrap();
    let standalone = dir.path().join("standalone.md");
    s.backup_to(&standalone).unwrap();
    let snap = s.backup_reader().unwrap().rolling_snapshot(123).unwrap();
    let pre = dir.path().join("db.pre-v6-0123456789abcdef.sqlite");
    fs::copy(&standalone, &pre).unwrap();
    let gc = dir.path().join("db.pre-gc-0123456789abcdef.sqlite");
    fs::copy(&standalone, &gc).unwrap();
    for target in [&adjacent, &standalone, &snap, &pre, &gc] {
        assert!(s.check_export_destination(target).is_err());
        assert!(s.write_export(target, b"oops").is_err());
        assert!(terse_store::write_atomic(target, b"oops").is_err());
        assert!(Store::verify_file(target).unwrap().is_clean());
    }
    for target in [&snap, &pre, &gc] {
        assert!(Store::open_existing(target).is_err());
        let dest = dir.path().join("restored");
        Store::restore_from(target, &dest).unwrap();
        assert!(Store::verify_file(&dest).unwrap().is_clean());
        fs::remove_file(dest).unwrap();
    }
    let markdown = dir.path().join("export.md");
    s.write_export(&markdown, b"before").unwrap();
    s.write_export(&markdown, b"after").unwrap();
    assert_eq!(fs::read(markdown).unwrap(), b"after");

    let asset = dir.path().join("asset.png");
    fs::write(&asset, b"mine").unwrap();
    assert!(s.write_export(&asset, b"other").is_err());
    s.write_export(&asset, b"mine").unwrap();
    assert_eq!(fs::read(asset).unwrap(), b"mine");
}

#[cfg(unix)]
#[test]
fn aliases_do_not_bypass_protected_names_or_redirect_rotation() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let db = dir.path().join("db");
    let s = Store::create(&db).unwrap();
    let reader = s.backup_reader().unwrap();
    let folder = reader.rolling_directory().unwrap();
    let snap = reader.rolling_snapshot(42).unwrap();
    let alias = dir.path().join("alias");
    symlink(&folder, &alias).unwrap();
    let new_target = alias.join("new.md");
    assert!(s.write_export(&new_target, b"oops").is_err());
    assert!(s.backup_to(&new_target).is_err());
    assert!(Store::open(&new_target).is_err());
    assert!(!new_target.exists());
    let link = dir.path().join("link.md");
    symlink(&snap, &link).unwrap();
    assert!(Store::open_existing(&link).is_err());
    assert!(s.write_export(&link, b"oops").is_err());
    assert!(link.is_symlink());
    let hard = dir.path().join("hard.md");
    fs::hard_link(&db, &hard).unwrap();
    assert!(s.write_export(&hard, b"oops").is_err());
    assert!(Store::verify_file(&hard).is_err());
    fs::remove_file(hard).unwrap();
    let dangling = dir.path().join("dangling.md");
    symlink(dir.path().join("absent"), &dangling).unwrap();
    assert!(s.write_export(&dangling, b"oops").is_err());
    assert!(s.backup_to(&dangling).is_err());
    assert!(dangling.is_symlink());
    let neighbour = dir.path().join("other");
    let other = Store::create(&neighbour).unwrap();
    symlink(&folder, dir.path().join("other.backups")).unwrap();
    assert!(other.backup_reader().unwrap().rolling_snapshot(43).is_err());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
fn recovery_bundle_files_are_write_once_even_for_the_same_workspace() {
    let dir = tempdir().unwrap();
    let s = Store::open_memory().unwrap();
    let bundle = dir
        .path()
        .join("recovery")
        .join(s.workspace_id())
        .join("note-4-v2-123");
    fs::create_dir_all(bundle.join("portable_assets")).unwrap();
    for name in ["draft.md", "portable.md", "portable_assets/photo.png"] {
        let path = bundle.join(name);
        s.write_export(&path, b"recover me").unwrap();
        assert!(s.check_export_destination(&path).is_err());
        assert!(s.write_export(&path, b"different contents").is_err());
        assert!(terse_store::write_atomic(&path, b"different contents").is_err());
        assert_eq!(fs::read(path).unwrap(), b"recover me");
    }
}

#[test]
fn reindex_copy_rejects_non_search_damage_and_reserved_destinations() {
    let work = tempdir().unwrap();
    let output = tempdir().unwrap();
    let db = work.path().join("live.sqlite");
    let clean = work.path().join("clean.sqlite");
    let store = Store::create(&db).unwrap();
    let note = store.create_document().unwrap();
    let asset = store.put_blob(b"bytes", "image/png", None).unwrap().hash;
    let mut doc = store.load_document(note).unwrap().unwrap();
    doc.blocks[0].text = format!("![image]({})", asset.uri());
    store.save_document(&doc).unwrap();
    store.backup_to(&clean).unwrap();
    let dst = output.path().join("unused.sqlite");

    // A stale title must never mask a different verification failure. Use a
    // fresh synthetic image each time, including a relation violation with
    // otherwise valid rows and a damaged attachment reference projection.
    for (n, sql) in [
        "UPDATE meta SET value='6' WHERE key='schema_version'",
        "UPDATE meta SET value='9999' WHERE key='schema_version'",
        "DELETE FROM blocks",
        "UPDATE documents SET next_block_id=1",
        "PRAGMA foreign_keys=OFF; UPDATE blocks SET document_id=99",
        "UPDATE blob_payloads SET data=x'01'",
        "DELETE FROM document_blobs",
        "CREATE TRIGGER alter_source AFTER UPDATE ON documents BEGIN DELETE FROM blocks; END",
    ]
    .iter()
    .enumerate()
    {
        let src = work.path().join(format!("damaged-{n}.sqlite"));
        fs::copy(&clean, &src).unwrap();
        {
            let conn = Connection::open(&src).unwrap();
            conn.execute("UPDATE documents SET title='old'", [])
                .unwrap();
            conn.execute_batch(sql).unwrap();
        }
        let before = fs::read(&src).unwrap();
        assert!(Store::reindex_copy(&src, &dst).is_err(), "{sql}");
        assert_eq!(fs::read_dir(output.path()).unwrap().count(), 0, "{sql}");
        assert_eq!(fs::read(&src).unwrap(), before);
    }

    let before = fs::read(&clean).unwrap();
    assert!(Store::reindex_copy(&clean, &clean).is_err());
    assert_eq!(fs::read(&clean).unwrap(), before);
    let reserved = output.path().join("other-wal");
    assert!(Store::reindex_copy(&clean, &reserved).is_err());
    assert!(!reserved.exists());
    let sidecar = output.path().join("unused.sqlite-wal");
    fs::write(&sidecar, b"keep").unwrap();
    assert!(Store::reindex_copy(&clean, &dst).is_err());
    assert_eq!(fs::read(sidecar).unwrap(), b"keep");
    assert!(!dst.exists());
}

#[test]
fn reindex_copy_includes_committed_wal_and_restores_search_membership() {
    let work = tempdir().unwrap();
    let db = work.path().join("live.sqlite");
    let dst = work.path().join("reindexed.sqlite");
    let store = Store::create(&db).unwrap();
    let note = store.create_document().unwrap();
    let mut doc = store.load_document(note).unwrap().unwrap();
    doc.blocks[0].text = "liveword".into();
    let version = store.save_document(&doc).unwrap().version();
    let captured = store
        .add_capture("inboxword", terse_store::CaptureIntent::JustSave)
        .unwrap();
    store
        .conn()
        .execute_batch("DELETE FROM documents_fts; DELETE FROM captures_fts;")
        .unwrap();
    assert_eq!(store.health().unwrap(), Health::IndexNeedsRebuild);
    Store::reindex_copy(&db, &dst).unwrap();
    assert_eq!(store.health().unwrap(), Health::IndexNeedsRebuild);
    assert!(Store::verify_file(&dst).unwrap().is_clean());
    let copy = Store::open_existing(&dst).unwrap();
    assert_eq!(copy.search_documents("liveword").unwrap()[0].id, note.0);
    assert_eq!(copy.search("inboxword").unwrap()[0].id, captured);
    let restored = copy.load_document(note).unwrap().unwrap();
    assert_eq!(restored.blocks, doc.blocks);
    assert_eq!(restored.base_version, version);
}
