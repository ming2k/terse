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
//! | `schema` | versioned migrations and the baseline DDL |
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
//! 4. **Failure preserves the workspace.** Opening never quarantines a file
//!    or substitutes an empty workspace when validation fails.

pub mod blobs;
pub mod captures;
pub mod codes;
pub mod documents;
pub mod entity;
pub mod error;
pub mod fsutil;
pub mod graph;
#[cfg(feature = "test-support")]
pub mod schema;
#[cfg(not(feature = "test-support"))]
mod schema;
pub mod search;
pub mod settings;
mod workspace;

pub use blobs::{
    BLOB_URI_SCHEME, BlobGcReport, BlobHash, BlobMeta, BlobStats, BlobVerification,
    DEFAULT_GC_GRACE,
};
pub use documents::DocumentStatus;
pub use entity::*;
pub use error::{Result, StoreError};
pub use fsutil::write_atomic;
pub use schema::SCHEMA_VERSION;
pub use search::{IndexText, Matcher};
pub use settings::{Settings, ThemeMode};
pub use workspace::BackupReader;

use std::path::PathBuf;
use std::time::Duration;

use rusqlite::Connection;

use terse_editor::DocId;

/// A commit receipt. Unchanged requires equivalent persisted content.
/// A different draft based on a stale version is a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved { version: u64 },
    Unchanged { version: u64 },
}

impl SaveOutcome {
    pub fn version(self) -> u64 {
        match self {
            Self::Saved { version } | Self::Unchanged { version } => version,
        }
    }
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

/// The connection closes before the workspace lease is released.
/// Only test builds can bypass the typed application API.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
    workspace_id: String,
    session_id: [u8; 16],
    path: Option<PathBuf>,
    _lease: Option<std::fs::File>,
}

impl Store {
    #[cfg(any(test, feature = "test-support"))]
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    // -----------------------------------------------------------------
    // Documents
    // -----------------------------------------------------------------

    /// Create a new empty note and return its id.
    pub fn create_document(&self) -> Result<DocId> {
        documents::create(&self.conn)
    }

    /// Persist a whole document.
    ///
    /// `doc.title` is not an input: the stored title is derived from the source
    /// on every save, so it can never drift from the content.
    pub fn save_document(&self, doc: &terse_editor::Doc) -> Result<SaveOutcome> {
        documents::save(&self.conn, doc, self.session_id)
    }

    /// Includes read-only trash snapshots for inspection and export. After a
    /// restore, reload the active document before editing it.
    pub fn load_document(&self, id: DocId) -> Result<Option<terse_editor::Doc>> {
        documents::load(&self.conn, id, self.session_id)
    }

    /// Only return an editable draft from the current session.
    pub fn load_active_document(&self, id: DocId) -> Result<Option<terse_editor::Doc>> {
        Ok(self
            .load_document(id)?
            .filter(|doc| doc.belongs_to(self.session_id)))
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

    /// Save the open draft, move it to trash and load the next active note if
    /// one exists, all in a single transaction. Returns `Ok(None)` when the
    /// trashed note was the last active note. Keeps the current editor on any
    /// error.
    pub fn trash_open_document(
        &self,
        doc: &terse_editor::Doc,
    ) -> Result<Option<terse_editor::Doc>> {
        documents::trash_open(&self.conn, doc, self.session_id)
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

    /// Irreversible delete of every *trashed* note in a single transaction.
    /// Returns the number of permanently deleted notes. Active notes remain
    /// untouched.
    pub fn empty_trash(&self) -> Result<usize> {
        documents::empty_trash(&self.conn)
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
        let mut out = self.match_documents(&matcher)?;
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT c.id, substr(c.content, 1, 80) FROM captures_fts
                   JOIN captures c ON c.id = captures_fts.rowid
                  WHERE captures_fts MATCH ?1 AND c.status = 'inbox' ORDER BY rank LIMIT 100",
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

    /// Search just the notes, without querying unrelated indexes.
    pub fn search_documents(&self, query: &str) -> Result<Vec<SearchHit>> {
        match Matcher::new(query) {
            Some(matcher) => self.match_documents(&matcher),
            None => Ok(Vec::new()),
        }
    }

    fn match_documents(&self, matcher: &Matcher) -> Result<Vec<SearchHit>> {
        let mut out = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT d.id, d.title FROM documents_fts
                   JOIN documents d ON d.id = documents_fts.rowid
                  WHERE documents_fts MATCH ?1 AND d.status = 'active' ORDER BY rank LIMIT 100",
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

    /// Structural and relational checks. Use verify_blobs for payload digests.
    pub fn health(&self) -> Result<Health> {
        workspace::health(&self.conn)
    }

    /// Convenience for callers that only ask "may I use this workspace as is?".
    pub fn is_usable(&self) -> Result<bool> {
        Ok(!matches!(self.health()?, Health::Damaged(_)))
    }

    // -----------------------------------------------------------------
    // Settings
    // -----------------------------------------------------------------

    /// A missing preference is distinct from a failed read.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        if !key.starts_with("settings.") {
            return Err(StoreError::Conflict("expected a settings.* key"));
        }
        self.conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)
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

    /// Only write changes to the effective preferences. Future values of
    /// known keys must survive editing a different setting in an older build.
    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let previous = self.load_settings()?.to_pairs();
        for pair in settings.clamped().to_pairs() {
            if previous.contains(&pair) {
                continue;
            }
            let (key, value) = pair;
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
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
            .prepare_cached("SELECT key, value FROM settings WHERE key LIKE 'settings.%'")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------
    // Media blobs (content-addressed store + lifecycle maintenance)
    // -----------------------------------------------------------------

    /// Ingest binary media into the content-addressed store (deduplicated by
    /// SHA-256) and return its metadata.
    pub fn put_blob(&self, bytes: &[u8], mime: &str, dims: Option<(u32, u32)>) -> Result<BlobMeta> {
        blobs::put(&self.conn, bytes, mime, dims)
    }

    /// Look up metadata for a managed blob.
    pub fn blob_meta(&self, hash: &BlobHash) -> Result<Option<BlobMeta>> {
        blobs::get_meta(&self.conn, hash)
    }

    /// Read and SHA-256-verify the payload of `hash` from disk.
    pub fn read_blob(&self, hash: &BlobHash) -> Result<Vec<u8>> {
        blobs::read_bytes(&self.conn, hash)
    }

    /// List all blob hashes referenced by a document (derived from its source).
    pub fn document_blobs(&self, id: DocId) -> Result<Vec<BlobHash>> {
        blobs::list_for_document(&self.conn, id)
    }

    /// Aggregate count and byte-usage statistics for managed blobs.
    pub fn blob_stats(&self) -> Result<BlobStats> {
        blobs::stats(&self.conn)
    }

    /// Explicit offline maintenance only. Reconcile drafts and undo first.
    /// For a file workspace with deletion candidates, space for a complete
    /// verified recovery image is required. The image is never auto-rotated.
    pub fn gc_blobs(&self, grace: Duration) -> Result<BlobGcReport> {
        blobs::gc(self, grace)
    }

    /// Rebuild `document_blobs` and `blobs.unreferenced_at` from `blocks.text`.
    /// Safe to run at any time and idempotent.
    pub fn rebuild_blob_refs(&self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        blobs::rebuild_refs(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Check references and payload digests in one read snapshot.
    pub fn verify_blobs(&self) -> Result<BlobVerification> {
        let tx = self.conn.unchecked_transaction()?;
        let result = blobs::verify(&tx)?;
        tx.commit()?;
        Ok(result)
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
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION.to_string());
    }

    #[test]
    fn backup_is_a_standalone_restorable_file() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document().unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "snapshot content".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("snapshot.sqlite");
        s.backup_to(&path).unwrap();
        // Existing destinations are never overwritten.
        assert!(s.backup_to(&path).is_err());

        let restored = Store::open(&path).unwrap();
        let doc = restored.load_document(id).unwrap().unwrap();
        assert_eq!(doc.blocks[0].text, "snapshot content");
        // The title is derived from source on save, so the body is the title.
        assert_eq!(
            restored.list_documents().unwrap()[0].title,
            "snapshot content"
        );
        assert_eq!(restored.health().unwrap(), Health::Healthy);
    }

    #[test]
    fn unrelated_preferences_preserve_future_values_and_roll_back_together() {
        let s = Store::open_memory().unwrap();
        s.set_setting("settings.theme_mode", "future-mode").unwrap();
        s.set_setting("settings.future", "opaque").unwrap();
        let mut prefs = s.load_settings().unwrap();
        prefs.font_size = 22.0;
        s.save_settings(&prefs).unwrap();
        assert_eq!(
            s.get_setting("settings.theme_mode").unwrap().as_deref(),
            Some("future-mode")
        );
        assert_eq!(
            s.get_setting("settings.future").unwrap().as_deref(),
            Some("opaque")
        );
        s.conn().execute_batch("CREATE TRIGGER fail_font_size BEFORE INSERT ON settings
            WHEN NEW.key = 'settings.font_size' BEGIN SELECT RAISE(ABORT, 'failed preference'); END;").unwrap();
        prefs.theme_mode = ThemeMode::Dark;
        prefs.font_size = 24.0;
        assert!(s.save_settings(&prefs).is_err());
        assert_eq!(
            s.get_setting("settings.theme_mode").unwrap().as_deref(),
            Some("future-mode")
        );
        assert_eq!(s.load_settings().unwrap().font_size, 22.0);
    }

    #[test]
    fn font_size_fallback_does_not_overwrite_saved_choices() {
        let s = Store::open_memory().unwrap();
        for (stored, effective) in [
            (None, 16.),
            (Some("17.0"), 17.),
            (Some("NaN"), 16.),
            (Some("future"), 16.),
        ] {
            if let Some(raw) = stored {
                s.set_setting("settings.font_size", raw).unwrap();
            }
            let mut prefs = s.load_settings().unwrap();
            assert_eq!(prefs.font_size, effective);
            prefs.wide_page = !prefs.wide_page;
            s.save_settings(&prefs).unwrap();
            assert_eq!(
                s.get_setting("settings.font_size").unwrap().as_deref(),
                stored
            );
        }
    }

    #[test]
    fn line_height_defaults_preserve_explicit_workspace_choices() {
        let s = Store::open_memory().unwrap();
        assert_eq!(s.load_settings().unwrap().line_height, 1.5);
        for height in [1.7, 1.5, 1.4, 2.0] {
            let prefs = Settings {
                line_height: height,
                ..Settings::default()
            };
            s.save_settings(&prefs).unwrap();
            assert_eq!(s.load_settings().unwrap(), prefs);
        }
        s.set_setting("settings.line_height", "1.9").unwrap();
        let mut prefs = s.load_settings().unwrap();
        assert_eq!(prefs.line_height, 1.5);
        prefs.wide_page = true;
        s.save_settings(&prefs).unwrap();
        assert!(
            s.all_settings()
                .unwrap()
                .contains(&("settings.line_height".into(), "1.9".into()))
        );
    }

    #[test]
    fn settings_round_trip_and_survive_garbage() {
        let s = Store::open_memory().unwrap();
        assert_eq!(s.load_settings().unwrap(), Settings::default());

        let settings = Settings {
            theme_mode: ThemeMode::Dark,
            font_size: 21.0,
            ..Settings::default()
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
        let id = s.create_document().unwrap();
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
        let id = s.create_document().unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "持久化设计是本地优先架构的核心".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        for q in [
            "持久化",
            "设计",
            "持久化设计",
            "本地优先",
            "架构",
            "核心",
            "心",
        ] {
            assert_eq!(s.search(q).unwrap().len(), 1, "query {q:?} must match");
        }
        assert!(s.search("不存在的词").unwrap().is_empty());
    }

    #[test]
    fn prefix_search_matches_while_typing() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document().unwrap();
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
        let id = s.create_document().unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "ownership and borrowing".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        for q in [
            "\"",
            "(",
            ")",
            "*",
            "AND",
            "OR",
            "NOT",
            "-",
            "-ownership",
            "NEAR(ownership, borrowing)",
            "ownership OR",
            "col: value",
            "",
            "   ",
        ] {
            assert!(s.search(q).is_ok(), "hostile query {q:?} must not error");
        }
        assert!(!s.search("ownership borrowing").unwrap().is_empty());
    }
}
