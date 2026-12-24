//! A fresh database and a fully migrated one must be indistinguishable.
//!
//! This is the property that keeps `BASELINE` and the migration chain from
//! drifting apart, and it cannot be checked by reading the two definitions side
//! by side — they are hundreds of lines apart and edit at different times. So it
//! is checked structurally: build both, compare every object SQLite knows about.
//!
//! The v1 baseline below is the historical schema, reproduced verbatim and never
//! edited. It is the only copy of "what the first release wrote" that exists in
//! this repository, which is exactly why it lives in a test.

use rusqlite::Connection;
use terse_store::{SaveOutcome, Store, StoreError, schema::migrate};

/// Every named object in the database, excluding SQLite's internals and FTS5's
/// shadow tables (their names are an implementation detail; their *existence* is
/// implied by the virtual table itself).
fn schema_objects(conn: &Connection) -> Vec<(String, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT type, name, COALESCE(sql, '')
               FROM sqlite_master
              WHERE name NOT GLOB 'sqlite_*'
                AND name NOT GLOB 'documents_fts_*'
                AND name NOT GLOB 'captures_fts_*'
              ORDER BY type, name",
        )
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn columns(conn: &Connection, table: &str) -> Vec<(String, String, i64)> {
    let mut stmt = conn
        .prepare("SELECT name, type, \"notnull\" FROM pragma_table_info(?1) ORDER BY cid")
        .unwrap();
    stmt.query_map([table], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn indexes(conn: &Connection, table: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master
              WHERE type = 'index' AND tbl_name = ?1 AND name NOT LIKE 'sqlite_%'
              ORDER BY name",
        )
        .unwrap();
    stmt.query_map([table], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

/// Normalise SQLite's own DDL spelling so `"blocks"` and `blocks` compare equal:
/// `ALTER TABLE ... RENAME` quotes the name it rewrites, and ADD COLUMN
/// places its new comma after the existing line break.
fn normalise(sql: &str) -> String {
    sql.replace("\"", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" ,", ",")
        .replace(" )", ")")
}

fn fresh_database() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate(&mut conn).unwrap();
    conn
}

fn build_v1() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    install_v1(&conn);
    conn
}

fn install_v1(conn: &Connection) {
    conn.execute_batch(V1_BASELINE).unwrap();
    conn.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta(key, value) VALUES ('schema_version', '1');",
    )
    .unwrap();
}

#[test]
fn fresh_database_matches_a_fully_migrated_one() {
    let fresh = fresh_database();
    let mut migrated = build_v1();
    migrate(&mut migrated).unwrap();

    let fresh_objects = schema_objects(&fresh);
    let migrated_objects = schema_objects(&migrated);

    let fresh_names: Vec<(&str, &str)> = fresh_objects
        .iter()
        .map(|(t, n, _)| (t.as_str(), n.as_str()))
        .collect();
    let migrated_names: Vec<(&str, &str)> = migrated_objects
        .iter()
        .map(|(t, n, _)| (t.as_str(), n.as_str()))
        .collect();
    assert_eq!(
        fresh_names, migrated_names,
        "the same objects must exist in both databases"
    );

    for ((kind, name, fresh_sql), (_, _, migrated_sql)) in
        fresh_objects.iter().zip(migrated_objects.iter())
    {
        // Column-level comparisons below cover the tables; here the DDL itself
        // must agree once SQLite's quoting is normalised away.
        assert_eq!(
            normalise(fresh_sql),
            normalise(migrated_sql),
            "{kind} {name} DDL differs"
        );
    }
}

#[test]
fn every_table_has_identical_columns() {
    let fresh = fresh_database();
    let mut migrated = build_v1();
    migrate(&mut migrated).unwrap();

    for table in [
        "meta",
        "documents",
        "blocks",
        "sources",
        "knowledge_objects",
        "relations",
        "prompts",
        "prompt_targets",
        "review_states",
        "review_logs",
        "captures",
        "projects",
        "project_links",
        "events",
        "blobs",
        "document_blobs",
        "blob_payloads",
        "settings",
    ] {
        assert_eq!(
            columns(&fresh, table),
            columns(&migrated, table),
            "columns of {table} differ"
        );
        assert_eq!(
            indexes(&fresh, table),
            indexes(&migrated, table),
            "indexes of {table} differ"
        );
    }
}

#[test]
fn the_search_tables_are_present_in_both() {
    let fresh = fresh_database();
    let mut migrated_conn = build_v1();
    migrate(&mut migrated_conn).unwrap();

    for conn in [&fresh, &migrated_conn] {
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master
                  WHERE type = 'table' AND name IN ('documents_fts', 'captures_fts')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2);
        assert!(
            conn.query_row("SELECT count(*) FROM documents_fts", [], |r| r
                .get::<_, i64>(0))
                .is_ok()
        );
    }
    // And the typed search entry point works on a migrated database file.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");
    {
        let mut conn = Connection::open(&path).unwrap();
        install_v1(&conn);
        migrate(&mut conn).unwrap();
    }
    let migrated = Store::open(&path).unwrap();
    assert!(migrated.search("anything").is_ok());
}

#[test]
fn migrated_version_is_current_and_downgrades_are_refused() {
    let mut conn = build_v1();
    migrate(&mut conn).unwrap();
    let v: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v, terse_store::SCHEMA_VERSION.to_string());

    conn.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [(terse_store::SCHEMA_VERSION + 1).to_string()],
    )
    .unwrap();
    assert!(matches!(
        migrate(&mut conn),
        Err(terse_store::StoreError::SchemaTooNew { .. })
    ));
}

/// The historical v1 schema, exactly as shipped. Never edit.
const V1_BASELINE: &str = include_str!("fixtures/v1.sql");

/// Real content must survive the whole chain, and the migrated database must be
/// usable through the normal API afterwards.
#[test]
fn legacy_content_survives_and_is_writable_after_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.sqlite");

    {
        let conn = Connection::open(&path).unwrap();
        install_v1(&conn);
        conn.execute_batch(
            "INSERT INTO documents (id, title, status, revision)
                 VALUES (1, 'legacy', 'active', 7);
             INSERT INTO documents(id) VALUES (99);
             DELETE FROM documents WHERE id=99;
             INSERT INTO blocks (id, document_id, ord, kind, kind_param, indent, text, revision)
                 VALUES (1, 1, 0, 0, 0, 0, 'legacy body', 3);
             INSERT INTO blocks (id, document_id, ord, kind, kind_param, indent, text, revision)
                 VALUES (2, 1, 1, 1, 2, 0, 'legacy head', 3);
             INSERT INTO marks (block_id, start, end, kind, data)
                 VALUES (1, 0, 6, 0, '');
             INSERT INTO marks (block_id, start, end, kind, data)
                 VALUES (1, 7, 11, 4, 'https://example.com');",
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();
    assert_eq!(store.health().unwrap(), terse_store::Health::Healthy);

    // Marks folded into source, block tier folded into source.
    let doc = store
        .load_document(terse_editor::DocId(1))
        .unwrap()
        .unwrap();
    assert_eq!(doc.blocks[0].text, "**legacy** [body](https://example.com)");
    assert_eq!(doc.blocks[1].text, "## legacy head");
    assert_eq!(doc.title(), "legacy head");

    assert_eq!(store.list_documents().unwrap()[0].title, "legacy head");
    assert_eq!(store.search("legacy").unwrap().len(), 1);

    // The old blocks were last edited at v3. The persisted document head
    // is v7, and the first edit must commit relative to that head.
    let mut doc = doc;
    assert_eq!(doc.next_block_id().0, 3);
    doc.blocks[1].text = "## corrected".into();
    doc.revision += 1;
    assert_eq!(
        store.save_document(&doc).unwrap(),
        SaveOutcome::Saved { version: 8 }
    );

    let id = store.create_document().unwrap();
    assert_eq!(id.0, 100, "deleted document IDs must stay retired");
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = "second body".into();
    doc.revision += 1;
    store.save_document(&doc).unwrap();
    assert_eq!(store.search("second").unwrap().len(), 1);

    drop(store);
    let reopened = Store::open(&path).unwrap();
    let doc = reopened
        .load_document(terse_editor::DocId(1))
        .unwrap()
        .unwrap();
    assert_eq!(doc.title(), "corrected");
    assert_eq!(doc.blocks[1].text, "## corrected");
}

/// Unsupported historical data must leave the original available for recovery.
/// Include a valid preceding block so an earlier fold has already run.
#[test]
fn invalid_legacy_ranges_and_unrepresentable_payloads_leave_disk_untouched() {
    for change in [
        "UPDATE marks SET start=-1 WHERE block_id=2",
        "UPDATE marks SET start=2 WHERE block_id=2",
        "UPDATE marks SET end=2 WHERE block_id=2",
        "UPDATE marks SET end=7 WHERE block_id=2",
        "UPDATE marks SET start=3,end=3 WHERE block_id=2",
        "UPDATE marks SET start=6,end=3 WHERE block_id=2",
        "UPDATE marks SET data='unsupported' WHERE block_id=2",
        "UPDATE blocks SET kind=5,kind_param=2 WHERE id=2",
        "UPDATE blocks SET kind=1,kind_param=0 WHERE id=2",
        "UPDATE blocks SET kind=1,kind_param=7 WHERE id=2",
        "UPDATE blocks SET kind=0,kind_param=1 WHERE id=2",
        "UPDATE blocks SET indent=33 WHERE id=2",
        "UPDATE blocks SET indent=-1 WHERE id=2",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            install_v1(&conn);
            conn.execute_batch(
                "INSERT INTO documents(id) VALUES(1);
                 INSERT INTO blocks(id,document_id,ord,kind,text)
                     VALUES(1,1,0,0,'first'), (2,1,1,0,'héllo');
                 INSERT INTO marks(block_id,start,end,kind)
                     VALUES(1,0,5,0), (2,1,6,0);",
            )
            .unwrap();
            conn.execute_batch(change).unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        assert!(
            matches!(Store::open_existing(&path), Err(StoreError::Conflict(_))),
            "{change}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before, "{change}");
        let mut conn = Connection::open(&path).unwrap();
        assert!(
            matches!(migrate(&mut conn), Err(StoreError::Conflict(_))),
            "{change}"
        );
        assert_eq!(version_marker(&conn), "1");
        assert_eq!(
            conn.query_row("SELECT text FROM blocks WHERE id=1", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "first"
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM marks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
}

#[test]
fn supported_legacy_marks_and_parameters_preserve_unicode_and_payloads() {
    let mut conn = build_v1();
    conn.execute_batch(
        "INSERT INTO documents (id) VALUES(1);
         INSERT INTO blocks(id,document_id,ord,kind,kind_param,indent,text) VALUES
             (1,1,0,0,0,0,'héllo'),
             (2,1,1,5,0,1,'first'),
             (3,1,2,5,1,0,'second'),
             (4,1,3,1,6,0,'文档'),
             (5,1,4,7,0,0,'---');
         INSERT INTO marks(block_id,start,end,kind,data)
             VALUES(1,1,6,0,''), (4,0,6,4,'https://example.com/中文');",
    )
    .unwrap();
    migrate(&mut conn).unwrap();
    let mut rows = conn
        .prepare("SELECT text FROM blocks ORDER BY ord")
        .unwrap();
    let lines = rows
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        lines,
        [
            "h**éllo**",
            "  - [ ] first",
            "- [x] second",
            "###### [文档](https://example.com/中文)",
            "---"
        ]
    );
}

/// A database whose version marker is missing must be refused, not silently
/// re-baselined: the baseline's `IF NOT EXISTS` would leave the old columns in
/// place and stamp a version that lies.
#[test]
fn lost_version_marker_is_unrecognised_not_fresh() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(V1_BASELINE).unwrap();
    // No meta table at all — the v1 file with its marker stripped.
    let err = migrate(&mut conn).unwrap_err();
    assert!(
        matches!(err, terse_store::StoreError::SchemaUnrecognised),
        "expected SchemaUnrecognised, got {err}"
    );
    // Nothing was stamped, so the next attempt fails the same way instead of
    // "succeeding" into an inconsistent shape.
    assert!(migrate(&mut conn).is_err());
    assert!(!conn.table_exists(None, "meta").unwrap());
}

#[test]
fn intermediate_versions_are_accepted_only_with_their_own_layout() {
    for version in 2..=5 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("v{version}.sqlite"));
        let mut conn = Connection::open(&path).unwrap();
        // Reconstruct the intermediate layouts from the original v1 DDL,
        // independently from the production migration steps.
        let mut sql = V1_BASELINE
            .replace("id           INTEGER PRIMARY KEY,", "id           INTEGER NOT NULL,")
            .replace("UNIQUE (document_id, ord)", "PRIMARY KEY(document_id,id), UNIQUE (document_id, ord)")
            .replace("block_id INTEGER NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,",
                     "document_id INTEGER NOT NULL, block_id INTEGER NOT NULL,")
            .replace("data     TEXT NOT NULL DEFAULT ''",
                     "data TEXT NOT NULL DEFAULT '', FOREIGN KEY(document_id,block_id) REFERENCES blocks(document_id,id) ON DELETE CASCADE");
        if version >= 3 {
            sql.push_str("DROP TABLE marks;");
        }
        if version >= 4 {
            sql.push_str(
                "ALTER TABLE blocks DROP COLUMN kind;
                          ALTER TABLE blocks DROP COLUMN kind_param;
                          ALTER TABLE blocks DROP COLUMN indent;",
            );
        }
        if version >= 5 {
            sql = sql.replace(
                "DEFAULT 'active',",
                "DEFAULT 'active' CHECK(status IN ('active','trashed')),",
            );
        }
        conn.execute_batch(&sql).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                            INSERT INTO meta VALUES ('schema_version', '1');",
        )
        .unwrap();
        assert!(matches!(
            migrate(&mut conn),
            Err(StoreError::SchemaUnrecognised)
        ));
        conn.execute("UPDATE meta SET value=?1", [version.to_string()])
            .unwrap();
        conn.execute_batch("INSERT INTO documents(id,revision) VALUES(11,17)")
            .unwrap();
        let block = match version {
            2 => "INSERT INTO blocks(id,document_id,ord,kind,kind_param,text) VALUES(15,11,0,1,2,'正文');
                  INSERT INTO marks(document_id,block_id,start,end,kind) VALUES(11,15,0,6,0)",
            3 => "INSERT INTO blocks(id,document_id,ord,kind,kind_param,text) VALUES(15,11,0,1,2,'**正文**')",
            _ => "INSERT INTO blocks(id,document_id,ord,text) VALUES(15,11,0,'## **正文**')",
        };
        conn.execute_batch(block).unwrap();
        drop(conn);

        // Exercise the production opener and the first post-upgrade write.
        let store = Store::open_existing(&path).unwrap();
        assert_eq!(
            version_marker(store.conn()),
            terse_store::SCHEMA_VERSION.to_string()
        );
        let id = terse_editor::DocId(11);
        let mut doc = store.load_document(id).unwrap().unwrap();
        assert_eq!(doc.body_text(), "## **正文**");
        assert_eq!(doc.next_block_id().0, 16);
        assert_eq!(doc.base_version, 17);
        doc.blocks[0].text.push_str(" edited");
        assert_eq!(store.save_document(&doc).unwrap().version(), 18);
        drop(store);
        let reopened = Store::open_existing(&path).unwrap();
        assert_eq!(
            reopened.load_document(id).unwrap().unwrap().blocks,
            doc.blocks
        );
        assert_eq!(reopened.search("edited").unwrap().len(), 1);
        assert!(Store::verify_file(&path).unwrap().is_clean());
    }
}

fn version_marker(conn: &Connection) -> String {
    conn.query_row(
        "SELECT value FROM meta WHERE key='schema_version'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn malformed_version_or_identity_never_authorises_a_schema() {
    let mut conn = build_v1();
    for bad in ["", "-1", "0", "01", "1 ", "7", "unknown"] {
        conn.execute("UPDATE meta SET value=?1", [bad]).unwrap();
        assert!(matches!(
            migrate(&mut conn),
            Err(StoreError::SchemaUnrecognised)
        ));
        assert_eq!(version_marker(&conn), bad);
    }
    for sql in [
        "PRAGMA application_id=0",
        "UPDATE meta SET value='invalid' WHERE key='workspace_id'",
        "DROP TABLE blob_payloads",
        "DROP TABLE documents_fts;
         CREATE VIRTUAL TABLE documents_fts USING fts5(missing_body)",
        "ALTER TABLE documents RENAME COLUMN next_block_id TO bogus",
        "ALTER TABLE documents DROP COLUMN next_block_id;
         ALTER TABLE documents ADD COLUMN next_block_id INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE captures DROP COLUMN converted_document_id;
         ALTER TABLE captures ADD COLUMN converted_document_id INTEGER DEFAULT 1",
        "ALTER TABLE captures DROP COLUMN converted_document_id;
         ALTER TABLE captures ADD COLUMN converted_document_id INTEGER REFERENCES documents(id) ON DELETE CASCADE",
        "ALTER TABLE blocks DROP COLUMN revision",
        "ALTER TABLE blocks DROP COLUMN revision;
         ALTER TABLE blocks ADD COLUMN revision TEXT NOT NULL DEFAULT '0'",
        "DROP TABLE blob_payloads;
         CREATE TABLE blob_payloads(hash TEXT PRIMARY KEY, data BLOB NOT NULL)",
        "DROP TABLE blocks;
         CREATE TABLE blocks(id INTEGER NOT NULL,
            document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
            ord INTEGER NOT NULL, text TEXT NOT NULL DEFAULT '', revision INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(document_id,id))",
    ] {
        let mut conn = fresh_database();
        conn.execute_batch(sql).unwrap();
        assert!(
            matches!(migrate(&mut conn), Err(StoreError::SchemaUnrecognised)),
            "{sql}"
        );
    }
}

#[test]
fn legacy_block_batches_keep_the_first_and_last_row_of_each_document() {
    let mut conn = build_v1();
    conn.execute_batch(
        "INSERT INTO documents(id) VALUES(1),(2);
         WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<260)
         INSERT INTO blocks(id,document_id,ord,kind,kind_param,text)
         SELECT x, CASE WHEN x%2=0 THEN 1 ELSE 2 END, x, 1, 2, 'heading ' || x FROM n;",
    )
    .unwrap();
    migrate(&mut conn).unwrap();
    let count: usize = conn
        .query_row(
            "SELECT count(*) FROM blocks WHERE text = '## heading ' || id",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 260);
}

#[test]
fn foreign_key_failure_during_the_upgrade_rolls_back_the_stamp() {
    let mut conn = build_v1();
    conn.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TEMP TRIGGER create_orphan AFTER UPDATE ON meta
         BEGIN INSERT INTO prompt_targets(prompt_id, object_id) VALUES(1,1); END;",
    )
    .unwrap();
    assert!(matches!(migrate(&mut conn), Err(StoreError::ForeignKey)));
    assert_eq!(version_marker(&conn), "1");
    assert!(conn.table_exists(None, "marks").unwrap());
    assert!(
        !conn
            .prepare("SELECT 1 FROM prompt_targets")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn foreign_key_failure_cannot_be_bypassed_by_reopening() {
    let mut conn = build_v1();
    conn.execute_batch(
        "PRAGMA foreign_keys=OFF;
         INSERT INTO blocks(id,document_id,ord,kind,text) VALUES(1,1,0,0,'orphan');
         PRAGMA foreign_keys=ON;",
    )
    .unwrap();
    for _ in 0..3 {
        assert!(matches!(migrate(&mut conn), Err(StoreError::ForeignKey)));
        assert_eq!(version_marker(&conn), "1");
        assert!(
            conn.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
                .unwrap()
        );
    }
}

#[test]
fn failure_after_table_rebuilds_rolls_back_the_whole_upgrade() {
    let mut conn = build_v1();
    conn.execute_batch(
        "PRAGMA foreign_keys=ON;
         INSERT INTO documents(id) VALUES(1);
         INSERT INTO blocks(id,document_id,ord,kind,text) VALUES(1,1,0,0,'old');
         INSERT INTO marks(block_id,start,end,kind) VALUES(1,0,3,0);
         CREATE TEMP TRIGGER fail_stamp BEFORE UPDATE ON meta
         BEGIN SELECT RAISE(ABORT,'cannot set version'); END;",
    )
    .unwrap();
    let before = schema_objects(&conn);
    assert!(matches!(migrate(&mut conn), Err(StoreError::Sqlite(_))));
    assert_eq!(schema_objects(&conn), before);
    assert_eq!(version_marker(&conn), "1");
    assert_eq!(
        conn.query_row("SELECT text FROM blocks", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "old"
    );
    assert_eq!(
        conn.pragma_query_value(None, "application_id", |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(
        conn.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
            .unwrap()
    );
    conn.execute_batch("DROP TRIGGER fail_stamp").unwrap();
    migrate(&mut conn).unwrap();
    assert_eq!(
        conn.query_row("SELECT text FROM blocks", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "**old**"
    );
}

#[test]
fn nested_marks_use_the_original_offsets_and_unknown_data_is_never_dropped() {
    let mut conn = build_v1();
    conn.execute_batch(
        "INSERT INTO documents(id) VALUES(1);
         INSERT INTO blocks(id,document_id,ord,kind,text) VALUES(1,1,0,0,'abcdef');
         INSERT INTO marks(block_id,start,end,kind) VALUES(1,0,6,0),(1,1,4,1);",
    )
    .unwrap();
    for sql in [
        "UPDATE marks SET end=5 WHERE start=0; UPDATE marks SET end=6 WHERE start=1",
        "UPDATE marks SET end=6 WHERE start=0; UPDATE marks SET end=4,kind=99 WHERE start=1",
        "UPDATE marks SET kind=1 WHERE start=1; UPDATE blocks SET kind=99",
        "UPDATE blocks SET kind=7",
        "UPDATE blocks SET kind=0; UPDATE documents SET status='unknown'",
    ] {
        conn.execute_batch(sql).unwrap();
        assert!(
            matches!(migrate(&mut conn), Err(StoreError::Conflict(_))),
            "{sql}"
        );
        assert_eq!(version_marker(&conn), "1");
    }
    conn.execute_batch("UPDATE documents SET status='active'")
        .unwrap();
    migrate(&mut conn).unwrap();
    assert_eq!(
        conn.query_row("SELECT text FROM blocks", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "**a*bcd*ef**"
    );
}

/// Each released format needs an independent populated replay fixture.
/// A schema change must bump the version, migrate old rows, and keep every
/// previously released fixture readable and writable.
#[test]
fn every_released_format_upgrades_without_losing_data() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    const { assert!(terse_store::SCHEMA_VERSION >= 7) };
    for version in 7..=terse_store::SCHEMA_VERSION {
        let file = fixtures.join(format!("v{version}.sql"));
        let sql = std::fs::read_to_string(&file)
            .unwrap_or_else(|err| panic!("missing migration fixture {}: {err}", file.display()));
        replay_format(version, &sql);
    }
}

fn replay_format(version: i64, sql: &str) {
    use terse_editor::DocId;
    use terse_store::BlobHash;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("v{version}.sqlite"));
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(sql).unwrap();
        assert_eq!(
            version_marker(&conn),
            version.to_string(),
            "fixture v{version} has a mismatched version"
        );
    }
    let store = Store::open_existing(&path).unwrap();
    assert_eq!(
        version_marker(store.conn()),
        terse_store::SCHEMA_VERSION.to_string()
    );
    let schema = |conn| {
        schema_objects(conn)
            .into_iter()
            .map(|(kind, name, sql)| (kind, name, normalise(&sql)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        schema(store.conn()),
        schema(&fresh_database()),
        "a persisted schema change needs a version bump and migration"
    );
    assert_eq!(store.workspace_id(), "0123456789abcdef0123456789abcdef");
    let hash = BlobHash::of_bytes(b"attachment");
    assert_eq!(store.read_blob(&hash).unwrap(), b"attachment");
    let mut note = store.load_document(DocId(12)).unwrap().unwrap();
    assert_eq!(
        note.body_text(),
        format!("# Anchor\n![file]({})", hash.uri())
    );
    assert_eq!(note.base_version, 9);
    assert_eq!(note.next_block_id().0, 17);
    assert_eq!(store.search("Anchor").unwrap().len(), 1);
    assert!(Store::verify_file(&path).unwrap().is_clean());
    note.blocks[0].text = "# Updated".into();
    assert_eq!(store.save_document(&note).unwrap().version(), 10);
    drop(store);
    let reopened = Store::open_existing(&path).unwrap();
    assert_eq!(
        reopened.load_document(DocId(12)).unwrap().unwrap().blocks,
        note.blocks
    );
    assert_eq!(
        reopened.get_setting("settings.future").unwrap().as_deref(),
        Some("preserve")
    );
    assert!(Store::verify_file(&path).unwrap().is_clean());
}
