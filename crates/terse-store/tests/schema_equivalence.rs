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

use std::path::PathBuf;

use rusqlite::Connection;
use terse_store::Store;

/// Every named object in the database, excluding SQLite's internals and FTS5's
/// shadow tables (their names are an implementation detail; their *existence* is
/// implied by the virtual table itself).
fn schema_objects(conn: &Connection) -> Vec<(String, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT type, name, COALESCE(sql, '')
               FROM sqlite_master
              WHERE name NOT LIKE 'sqlite_%'
                AND name NOT LIKE '%_data'
                AND name NOT LIKE '%_idx'
                AND name NOT LIKE '%_content'
                AND name NOT LIKE '%_docsize'
                AND name NOT LIKE '%_config'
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
        .prepare(
            "SELECT name, type, \"notnull\" FROM pragma_table_info(?1) ORDER BY cid",
        )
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
/// `ALTER TABLE ... RENAME` quotes the name it rewrites.
fn normalise(sql: &str) -> String {
    sql.replace("\"", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_v1() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(V1_BASELINE).unwrap();
    conn.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta(key, value) VALUES ('schema_version', '1');",
    )
    .unwrap();
    conn
}

#[test]
fn fresh_database_matches_a_fully_migrated_one() {
    let fresh = Store::open_memory().unwrap();
    let mut migrated = build_v1();
    terse_store::schema::migrate(&mut migrated).unwrap();

    let fresh_objects = schema_objects(fresh.conn());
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
    let fresh = Store::open_memory().unwrap();
    let mut migrated = build_v1();
    terse_store::schema::migrate(&mut migrated).unwrap();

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
    ] {
        assert_eq!(
            columns(fresh.conn(), table),
            columns(&migrated, table),
            "columns of {table} differ"
        );
        assert_eq!(
            indexes(fresh.conn(), table),
            indexes(&migrated, table),
            "indexes of {table} differ"
        );
    }
}

#[test]
fn the_search_tables_are_present_in_both() {
    let fresh = Store::open_memory().unwrap();
    let mut migrated_conn = build_v1();
    terse_store::schema::migrate(&mut migrated_conn).unwrap();

    for conn in [fresh.conn(), &migrated_conn] {
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master
                  WHERE type = 'table' AND name IN ('documents_fts', 'captures_fts')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2);
        assert!(conn
            .query_row("SELECT count(*) FROM documents_fts", [], |r| r.get::<_, i64>(0))
            .is_ok());
    }
    // And the typed search entry point works on a migrated database file.
    let migrated = Store::open(&write_migrated_file()).unwrap();
    assert!(migrated.search("anything").is_ok());
}

/// Materialise a migrated v1 database on disk so it can be opened through the
/// public API.
fn write_migrated_file() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "terse-migrated-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("workspace.sqlite");
    let mut conn = Connection::open(&path).unwrap();
    conn.execute_batch(V1_BASELINE).unwrap();
    conn.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta(key, value) VALUES ('schema_version', '1');",
    )
    .unwrap();
    terse_store::schema::migrate(&mut conn).unwrap();
    path
}

#[test]
fn migrated_version_is_current_and_downgrades_are_refused() {
    let mut conn = build_v1();
    terse_store::schema::migrate(&mut conn).unwrap();
    let v: String = conn
        .query_row("SELECT value FROM meta WHERE key = 'schema_version'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(v, terse_store::SCHEMA_VERSION.to_string());

    conn.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [(terse_store::SCHEMA_VERSION + 1).to_string()],
    )
    .unwrap();
    assert!(matches!(
        terse_store::schema::migrate(&mut conn),
        Err(terse_store::StoreError::SchemaTooNew { .. })
    ));
}

/// The historical v1 schema, exactly as shipped. Never edit.
const V1_BASELINE: &str = r#"
CREATE TABLE IF NOT EXISTS documents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'active',
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
    revision    INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS blocks (
    id           INTEGER PRIMARY KEY,
    document_id  INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    ord          INTEGER NOT NULL,
    kind         INTEGER NOT NULL,
    kind_param   INTEGER NOT NULL DEFAULT 0,
    indent       INTEGER NOT NULL DEFAULT 0,
    text         TEXT NOT NULL DEFAULT '',
    revision     INTEGER NOT NULL DEFAULT 0,
    UNIQUE (document_id, ord)
);
CREATE INDEX IF NOT EXISTS idx_blocks_doc ON blocks(document_id, ord);

CREATE TABLE IF NOT EXISTS marks (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    block_id INTEGER NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    start    INTEGER NOT NULL,
    end      INTEGER NOT NULL,
    kind     INTEGER NOT NULL,
    data     TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_marks_block ON marks(block_id);

CREATE TABLE IF NOT EXISTS sources (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    type          TEXT NOT NULL DEFAULT 'web',
    uri           TEXT NOT NULL DEFAULT '',
    local_path    TEXT NOT NULL DEFAULT '',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    content_hash  TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS knowledge_objects (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    type            INTEGER NOT NULL,
    canonical_text  TEXT NOT NULL,
    attrs_json      TEXT NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL DEFAULT 'draft',
    importance      TEXT NOT NULL DEFAULT 'normal',
    origin          INTEGER NOT NULL DEFAULT 0,
    confirmed       INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_objects_status ON knowledge_objects(status);

CREATE TABLE IF NOT EXISTS relations (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id   INTEGER NOT NULL REFERENCES knowledge_objects(id) ON DELETE CASCADE,
    type        INTEGER NOT NULL,
    target_id   INTEGER NOT NULL REFERENCES knowledge_objects(id) ON DELETE CASCADE,
    attrs_json  TEXT NOT NULL DEFAULT '{}',
    origin      INTEGER NOT NULL DEFAULT 0,
    confirmed   INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_relations_source ON relations(source_id);
CREATE INDEX IF NOT EXISTS idx_relations_target ON relations(target_id);

CREATE TABLE IF NOT EXISTS prompts (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    type            INTEGER NOT NULL,
    content_json    TEXT NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL DEFAULT 'draft',
    origin          INTEGER NOT NULL DEFAULT 0,
    confirmed       INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS prompt_targets (
    prompt_id  INTEGER NOT NULL REFERENCES prompts(id) ON DELETE CASCADE,
    object_id  INTEGER NOT NULL REFERENCES knowledge_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (prompt_id, object_id)
);

CREATE TABLE IF NOT EXISTS review_states (
    prompt_id      INTEGER PRIMARY KEY REFERENCES prompts(id) ON DELETE CASCADE,
    difficulty     REAL NOT NULL DEFAULT 0.0,
    stability      REAL NOT NULL DEFAULT 0.0,
    due_at         TEXT NOT NULL DEFAULT (datetime('now')),
    last_review_at TEXT
);
CREATE TABLE IF NOT EXISTS review_logs (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    prompt_id     INTEGER NOT NULL REFERENCES prompts(id) ON DELETE CASCADE,
    answer        TEXT NOT NULL DEFAULT '',
    correctness   INTEGER NOT NULL DEFAULT 0,
    effort        INTEGER NOT NULL DEFAULT 0,
    confidence    INTEGER NOT NULL DEFAULT 0,
    hints_used    INTEGER NOT NULL DEFAULT 0,
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    reviewed_at   TEXT NOT NULL DEFAULT (datetime('now')),
    metadata_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS captures (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    content    TEXT NOT NULL DEFAULT '',
    kind       TEXT NOT NULL DEFAULT 'text',
    intent     INTEGER NOT NULL DEFAULT 0,
    status     TEXT NOT NULL DEFAULT 'inbox',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_captures_status ON captures(status);

CREATE TABLE IF NOT EXISTS projects (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL DEFAULT '',
    status     TEXT NOT NULL DEFAULT 'active',
    attrs_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS project_links (
    project_id  INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    entity_type TEXT NOT NULL,
    entity_id   INTEGER NOT NULL,
    PRIMARY KEY (project_id, entity_type, entity_id)
);

CREATE TABLE IF NOT EXISTS events (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_type  TEXT NOT NULL,
    entity_id    INTEGER NOT NULL,
    event_type   TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_events_entity ON events(entity_type, entity_id);

CREATE VIRTUAL TABLE IF NOT EXISTS documents_fts USING fts5(title, body, tokenize='unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS captures_fts USING fts5(content, tokenize='unicode61');
"#;

/// Real content must survive the whole chain, and the migrated database must be
/// usable through the normal API afterwards.
#[test]
fn legacy_content_survives_and_is_writable_after_migration() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "terse-migrate-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("workspace.sqlite");

    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(V1_BASELINE).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta(key, value) VALUES ('schema_version', '1');
             INSERT INTO documents (id, title, status, revision)
                 VALUES (1, 'legacy', 'active', 3);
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

    // Marks folded into source, block tier folded into source (ADR-0021/0022).
    let doc = store.load_document(terse_editor::DocId(1)).unwrap().unwrap();
    assert_eq!(
        doc.blocks[0].text,
        "**legacy** [body](https://example.com)"
    );
    assert_eq!(doc.blocks[1].text, "## legacy head");
    assert_eq!(doc.title(), "legacy head");

    // The index was rebuilt as part of v5, so migrated content is searchable.
    assert_eq!(store.search("legacy").unwrap().len(), 1);

    // And the migrated database is fully writable: a second note saves fine.
    let id = store.create_document("second").unwrap();
    let mut doc = store.load_document(id).unwrap().unwrap();
    doc.blocks[0].text = "second body".into();
    doc.revision += 1;
    store.save_document(&doc).unwrap();
    assert_eq!(store.search("second").unwrap().len(), 1);

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A corrupt legacy mark range must not abort the fold: offsets are clamped to
/// char boundaries before delimiters are spliced in.
#[test]
fn corrupt_legacy_mark_offsets_are_clamped() {
    let mut conn = build_v1();
    conn.execute_batch(
        "INSERT INTO documents (id, title, status, revision) VALUES (1, 'x', 'active', 1);
         INSERT INTO blocks (id, document_id, ord, kind, kind_param, indent, text, revision)
             VALUES (1, 1, 0, 0, 0, 0, 'héllo', 1);
         INSERT INTO marks (block_id, start, end, kind, data) VALUES (1, 2, 99, 0, '');",
    )
    .unwrap();
    terse_store::schema::migrate(&mut conn).unwrap();

    let text: String = conn
        .query_row("SELECT text FROM blocks WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(text, "h**éllo**");
    assert!(text.is_char_boundary(1) && text.is_char_boundary(text.len() - 2));
}

/// A database whose version marker is missing must be refused, not silently
/// re-baselined: the baseline's `IF NOT EXISTS` would leave the old columns in
/// place and stamp a version that lies.
#[test]
fn lost_version_marker_is_unrecognised_not_fresh() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(V1_BASELINE).unwrap();
    // No meta table at all — the v1 file with its marker stripped.
    let err = terse_store::schema::migrate(&mut conn).unwrap_err();
    assert!(
        matches!(err, terse_store::StoreError::SchemaUnrecognised),
        "expected SchemaUnrecognised, got {err}"
    );
    // Nothing was stamped, so the next attempt fails the same way instead of
    // "succeeding" into an inconsistent shape.
    assert!(terse_store::schema::migrate(&mut conn).is_err());
}
