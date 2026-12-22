//! Terse local-first SQLite storage.
//!
//! # Shape of this crate
//!
//! The store is the authority for structured data. It is deliberately divided so
//! that each concern has one home and one place to look:
//!
//! | module | responsibility |
//! |---|---|
//! | [`documents`] | note creation, loading, saving, trash lifecycle |
//! | [`captures`] | the quick-capture inbox and promotion into notes |
//! | [`graph`] | knowledge objects and typed relations |
//! | [`search`] | index form, query form, and the types that keep them apart |
//! | [`schema`] | versioned migrations and the baseline DDL |
//! | [`error`] | the error taxonomy that decides what a caller may conclude |
//! | [`codes`] | the SQL representation of every enum, both directions |
//! | [`fsutil`] | atomic, durable file writes for exports |
//!
//! # The rules that make it trustworthy
//!
//! 1. **One transaction per user action.** A save, a promotion, a restore, a
//!    delete: each is atomic, so a crash never leaves a half-applied change.
//! 2. **Content and lifecycle are separate authorities.** An edit buffer owns
//!    text; the store owns whether a note is active or trashed. A save therefore
//!    cannot resurrect something the user deleted, and a delete cannot lose an
//!    edit that was already acknowledged (`documents`).
//! 3. **The index is derived, never authoritative.** It is written in the same
//!    transaction as the content it describes, idempotently, and can be rebuilt
//!    from scratch at any time ([`Store::reindex`]).
//! 4. **"Cannot read" is not "is broken".** [`StoreError::is_corruption`] is the
//!    only question that justifies moving a user's data aside (`error`).

pub mod captures;
pub mod codes;
pub mod documents;
pub mod entity;
pub mod error;
pub mod fsutil;
pub mod graph;
pub mod schema;
pub mod search;
pub mod settings;

pub use documents::DocumentStatus;
pub use entity::*;
pub use error::{Result, StoreError};
pub use fsutil::write_atomic;
pub use schema::SCHEMA_VERSION;
pub use search::{IndexText, Matcher};
pub use settings::{Settings, ThemeMode};

use std::path::Path;

use rusqlite::Connection;

use terse_editor::DocId;

/// Outcome of a save attempt.
///
/// The distinction matters to the caller: `Saved` means the buffer is durable,
/// `Unchanged` means the store already held this revision or newer and the
/// buffer must **not** be treated as authoritative any more. Both are successes;
/// conflating them is how a stale window silently overwrites a newer one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    /// The document was written.
    Saved,
    /// The store already held a revision at least this new.
    Unchanged,
}

/// The verdict of [`Store::health`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// Every invariant SQLite could check held.
    Healthy,
    /// The relational content is sound but the full-text index could not be
    /// validated. Rebuilding the index ([`Store::reindex`]) resolves it, and
    /// because the index is derived data, nothing else needs to change.
    IndexNeedsRebuild,
    /// The relational structure itself failed a check. The only verdict that may
    /// lead to moving the file aside — and only after telling the user.
    Damaged(String),
}

/// A row in the document list.
#[derive(Debug, Clone)]
pub struct DocumentSummary {
    pub id: DocId,
    /// The stored title, derived from source at save time. May be empty for a
    /// note with no nameable content; callers render their own placeholder.
    pub title: String,
    pub status: DocumentStatus,
    pub updated_at: String,
}

/// A capture row.
#[derive(Debug, Clone)]
pub struct CaptureRow {
    pub id: i64,
    pub content: String,
    pub intent: CaptureIntent,
    pub status: CaptureStatus,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct ObjectRow {
    pub id: i64,
    pub object_type: ObjectType,
    pub canonical_text: String,
    pub importance: Importance,
    pub status: ObjectStatus,
    pub confirmed: bool,
}

#[derive(Debug, Clone)]
pub struct RelationRow {
    pub id: i64,
    pub source: i64,
    pub rel: RelationType,
    pub target: i64,
    pub confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchKind {
    Document,
    Capture,
}

/// A search result. `title` is a display label: a note's derived title or a
/// capture's first line.
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub kind: SearchKind,
    pub id: i64,
    pub title: String,
}

/// A SQLite connection configured for Terse.
///
/// One `Store` per process (the app holds a single-instance lock). The type is
/// `Send` but not `Sync`: SQLite serialises internally, and sharing one handle
/// across threads is a decision to revisit when there is a background worker to
/// justify it, not something to permit speculatively.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (or create) the workspace database at `path`, run migrations, and
    /// apply the recommended pragmas. The path's parent directory must exist.
    ///
    /// Fails with a *typed* reason: [`StoreError::Unavailable`],
    /// [`StoreError::ReadOnly`], [`StoreError::SchemaTooNew`],
    /// [`StoreError::SchemaUnrecognised`] or [`StoreError::Corrupt`]. Only the
    /// last one means the file should be replaced.
    pub fn open(path: &Path) -> Result<Store> {
        let mut conn = Connection::open(path)?;
        Self::configure(&conn)?;
        schema::migrate(&mut conn)?;
        Ok(Store { conn })
    }

    /// Open an in-memory database (for tests).
    pub fn open_memory() -> Result<Store> {
        let mut conn = Connection::open_in_memory()?;
        Self::configure(&conn)?;
        schema::migrate(&mut conn)?;
        Ok(Store { conn })
    }

    fn configure(conn: &Connection) -> Result<()> {
        // WAL: readers don't block the writer (ADR-0004).
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // Foreign keys on, so a dependent row cannot outlive its parent.
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // A short busy window so transient contention retries rather than fails.
        conn.pragma_update(None, "busy_timeout", 3000)?;
        // NORMAL is safe under WAL: a commit survives a process crash, and only
        // an OS-level power loss can lose the last transactions. FULL would
        // double the fsyncs for a guarantee a single-user desktop app does not
        // need.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(())
    }

    /// Borrow the underlying connection. Intended for tests and maintenance
    /// tooling; application code should go through the typed methods.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    // -----------------------------------------------------------------
    // Documents
    // -----------------------------------------------------------------

    /// Create a new empty note and return its id.
    pub fn create_document(&self, title: &str) -> Result<DocId> {
        documents::create(&self.conn, title)
    }

    /// Persist a whole document.
    ///
    /// `doc.title` is not an input: the stored title is derived from the source
    /// on every save, so it can never drift from the content.
    pub fn save_document(&self, doc: &terse_editor::Doc) -> Result<SaveOutcome> {
        documents::save(&self.conn, doc)
    }

    pub fn load_document(&self, id: DocId) -> Result<Option<terse_editor::Doc>> {
        documents::load(&self.conn, id)
    }

    /// Active notes, newest first.
    pub fn list_documents(&self) -> Result<Vec<DocumentSummary>> {
        documents::list_active(&self.conn)
    }

    /// Trashed notes, most recently trashed first.
    pub fn list_trashed(&self) -> Result<Vec<DocumentSummary>> {
        documents::list_trashed(&self.conn)
    }

    /// Soft-delete: hidden from lists and search, recoverable.
    pub fn trash_document(&self, id: DocId) -> Result<()> {
        documents::trash(&self.conn, id)
    }

    /// Undo a trash.
    pub fn restore_document(&self, id: DocId) -> Result<()> {
        documents::restore(&self.conn, id)
    }

    /// Irreversible delete of a *trashed* note. Anything still active must be
    /// trashed first; this API never bypasses that two-step safety.
    pub fn delete_document_forever(&self, id: DocId) -> Result<()> {
        documents::delete_forever(&self.conn, id)
    }

    // -----------------------------------------------------------------
    // Captures
    // -----------------------------------------------------------------

    pub fn add_capture(&self, content: &str, intent: CaptureIntent) -> Result<i64> {
        captures::add(&self.conn, content, intent)
    }

    pub fn list_captures(&self) -> Result<Vec<CaptureRow>> {
        captures::list(&self.conn)
    }

    pub fn set_capture_status(&self, id: i64, status: CaptureStatus) -> Result<()> {
        captures::set_status(&self.conn, id, status)
    }

    /// Promote a capture into a new note and mark it converted.
    pub fn capture_to_document(&self, capture_id: i64) -> Result<DocId> {
        captures::promote(&self.conn, capture_id)
    }

    // -----------------------------------------------------------------
    // Knowledge graph
    // -----------------------------------------------------------------

    pub fn add_object(
        &self,
        object_type: ObjectType,
        canonical_text: &str,
        importance: Importance,
        origin: Origin,
    ) -> Result<i64> {
        graph::add_object(&self.conn, object_type, canonical_text, importance, origin)
    }

    pub fn list_objects(&self) -> Result<Vec<ObjectRow>> {
        graph::list_objects(&self.conn)
    }

    pub fn add_relation(
        &self,
        source: i64,
        rel: RelationType,
        target: i64,
        origin: Origin,
    ) -> Result<i64> {
        graph::add_relation(&self.conn, source, rel, target, origin)
    }

    pub fn list_relations(&self) -> Result<Vec<RelationRow>> {
        graph::list_relations(&self.conn)
    }

    // -----------------------------------------------------------------
    // Search
    // -----------------------------------------------------------------

    /// Unified full-text search over notes and inbox captures.
    ///
    /// Raw user text goes in; it is segmented, quoted and prefix-matched by
    /// [`Matcher`], so no input can be mistaken for FTS5 syntax and a partial
    /// last word still matches. An input with nothing searchable returns an
    /// empty result rather than an error.
    pub fn search(&self, query: &str) -> Result<Vec<SearchHit>> {
        let Some(matcher) = Matcher::new(query) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT rowid, title FROM documents_fts
                  WHERE documents_fts MATCH ?1 ORDER BY rank LIMIT 100",
            )?;
            let rows = stmt.query_map([matcher.as_str()], |r| {
                Ok(SearchHit {
                    kind: SearchKind::Document,
                    id: r.get(0)?,
                    title: r.get(1)?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
        }
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT rowid, substr(content, 1, 80) FROM captures_fts
                  WHERE captures_fts MATCH ?1 ORDER BY rank LIMIT 100",
            )?;
            let rows = stmt.query_map([matcher.as_str()], |r| {
                Ok(SearchHit {
                    kind: SearchKind::Capture,
                    id: r.get(0)?,
                    title: r.get(1)?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Rebuild every search index entry from the authoritative rows.
    ///
    /// Safe to run at any time and idempotent: the index is derived data, so a
    /// suspected drift is repaired rather than investigated. Exposed because a
    /// workspace written by a build that indexed unsegmented text needs it once.
    pub fn reindex(&self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        schema::rebuild_search_index(&tx)?;
        tx.commit()?;
        Ok(())
    }

    // -----------------------------------------------------------------
    // Health
    // -----------------------------------------------------------------

    /// Assess the workspace's health.
    ///
    /// Three outcomes, because there are three genuinely different situations
    /// and collapsing them is what makes a self-healing startup destructive:
    ///
    /// - [`Health::Healthy`] — everything verified.
    /// - [`Health::IndexNeedsRebuild`] — the *content* is fine, but the FTS5
    ///   index could not be validated (it needs to write, so a read-only file
    ///   always lands here; so does genuine index damage). Rebuilding the index
    ///   fixes it, and the index is derived data, so this is never a reason to
    ///   touch the notes.
    /// - [`Health::Damaged`] — SQLite's own structural check failed. This is the
    ///   only verdict that ever justifies moving a file aside.
    ///
    /// Returns `Err` when even the check could not run, which is "cannot tell",
    /// not "broken".
    pub fn health(&self) -> Result<Health> {
        let verdict: String = self
            .conn
            .query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if verdict == "ok" {
            return Ok(Health::Healthy);
        }
        // SQLite reports an FTS5 index it cannot validate as a failed check. The
        // base tables are still checkable, so verify those directly: if the
        // relational structure is sound, only the derived index is in question.
        if verdict.contains("inverted index") {
            let mut stmt = self.conn.prepare("PRAGMA foreign_key_check")?;
            if stmt.query([])?.next()?.is_some() {
                return Ok(Health::Damaged("dangling foreign key".into()));
            }
            // Touch every table that holds user data, forcing the pages to be
            // read and decoded without writing anything.
            self.conn
                .query_row(
                    "SELECT count(*) FROM documents d
                       JOIN blocks b ON b.document_id = d.id",
                    [],
                    |r| r.get::<_, i64>(0),
                )?;
            return Ok(Health::IndexNeedsRebuild);
        }
        Ok(Health::Damaged(verdict))
    }

    /// Convenience for callers that only ask "may I use this workspace as is?".
    pub fn is_usable(&self) -> Result<bool> {
        Ok(!matches!(self.health()?, Health::Damaged(_)))
    }

    // -----------------------------------------------------------------
    // Settings
    // -----------------------------------------------------------------

    /// Read a settings value from the `meta` table (`None` = unset).
    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let value = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [key],
                |r| r.get::<_, String>(0),
            )
            .ok();
        Ok(value)
    }

    /// Upsert a settings value.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, value],
        )?;
        Ok(())
    }

    /// Load user preferences. Missing keys and malformed values fall back to
    /// defaults; numeric fields are clamped.
    pub fn load_settings(&self) -> Result<Settings> {
        let mut settings = Settings::default();
        for (key, value) in self.all_settings()? {
            settings.apply_pair(&key, &value);
        }
        Ok(settings.clamped())
    }

    /// Persist user preferences atomically: either every key lands or none does.
    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (key, value) in settings.to_pairs() {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![key, value],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn all_settings(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT key, value FROM meta WHERE key LIKE 'settings.%'")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------
    // Backups
    // -----------------------------------------------------------------

    /// Write a consistent snapshot of the whole database to `path`.
    ///
    /// Uses `VACUUM INTO` (ADR-0009): safe while the database is live in WAL
    /// mode, and it yields one self-contained file with no `-wal`/`-shm`
    /// siblings. `path` must not exist — refusing to overwrite is what protects
    /// earlier backups.
    pub fn backup_to(&self, path: &Path) -> Result<()> {
        // `VACUUM INTO` accepts a bound parameter, so the path never needs
        // quoting and cannot terminate the statement.
        self.conn
            .execute("VACUUM INTO ?1", rusqlite::params![path.to_string_lossy()])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_memory_migrates_and_is_healthy() {
        let s = Store::open_memory().unwrap();
        assert_eq!(s.health().unwrap(), Health::Healthy);
        let version: String = s
            .conn()
            .query_row("SELECT value FROM meta WHERE key = 'schema_version'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION.to_string());
    }

    #[test]
    fn backup_is_a_standalone_restorable_file() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document("Backup me").unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "snapshot content".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        let path = std::env::temp_dir().join(format!(
            "terse-backup-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&path);
        s.backup_to(&path).unwrap();
        // Existing destinations are never overwritten.
        assert!(s.backup_to(&path).is_err());

        let restored = Store::open(&path).unwrap();
        let doc = restored.load_document(id).unwrap().unwrap();
        assert_eq!(doc.blocks[0].text, "snapshot content");
        // The title is derived from source on save, so the body is the title.
        assert_eq!(restored.list_documents().unwrap()[0].title, "snapshot content");
        assert_eq!(restored.health().unwrap(), Health::Healthy);
        drop(restored);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_round_trip_and_survive_garbage() {
        let s = Store::open_memory().unwrap();
        assert_eq!(s.load_settings().unwrap(), Settings::default());

        let settings = Settings {
            theme_mode: ThemeMode::Dark,
            font_size: 21.0,
        };
        s.save_settings(&settings).unwrap();
        assert_eq!(s.load_settings().unwrap(), settings);

        // Garbage in one key must not discard the others: the loader applies
        // per-key and falls back per-key.
        s.set_setting("settings.theme_mode", "neon").unwrap();
        s.set_setting("settings.font_size", "not-a-number").unwrap();
        let loaded = s.load_settings().unwrap();
        assert_eq!(loaded.theme_mode, ThemeMode::Light);
        assert_eq!(loaded.font_size, crate::settings::DEFAULT_FONT_SIZE);

        s.set_setting("settings.font_size", "9999").unwrap();
        assert_eq!(
            s.load_settings().unwrap().font_size,
            crate::settings::MAX_FONT_SIZE
        );
    }

    #[test]
    fn reindex_repairs_a_deleted_index() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document("note").unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "zebra".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();
        assert_eq!(s.search("zebra").unwrap().len(), 1);

        s.conn().execute("DELETE FROM documents_fts", []).unwrap();
        assert!(s.search("zebra").unwrap().is_empty());

        s.reindex().unwrap();
        assert_eq!(s.search("zebra").unwrap().len(), 1);
    }

    #[test]
    fn search_finds_nothing_for_unsearchable_input() {
        let s = Store::open_memory().unwrap();
        for q in ["", "   ", "-", "\"", "()", "***"] {
            assert!(s.search(q).unwrap().is_empty(), "{q:?}");
        }
    }

    /// End-to-end CJK: the whole reason the index is segmented.
    #[test]
    fn cjk_substrings_are_findable() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document("").unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "持久化设计是本地优先架构的核心".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        for q in ["持久化", "设计", "持久化设计", "本地优先", "架构", "核心", "心"] {
            assert_eq!(s.search(q).unwrap().len(), 1, "query {q:?} must match");
        }
        assert!(s.search("不存在的词").unwrap().is_empty());
    }

    #[test]
    fn prefix_search_matches_while_typing() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document("").unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "persistence matters".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        for q in ["p", "per", "persist", "persistence"] {
            assert_eq!(s.search(q).unwrap().len(), 1, "prefix {q:?}");
        }
    }

    #[test]
    fn search_survives_hostile_input() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document("Rust notes").unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "ownership and borrowing".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        for q in [
            "\"", "(", ")", "*", "AND", "OR", "NOT", "-", "-ownership",
            "NEAR(ownership, borrowing)", "ownership OR", "col: value", "", "   ",
        ] {
            assert!(s.search(q).is_ok(), "hostile query {q:?} must not error");
        }
        assert!(!s.search("ownership borrowing").unwrap().is_empty());
    }
}
