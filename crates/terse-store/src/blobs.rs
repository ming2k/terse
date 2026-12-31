//! Content-addressed media in the workspace database.
//!
//! Metadata and payload commit together. A document's Markdown is authoritative
//! for its references. Explicit collection reconstructs reachability from source
//! in the deletion transaction so a stale index cannot destroy live bytes.
//! Backups carry their own payload rows and need no retention coordination.

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};
use terse_editor::{Doc, DocId};

use crate::Store;
use crate::error::{Result, StoreError};

/// URI scheme embedded in Markdown source to address a managed workspace blob.
pub const BLOB_URI_SCHEME: &str = "blob://";

/// Recovery window for detached media or pastes abandoned before a save.
pub const DEFAULT_GC_GRACE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Lowercase 64-character hex SHA-256 content digest.
///
/// Validated at construction so an invalid or path-traversing string can never
/// reach the filesystem layer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlobHash(String);

impl BlobHash {
    /// Compute the SHA-256 content hash of `bytes`.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Parse a 64-character lowercase hexadecimal SHA-256 string.
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() != 64 {
            return None;
        }
        if !raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        Some(Self(raw.to_string()))
    }

    /// Parse a `blob://<64-hex>` URI.
    pub fn from_uri(uri: &str) -> Option<Self> {
        uri.strip_prefix(BLOB_URI_SCHEME).and_then(Self::parse)
    }

    /// The raw 64-character lowercase hex string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The canonical `blob://<hash>` URI for embedding in Markdown.
    pub fn uri(&self) -> String {
        format!("{BLOB_URI_SCHEME}{}", self.0)
    }
}

impl AsRef<str> for BlobHash {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Authoritative metadata for a managed blob stored in the `blobs` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobMeta {
    pub hash: BlobHash,
    pub mime: String,
    pub byte_len: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub created_at: String,
    /// UTC timestamp when the blob's reference count dropped to zero (or when
    /// it was ingested before being attached to a saved document). `None` while
    /// at least one document references it.
    pub unreferenced_at: Option<String>,
}

/// Aggregate storage statistics for managed blobs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobStats {
    pub total_blobs: usize,
    pub total_bytes: u64,
    pub referenced_blobs: usize,
    pub unreferenced_blobs: usize,
    pub unreferenced_bytes: u64,
}

/// Outcome of a [`crate::Store::gc_blobs`] maintenance pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobGcReport {
    /// Verified, unrotated recovery image for a destructive file-backed pass.
    pub recovery_image: Option<PathBuf>,
    /// Metadata and payload pairs removed in one transaction.
    pub reaped_blobs: usize,
    /// Logical bytes removed. SQLite can reuse these pages on later writes.
    pub reaped_bytes: u64,
    /// Detached blobs whose grace period has not elapsed.
    pub skipped_in_grace: usize,
}

impl BlobGcReport {
    pub fn did_work(&self) -> bool {
        self.reaped_blobs > 0
    }
}

/// Media integrity is independent from SQLite page integrity. Unknown URIs
/// imported from another workspace are reported without blocking note saves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobVerification {
    pub checked: usize,
    pub missing: Vec<BlobHash>,
    pub corrupt: Vec<BlobHash>,
    pub orphan_payloads: Vec<BlobHash>,
    pub dangling_refs: Vec<(DocId, BlobHash)>,
    pub dangling_capture_refs: Vec<(i64, BlobHash)>,
    /// Number of missing or extraneous rows in the derived document index.
    pub reference_mismatches: usize,
}

impl BlobVerification {
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty()
            && self.corrupt.is_empty()
            && self.orphan_payloads.is_empty()
            && self.dangling_refs.is_empty()
            && self.dangling_capture_refs.is_empty()
            && self.reference_mismatches == 0
    }
}

/// Find complete blob URIs in source order. The same boundaries govern
/// retention, integrity audits and rewriting links for portable exports.
pub fn blob_ref_ranges(
    text: &str,
) -> impl Iterator<Item = (std::ops::Range<usize>, BlobHash)> + '_ {
    text.match_indices(BLOB_URI_SCHEME)
        .filter_map(move |(start, scheme)| {
            let bytes = text.as_bytes();
            if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
                return None;
            }
            let hash_start = start + scheme.len();
            let end = hash_start + 64;
            if bytes.get(end).is_some_and(u8::is_ascii_hexdigit) {
                return None;
            }
            // In a partially typed URI, end may split a UTF-8 code point.
            let hash = BlobHash::parse(text.get(hash_start..end)?)?;
            Some((start..end, hash))
        })
}

/// Include raw source references even inside quotes or incomplete links.
pub fn extract_blob_refs(text: &str) -> BTreeSet<BlobHash> {
    blob_ref_ranges(text).map(|(_, hash)| hash).collect()
}

/// Extract all distinct blob references across every block in `doc`.
pub fn extract_doc_blob_refs(doc: &Doc) -> BTreeSet<BlobHash> {
    let mut out = BTreeSet::new();
    for block in &doc.blocks {
        out.extend(extract_blob_refs(&block.text));
    }
    out
}

/// Import the tracked files of a legacy v6 workspace into a migration copy.
/// The caller owns the migration transaction. Never enumerate or delete files
/// here, even when two legacy databases shared the same parent directory.
pub(crate) fn import_legacy(conn: &Connection, root: &Path) -> Result<()> {
    let mut query = conn.prepare("SELECT hash, byte_len FROM blobs ORDER BY hash")?;
    let mut rows = query.query([])?;
    let mut insert = conn.prepare("INSERT INTO blob_payloads (hash, data) VALUES (?1, ?2)")?;
    while let Some(row) = rows.next()? {
        let hash = stored_hash(&row.get::<_, String>(0)?)?;
        let expected = u64::from(row.get::<_, u32>(1)?);
        let path = root.join(&hash.as_str()[..2]).join(hash.as_str());
        let bytes = std::fs::read(&path).map_err(|err| {
            StoreError::Unavailable(format!(
                "cannot import legacy media {}: {err}",
                path.display()
            ))
        })?;
        verify_payload(&hash, expected, &bytes)?;
        insert.execute(params![hash.as_str(), &bytes])?;
    }
    Ok(())
}

fn stored_hash(raw: &str) -> Result<BlobHash> {
    BlobHash::parse(raw).ok_or_else(|| StoreError::BlobCorrupt {
        hash: raw.to_owned(),
        why: "invalid stored hash".into(),
    })
}

/// SHA-256 is computed before taking the write lock. Identical payloads
/// remain untouched. The byte comparison also repairs same-length corruption
/// on re-import without trusting the old length or hash column.
pub(crate) fn put(
    conn: &Connection,
    bytes: &[u8],
    mime: &str,
    dims: Option<(u32, u32)>,
) -> Result<BlobMeta> {
    let hash = BlobHash::of_bytes(bytes);
    let mime = match mime.trim() {
        "" => "application/octet-stream",
        other => other,
    };
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO blobs (hash, mime, byte_len, width, height, unreferenced_at)
         VALUES (?1, ?2, ?3, ?4, ?5, datetime('now'))
         ON CONFLICT(hash) DO UPDATE SET
             byte_len = excluded.byte_len,
             width = COALESCE(blobs.width, excluded.width),
             height = COALESCE(blobs.height, excluded.height),
             unreferenced_at = datetime('now')",
        params![
            hash.as_str(),
            mime,
            bytes.len() as i64,
            dims.map(|d| d.0),
            dims.map(|d| d.1)
        ],
    )?;
    tx.execute(
        "INSERT INTO blob_payloads (hash, data) VALUES (?1, ?2)
         ON CONFLICT(hash) DO UPDATE SET data = excluded.data
         WHERE blob_payloads.data <> excluded.data",
        params![hash.as_str(), bytes],
    )?;
    // A pasted URI can precede its bytes. Ingest must also resolve that case.
    tx.execute(
        "UPDATE blobs SET unreferenced_at = NULL
         WHERE hash = ?1 AND (EXISTS (SELECT 1 FROM document_blobs WHERE blob_hash = ?1)
           OR EXISTS (SELECT 1 FROM captures WHERE instr(content, ?2) > 0))",
        params![hash.as_str(), hash.uri()],
    )?;
    let meta = get_meta(&tx, &hash)?.ok_or(StoreError::NotFound)?;
    tx.commit()?;
    Ok(meta)
}

/// Look up metadata for `hash`.
pub(crate) fn get_meta(conn: &Connection, hash: &BlobHash) -> Result<Option<BlobMeta>> {
    conn.query_row(
        "SELECT hash, mime, byte_len, width, height, created_at, unreferenced_at
           FROM blobs
          WHERE hash = ?1",
        params![hash.as_str()],
        row_to_meta,
    )
    .optional()
    .map_err(StoreError::from)
}

/// An owned SQLite snapshot of one payload. The bytes remain private until
/// verification succeeds, so workers can check integrity off the UI thread
/// without sharing a database connection.
pub struct BlobPayload {
    hash: BlobHash,
    expected_len: u64,
    bytes: Vec<u8>,
}

impl BlobPayload {
    pub fn into_verified_bytes(self) -> Result<Vec<u8>> {
        verify_payload(&self.hash, self.expected_len, &self.bytes)?;
        Ok(self.bytes)
    }
}

impl Store {
    /// Capture metadata and encoded bytes in the same read statement.
    pub fn load_blob_payload(&self, hash: &BlobHash) -> Result<BlobPayload> {
        load_payload(&self.conn, hash)
    }
}

fn load_payload(conn: &Connection, hash: &BlobHash) -> Result<BlobPayload> {
    let (expected_len, bytes): (u64, Option<Vec<u8>>) = conn
        .query_row(
            "SELECT b.byte_len, p.data FROM blobs b
             LEFT JOIN blob_payloads p ON p.hash = b.hash WHERE b.hash = ?1",
            [hash.as_str()],
            |r| Ok((u64::from(r.get::<_, u32>(0)?), r.get(1)?)),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let bytes = bytes.ok_or_else(|| StoreError::BlobCorrupt {
        hash: hash.to_string(),
        why: "missing payload".into(),
    })?;
    Ok(BlobPayload {
        hash: hash.clone(),
        expected_len,
        bytes,
    })
}

pub(crate) fn read_bytes(conn: &Connection, hash: &BlobHash) -> Result<Vec<u8>> {
    load_payload(conn, hash)?.into_verified_bytes()
}

fn verify_payload(hash: &BlobHash, expected_len: u64, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 != expected_len {
        return Err(StoreError::BlobCorrupt {
            hash: hash.to_string(),
            why: format!("expected {expected_len} bytes, found {}", bytes.len()),
        });
    }
    if BlobHash::of_bytes(bytes) != *hash {
        return Err(StoreError::BlobCorrupt {
            hash: hash.to_string(),
            why: "SHA-256 mismatch".into(),
        });
    }
    Ok(())
}

/// A capture keeps its media for as long as the source row exists.
pub(crate) fn sync_capture_refs(tx: &Transaction, content: &str) -> Result<()> {
    let mut keep = tx.prepare_cached(
        "UPDATE blobs SET unreferenced_at = NULL WHERE hash = ?1 AND unreferenced_at IS NOT NULL",
    )?;
    for hash in extract_blob_refs(content) {
        keep.execute([hash.as_str()])?;
    }
    Ok(())
}

/// Synchronise `document_blobs` for `doc` inside an active write transaction.
///
/// Updates `blobs.unreferenced_at`:
/// - Newly referenced blobs are cleared (`NULL`), reviving any blob that was
///   in the grace period (e.g. after `Ctrl+Z` undo).
/// - Blobs removed from `doc` whose reference count drops to zero are stamped
///   with `unreferenced_at = datetime('now')`.
pub(crate) fn sync_document_refs(tx: &Transaction, doc_id: DocId, doc: &Doc) -> Result<()> {
    let old: BTreeSet<BlobHash> = list_for_document(tx, doc_id)?.into_iter().collect();
    let new = extract_doc_blob_refs(doc);
    if old == new {
        return Ok(());
    }
    let mut insert =
        tx.prepare_cached("INSERT INTO document_blobs (document_id, blob_hash) VALUES (?1, ?2)")?;
    let mut keep = tx.prepare_cached(
        "UPDATE blobs SET unreferenced_at = NULL WHERE hash = ?1 AND unreferenced_at IS NOT NULL",
    )?;
    for hash in new.difference(&old) {
        insert.execute(params![doc_id.0, hash.as_str()])?;
        keep.execute([hash.as_str()])?;
    }
    let mut delete =
        tx.prepare_cached("DELETE FROM document_blobs WHERE document_id = ?1 AND blob_hash = ?2")?;
    let mut removed = Vec::new();
    for hash in old.difference(&new) {
        delete.execute(params![doc_id.0, hash.as_str()])?;
        removed.push(hash.to_string());
    }
    mark_unreferenced_if_unused(tx, &removed)
}

/// Return all blob hash strings currently recorded for `doc_id`.
pub(crate) fn document_ref_strings(conn: &Connection, doc_id: DocId) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT blob_hash FROM document_blobs WHERE document_id = ?1 ORDER BY blob_hash",
    )?;
    let rows = stmt.query_map(params![doc_id.0], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Return all distinct blob hash strings currently referenced by trashed documents.
pub(crate) fn trashed_document_ref_strings(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT db.blob_hash
           FROM document_blobs db
           JOIN documents d ON d.id = db.document_id
          WHERE d.status = 'trashed'
          ORDER BY db.blob_hash",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Called inside `documents::delete_forever` and `documents::empty_trash` after
/// the document row(s) (and their cascaded `document_blobs` rows) have been deleted.
/// cascaded `document_blobs` rows) have been deleted.
pub(crate) fn mark_unreferenced_if_unused(tx: &Transaction, hashes: &[String]) -> Result<()> {
    if hashes.is_empty() {
        return Ok(());
    }
    let mut stmt = tx.prepare_cached(
        "UPDATE blobs
            SET unreferenced_at = COALESCE(unreferenced_at, datetime('now'))
          WHERE hash = ?1
            AND NOT EXISTS (SELECT 1 FROM document_blobs WHERE blob_hash = ?1)
            AND NOT EXISTS (SELECT 1 FROM captures WHERE instr(content, 'blob://' || ?1) > 0)",
    )?;
    for hash in hashes {
        stmt.execute(params![hash])?;
    }
    Ok(())
}

/// Stream one block or capture at a time. instr() also finds references
/// following embedded NUL characters. Blocks in trash remain roots.
fn source_refs(
    conn: &Connection,
    sql: &str,
    mut visit: impl FnMut(i64, BlobHash) -> Result<()>,
) -> Result<()> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([BLOB_URI_SCHEME])?;
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        for hash in extract_blob_refs(&row.get::<_, String>(1)?) {
            visit(id, hash)?;
        }
    }
    Ok(())
}

const DOCUMENT_REFS: &str =
    "SELECT document_id, text FROM blocks WHERE instr(text, ?1) > 0 ORDER BY document_id, ord";
const CAPTURE_REFS: &str =
    "SELECT id, content FROM captures WHERE instr(content, ?1) > 0 ORDER BY id";

/// The caller owns a transaction. No payload access is needed, including
/// during migrations that have not imported legacy bytes yet.
pub(crate) fn rebuild_refs(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM document_blobs", [])?;
    let mut insert = conn.prepare(
        "INSERT INTO document_blobs (document_id, blob_hash) VALUES (?1, ?2)
         ON CONFLICT(document_id, blob_hash) DO NOTHING",
    )?;
    source_refs(conn, DOCUMENT_REFS, |id, hash| {
        insert.execute(params![id, hash.as_str()])?;
        Ok(())
    })?;
    // Only stamp newly detached rows. Resetting every timestamp on rebuild
    // would postpone collection indefinitely.
    conn.execute(
        "UPDATE blobs SET unreferenced_at = datetime('now')
         WHERE unreferenced_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM document_blobs WHERE blob_hash = blobs.hash)",
        [],
    )?;
    conn.execute(
        "UPDATE blobs SET unreferenced_at = NULL
         WHERE unreferenced_at IS NOT NULL
           AND EXISTS (SELECT 1 FROM document_blobs WHERE blob_hash = blobs.hash)",
        [],
    )?;
    let mut keep = conn.prepare(
        "UPDATE blobs SET unreferenced_at = NULL WHERE hash = ?1 AND unreferenced_at IS NOT NULL",
    )?;
    source_refs(conn, CAPTURE_REFS, |_, hash| {
        keep.execute([hash.as_str()])?;
        Ok(())
    })
}

/// List all blobs referenced by `doc_id`.
pub(crate) fn list_for_document(conn: &Connection, doc_id: DocId) -> Result<Vec<BlobHash>> {
    let refs = document_ref_strings(conn, doc_id)?;
    refs.into_iter().map(|s| stored_hash(&s)).collect()
}

/// Aggregate counts and byte totals across `blobs`.
pub(crate) fn stats(conn: &Connection) -> Result<BlobStats> {
    let (total_blobs, total_bytes, unreferenced_blobs, unreferenced_bytes): (i64, i64, i64, i64) =
        conn.query_row(
            "SELECT count(*),
                    COALESCE(sum(byte_len), 0),
                    COALESCE(sum(CASE WHEN unreferenced_at IS NOT NULL THEN 1 ELSE 0 END), 0),
                    COALESCE(sum(CASE WHEN unreferenced_at IS NOT NULL THEN byte_len ELSE 0 END), 0)
               FROM blobs",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    let total_blobs = total_blobs.max(0) as usize;
    let unreferenced_blobs = unreferenced_blobs.max(0) as usize;
    Ok(BlobStats {
        total_blobs,
        total_bytes: total_bytes.max(0) as u64,
        referenced_blobs: total_blobs.saturating_sub(unreferenced_blobs),
        unreferenced_blobs,
        unreferenced_bytes: unreferenced_bytes.max(0) as u64,
    })
}

/// Hold the writer reservation from the reachability scan through commit.
/// The backup reader sees the last committed state, including every candidate
/// payload. Failure to prove its integrity must leave all candidates intact.
pub(crate) fn gc(store: &Store, grace: Duration) -> Result<BlobGcReport> {
    let tx = Transaction::new_unchecked(&store.conn, rusqlite::TransactionBehavior::Immediate)?;
    rebuild_refs(&tx)?;
    let mut report = BlobGcReport::default();
    // Freeze the cutoff before making the backup. A slow copy must not
    // silently make more objects eligible for the destructive part of the pass.
    let seconds = grace
        .as_secs()
        .saturating_add(u64::from(grace.subsec_nanos() != 0));
    let cutoff: i64 = tx.query_row(
        "SELECT unixepoch('now') - ?1",
        [seconds.min(i64::MAX as u64) as i64],
        |row| row.get(0),
    )?;
    // The conservative capture check also retains URI fragments. Use the
    // same predicate for both decisions so a no-op cannot create a preimage.
    const REAPABLE: &str = "unixepoch(unreferenced_at) <= ?1
        AND NOT EXISTS (SELECT 1 FROM document_blobs WHERE blob_hash = blobs.hash)
        AND NOT EXISTS (SELECT 1 FROM captures WHERE instr(content, 'blob://' || blobs.hash) > 0)";
    let eligible: bool = tx.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM blobs WHERE {REAPABLE})"),
        [cutoff],
        |row| row.get(0),
    )?;
    if eligible {
        if !crate::workspace::validate(&tx)?.is_clean() {
            return Err(StoreError::Conflict(
                "resolve missing attachment references before collection",
            ));
        }
        if store.database_path().is_some() {
            report.recovery_image = Some(store.backup_reader()?.backup_before_gc()?);
        }
        let mut stmt = tx.prepare(&format!(
            "DELETE FROM blobs WHERE {REAPABLE} RETURNING byte_len"
        ))?;
        let mut deleted = stmt.query([cutoff])?;
        while let Some(row) = deleted.next()? {
            report.reaped_blobs += 1;
            report.reaped_bytes += u64::from(row.get::<_, u32>(0)?);
        }
    }
    report.skipped_in_grace = tx.query_row(
        "SELECT count(*) FROM blobs WHERE unreferenced_at IS NOT NULL",
        [],
        |row| row.get::<_, u32>(0),
    )? as usize;
    tx.commit()?;
    Ok(report)
}

/// Audit a consistent read snapshot. Missing metadata, payloads, bad bytes
/// and drift in the derived index are separate and independently actionable.
pub(crate) fn verify(conn: &Connection) -> Result<BlobVerification> {
    let mut out = BlobVerification::default();
    let mut known = HashSet::new();
    let mut stmt = conn.prepare(
        "SELECT b.hash, b.byte_len, p.data FROM blobs b
         LEFT JOIN blob_payloads p ON p.hash = b.hash ORDER BY b.hash",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let hash = stored_hash(&row.get::<_, String>(0)?)?;
        known.insert(hash.clone());
        out.checked += 1;
        let len = u64::from(row.get::<_, u32>(1)?);
        match row.get_ref(2)? {
            rusqlite::types::ValueRef::Null => out.missing.push(hash),
            rusqlite::types::ValueRef::Blob(data) if verify_payload(&hash, len, data).is_ok() => (),
            _ => out.corrupt.push(hash),
        }
    }
    let mut orphans = conn.prepare(
        "SELECT hash FROM blob_payloads p WHERE NOT EXISTS
         (SELECT 1 FROM blobs b WHERE b.hash = p.hash) ORDER BY hash",
    )?;
    for hash in orphans.query_map([], |r| r.get::<_, String>(0))? {
        out.orphan_payloads.push(stored_hash(&hash?)?);
    }

    let mut expected = BTreeSet::new();
    source_refs(conn, DOCUMENT_REFS, |id, hash| {
        expected.insert((id, hash));
        Ok(())
    })?;
    out.dangling_refs = expected
        .iter()
        .filter(|(_, hash)| !known.contains(hash))
        .map(|(id, hash)| (DocId(*id), hash.clone()))
        .collect();
    let mut refs = conn.prepare("SELECT document_id, blob_hash FROM document_blobs")?;
    let mut rows = refs.query([])?;
    while let Some(row) = rows.next()? {
        let pair = (row.get(0)?, stored_hash(&row.get::<_, String>(1)?)?);
        if !expected.remove(&pair) {
            out.reference_mismatches += 1;
        }
    }
    out.reference_mismatches += expected.len();
    source_refs(conn, CAPTURE_REFS, |id, hash| {
        if !known.contains(&hash) {
            out.dangling_capture_refs.push((id, hash));
        }
        Ok(())
    })?;
    Ok(out)
}

fn row_to_meta(r: &rusqlite::Row<'_>) -> rusqlite::Result<BlobMeta> {
    let raw_hash: String = r.get(0)?;
    let hash = BlobHash::parse(&raw_hash).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("invalid blob hash in database: {raw_hash:?}").into(),
        )
    })?;
    Ok(BlobMeta {
        hash,
        mime: r.get(1)?,
        byte_len: u64::from(r.get::<_, u32>(2)?),
        width: r.get(3)?,
        height: r.get(4)?,
        created_at: r.get(5)?,
        unreferenced_at: r.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_test_vectors() {
        assert_eq!(
            BlobHash::of_bytes(b"").as_str(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            BlobHash::of_bytes(b"abc").as_str(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            BlobHash::of_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")
                .as_str(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn blob_hash_validation_rejects_traversal_and_malformed_hex() {
        let valid = BlobHash::of_bytes(b"hello");
        assert_eq!(BlobHash::parse(valid.as_str()), Some(valid.clone()));
        assert_eq!(BlobHash::from_uri(&valid.uri()), Some(valid));

        // Uppercase, short, long, non-hex, path traversal are all rejected.
        assert!(BlobHash::parse(&"A".repeat(64)).is_none());
        assert!(BlobHash::parse(&"a".repeat(63)).is_none());
        assert!(BlobHash::parse(&"a".repeat(65)).is_none());
        assert!(BlobHash::parse(&format!("../{}", "a".repeat(61))).is_none());
        assert!(BlobHash::from_uri("https://example.com").is_none());
    }

    #[test]
    fn extract_blob_refs_finds_valid_uris_and_ignores_near_misses() {
        let h1 = BlobHash::of_bytes(b"img-1");
        let h2 = BlobHash::of_bytes(b"img-2");
        let text = format!(
            "![pic]({}) and [pdf]({}) and myblob://{} and blob://{}f and blob://short",
            h1.uri(),
            h2.uri(),
            BlobHash::of_bytes(b"invalid-1").as_str(),
            BlobHash::of_bytes(b"invalid-2").as_str(),
        );
        let refs = extract_blob_refs(&text);
        assert_eq!(refs.len(), 2);
        assert!(refs.contains(&h1));
        assert!(refs.contains(&h2));
    }
}
