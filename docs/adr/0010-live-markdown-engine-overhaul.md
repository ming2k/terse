---
id: ADR-0010
title: "Unified live Markdown engine: nested linear parsing, single-pass visual geometry, and viewport-windowed media"
status: accepted
date: 2026-12-29
scope: [app, editor, render]
superseded_by: null
negative_knowledge: true
---

# ADR-0010: Unified live Markdown engine: nested linear parsing, single-pass visual geometry, and viewport-windowed media

- Status: Accepted
- Date: 2026-12-29
- Deciders: Terse Architecture Working Group
- Consulted: App shell, Render, Editor

---

## Context and Problem Statement

An end-to-end audit of Terse's live Markdown rendering pipeline (`terse-editor`
→ `terse-render` → `terse-app::editor_view` / `image_cache`) surfaced systemic
defects across five boundaries:

1. **Inline & block parsing gaps and quadratic worst cases.**
   `span::scan` was flat and greedy: nested marks (`***bold italic***`,
   `**bold *italic* `code`**`, `[**bold**](url)`), underscore emphasis,
   autolinks, balanced link parentheses, and CommonMark backslash/multi-backtick
   code spans all failed or degraded; currency like `$5-$10` misparsed as math;
   unmatched delimiters triggered $O(N^2)$ scans; and `markdown::from_source`
   split fenced code/math blocks line-by-line, destroying them on copy/paste.
2. **Duplicate layout passes and visual/navigation divergence.**
   `EditorView::layout` wrapped every structured or styled block twice — once
   for painted `lines`, and a second time unstyled at `page_w` to build
   `source_rows` for `Up`/`Down`/`Home`/`End`. Whenever a block contained a
   concealed long URL, bold/code runs, or nested indentation, keyboard line
   boundaries disagreed with the lines painted on screen. Meanwhile,
   `terse-render/src/layout.rs` carried ~1,100 lines of unused pure-Rust
   greedy/Knuth-Plass line-breaking code alongside an $O(G^2)$ emergency
   grapheme-splitting loop in `wrap_editable`.
3. **Hidden $O(N)$ work undermining ADR-0002 incremental layout.**
   `slot_widths_for` re-parsed `block.shape()` and re-shaped every list/quote
   marker across the entire document on every keystroke, and
   `EditorView::configure` cleared the entire block layout cache on paint-only
   changes such as toggling Light/Dark theme (`Ctrl+L`).
4. **Geometry, baseline, and editing regressions.**
   Ordered numerals (`Chrome::Number`) painted at the top of the line box
   instead of matching baseline; un-newlined opening fences (` ```rust `) put
   the caret in the empty body row below the header band; pressing Enter on a
   closing fence broke `shape.close` and trapped the user; inline code pill
   backgrounds overlapped adjacent glyphs; cross-run CJK↔Latin boundaries lost
   inter-script auto-spacing; and `Tab`/`Shift+Tab` indent directions were
   inverted.
5. **Unbounded image cache thrashing violating `[INV-APP-06]`.**
   `App::pump_images` enqueued every `blob://` image in the entire document on
   each completed upload. Whenever total decoded RGBA8 bytes exceeded the
   128 MiB budget (~9 full-resolution screenshots), LRU eviction removed an
   earlier texture and `pump_images` immediately re-enqueued it, pinning CPU
   and GPU in an infinite decode-upload-evict loop.

---

## Decision

### 1. Linear $O(N)$ nested inline scanner and generalized `Replacement` projection

- Rewrite `terse_editor::span::scan_detailed` as a single-pass tokenizer plus a
  CommonMark `openers_bottom` linear delimiter stack supporting nested
  emphasis (`*`, `**`, `***`, `_`, `__`, `___` with intraword underscore guard),
  `~~strike~~`, `==highlight==`, CommonMark multi-backtick code spans (literal
  backslashes, single-space stripping), balanced-parenthesis and angle-bracket
  link/image URLs, `<https://...>` autolinks, currency-guarded `$...$` inline
  math, and ASCII backslash escapes.
- Preserve `[INV-SPAN-02]` atomic integrity by rolling back candidate spans
  whose delimiter run ends partially unconsumed (`**a*`, `*a**`), while still
  allowing balanced nested combinations (`***x***`, `***a* b**`, `*a **b***`).
- Generalize `Projection`'s elision map to monotone `Replacement { doc, doc_len,
  disp, disp_len }` entries (`disp_len == 0` for concealed delimiters, escape
  backslashes, and optional ATX heading closing `#`s; `disp_len > 0` for
  unfocused inline LaTeX symbol substitutions in `terse_editor::math`).

### 2. Multi-line block grouping, composite quotes, GFM tables, and zero-dependency syntax/math

- `markdown::from_source` and `markdown::parse` share `block`'s fence and GFM
  table-delimiter recognizers so pasted/imported fenced code blocks, display
  math blocks, and GFM tables remain intact as single `Block`s while
  guaranteeing `from_source(id, src).body_text() == src`.
- `BlockShape` tracks `quote_depth` and `inner_marker`, supporting multi-level
  blockquotes (`> >`) and composite quote blocks (`> - item`, `> 1. item`,
  `> ## Heading`) with zero extra storage.
- `terse_editor::syntax` provides a zero-dependency $O(N)$ lexical tokenizer for
  code and LaTeX blocks (`[INV-ARCH-02]`), and `terse_editor::math` parses
  unfocused display math (`\frac`, `\sqrt`, scripts, symbols) for centered
  formula previews; focusing a table or math block immediately reveals its
  editable Markdown/LaTeX source.

### 3. Single-pass layout, unified visual navigation, and true $O(1)$ incremental keystrokes

- Remove dead pure-Rust greedy/Knuth-Plass code from
  `terse-render/src/layout.rs`. Upgrade `wrap_editable_runs` with:
  - layout-reserved horizontal padding (`RunSpec::pad_l`/`pad_r`) so inline
    code pills never overlap neighbours;
  - cross-run CJK↔Latin 1/4-em auto-spacing;
  - $O(\log G)$ binary-search grapheme breaking with word-boundary backoff.
- Remove `source_rows` from `LaidBlock`. `EditorView::visual_line_range` and
  `EditorView::visual_vertical` read the actual painted `VisualLine`s directly
  using `VerticalGoal::Pixel(f32)` (with gutter-to-flow line-0 compensation
  when entering a concealed list/quote prefix, and `VerticalGoal::Source`
  fallback before first layout).
- Amend ADR-0002 incremental layout: cache `(BlockShape, own_marker_w)` per
  `LaidBlock` so `layout()` performs zero marker shaping on unchanged blocks;
  split `Settings` in `EditorView::configure` into layout-affecting vs
  paint-only so theme toggles reuse all laid blocks; fold all paint-affecting
  settings into `App::editor_signature`.
- Fix baseline alignment of `Chrome::Number`, `Head::Band` line height,
  un-newlined fence `slot_x`, closing-fence Enter exit, literal paste,
  `toggle_mark` unwrap-in-place, `Tab`/`Shift+Tab`, and direct interactive
  targets (clickable task checkboxes, `Ctrl/Cmd+Click` links with safe scheme
  validation, draggable scrollbar, edge auto-scroll).

### 4. Two-phase viewport-windowed image cache scheduling

- Split frame image work into two phases around `chrome::build`:
  1. `App::poll_image_uploads` runs **before** display-list recording so
     finished GPU textures and dimensions paint on the very same frame;
  2. `App::schedule_viewport_images` runs **after** layout, paste handling, and
     caret auto-scroll, using lightweight metadata-only `query_dims` on
     document change and enqueuing decodes strictly for
     `EditorView::visible_image_hashes(prefetch_margin)` on the final scroll
     window.
- Pin active-window hashes during LRU eviction and record per-window evictions
  so an image-heavy document converges to strict 0% CPU / 0 FPS quiescence
  (`[INV-APP-06]`).

### Invariants & Behavioral Boundaries

- **`[INV-SPAN-04]`** updated: visual keyboard line movement (`Home`/`End`,
  `Up`/`Down`) follows painted `VisualLine`s via `VerticalGoal::Pixel`,
  matching what is drawn on screen without a shadow `source_rows` wrap pass.
- **`[INV-BLOCK-12]`** strengthened: unchanged blocks reuse both wrapped lines
  and cached marker widths (`own_marker_w`), and paint-only preference changes
  never evict retained block layouts.
- **`[INV-APP-06]`** strengthened: `ImageCache` pins active-window textures and
  suppresses same-window re-enqueues after eviction so documents exceeding
  128 MiB of decoded imagery remain quiescent at idle.

---

## Consequences

### Positive

- Full nested inline Markdown, CommonMark code spans, GFM tables, formatted
  display/inline math, multi-level/composite quotes, and code syntax
  highlighting work natively with zero new external dependencies (`--locked`
  and `[INV-ARCH-02]` intact).
- Eliminated double `wrap_editable` passes, per-keystroke $O(N)$ gutter
  shaping, theme-toggle layout clears, and `ImageCache` eviction thrashing.
- Removed ~1,100 lines of unused line-breaking code in `terse-render`,
  shrinking surface area while fixing real visual and interactive bugs.

### Negative / Trade-offs

- The zero-dependency lexical syntax highlighter covers common languages via
  keyword/comment/string/number tables rather than full AST grammars; it is
  intentionally lightweight and can be swapped behind `syntax::highlight` if
  grammar-level semantic highlighting is ever required.
- Display math handles common LaTeX constructs (symbols, `\frac`, `\sqrt`,
  scripts, line breaks) rather than full TeX box-and-glue layout (matrices,
  arbitrary nested extensible delimiters); focusing always gives exact LaTeX
  source editing.

---

## Rejected Alternatives & Negative Knowledge

### 1. Retain `source_rows` alongside `VisualLine`s

- **Why considered**: avoided changing `goal_column` from `SourceColumn` to
  `VerticalGoal`.
- **Why rejected & failure mode**: wrapping raw source unstyled at `page_w`
  structurally cannot agree with painted lines whenever concealed URLs, bold
  runs, code pills, or deep indents change line breaks, AND doubles layout
  work for every styled block. Gutter-to-flow compensation on cross-block entry
  solves the list-prefix alignment case directly with zero shadow layout.

### 2. Pull in `syntect` / `tree-sitter` / external Markdown AST crates

- **Why considered**: broader grammar coverage out of the box.
- **Why rejected & failure mode**: adds heavy transitive dependencies, binary
  bloat, build-time grammar compilation, and violates `[INV-ARCH-02]`'s minimal
  headless `terse-editor` footprint. A pure-Rust $O(N)$ scanner and lexical
  highlighter keep the engine self-contained, instantaneous, and directly aligned
  with Terse's source-authoritative projection algebra.

### 3. Keep document-wide image preloading with a larger GPU cache cap

- **Why considered**: raising `MAX_CACHED_BYTES` delays the thrashing failure.
- **Why rejected & failure mode**: any fixed cap is exceeded by a long note
  with enough screenshots, re-introducing the infinite decode-evict loop.
  Viewport-windowed scheduling + per-window eviction suppression fixes the
  asymptotics unconditionally.

---

## Verification

- `cargo test --workspace` — unit tests across `terse-editor` (80 tests),
  `terse-render` (17 tests), `terse-store` (all persistence & migration
  suites), and `terse-app` (118 tests including offscreen GPU pixel tests for
  list alignment, ordered numeral baseline, fence band geometry, tables, math,
  image boxes, interactive hit targets, and settings signatures).
- `cargo clippy --workspace --all-targets -- -D warnings` — zero warnings.
- `python3 -B scripts/check_persistence.py --full` — persistence and desktop
  regression gate passes.
- `docgov check` — documentation governance invariants pass.

---

## Links

- Amends: [ADR-0002](0002-incremental-block-relayout.md)
- System invariants: [docs/dev/standards/invariants.md](../dev/standards/invariants.md)
- ADR index: [ADR Index](index.md)
