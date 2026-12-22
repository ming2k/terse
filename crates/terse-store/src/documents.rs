//! Documents: creation, loading, saving, and the trash lifecycle.
//!
//! Two invariants live here, and both are enforced in SQL rather than by
//! convention:
//!
//! - **A save never resurrects a trashed note.** `save_document` updates the row
//!   only while `status = 'active'` and reports [`StoreError::Conflict`]
//!   otherwise. Without this, the autosave debounce could fire once after a note
//!   was trashed and silently put it back into the search index — invisible in
//!   the list, unfixable by restore.
//! - **The index follows the content, in the same transaction.** Every mutation
//!   that changes searchable text rewrites the FTS row inside its own
//!   transaction using an idempotent `INSERT OR REPLACE`, so re-running it is
//!   harmless and no code path can leave a stale or orphaned entry.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use terse_editor::{Block, BlockId, Doc, DocId};

use crate::error::{Result, StoreError};
use crate::search::IndexText;
use crate::{DocumentSummary, SaveOutcome};

/// Insert a document row and seed it with one empty paragraph.
pub(crate) fn create(conn: &Connection, title: &str) -> Result<DocId> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO documents (title, status, revision) VALUES (?1, 'active', 0)",
        params![title],
    )?;
    let id = DocId(tx.last_insert_rowid());
    // Seed one empty paragraph so `load` always returns a non-empty document and
    // the editor always has a caret target. Written directly rather than through
    // `save_in_tx`, whose revision guard exists for *later* writes.
    let doc = Doc::empty(id);
    write_blocks(&tx, &doc)?;
    write_document_index(&tx, id)?;
    tx.commit()?;
    Ok(id)
}

/// Persist a whole document: replace its block rows, bump its revision, refresh
/// its index entry — one transaction, so a partial write never lands.
///
/// Returns [`SaveOutcome::Unchanged`] when the stored revision is already at or
/// past this document's, which is how a stale in-memory buffer loses instead of
/// silently overwriting newer content.
pub(crate) fn save(conn: &Connection, doc: &Doc) -> Result<SaveOutcome> {
    let tx = conn.unchecked_transaction()?;
    let outcome = save_in_tx(&tx, doc)?;
    tx.commit()?;
    Ok(outcome)
}

/// The body of [`save`], runnable inside a caller-managed transaction so
/// multi-step flows stay atomic.
///
/// The revision guard is strict (`revision < ?2`): a buffer that has not
/// advanced past what the store already holds loses, which is what stops a stale
/// window from overwriting a newer one.
pub(crate) fn save_in_tx(tx: &Transaction, doc: &Doc) -> Result<SaveOutcome> {
    // Conditional on the row existing, being active, and not having moved on.
    // `status` is checked here rather than by the caller because the buffer is
    // authority for *content*, never for lifecycle.
    let changed = tx.execute(
        "UPDATE documents
            SET title = ?1, updated_at = CURRENT_TIMESTAMP, revision = ?2
          WHERE id = ?3 AND status = 'active' AND revision < ?2",
        params![doc.title(), doc.revision as i64, doc.id.0],
    )?;
    if changed == 0 {
        let state: Option<String> = tx
            .query_row(
                "SELECT status FROM documents WHERE id = ?1",
                params![doc.id.0],
                |r| r.get(0),
            )
            .optional()?;
        return match state.as_deref() {
            None => Err(StoreError::NotFound),
            Some("active") => Ok(SaveOutcome::Unchanged),
            Some(_) => Err(StoreError::Conflict(
                "refusing to save a note that is no longer active",
            )),
        };
    }

    write_blocks(tx, doc)?;
    write_document_index(tx, doc.id)?;
    Ok(SaveOutcome::Saved)
}

/// Write a freshly inserted document's blocks and index entry.
///
/// Separate from [`save_in_tx`] because that path guards on revision: a brand-new
/// row has no earlier state to be stale against, so promotion writes directly.
pub(crate) fn write_new_document(tx: &Transaction, doc: &Doc) -> Result<()> {
    tx.execute(
        "UPDATE documents SET title = ?1, revision = ?2 WHERE id = ?3",
        params![doc.title(), doc.revision as i64, doc.id.0],
    )?;
    write_blocks(tx, doc)?;
    write_document_index(tx, doc.id)?;
    Ok(())
}

/// Replace a document's block rows with `doc`'s, in order.
fn write_blocks(tx: &Transaction, doc: &Doc) -> Result<()> {
    tx.execute("DELETE FROM blocks WHERE document_id = ?1", params![doc.id.0])?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO blocks (id, document_id, ord, text, revision)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (ord, block) in doc.blocks.iter().enumerate() {
        insert.execute(params![
            block.id.0 as i64,
            doc.id.0,
            ord as i64,
            block.text,
            doc.revision as i64,
        ])?;
    }
    Ok(())
}

/// Rewrite one document's index row from the stored blocks.
///
/// Idempotent by construction (`INSERT OR REPLACE` on a rowid that mirrors
/// `documents.id`), which is what makes it safe to call from save, restore and
/// the repair path without knowing what came before.
pub(crate) fn write_document_index(tx: &Transaction, id: DocId) -> Result<()> {
    let title: String = tx
        .query_row(
            "SELECT title FROM documents WHERE id = ?1",
            params![id.0],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default();
    let body = body_text(tx, id)?;
    tx.execute(
        "INSERT OR REPLACE INTO documents_fts (rowid, title, body) VALUES (?1, ?2, ?3)",
        params![
            id.0,
            IndexText::new(&title).as_str(),
            IndexText::new(&body).as_str()
        ],
    )?;
    Ok(())
}

/// A document's body text: its blocks joined by newlines, in order.
fn body_text(conn: &Connection, id: DocId) -> Result<String> {
    let mut stmt = conn.prepare("SELECT text FROM blocks WHERE document_id = ?1 ORDER BY ord")?;
    let rows = stmt.query_map(params![id.0], |r| r.get::<_, String>(0))?;
    let mut out = String::new();
    for (i, row) in rows.enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&row?);
    }
    Ok(out)
}

/// Load a document, reconstructing blocks. `None` when no such document exists.
///
/// A trashed document still loads: it is the caller's job to decide whether a
/// trashed note may be shown, and hiding it here would make export and restore
/// impossible.
pub(crate) fn load(conn: &Connection, id: DocId) -> Result<Option<Doc>> {
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM documents WHERE id = ?1", params![id.0], |r| {
            r.get(0)
        })
        .optional()?;
    if exists.is_none() {
        return Ok(None);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT id, text, revision FROM blocks WHERE document_id = ?1 ORDER BY ord",
    )?;
    let mut rows = stmt.query(params![id.0])?;
    let mut blocks: Vec<Block> = Vec::new();
    let mut max_revision = 0i64;
    while let Some(row) = rows.next()? {
        let bid = row.get::<_, i64>(0)? as u64;
        let text: String = row.get(1)?;
        let rev: i64 = row.get(2)?;
        max_revision = max_revision.max(rev);
        blocks.push(Block::new(BlockId(bid), text));
    }
    if blocks.is_empty() {
        blocks.push(Block::new_paragraph(BlockId::FIRST));
    }
    let next_id = blocks
        .iter()
        .map(|b| b.id.next())
        .max()
        .unwrap_or(BlockId::FIRST);
    Ok(Some(Doc::from_parts(
        id,
        blocks,
        max_revision as u64,
        next_id,
    )))
}

/// Active document summaries, newest first.
pub(crate) fn list_active(conn: &Connection) -> Result<Vec<DocumentSummary>> {
    summaries(
        conn,
        "SELECT id, title, status, updated_at FROM documents
          WHERE status = 'active' ORDER BY updated_at DESC, id DESC",
    )
}

/// Trashed document summaries, most recently trashed first.
pub(crate) fn list_trashed(conn: &Connection) -> Result<Vec<DocumentSummary>> {
    summaries(
        conn,
        "SELECT id, title, status, updated_at FROM documents
          WHERE status = 'trashed' ORDER BY updated_at DESC, id DESC",
    )
}

fn summaries(conn: &Connection, sql: &str) -> Result<Vec<DocumentSummary>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(DocumentSummary {
            id: DocId(r.get(0)?),
            title: r.get(1)?,
            status: DocumentStatus::decode(r.get::<_, String>(2)?),
            updated_at: r.get(3)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Move a document to the trash: hidden from every list and from search.
///
/// Idempotent — trashing an already-trashed note succeeds without touching its
/// timestamp, so a double click cannot reorder the trash list.
pub(crate) fn trash(conn: &Connection, id: DocId) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE documents SET status = 'trashed', updated_at = CURRENT_TIMESTAMP
          WHERE id = ?1 AND status = 'active'",
        params![id.0],
    )?;
    if changed == 0 {
        let state: Option<String> = tx
            .query_row(
                "SELECT status FROM documents WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()?;
        return match state {
            None => Err(StoreError::NotFound),
            // Already trashed: nothing to do, and nothing to report as failure.
            Some(_) => Ok(()),
        };
    }
    tx.execute("DELETE FROM documents_fts WHERE rowid = ?1", params![id.0])?;
    tx.commit()?;
    Ok(())
}

/// Restore a trashed document: active again and searchable again.
pub(crate) fn restore(conn: &Connection, id: DocId) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE documents SET status = 'active', updated_at = CURRENT_TIMESTAMP
          WHERE id = ?1 AND status = 'trashed'",
        params![id.0],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    write_document_index(&tx, id)?;
    tx.commit()?;
    Ok(())
}

/// Permanently delete a *trashed* document and every dependent row.
///
/// The index row is deleted explicitly rather than relied upon to be gone: even
/// though trashing removes it, a repair or a legacy workspace could contain one,
/// and an orphaned index row makes search offer the user a note that no longer
/// exists.
pub(crate) fn delete_forever(conn: &Connection, id: DocId) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "DELETE FROM documents WHERE id = ?1 AND status = 'trashed'",
        params![id.0],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    tx.execute("DELETE FROM documents_fts WHERE rowid = ?1", params![id.0])?;
    tx.commit()?;
    Ok(())
}

/// A document's lifecycle state, decoded strictly.
///
/// Strict because the alternative is invisibility: an unknown status decoded to
/// a default would make the note appear in the wrong list (or neither). The
/// schema's `CHECK` prevents that state from being written; this type prevents
/// it from being invented on read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentStatus {
    Active,
    Trashed,
    /// A value this build does not recognise. Surfaced so a caller can complain
    /// instead of silently mis-filing the note.
    Unknown,
}

impl DocumentStatus {
    pub fn decode(raw: String) -> DocumentStatus {
        match raw.as_str() {
            "active" => DocumentStatus::Active,
            "trashed" => DocumentStatus::Trashed,
            _ => DocumentStatus::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    fn store_with_note(title: &str, body: &str) -> (Store, DocId) {
        let s = Store::open_memory().unwrap();
        let id = s.create_document(title).unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = body.into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();
        (s, id)
    }

    #[test]
    fn create_seeds_one_paragraph_and_is_loadable() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document("title").unwrap();
        let doc = s.load_document(id).unwrap().unwrap();
        assert_eq!(doc.len(), 1);
        assert_eq!(doc.blocks[0].text, "");
    }

    #[test]
    fn save_then_load_round_trips_source_verbatim() {
        let (s, id) = store_with_note("t", "## head\nnot a block");
        let doc = s.load_document(id).unwrap().unwrap();
        assert_eq!(doc.blocks[0].text, "## head\nnot a block");
    }

    /// The root-cause fix for "a trashed note comes back": the buffer may not
    /// write through a lifecycle decision it does not own.
    #[test]
    fn saving_a_trashed_document_is_refused() {
        let (s, id) = store_with_note("t", "keep me");
        s.trash_document(id).unwrap();

        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "resurrect".into();
        doc.revision += 1;
        assert!(matches!(
            s.save_document(&doc),
            Err(StoreError::Conflict(_))
        ));

        // Neither the list nor search has it.
        assert!(s.list_documents().unwrap().iter().all(|d| d.id != id));
        assert!(s.search("resurrect").unwrap().is_empty());
        // And restore still works — the row was never corrupted.
        s.restore_document(id).unwrap();
        assert!(s.list_documents().unwrap().iter().any(|d| d.id == id));
    }

    /// A second save of the same revision is a no-op, not a rewrite: the buffer
    /// is stale and must lose.
    #[test]
    fn stale_saves_are_reported_not_applied() {
        let (s, id) = store_with_note("t", "original");
        let mut doc = s.load_document(id).unwrap().unwrap();
        let same_revision = doc.revision;
        doc.blocks[0].text = "overwrite".into();
        assert_eq!(
            s.save_document(&doc).unwrap(),
            SaveOutcome::Unchanged,
            "revision {} is not newer than the stored one",
            same_revision
        );
        let reloaded = s.load_document(id).unwrap().unwrap();
        assert_eq!(reloaded.blocks[0].text, "original");
    }

    #[test]
    fn saving_an_absent_document_is_not_found() {
        let s = Store::open_memory().unwrap();
        let mut ghost = Doc::empty(DocId(999));
        ghost.blocks[0].text = "x".into();
        ghost.revision += 1;
        assert!(matches!(
            s.save_document(&ghost),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn trash_hides_from_list_and_search_and_restore_reverses_it() {
        let (s, id) = store_with_note("t", "uniquezqx");
        assert_eq!(s.search("uniquezqx").unwrap().len(), 1);

        s.trash_document(id).unwrap();
        assert!(s.search("uniquezqx").unwrap().is_empty());
        assert!(s.list_documents().unwrap().iter().all(|d| d.id != id));
        assert_eq!(s.list_trashed().unwrap().len(), 1);

        s.restore_document(id).unwrap();
        assert_eq!(s.search("uniquezqx").unwrap().len(), 1);
        assert!(s.list_trashed().unwrap().is_empty());
    }

    #[test]
    fn trashing_twice_is_idempotent() {
        let (s, id) = store_with_note("t", "x");
        s.trash_document(id).unwrap();
        let first = s.list_trashed().unwrap()[0].updated_at.clone();
        s.trash_document(id).unwrap();
        assert_eq!(s.list_trashed().unwrap()[0].updated_at, first);
    }

    #[test]
    fn restore_and_delete_require_the_trashed_state() {
        let (s, id) = store_with_note("t", "x");
        assert!(matches!(
            s.restore_document(id),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            s.delete_document_forever(id),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            s.delete_document_forever(DocId(9999)),
            Err(StoreError::NotFound)
        ));
    }

    /// Deleting forever must leave no index entry even if one existed (a legacy
    /// workspace, or a repair that ran against a trashed note).
    #[test]
    fn delete_forever_leaves_no_orphan_index_entry() {
        let (s, id) = store_with_note("t", "leakword");
        s.trash_document(id).unwrap();
        // Simulate the orphan this used to be able to create.
        s.conn()
            .execute(
                "INSERT OR REPLACE INTO documents_fts (rowid, title, body) VALUES (?1, 't', 'leakword')",
                params![id.0],
            )
            .unwrap();
        s.delete_document_forever(id).unwrap();

        assert!(s.search("leakword").unwrap().is_empty());
        let rows: i64 = s
            .conn()
            .query_row("SELECT count(*) FROM documents_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn titles_are_derived_from_source_on_save() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document("Untitled").unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "## Project plan".into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();

        let summary = s
            .list_documents()
            .unwrap()
            .into_iter()
            .find(|d| d.id == id)
            .unwrap();
        assert_eq!(summary.title, "Project plan");
    }

    #[test]
    fn unknown_status_decodes_to_unknown_rather_than_a_default() {
        assert_eq!(
            DocumentStatus::decode("active".into()),
            DocumentStatus::Active
        );
        assert_eq!(
            DocumentStatus::decode("trashed".into()),
            DocumentStatus::Trashed
        );
        assert_eq!(
            DocumentStatus::decode("wibble".into()),
            DocumentStatus::Unknown
        );
    }
}
