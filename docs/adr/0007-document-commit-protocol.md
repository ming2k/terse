---
id: ADR-0007
title: "Document versions, save acknowledgements and derived state"
status: accepted
date: 2026-12-24
scope: [store, app, editor]
superseded_by: null
negative_knowledge: true
---

# ADR-0007 · Document versions, save acknowledgements and derived state

Accepted on 2026-12-24. Amends [ADR-0004](0004-persistence-hardening.md).
Workspace ownership follows [ADR-0006](0006-self-contained-workspaces.md).

## Context

Two buffers read version 10. The first writes 11. The second edits once and
its 11 is mistaken for success, then edits again and overwrites the first
buffer with 12. The old rule compared how often a user edited with what the
database had actually committed. Loading the maximum block revision also
lost the document head when individual blocks differed.

## Decision

- **Editor.** Keep the ordered blocks and their Markdown source authoritative.
  A local revision invalidates view caches and orders undo. A separate base
  version records the last loaded or acknowledged document head. A loaded
  draft carries an opaque session and original document ID. Undo restores the
  content, retains the acknowledged base and never rewinds the ID allocator.
- **Store.** Load the header and blocks in one read transaction. A save starts
  an immediate transaction, checks origin, active state and the expected
  version, then conditionally increments the document head by one. Trash and
  restore increment it too. Trashing the current note also saves its pending
  edits and loads or creates the replacement in that transaction. A failed
  replacement leaves the original editor and stored note intact.
  Persist the next block ID independently from
  surviving rows. Never use the editor counter for durable ordering.
- **Acknowledgement.** Return the durable version after commit. An unchanged
  result requires equal ordered content, equal allocator and either the loaded
  version or its immediate successor. This permits replay of a successful
  save whose receipt was lost. A divergent draft gets a conflict. A capture
  conversion records its resulting document ID in the same transaction.
  Retrying returns that ID or reports deletion. A historical conversion with
  no recorded destination cannot be replayed safely.
- **Projections.** Create documents with an empty source and derive their
  title on write and rebuild. When block IDs and order match, update only
  changed text rows. Structural edits replace the ordered set. A block's
  revision is the last commit that wrote that row. Title, full-text search and
  attachment references follow the same transaction. Search joins authoritative
  rows for text and visibility. Only active documents and inbox captures qualify.
- **Interchange.** Plain paste and capture promotion keep blank lines and
  annotation-like comments. Portable Markdown exports use source and relative
  media paths. Annotated Markdown import is separate. Exact restoration of
  block boundaries, IDs and the allocator requires a database snapshot.
- **Application.** The editor schedules a save after 800 ms idle or five
  seconds from first dirty, whichever comes first. A busy writer is retried
  after five seconds. Other failures retain the draft for explicit retry or
  export. Block navigation on flush failure. Exporting the open note reads
  its current draft. The host cannot veto a window close. On final failure,
  attempt a separate recovery copy, indicate its location at the next launch
  and return a failing process status. Never silently merge or overwrite.

## Consequences and alternatives

A synchronous commit gives the UI a single unambiguous receipt. The bounded
backup and decode workers never edit notes. FTS still rewrites a document and
save still reads and compares its blocks. On Linux tmpfs, 30 release samples
after five warm-ups for a 20,000-block single-line edit gave a median of
41 ms and P95 of 51 ms, down from 117 and 126 ms with v6. Real disk latency
and GUI time need separate measurement. Reproduce the v7 workload with
`cargo run --release -p terse-store --example save_profile`.

Long saves can stall a frame. Move writes to an actor only with a tested
flush barrier, bounded queue, ordered lifecycle commands and receipts tied to
draft generations. The timer is a scheduling target. It cannot bound loss of
uncommitted work when the process is killed, the disk fills or the UI stalls.

Durable command logs, event sourcing and CRDTs add independent histories,
replay and conflict semantics. This single-writer editor needs a current
snapshot, reliable retries and explicit conflicts. Its unused legacy events
table provides no audit guarantee. Cross-device concurrent authorship would
require its own identifiers, deletion semantics, merge policy and delivery
protocol before enabling that capability.

## Verification

See [document tests](../../crates/terse-store/src/documents.rs),
[regressions](../../crates/terse-store/tests/persistence_regressions.rs),
[history](../../crates/terse-editor/src/history.rs) and
[application lifecycle tests](../../crates/terse-app/src/app.rs). These cover
divergent buffers, late transaction failure, allocator reuse, session mismatch,
undo after save, capture conversion, contention and failed exit recovery.

[ADR index](index.md)
