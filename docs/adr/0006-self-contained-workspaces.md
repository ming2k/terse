---
id: ADR-0006
title: "Self-contained SQLite workspaces and verified recovery"
status: accepted
date: 2026-12-24
scope: [store, app, docs]
superseded_by: null
negative_knowledge: true
---

# ADR-0006 · Self-contained SQLite workspaces and verified recovery

Accepted on 2026-12-24. Supersedes [ADR-0005](0005-content-addressed-blob-persistence.md)
and amends the open and recovery policy of [ADR-0004](0004-persistence-hardening.md).

## Context

Two databases with different filenames used to share their parent's media and
backup directories. Opening the second could delete an old image still used by
the first. A directory lock could only prevent simultaneous access. Backup
retention counted five database images while media retention counted seven
days. An infrequently opened workspace could lose media from a retained image.

Our target is a desktop workspace on a local filesystem with one cooperating
writer. The product currently caps each ingested image at 50 MiB. The key
recovery requirement is that one published snapshot can reconstruct the
workspace on a different volume without any other files from the source.

## Decision

### One owner and one durable format

The [store](../../crates/terse-store/src/workspace.rs) owns creation, admission,
an exclusive advisory lease on `<database>.terse-lock`, schema upgrades, SQLite
configuration, validation and snapshot publication. The [application](../../crates/terse-app/src/workspace.rs)
owns user notices, scheduling and retention. Normal application builds have
no raw connection accessor. Diagnostic SQL in tests requires `test-support`.

A v7 database has SQLite application ID `TRSE`, a random 128-bit workspace
identifier in `meta.workspace_id`, and a strict schema version. Backup and
restore preserve this identity. Every open has an independent, ephemeral edit
session. An integer document ID is scoped to its workspace. File paths locate
instances and scope their locks and backup folders. A missing previously locked
path requires an explicit create or restore. Existing empty files are refused.

A writable file connection verifies WAL, foreign keys and synchronous FULL.
The local filesystem must support SQLite locking and sync. Never move an
active database away from its WAL. A read-only connection can inspect a
supported database. The interactive editor requires write access.

### Media

Keep the canonical lowercase `blob://<sha256>` address and deduplicate within
one workspace. Store bytes in `blob_payloads`, separate from the small `blobs`
metadata table. Put and explicit collection commit metadata and bytes together.
An edit updates the derived `document_blobs` references in its transaction.
The application reads encoded bytes from SQLite and passes an owned value to
a bounded worker pool for digest verification and decoding. Note saves do not
rewrite unchanged images.

Unknown source URIs survive editing. Verification reports them separately
from an absent or corrupt managed payload. Portable export requires every
referenced attachment. An existing export is replaced only after the assets
have been written. Individual file publication is atomic. A failed export
may leave already published assets.

No startup task scans or deletes user files. Explicit collection first
recomputes live references from all stored notes (including trash) and all
captures in the deletion transaction. It is for quiescent maintenance with no
outstanding drafts or undo history. Callers must account for recovery drafts
before requesting collection. Each published database owns its own payloads.

### Upgrade and recovery protocol

1. Probe before changing journal mode or creating tables. Check identity,
   supported versions, table shapes, keys and key constraints. Acquire the
   per-file lease and recheck. During legacy conversion also take the old
   directory lease. A failed open never substitutes an empty workspace.
2. Take a SQLite online backup including committed WAL pages. Keep a second,
   private copy for conversion. Validate foreign keys, convert the whole chain
   and check the result in one schema transaction. Import every tracked legacy
   payload into the candidate and verify lengths, digests and reference sets.
   A missing or damaged legacy file stops publication. Never sweep `blobs/`.
3. Validate the candidate, then durably publish an unrotated
   `<database>.pre-vN-<nonce>.sqlite` next to the source. For v6, retain the
   original external media alongside it. Abort on a changed data version.
   Use SQLite's transactional backup into the original connection in WAL mode
   to install the candidate. A crash before completion cannot commit half a
   conversion. External writers that ignore the lease are unsupported.
4. Normal snapshots use a separate read-only connection on a background
   worker. Write a private sibling, finish it in rollback journal mode, reopen
   and verify the schema, integrity, foreign keys, document projections, media
   references and hashes. Sync, publish without overwriting, then rotate.
   On Unix, propagate parent directory sync failures. Directory sync is not
   portable to every platform. A post-publication error can leave a visible
   file whose durability is unconfirmed.
5. Only valid snapshots in the workspace's own rotation count toward retention.
   Preserve unverified, foreign and previously opened files. Restore into a
   new path. Compare recovered content before switching. Once new edits exist,
   reverting to an earlier snapshot requires explicit reconciliation.

### Compatibility policy

Retain each released upgrade path and its fixtures, including the populated
[v7 example](../../crates/terse-store/tests/fixtures/v7.sql). Reject unknown newer
formats without changing journal mode or attempting a downgrade. Bump the
schema version when required write semantics change. Preserve stable media
addresses, committed identities and source bytes. Changes to projection
algorithms require a deterministic rebuild and a comparison against incremental
writes. Settings have a dedicated table. Unknown keys and future values survive unrelated writes.
One local writer and a single release train do not need separate negotiable
reader and writer capability sets today.

## Consequences and alternatives

- A package manifest, external immutable objects and snapshot pins could cut
  multi-gigabyte backup costs. They also require cross-file publication,
  recovery after every interruption, and accounting for every retained root.
  With the current image workload a single transaction and one recovery image
  justify the higher copy cost. Revisit using measured workspace size, backup
  duration and storage budgets before supporting large video or audio.
- Five snapshots can consume about five additional database images. Migration
  also requires staging, a rollback image and journal space. Old media and
  abandoned staging files can cost disk space. No age heuristic grants
  authority to delete them.
- A validated local snapshot protects against logical mistakes. Independent
  media, access control, encryption, key recovery, retention and externally
  protected audit records remain deployment concerns. The application provides
  no regulated-deployment certification or zero-loss guarantee for loss of
  the storage device.

## Verification

[Schema equivalence](../../crates/terse-store/tests/schema_equivalence.rs),
[legacy and WAL migration](../../crates/terse-store/tests/real_db_migrate.rs),
[workspace lifecycle](../../crates/terse-store/tests/workspace_lifecycle.rs),
[media](../../crates/terse-store/tests/blob_persistence.rs) and
[headless maintenance](../../crates/terse-app/tests/maintenance.rs) exercise
these contracts with synthetic workspaces. Process termination tests cannot
simulate storage that fails to honor flushes.

[ADR index](index.md) · [Recovery guide](../how-to/configure-settings-and-database.md)
