---
id: ADR-0013
title: "Visible line breaks and plain source exchange"
status: accepted
date: 2026-12-29
scope: [app, editor, render]
superseded_by: null
negative_knowledge: true
---

# ADR-0013 — Visible line breaks and plain source exchange

## Context and Problem Statement

Terse supports source editing with live typography. Two edits can produce the
same plain text. Enter between A and B creates two prose blocks. Shift+Enter
leaves one block containing an LF. Both should move the caret to the next
line. A narrow window can also put B on another row without any edit.

The host used to encode Shift+Enter as typing, implement selection copying
itself and delegate paste to transaction code that simulated Enter. Pasting
`A\nB` between `x` and `y` could produce four blocks or even continue a list.
The selection direction could change whether paste used literal mode.

## Decision

Adopt a source editor with visible explicit breaks and compact paragraph
spacing. **[INV-BLOCK-13]** In prose, a block boundary and a literal LF each
contribute one LF to selected plain source. A visual wrap contributes zero.
Only a block boundary participates in inter-block spacing.

| User action | Document | Display | Plain text |
| --- | --- | --- | --- |
| Enter in ordinary prose | Split at caret | Next block, 0.25 em gap between nonblank prose blocks | One LF |
| Shift+Enter | Insert LF within the block | Next row at normal line height | One LF |
| Width changes | Unchanged | Reflow and update caret geometry | Unchanged |
| Enter twice in prose | Keep empty block | One blank row, no extra gap beside it | Two LFs |

### Ownership

- The desktop host arbitrates focus, IME composition, navigation, media and
  system clipboard I/O. `app::input` maps stateless editing shortcuts to
  commands. IME candidate confirmation consumes Return during composition.
- `tx` executes each intent as a transaction. `Editor` owns selection
  replacement, IDs and caret movement. Contextual Enter handles marker
  continuation, empty-item exit, tables and fences. `InsertLineBreak` bypasses
  those rules. Both interrupt typing coalescence. Backspace at a block start
  merges blocks and forward Delete at a block end joins the next block.
- `model` owns source and identity. `Selection::coverage` clips in document
  order. `join_source` flattens both selections and document bodies.
  Storage and undo snapshots retain the exact block boundaries and IDs.
- `projection` derives presentation from source. The renderer owns visual
  rows. The view applies typography and uses those same rows for navigation
  and hit testing, following [ADR-0010](0010-live-markdown-engine-overhaul.md).
- `clipboard` owns plain source conversion. Cut copies before deleting the
  selected range. Paste normalizes CRLF and CR to LF. The earlier endpoint
  determines literal code or math context regardless of drag direction.
  Elsewhere the Markdown codec groups fences and tables before ID allocation.
  Only explicit annotated import interprets Terse ID comments.

Ordinary multiline text joins the existing head and tail without synthetic
separators. For example, pasting `A\nB` into `x|y` gives `xA\nBy` with the caret
before y. If any incoming block has a non-paragraph kind, the entire group
stands alone to preserve Markdown markers. Nonempty surroundings each stay
in their own block. No path invokes Enter to paste. The replacement is one
undo step.

## Consequences

Pasting plain source into an empty paragraph preserves normalized bytes,
including blank and trailing lines. Ordinary lines become individual blocks
even if they originated inside a block. Their spacing may change. Clipboard
text carries neither IDs nor styling metadata. Save and reopen preserve both
kinds of break without changing the storage format.

## Rejected Alternatives & Negative Knowledge

| Alternative | Benefit | Reason to decline |
| --- | --- | --- |
| Collapse prose LFs like a reading preview | Familiar Markdown preview | An explicit editing action loses its visible line boundary |
| Write two LFs for every Enter or append trailing spaces | Encode some paragraph semantics for external readers | Adds blank rows or invisible bytes to copied source and changes lists and literals |
| Always paste as separate blocks | Simple structural insertion | Adds unrequested breaks around ordinary selections |
| Always splice as unstructured characters | Exact byte insertion | Can turn headings and fences into inline text |
| Infer private structure by matching the last copied string | Simulates internal round trips | Identical text from another application can acquire stale structure |
| Publish HTML, private clipboard types or a separate CommonMark export | Richer interchange | The host text channel lacks format negotiation. Export needs its own explicit conversion rules for containers and partial selections |
| Add settings, crates or a policy registry for each behavior | Independent customization | There is one supported editing style. Existing module boundaries isolate the decisions without a combination matrix |

## Verification

The [core and full checks](../dev/standards/persistence-guardrails.md) exercise
`clipboard::tests`, transaction paste cases, `app::input::tests`, cut and undo,
and the view tests for explicit breaks and visual wraps. The
[invariant index](../dev/standards/invariants.md) names the cross-layer checks.
See the [keyboard guide](../reference/keyboard-shortcuts.md) for user behavior
and the [ADR index](index.md) for related decisions.
