---
id: ADR-0008
title: "Persistence compatibility tests and protection of recovery points"
status: accepted
date: 2026-12-24
scope: [app, editor, store, dev, docs]
superseded_by: null
negative_knowledge: true
---

# ADR-0008 · Persistence compatibility tests and protection of recovery points

Accepted on 2026-12-24. Amends the maintenance policy in
[ADR-0006](0006-self-contained-workspaces.md) and the verification requirements
of [ADR-0007](0007-document-commit-protocol.md). The disk format remains v7.

## Context

Changing a baseline schema and the corresponding upgrade together can make a
fresh-versus-upgraded comparison pass with no evidence for compatibility with
the actual previous release. The same risk applies when code and its tests
share a derivation rule. A successful SQLite check alone cannot establish
that a particular edit, attachment or recovery point survived.

A different risk exists at publication time. An export can share a pathname
with another workspace, a disconnected journal or a recovery copy. A detached
image can still matter to a user after it disappears from the current note.

## Decision

### Keep independent compatibility evidence

- Freeze the historical v1 and v6 SQL schemas and the populated v7 workspace
  in [fixtures](../../crates/terse-store/tests/fixtures). Intermediate v2–v5
  layouts are reconstructed from the historical v1 schema. Each format from
  v7 onward has its own populated SQL fixture. Reopen every supported format,
  compare content and identifiers, exercise the first edit and reopen again.
- The local hook checks the Git index against HEAD. CI compares the proposed
  tree with the target commit. Changes to existing fixture bytes, missing
  fixtures and version regressions fail the check. Changing the live DDL
  without the corresponding migration fails replay against the old fixture.
- Exercise note editing against an independent model. Compare ordered source,
  block IDs, the allocator, document versions, search, media and visibility.
  Reapply a lost acknowledgement, try a conflicting write and repeat after
  trash, restore, reopen and backup restoration.
- The gate requires named high-impact cases to have passed and runs ignored
  tests too. Production dependencies must exclude the store's test-support
  feature. Use synthetic workspaces and temporary profile paths for drills.

### Protect recovery points

- Reject unsupported schema shapes, malformed mark offsets and legacy data
  that cannot be converted unambiguously. Preserve the original for diagnosis.
- Reserve workspace sidecars, rotation directories, pre-upgrade and pre-GC
  images and legacy media paths. Explicit export can replace ordinary
  Markdown. Existing recovery files are write-once. Generated assets may
  only reuse identical bytes. An invalid source cannot advance rotation.
- Collection remains explicit. In a writer transaction, rebuild references,
  fix the cutoff and check integrity before deletion. If any candidate is
  eligible, unresolved references block collection. A file-backed pass must
  first publish an independently verified snapshot of the committed state
  using a second read connection. The writer reservation keeps both views
  on the same baseline. Failed verification or publication aborts the pass.
  The returned image is kept outside retention. In-memory stores do not
  create files. Reconcile pending edits, undo history and drafts before GC.
- Ordinary verification allows unresolved source references and reports
  their counts. Strict verification also requires these counts to be zero.
  A managed byte mismatch is an error in either mode.
- Retain the five newest verified snapshots and the five newest passing
  strict verification, counting overlapping files once. A missing attachment
  record and payload together can look like a pasted URI. Continue backing
  up recent text without expiring older copies that can supply those bytes.
  This can retain up to ten verified snapshots until references resolve.

## Consequences and alternatives

A full recovery image costs disk space and can outlive a failed maintenance
attempt. Operators must manage these images separately. Recoverability takes
priority over immediate space reclamation. Discarding unreferenced bytes
based only on age or on a derived table could erase the last usable copy.

A fixed minimum test count would allow unrelated tests to replace a dropped
recovery scenario. Required case names make renames a deliberate review
decision. Git comparisons and tests detect regressions under review. They
cannot stop a privileged actor from changing the gate or bypassing CI.
Repository owners control merge protections and approval requirements.

These checks cover process exits, storage errors and application invariants
on tested systems. Real power loss, device failure, media durability and
off-site availability require separate operational validation.

## Verification

See the [release checks and recovery drill](../dev/standards/persistence-guardrails.md),
[document model](../../crates/terse-store/tests/document_lifecycle.rs),
[collection tests](../../crates/terse-store/tests/blob_persistence.rs),
[file protections](../../crates/terse-store/tests/workspace_lifecycle.rs) and
[CLI drill](../../crates/terse-app/tests/maintenance.rs).

[ADR index](index.md)
