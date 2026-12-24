//! Captures: the quick-capture inbox, and promotion into a full note.
//!
//! A capture is a fragment of text with a triage intent. Its lifecycle is
//! `inbox → archived | converted`, and like documents, the *content* and the
//! *lifecycle* never travel through the same call:
//!
//! - Promotion is one transaction: the new document, its blocks, its index
//!   entry, the capture's new status, and **removing the capture's own index
//!   entry**. Leaving that last step out made promoted text appear twice in
//!   search — once as the note and once as the fragment it came from.
//! - Archiving drops the capture from search, because "archived" means the user
//!   is done with it. A capture that keeps surfacing after being filed away is
//!   indistinguishable from one that was never triaged.

use rusqlite::{Connection, OptionalExtension, params};

use terse_editor::DocId;
use terse_editor::markdown;

use super::documents;
use crate::entity::{CaptureIntent, CaptureStatus};
use crate::error::{Result, StoreError};
use crate::search::IndexText;
use crate::{CaptureRow, codes};

/// Insert a capture and index it.
pub(crate) fn add(conn: &Connection, content: &str, intent: CaptureIntent) -> Result<i64> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO captures (content, kind, intent, status) VALUES (?1, 'text', ?2, 'inbox')",
        params![content, codes::capture_intent(&intent)],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO captures_fts (rowid, content) VALUES (?1, ?2)",
        params![id, IndexText::new(content).as_str()],
    )?;
    crate::blobs::sync_capture_refs(&tx, content)?;
    tx.commit()?;
    Ok(id)
}

/// All captures, newest first.
pub(crate) fn list(conn: &Connection) -> Result<Vec<CaptureRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, content, intent, status, created_at FROM captures
          ORDER BY created_at DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(CaptureRow {
            id: r.get(0)?,
            content: r.get(1)?,
            intent: codes::decode_capture_intent(r.get(2)?),
            status: codes::decode_capture_status(r.get::<_, String>(3)?),
            created_at: r.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Move a capture to a new lifecycle state, keeping the index in step.
///
/// `inbox` is searchable; everything else is not. The status is written and the
/// index adjusted in one transaction so the two cannot disagree.
pub(crate) fn set_status(conn: &Connection, id: i64, status: CaptureStatus) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if matches!(status, CaptureStatus::Converted | CaptureStatus::Unknown(_)) {
        return Err(StoreError::Conflict("invalid capture status transition"));
    }
    let changed = tx.execute(
        "UPDATE captures SET status = ?1 WHERE id = ?2
         AND status IN ('inbox','archived','linked') AND converted_document_id IS NULL",
        params![codes::capture_status(&status), id],
    )?;
    if changed == 0 {
        return if tx
            .prepare("SELECT 1 FROM captures WHERE id = ?1")?
            .exists([id])?
        {
            Err(StoreError::Conflict(
                "cannot change this capture's lifecycle",
            ))
        } else {
            Err(StoreError::NotFound)
        };
    }
    sync_index(&tx, id, status)?;
    tx.commit()?;
    Ok(())
}

/// Promote a capture into a new document and mark the capture converted.
///
/// The whole flow — document row, blocks, document index, capture status,
/// capture index removal — is one transaction, so a failure mid-way strands
/// nothing and a success never duplicates the text in search.
pub(crate) fn promote(conn: &Connection, capture_id: i64) -> Result<DocId> {
    let tx = conn.unchecked_transaction()?;
    let (content, status, previous): (String, String, Option<i64>) = tx
        .query_row(
            "SELECT content, status, converted_document_id FROM captures WHERE id = ?1",
            [capture_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    if let Some(id) = previous {
        // The document may have been purged. Never recreate it on replay.
        if !tx
            .prepare("SELECT 1 FROM documents WHERE id = ?1")?
            .exists([id])?
        {
            return Err(StoreError::Conflict("the promoted note has been deleted"));
        }
        return Ok(DocId(id));
    }
    if status != "inbox" {
        return Err(StoreError::Conflict(
            "only an inbox capture can be promoted",
        ));
    }

    tx.execute(
        "INSERT INTO documents (title, status, revision) VALUES ('', 'active', 1)",
        [],
    )?;
    let doc_id = DocId(tx.last_insert_rowid());

    let doc = markdown::from_source(doc_id, &content);
    documents::write_new_document(&tx, &doc)?;
    tx.execute(
        "UPDATE captures SET status = ?1, converted_document_id = ?3 WHERE id = ?2",
        params![
            codes::capture_status(&CaptureStatus::Converted),
            capture_id,
            doc_id.0
        ],
    )?;
    tx.execute(
        "DELETE FROM captures_fts WHERE rowid = ?1",
        params![capture_id],
    )?;
    tx.commit()?;
    Ok(doc_id)
}

/// Keep `captures_fts` in step with a capture's lifecycle.
fn sync_index(tx: &Connection, id: i64, status: CaptureStatus) -> Result<()> {
    match status {
        CaptureStatus::Inbox => {
            let content: String = tx.query_row(
                "SELECT content FROM captures WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO captures_fts (rowid, content) VALUES (?1, ?2)",
                params![id, IndexText::new(&content).as_str()],
            )?;
        }
        _ => {
            tx.execute("DELETE FROM captures_fts WHERE rowid = ?1", params![id])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn add_and_list_round_trip() {
        let s = Store::open_memory().unwrap();
        s.add_capture("an idea\nwith detail", CaptureIntent::NeedsReading)
            .unwrap();
        let caps = s.list_captures().unwrap();
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].content, "an idea\nwith detail");
        assert_eq!(caps[0].intent, CaptureIntent::NeedsReading);
        assert_eq!(caps[0].status, CaptureStatus::Inbox);
    }

    #[test]
    fn inbox_captures_are_searchable() {
        let s = Store::open_memory().unwrap();
        s.add_capture("uniquezzword here", CaptureIntent::JustSave)
            .unwrap();
        assert_eq!(s.search("uniquezzword").unwrap().len(), 1);
    }

    /// Archiving is how the user says "done with this": it must leave search.
    #[test]
    fn archiving_removes_a_capture_from_search() {
        let s = Store::open_memory().unwrap();
        let id = s
            .add_capture("archivedzzword", CaptureIntent::JustSave)
            .unwrap();
        s.set_capture_status(id, CaptureStatus::Archived).unwrap();
        assert!(s.search("archivedzzword").unwrap().is_empty());
        // The row itself is still there for the user to un-archive later.
        assert_eq!(s.list_captures().unwrap().len(), 1);
    }

    #[test]
    fn returning_a_capture_to_inbox_restores_search_visibility() {
        let s = Store::open_memory().unwrap();
        let id = s
            .add_capture("restorezzword", CaptureIntent::JustSave)
            .unwrap();
        s.set_capture_status(id, CaptureStatus::Archived).unwrap();
        assert!(s.search("restorezzword").unwrap().is_empty());
        s.set_capture_status(id, CaptureStatus::Inbox).unwrap();
        assert_eq!(s.search("restorezzword").unwrap().len(), 1);
    }

    #[test]
    fn setting_status_of_an_absent_capture_is_not_found() {
        let s = Store::open_memory().unwrap();
        assert!(matches!(
            s.set_capture_status(404, CaptureStatus::Archived),
            Err(StoreError::NotFound)
        ));
    }

    /// Promotion must not leave the text findable twice.
    #[test]
    fn promotion_yields_exactly_one_search_hit() {
        let s = Store::open_memory().unwrap();
        let id = s
            .add_capture("uniqueidea about storage", CaptureIntent::JustSave)
            .unwrap();
        let doc_id = s.capture_to_document(id).unwrap();

        let hits = s.search("uniqueidea").unwrap();
        assert_eq!(hits.len(), 1, "hits: {hits:?}");
        assert_eq!(hits[0].kind, crate::SearchKind::Document);
        assert_eq!(hits[0].id, doc_id.0);

        // The promoted note is a real note with the captured text as its title.
        let doc = s.load_document(doc_id).unwrap().unwrap();
        assert_eq!(doc.title(), "uniqueidea about storage");
        // And the capture is marked converted.
        assert_eq!(
            s.list_captures().unwrap()[0].status,
            CaptureStatus::Converted
        );
    }

    #[test]
    fn promotion_assigns_unique_block_ids() {
        let s = Store::open_memory().unwrap();
        let id = s
            .add_capture("first\n\nsecond\n\nthird", CaptureIntent::JustSave)
            .unwrap();
        let doc_id = s.capture_to_document(id).unwrap();
        let doc = s.load_document(doc_id).unwrap().unwrap();
        assert_eq!(doc.body_text(), "first\n\nsecond\n\nthird");
        assert_eq!(doc.len(), 5);
        let mut ids: Vec<u64> = doc.blocks.iter().map(|b| b.id.0).collect();
        let before = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), before, "promotion must not duplicate block ids");
    }

    #[test]
    fn promoting_an_absent_capture_is_not_found() {
        let s = Store::open_memory().unwrap();
        assert!(matches!(
            s.capture_to_document(404),
            Err(StoreError::NotFound)
        ));
    }
}
