---
id: ADR-0004
title: "Persistence hardening: honest failure taxonomy, derived titles, segmented search"
status: accepted
date: 2026-12-06
scope: [store, editor, app]
superseded_by: null
negative_knowledge: true
---

# ADR-0004: Persistence hardening — honest failure taxonomy, derived titles, segmented search

- **Status:** accepted
- **Resolves:** the persistence review's P0/P1 findings
- **Touches:** [`terse-store`](../../crates/terse-store), [`terse-editor`](../../crates/terse-editor), [`terse-app`](../../crates/terse-app)

## Context

An audit of the persistence layer against production criteria found six defects
that were structural rather than incidental — each was a consequence of a design
decision, not a coding slip:

1. **"Cannot read" was treated as "is broken."** `App::open_store` moved the
   workspace aside on *any* failed open or failed integrity check. A read-only
   file, a permission change, or a database from a newer build all produced the
   same user-visible outcome: every note gone, reported on stderr only. Worse,
   `PRAGMA integrity_check` validates FTS5 indexes by *writing*, so a read-only
   file always "failed" it.
2. **The edit buffer could overrule the lifecycle.** `save_document` updated
   `title`/`revision` unconditionally and rebuilt the FTS row, ignoring
   `documents.status`. A debounced autosave firing after a trash resurrected the
   note into the search index — invisible in both lists, and permanent, because
   `restore_document`'s `INSERT` then collided with the resurrected row.
3. **Deletion trusted prior state.** `delete_document_forever` relied on the
   trash step having removed the FTS row; given (2), an orphan row survived and
   search offered users notes that no longer existed.
4. **The version marker was a hint, not part of the schema.** With
   `meta.schema_version` absent, `migrate` ran the `IF NOT EXISTS` baseline over
   existing tables and stamped the current version — leaving old columns in place
   and a version number that lied. Reads succeeded, writes failed with a `NOT
   NULL` violation.
5. **Search did not work in the users' languages.** `tokenize='unicode61'`
   treats a run of Han/Kana/Hangul as one token, so a note containing `持久化设计`
   matched only that exact run: `持久化` and `设计` found nothing.
6. **Titles were stored derived state that had gone stale.** Because the block
   tier is source-authoritative, `blocks.text` contains the marker, so the
   derived title of `## Project plan` became `"## Project plan"`. And because the
   title was stored, it never updated when the first block changed.

A seventh, smaller one: enum decoding coerced unknown values to a default, so a
row from a newer build silently became the wrong thing — and an unrecognised
`documents.status` hid the note from both the active and the trashed list.

## Decision

Six changes, each removing the *mechanism* that allowed the defect rather than
guarding the symptom.

### 1. A failure taxonomy that separates "cannot read" from "is broken"

`StoreError` gains `Unavailable`, `ReadOnly`, `Busy`, `SchemaTooNew`,
`SchemaUnrecognised`, `Corrupt` and `Conflict`, alongside the existing variants.
`StoreError::is_corruption` is the **only** question a self-healing path may ask,
and it is true for exactly one variant. Driver errors are classified centrally
(`from_sqlite`), and an I/O failure is classified as "cannot tell", never as
damage.

Health assessment becomes three-valued rather than boolean:

```rust
pub enum Health {
    Healthy,
    IndexNeedsRebuild,   // derived data; repair it, touch nothing else
    Damaged(String),     // the only verdict that may move a file
}
```

`IndexNeedsRebuild` exists because FTS5 validation requires writes: a read-only
workspace lands here, and so does genuine index damage. Both are cured by
rebuilding the index, so neither is a reason to touch the notes.

Workspace opening moves into `crates/terse-app/src/workspace.rs`, where every
branch is a row in a table and the one destructive branch is gated on an explicit
confirmation callback.

### 2. The store owns the lifecycle; the buffer owns only content

`save_document` is conditional:

```sql
UPDATE documents SET title = ?1, updated_at = CURRENT_TIMESTAMP, revision = ?2
 WHERE id = ?3 AND status = 'active' AND revision < ?2
```

Zero rows changed is then disambiguated into `NotFound`, `Unchanged` (the store
already holds this revision or newer — the buffer is stale and loses), or
`Conflict` (the note is no longer active). `documents.status` gains a `CHECK
(status IN ('active','trashed'))` so the "note vanishes from every list" state
cannot be written at all.

### 3. The index is derived, idempotent, and written in the same transaction

Every index write is `INSERT OR REPLACE`; every removal is explicit. Deletion
clears the row regardless of what preceded it. `Store::reindex` rebuilds both
tables from the authoritative rows and is exposed as a repair, not an
investigation.

### 4. The version marker is validated against the schema

A database with user tables but no `meta.schema_version` is
`SchemaUnrecognised` — refused, not re-baselined. A newer version is
`SchemaTooNew` and its file is left byte-identical.

`tests/schema_equivalence.rs` proves structurally that a fresh database and a
fully migrated v1 database are the same database: identical objects, identical
DDL (modulo SQLite's own quoting), identical columns and indexes.

### 5. Segmentation is separated from indexing

`search::IndexText` segments text before it reaches FTS5: every character of an
unspaced script gets isolation, so each is a token and any substring is a run of
adjacent tokens. `search::Matcher` applies the identical rule to the query, quotes
every term, and prefixes the last one. Because both derive from one function, a
term the matcher emits is always a token the index produced.

The two types make the unsafe paths unrepresentable: raw text cannot reach an FTS
column, and raw input cannot reach `MATCH`.

### 6. Titles are derived, in one place

`Doc::title` is a method, not a field. `title_from_source` reads the first
heading, else the first block's **content** range, collapses whitespace and
truncates to `TITLE_MAX_CHARS`. `create_document` takes no title, because any
argument would be overwritten by the first save.

Enum decoding is strict: `Unknown(i64)` / `Unknown(String)` carry the original
value, so a newer row is visibly newer and survives a read-modify-write cycle
losslessly.

## Rejected Alternatives & Negative Knowledge

- **Keep `Doc::title` as a field and fix the derivation.** Rejected: the bug was
  the *storage*, not the algorithm. A stored projection of editable source drifts
  on every edit that does not go through the save path, and the fix would have to
  be repeated at each such site. Block structure already follows this rule
  (derived from source, never stored); a title is the same kind of value.
- **Make `integrity_check` return `Result<bool>` and treat `Err` as healthy.**
  Rejected: it erases the distinction one level too early. "I could not verify"
  and "verified fine" lead to different actions (rebuild the index vs. nothing),
  so the information has to survive into the type. Hence three variants, not two.
- **Auto-quarantine on damage without asking.** Rejected: this is the original
  bug with extra steps. Damage is exactly the case where the user's data matters
  most, so it is the case where a silent decision is least acceptable. The app
  now refuses and prints where the file is; a future GUI can put up a dialog on
  the same callback.
- **`tokenize='trigram'` for CJK.** Rejected empirically: trigrams match substrings
  of length ≥ 3, so two-character queries — the most common Chinese word length —
  still miss. Segmentation gives correct behaviour at every length and keeps
  Latin tokenisation intact. The cost is index *input* size, not index size: a CJK
  character becomes its own token, which `unicode61` already handles efficiently.
- **`tokenize='porter'` / an external ICU tokeniser.** Rejected: porter is
  English-only (wrong language), and ICU adds a heavy native dependency to a crate
  that is deliberately pure-Rust and builds on all three desktop platforms in CI.
- **Full `integrity_check` at startup.** Rejected: it validates every FTS index
  page, which is the expensive part and the part that a rebuild repairs anyway.
  `quick_check` plus the `IndexNeedsRebuild` verdict gives the same actionable
  information for a fraction of the time (measured: 20 ms on a 14 MiB workspace).
- **Incremental (per-block) saves now.** Deferred, not rejected. Whole-document
  rewrite measures 0.34 ms for a 120-block note and 127 ms for a 20 000-block one;
  the debounce is 800 ms, so the pain threshold is far beyond plausible notes. The
  fix will be driven by the dirty-block set the transaction already computes, and
  is tracked separately rather than guessed at here.
- **A `title` column dropped entirely.** Considered and rejected: the list view
  needs a title for notes it has not loaded, and deriving it on demand would mean
  loading every block of every note to render a sidebar. The column stays, but it
  is written by the store from the source on every save, so it cannot drift:
  derivation happens at the one moment the content is known.

## Consequences

- A healthy workspace can no longer be replaced by an empty one. The failure
  modes that remain are loud: a refused open, with the file untouched.
- Writes are now guarded, so the store can say "your buffer is stale" rather than
  silently losing one of two edits.
- CJK search works at every substring length; Latin search gains prefix matching.
- The note title follows the content without a second code path.
- `Store` does not implement `Debug`, because `rusqlite::Connection` does not.
  Tests use `match` rather than `unwrap_err`. This is a small ergonomic cost
  accepted in exchange for not wrapping the connection in a newtype that would
  obscure the error type.
- Whole-document rewrite remains the write path. This ADR does not settle the
  incremental question; it records the measurements that should decide it.

---

## Links

- ADR index: [ADR Index](index.md)
