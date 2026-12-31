---
id: ADR-0016
title: "Standalone magimark Markdown core and decoupled Optics rendering engine"
status: accepted
date: 2026-12-29
scope: [app, editor, render, docs, dev]
superseded_by: null
negative_knowledge: true
---

# ADR-0016: Standalone magimark Markdown core and decoupled Optics rendering engine

- Status: Accepted
- Date: 2026-12-29
- Deciders: Terse Architecture Working Group
- Consulted: App shell, Render, Editor, Store

---

## Context and Problem Statement

After the unified live Markdown engine overhaul ([ADR-0010](0010-live-markdown-engine-overhaul.md))
and reading-layout work ([ADR-0012](0012-reading-layout-and-font-default.md)),
Terse's Markdown parsing and rendering stack had matured into a fast,
self-contained engine supporting nested CommonMark inline formatting, GFM pipe
tables, inline and 2D display LaTeX math, zero-dependency lexical syntax
highlighting, and CJK/Latin mixed-script typography.

However, the code was split across the workspace in a way that prevented reuse
by sibling applications (such as `nuo-desktop`) and accumulated coupling inside
the desktop client:

1. **Pure Markdown analysis was embedded inside `terse-editor`.**
   Block derivation, inline scanning, lexical syntax highlighting, LaTeX math
   parsing, and source-authoritative projection lived alongside Terse's editing
   state machine (`Editor`, `Transaction`, `History`, `Clipboard`,
   `Doc`/`BlockId`). `Projection` also took `(Option<Selection>, BlockId)` and
   hardcoded Terse's `blob://<sha256>` URI scheme to conceal inline image
   syntax, preventing pure Markdown consumers or standalone renderers from
   using it without pulling in Terse's editor model.
2. **All Markdown layout and GPU rendering lived inside `terse-app`.**
   `crates/terse-app/src/editor_view.rs` had grown past 5,500 lines, mixing
   Markdown typography, GFM table layout/painting, 2D display-math
   layout/painting, code-card and inline-pill rendering, and hit-testing
   directly with `terse_store::Settings`, `terse_store::BlobHash`,
   `ImageCache`, IME composition, caret blinking, and editor scrolling.
3. **`terse-render` mixed document tokens with Terse window-chrome tokens.**
   `terse_render::Theme` bundled application shell surfaces (`rail`, `sidebar`,
   `status_bar`, `card`, `surface_sunken`, semantic chrome status tints) into
   the same palette struct as Markdown ink and syntax colours, while
   `terse-render` itself knew nothing about Markdown blocks or documents.

Sibling applications need the pure-Rust Markdown engine immediately (without
Optics version coupling, SQLite, or Terse's editor engine), while Optics
applications using `optics-gfx`/`optics-text` need a standalone GPU Markdown
renderer free of Terse's store and sidebar chrome.

---

## Decision

Extract the pure-Rust Markdown engine into the standalone sibling repository
**`magimark`** (`../magimark`, zero external dependencies) and decouple
`terse-render` into a standalone Optics Markdown rendering engine:

```text
                magimark  (standalone repo, zero dependencies, std only)
                 /    \
                /      \
      terse-editor    terse-render  (optics-gfx + optics-text + magimark)
           |                \
      terse-store            \
                \            /
                 \          /
                  terse-app  (desktop shell, AppTheme, slim EditorView)
```

### 1. Extract standalone `magimark` crate (`../magimark`)

- Create standalone repository `../magimark` (`#![forbid(unsafe_code)]`,
  `unwrap_used`/`expect_used`/`panic = "deny"`, zero dependencies) containing:
  - `line`: UAX #14 explicit line-break helpers (`has_line_break`, `logical_lines`).
  - `block`: `BlockKind`, `BlockShape`, `shape`, `parse_table`, `split_blocks`
    (lossless multi-line block grouping for fences and GFM tables), and
    `band_text`.
  - `document`: read-only document block parser (`parse_document`,
    `DocumentBlock`, `ListMarker`) built on `split_blocks`/`shape`/`parse_table`
    for streaming chat timelines, docs panels, and CLIs.
  - `span`: single-pass $O(N)$ nested inline Markdown scanner (`scan`,
    `scan_detailed`, `wrap`, `unwrap`, `delimiters`).
  - `syntax`: zero-dependency $O(N)$ lexical syntax highlighter (`highlight`).
  - `math`: inline LaTeX Unicode substitutions (`inline_substitutions`) and 2D
    display-math box trees (`parse_display_math`).
  - `projection`: source-authoritative `Projection` decoupled from `BlockId`,
    `Selection`, and `blob://` URIs (`Projection::project(text, focus,
    conceal_image)`), plus pure-Rust nested style run sweeping
    (`Projection::styled_runs` → `Vec<StyledRun>`) shared by GPU, `optics-ui`,
    and terminal consumers.
- `terse-editor` depends on `magimark` and `unicode-segmentation`, retaining
  document identities (`Doc`, `Block`, `DocId`, `BlockId`), editing/transactions/
  history/clipboard, `Selection::local_range`, and Terse's annotated
  `<!-- id:bN -->` interchange format.

### 2. Promote `terse-render` to a standalone Optics Markdown rendering engine

- `terse-render` depends **only** on `magimark`, `optics-gfx`, `optics-text`,
  and `unicode-segmentation` — never on `terse-editor`, `terse-store`,
  `optics-ui`, `optics-app`, or `optics-window`.
- Split theme and style concerns cleanly:
  - `DocumentTheme` replaces the monolithic `Theme` in `terse-render` with
    explicit `pub` fields for every document, code, syntax, table, highlight,
    selection, and caret colour (with WCAG-verified `light()` and `dark()`
    presets), allowing external callers to supply arbitrary palettes.
  - `DocumentStyle` and `FontFamily` replace `terse_store::Settings` in layout
    and typography, offering both `DocumentStyle::default()` (ADR-0012
    centered reading page) and `DocumentStyle::embedded()` (flush full-width
    layout for chat bubbles, cards, and sidebars).
  - `ImageResolver` / `ImageState` / `NoImages` replace hardcoded
    `terse_store::BlobHash` and `ImageCache` lookups with a URI-agnostic trait.
- Move the unified Markdown layout and GPU painting pipeline into
  `terse-render::markdown` (`runs`, `table`, `math`, `block`, `DocumentLayout`,
  and `MarkdownView`):
  - `DocumentLayout` owns incremental 3-pass block layout (`[INV-BLOCK-12]`),
    table/math/code/inline painting, pointer hit-testing, link/checkbox/code-copy
    hit targets, viewport image-URI windowing, and scrollbar geometry.
  - `MarkdownView` provides a battery-included read-only Markdown view over
    `DocumentLayout` with streaming-friendly $O(1)$ tail relayout,
    `measure_height`, `paint`, and interactive read-only hit-testing.

### 3. Slim `terse-app` onto `DocumentLayout` and `AppTheme`

- `crates/terse-app/src/theme.rs` defines `AppTheme`, composing
  `DocumentTheme` with Terse's window-chrome surfaces (`rail`, `sidebar`,
  `status_bar`, `card`, `surface_sunken`, `hover`, `active`, semantic status
  tints) and retaining their WCAG contrast tests.
- `crates/terse-app/src/editor_view.rs` becomes a thin interactive adapter
  composing `DocumentLayout` with `document_style_from_settings`,
  `BlobImageResolver`, IME `Composition`, caret blinking, viewport auto-scroll,
  and keyboard visual navigation (`VerticalGoal`, `visual_line_range`,
  `visual_vertical`).
- Read-only rendering (`MarkdownView`) and live editing (`EditorView`) execute
  the **exact same** layout, shaping, and painting code path — zero duplicate
  layout engines.

### Invariants & Behavioral Boundaries

- **`[INV-ARCH-05] Zero-Dependency Pure Markdown Core`**: `magimark` has zero
  external crate dependencies, forbids `unsafe`, and has zero knowledge of
  editor IDs, selection models, persistence schemes (`blob://`), or graphics
  backends.
  - *Mechanism*: `magimark/Cargo.toml` declares an empty `[dependencies]` table
    and `unsafe_code = "forbid"`; verified mechanically by `cargo tree` inside
    `scripts/check_persistence.py`.
- **`[INV-ARCH-06] Standalone Optics Markdown Renderer`**: `terse-render`
  depends only on `magimark`, `optics-gfx`, `optics-text`, and
  `unicode-segmentation`, never on `terse-editor`, `terse-store`, or
  `optics-ui`/`optics-app`/`optics-window`. Read-only `MarkdownView` and live
  `EditorView` share `DocumentLayout` and block painters verbatim.
  - *Mechanism*: `crates/terse-render/Cargo.toml`, `cargo tree` boundary
    assertions in `scripts/check_persistence.py`, and standalone `MarkdownView`
    offscreen GPU pixel tests in `terse-render`.
- **`[INV-ARCH-02]`** and **`[INV-ARCH-04]`** remain intact and strengthened:
  `terse-editor` stays 100% headless without Optics, while wrapping, block
  sizing, painting, and hit-testing remain cohesive inside `terse-render`.

---

## Consequences

### Positive

- External pure-Rust projects (`nuo-desktop`, future CLIs, indexers, and tools)
  depend on `magimark` directly with zero transitive dependencies and zero
  Optics version coupling.
- External Optics GPU applications can depend on `terse-render` alone to render
  rich Markdown with custom themes, typography, and `ImageResolver` without
  pulling in SQLite, Terse's editor engine, or `optics-ui`.
- `terse-app/src/editor_view.rs` shrank from ~3,435 production lines (5,528
  total) to ~795 lines with zero duplicated rendering logic and zero
  persistence schema or fixture changes.

### Negative / Trade-offs

- Until `magimark` is published to a Git remote and pinned by tag on `main`,
  local worktrees resolve `../magimark` by path; promotion to `main` switches
  to the tagged Git source with a local `[patch]` override matching the Optics
  workflow.
- `terse-render` stays inside the Terse workspace while Optics is pre-1.0,
  avoiding multi-repo Optics version lockstep while keeping its crate boundary
  clean enough for mechanical extraction later.

---

## Rejected Alternatives & Negative Knowledge

### 1. Keep Markdown inside `terse-editor` and make `terse-render` depend on `terse-editor`

- **Why considered**: avoids creating a standalone Markdown crate.
- **Why rejected & failure mode**: forces every consumer (including
  `optics-ui`-based apps like `nuo-desktop`) to depend on Terse's editing state
  machine, undo history, clipboard rules, and annotated interchange format.

### 2. Move `terse-render` into the `magimark` repository immediately

- **Why considered**: bundles GPU rendering alongside Markdown parsing.
- **Why rejected & failure mode**: `magimark` is pure zero-dependency Rust that
  serves consumers on different Optics versions (`v0.0.122`, `v0.0.128`,
  `v0.0.136`) and non-Optics UIs (`optics-ui` widgets, CLIs). Coupling
  `magimark` to pre-1.0 `optics-gfx`/`optics-text` would re-introduce Optics
  version skew across every consumer.

### 3. Build a separate read-only Markdown renderer alongside `EditorView`

- **Why considered**: avoids passing optional focus/selection/caret overlays
  through `DocumentLayout`.
- **Why rejected & failure mode**: duplicates ~2,500 lines of typography,
  table, math, code-card, and inline layout code and violates [ADR-0010](0010-live-markdown-engine-overhaul.md)'s
  single-pass visual geometry guarantee.

---

## Verification

- `cd ../magimark && cargo test && cargo clippy --all-targets -- -D warnings && RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` —
  zero dependencies, 43 tests pass, strict lints clean.
- `python3 -B scripts/check_persistence.py` — headless core gate passes across
  `terse-editor` and `terse-store`, including `cargo tree` boundary enforcement
  for `[INV-ARCH-02]`, `[INV-ARCH-05]`, and `[INV-ARCH-06]`.
- `./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full` —
  full workspace test suite passes, including offscreen GPU pixel tests in
  both `terse-render` (`MarkdownView`) and `terse-app` (`EditorView`).
- `python3 -B -m unittest discover -s scripts/tests -t scripts -v`,
  `cargo fmt --all -- --check`,
  `./scripts/with-optics.sh cargo clippy --locked --workspace --all-targets -- -D warnings`,
  `RUSTDOCFLAGS="-D warnings" cargo doc`, and `docgov check` all pass cleanly.

---

## Links

- Builds on: [ADR-0002](0002-incremental-block-relayout.md),
  [ADR-0010](0010-live-markdown-engine-overhaul.md),
  [ADR-0012](0012-reading-layout-and-font-default.md)
- System invariants: [docs/dev/standards/invariants.md](../dev/standards/invariants.md)
- ADR index: [ADR Index](index.md)
