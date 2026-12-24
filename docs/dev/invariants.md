# System Invariants & Architectural Red-Lines

This page is the index of invariant tags that are actually **declared and
enforced** in this repository. It records the definition, the declaring ADR (when
applicable), and the mechanism that fails when the invariant is violated.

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

## 3. Architectural Boundaries

- **`[INV-ARCH-01] Zero Junk Drawer Rule`**: no crate may be named `core`,
  `common`, `util`, or `misc`.
  - *Mechanism*: crate names are fixed in the workspace `members` list.
- **`[INV-ARCH-02] Pure Headless Editor Engine`**: `terse-editor` must never
  depend on `optics-gfx`, `optics-text`, `optics-ui`, or `optics-window`.
  - *Mechanism*: `crates/terse-editor/Cargo.toml` lists only
    `unicode-segmentation`. The core CI track builds the editor and store
    without native Optics libraries. Bundled SQLite requires a C compiler.
- **`[INV-ARCH-03] Decoupled Store & Editor`**. Persistence uses the editor's
  document model, source import and pure title derivation. The editor never
  calls the store.
  - *Mechanism*. Cargo requires an acyclic dependency graph. The
    `terse-store → terse-editor` dependency prevents the reverse edge.
- **`[INV-ARCH-04] Integrated Layout & Render Pipeline`**: word wrapping,
  line-box sizing and hit-testing stay cohesive inside `terse-render` beside
  glyph shaping and painting, rather than becoming a separate layout crate.
  - *Mechanism*: `terse-render/src/layout.rs` is the only wrap implementation,
    and `EditorView` measures and hit-tests through it.

## 4. Inline Atom Tier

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
  - *Mechanism*: `EditorView::hit_test` follows painted spans. Vertical keyboard
    movement counts graphemes in the wrapped Markdown source, including hidden
    delimiters. Short rows preserve the goal column for the next move.
- **`[INV-SPAN-05] Pure Projection`**: the projection is a pure function of
  (text, spans, selection, prefix); caret motion and rendering never mutate
  `Block.text`.
  - *Mechanism*: `Projection::of(block)` takes `&Block`; the cache key in
    `EditorView` includes the selection offsets, so nothing is written back.

`INV-SPAN-06`..`10` cover position algebra, IME, and deletion semantics.

## 5. Block Tier

- **`[INV-BLOCK-01] Source Authority`**: `Block.text` holds the block's complete
  Markdown source, and no field stores a competing structural representation.
  - *Mechanism*: `Block` is `{ id, text }`; schema v4 drops `kind`, `kind_param`
    and `indent` (`step_v3_to_v4`).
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

- **`[INV-BLOCK-09] Active line geometry`** — The editor shows a line prefix
  throughout its logical source line, including soft wraps. The prefix starts
  at the plain paragraph origin and includes the exact leading whitespace
  and separator. Preview gutters apply only to inactive lines. A fenced
  container keeps its dedicated header band.
  - Covered by `active_prefix_uses_plain_text_geometry_even_next_to_wider_markers`,
    `source_line_reveal_survives_soft_wrap_and_stops_at_newline` and the
    `list_prefix_starts_where_a_plain_dash_starts` pixel test.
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
    `typed_indent_has_distinct_caret_stops`.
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

`[INV-BLOCK-12]` is declared by
[ADR-0002](../adr/0002-incremental-block-relayout.md).

## 6. Application Lifecycle & Frame Pacing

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
  - *Mechanism*: `App::canvas_signature` / `App::painted_signature` in `app.rs`:
    the repaint answer is derived from the painter's inputs, so no mutation site
    can silently forget to request a frame.

## 7. Domain Contracts (no tag)

[ADR-0006](../adr/0006-self-contained-workspaces.md) defines the workspace
boundary. [ADR-0007](../adr/0007-document-commit-protocol.md) defines the
commit and acknowledgement protocol. [ADR-0008](../adr/0008-persistence-regression-guards.md)
defines the [compatibility and recovery checks](persistence-guardrails.md).

- **Ownership.** The store holds a per-file writer lease for the lifetime
  of the connection. Opening a missing previously used path requires explicit
  recovery or creation. Covered by
  `writer_lease_is_per_file_and_missing_workspaces_are_not_silently_replaced`.
- **Admission and evolution.** Probe identity and schema before changing
  journal mode. Upgrade a private copy, validate it and keep a rollback image.
  See `unrelated_and_future_databases_are_rejected_byte_for_byte`,
  `interrupted_wal_publication_can_be_retried_from_the_old_version` and
  `every_released_format_upgrades_without_losing_data`.
- **Versioned writes.** Acknowledgement follows commit. A note save compares
  its session, document, active state and base version. Content, allocator,
  title, search and attachment references change together. Covered by
  `edits_compare_the_loaded_head_and_ack_only_the_exact_retry` and
  `sqlite_full_rolls_back_the_document_and_allows_retry`. An independent
  reference model checks identity, content and revisions through undo and
  restoration in `document_lifecycle_matches_reference_across_reopens_and_restores`.
- **Lifecycle.** A failed flush blocks navigation. A failed replacement
  rolls back trashing the active note. Busy failures schedule retry. A failed
  final save attempts separate draft recovery and causes a nonzero exit.
  See `failed_flush_aborts_document_switch`,
  `failed_replacement_keeps_the_active_draft_and_rolls_back_the_trash`,
  `autosave_retries_from_error` and
  `conflict_on_exit_saves_a_discoverable_draft_without_overwriting_the_note`.
- **Recovery.** A normal snapshot must stand alone. Only verified recovery
  points from the same rotation can expire. See
  `verified_restore_includes_committed_wal_and_assets_and_never_overwrites`,
  `production_rotation_only_counts_complete_owned_snapshots`,
  `failed_media_check_preserves_every_recovery_point_until_repaired` and
  `unresolved_references_never_displace_resolved_recovery_points`.
- **File publication.** Exports cannot replace a neighbour's database,
  recovery draft or managed snapshot. Covered by
  `exports_preserve_neighbours_and_recovery_images_but_can_replace_markdown`
  and `portable_export_respects_reserved_or_redirected_asset_directories`.
- **Collection.** A file-backed destructive pass needs a verified, independent
  pre-GC snapshot. Missing references block deletion. See
  `failed_preimage_verification_blocks_collection_and_rolls_back_its_repairs`
  and `destructive_collection_keeps_a_verified_standalone_preimage`.

## 8. Documentation Boundary

The public/internal split (`docs/{tutorials,how-to,reference,explanation}/` must
never link into `docs/dev/**`) is enforced mechanically by
`docgov check` under its `INV-LINT-02` rule, not by a repository-declared
`INV-` tag.
