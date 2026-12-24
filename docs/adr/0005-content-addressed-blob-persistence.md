---
id: ADR-0005
title: "Content-addressed multimedia blob persistence and grace-period garbage collection"
status: accepted
date: 2026-12-22
scope: [store, app]
superseded_by: null
negative_knowledge: true
---

# ADR-0005: Content-addressed multimedia blob persistence and grace-period garbage collection

- **Status:** accepted
- **Touches:** [`terse-store`](../../crates/terse-store), [`terse-app`](../../crates/terse-app)

## Context

Terse's persistence layer ([ADR-0004](0004-persistence-hardening.md)) stores all
structured note data in a single SQLite file (`workspace.sqlite`) with two
properties that directly constrain multimedia storage:

1. **Whole-document block rewrites.** `documents::write_blocks` replaces a
   document's `blocks` rows on every save (`DELETE` + `INSERT`), and refreshes
   `documents_fts` in the same transaction.
2. **Startup rolling snapshots.** `workspace::rolling_backup` executes
   `VACUUM INTO` on startup (at most once every 20 hours) and retains the 5 most
   recent complete database snapshots.
3. **Source authority.** `Block.text` is the sole authority for note content
   (`[INV-BLOCK-01]`, `[INV-SPAN-01]`). Pasted images must be owned and persisted
   by the workspace — never fragile external URLs or desktop file paths — while
   keeping `Block.text` lightweight and searchable.

Simply storing media files without lifecycle governance also creates "wild"
(orphaned) assets: pasted images never saved into a note, images removed from
notes, crash-abandoned temp files, and untracked files on disk. Conversely,
reaping unreferenced images immediately on save would break `Ctrl+Z` undo across
the 800 ms autosave boundary, trashed notes awaiting restore, and recent rolling
backups.

## Decision

Introduce a two-layer **external content-addressed store (CAS) + SQLite metadata
and derived reference index** in schema v6.

### 1. Physical storage layout

- Binary payloads live beside the workspace database under
  `<workspace-dir>/blobs/<prefix>/<sha256>` where `<prefix>` is the first two
  lowercase hex characters of the SHA-256 digest.
- Files are immutable, deduplicated by content hash, and written atomically via
  `fsutil::write_atomic` (temp sibling + `fsync` + `rename` + parent-dir `fsync`).
- `BlobHash` validates 64-character lowercase hex at construction, making path
  traversal and malformed hashes unrepresentable.
- Markdown source embeds the canonical internal URI `blob://<sha256>`.
- `Store::blob_path` exposes the immutable on-disk path so background decoders
  can read media directly without making `Store` `Sync`.

### 2. Schema v6: `blobs` and derived `document_blobs`

- `blobs(hash PRIMARY KEY, mime, byte_len, width, height, created_at, unreferenced_at)`
  holds authoritative metadata and GC eligibility state.
- `document_blobs(document_id, blob_hash)` is a **derived reference index**,
  bound to `documents(id) ON DELETE CASCADE` (document granularity, never
  `blocks`), recomputed from `blocks.text` inside every document write
  transaction (`save_in_tx`, `write_new_document`) and rebuildable at any time
  via `Store::rebuild_blob_refs`.
- `document_blobs.blob_hash` deliberately has **no** foreign key to `blobs(hash)`:
  Markdown source may mention an unknown `blob://` URI (e.g. pasted from another
  workspace) without ever blocking note saves. `Store::verify_blobs` surfaces
  such references as `dangling_refs`.

### 3. Cross-medium consistency and grace-period GC

- **Write-first on ingest:** `put_blob` writes the CAS file atomically *before*
  committing the SQLite metadata row. New rows start with
  `unreferenced_at = datetime('now')`, which is cleared to `NULL` as soon as a
  saved document references the hash. An abandoned paste therefore enters the GC
  window automatically.
- **Revival on re-reference:** saving a document that references a blob (e.g.
  after `Ctrl+Z` undo or copy/paste) clears `unreferenced_at` back to `NULL`.
- **Trash preservation:** `trash_document` leaves `document_blobs` intact so
  trashed notes keep their media; only `delete_document_forever` releases
  references.
- **Delete-metadata-first GC:** `Store::gc_blobs(grace)` removes expired
  unreferenced rows from SQLite *before* unlinking their files, then sweeps
  untracked disk orphans older than `grace`, stale `.tersetmp` files, and empty
  fan-out directories.
- **Startup maintenance:** `workspace::open` runs `gc_blobs(DEFAULT_GC_GRACE)`
  (7 days) best-effort on healthy existing workspaces, protecting undo history,
  trashed notes, and the 5-snapshot rolling backup window.

### 4. Localised media integrity

- `StoreError::BlobCorrupt { hash, why }` is explicitly **not** workspace
  corruption (`StoreError::is_corruption() == false`). A missing or tampered
  media file degrades to a localised error/placeholder and never triggers
  database quarantine.

## Rejected Alternatives & Negative Knowledge

- **Inline Base64 inside `Block.text`.** Rejected: bloats `blocks`, feeds
  megabytes of Base64 into FTS5 on every save, and degrades incremental layout
  and undo memory usage.
- **Storing binary payloads in SQLite `BLOB` columns.** Rejected: incompatible
  with `rolling_backup`'s 5× full `VACUUM INTO` snapshots once workspaces hold
  hundreds of megabytes of images/PDFs/audio, and forces background media
  decoders to contend on the single SQLite connection.
- **Immediate `unlink` when reference count hits zero.** Rejected: breaks
  `Ctrl+Z` undo after an 800 ms autosave and invalidates recent rolling backups.
- **Block-level foreign keys (`block_blobs`).** Rejected: `documents::write_blocks`
  replaces all block rows on save, which would cascade-delete or thrash blob
  references on every keystroke flush.

## Consequences

- Workspaces with media now consist of `workspace.sqlite` plus the sibling
  `blobs/` directory; `VACUUM INTO` snapshots remain small and fast.
- Wild/orphaned blobs, abandoned pastes, untracked disk files, and `.tersetmp`
  remnants are automatically governed and reclaimed after 7 days without risking
  undo or trash recovery.
- `terse-editor` remains completely pure and I/O-free (`[INV-ARCH-02]`).

---

## Links

- ADR index: [ADR Index](index.md)
- Supersedes / extends: [ADR-0004](0004-persistence-hardening.md)
