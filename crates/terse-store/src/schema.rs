//! Only an empty database is eligible for the baseline. A legacy database
//! must pass a read-only identity and schema check before any write. The
//! complete upgrade, including the final foreign key check, is one transaction.
//! Version 6 stores media outside SQLite, so the workspace opener migrates
//! an isolated copy and imports the payloads before publishing the result.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::StoreError;
use crate::error::Result;

/// Current schema version. Bump when adding a migration step.
pub const SCHEMA_VERSION: i64 = 7;

/// SQLite application ID "TRSE", required from v7 onwards.
const APPLICATION_ID: i64 = 0x54525345;

/// Inspect the existing schema without creating tables or changing journal mode.
/// This is also called inside the migration's write transaction, after acquiring
/// the writer lock, to catch changes between preflight and upgrade.
pub(crate) fn probe(conn: &Connection) -> Result<Option<i64>> {
    let app_id: i64 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if app_id != 0 && app_id != APPLICATION_ID {
        return Err(StoreError::SchemaUnrecognised);
    }
    let empty: bool = conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM main.sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
        [],
        |row| row.get(0),
    )?;
    if empty && app_id == 0 {
        return Ok(None);
    }

    check_table(conn, "meta", "key TEXT,value TEXT", "key")?;
    let raw: String = conn
        .query_row(
            "SELECT value FROM main.meta WHERE key = 'schema_version' AND typeof(value) = 'text'",
            [],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::SchemaUnrecognised)?;
    let version = raw
        .parse::<i64>()
        .map_err(|_| StoreError::SchemaUnrecognised)?;
    if version < 1 || raw != version.to_string() {
        return Err(StoreError::SchemaUnrecognised);
    }
    if version > SCHEMA_VERSION {
        return Err(StoreError::SchemaTooNew {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version >= 7 {
        let valid_id: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM main.meta
             WHERE key = 'workspace_id' AND typeof(value) = 'text'
             AND length(value) = 32 AND instr(value, char(0)) = 0
             AND value NOT GLOB '*[^0-9a-f]*')",
            [],
            |row| row.get(0),
        )?;
        if app_id != APPLICATION_ID || !valid_id {
            return Err(StoreError::SchemaUnrecognised);
        }
    }
    check_shape(conn, version)?;
    Ok(Some(version))
}

/// Match names, declared types, and primary key order. In particular, the
/// v1 and v2 block columns are identical but their keys have different meanings.
fn check_table(conn: &Connection, table: &str, columns: &str, primary_key: &str) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT group_concat(name || ' ' || upper(type) ORDER BY cid),
                group_concat(name ORDER BY pk) FILTER (WHERE pk > 0),
                count(*) FILTER (WHERE hidden <> 0 OR
                    (name <> ?2 AND [notnull] <> CASE
                        WHEN ?1='blobs' AND name IN ('width','height','unreferenced_at') THEN 0
                        WHEN ?1='captures' AND name='converted_document_id' THEN 0
                        WHEN ?1='review_states' AND name='last_review_at' THEN 0
                        ELSE 1 END))
           FROM pragma_table_xinfo(?1, 'main')
          WHERE EXISTS (SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name=?1)",
    )?;
    let (actual, key, invalid): (Option<String>, Option<String>, i64) = stmt
        .query_row([table, primary_key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if invalid != 0 || actual.as_deref() != Some(columns) || key.as_deref() != Some(primary_key) {
        return Err(StoreError::SchemaUnrecognised);
    }
    Ok(())
}

/// A foreign_key_check cannot see a missing or extra constraint. Check
/// ownership even in a clean database with no children yet.
fn check_cascade(conn: &Connection, table: &str, expected: &str) -> Result<()> {
    let actual: Option<String> = conn
        .prepare_cached(
            r#"SELECT group_concat(CASE WHEN on_delete='CASCADE' AND on_update='NO ACTION' AND "to" IS NOT NULL
                                         THEN "from" || '=' || "table" || '.' || "to" ELSE '?' END
                                      ORDER BY seq, "from")
             FROM pragma_foreign_key_list(?1, 'main')"#,
        )?
        .query_row([table], |r| r.get(0))?;
    if actual.as_deref().unwrap_or_default() != expected {
        return Err(StoreError::SchemaUnrecognised);
    }
    Ok(())
}

/// SQLite's table_xinfo reports the same primary key for a recycling rowid.
/// All supported releases declare the permanent ID first. Check that exact
/// declaration, since a newly created table may have no sqlite_sequence row.
fn check_allocator(conn: &Connection, table: &str) -> Result<String> {
    let ddl: String = conn.query_row(
        "SELECT sql FROM main.sqlite_schema WHERE type='table' AND name=?1",
        [table],
        |row| row.get(0),
    )?;
    let compact = ddl
        .split_whitespace()
        .collect::<String>()
        .to_ascii_lowercase();
    if !compact
        .split_once('(')
        .is_some_and(|(_, fields)| fields.starts_with("idintegerprimarykeyautoincrement,"))
    {
        return Err(StoreError::SchemaUnrecognised);
    }
    Ok(compact)
}

fn check_shape(conn: &Connection, version: i64) -> Result<()> {
    let documents = if version >= 7 {
        "id INTEGER,title TEXT,status TEXT,created_at TEXT,updated_at TEXT,revision INTEGER,next_block_id INTEGER"
    } else {
        "id INTEGER,title TEXT,status TEXT,created_at TEXT,updated_at TEXT,revision INTEGER"
    };
    let captures = if version >= 7 {
        "id INTEGER,content TEXT,kind TEXT,intent INTEGER,status TEXT,created_at TEXT,converted_document_id INTEGER"
    } else {
        "id INTEGER,content TEXT,kind TEXT,intent INTEGER,status TEXT,created_at TEXT"
    };
    let blocks = if version < 4 {
        "id INTEGER,document_id INTEGER,ord INTEGER,kind INTEGER,kind_param INTEGER,indent INTEGER,text TEXT,revision INTEGER"
    } else {
        "id INTEGER,document_id INTEGER,ord INTEGER,text TEXT,revision INTEGER"
    };
    check_table(conn, "documents", documents, "id")?;
    check_table(conn, "captures", captures, "id")?;
    check_table(
        conn,
        "blocks",
        blocks,
        if version == 1 { "id" } else { "document_id,id" },
    )?;
    for table in ["meta", "documents", "captures"] {
        check_cascade(conn, table, "")?;
    }
    check_cascade(conn, "blocks", "document_id=documents.id")?;
    if version <= 2 {
        let (marks, cascade) = if version == 1 {
            (
                "id INTEGER,block_id INTEGER,start INTEGER,end INTEGER,kind INTEGER,data TEXT",
                "block_id=blocks.id",
            )
        } else {
            (
                "id INTEGER,document_id INTEGER,block_id INTEGER,start INTEGER,end INTEGER,kind INTEGER,data TEXT",
                "document_id=blocks.document_id,block_id=blocks.id",
            )
        };
        check_table(conn, "marks", marks, "id")?;
        check_cascade(conn, "marks", cascade)?;
    }
    if version >= 6 {
        check_table(
            conn,
            "blobs",
            "hash TEXT,mime TEXT,byte_len INTEGER,width INTEGER,height INTEGER,created_at TEXT,unreferenced_at TEXT",
            "hash",
        )?;
        check_table(
            conn,
            "document_blobs",
            "document_id INTEGER,blob_hash TEXT",
            "document_id,blob_hash",
        )?;
        check_cascade(conn, "blobs", "")?;
        check_cascade(conn, "document_blobs", "document_id=documents.id")?;
    }
    if version >= 7 {
        check_table(conn, "settings", "key TEXT,value TEXT", "key")?;
        check_table(conn, "blob_payloads", "hash TEXT,data BLOB", "hash")?;
        check_cascade(conn, "settings", "")?;
        check_cascade(conn, "blob_payloads", "hash=blobs.hash")?;
    }

    // These tables have been part of every supported release. A table name
    // alone does not establish that its data will remain readable.
    for (table, columns, key, cascade) in [
        (
            "sources",
            "id INTEGER,type TEXT,uri TEXT,local_path TEXT,metadata_json TEXT,content_hash TEXT,created_at TEXT",
            "id",
            "",
        ),
        (
            "knowledge_objects",
            "id INTEGER,type INTEGER,canonical_text TEXT,attrs_json TEXT,status TEXT,importance TEXT,origin INTEGER,confirmed INTEGER,created_at TEXT,updated_at TEXT",
            "id",
            "",
        ),
        (
            "relations",
            "id INTEGER,source_id INTEGER,type INTEGER,target_id INTEGER,attrs_json TEXT,origin INTEGER,confirmed INTEGER,created_at TEXT,updated_at TEXT",
            "id",
            "source_id=knowledge_objects.id,target_id=knowledge_objects.id",
        ),
        (
            "prompts",
            "id INTEGER,type INTEGER,content_json TEXT,status TEXT,origin INTEGER,confirmed INTEGER,created_at TEXT,updated_at TEXT",
            "id",
            "",
        ),
        (
            "prompt_targets",
            "prompt_id INTEGER,object_id INTEGER",
            "prompt_id,object_id",
            "object_id=knowledge_objects.id,prompt_id=prompts.id",
        ),
        (
            "review_states",
            "prompt_id INTEGER,difficulty REAL,stability REAL,due_at TEXT,last_review_at TEXT",
            "prompt_id",
            "prompt_id=prompts.id",
        ),
        (
            "review_logs",
            "id INTEGER,prompt_id INTEGER,answer TEXT,correctness INTEGER,effort INTEGER,confidence INTEGER,hints_used INTEGER,duration_ms INTEGER,reviewed_at TEXT,metadata_json TEXT",
            "id",
            "prompt_id=prompts.id",
        ),
        (
            "projects",
            "id INTEGER,title TEXT,status TEXT,attrs_json TEXT,created_at TEXT",
            "id",
            "",
        ),
        (
            "project_links",
            "project_id INTEGER,entity_type TEXT,entity_id INTEGER",
            "project_id,entity_type,entity_id",
            "project_id=projects.id",
        ),
        (
            "events",
            "id INTEGER,entity_type TEXT,entity_id INTEGER,event_type TEXT,payload_json TEXT,created_at TEXT",
            "id",
            "",
        ),
    ] {
        check_table(conn, table, columns, key)?;
        check_cascade(conn, table, cascade)?;
    }

    // The insert paths rely on these defaults. An unexpected default can
    // create an invisible note or link a capture to an unrelated document.
    let bad_defaults = conn
        .prepare(
            "SELECT 1 FROM pragma_table_xinfo('documents', 'main')
          WHERE (name='status' AND dflt_value IS NOT quote('active'))
             OR (name='title' AND dflt_value IS NOT quote(''))
             OR (name='revision' AND dflt_value IS NOT '0')
             OR (name='next_block_id' AND dflt_value IS NOT '2')
         UNION ALL
         SELECT 1 FROM pragma_table_xinfo('captures', 'main')
          WHERE name='converted_document_id' AND dflt_value IS NOT NULL LIMIT 1",
        )?
        .exists([])?;
    if bad_defaults {
        return Err(StoreError::SchemaUnrecognised);
    }
    // A previously converted capture must never point to a recycled ID.
    check_allocator(conn, "captures")?;
    let ddl = check_allocator(conn, "documents")?;
    // The CHECK is what distinguishes an otherwise identical v4 and v5.
    let status_check = ddl.contains("check(statusin('active','trashed'))");
    let shape_ok: bool = conn.query_row(
        "SELECT
            NOT EXISTS (SELECT 1 FROM main.sqlite_schema WHERE type='trigger')
            AND NOT EXISTS (
                SELECT 1 FROM pragma_table_list WHERE schema='main'
                  AND type <> 'shadow' AND name NOT GLOB 'sqlite_*'
                  AND name NOT IN ('meta','documents','blocks','marks','captures','documents_fts',
                      'captures_fts','sources','knowledge_objects','relations','prompts',
                      'prompt_targets','review_states','review_logs','projects','project_links',
                      'events','blobs','document_blobs','settings','blob_payloads'))
            AND (SELECT count(*) FROM main.sqlite_schema
                 WHERE name IN ('documents_fts','captures_fts') AND sql LIKE '%USING fts5(%') = 2
            AND (SELECT group_concat(name ORDER BY cid)
                   FROM pragma_table_info('documents_fts', 'main')) = 'title,body'
            AND (SELECT group_concat(name ORDER BY cid)
                   FROM pragma_table_info('captures_fts', 'main')) = 'content'
            AND EXISTS (SELECT 1 FROM pragma_index_list('blocks', 'main') AS idx
                         WHERE idx.[unique]=1 AND idx.partial=0
                           AND (SELECT group_concat(name ORDER BY seqno)
                                  FROM pragma_index_info(idx.name, 'main')) = 'document_id,ord')
            AND EXISTS (SELECT 1 FROM main.sqlite_schema WHERE name='marks') = (?1 <= 2)
            AND EXISTS (SELECT 1 FROM main.sqlite_schema WHERE name='blobs') = (?1 >= 6)
            AND EXISTS (SELECT 1 FROM main.sqlite_schema WHERE name='document_blobs') = (?1 >= 6)
            AND EXISTS (SELECT 1 FROM main.sqlite_schema WHERE name='settings') = (?1 >= 7)
            AND EXISTS (SELECT 1 FROM main.sqlite_schema WHERE name='blob_payloads') = (?1 >= 7)",
        [version],
        |row| row.get(0),
    )?;
    if !shape_ok || status_check != (version >= 5) {
        return Err(StoreError::SchemaUnrecognised);
    }
    Ok(())
}

/// Create a workspace or migrate a database that needs no external payloads.
/// Use Store::open to migrate workspaces containing external media.
pub fn migrate(conn: &mut Connection) -> Result<()> {
    migrate_inner(conn, false)
}

/// The caller must import and verify all v6 media on this private copy
/// before replacing the original workspace.
pub(crate) fn migrate_copy(conn: &mut Connection) -> Result<()> {
    migrate_inner(conn, true)
}

fn migrate_inner(conn: &mut Connection, isolated_copy: bool) -> Result<()> {
    let found = probe(conn)?;
    if found == Some(SCHEMA_VERSION) {
        return Ok(());
    }
    // Dropping the old parent table during a rebuild would delete the rows
    // we just copied via ON DELETE CASCADE. SQLite only accepts this change
    // outside a transaction. Restore the caller's setting on every exit.
    let disable_fk = matches!(found, Some(1..=4))
        && conn.pragma_query_value(None, "foreign_keys", |row| row.get::<_, bool>(0))?;
    if disable_fk {
        conn.pragma_update(None, "foreign_keys", "OFF")?;
    }
    let result = (|| -> Result<()> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if probe(&tx)? != found {
            return Err(StoreError::Conflict("workspace changed during migration"));
        }
        if found.is_some() {
            // Check before the v1 join and before dropping any legacy data.
            // A rebuild can otherwise hide damage in the source tables or indexes.
            let integrity: String = tx.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
            if integrity != "ok" {
                return Err(StoreError::Corrupt(integrity));
            }
            check_foreign_keys(&tx)?;
        }
        // Only an executed step advances the version. A future constant bump
        // alone must never stamp old rows as current or reassign workspace IDs.
        let mut installed = found.unwrap_or(0);
        if installed < 7 {
            install_v7(&tx, found, isolated_copy)?;
            installed = 7;
        }
        if installed != SCHEMA_VERSION {
            return Err(StoreError::Conflict("schema migration chain is incomplete"));
        }
        tx.execute(
            "INSERT INTO meta(key,value) VALUES ('schema_version',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [installed.to_string()],
        )?;
        check_foreign_keys(&tx)?;
        if probe(&tx)? != Some(SCHEMA_VERSION) {
            return Err(StoreError::SchemaUnrecognised);
        }
        tx.commit()?;
        Ok(())
    })();
    if disable_fk {
        conn.pragma_update(None, "foreign_keys", "ON")?;
    }
    result
}

/// Fresh creation and the legacy upgrade chain converge on v7 once.
/// Later migrations must preserve the workspace identity initialized here.
fn install_v7(tx: &Connection, found: Option<i64>, isolated_copy: bool) -> Result<()> {
    if let Some(version) = found {
        if version == 6
            && !isolated_copy
            && tx.query_row("SELECT EXISTS (SELECT 1 FROM blobs)", [], |row| {
                row.get::<_, bool>(0)
            })?
        {
            return Err(StoreError::Conflict(
                "external media require workspace migration",
            ));
        }
        check_legacy_rows(tx)?;
        if version < 2 {
            tx.execute_batch(MIG_002)?;
        }
        if version < 3 {
            step_v2_to_v3(tx)?;
        }
        if version < 4 {
            step_v3_to_v4(tx)?;
        }
        if version < 5 {
            tx.execute_batch(STATUS_CONSTRAINT)?;
        }
        if version < 6 {
            tx.execute_batch(MIG_006)?;
        }
        tx.execute_batch(MIG_007)?;
        rebuild_search_index(tx)?;
        crate::blobs::rebuild_refs(tx)?;
    } else {
        tx.execute_batch(BASELINE)?;
    }
    tx.execute_batch(V7_TABLES)?;
    tx.execute_batch(
        "INSERT INTO settings(key, value) SELECT key, value FROM meta WHERE key GLOB 'settings.*';
         DELETE FROM meta WHERE key GLOB 'settings.*';
         INSERT INTO meta(key, value) VALUES ('workspace_id', lower(hex(randomblob(16))));",
    )?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    Ok(())
}

fn check_foreign_keys(conn: &Connection) -> Result<()> {
    if conn.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(StoreError::ForeignKey);
    }
    Ok(())
}

fn check_legacy_rows(conn: &Connection) -> Result<()> {
    let invalid: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM documents d
                        WHERE d.status NOT IN ('active','trashed')
                           OR typeof(d.revision) <> 'integer' OR d.revision < 0
                           OR NOT EXISTS (SELECT 1 FROM blocks WHERE document_id = d.id))
             OR EXISTS (SELECT 1 FROM blocks
                        WHERE typeof(id) <> 'integer' OR id < 1 OR id = 9223372036854775807
                           OR typeof(ord) <> 'integer' OR ord < 0
                           OR typeof(revision) <> 'integer' OR revision < 0
                           OR typeof(text) <> 'text')",
        [],
        |row| row.get(0),
    )?;
    if invalid {
        return Err(StoreError::Conflict(
            "invalid document or block in legacy workspace",
        ));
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

INSERT INTO blocks_new (id, document_id, ord, kind, kind_param, indent, text, revision)
SELECT id, document_id, ord, kind, kind_param, indent, text, revision FROM blocks;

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
// v2 -> v3: inline formatting becomes source
// ---------------------------------------------------------------------------

/// Legacy offsets are byte positions in the original text. Stream delimiters
/// into a new string using that coordinate system throughout. Outer ranges
/// open first, and their closing delimiters wait for nested ranges to close.
fn step_v2_to_v3(conn: &Connection) -> Result<()> {
    {
        let mut blocks = conn.prepare(
            "SELECT DISTINCT document_id, block_id FROM marks ORDER BY document_id, block_id",
        )?;
        let mut select = conn.prepare("SELECT text FROM blocks WHERE document_id=?1 AND id=?2")?;
        let mut marks = conn.prepare(
            "SELECT start, end, kind, data FROM marks
             WHERE document_id=?1 AND block_id=?2 ORDER BY start, end DESC, id",
        )?;
        let mut update =
            conn.prepare("UPDATE blocks SET text=?3 WHERE document_id=?1 AND id=?2")?;
        let mut rows = blocks.query([])?;
        while let Some(row) = rows.next()? {
            let doc_id: i64 = row.get(0)?;
            let block_id: i64 = row.get(1)?;
            let text: String = select.query_row([doc_id, block_id], |row| row.get(0))?;
            let mut spans = marks.query([doc_id, block_id])?;
            let mut out = String::with_capacity(text.len());
            let mut closers: Vec<(usize, String)> = Vec::new();
            let mut cursor = 0;
            while let Some(span) = spans.next()? {
                let start = mark_boundary(&text, span.get(0)?)?;
                let end = mark_boundary(&text, span.get(1)?)?;
                let (open, close) = legacy_delimiters(span.get(2)?, &span.get::<_, String>(3)?)
                    .ok_or(StoreError::Conflict("unsupported legacy mark"))?;
                while let Some(&(at, _)) = closers.last() {
                    if at > start {
                        break;
                    }
                    out.push_str(&text[cursor..at]);
                    out.push_str(&closers.pop().unwrap().1);
                    cursor = at;
                }
                if end <= start || closers.last().is_some_and(|(at, _)| end > *at) {
                    return Err(StoreError::Conflict(
                        "empty, crossing or reversed legacy marks",
                    ));
                }
                out.push_str(&text[cursor..start]);
                out.push_str(&open);
                cursor = start;
                closers.push((end, close));
            }
            while let Some((at, close)) = closers.pop() {
                out.push_str(&text[cursor..at]);
                out.push_str(&close);
                cursor = at;
            }
            out.push_str(&text[cursor..]);
            update.execute(params![doc_id, block_id, out])?;
        }
    }
    conn.execute_batch("DROP TABLE marks")?;
    Ok(())
}

/// Pre-v3 `marks.kind` codes → the delimiter pair they become.
fn legacy_delimiters(kind: i64, data: &str) -> Option<(String, String)> {
    // Only links have an auxiliary value. Dropping any other nonempty
    // payload together with the marks table would discard information.
    if kind != 4 && !data.is_empty() {
        return None;
    }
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

fn mark_boundary(text: &str, offset: i64) -> Result<usize> {
    usize::try_from(offset)
        .ok()
        .filter(|&offset| text.is_char_boundary(offset))
        .ok_or(StoreError::Conflict("invalid legacy mark byte offset"))
}

// ---------------------------------------------------------------------------
// v3 -> v4: the block tier becomes source
// ---------------------------------------------------------------------------

fn step_v3_to_v4(conn: &Connection) -> Result<()> {
    {
        // Never hold all workspace text in memory. Read each ordered batch
        // to completion before modifying the same table on this connection.
        let mut q = conn.prepare(
            "SELECT document_id,id,kind,kind_param,indent,text FROM blocks
              WHERE (document_id,id) > (?1,?2) ORDER BY document_id,id LIMIT 256",
        )?;
        let mut update =
            conn.prepare("UPDATE blocks SET text=?1 WHERE document_id=?2 AND id=?3")?;
        let mut after = [i64::MIN, i64::MIN];
        loop {
            let rows = q
                .query_map(after, |r| {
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
            if rows.is_empty() {
                break;
            }
            for (doc_id, block_id, kind, param, indent, text) in rows {
                after = [doc_id, block_id];
                let folded = fold_legacy_block(kind, param, indent, &text)?;
                if folded == text {
                    continue;
                }
                update.execute(params![folded, doc_id, block_id])?;
            }
        }
    }
    conn.execute_batch(
        "ALTER TABLE blocks DROP COLUMN kind;
         ALTER TABLE blocks DROP COLUMN kind_param;
         ALTER TABLE blocks DROP COLUMN indent;",
    )?;
    Ok(())
}

/// Express a legacy `(kind, param, indent, text)` row as the source it would
/// have been typed as. Codes mirror the pre-v4 `encode_block_kind`.
fn fold_legacy_block(kind: i64, param: i64, indent: i64, text: &str) -> Result<String> {
    if !(0..=32).contains(&indent) {
        return Err(StoreError::Conflict("invalid legacy block indentation"));
    }
    let pad = " ".repeat(indent as usize * 2);
    // Only headings and task items carried parameters in the legacy codec.
    // Match the exact domain before removing those columns from storage.
    let body = match (kind, param) {
        (0, 0) => text.to_owned(),
        (1, 1..=6) => format!("{} {text}", "#".repeat(param as usize)),
        (2, 0) => format!("> {text}"),
        (3, 0) => format!("- {text}"),
        (4, 0) => format!("1. {text}"),
        (5, 0) => format!("- [ ] {text}"),
        (5, 1) => format!("- [x] {text}"),
        // A code block's stored text is its body; re-fence it verbatim.
        (6, 0) => format!("```\n{text}\n```"),
        (7, 0) if text.is_empty() || text == "---" => "---".to_string(),
        (8, 0) => format!("$$\n{text}\n$$"),
        _ => {
            return Err(StoreError::Conflict(
                "unsupported legacy block or parameter",
            ));
        }
    };
    Ok(format!("{pad}{body}"))
}

// ---------------------------------------------------------------------------
// v4 -> v5: constrain the lifecycle before rebuilding search projections
// ---------------------------------------------------------------------------

/// The status constraint, expressed as a table rebuild because SQLite cannot
/// add a `CHECK` to an existing table.
///
/// Unknown states must never silently become active during migration.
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
SELECT id, title, status, created_at, updated_at, revision FROM documents;
-- Keep the previous high-water mark even if the newest rows were deleted.
UPDATE sqlite_sequence
   SET seq = max(seq, coalesce((SELECT seq FROM sqlite_sequence WHERE name='documents'), 0))
 WHERE name='documents_new';
DROP TABLE documents;
ALTER TABLE documents_new RENAME TO documents;
"#;

/// Rebuild the same projections as normal saves, including titles for trashed
/// documents. A converted or archived capture stays out of the inbox index.
pub(crate) fn rebuild_search_index(conn: &Connection) -> Result<()> {
    conn.execute_batch("DELETE FROM documents_fts; DELETE FROM captures_fts;")?;
    let ids = conn
        .prepare("SELECT id FROM documents ORDER BY id")?
        .query_map([], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        crate::documents::write_document_index(conn, terse_editor::DocId(id))?;
    }

    let mut captures = conn.prepare("SELECT id, content FROM captures WHERE status = 'inbox'")?;
    let mut insert = conn.prepare("INSERT INTO captures_fts(rowid, content) VALUES (?1, ?2)")?;
    let mut rows = captures.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let content: String = row.get(1)?;
        insert.execute(params![
            id,
            crate::search::IndexText::new(&content).as_str()
        ])?;
    }
    Ok(())
}

const MIG_006: &str = r#"
CREATE TABLE blobs (
    hash            TEXT PRIMARY KEY,
    mime            TEXT NOT NULL DEFAULT 'application/octet-stream',
    byte_len        INTEGER NOT NULL,
    width           INTEGER,
    height          INTEGER,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    unreferenced_at TEXT
);
CREATE INDEX idx_blobs_unreferenced ON blobs(unreferenced_at)
    WHERE unreferenced_at IS NOT NULL;

CREATE TABLE document_blobs (
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    blob_hash   TEXT NOT NULL,
    PRIMARY KEY (document_id, blob_hash)
);
CREATE INDEX idx_document_blobs_hash ON document_blobs(blob_hash);
"#;

// v7 persists the block allocator high-water mark separately from the
// document revision. Old captures never recorded which document they
// produced, so their converted_document_id remains NULL.
const MIG_007: &str = r#"
ALTER TABLE documents ADD COLUMN next_block_id INTEGER NOT NULL DEFAULT 2;
UPDATE documents SET next_block_id =
    (SELECT max(id) + 1 FROM blocks WHERE document_id = documents.id);
ALTER TABLE captures ADD COLUMN converted_document_id INTEGER;
"#;

// Common to fresh and upgraded schemas. Metadata and binary payloads are
// separate so ordinary reads can avoid loading large values.
const V7_TABLES: &str = r#"
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE blob_payloads (
    hash TEXT PRIMARY KEY REFERENCES blobs(hash) ON DELETE CASCADE,
    data BLOB NOT NULL
);
"#;

/// Fresh databases use this baseline together with V7_TABLES and are
/// stamped at [`SCHEMA_VERSION`] in one transaction. Their schema must stay
/// byte-for-byte equivalent to the shape the migration chain produces
/// (`tests/schema_equivalence.rs`).
const BASELINE: &str = r#"
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);

-- Documents: the note authority. `status` is 'active' / 'trashed'; the CHECK
-- exists because an unrecognised value would hide the note from every list.
CREATE TABLE documents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'trashed')),
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
    revision    INTEGER NOT NULL DEFAULT 0,
    next_block_id INTEGER NOT NULL DEFAULT 2
);

-- Blocks: one row per block. A block's *complete* Markdown source lives in
-- `text`: marker, indentation and any fence included. Ids are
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
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    converted_document_id INTEGER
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

-- Full-text search tables (FTS5). Regular (not contentless) tables so
-- an entry is refreshed with DELETE + INSERT by rowid, and the rowid mirrors the
-- source table's id so a hit maps straight back to the entity.
--
-- The indexed text is *segmented* (`search::IndexText`): CJK characters are
-- separated so each one is a token. `unicode61` then tokenises what it is given
-- and the query side re-segments its input identically.
CREATE VIRTUAL TABLE documents_fts USING fts5(title, body, tokenize='unicode61');
CREATE VIRTUAL TABLE captures_fts USING fts5(content, tokenize='unicode61');

-- Content-addressed media metadata. V7_TABLES stores payloads in this database.
CREATE TABLE blobs (
    hash            TEXT PRIMARY KEY,
    mime            TEXT NOT NULL DEFAULT 'application/octet-stream',
    byte_len        INTEGER NOT NULL,
    width           INTEGER,
    height          INTEGER,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    unreferenced_at TEXT
);
CREATE INDEX idx_blobs_unreferenced ON blobs(unreferenced_at)
    WHERE unreferenced_at IS NOT NULL;

-- Derived document -> blob reference index (ADR-0005). Recomputed from
-- `blocks.text` inside every document mutation transaction so it never drifts
-- from source and survives whole-document block rewrites.
CREATE TABLE document_blobs (
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    blob_hash   TEXT NOT NULL,
    PRIMARY KEY (document_id, blob_hash)
);
CREATE INDEX idx_document_blobs_hash ON document_blobs(blob_hash);
"#;
