---
id: ADR-0028
title: "Layout is keyed on each block's own inputs — a keystroke re-wraps one block, not the document"
status: accepted
date: 2026-11-28
scope: [app, render]
superseded_by: null
negative_knowledge: true
---

# ADR-0028: Layout is keyed on each block's own inputs — a keystroke re-wraps one block, not the document

- Status: Accepted
- Date: 2026-11-28
- Deciders: Terse Architecture Working Group
- Consulted: App shell, Render, Editor
- Extends: [ADR-0026](0026-repaint-is-derived-not-declared.md) (same rule one level down: derive, never declare)
- Related: [ADR-0024](0024-marker-slots-and-reveal-invariant-geometry.md) (slot/column geometry the key folds in)

---

## Context and Problem Statement

Typing in a long note lagged visibly: the caret accepted a character, then the
frame arrived a beat later, and the lag grew with the note. The reported
symptom was "输入文本有明显的延迟滞后卡顿" on a note of a few hundred blocks.

Measurement first, because the shape of the code suggested the wrong culprit.
Three candidate hot spots were timed directly (release build, ~1.2k-block note,
one character typed per frame):

| Stage | Cost per keystroke | Verdict |
| :--- | ---: | :--- |
| `Transaction::apply` (two `Doc` clones) + `History::push` | ~0.27 ms | not the problem |
| `chrome::build` (the `optics-ui` tree, notes panel) | ~0.05 ms | not the problem |
| `Store::save_document` (wipe + re-insert blocks + FTS) | ~3.6 ms | amortised, off the keystroke path |
| `EditorView::paint` | **~60–70 ms** | **the problem** |

The painter was the whole budget, and inside it the cost was `EditorView::
layout`: every frame re-derived **every** block — `Projection::of` (shape +
inline scan + elision map), `slot_widths` (marker shaping per run), and
`engine.wrap` (a shaper pass per atom of every block). The existing `CacheKey`
was all-or-nothing: any doc revision bump threw the entire laid-out document
away, so a single keystroke re-wrapped a 1200-block note.

A revision-keyed cache cannot be made fine-grained by adding fields: the
revision is one integer for the whole document, while the *inputs* of a block's
layout are per block. The moment the key is document-wide, the answer is
document-wide.

There is a second, quieter cost of the same design: `CacheKey` also carried
`focus_offset`/`anchor_offset`, so plain caret motion (which the projection
consults to decide which atoms are revealed) discarded the layout even when no
atom boundary was crossed — every arrow key re-wrapped the document too.

---

## Decision Drivers

- **A keystroke must cost one block, not N.** Interactive typing has a ~8 ms
  budget at 120 Hz; the lag must not scale with note length for the common
  case.
- **No invalidation bookkeeping.** ADR-0026 established the rule for repaint:
  an answer that every mutation site must remember to update will eventually be
  forgotten. Layout reuse must follow the same rule.
- **Reuse must be exact, not approximate.** A reused block must be the very
  geometry the painter and hit-tester consumed last frame; a "close enough"
  reuse silently desynchronises the caret from the glyphs.
- **Nothing the layout reads may be missing from the key.** A missing term is
  a stale-pixel bug that appears only on the interaction that changes it.

---

## Decision Outcome

### 1. `LaidBlock` records the inputs it was derived from

Each laid block carries a `BlockKey`:

```rust
struct BlockKey {
    src: String,          // the block's full source
    kind, indent, literal // the derived structure
    sel: Option<(usize, usize)>, // reveal state (source offsets, when touched)
    slot_w: f32,          // per-run marker gutter
    text_x: f32,          // content column
    avail: f32,           // wrap width
    body_px: f32,         // font size
    scale: f32,           // device-pixel scale
}
```

`src` is the string, not a hash. Two different sources can conceal to the same
content flow (different delimiter bytes under a concealed atom), so only the
bytes themselves answer "is this still the same block?". The comparison is a
`memcmp` per block — hundreds of them cost less than one `wrap`.

### 2. `layout` re-derives only the blocks that moved

The previous vector is taken (not cleared) and walked in step with the document.
A block whose id, source, structure, reveal state, columns, body size and scale
all match re-adopts its old `LaidBlock` **by move**, recomputing only its `y`
(the sum of everything above it). A mismatch re-derives that block and every
block after it — position is part of the test precisely so that an insertion or
removal earlier in the document cannot let a shifted source be reused under the
wrong identity.

Every case therefore has one code path: "does the key still describe this
input?" is the invalidation, and a new mutation path cannot forget it.

### 3. `CacheKey` is a cheap gate, not the authority

`CacheKey` still short-circuits the whole walk when nothing at all can have
changed (same revision, page, font, scale and selection). It gained `page_x` and
`scale`, both of which the columns/metrics genuinely read: on a window wide
enough for `MEASURE_EM` to bind, the column width stops changing while the
centred left edge keeps moving, so keying on the width alone left the column
behind on resize; and hinting makes advances non-linear in scale, so a HiDPI
change has to re-wrap.

### Invariants & Behavioral Boundaries

- **`[INV-BLOCK-12] Incremental Layout Is Derived`**: a block is re-derived iff
  at least one input in its `BlockKey` differs, and an unchanged block's laid
  record (`proj`, `lines`, `h`, `text_x`, …) is reused byte-for-byte rather
  than re-derived to an equal-looking copy.
  - *Mechanism*: `editor_view::layout` compares against the previous
    `LaidBlock`'s key; `a_keystroke_re_wraps_only_the_edited_block`,
    `a_caret_move_reuses_every_block`,
    `a_geometry_change_re_wraps_unchanged_blocks`,
    `revealing_an_atom_re_derives_its_block` assert it from both directions.

---

## Consequences

### Positive

- A keystroke in a 1200-block note went from **~60–70 ms** of canvas work to
  **~1–2 ms** of `record` + ~0.3 ms of `build` (measured through the app's own
  callbacks in a release build), and the cost no longer scales with document
  length for the common case (typing inside one block).
- Caret motion is free again: arrows no longer re-wrap the document, because a
  block whose reveal state did not change re-adopts its layout.
- Shared by both rendering paths: `hit_test`, `visual_vertical` and
  `visual_line_range` read the same retained records, so hit-testing a reused
  block is exact rather than approximate.
- The incremental path is also the *correct* path: reuse can only happen when
  the recorded inputs match, so a wrong reuse is a missing key term (a test
  failure), never a silently drifted geometry.

### Negative & Trade-offs

- Each laid block retains its source string, so a document holds roughly twice
  its text in memory (source + key). At the sizes Terse targets this is a
  few hundred KiB; a future `Arc<str>` or a revision-stamped `Block` would
  remove the copy without changing the mechanism.
- The key is a hand-maintained list of the layout's inputs. Adding a term to
  `layout` (a new metric, a theme-dependent wrap) requires adding it to
  `BlockKey`; the four tests above are the tripwire, but the compiler cannot
  catch a *missing* term.
- Blocks after an edit in an earlier block still re-derive their `y` walk (not
  their wrapping). Vertical geometry is cumulative by nature; a block-relative
  offset scheme could avoid even that, and is not worth the indirection today.

---

## Rejected Alternatives & Negative Knowledge

### 1. Keep the document-wide `CacheKey` and make the shaper faster

- **Why considered**: it is the smallest possible change — the lag looked like
  "the text engine is slow", and `engine.wrap` is where the time goes.
- **Why rejected & failure mode**: the cost is not per-glyph, it is per
  *document per frame*. The shaper's own layout cache saturates
  (`TXT_LAYOUT_CACHE_MAX` 4096 entries) on a few-thousand-atom document, after
  which warm measurement costs as much as cold, so no shaper-side optimisation
  changes the asymptotics. Measured: 1000 distinct short strings measured
  warm cost as much as cold once the table was full.

### 2. Cache by `(block id, source hash)`

- **Why considered**: a hash is cheap to compute and cheap to compare, and
  would let the key avoid holding the source at all.
- **Why rejected & failure mode**: a hash still has to be computed from the
  source *and* the source has to be read to compute it, so the saving is one
  allocation, not one memcmp — while a hash collision silently reuses the wrong
  geometry (undetectable, and it corrupts the caret-to-glyph mapping rather than
  producing an obvious visual break).

### 3. Reuse only the blocks above/below the viewport ("virtualise the layout")

- **Why considered**: it directly targets the reported symptom, and the paint
  loop already culls off-screen blocks.
- **Why rejected & failure mode**: culling is a *paint* decision, but layout is
  consumed by hit-testing, vertical caret motion and `content_height` — all of
  which need the whole document's geometry. Skipping the layout of off-screen
  blocks would make `Down` at the viewport edge land in un-laid geometry, and
  `content_height` (hence scroll limits) would be wrong. It also does nothing
  for a keystroke *inside* the visible region, which is the case that lags.

### 4. Move layout off the UI thread

- **Why considered**: it would keep the frame cadence smooth regardless of
  layout cost.
- **Why rejected & failure mode**: the shaper (`optics_text::Text`) is
  thread-affine and device-backed, and the caret must be painted against the
  geometry of the frame that is on screen — so an async layout either needs a
  second device context (double the atlas, a sync point per keystroke) or
  paints the caret against stale geometry for a frame. It also hides the
  underlying N-per-keystroke cost instead of removing it, and would have masked
  the geometry terms (`page_x`, `scale`) that this ADR fixed.

---

## Verification

- `cargo test -p terse-app` — four incremental-layout tests (see
  `[INV-BLOCK-12]`) plus the 28 existing geometry/pixel tests, which run over
  the same layout path.
- `cargo clippy --workspace --all-targets` — clean, including the workspace's
  "unused dependency" manifest warning that this change removed from
  `terse-store`.
- Manual: a 1200-block note typed into at 120 Hz presents continuous keystrokes
  with the probe harness reporting `build ≈ 0.3 ms`, `record ≈ 1–2 ms` per
  typed frame (release), versus `record ≈ 60–70 ms` before the change.
