# System Invariants & Architectural Red-Lines

This page is the index of invariant tags that are actually **declared and
enforced** in this repository. It records the definition, the declaring ADR, and
the mechanism that fails when the invariant is violated. The policy for *what
qualifies* as a tag lives in
[Invariant Policy](../dev/standards/invariants.md).

## 1. Core Principle: Mechanisms Over Exhortations

**The Golden Rule**:

> **If a rule has neither a compiler-level proof nor an automated test
> assertion, it is NOT an invariant — it is merely an aspiration.**

A tag that appears here must name the mechanism that enforces it. A rule with no
mechanism is listed below as a domain contract or an implementation note instead,
and carries no `INV-` identifier.

## 2. Constraint Admissibility Matrix

| Category | Definition & scope | Identifier policy | Enforcement |
| :--- | :--- | :--- | :--- |
| **System Invariant** | Structural red-line with cross-boundary blast radius. | `[INV-<DOMAIN>-NN]`, declared in the ADR that establishes it. | Cargo edges, dedicated tests, or Rust types |
| **Domain Contract** | State-machine or behavioural rule inside one crate. | No tag; a named type. | `enum` variants, guards, unit tests |
| **Design Specification** | Styling, margins, colours, typography metrics. | No tag; a constant. | `terse-render` theme and layout constants |
| **Implementation Note** | Local workaround or font-fallback edge case. | No tag; a comment. | A test beside the code |

## 3. Architectural Boundaries — declared by [ADR-0016](../adr/0016-headless-editor-engine-and-crate-decomposition.md)

- **`[INV-ARCH-01] Zero Junk Drawer Rule`**: no crate may be named `core`,
  `common`, `util`, or `misc`.
  - *Mechanism*: crate names are fixed in the workspace `members` list.
- **`[INV-ARCH-02] Pure Headless Editor Engine`**: `terse-editor` must never
  depend on `optics-gfx`, `optics-text`, `optics-ui`, or `optics-window`.
  - *Mechanism*: `crates/terse-editor/Cargo.toml` lists only
    `unicode-segmentation`; adding a graphics edge does not compile. The `core`
    CI track additionally builds this crate with no C toolchain.
- **`[INV-ARCH-03] Decoupled Store & Editor`**: `terse-store` may see only the
  passive `terse-editor::model` data types it persists — no editor logic.
  - *Mechanism*: the store's dependency is `terse-editor` as a library, not a
    reverse edge; there is no `editor → store` dependency in the graph.
- **`[INV-ARCH-04] Integrated Layout & Render Pipeline`**: word wrapping,
  line-box sizing and hit-testing stay cohesive inside `terse-render` beside
  glyph shaping and painting, rather than becoming a separate layout crate.
  - *Mechanism*: `terse-render/src/layout.rs` is the only wrap implementation,
    and `EditorView` measures and hit-tests through it.

## 4. Inline Atom Tier — declared by [ADR-0021](../adr/0021-inline-atom-integrity-and-lifecycle.md)

- **`[INV-SPAN-01] Source Authority`**: `Block.text` is the single inline
  authority and preserves every delimiter byte the user typed. No component may
  store a competing representation (no mark spans, no pending delimiters, no
  materialized/collapsed duplicates).
  - *Mechanism*: `terse_store::tests::inline_source_persists_verbatim`;
    `toggle_mark_wraps_then_unwraps_source` asserts the delimiters are real text.
- **`[INV-SPAN-02] Atomic Integrity`**: a span exists iff its delimiters are
  balanced and boundary-valid. Breaking a pair degrades the remnant to literal,
  unstyled text in the same frame; completing one styles it immediately.
  - *Mechanism*: `span::tests::broken_pair_is_literal`,
    `escaped_delimiters_are_literal`, `padded_inner_stays_literal`.
- **`[INV-SPAN-03] Edge-Inclusive Touch`**: a span is *touched* iff the selection
  intersects `[start, end]` inclusively. Touched atoms show delimiters; untouched
  atoms elide them.
  - *Mechanism*: `terse_editor::projection` tests over the touched set;
    `chrome_and_revealed_marker_are_mutually_exclusive` in `editor_view`.
- **`[INV-SPAN-04] Real Glyph Navigation`**: inside a touched span every offset is
  an ordinary caret position — arrows, selection and deletion treat delimiter
  bytes as content bytes. Elided delimiters are atomic in the projection.
  - *Mechanism*: `EditorView::hit_test` / `visual_vertical` measure through the
    same span segmentation as the draw path.
- **`[INV-SPAN-05] Pure Projection`**: the projection is a pure function of
  (text, spans, selection, prefix); caret motion and rendering never mutate
  `Block.text`.
  - *Mechanism*: `Projection::of(block)` takes `&Block`; the cache key in
    `EditorView` includes the selection offsets, so nothing is written back.

`INV-SPAN-06`..`10` (position algebra, IME and deletion semantics) are declared
in the same ADR and documented with their enforcement in the
[Live Preview Engine](../explanation/wysiwyg-live-preview-engine/README.md)
chapters.

## 5. Block Tier — declared by [ADR-0022](../adr/0022-block-tier-source-authority.md)

- **`[INV-BLOCK-01] Source Authority`**: `Block.text` holds the block's complete
  Markdown source, and no field stores a competing structural representation.
  - *Mechanism*: `Block` is `{ id, text }`; schema v4 drops `kind`, `kind_param`
    and `indent` (`migrate_v3_to_v4`).
- **`[INV-BLOCK-02] Derived Kind`**: `BlockKind` is a pure function of the text
  (`block::shape`); it is never persisted and never mutated independently.
  - *Mechanism*: `block::tests` derive every kind from text; `set_block_kind`
    rewrites text rather than a field.
- **`[INV-BLOCK-04] Tier Ordering`**: block parsing precedes inline scanning, and
  inline spans are computed over `content`, never overlapping the marker.
  - *Mechanism*: `block::shape` then `span::scan`; `Block::spans()` returns source
    coordinates scanned over content and shifted by the marker length.
- **`[INV-BLOCK-05] Structural Edits Are Text Edits`**: demote, promote, indent,
  split, merge and fence edits all operate on bytes, so they undo, save, search
  and copy through the same path as typing.
  - *Mechanism*: `set_block_kind_reaches_every_kind_from_a_paragraph`;
    `source_survives_round_trip_verbatim`.

- **`[INV-BLOCK-09] Slot Invariance`**: for a kind whose slot is `Gutter` or
  `Band`, revealing its marker changes neither the content flow nor any block
  column (`indent_x`, `marker_x`, `text_x`, `avail`).
  - *Mechanism*: `projection::tests::a_slotted_marker_never_enters_the_flow`;
    `editor_view::columns` takes no selection and no marker text, so no reveal can
    reach it; `the_columns_do_not_depend_on_the_marker_or_the_selection`.
- **`[INV-BLOCK-10] No Synthesised Marker Content`**: a slot paints either the
  source's own bytes or an ornament derived from the kind. The view never invents
  a number, a language or a marker.
  - *Mechanism*: `Chrome::Number` carries no value (digits come from
    `BlockShape::ordered_number`); `bumping_a_marker_is_total_and_preserves_its_shape`;
    the badge reads `BlockShape::language` (`[INV-BLOCK-08]`).
- **`[INV-BLOCK-11] Slot Reachability`**: every byte of a revealed marker is a
  caret position, a click target and a `Home` target, painted at the byte it is
  over.
  - *Mechanism*: `EditorView::{line_x, line_byte, slot_x, slot_byte}` and
    `visual_line_range` share one geometry path with the painter;
    `the_slot_right_aligns_a_gutter_marker`.
- **`[INV-BLOCK-12] Incremental Layout Is Derived`**: a block is re-derived iff
  at least one input in its `BlockKey` (source, derived structure, reveal state,
  slot width, content column, wrap width, body size, device scale) differs. An
  unchanged block's laid record is *reused*, not re-derived to an equal-looking
  copy, so a keystroke re-wraps one block instead of the document.
  - *Mechanism*: `editor_view::layout` compares each document block against the
    previous frame's `LaidBlock` key (`a_keystroke_re_wraps_only_the_edited_block`,
    `a_caret_move_reuses_every_block`,
    `a_geometry_change_re_wraps_unchanged_blocks`,
    `revealing_an_atom_re_derives_its_block`).

`INV-BLOCK-09`..`12` are declared by
[ADR-0024](../adr/0024-marker-slots-and-reveal-invariant-geometry.md) and
[ADR-0028](../adr/0028-incremental-block-relayout.md); the remaining
`INV-BLOCK-01`..`08` are declared by
[ADR-0022](../adr/0022-block-tier-source-authority.md).

## 6. Application Lifecycle & Frame Pacing — declared by [ADR-0023](../adr/0023-synchronize-with-optics-v0-0-74-lifecycle-and-standards.md), [ADR-0025](../adr/0025-demand-driven-frame-pacing-and-opaque-wayland-surface.md)

- **`[INV-APP-02] Deterministic Host Lifecycle Envelope`**: device-backed
  rendering resources are created in optics-window's `start` hook and dropped in
  `stop` while the borrowed `optics_gfx::Device` is still valid.
  - *Mechanism*: `optics_app::Application::run_with_lifecycle` in `App::run`;
    `start` builds `TextEngine` from `host.optics_gfx_device()` and registers the
    chrome icons on `host.ui()`, `stop` sets `app.engine = None` and clears the
    icon ids.
- **`[INV-APP-06] Demand-Driven Quiescence`**: Terse does not invoke
  `optics_window::request_animation_frame()` on static document or idle caret
  frames. Static frames declare `optics_window::record_mark_static()`,
  guaranteeing 0 fps compositor presentation during idle viewing.
  - *Mechanism*: `App::canvas_signature` / `App::painted_signature` in `app.rs`
    ([ADR-0026](../adr/0026-repaint-is-derived-not-declared.md)): the repaint
    answer is derived from the painter's inputs, so no mutation site can
    silently forget to request a frame.

## 7. Domain Contracts (no tag)

These are enforced, but they are single-subsystem rules and deliberately carry no
`INV-` identifier:

- **Single-instance workspace lock**: `InstanceLock::acquire` takes an exclusive
  `fs2` lock on `<data-dir>/terse.lock`, and `main` exits `1` when it is held.
  Tests: `second_acquire_is_rejected_and_release_allows_reacquire`,
  `independent_directories_do_not_conflict`.
- **Unflushed buffers are never dropped**: `SaveState::Error` retries on
  `SAVE_RETRY_DELAY` and a document switch that cannot flush stays put.
  Tests: `autosave_policy`, `failed_flush_aborts_document_switch`.
- **Forward-only migrations**: `schema::migrate` returns
  `StoreError::Downgrade` when the on-disk version exceeds `SCHEMA_VERSION`.
  Test: `downgrade_is_refused`.
- **Durable multi-statement writes**: every mutation commits in one transaction,
  and exports use `write_atomic` (temp + fsync + rename + parent-dir fsync).
  Tests: `failed_save_leaves_no_partial_state`,
  `write_atomic_replaces_content_and_leaves_no_temp`.

## 8. Documentation Boundary

The public/internal split (`docs/{tutorials,how-to,reference,explanation}/` must
never link into `docs/dev/**`) is enforced mechanically by
`docgov check` under its `INV-LINT-02` rule, not by a repository-declared
`INV-` tag. See [Taxonomy](standards/taxonomy.md).
