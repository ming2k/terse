---
id: ADR-0015
title: "Rebuild search in a verified copy"
status: draft
date: 2026-12-29
scope: [store, app, editor, dev, docs]
superseded_by: null
negative_knowledge: true
---

# ADR-0015 — Rebuild search in a verified copy

Drafted on 2026-12-29. Implemented locally. Maintainer review is pending
under the [project charter](../governance.md).

## Context and Problem Statement

Ordered Markdown source is authoritative under
[ADR-0007](0007-document-commit-protocol.md). A parser correction can
change the title derived from a valid v7 note. For example, in a heading
containing U+2028 before the final row, a trailing run of hashes on that
row belongs to the text. A database written by an earlier build can still
have the shorter title in both its summary and its search index.

A quick check of index membership cannot find this discrepancy. Deep
verification detects it and refuses publication. Opening the original for
editing would also be inappropriate for a reserved recovery image.

## Decision

Offer an explicit operation, `terse --reindex-copy SOURCE NEW_FILE`. Read
the source using the existing read-only SQLite snapshot path, including
committed WAL data. Apply the usual destination and sidecar checks.
On the private copy only, check the current schema, integrity, relationships,
managed media and reference sets. Allow the search index to need rebuilding
at this step. Regenerate titles and both search indexes in one transaction
using the same implementation as normal reindexing.

Close the writer and run the ordinary full verification against that file.
Publish to the unused destination only on success. Retain the workspace
identity, source blocks, allocation cursors, revisions, lifecycle and
settings. Keep normal verification, backup, restoration and retention
unchanged, including [ADR-0008](0008-persistence-regression-guards.md).
There is no format change or migration.

## Consequences

Recovery requires space for a separate workspace and a full verification
pass. The source remains available for comparison. A successful rebuild
establishes consistency with the stored text. It cannot recover missing
source, missing media or detect an unintended but valid content edit.
Unresolved external references retain their ordinary verification semantics.

## Rejected Alternatives & Negative Knowledge

- Relaxing verification would admit stale search results to backup rotation.
- Editing the source in place could consume the user's only recovery point.
- Repairing every restore implicitly could conceal unexpected divergence.
- Recomputing all indexed text on each launch adds work proportional to the
  entire workspace and still leaves reserved snapshots without a repair path.

## Verification

The [persistence checks](../dev/standards/persistence-guardrails.md) exercise
a synthetic older heading, unchanged source bytes, committed WAL data,
search visibility, damaged content and occupied or reserved destinations.
See the [recovery procedure](../how-to/configure-settings-and-database.md)
and the [decision index](index.md).
