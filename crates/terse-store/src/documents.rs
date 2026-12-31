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

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use terse_editor::{Block, BlockId, Doc, DocId};

use crate::error::{Result, StoreError};
use crate::search::IndexText;
use crate::{DocumentSummary, SaveOutcome};

/// A new document always has one editable, empty source block.
pub(crate) fn create(conn: &Connection) -> Result<DocId> {
    let tx = conn.unchecked_transaction()?;
    let id = create_in_tx(&tx)?;
    tx.commit()?;
    Ok(id)
}

fn create_in_tx(tx: &Transaction) -> Result<DocId> {
    let id = tx.query_row(
        "INSERT INTO documents DEFAULT VALUES RETURNING id",
        [],
        |r| Ok(DocId(r.get(0)?)),
    )?;
    write_new_document(tx, &Doc::empty(id))?;
    Ok(id)
}

/// Reserve the writer before inspecting the current head and comparing content.
/// Another connection waits or returns Busy instead of reading a stale snapshot.
pub(crate) fn save(conn: &Connection, doc: &Doc, session_id: [u8; 16]) -> Result<SaveOutcome> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let outcome = save_in_tx(&tx, doc, session_id)?;
    tx.commit()?;
    Ok(outcome)
}

/// A save acknowledges the exact ordered blocks and allocator cursor. The
/// in-memory edit counter is unrelated to the store's version sequence.
fn save_in_tx(tx: &Transaction, doc: &Doc, session_id: [u8; 16]) -> Result<SaveOutcome> {
    let head = read_head(tx, doc.id)?.ok_or(StoreError::NotFound)?;
    if !doc.belongs_to(session_id) {
        return Err(StoreError::Conflict(
            "this draft was not loaded from the target note in this workspace session",
        ));
    }
    if head.status != DocumentStatus::Active {
        return Err(StoreError::Conflict(
            "refusing to save a note that is no longer active",
        ));
    }
    validate_blocks(doc)?;

    // An acknowledgement may have been lost after COMMIT. Accept that retry
    // only at the immediate successor and only for an identical payload. A
    // trash/restore cycle advances twice and invalidates even a matching draft.
    if head.version != doc.base_version && Some(head.version) != doc.base_version.checked_add(1) {
        return Err(StoreError::Conflict("note has changed since it was loaded"));
    }
    let previous = read_blocks(tx, doc.id)?;
    if head.next_id == doc.next_block_id() && previous == doc.blocks {
        return Ok(SaveOutcome::Unchanged {
            version: head.version,
        });
    }
    if head.version != doc.base_version {
        return Err(StoreError::Conflict("note has changed since it was loaded"));
    }
    if doc.next_block_id() < head.next_id {
        return Err(StoreError::Conflict("block id allocator moved backwards"));
    }
    if head.version >= i64::MAX as u64 {
        return Err(StoreError::Conflict("document version exhausted"));
    }

    let changed = tx.execute(
        "UPDATE documents SET updated_at = CURRENT_TIMESTAMP,
                revision = revision + 1, next_block_id = ?1
          WHERE id = ?2 AND status = 'active' AND revision = ?3",
        params![doc.next_block_id().0, doc.id.0, doc.base_version],
    )?;
    if changed != 1 {
        return Err(StoreError::Conflict("document changed during save"));
    }
    let version = head.version + 1;
    write_content(tx, doc, version, &previous)?;
    Ok(SaveOutcome::Saved { version })
}

/// The caller just inserted the active row, e.g. during capture promotion.
pub(crate) fn write_new_document(tx: &Transaction, doc: &Doc) -> Result<()> {
    validate_blocks(doc)?;
    let version: u64 = tx.query_row(
        "UPDATE documents SET next_block_id = ?1 WHERE id = ?2 RETURNING revision",
        params![doc.next_block_id().0, doc.id.0],
        |row| row.get(0),
    )?;
    write_content(tx, doc, version, &[])
}

fn validate_blocks(doc: &Doc) -> Result<()> {
    let next = doc.next_block_id();
    if doc.is_empty()
        || next.0 > i64::MAX as u64
        || doc
            .blocks
            .iter()
            .any(|b| b.id == BlockId::ROOT || b.id >= next)
    {
        return Err(StoreError::Conflict(
            "invalid block ids or missing source blocks",
        ));
    }
    Ok(())
}

/// Update only changed rows for text edits. Structural edits rebuild the
/// ordered list, avoiding any transient collision on (document_id, ord).
/// Each block's revision identifies the document commit that last wrote it.
fn write_content(tx: &Transaction, doc: &Doc, version: u64, previous: &[Block]) -> Result<()> {
    if previous
        .iter()
        .map(|b| b.id)
        .eq(doc.blocks.iter().map(|b| b.id))
    {
        let mut update = tx.prepare_cached(
            "UPDATE blocks SET text = ?1, revision = ?2 WHERE document_id = ?3 AND id = ?4",
        )?;
        for (before, after) in previous.iter().zip(&doc.blocks) {
            if before.text != after.text
                && update.execute(params![after.text, version, doc.id.0, after.id.0])? != 1
            {
                return Err(StoreError::Conflict("block changed during save"));
            }
        }
    } else {
        replace_blocks(tx, doc, version, previous.len())?;
    }
    write_projection(tx, doc, true)?;
    crate::blobs::sync_document_refs(tx, doc.id, doc)
}

fn replace_blocks(tx: &Transaction, doc: &Doc, version: u64, previous_count: usize) -> Result<()> {
    let removed = tx.execute(
        "DELETE FROM blocks WHERE document_id = ?1",
        params![doc.id.0],
    )?;
    if removed != previous_count {
        return Err(StoreError::Conflict("block count changed during save"));
    }
    let mut insert = tx.prepare_cached(
        "INSERT INTO blocks (id, document_id, ord, text, revision)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (ord, block) in doc.blocks.iter().enumerate() {
        if insert.execute(params![block.id.0, doc.id.0, ord, block.text, version])? != 1 {
            return Err(StoreError::Conflict("block was not inserted during save"));
        }
    }
    Ok(())
}

/// Shared by the incremental writer and the full rebuild. The persisted title
/// is itself derived, so reindexing also repairs stale summary rows.
fn write_projection(conn: &Connection, doc: &Doc, active: bool) -> Result<()> {
    let title = doc.title();
    conn.execute(
        "UPDATE documents SET title = ?1 WHERE id = ?2 AND title <> ?1",
        params![title, doc.id.0],
    )?;
    if active {
        conn.execute(
            "INSERT OR REPLACE INTO documents_fts (rowid, title, body) VALUES (?1, ?2, ?3)",
            params![
                doc.id.0,
                IndexText::new(&title).as_str(),
                IndexText::new(&doc.body_text()).as_str()
            ],
        )?;
    } else {
        conn.execute("DELETE FROM documents_fts WHERE rowid = ?1", [doc.id.0])?;
    }
    Ok(())
}

/// Restore and migration share the same projection as ordinary saves.
pub(crate) fn write_document_index(conn: &Connection, id: DocId) -> Result<()> {
    let active: bool = conn.query_row(
        "SELECT status = 'active' FROM documents WHERE id = ?1",
        [id.0],
        |r| r.get(0),
    )?;
    let blocks = read_blocks(conn, id)?;
    let next = blocks
        .iter()
        .map(|b| b.id.next())
        .max()
        .unwrap_or(BlockId::FIRST);
    let doc = Doc::from_parts(id, blocks, 0, next);
    write_projection(conn, &doc, active)
}

/// Deep verification checks payloads as well as membership. A valid FTS5
/// b-tree may still index stale material after a failed external import.
pub(crate) fn projections_match(conn: &Connection) -> Result<bool> {
    let mut query = conn.prepare(
        "SELECT d.id, d.title, d.status, f.title, f.body, d.next_block_id FROM documents d
         LEFT JOIN documents_fts f ON f.rowid=d.id",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id = DocId(row.get(0)?);
        let blocks = read_blocks(conn, id)?;
        let doc = Doc::from_parts(id, blocks, 0, BlockId(row.get(5)?));
        let title = doc.title();
        if row.get::<_, String>(1)? != title {
            return Ok(false);
        }
        if row.get::<_, String>(2)? == "active"
            && (row.get::<_, String>(3)? != IndexText::new(&title).as_str()
                || row.get::<_, String>(4)? != IndexText::new(&doc.body_text()).as_str())
        {
            return Ok(false);
        }
    }
    let mut captures = conn.prepare(
        "SELECT c.content,f.content FROM captures c JOIN captures_fts f ON f.rowid=c.id",
    )?;
    let mut rows = captures.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)? != IndexText::new(&row.get::<_, String>(0)?).as_str() {
            return Ok(false);
        }
    }
    Ok(true)
}

struct Head {
    status: DocumentStatus,
    version: u64,
    next_id: BlockId,
}

fn read_head(conn: &Connection, id: DocId) -> Result<Option<Head>> {
    Ok(conn
        .query_row(
            "SELECT status, revision, next_block_id FROM documents WHERE id = ?1",
            [id.0],
            |row| {
                Ok(Head {
                    status: DocumentStatus::decode(row.get(0)?),
                    version: row.get(1)?,
                    next_id: BlockId(row.get(2)?),
                })
            },
        )
        .optional()?)
}

fn read_blocks(conn: &Connection, id: DocId) -> Result<Vec<Block>> {
    let mut stmt =
        conn.prepare_cached("SELECT id, text FROM blocks WHERE document_id = ?1 ORDER BY ord")?;
    let rows = stmt.query_map([id.0], |row| {
        Ok(Block::new(BlockId(row.get(0)?), row.get::<_, String>(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Read the document head and its blocks from a single snapshot. A trashed
/// document still loads for inspection or export. Its next edit cannot commit.
pub(crate) fn load(conn: &Connection, id: DocId, session_id: [u8; 16]) -> Result<Option<Doc>> {
    let tx = conn.unchecked_transaction()?;
    let doc = load_in_tx(&tx, id, session_id)?;
    tx.commit()?;
    Ok(doc)
}

fn load_in_tx(tx: &Transaction, id: DocId, session_id: [u8; 16]) -> Result<Option<Doc>> {
    let Some(head) = read_head(tx, id)? else {
        return Ok(None);
    };
    let blocks = read_blocks(tx, id)?;
    let doc = match head.status {
        DocumentStatus::Active => {
            Doc::from_loaded(id, blocks, head.version, head.next_id, session_id)
        }
        DocumentStatus::Trashed => {
            // Restore advances the version by one. A snapshot taken in trash
            // must not qualify as a lost-receipt retry against that successor.
            let mut doc = Doc::from_parts(id, blocks, 0, head.next_id);
            doc.mark_persisted(head.version);
            doc
        }
        DocumentStatus::Unknown => return Err(StoreError::Conflict("unknown document status")),
    };
    validate_blocks(&doc)?;
    Ok(Some(doc))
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
    trash_in_tx(&tx, id)?;
    tx.commit()?;
    Ok(())
}

/// Save pending edits on the open note, move it to trash, and load the next
/// active note if one exists. Returns `Ok(None)` when no active note remains
/// instead of synthesizing a blank document. Any failure while saving,
/// trashing, or loading an existing replacement rolls back the transaction.
pub(crate) fn trash_open(
    conn: &Connection,
    doc: &Doc,
    session_id: [u8; 16],
) -> Result<Option<Doc>> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    save_in_tx(&tx, doc, session_id)?;
    trash_in_tx(&tx, doc.id)?;
    let next = tx
        .query_row(
            "SELECT id FROM documents WHERE status = 'active'
          ORDER BY updated_at DESC, id DESC LIMIT 1",
            [],
            |r| Ok(DocId(r.get(0)?)),
        )
        .optional()?;
    let replacement = match next {
        Some(id) => Some(load_in_tx(&tx, id, session_id)?.ok_or(StoreError::NotFound)?),
        None => None,
    };
    tx.commit()?;
    Ok(replacement)
}

fn trash_in_tx(tx: &Transaction, id: DocId) -> Result<()> {
    let changed = tx.execute(
        "UPDATE documents SET status = 'trashed', updated_at = CURRENT_TIMESTAMP, revision = revision + 1
          WHERE id = ?1 AND status = 'active' AND revision < ?2",
        params![id.0, i64::MAX],
    )?;
    if changed == 0 {
        let state: Option<String> = tx
            .query_row(
                "SELECT status FROM documents WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()?;
        return match state.as_deref() {
            None => Err(StoreError::NotFound),
            // Already trashed: nothing to do, and nothing to report as failure.
            Some("trashed") => Ok(()),
            Some(_) => Err(StoreError::Conflict("could not advance document lifecycle")),
        };
    }
    tx.execute("DELETE FROM documents_fts WHERE rowid = ?1", params![id.0])?;
    Ok(())
}

/// Restore a trashed document: active again and searchable again.
pub(crate) fn restore(conn: &Connection, id: DocId) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE documents SET status = 'active', updated_at = CURRENT_TIMESTAMP, revision = revision + 1
          WHERE id = ?1 AND status = 'trashed' AND revision < ?2",
        params![id.0, i64::MAX],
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
    let old_refs = crate::blobs::document_ref_strings(&tx, id)?;
    let changed = tx.execute(
        "DELETE FROM documents WHERE id = ?1 AND status = 'trashed'",
        params![id.0],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    tx.execute("DELETE FROM documents_fts WHERE rowid = ?1", params![id.0])?;
    crate::blobs::mark_unreferenced_if_unused(&tx, &old_refs)?;
    tx.commit()?;
    Ok(())
}

/// Permanently delete every *trashed* document and all dependent rows in a
/// single atomic transaction. Active documents remain untouched.
pub(crate) fn empty_trash(conn: &Connection) -> Result<usize> {
    let tx = conn.unchecked_transaction()?;
    let old_refs = crate::blobs::trashed_document_ref_strings(&tx)?;
    tx.execute(
        "DELETE FROM documents_fts WHERE rowid IN (SELECT id FROM documents WHERE status = 'trashed')",
        [],
    )?;
    let changed = tx.execute("DELETE FROM documents WHERE status = 'trashed'", [])?;
    crate::blobs::mark_unreferenced_if_unused(&tx, &old_refs)?;
    tx.commit()?;
    Ok(changed)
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

    fn store_with_note(body: &str) -> (Store, DocId) {
        let s = Store::open_memory().unwrap();
        let id = s.create_document().unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = body.into();
        doc.revision += 1;
        s.save_document(&doc).unwrap();
        (s, id)
    }

    #[test]
    fn create_seeds_one_paragraph_and_is_loadable() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document().unwrap();
        let doc = s.load_document(id).unwrap().unwrap();
        assert_eq!(doc.len(), 1);
        assert_eq!(doc.blocks[0].text, "");
    }

    #[test]
    fn save_then_load_round_trips_source_verbatim() {
        let (s, id) = store_with_note("## head\nnot a block");
        let doc = s.load_document(id).unwrap().unwrap();
        assert_eq!(doc.blocks[0].text, "## head\nnot a block");
    }

    /// The root-cause fix for "a trashed note comes back": the buffer may not
    /// write through a lifecycle decision it does not own.
    #[test]
    fn saving_a_trashed_document_is_refused() {
        let (s, id) = store_with_note("keep me");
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

    #[test]
    fn edits_compare_the_loaded_head_and_ack_only_the_exact_retry() {
        let (s, id) = store_with_note("original");
        let mut a = s.load_document(id).unwrap().unwrap();
        let mut b = a.clone();
        let v = a.base_version;
        assert_eq!(
            s.save_document(&a).unwrap(),
            SaveOutcome::Unchanged { version: v }
        );
        a.blocks[0].text = "A".into();
        let version = v + 1;
        assert_eq!(s.save_document(&a).unwrap(), SaveOutcome::Saved { version });
        assert_eq!(
            s.save_document(&a).unwrap(),
            SaveOutcome::Unchanged { version }
        );
        b.blocks[0].text = "B".into();
        for edits in [a.revision, a.revision + 10] {
            b.revision = edits;
            assert!(matches!(s.save_document(&b), Err(StoreError::Conflict(_))));
        }
        b.blocks[0].text = "A".into();
        b.reserve_id();
        assert!(matches!(s.save_document(&b), Err(StoreError::Conflict(_))));
        assert_eq!(s.load_document(id).unwrap().unwrap().blocks[0].text, "A");
        a.mark_persisted(version);
        a.blocks[0].text = "A2".into();
        assert_eq!(
            s.save_document(&a).unwrap(),
            SaveOutcome::Saved {
                version: version + 1
            }
        );
    }

    #[test]
    fn draft_cannot_be_redirected_to_a_different_workspace_or_note() {
        let (a, id) = store_with_note("first");
        let (b, other_id) = store_with_note("second");
        assert_eq!(other_id, id);
        let mut doc = a.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "unsaved".into();
        assert!(matches!(
            b.save_document(&doc),
            Err(StoreError::Conflict(_))
        ));
        assert_eq!(
            b.load_document(other_id).unwrap().unwrap().body_text(),
            "second"
        );
        let other = a.create_document().unwrap();
        doc.id = other;
        doc.base_version = 0;
        assert!(matches!(
            a.save_document(&doc),
            Err(StoreError::Conflict(_))
        ));
        assert!(matches!(
            a.save_document(&Doc::empty(other)),
            Err(StoreError::Conflict(_))
        ));
        assert!(
            a.load_document(other)
                .unwrap()
                .unwrap()
                .body_text()
                .is_empty()
        );
    }

    #[test]
    fn a_reopened_workspace_rejects_the_previous_sessions_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sqlite");
        let store = Store::create(&path).unwrap();
        let id = store.create_document().unwrap();
        let mut draft = store.load_document(id).unwrap().unwrap();
        draft.blocks[0].text = "from previous session".into();
        drop(store);
        let reopened = Store::open_existing(&path).unwrap();
        assert!(matches!(
            reopened.save_document(&draft),
            Err(StoreError::Conflict(_))
        ));
        assert_eq!(reopened.load_document(id).unwrap().unwrap().body_text(), "");
    }

    #[test]
    fn text_edits_update_only_changed_blocks_and_keep_projections_current() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document().unwrap();
        let mut doc = s.load_document(id).unwrap().unwrap();
        doc.blocks[0].text = "unchanged".into();
        doc.alloc();
        doc.blocks[1].text = "# previous".into();
        doc.alloc();
        let first = s.save_document(&doc).unwrap().version();
        doc.mark_persisted(first);
        doc.blocks[1].text = "# replacement".into();
        let second = s.save_document(&doc).unwrap().version();
        assert_eq!(second, first + 1);
        let versions = s
            .conn()
            .prepare("SELECT revision FROM blocks WHERE document_id = ?1 ORDER BY ord")
            .unwrap()
            .query_map([id.0], |r| r.get::<_, u64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(versions, [first, second, first]);
        assert_eq!(s.list_documents().unwrap()[0].title, "replacement");
        assert!(s.search("previous").unwrap().is_empty());
        assert_eq!(s.search("replacement").unwrap().len(), 1);
        doc.mark_persisted(second);
        doc.swap(0, 1);
        s.save_document(&doc).unwrap();
        assert_eq!(s.load_document(id).unwrap().unwrap().blocks, doc.blocks);
    }

    #[test]
    fn failed_reference_update_rolls_back_incremental_source_and_index() {
        let (s, id) = store_with_note("before");
        let mut doc = s.load_document(id).unwrap().unwrap();
        let hash = s.put_blob(b"test", "text/plain", None).unwrap().hash;
        doc.blocks[0].text = format!("# after ![asset]({})", hash.uri());
        s.conn()
            .execute_batch(
                "CREATE TRIGGER fail_reference BEFORE INSERT ON document_blobs
             BEGIN SELECT RAISE(ABORT, 'injected projection failure'); END;",
            )
            .unwrap();
        assert!(s.save_document(&doc).is_err());
        let loaded = s.load_document(id).unwrap().unwrap();
        assert_eq!(loaded.body_text(), "before");
        assert_eq!(loaded.base_version, doc.base_version);
        assert_eq!(s.list_documents().unwrap()[0].title, "before");
        assert_eq!(s.search("before").unwrap().len(), 1);
        assert!(s.search("after").unwrap().is_empty());
        assert!(s.document_blobs(id).unwrap().is_empty());
        s.conn()
            .execute_batch("DROP TRIGGER fail_reference")
            .unwrap();
        s.save_document(&doc).unwrap();
        assert_eq!(s.document_blobs(id).unwrap(), [hash]);
    }

    #[test]
    fn trash_and_restore_invalidate_previously_loaded_drafts() {
        let (s, id) = store_with_note("old");
        let mut stale = s.load_document(id).unwrap().unwrap();
        s.trash_document(id).unwrap();
        let preview = s.load_document(id).unwrap().unwrap();
        assert_eq!(preview.body_text(), "old");
        assert!(s.load_active_document(id).unwrap().is_none());
        s.restore_document(id).unwrap();
        assert!(matches!(
            s.save_document(&preview),
            Err(StoreError::Conflict(_))
        ));
        assert!(matches!(
            s.trash_open_document(&preview),
            Err(StoreError::Conflict(_))
        ));
        let restored = s.load_document(id).unwrap().unwrap();
        assert_eq!(restored.base_version, stale.base_version + 2);
        assert!(matches!(
            s.save_document(&stale),
            Err(StoreError::Conflict(_))
        ));
        stale.blocks[0].text = "stale".into();
        assert!(matches!(
            s.save_document(&stale),
            Err(StoreError::Conflict(_))
        ));
    }

    #[test]
    fn skipped_structural_writes_never_receive_a_commit_receipt() {
        let (store, id) = store_with_note("original");
        let mut draft = store.load_document(id).unwrap().unwrap();
        draft.alloc();
        draft.blocks[1].text = "additional".into();
        store
            .conn()
            .execute_batch(
                "CREATE TRIGGER skip_insert BEFORE INSERT ON blocks WHEN NEW.ord = 1
             BEGIN SELECT RAISE(IGNORE); END;",
            )
            .unwrap();
        assert!(store.save_document(&draft).is_err());
        let actual = store.load_document(id).unwrap().unwrap();
        assert_eq!(actual.base_version, draft.base_version);
        assert_eq!(actual.body_text(), "original");
        assert!(store.search_documents("additional").unwrap().is_empty());

        store
            .conn()
            .execute_batch("DROP TRIGGER skip_insert")
            .unwrap();
        let version = store.save_document(&draft).unwrap().version();
        draft.mark_persisted(version);
        draft.blocks.pop();
        store
            .conn()
            .execute_batch(
                "CREATE TRIGGER skip_delete BEFORE DELETE ON blocks WHEN OLD.ord = 1
             BEGIN SELECT RAISE(IGNORE); END;",
            )
            .unwrap();
        assert!(store.save_document(&draft).is_err());
        let actual = store.load_document(id).unwrap().unwrap();
        assert_eq!(actual.base_version, version);
        assert_eq!(actual.body_text(), "original\nadditional");
        assert_eq!(store.search_documents("additional").unwrap().len(), 1);
    }

    #[test]
    fn deleting_the_last_allocated_block_does_not_recycle_its_id() {
        let (s, id) = store_with_note("keep");
        let mut draft = s.load_document(id).unwrap().unwrap();
        let removed = draft.alloc();
        s.save_document(&draft).unwrap();
        let mut draft = s.load_document(id).unwrap().unwrap();
        draft.remove_id(removed).unwrap();
        s.save_document(&draft).unwrap();
        let mut loaded = s.load_document(id).unwrap().unwrap();
        assert!(loaded.reserve_id() > removed);
    }

    #[test]
    fn rebuilding_repairs_titles_even_when_trashed() {
        let (s, id) = store_with_note("## Heading");
        s.trash_document(id).unwrap();
        s.conn()
            .execute("UPDATE documents SET title = 'stale'", [])
            .unwrap();
        s.reindex().unwrap();
        assert_eq!(s.list_trashed().unwrap()[0].title, "Heading");
        assert!(s.search("Heading").unwrap().is_empty());
    }

    #[test]
    fn saving_an_absent_document_is_not_found() {
        let s = Store::open_memory().unwrap();
        let mut ghost = Doc::empty(DocId(999));
        ghost.blocks[0].text = "x".into();
        ghost.revision += 1;
        assert!(matches!(s.save_document(&ghost), Err(StoreError::NotFound)));
    }

    #[test]
    fn trash_hides_from_list_and_search_and_restore_reverses_it() {
        let (s, id) = store_with_note("uniquezqx");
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
    fn trashing_last_open_note_saves_edits_and_returns_none() {
        let (s, id) = store_with_note("initial");
        let mut draft = s.load_active_document(id).unwrap().unwrap();
        let version = draft.base_version;
        draft.blocks[0].text = "final edit before trash".into();

        let replacement = s.trash_open_document(&draft).unwrap();
        assert!(replacement.is_none());
        assert!(s.list_documents().unwrap().is_empty());
        assert!(s.search_documents("final").unwrap().is_empty());

        let trashed = s.list_trashed().unwrap();
        assert_eq!(trashed.len(), 1);
        assert_eq!(trashed[0].id, id);
        let stored = s.load_document(id).unwrap().unwrap();
        assert_eq!(stored.body_text(), "final edit before trash");
        assert_eq!(stored.base_version, version + 2);
    }

    #[test]
    fn trashing_open_note_with_neighbor_returns_next_active_note() {
        let (s, first) = store_with_note("first");
        let second = s.create_document().unwrap();
        let mut second_doc = s.load_active_document(second).unwrap().unwrap();
        second_doc.blocks[0].text = "second".into();
        let v = s.save_document(&second_doc).unwrap().version();
        second_doc.mark_persisted(v);

        let replacement = s
            .trash_open_document(&second_doc)
            .unwrap()
            .expect("remaining active neighbor should be loaded");
        assert_eq!(replacement.id, first);
        assert_eq!(replacement.body_text(), "first");
        assert_eq!(s.list_documents().unwrap().len(), 1);
        assert_eq!(s.list_trashed().unwrap()[0].id, second);
    }

    #[test]
    fn replacement_must_be_loadable_before_trashing_the_open_note() {
        let (s, original) = store_with_note("original");
        let draft = s.load_document(original).unwrap().unwrap();
        let neighbor = s.create_document().unwrap();
        // A missing block cannot be replaced with a fabricated empty note.
        s.conn()
            .execute("DELETE FROM blocks WHERE document_id = ?1", [neighbor.0])
            .unwrap();
        assert!(s.trash_open_document(&draft).is_err());
        assert!(s.list_trashed().unwrap().is_empty());
        assert_eq!(s.search_documents("original").unwrap().len(), 1);
        let active = s.load_document(original).unwrap().unwrap();
        assert_eq!(active.base_version, draft.base_version);
    }

    #[test]
    fn trashing_twice_is_idempotent() {
        let (s, id) = store_with_note("x");
        s.trash_document(id).unwrap();
        let first = s.list_trashed().unwrap()[0].updated_at.clone();
        s.trash_document(id).unwrap();
        assert_eq!(s.list_trashed().unwrap()[0].updated_at, first);
    }

    #[test]
    fn restore_and_delete_require_the_trashed_state() {
        let (s, id) = store_with_note("x");
        assert!(matches!(s.restore_document(id), Err(StoreError::NotFound)));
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
        let (s, id) = store_with_note("leakword");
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
    fn empty_trash_deletes_only_trashed_documents_and_orphan_index_entries() {
        let (s, active_id) = store_with_note("keep active note");
        let trashed_a = s.create_document().unwrap();
        let mut doc_a = s.load_document(trashed_a).unwrap().unwrap();
        doc_a.blocks[0].text = "discard alpha".into();
        doc_a.revision += 1;
        s.save_document(&doc_a).unwrap();

        let trashed_b = s.create_document().unwrap();
        let mut doc_b = s.load_document(trashed_b).unwrap().unwrap();
        doc_b.blocks[0].text = "discard beta".into();
        doc_b.revision += 1;
        s.save_document(&doc_b).unwrap();

        assert_eq!(s.empty_trash().unwrap(), 0);

        s.trash_document(trashed_a).unwrap();
        s.trash_document(trashed_b).unwrap();
        // Simulate an orphan FTS entry for one of the trashed notes.
        s.conn()
            .execute(
                "INSERT OR REPLACE INTO documents_fts (rowid, title, body) VALUES (?1, 't', 'discard alpha')",
                params![trashed_a.0],
            )
            .unwrap();

        assert_eq!(s.empty_trash().unwrap(), 2);
        assert!(s.list_trashed().unwrap().is_empty());
        assert_eq!(s.list_documents().unwrap().len(), 1);
        assert_eq!(s.list_documents().unwrap()[0].id, active_id);
        assert!(s.load_document(trashed_a).unwrap().is_none());
        assert!(s.load_document(trashed_b).unwrap().is_none());
        assert!(s.search("discard").unwrap().is_empty());
        assert_eq!(s.search("active").unwrap().len(), 1);
        assert_eq!(s.empty_trash().unwrap(), 0);
    }

    #[test]
    fn titles_are_derived_from_source_on_save() {
        let s = Store::open_memory().unwrap();
        let id = s.create_document().unwrap();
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
