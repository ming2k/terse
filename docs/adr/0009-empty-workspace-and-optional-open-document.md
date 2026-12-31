---
id: ADR-0009
title: "Empty workspaces and optional open-document sessions"
status: accepted
date: 2026-12-29
scope: [store, app]
superseded_by: null
negative_knowledge: true
---

# ADR-0009 · Empty workspaces and optional open-document sessions

Accepted on 2026-12-29. Amends the open-note replacement rule in
[ADR-0007](0007-document-commit-protocol.md). The disk format remains v7.

## Context

[ADR-0007](0007-document-commit-protocol.md) specified that trashing the open
note saves pending edits and either loads the next active note or creates a
fresh replacement in the same transaction. Startup similarly called
`create_document()` whenever a workspace had no active notes.

That rule conflated "the editor is always usable" with "the database must
always contain at least one active note row", causing four defects:

1. **Undeletable last note and Trash pollution.** Trashing the sole remaining
   note immediately inserted a fresh blank `Untitled` row. Repeatedly trashing
   it left the Notes list permanently stuck at `Notes 1 / Untitled` while
   accumulating blank duplicates in Trash.
2. **Silent write on startup.** Opening an empty workspace (including one
   created with `--create` or emptied by the user) silently mutated SQLite by
   inserting an `Untitled` row, and failed on read-only empty workspaces.
3. **Split-brain application state.** `App` stored a non-optional `editor: Editor`
   alongside a separate `current_doc_id: Option<DocId>` and a dozen per-document
   fields (history, save state, timers, layout view, pointer/IME state),
   forcing runtime checks for ID disagreement and manual reset lists on every
   document switch.
4. **Unreachable UI contracts.** The sidebar already carried an empty-list view
   (`No notes yet`) and the command palette already checked
   `current_doc_id.is_none()`, but neither state was reachable.

## Decision

- **Store (`terse-store`).** `Store::trash_open_document(&self, doc: &Doc)`
  returns `Result<Option<Doc>>`. Inside one `IMMEDIATE` transaction it saves
  pending edits on `doc`, transitions `doc` to `trashed`, and queries the most
  recently updated remaining active note. If one exists, it loads and validates
  that replacement in the same transaction and returns `Ok(Some(replacement))`;
  any failure while saving, trashing or loading that replacement rolls back the
  entire transaction. If no active note remains, it commits the save and trash
  and returns `Ok(None)` without synthesizing a new document.
- **Application (`terse-app`).**
  - Startup is read-only with respect to documents: `App::new` loads the newest
    active note if one exists, or starts with no open document when the
    workspace has zero active notes.
  - All state bound to the open document (editor buffer, undo history, word/char
    count cache, save state, autosave/retry timestamps, `EditorView`, last blob
    scan revision, pointer drag/click state, vertical goal column, pending paste
    request) lives in one cohesive `OpenDocument` owned as
    `App.open: Option<OpenDocument>`. `OpenDocument::id()` reads
    `editor.doc().id` as the single authority; closing or trashing the last note
    drops the entire session at once.
  - Restoring a trashed note while `App.open` is `None` opens that restored note
    if loadable (preserving the active sidebar view); restoring while another
    note is already open leaves the current editor undisturbed.
  - With `App.open == None`, global shortcuts (`Ctrl+N`, `Ctrl+K`, `Ctrl+F`,
    `Ctrl+,`, `Ctrl+L`, `Ctrl+\`, `Ctrl+=`/`-`) remain active, while editor
    editing commands, IME text context, caret blink timers and autosave timers
    are inactive (`[INV-APP-06]`).
- **Chrome (`terse-app/chrome`).**
  - When `App.open` is `None`, the editor column renders a calm empty state with
    a direct `New note` action (and an `Open Trash` action when trashed notes
    exist), rather than an `EditorView` viewport.
  - The status bar omits save state and word/character counts when no document
    is open.
  - The command palette disables note-scoped actions (`Save note`,
    `Export current note as Markdown…`, `Insert image…`) when no document is
    open.

## Consequences

### Positive

- Database rows correspond 1:1 to real user notes: zero phantom `Untitled` rows
  on startup or delete, and zero blank duplicates pushed into Trash.
- Empty workspaces open without mutating SQLite, including read-only workspaces.
- Illegal application states (mismatched `current_doc_id` vs. `editor.doc().id`,
  stale per-document view/history/timer fields after closing a note) are
  eliminated structurally.
- Every open document still has a durable store-issued `DocId`, `session_id`
  and `base_version`, keeping [ADR-0007](0007-document-commit-protocol.md)'s
  commit, retry, recovery and blob-reference protocols free of special cases.

### Negative / Trade-offs

- Creating the first note in an empty workspace requires an explicit click on
  `New note` (or `Ctrl+N`) instead of typing immediately into a pre-seeded
  `Untitled` row.

## Rejected Alternatives & Negative Knowledge

### 1. Unpersisted ephemeral blank draft ("scratchpad until first keystroke")

- **Why considered**: Preserves immediate typing in an empty workspace without
  showing an `Untitled` row in the sidebar or writing to SQLite until the user
  types.
- **Why rejected & failure mode**: Breaks the single commit protocol of
  [ADR-0007](0007-document-commit-protocol.md). An unpersisted draft lacks a
  store-issued `DocId`, `session_id` and `base_version`, introducing a dual
  lifecycle across typing, IME composition, image paste/ingestion (orphan blob
  writes before a document row exists), crash-recovery naming, and undo back to
  empty. A first-keystroke synchronous `INSERT` can also fail on read-only or
  full disks mid-composition.

### 2. UI-only guard disabling "Move to Trash" on the last blank note

- **Why considered**: Minimal code change that prevents trashing the last empty
  `Untitled` note repeatedly.
- **Why rejected & failure mode**: Leaves the root flaw intact — a workspace
  still cannot reach zero active notes, and trashing a non-empty last note still
  synthesizes a fresh `Untitled` row that cannot be deleted.

## Verification

- Store unit tests in
  [documents.rs](../../crates/terse-store/src/documents.rs):
  `trashing_last_open_note_saves_edits_and_returns_none`,
  `trashing_open_note_with_neighbor_returns_next_active_note`, and
  `replacement_must_be_loadable_before_trashing_the_open_note`.
- Store reference lifecycle test in
  [document_lifecycle.rs](../../crates/terse-store/tests/document_lifecycle.rs):
  `document_lifecycle_matches_reference_across_reopens_and_restores`.
- Desktop lifecycle tests in
  [app.rs](../../crates/terse-app/src/app.rs):
  `trashing_last_note_leaves_empty_workspace`,
  `empty_workspace_opens_without_creating_a_note`,
  `restoring_note_into_empty_workspace_opens_it`,
  `empty_workspace_has_no_blink_or_autosave_wakeups`,
  `failed_replacement_keeps_the_active_draft_and_rolls_back_the_trash`, and
  `failed_flush_aborts_document_switch`.
- Chrome UI tests in
  [chrome.rs](../../crates/terse-app/src/chrome.rs):
  `chrome_builds_all_views_without_duplicate_ids_or_overflow` and
  `empty_workspace_new_note_button_creates_and_opens_note`.

## Links

- ADR index: [ADR Index](index.md)
