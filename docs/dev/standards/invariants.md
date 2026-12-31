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
  depend on `terse-store` or any Optics or Portico crate.
  - *Mechanism*: `crates/terse-editor/Cargo.toml` lists only `magimark` and
    `unicode-segmentation`, enforced by `cargo tree` in
    `scripts/check_persistence.py`. The core CI track builds `magimark`, `terse-editor` and
    `terse-store` without native graphics libraries. Bundled SQLite requires a C
    compiler.
- **`[INV-ARCH-03] Decoupled Store & Editor`**. Persistence uses the editor's
  document model, source import and pure title derivation. The editor never
  calls the store.
  - *Mechanism*. Cargo requires an acyclic dependency graph. The
    `terse-store → terse-editor` dependency prevents the reverse edge.
- **`[INV-ARCH-04] Integrated Layout & Render Pipeline`**: word wrapping,
  line-box sizing, Markdown block layout, painting, and hit-testing stay
  cohesive inside `terse-render` beside glyph shaping and display-list
  recording, rather than becoming separate layout and paint crates.
  - *Mechanism*: `terse-render/src/layout.rs` and `terse-render/src/markdown/`
    are the sole wrap, layout, paint, and hit-test implementations shared by
    both `MarkdownView` and `EditorView`.
- **`[INV-ARCH-05] Zero-Dependency Pure Markdown Core`**
  ([ADR-0016](../../adr/0016-decoupled-markdown-and-rendering-crates.md)):
  `magimark` has zero external dependencies, forbids `unsafe`, and has no
  knowledge of editor identities (`BlockId`/`Selection`), storage URI schemes
  (`blob://`), or graphics backends.
  - *Mechanism*: The compiler enforces `#![forbid(unsafe_code)]` in
    `crates/magimark/src/lib.rs`. The persistence gate checks normal and build
    dependencies with `cargo tree`.
- **`[INV-ARCH-06] Standalone Optics Markdown Renderer`**
  ([ADR-0016](../../adr/0016-decoupled-markdown-and-rendering-crates.md)):
  `terse-render` depends only on `magimark`, `optics-gfx`, `optics-text`, and
  `unicode-segmentation` at runtime. The dependency check excludes
  `terse-editor`, `terse-store` and all Portico crates. Read-only `MarkdownView` and live
  `EditorView` share `DocumentLayout` verbatim.
  - *Mechanism*: `crates/terse-render/Cargo.toml`, `cargo tree` checks in
    `scripts/check_persistence.py`, and standalone `MarkdownView` GPU pixel
    tests in `terse-render`.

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
  - *Mechanism*: `magimark::projection` tests over the touched set;
    `chrome_and_revealed_marker_are_mutually_exclusive` in `editor_view`.
- **`[INV-SPAN-04] Real Glyph Navigation`**: inside a touched span every offset is
  an ordinary caret position — arrows, selection and deletion treat delimiter
  bytes as content bytes. Elided delimiters are atomic in the projection.
  - *Mechanism*: `EditorView::{hit_test, visual_line_range, visual_vertical}`
    all read the single set of painted `VisualLine`s (no shadow `source_rows`
    re-wrap). Vertical keyboard movement preserves a viewport pixel goal
    (`VerticalGoal::Pixel`, with `VerticalGoal::Source` fallback before first
    layout) and uses the same prefix coordinates on either side of a focus change.
    Covered by `soft_wrap_has_two_distinct_reachable_caret_positions`,
    `visual_line_range_respects_concealed_long_link_url`, and
    `arrow_up_from_an_empty_list_item_stays_after_the_prefix`.
- **`[INV-SPAN-05] Pure Projection`**: the projection is a pure function of
  (text, spans, focus, prefix); caret motion and rendering never mutate
  `Block.text`.
  - *Mechanism*: `magimark::Projection::project` takes `&str` and an
    optional local focus range; the cache key in `EditorView` includes the
    selection offsets, so nothing is written back.

The [editing checks](editing-semantics.md) exercise text boundaries, IME
commits, selection coverage and deletion through the public commands.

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

- **`[INV-BLOCK-09] Stable prefix geometry`** — Lists, quotes and headings
  reserve the measured source prefix, including its separator, in both states.
  Revealing only the prefix preserves the body origin, wrap width and row
  boundaries. The gutter exposes the original bytes throughout the first
  logical source line, including soft wraps. Consecutive ordered items of
  equal depth share a column. Heading markers can use the left margin.
  Fenced containers keep their dedicated header band.
  - Covered by `prefix_reveal_preserves_body_geometry_and_caret_stops`,
    `source_line_reveal_survives_soft_wrap_and_stops_at_newline` and the
    `bullet_reveal_preserves_body_pixels` pixel test.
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
  slot width, content column, wrap width, body size, device scale, image handling and dimensions)
  differs. An unchanged block's laid record and cached marker width
  (`own_marker_w`) are *reused*, not re-derived, and paint-only setting changes
  never clear retained block layouts.
  - *Mechanism*: `terse_render::DocumentLayout::layout` compares each block
    against the previous frame's `LaidBlock` inputs (`a_keystroke_re_wraps_only_the_edited_block`,
    `a_caret_move_reuses_every_block`,
    `a_geometry_change_re_wraps_unchanged_blocks`,
    `revealing_an_atom_re_derives_its_block`,
    `paint_only_settings_preserve_retained_layout_cache`,
    `markdown_view_streaming_append_reuses_unchanged_blocks_by_move`).

`[INV-BLOCK-12]` is declared by
[ADR-0002](../../adr/0002-incremental-block-relayout.md) and amended by
[ADR-0010](../../adr/0010-live-markdown-engine-overhaul.md).

- **`[INV-BLOCK-13] Visible breaks and plain source`** from
  [ADR-0013](../../adr/0013-editor-breaks-and-plain-text-exchange.md).
  In prose a selected block boundary and an internal LF each copy as one LF.
  Only the boundary adds paragraph spacing. Wrapping adds no bytes.
  - Enforced by `enter_and_shift_enter_differ_in_structure_but_copy_the_same_source`,
    `explicit_break_uses_line_leading_and_block_boundary_adds_prose_gap`,
    `soft_wrap_has_two_distinct_reachable_caret_positions` and
    `cut_and_undo_restore_both_kinds_of_break_and_the_selection`.
  - The [selection and transport proposal](../../adr/0014-selection-boundaries-and-clipboard-integrity.md)
    adds pixel verification in `selected_separators_paint_once_even_when_both_local_ranges_are_empty`
    and checks the source range in `copy_delete_and_undo_agree_at_every_selection_boundary`.

## 6. Application Lifecycle & Frame Pacing

- **`[INV-APP-02] Deterministic Host Lifecycle Envelope`**: device-backed
  rendering resources are created in portico-app's `on_start` hook and dropped in
  `on_stop` while the borrowed `optics_gfx::Device` is still valid.
  - *Mechanism*: `portico_app::Application::builder(config).on_start(...).on_stop(...).run(build)`
    in `App::run`; `start` builds `TextEngine` from `host.optics_gfx_device()`
    and registers the chrome icons on `host.ui()`, `stop` releases the cached
    display list, GPU image textures, device handle, `TextEngine`, and icon IDs.
- **`[INV-APP-06] Demand-Driven Quiescence`**: Terse does not invoke
  `portico_window::request_animation_frame()` on static document or idle caret
  frames. Instead it embeds an immutable `optics_gfx::DisplayList` via
  `Frame::viewport` (re-recording only when the derived `editor_dl_signature`
  changes) and schedules exact one-shot deadlines with
  `portico_window::schedule_wake_ms()` (pausing blink wakes when the compositor
  marks the window `suspended`). Image workers request a frame on completion.
  Actual presentation rates depend on the host and compositor.
  - *Mechanism*: `App::editor_signature` / `App::editor_dl_signature` in
    `app.rs` hashes every paint-affecting input (including all visual settings),
    and `ImageCache` pins active viewport-window textures while suppressing
    repeated requests for evicted textures and missing attachments.
    `EditorView` recalculates the active set after reflow, resize or scrolling.
    See `editor_signature_tracks_all_paint_affecting_settings`,
    `visible_image_hashes_respects_viewport_and_prefetch_window` and
    `missing_images_over_budget_settle_until_the_window_changes`.

## 7. Domain Contracts (no tag)

[ADR-0006](../../adr/0006-self-contained-workspaces.md) defines the workspace
boundary. [ADR-0007](../../adr/0007-document-commit-protocol.md) defines the
commit and acknowledgement protocol, amended by
[ADR-0009](../../adr/0009-empty-workspace-and-optional-open-document.md) for
empty workspaces and optional open-document sessions.
[ADR-0008](../../adr/0008-persistence-regression-guards.md) defines the
[compatibility and recovery checks](persistence-guardrails.md).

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
- **Lifecycle.** A failed flush blocks navigation. Trashing the last active
  note leaves the workspace empty without synthesizing a replacement; when
  another active note exists, a failed replacement load rolls back trashing the
  active note. Busy failures schedule retry. A failed final save attempts
  separate draft recovery and causes a nonzero exit.
  See `failed_flush_aborts_document_switch`,
  `failed_replacement_keeps_the_active_draft_and_rolls_back_the_trash`,
  `trashing_last_note_leaves_empty_workspace`,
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
