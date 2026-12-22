//! Schema and versioned migrations.
//!
//! Three rules hold this file together:
//!
//! 1. **A fresh database and a migrated one are the same database.** The
//!    baseline DDL is the current schema, and the migration chain must land on
//!    exactly that shape. `tests/schema_equivalence.rs` proves it structurally
//!    rather than by inspection.
//!
//! 2. **The version marker is part of the schema, not a hint.** A database with
//!    user tables but no `meta.schema_version` row is *unrecognised*, not fresh:
//!    running the baseline over it would leave the old columns in place and
//!    stamp a version that lies ([`StoreError::SchemaUnrecognised`]).
//!
//! 3. **A migration that changes searchable text must repair the index.** v3 and
//!    v4 fold stored structure into `blocks.text`, which changes what the FTS
//!    body should contain. Leaving the index stale means search and content
//!    disagree until the user happens to re-save every note — so the chain
//!    rebuilds the index at the end.
//!
//! Migrations are forward-only. A newer on-disk version is refused
//! ([`StoreError::SchemaTooNew`]) because downgrading would silently discard
//! data the older code cannot represent.

use rusqlite::{Connection, OptionalExtension};

use crate::StoreError;
use crate::error::Result;

/// Current schema version. Bump when adding a migration step.
pub const SCHEMA_VERSION: i64 = 5;

/// The `meta` row key holding the schema version.
const VERSION_KEY: &str = "schema_version";

/// Bring `conn` up to [`SCHEMA_VERSION`].
///
/// Every step runs in one transaction together with its version bump, so a
/// crash mid-migration rolls back cleanly and the step is retried on the next
/// open.
pub fn migrate(conn: &mut Connection) -> Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")?;
    let found = on_disk_version(conn)?;

    match found {
        // No marker. Either a brand-new file, or one whose marker was lost —
        // and the two must not be confused.
        None => {
            if has_user_tables(conn)? {
                return Err(StoreError::SchemaUnrecognised);
            }
            let tx = conn.transaction()?;
            tx.execute_batch(BASELINE)?;
            set_version(&tx, SCHEMA_VERSION)?;
            tx.commit()?;
            Ok(())
        }
        Some(v) if v > SCHEMA_VERSION => Err(StoreError::SchemaTooNew {
            found: v,
            supported: SCHEMA_VERSION,
        }),
        Some(v) if v == SCHEMA_VERSION => Ok(()),
        Some(v) => {
            let mut version = v;
            if version < 2 {
                step_v1_to_v2(conn)?;
                version = 2;
            }
            if version < 3 {
                step_v2_to_v3(conn)?;
                version = 3;
            }
            if version < 4 {
                step_v3_to_v4(conn)?;
                version = 4;
            }
            if version < 5 {
                step_v4_to_v5(conn)?;
                version = 5;
            }
            debug_assert_eq!(version, SCHEMA_VERSION);
            Ok(())
        }
    }
}

/// The stamped version, or `None` when the marker is absent or unparseable.
fn on_disk_version(conn: &Connection) -> Result<Option<i64>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [VERSION_KEY],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|s| s.trim().parse().ok()))
}

/// Does the file contain any table other than `meta` / SQLite's own?
fn has_user_tables(conn: &Connection) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master
         WHERE type = 'table'
           AND name NOT LIKE 'sqlite_%'
           AND name NOT IN ('meta')",
        [],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn set_version(conn: &Connection, version: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![VERSION_KEY, version.to_string()],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// v1 -> v2: per-document block ids (ADR-0008)
// ---------------------------------------------------------------------------

/// SQLite cannot alter a primary key, so `blocks` and `marks` are rebuilt:
/// copy, drop, rename. Foreign-key enforcement must stay off during the swap,
/// and the pragma is a no-op inside a transaction — so it is set before BEGIN
/// and restored after COMMIT.
fn step_v1_to_v2(conn: &mut Connection) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let result = (|| -> Result<()> {
        let tx = conn.transaction()?;
        tx.execute_batch(MIG_002)?;
        set_version(&tx, 2)?;
        tx.commit()?;
        Ok(())
    })();
    conn.pragma_update(None, "foreign_keys", "ON")?;
    result?;
    // The rebuild copied every row; prove no dangling reference survived.
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    if stmt.query([])?.next()?.is_some() {
        return Err(StoreError::ForeignKey);
    }
    Ok(())
}

const MIG_002: &str = r#"
CREATE TABLE blocks_new (
    id           INTEGER NOT NULL,
    document_id  INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    ord          INTEGER NOT NULL,
    kind         INTEGER NOT NULL,
    kind_param   INTEGER NOT NULL DEFAULT 0,
    indent       INTEGER NOT NULL DEFAULT 0,
    text         TEXT NOT NULL DEFAULT '',
    revision     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (document_id, id),
    UNIQUE (document_id, ord)
);

CREATE TABLE marks_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    document_id INTEGER NOT NULL,
    block_id    INTEGER NOT NULL,
    start       INTEGER NOT NULL,
    end         INTEGER NOT NULL,
    kind        INTEGER NOT NULL,
    data        TEXT NOT NULL DEFAULT '',
    FOREIGN KEY (document_id, block_id) REFERENCES blocks(document_id, id) ON DELETE CASCADE
);

INSERT INTO blocks_new SELECT * FROM blocks;

-- Derive each mark's document from its block. In v1 block ids were globally
-- unique, so the join is unambiguous.
INSERT INTO marks_new (id, document_id, block_id, start, end, kind, data)
SELECT m.id, b.document_id, m.block_id, m.start, m.end, m.kind, m.data
FROM marks m JOIN blocks b ON b.id = m.block_id;

DROP TABLE marks;
DROP TABLE blocks;

ALTER TABLE blocks_new RENAME TO blocks;
ALTER TABLE marks_new RENAME TO marks;

CREATE INDEX idx_blocks_doc ON blocks(document_id, ord);
CREATE INDEX idx_marks_block ON marks(document_id, block_id);
"#;

// ---------------------------------------------------------------------------
// v2 -> v3: inline formatting becomes source (ADR-0021)
// ---------------------------------------------------------------------------

fn step_v2_to_v3(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    // Fold marks into text, per (document, block), in reverse offset order so
    // earlier offsets stay valid while later delimiters are spliced in.
    {
        let mut q = tx.prepare(
            "SELECT document_id, block_id, start, end, kind, data FROM marks
             ORDER BY document_id, block_id, start DESC, end DESC",
        )?;
        let rows = q
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for (doc_id, block_id, start, end, kind, data) in rows {
            let Some((open, close)) = legacy_delimiters(kind, &data) else {
                continue;
            };
            let mut text: String = tx.query_row(
                "SELECT text FROM blocks WHERE document_id = ?1 AND id = ?2",
                rusqlite::params![doc_id, block_id],
                |r| r.get(0),
            )?;
            let start = clamp_boundary(&text, start.max(0) as usize);
            let end = clamp_boundary(&text, end.max(0) as usize).max(start);
            text.insert_str(end, &close);
            text.insert_str(start, &open);
            tx.execute(
                "UPDATE blocks SET text = ?1 WHERE document_id = ?2 AND id = ?3",
                rusqlite::params![text, doc_id, block_id],
            )?;
        }
    }
    tx.execute_batch("DROP INDEX IF EXISTS idx_marks_block; DROP TABLE IF EXISTS marks;")?;
    set_version(&tx, 3)?;
    tx.commit()?;
    Ok(())
}

/// Pre-v3 `marks.kind` codes → the delimiter pair they become.
fn legacy_delimiters(kind: i64, data: &str) -> Option<(String, String)> {
    Some(match kind {
        0 => ("**".into(), "**".into()),
        1 => ("*".into(), "*".into()),
        2 => ("~~".into(), "~~".into()),
        3 => ("`".into(), "`".into()),
        4 => ("[".into(), format!("]({data})")),
        5 => ("$".into(), "$".into()),
        _ => return None,
    })
}

fn clamp_boundary(s: &str, mut i: usize) -> usize {
    if i > s.len() {
        i = s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

// ---------------------------------------------------------------------------
// v3 -> v4: the block tier becomes source (ADR-0022)
// ---------------------------------------------------------------------------

fn step_v3_to_v4(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut q =
            tx.prepare("SELECT document_id, id, kind, kind_param, indent, text FROM blocks")?;
        let rows = q
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for (doc_id, block_id, kind, param, indent, text) in rows {
            let folded = fold_legacy_block(kind, param, indent, &text);
            tx.execute(
                "UPDATE blocks SET text = ?1 WHERE document_id = ?2 AND id = ?3",
                rusqlite::params![folded, doc_id, block_id],
            )?;
        }
    }
    tx.execute_batch(
        "ALTER TABLE blocks DROP COLUMN kind;
         ALTER TABLE blocks DROP COLUMN kind_param;
         ALTER TABLE blocks DROP COLUMN indent;",
    )?;
    set_version(&tx, 4)?;
    tx.commit()?;
    Ok(())
}

/// Express a legacy `(kind, param, indent, text)` row as the source it would
/// have been typed as. Codes mirror the pre-v4 `encode_block_kind`.
fn fold_legacy_block(kind: i64, param: i64, indent: i64, text: &str) -> String {
    let pad = " ".repeat((indent.clamp(0, 32) as usize) * 2);
    let body = match kind {
        1 => format!("{} {text}", "#".repeat(param.clamp(1, 6) as usize)),
        2 => format!("> {text}"),
        3 => format!("- {text}"),
        4 => format!("1. {text}"),
        5 => format!("- [{}] {text}", if param != 0 { "x" } else { " " }),
        // A code block's stored text is its body; re-fence it verbatim.
        6 => format!("```\n{text}\n```"),
        7 => "---".to_string(),
        8 => format!("$$\n{text}\n$$"),
        _ => text.to_string(),
    };
    format!("{pad}{body}")
}

// ---------------------------------------------------------------------------
// v4 -> v5: index integrity, state constraints, the new FTS generation
// ---------------------------------------------------------------------------

/// v5 is the "make the schema honest" step:
///
/// - **The FTS index is rebuilt from `blocks`.** v3 and v4 rewrote block text,
///   so any index built before them no longer describes the content. Rebuilding
///   here is the only place that can fix it for existing workspaces.
/// - **`documents.status` gains a `CHECK`.** An unrecognised status made a
///   document vanish from *both* the active and the trashed list, with no way to
///   find it again. A constraint turns that silent disappearance into a loud
///   error at the point of writing.
/// - **The search tables are recreated** with the segmentation-aware shape
///   (identical DDL, but recreated so the rebuild is unambiguous).
fn step_v4_to_v5(conn: &mut Connection) -> Result<()> {
    // The `documents` rebuild below drops the parent table, and `blocks` holds an
    // `ON DELETE CASCADE` reference to it: with foreign keys on, that drop would
    // delete every block in the workspace. This is the same constraint the v1→v2
    // rebuild faces, so it gets the same treatment — pragma off before BEGIN
    // (it is a no-op inside a transaction), restored after COMMIT, then verified.
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let result = (|| -> Result<()> {
        let tx = conn.transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS documents_fts;
             DROP TABLE IF EXISTS captures_fts;
             CREATE VIRTUAL TABLE documents_fts USING fts5(title, body, tokenize='unicode61');
             CREATE VIRTUAL TABLE captures_fts USING fts5(content, tokenize='unicode61');",
        )?;
        rebuild_search_index(&tx)?;
        tx.execute_batch(STATUS_CONSTRAINT)?;
        set_version(&tx, 5)?;
        tx.commit()?;
        Ok(())
    })();
    conn.pragma_update(None, "foreign_keys", "ON")?;
    result?;
    // The rebuild copied every row; prove no dangling reference survived.
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    if stmt.query([])?.next()?.is_some() {
        return Err(StoreError::ForeignKey);
    }
    Ok(())
}

/// The status constraint, expressed as a table rebuild because SQLite cannot
/// add a `CHECK` to an existing table.
///
/// `documents.status` is the only column whose illegal value silently hides
/// user data, so it is the only one that earns a constraint. The other enum-ish
/// columns (`knowledge_objects.status`, `importance`) are unused by the app and
/// are validated by their Rust types on the way in.
const STATUS_CONSTRAINT: &str = r#"
CREATE TABLE documents_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'trashed')),
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
    revision    INTEGER NOT NULL DEFAULT 0
);
INSERT INTO documents_new (id, title, status, created_at, updated_at, revision)
SELECT id, title,
       CASE WHEN status IN ('active', 'trashed') THEN status ELSE 'active' END,
       created_at, updated_at, revision
FROM documents;
DROP TABLE documents;
ALTER TABLE documents_new RENAME TO documents;
"#;

/// Rebuild both FTS tables from the authoritative rows.
///
/// Runs inside whatever transaction the caller opened. This is the single
/// definition of "what the index should contain"; `Store::reindex` exposes it
/// for repair, and the v5 migration calls it so an upgraded workspace stops
/// disagreeing with itself.
pub(crate) fn rebuild_search_index(conn: &Connection) -> Result<()> {
    use crate::search::IndexText;

    conn.execute_batch(
        "DELETE FROM documents_fts;
         DELETE FROM captures_fts;",
    )?;
    {
        let mut stmt = conn.prepare(
            "SELECT id, title FROM documents WHERE status = 'active' ORDER BY id",
        )?;
        let docs: Vec<(i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut body_stmt =
            conn.prepare("SELECT text FROM blocks WHERE document_id = ?1 ORDER BY ord")?;
        let mut insert = conn.prepare(
            "INSERT INTO documents_fts (rowid, title, body) VALUES (?1, ?2, ?3)",
        )?;
        for (id, title) in docs {
            let body = body_stmt
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .join("\n");
            let title = IndexText::new(&title);
            insert.execute(rusqlite::params![id, title.as_str(), IndexText::new(&body).as_str()])?;
        }
    }
    {
        let mut stmt = conn.prepare("SELECT id, content FROM captures ORDER BY id")?;
        let rows: Vec<(i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut insert =
            conn.prepare("INSERT INTO captures_fts (rowid, content) VALUES (?1, ?2)")?;
        for (id, content) in rows {
            insert.execute(rusqlite::params![id, IndexText::new(&content).as_str()])?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Baseline: the current schema, in full
// ---------------------------------------------------------------------------

/// The complete current schema. A fresh database is created from this and
/// stamped at [`SCHEMA_VERSION`] in one transaction, which is why it must stay
/// byte-for-byte equivalent to the shape the migration chain produces
/// (`tests/schema_equivalence.rs`).
const BASELINE: &str = r#"
-- Documents: the note authority. `status` is 'active' / 'trashed'; the CHECK
-- exists because an unrecognised value would hide the note from every list.
CREATE TABLE documents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'trashed')),
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
    revision    INTEGER NOT NULL DEFAULT 0
);

-- Blocks: one row per block. A block's *complete* Markdown source lives in
-- `text` (ADR-0022): marker, indentation and any fence included. Ids are
-- per-document anchors, so the primary key is the (document_id, id) pair.
CREATE TABLE blocks (
    id           INTEGER NOT NULL,
    document_id  INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    ord          INTEGER NOT NULL,
    text         TEXT NOT NULL DEFAULT '',
    revision     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (document_id, id),
    UNIQUE (document_id, ord)
);
CREATE INDEX idx_blocks_doc ON blocks(document_id, ord);

-- Sources: web pages, PDFs, files, raw excerpts (plan §9.1 source layer).
CREATE TABLE sources (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    type          TEXT NOT NULL DEFAULT 'web',
    uri           TEXT NOT NULL DEFAULT '',
    local_path    TEXT NOT NULL DEFAULT '',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    content_hash  TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Knowledge objects (plan §9.3).
CREATE TABLE knowledge_objects (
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
CREATE INDEX idx_objects_status ON knowledge_objects(status);

-- Typed relations between objects (plan §9.4).
CREATE TABLE relations (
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
CREATE INDEX idx_relations_source ON relations(source_id);
CREATE INDEX idx_relations_target ON relations(target_id);

-- Prompts: task instances targeting objects/relations (plan §9.5).
CREATE TABLE prompts (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    type            INTEGER NOT NULL,
    content_json    TEXT NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL DEFAULT 'draft',
    origin          INTEGER NOT NULL DEFAULT 0,
    confirmed       INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE prompt_targets (
    prompt_id  INTEGER NOT NULL REFERENCES prompts(id) ON DELETE CASCADE,
    object_id  INTEGER NOT NULL REFERENCES knowledge_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (prompt_id, object_id)
);

-- Spaced-repetition state + logs (plan §9.5, §13).
CREATE TABLE review_states (
    prompt_id      INTEGER PRIMARY KEY REFERENCES prompts(id) ON DELETE CASCADE,
    difficulty     REAL NOT NULL DEFAULT 0.0,
    stability      REAL NOT NULL DEFAULT 0.0,
    due_at         TEXT NOT NULL DEFAULT (datetime('now')),
    last_review_at TEXT
);
CREATE TABLE review_logs (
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

-- Quick captures (plan §8.1, §8.2).
CREATE TABLE captures (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    content    TEXT NOT NULL DEFAULT '',
    kind       TEXT NOT NULL DEFAULT 'text',
    intent     INTEGER NOT NULL DEFAULT 0,
    status     TEXT NOT NULL DEFAULT 'inbox',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_captures_status ON captures(status);

-- Projects (plan §7.1, deferred-but-table-ready).
CREATE TABLE projects (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL DEFAULT '',
    status     TEXT NOT NULL DEFAULT 'active',
    attrs_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE project_links (
    project_id  INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    entity_type TEXT NOT NULL,
    entity_id   INTEGER NOT NULL,
    PRIMARY KEY (project_id, entity_type, entity_id)
);

-- Append-only event log (plan §9.6).
CREATE TABLE events (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_type  TEXT NOT NULL,
    entity_id    INTEGER NOT NULL,
    event_type   TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_events_entity ON events(entity_type, entity_id);

-- Full-text search tables (FTS5, ADR-0005). Regular (not contentless) tables so
-- an entry is refreshed with DELETE + INSERT by rowid, and the rowid mirrors the
-- source table's id so a hit maps straight back to the entity.
--
-- The indexed text is *segmented* (`search::IndexText`): CJK characters are
-- separated so each one is a token. `unicode61` then tokenises what it is given
-- and the query side re-segments its input identically.
CREATE VIRTUAL TABLE documents_fts USING fts5(title, body, tokenize='unicode61');
CREATE VIRTUAL TABLE captures_fts USING fts5(content, tokenize='unicode61');
"#;
