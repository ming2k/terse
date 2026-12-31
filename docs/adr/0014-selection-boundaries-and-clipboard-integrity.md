---
id: ADR-0014
title: "Shared editing boundaries and clipboard integrity"
status: draft
date: 2026-12-29
scope: [app, editor, render, dev]
superseded_by: null
negative_knowledge: true
---

# ADR-0014 — Shared editing boundaries and clipboard integrity

Drafted on 2026-12-29. Implemented in the local worktree. Maintainer approval
is pending under the [project charter](../governance.md).

## Context and Problem Statement

[ADR-0013](0013-editor-breaks-and-plain-text-exchange.md) defines what a
visible break means. Several adjacent operations disagreed about which bytes
the user was editing.

- At the caret between 甲 and 乙, checking for an adjacent ASCII delimiter
  could slice through 甲 and abort the process. Word deletion could leave
  the combining accent behind in decomposed é.
- Selecting only a block separator copied one LF but highlighted no glyphs.
  Layout and pre-layout navigation also disagreed about Unicode separators.
- The Optics text queue stores a UTF-8 prefix without reporting overflow.
  The application interpreted image paths before checking the paste context.
- Undo could evict a reachable edit using the size of an abandoned redo branch.
  Full selection of a densely marked paragraph repeatedly scanned the same
  revealed spans and formatting ranges.

## Decision

Keep the four crates and the source model. Each rule below has one owner.
The [editing checks](../dev/standards/editing-semantics.md) exercise the
boundaries across components.

### Source and selection

Store byte positions. Resolve pointer offsets, double-clicks, movement and
word runs in `text_boundary` using extended grapheme clusters. Keep the
existing word policy of grouping adjacent letters, digits and underscores,
whitespace, or punctuation. Classify each cluster by its first scalar.
Backspace and Delete extend a caret by the corresponding movement and
remove the resulting selection.

`selection` orders endpoints by document index. A clipped fragment records
its local range and whether the next block separator is selected. Copy
visits the selected blocks, including empty edges. Replacement joins source
fragments before snapping the resulting caret. Painting uses that same
coverage and the gaps between adjacent visual byte ranges. Soft wraps share
an offset and own no separator.

`span` defines the editing delimiters. Check the prefix and suffix at known
boundaries before removing a pair. `block` defines the table header test
and which newline introduces a closing fence. Markdown grouping and the
editor use those definitions. Plain import keeps comments literal. Only the
detached annotated codec interprets record IDs. It escapes ambiguous lines
and unclosed fences and preserves empty and multiline records.

### Clipboard and replay

The host admits a single pending paste. It checks the active editing
surface, session changes, revision and selection before accepting the
result. A cancelled text delivery is drained before a native field such as
search can consume it. A new session invalidates the target even if the new
note has the same ID and content. Code and display math request text
directly. Outside them, optional image probes run off the UI thread with a
shared one-second deadline and bounded reads. No worker writes to the
document or store. Text containing a line break cannot be an automatic path
import.

The host queue has 1,048,576 bytes including its NUL. A scalar crossing the
limit can back the prefix up by zero through three bytes. Every delivery of
1,048,572 to 1,048,575 bytes could therefore be incomplete. Reject a size of
1,048,572 bytes or more *before* trimming, image recognition or CRLF
conversion. Cancel cuts of that size before deletion. Plain copy remains
available. Replace this limit with an explicit transport completeness result
when Optics exposes one.

`History` discards invalidated redo entries before enforcing its budget.
Keep only the coalescing category and snapshots. Move entries between stacks
and clone the state being restored. Both replay paths preserve the latest
save acknowledgement, increasing revision and allocation cursor as required
by [ADR-0007](0007-document-commit-protocol.md).

### Presentation

Keep layout independent of the editor. Exercise their line definitions
together. Traverse revealed spans in source order and sweep sorted style
boundaries with active counts per kind. This removes repeated full-list
membership scans. For a long unbreakable row, expand the measurement window
along grapheme boundaries until the row fills. This avoids measuring the
remaining paragraph on every short row. The view retains the single painted
geometry of [ADR-0010](0010-live-markdown-engine-overhaul.md).

## Consequences

A selected newline is visible even when neither endpoint covers a glyph. An
invalid or oversized paste leaves the edit history untouched. The
conservative queue check also rejects four valid lengths. The host has no
request IDs. The application accepts replies for two seconds from each text
request. On Linux, keep the cancelled slot until drained or until the
five-second Optics Wayland reader deadline. A middle press in the active
editor authorizes a primary selection delivery. If two native reads overlap,
discard replies through the full window. Drain any queued reply immediately
before a new text request. A reply delayed beyond the host deadline and
delivered after a new request remains indistinguishable from its result. The
application cannot detect arbitrary upstream data loss before the Optics
queue. History still clones document snapshots, with an estimated budget
that always keeps the latest edit.

No database format, migration, portable Markdown export or backup policy
changes. The annotated interchange API is separate from each of these.
[ADR-0015](0015-rebuild-search-in-a-verified-copy.md) covers recovery of
cached titles derived under older Markdown rules.

## Rejected Alternatives & Negative Knowledge

- Snapping after a scalar-based deletion cannot recover a discarded accent.
  The boundaries must be chosen before mutation.
- Treating a wrap as a newline creates phantom selections when resizing.
  Storing synthetic newline glyphs would add a second coordinate system.
- Checking only the nominal queue limit misses a cut inside a multibyte
  character. Matching against previous clipboard strings cannot prove origin.
  Depending on a private Optics patch would leave the pinned build unprotected.
- Replacing snapshots with a rope or inverse edit log would require new replay
  and allocation proofs. The observed eviction bug was in accounting order.
- A new shared crate and a second test runner would duplicate dependencies
  and setup. An integration test compares independent layout and editor rules.
  The existing isolated runner checks editing and recovery results separately.

## Verification

Run the [core and desktop checks](../dev/standards/editing-semantics.md).
They cover byte boundaries, reverse selections, source grouping, real host
queue truncation, recovery after undo, rendered separator pixels and the
number of reveal comparisons. Consult the [ADR index](index.md) for history.
