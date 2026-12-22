---
id: ADR-0027
title: "Synchronize with Optics v0.0.91: per-context icons, per-corner radii, and the rpath relay"
status: accepted
date: 2026-11-27
scope: [app, render, docs, dev]
superseded_by: null
negative_knowledge: true
---

# ADR-0027: Synchronize with Optics v0.0.91: per-context icons, per-corner radii, and the rpath relay

- Status: Accepted
- Date: 2026-11-27
- Deciders: Terse Architecture Working Group
- Consulted: App shell, Render, Documentation
- Amends: [ADR-0023](0023-synchronize-with-optics-v0-0-74-lifecycle-and-standards.md)
- Extends: Optics ADR-0174 (pure graphics & UI core), Optics ADR-0175 (per-corner
  analytic squircle SDF and unified RRect geometry), Optics ADR-0176 (retired
  `optics` facade), Optics ADR-0177 (motion absorbed into `ui`)

---

## Context and Problem Statement

`../optics` moved from the pinned `v0.0.87` bindings to `v0.0.91` across four
releases, and three of the changes deleted APIs Terse called directly. There is
no compatibility shim on either side — Optics is pre-1.0 and treats every release
as a clean break (`SONAME` carries the full version) — so the workspace stopped
compiling and had to be re-pointed at the new idioms in one pass:

1. **Unified rounded-rectangle geometry (`v0.0.89`, Optics ADR-0175).**
   `OPTICS_GFX_GEOM_SQUIRCLE` is gone and `optics_gfx_geom_rrect_data` replaced
   its `radius: f32` with `radii: optics_gfx_corner_radii` plus `curvature: f32`.
   `optics_gfx_path_add_round_rect` and `optics_gfx_path_add_squircle` collapsed
   into `optics_gfx_path_add_rrect`; `CanvasCommands::fill_rrect` / `stroke_rrect`
   now take `impl Into<CornerRadii>` and a curvature. Terse's `EncoderExt`
   helpers still spoke the retired single-radius dialect, so `terse-render` no
   longer built.
2. **No bundled icon pack and no process-global icon registry (`v0.0.88`,
   Optics ADR-0174).** The 288 built-in icons, `optics_ui_icon_register_svg`, and
   the global table were removed; only four chevrons stay built in, and
   `OPTICS_UI_ICON_NONE` is now `0`. Application glyphs are per-context vectors
   (`optics_ui_icon_register(ui, desc)` → generational id), and `Frame::icon` /
   `Frame::icon_button` accept `impl Into<optics_ui_icon_id>` instead of the
   narrow `Icon` enum. `register_svg_icon` is replaced by `Ui::register_icon`.
3. **The `optics` facade crate is retired (`v0.0.91`, Optics ADR-0176).**
   Consumers depend on the orthogonal crate matching their layer, and the upper
   wrappers re-export their dependencies: `optics_app::{gfx, ui, window}` and
   `optics_ui::gfx` / `optics_text::gfx`. `optics_app` now re-exports only the
   signature types (`CursorHint`, `Frame`, `Input`, `Ui`) at its root, so the
   widget vocabulary (`Color`, `Rect`, `Theme`, `Align`, `LayoutOpts`, `Icon`,
   `MenuItem`, `popup_menu`, …) must come from `optics_ui` — including
   `optics_ui::patterns`.
4. **`optics-ui` dropped its convenience aliases** (`v0.0.89`): `row_ex` /
   `column_ex` / `col_ex` are replaced by the fluent `row()` / `column()`
   builders, and the `label_compact*` / `label_sized` / `label_wrapped*` family by
   a single `label_with(&LabelOpts)`; `LayoutOpts::radius` became
   `corner_radii` + `corner_curvature`; `textedit(label, buf, bool)` became
   `textedit(label, buf, &TextEditOpts)`; `icon_button`/`icon_button_active`
   merged into `icon_button(id, active)`.

Meanwhile the hand-rolled rpath relay in `terse-app`/`terse-render` duplicated
plumbing that upstream now publishes as `optics_build::relay_rpaths`, and the
documentation still described the pre-0.0.74 stack (`iris`, `lens`, `flux`,
`glyph`), which no longer exists under those names.

---

## Decision

1. **Adopt the unified RRect geometry end to end.** `EncoderExt::fill_rrect` /
   `stroke_rrect` mirror `CanvasCommands` exactly: `radii: impl Into<CornerRadii>`
   plus `curvature: f32`, encoded into one `OPTICS_GFX_GEOM_RRECT` payload.
   Curvature is clamped to `[0, 1]` locally (matching the library) so a
   non-finite caller value cannot become a draw-time rejection. Call sites pass
   `CornerRadii::uniform(r)` with `0.0` curvature where they previously passed a
   scalar.
2. **Register Terse's chrome glyphs per `optics-ui` context.** A new
   `terse-app::icons` module owns the vector command streams (pencil, star, tray,
   open book, plus) in the 24×24 logical box and registers them on the `Ui`
   context window owns, inside the `StartHost` hook. `App::icons` holds the
   generational ids; `StopHost` resets them to `OPTICS_UI_ICON_NONE`. A rejected
   registration falls back to a built-in chevron so the button stays pressable
   and non-colliding.
3. **Use the layer-correct crate at every call site.** Widget types come from
   `optics_ui` (menus from `optics_ui::patterns`), recording types from
   `optics_gfx`, window control from `optics_window`, and only the shell
   signatures from `optics_app`.
4. **Adopt the current `optics-ui` idioms**: fluent `row()` / `column()` /
   `.show()` builders instead of `*_ex(&LayoutOpts, …)`, `label_with(LabelOpts)`
   instead of the aliases, `TextEditOpts` for the capture composer, and the
   unified `icon_button(id, active)`.
5. **Delegate rpath relaying to `optics_build::relay_rpaths`** from both build
   scripts, dropping the duplicated ELF-flag emission. `optics-build` becomes an
   explicit workspace dependency pinned to the same tag.
6. **Re-pin the workspace to `v0.0.91`** and rewrite the stale platform
   vocabulary in the docs (`iris`/`lens`/`flux`/`glyph` →
   `optics-app`/`optics-ui`/`optics-gfx`/`optics-text`).

### Invariants & Behavioral Boundaries

- **`[INV-APP-02] Deterministic Host Lifecycle Envelope` (extended)**: the
  per-context icon registry is a context-owned resource, so it is registered in
  `StartHost` and released in `StopHost` alongside the `TextEngine` — never
  lazily during `build`/`record`, and never left for `Drop` after
  `Application::run_*` returns.
  - *Enforcement*: `App::run` registers `ChromeIcons` from `host.ui()` inside
    `start` and clears them in `stop`; `icons::tests` asserts a headless context
    returns non-`NONE` generational ids for every glyph, and
    `every_icon_fits_the_logical_box` keeps each command stream inside the 24×24
    box the C registry validates against.

---

## Consequences

### Positive

- **One geometry dialect.** Terse speaks the same `CornerRadii` + curvature
  vocabulary as `CanvasCommands`, `Path::add_rrect` and `ImageDrawOpts`, so a
  future shared corner token cannot drift between chrome and canvas.
- **Icon identity is context-scoped.** No process-global state, no SVG parser
  dependency, and ids cannot collide across windows or survive a context teardown.
- **Smaller build scripts.** `optics_build::relay_rpaths` is the same code the
  wrapper crates use, so a link-mode change upstream reaches Terse for free.
- **Docs match the stack.** Contributor and explanation pages name the crates a
  reader can actually `cargo doc`, not retired library names.

### Negative / Trade-offs

- **Glyph geometry is now Terse's to own.** Optics ships no icon pack, so the
  editor's chrome glyphs are hand-authored vector streams; a visual change is a
  code change plus a test, not an upstream bump.
- **Churn in the chrome builder.** The fluent builders restructure
  `chrome.rs`'s layout code; per-row styling that used to be a `LayoutOpts`
  literal is now a chain of `.gap()/.pad()/.items_center()` calls.

---

## Rejected Alternatives & Negative Knowledge

### 1. Keep a local `radius` shim in `terse-render`

- **Why considered**: `EncoderExt` is Terse's own trait, so it could have kept
  `fill_rrect(..., radius: f32, ...)` and converted internally, leaving every
  call site untouched.
- **Why rejected & failure mode**: the shim would immediately hide the two
  capabilities the new geometry exists for — per-corner radii and squircle
  curvature — and the next feature that needs them (a CSS-style corner token, a
  rounded selection highlight) would either bypass the trait or force a second
  breaking pass. It also reintroduces exactly the "legacy alias" layer the
  instruction set forbids.

### 2. Re-create a global icon table in `terse-app`

- **Why considered**: one `OnceLock<HashMap<Name, IconId>>` would let chrome call
  icons without threading ids through `App`.
- **Why rejected & failure mode**: `optics_ui_icon_register` takes the context
  that owns the storage, and ids are generational. A process-global table caches
  ids that die with the context — a second `Application::run` (or a headless test
  context) would hand `Frame::icon` stale handles, and the failure mode is
  invisible glyphs rather than a panic. Registering per context in `start` makes
  the lifetime the same as the device, which is already the documented envelope.

### 3. Vendor the removed icon pack as SVG and keep `register_svg_icon`

- **Why considered**: preserving the old visual set byte-for-byte.
- **Why rejected & failure mode**: `optics_ui_icon_register_svg` no longer
  exists (`v0.0.88`), and Optics dropped its SVG parser with the `optics-svg`
  crate. Vendoring would mean adding an external SVG decoder plus a rasterisation
  step for five glyphs, and the resulting icons could not be theme-tinted by the
  run colour (`color == 0` follows the widget foreground).

### 4. Stay on `v0.0.87` and ignore the deprecations

- **Why considered**: the rename touches every file in `terse-app`; a held
  version would have kept the build green.
- **Why rejected & failure mode**: the linked `dev` worktree patches Optics to
  `../optics/crates/*`, so the *actual* build already resolved `v0.0.91` and
  failed. A pinned old tag would only make `main` diverge from the tree the
  project develops against — the exact version skew
  [Local Optics Development](../dev/optics-local-development.md) exists to
  prevent.

---

## Verification

- `cargo check --workspace --all-targets` and
  `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`.
- `cargo test -p terse-editor -p terse-store` (headless fast track) and
  `LIBGL_ALWAYS_SOFTWARE=1 cargo test -p terse-render -p terse-app`, whose pixel
  tests replay recorded display lists through the new RRect payload.
- `icons::tests::{every_icon_fits_the_logical_box,
  registration_returns_generational_ids_on_a_headless_context}` and
  `canvas::tests::*` pin the geometry encoding and the per-context registry.
- `scripts/check-optics-link.sh --expect static target/release/terse` after a
  release build, proving the rpath relay emits nothing in static mode.

---

## Links

- Upstream: [Optics ADR-0174](../../../optics/docs/adr/0174-pure-graphics-and-ui-core.md),
  [Optics ADR-0175](../../../optics/docs/adr/0175-per-corner-analytic-squircle-sdf.md),
  [Optics ADR-0176](../../../optics/docs/adr/0176-retire-rust-optics-facade.md),
  [Optics ADR-0177](../../../optics/docs/adr/0177-absorb-motion-into-ui.md)
- Local Optics development: [docs/dev/optics-local-development.md](../dev/optics-local-development.md)
- Crate topology: [docs/dev/architecture.md](../dev/architecture.md)
- ADR index: [ADR README](README.md)
