# Changelog

All notable changes to this project are documented here. The format is
based on [Keep a Changelog](https://keepachangelog.com/en/1.1/), and the
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **Synchronized with Optics v0.0.91 (ADR-0027)**: the workspace moved from the
  `v0.0.87` pin to `v0.0.91` and adopted the current binding idioms; every
  retired API and compatibility alias is gone.
  - `EncoderExt::fill_rrect` / `stroke_rrect` now mirror
    `optics_gfx::CanvasCommands`: `radii: impl Into<CornerRadii>` plus a
    `curvature`, encoded into the unified `OPTICS_GFX_GEOM_RRECT` payload that
    replaced the retired `radius` field and the separate squircle kind
    (Optics ADR-0175).
  - Terse's chrome glyphs are registered per `optics-ui` context in `StartHost`
    (`crates/terse-app/src/icons.rs`) and released in `StopHost`, replacing the
    removed bundled icon pack and process-global registry (Optics ADR-0174).
    The `Icon::Edit`/`Star`/`Menu`/`BookOpen`/`Plus` variants are gone; the
    four built-in chevrons remain available.
  - Widget types import from `optics_ui` (menus from `optics_ui::patterns`),
    recording types from `optics_gfx`, window control from `optics_window`; the
    retired `optics` facade's root re-exports no longer carry them (Optics
    ADR-0176).
  - `optics-ui` aliases retired by v0.0.89 are replaced by the fluent builders:
    `row()`/`column()`/`.show()`, `label_with(&LabelOpts)`, `TextEditOpts` for
    the capture composer, and the unified `icon_button(id, active)`.
  - Both build scripts delegate rpath relaying to
    `optics_build::relay_rpaths`; `optics-build` is now an explicit workspace
    dependency pinned to the same tag.

### Fixed

- **Typing lag in long notes (ADR-0028 `[INV-BLOCK-12]`)**: the editor
  re-derived *every* block's projection and wrapped every block through the
  text shaper on each keystroke, because the layout cache was keyed on the
  document revision and a revision bump is document-wide. A keystroke in a
  ~1200-block note cost ~60–70 ms of canvas work per character, so typing
  visibly stalled and the lag grew with the note.
  - Each laid block now records the inputs its layout was derived from
    (`BlockKey`: source, derived structure, reveal state, marker slot, content
    column, wrap width, body size, device scale) and `layout` re-derives only
    the blocks whose inputs changed. An unchanged block is reused by move and
    only its `y` is recomputed; a block inserted or removed earlier in the
    document still re-derives everything after it, because position is part of
    the test.
  - Caret motion no longer re-wraps the document either: a block whose reveal
    state did not change is reused.
  - Measured through the app's own callbacks (release, 1.2k-block note, one
    character typed per frame): `record` fell from ~60–70 ms to ~1–2 ms and
    `build` from ~2.6 ms to ~0.3 ms per typed frame.
  - Two geometry terms were missing from the layout key and are now folded in:
    the page column's left edge (a window wide enough for `MEASURE_EM` to bind
    keeps a constant column width while its centred offset moves, so a resize
    left the column behind) and the device-pixel scale (hinting makes advances
    non-linear in scale, so HiDPI changes must re-wrap).
- **Workspace warnings**: `terse-store` no longer declares the unused `log`
  dependency, and the `needless_bool` clippy warning in
  `terse_editor::span::standalone` is gone; `cargo build`, `cargo clippy
  --workspace --all-targets` and `cargo fmt --check` are clean.
- **Demand-driven frame pacing and Wayland opaque region contract (ADR-0025 `[INV-APP-06]`, `[INV-ARCH-70]`)**:
  - Eliminated infinite 60/120 Hz render loops caused by unconditional `request_animation_frame()` during idle caret blinking; replaced with a discrete phase-tracking state machine (`canvas_dirty` and `paint_mark_static`) that reduces idle client presentation from ~120 fps to 0 fps (`[INV-APP-06]`).
  - Bound `wl_surface_set_opaque_region` on top-level Wayland windows in Iris (`[INV-ARCH-70]`), switching Tessera compositor composition from expensive `SRC_OVER` framebuffer readbacks to direct `SRC` overwrite passes.
  - Fixed Lens anonymous button ID collisions where activity strip icon buttons shared an empty seed, oscillating node animation states every frame and permanently stalling quiescence.
  - Removed artificial caret-presence damage override in Lens `lens_frame_needs_repaint`.
  - In `intel_gpu_top` live telemetry under Tessera, dropped compositor `Render/3D` load during Terse idle from 49.5% to 11.4% (ambient baseline), and Terse client GPU load from 5.9% to 0.0%.
- **Revealing a block marker no longer moves the text (ADR-0024)**: a revealed
  marker now occupies the slot its ornament occupied, so a focused bullet swaps
  `•` for a dim `- ` inside the same box instead of keeping the gutter *and*
  laying the marker inside the content column — the "double indentation" and the
  horizontal jump on click are gone. `[INV-BLOCK-09]`.
  - The content flow (`Projection::text`) is byte-identical whether the head is
    concealed or revealed for every gutter/band kind; only a heading, which owns
    no gutter, still reflows like an inline delimiter.
  - Block columns are computed by `columns(kind, indent, literal, slot_w, page,
    page_w)`, which takes no selection and no marker text, so a reveal cannot
    reach the layout.
  - List gutters are sized per run from the widest source marker, so `9.` and
    `10.` share a right edge; a quote's gutter is its own family.
  - The slot is a first-class hit-test and caret region: clicks in the gutter,
    `Home`, and caret placement inside a marker all land on the marker's own
    bytes (`[INV-BLOCK-11]`).
  - A fenced container's opening line moved into the card's header band, so
    revealing a fence no longer shifts the body; the closing fence is a permanent
    dimmed line so hiding it cannot move the blocks below.
- **Vertical caret motion no longer slides sideways across blocks**: the goal
  column was block-relative, so `Down` from a nested item (or into a quote, or a
  code card) shifted the caret by the difference between the two content columns
  — 36px in the test fixture. It is now viewport x, so a column means one thing
  across the document. Same root cause as the slot defect above: geometry derived
  from a block instead of from the page.
- **Ordered-list markers are no longer synthesised (ADR-0024
  `[INV-BLOCK-10]`)**: the gutter paints the source's own *numeral*, punctuation
  included (`BlockShape::ordered_numeral`: `1.`, `1)`, `007.`), and continuing a
  list is a text edit (`9. ` → `10. `, `007. ` → `008. `). Three sharp edges are
  closed with it: `1)` is no longer repunctuated to `1.`, zero padding is
  preserved so a run's gutter does not shrink, and a number that cannot advance
  (`18446744073709551615. `) is left as written instead of panicking on overflow.
  The paint-time run counter is deleted.
- **A slot no longer paints its block's indent** as glyphs inside a card's header
  band: the drawn head is the head minus its leading whitespace
  (`BlockShape::head_text`), because the indent *is* the indent column. A
  container's opening line is now centred in a band that holds exactly one line
  of its own metrics.

### Added

- **Optics v0.0.74 synchronization and standards modernization (ADR-0023)**:
  - Adopt Iris lifecycle hooks (`Application::run_with_lifecycle`): deterministic setup of `TextEngine` during `StartHost` and deallocation during `StopHost` before `flux_device` destruction, eliminating use-after-free and ensuring text shaper readiness from the initial frame (`[INV-APP-02]`).
  - Adopt Lens compound popup menu pattern (`iris::popup_menu`, `iris::MenuItem`): unified note context menus across Library, Today, and Search with built-in arrow-key cycling and Escape dismissal.
  - Consolidate repository standards under `docs/dev/standards/` following the Diátaxis four-quadrant system and the public/internal audience firewall, which `docgov check` enforces as its `INV-LINT-02` rule.
  - Restructure documentation under the Diátaxis framework modeled after `tessera`: master index (`docs/index.md`), `docs/tutorials/` (Getting Started walkthrough), `docs/how-to/` (editor & formatting, quick capture & inbox, markdown import/export, note & trash lifecycle, settings & database), `docs/explanation/` (system architecture, vision, roadmap, comparative survey, and product specification moved from root `plan.md`), `docs/reference/` (CLI, shortcuts, settings, SQLite database schema, glossary), `docs/adr/` (canonical index and template), and `docs/dev/` (setup, architecture topology, system invariants, error handling, workflow, and testing playbook).

- **Design absorption from wisp** (the sibling project whose checkout is
  being retired; everything below is either ported from its code or adapts
  a decision recorded in its ADRs):
  - Continuous integration: a two-track GitHub Actions pipeline
    (`.github/workflows/ci.yml`). The `core` track runs fmt / clippy /
    test / doc on the headless crates across ubuntu / macos / windows;
    the `full` track builds the optics C stack with Meson and gates the
    whole workspace with `-D warnings` (ADR-0014).
  - Atomic, durable file writes (`terse-store::fsutil::write_atomic`,
    ported from wisp's `fsutil`): temp sibling + fsync + rename +
    parent-directory fsync. Markdown export now uses it, so a crash
    mid-export can never leave a half-written file.
  - Single-instance advisory lock (`terse-app::instance_lock`, wisp's
    `fs2` pattern): a second Terse window over the same workspace is
    refused with a clear message instead of racing autosave.
  - Crash logging: a panic hook that echoes to stderr and writes a
    timestamped backtrace log under `<config>/crashlogs/` — effective even
    under `panic = "abort"` (ported from wisp's `main.rs`).
  - A hand-rolled CLI (`--db PATH`, `--version`, `--help`) with the usage
    text as a single source of truth and BSD sysexits exit codes
    (0 success / 1 runtime / 2 usage), after wisp's `cli.rs`. `--db`
    allows scratch workspaces, e.g. for manual verification.
  - User settings persisted in the workspace `meta` table (ADR-0013):
    theme mode (light/dark/auto, Ctrl+L to toggle) and editor font size,
    with wisp's forgive-everything load semantics (missing → defaults,
    unknown ignored, values clamped).
  - `Store::get_setting` / `set_setting` / `load_settings` /
    `save_settings` over the existing `meta` table.
  - Developer docs: `docs/dev/testing.md` (coverage matrix + failure
    triage), `CONTRIBUTING.md`, this changelog, and the MIT `LICENSE`
    file the README already promised.
  - Third-party versions are now centralized in
    `[workspace.dependencies]` (env_logger, directories, fs2,
    unicode-segmentation), matching wisp's convention.

### Changed

- `App::run` takes the workspace path (resolved by the CLI layer) instead
  of re-deriving the platform data directory internally; `main` owns path
  resolution, logger install, the panic hook, and the instance lock.
- Editor body text size comes from persisted settings instead of the
  `BODY_PX` constant; it flows through the existing `body_px` parameter
  seam, so no painter signature changed.

### Removed

- Nothing user-visible. The `BODY_PX` constant was folded into settings.

## [0.1.0] — unreleased baseline

Initial workspace: five crates (`terse-core`, `terse-doc`,
`terse-store`, `terse-render`, `terse-app`), SQLite authority store
with WAL / FK / versioned migrations / FTS5, structured document editor
with grapheme-aware navigation, snapshot undo/redo, Markdown round-trip
with block-id comments, rolling backups via `VACUUM INTO`, iris shell with
Today / Inbox / Library / Editor navigation, and the wisp-inherited theme.
