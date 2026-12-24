//! End-to-end migrations on synthetic, on-disk workspaces. The fixtures never
//! access the user's home directory or require a pre-existing local workspace.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, params};
use terse_editor::DocId;
use terse_store::{BlobHash, Health, SaveOutcome, Store, StoreError, schema::migrate};

const BYTES: &[u8] = b"synthetic media";

fn install_v6(path: &Path) -> PathBuf {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(V6_BASELINE).unwrap();
    conn.execute_batch(
        "INSERT INTO meta VALUES ('schema_version','6'), ('settings.font_size','23'),
                                  ('settings.future','keep'), ('unrelated','unchanged');
         INSERT INTO documents(id,title,revision) VALUES(1,'stale',7);
         INSERT INTO documents(id,title,status) VALUES(2,'stale','trashed');
         INSERT INTO blocks(id,document_id,ord,text) VALUES(1,2,0,'# trashed');
         INSERT INTO captures(content,status) VALUES('inboxword','inbox'),
             ('archivedword','archived'),('convertedword','converted');",
    )
    .unwrap();
    let hash = BlobHash::of_bytes(BYTES);
    conn.execute(
        "INSERT INTO blobs(hash,byte_len) VALUES (?1,?2)",
        params![hash.as_str(), BYTES.len()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blocks(id,document_id,ord,text,revision) VALUES(42,1,0,?1,1)",
        [format!("# hello ![photo]({})", hash.uri())],
    )
    .unwrap();
    // Leave the reference projection and FTS stale to exercise repair.
    let file = path
        .parent()
        .unwrap()
        .join("blobs")
        .join(&hash.as_str()[..2])
        .join(hash.as_str());
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    file
}

fn rollback_images(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("workspace.sqlite.pre-v6-")
        })
        .collect()
}

#[test]
fn v6_media_migrate_once_and_the_result_is_self_contained() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    let file = install_v6(&path);
    fs::write(&file, BYTES).unwrap();
    let hash = BlobHash::of_bytes(BYTES);
    let store = Store::open(&path).unwrap();
    let id = store.workspace_id().to_owned();
    assert_eq!(id.len(), 32);
    assert!(
        id.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_eq!(store.health().unwrap(), Health::Healthy);
    assert_eq!(store.load_settings().unwrap().font_size, 23.);
    assert_eq!(store.list_documents().unwrap()[0].title, "hello photo");
    assert_eq!(store.list_trashed().unwrap()[0].title, "trashed");
    for _ in 0..2 {
        assert!(store.search("trashed").unwrap().is_empty());
        assert!(store.search("archivedword").unwrap().is_empty());
        assert!(store.search("convertedword").unwrap().is_empty());
        assert_eq!(store.search("inboxword").unwrap().len(), 1);
        assert_eq!(store.search("hello").unwrap().len(), 1);
        store.reindex().unwrap();
    }
    assert_eq!(store.document_blobs(DocId(1)).unwrap(), vec![hash.clone()]);
    assert_eq!(store.read_blob(&hash).unwrap(), BYTES);
    assert!(store.verify_blobs().unwrap().is_clean());
    let mut doc = store.load_document(DocId(1)).unwrap().unwrap();
    assert_eq!(doc.next_block_id().0, 43);
    doc.blocks[0].text.push_str(" edited");
    doc.revision += 1;
    assert_eq!(
        store.save_document(&doc).unwrap(),
        SaveOutcome::Saved { version: 8 }
    );

    // Test against a different directory with no sibling blobs/ tree.
    let isolated = tempfile::tempdir().unwrap();
    let snapshot = isolated.path().join("snapshot.sqlite");
    store.backup_to(&snapshot).unwrap();
    drop(store);
    assert_eq!(fs::read(&file).unwrap(), BYTES);
    let restored = Store::open(&snapshot).unwrap();
    assert_eq!(restored.workspace_id(), id);
    assert_eq!(restored.read_blob(&hash).unwrap(), BYTES);
    assert_eq!(
        restored.load_document(DocId(1)).unwrap().unwrap().blocks,
        doc.blocks
    );

    let current = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        current
            .query_row(
                "SELECT count(*) FROM meta WHERE key GLOB 'settings.*'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        current
            .query_row(
                "SELECT value FROM settings WHERE key='settings.future'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "keep"
    );
    assert_eq!(
        current
            .query_row("SELECT value FROM meta WHERE key='unrelated'", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
        "unchanged"
    );
    drop(current);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(reopened.workspace_id(), id);
    let images = rollback_images(&path);
    assert_eq!(images.len(), 1);
    let old = Connection::open_with_flags(&images[0], OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        old.query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "6"
    );
    assert_eq!(
        old.query_row("SELECT title FROM documents WHERE id=1", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "stale"
    );
}

#[test]
fn v6_live_wal_commits_reach_both_the_upgrade_and_rollback_image() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    let file = install_v6(&path);
    fs::write(file, BYTES).unwrap();
    // Keep another connection alive so SQLite cannot checkpoint on last close.
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=0;
         PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .unwrap();
    let before = fs::read(&path).unwrap();
    writer
        .execute_batch(
            "BEGIN IMMEDIATE;
         INSERT INTO documents(id, title, revision) VALUES(3,'old title', 12);
         INSERT INTO blocks(id, document_id, ord, text) VALUES(42,3,0,'# walcommit');
         COMMIT;",
        )
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(
        fs::metadata(dir.path().join("workspace.sqlite-wal"))
            .unwrap()
            .len()
            > 32
    );

    let store = Store::open(&path).unwrap();
    let doc = store.load_document(DocId(3)).unwrap().unwrap();
    assert_eq!(doc.blocks[0].text, "# walcommit");
    assert_eq!(doc.next_block_id().0, 43);
    assert_eq!(store.search("walcommit").unwrap().len(), 1);
    assert_eq!(store.read_blob(&BlobHash::of_bytes(BYTES)).unwrap(), BYTES);
    let images = rollback_images(&path);
    assert_eq!(images.len(), 1);
    let old = Connection::open_with_flags(&images[0], OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        old.query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "6"
    );
    assert_eq!(
        old.query_row("SELECT text FROM blocks WHERE document_id=3", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "# walcommit"
    );
    drop(store);
    drop(writer);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.load_document(DocId(3)).unwrap().unwrap().blocks,
        doc.blocks
    );
    assert_eq!(reopened.health().unwrap(), Health::Healthy);
}

#[test]
fn missing_or_changed_external_media_never_replaces_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    let file = install_v6(&path);
    let before = fs::read(&path).unwrap();
    let mut db = Connection::open(&path).unwrap();
    assert!(matches!(migrate(&mut db), Err(StoreError::Conflict(_))));
    drop(db);
    assert!(matches!(
        Store::open(&path),
        Err(StoreError::Unavailable(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(rollback_images(&path).is_empty());
    fs::write(&file, vec![b'x'; BYTES.len()]).unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(StoreError::BlobCorrupt { .. })
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(rollback_images(&path).is_empty());
    fs::write(&file, BYTES).unwrap();
    assert!(
        Store::open(&path)
            .unwrap()
            .verify_blobs()
            .unwrap()
            .is_clean()
    );
}

#[test]
fn unsupported_delete_journal_databases_are_refused_without_switching_to_wal() {
    for sql in [
        "CREATE TABLE unrelated (id INTEGER)",
        "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta VALUES('schema_version','99')",
        "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta VALUES('schema_version','6')",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sqlite");
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            Store::open(&path),
            Err(StoreError::SchemaUnrecognised | StoreError::SchemaTooNew { .. })
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!dir.path().join("workspace.sqlite-wal").exists());
    }
}

#[test]
fn unexpected_legacy_schema_cannot_run_migrations_or_change_data() {
    for change in [
        "ALTER TABLE events RENAME COLUMN payload_json TO future_payload",
        "CREATE TABLE future_content(id INTEGER PRIMARY KEY, body TEXT)",
        "CREATE TRIGGER remove_source AFTER UPDATE ON documents BEGIN DELETE FROM blocks; END",
        "ALTER TABLE blocks DROP COLUMN revision;
         ALTER TABLE blocks ADD COLUMN revision INTEGER DEFAULT 0",
        "DROP TABLE document_blobs;
         CREATE TABLE document_blobs (
            document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
            blob_hash TEXT NOT NULL REFERENCES blobs(hash) ON DELETE CASCADE,
            PRIMARY KEY(document_id,blob_hash))",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sqlite");
        let file = install_v6(&path);
        fs::write(&file, BYTES).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch(change)
            .unwrap();
        let before = fs::read(&path).unwrap();
        assert!(
            matches!(
                Store::open_existing(&path),
                Err(StoreError::SchemaUnrecognised)
            ),
            "{change}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read(file).unwrap(), BYTES);
        assert!(rollback_images(&path).is_empty());
    }
}

#[test]
fn v6_tables_that_recycle_ids_are_refused_without_changes() {
    for table in ["documents", "captures"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sqlite");
        let (prefix, fields) = V6_BASELINE
            .split_once(&format!("CREATE TABLE {table} ("))
            .unwrap();
        let fields = fields.replacen("PRIMARY KEY AUTOINCREMENT", "PRIMARY KEY", 1);
        let sql = format!(
            "{prefix}CREATE TABLE {table} ({fields}
                           INSERT INTO meta VALUES ('schema_version','6');"
        );
        Connection::open(&path)
            .unwrap()
            .execute_batch(&sql)
            .unwrap();
        let before = fs::read(&path).unwrap();
        assert!(
            matches!(Store::open(&path), Err(StoreError::SchemaUnrecognised)),
            "{table}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(rollback_images(&path).is_empty());
    }
}

#[test]
fn v4_rebuild_preserves_the_sequence_even_when_all_documents_were_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    let (pre_media, _) = V6_BASELINE.split_once("CREATE TABLE blobs").unwrap();
    let v4 = pre_media.replace(" CHECK (status IN ('active', 'trashed'))", "");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&v4).unwrap();
        conn.execute_batch(
            "INSERT INTO meta VALUES ('schema_version','4');
             INSERT INTO documents(id) VALUES (501);
             DELETE FROM documents;",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.create_document().unwrap(), DocId(502));
}

/// Frozen v6 DDL, independent of the production schema and migration functions.
const V6_BASELINE: &str = include_str!("fixtures/v6.sql");

/// The publication step copies a validated candidate into a WAL database.
/// Stop between backup steps before SQLITE_DONE. Even a large staged image
/// must not publish an intermediate schema or overwrite the original text.
#[test]
fn interrupted_wal_publication_can_be_retried_from_the_old_version() {
    const CHILD: &str = "TERSE_TEST_UPGRADE_INTERRUPTION";
    const PREFIX: &str = "terse-wal-publication-";
    let scratch = std::env::temp_dir().canonicalize().unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    // An inherited variable must never turn the checkout into a scratch
    // database directory. Require the exact path and reserve a new subdirectory.
    if std::env::var_os(CHILD).as_deref() == Some(cwd.as_os_str())
        && cwd.parent() == Some(scratch.as_path())
        && cwd
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(PREFIX)
    {
        let work = cwd.join("child");
        fs::create_dir(&work).unwrap();
        let path = work.join("legacy.sqlite");
        let media = install_v6(&path);
        fs::write(media, BYTES).unwrap();
        let mut target = Connection::open(path).unwrap();
        target
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA cache_size=3;")
            .unwrap();
        let candidate = Store::open_memory().unwrap();
        candidate
            .put_blob(&vec![42; 2 * 1024 * 1024], "application/octet-stream", None)
            .unwrap();
        let backup = rusqlite::backup::Backup::new(candidate.conn(), &mut target).unwrap();
        assert_eq!(
            backup.step(128).unwrap(),
            rusqlite::backup::StepResult::More
        );
        std::process::exit(72);
    }
    let dir = tempfile::Builder::new()
        .prefix(PREFIX)
        .tempdir_in(scratch)
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "interrupted_wal_publication_can_be_retried_from_the_old_version",
        ])
        .current_dir(&root)
        .env(CHILD, &root)
        .output()
        .unwrap();
    assert_eq!(status.status.code(), Some(72), "child output {:?}", status);
    let path = root.join("child").join("legacy.sqlite");
    let old = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let version: String = old
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, "6");
    drop(old);
    let upgraded = Store::open_existing(&path).unwrap();
    assert_eq!(upgraded.list_documents().unwrap()[0].title, "hello photo");
    assert_eq!(
        upgraded.read_blob(&BlobHash::of_bytes(BYTES)).unwrap(),
        BYTES
    );
}
