---
id: ADR-0003
title: "Synchronize with Optics v0.0.99: runtime DevTools replace the developer inspector"
status: accepted
date: 2026-12-05
scope: [app, render, docs, dev]
superseded_by: null
negative_knowledge: true
---

# ADR-0003: Synchronize with Optics v0.0.99: runtime DevTools replace the developer inspector

- Status: Accepted
- Date: 2026-12-05
- Deciders: Terse Architecture Working Group
- Consulted: App shell, Documentation
- Amends: [ADR-0001](0001-synchronize-with-optics-v0-0-91-per-context-icons-and-rrect.md)
- Extends: Optics ADR-0195 (runtime DevTools architecture and gating),
  Optics ADR-0196 (a field is one widget and themes are literal),
  Optics ADR-0197 (shader support contract), Optics ADR-0198 (retained state
  destructors), Optics ADR-0199 (shader contract completion)

---

## Context and Problem Statement

`../optics` moved from the pinned `v0.0.91` bindings to `v0.0.99` across eight
releases (`v0.0.92`…`v0.0.99`). As in
[ADR-0001](0001-synchronize-with-optics-v0-0-91-per-context-icons-and-rrect.md),
there is no compatibility shim on either side: Optics is pre-1.0 and treats
every release as a clean break, with the full version carried in the `SONAME`.
Because linked worktrees patch the crates to `../optics/crates/*`, the *actual*
build resolved `v0.0.99` and stopped compiling before the pin was touched:

1. **The developer inspector is replaced by in-process DevTools (`v0.0.96`,
   Optics ADR-0195).** `<optics/ui/inspector.h>`, `optics_ui_inspector`, and
   `optics_app_opts.inspector` are deleted in favour of
   `<optics/ui/devtools.h>` / `optics_ui_devtools` and an
   `optics_app_devtools_mode`. The hardcoded `F12` interception is removed from
   the headless UI library; activation belongs to `liboptics_app`, whose
   platform-idiomatic shortcut is `Ctrl+Shift+I` (`Cmd+Option+I` on macOS). In
   Rust, `Config::inspector()` becomes `Config::devtools(DevtoolsMode)`.
   `terse-app` called `config.inspector()`, so the binary no longer built
   (`E0599: no method named 'inspector' found for struct 'Config'`).
2. **A theme is a literal palette (`v0.0.97`, Optics ADR-0196).** Alpha 0 is a
   value, not a hole; only geometry tokens are normalised. This *validates*
   Terse's existing `Theme::dark()/light()`-then-override construction and its
   deliberate `with_border_width(0.0)`, which is honoured rather than
   substituted.
3. **Shader build contract and pipeline ownership (`v0.0.98`/`v0.0.99`, Optics
   ADR-0197/0199).** `optics-build::compile_shader` is the Cargo-side entry
   point; hand-written `slangc` invocations, `include_bytes!`'d SPIR-V, and
   `--no-spirv-val` are retired.
4. **`optics_ui_node_state` takes a destructor (`v0.0.97`, Optics ADR-0198)**
   and `optics_ui_split_handle_v` was renamed to `optics_ui_split_handle`
   (`v0.0.96`).

Terse's exposure is narrow: it composes its editor surface and chrome on
`optics-gfx` / `optics-text` / `optics-ui` and consumes the app shell only for
window, input, dialogs and palette. An audit of the workspace against changes
(3) and (4) found **no** call sites — Terse owns no shaders, no
`optics_ui_node_state`, and no split handles or Datagrid/TreeView composites.
The only source break was (1).

---

## Decision

1. **Adopt `Config::devtools(DevtoolsMode::On)` under `debug_assertions`.**
   The previous `#[cfg(debug_assertions)] config.inspector()` meant "the
   developer instrument is active in debug builds and absent from release
   builds". `DevtoolsMode::On` is the faithful replacement: it binds the
   platform shortcut immediately, matching what a debug build previously had.
   `Off` is the library default and needs no call.
2. **Re-pin the workspace to `v0.0.99`** for all six Optics dependencies
   (`optics-app`, `optics-window`, `optics-ui`, `optics-gfx`, `optics-text`,
   `optics-build`), keeping the `static` feature on the five runtime crates.
3. **Keep `optics_window::system_prefers_dark()` in preference resolution.**
   The new `optics_app::prefers_dark()` reports the *running application's
   resolved* scheme — forced dark, or the live desktop preference — and falls
   back to the desktop value only when no application is driven. Resolving a
   persisted `ThemeMode::Auto` needs the raw desktop preference, so reading the
   resolved scheme would fold the current forced state back into the answer.
4. **Retain the existing literal-palette theme construction** (`Theme::dark()` /
   `Theme::light()` then `with_*` overrides) as the idiom Optics ADR-0196
   prescribes, including the literal `border_width(0.0)`.
5. **Add no compatibility layer on the Terse side.** No `inspector()` wrapper,
   no `F12` binding, no local `DevtoolsMode` alias.

### Invariants & Behavioral Boundaries

- **`[INV-APP-02] Deterministic Host Lifecycle Envelope` (unchanged)**: DevTools
  activation is a shell configuration input, not host state. It is set on
  `Config` before `Application::run_*` and is never toggled or polled from
  `build`/`record`.
  - *Enforcement*: the only `devtools(` call site is in `App::run`, guarded by
    `#[cfg(debug_assertions)]`; `App` holds no DevTools field, so there is no
    host-side state to fall out of sync with the library.
- **No new `INV-` tag.** The decision introduces no structural red-line; the
  binding constraints are the crate pin in `Cargo.toml` and the type of
  `Config::devtools`, both compiler-enforced.

---

## Consequences

### Positive

- **The workspace builds against current Optics again**, and `terse-app` gains
  the four DevTools panels (Elements / Rendering / Frame / Input & A11y) with
  zero-damage visual overlays instead of the retired single inspector.
- **Developer instrumentation is compile-time gated upstream.** A release build
  with `-Ddevtools=disabled` carries no DevTools UI code and binds no shortcut,
  which reinforces the zero-cost release posture Terse already keeps.
- **No shim debt.** The only edited source was one call site, so there is no
  local layer to unwind at the next bump.

### Negative / Trade-offs

- **The developer shortcut changed** from `F12` to `Ctrl+Shift+I`
  (`Cmd+Option+I` on macOS), and `F12` is no longer reserved. Documented in the
  keyboard-shortcuts reference; `Ctrl+Shift+I` does not collide with Terse's
  `Ctrl+I` (italic), which the shell still strips before `build` runs.
- **A locally patched `Cargo.lock` is a machine-local artifact.** The pin bump
  belongs in the canonical `main` worktree; the pre-commit hook refuses a
  release-shaped `Cargo.toml` bump or a staged lockfile while the Optics
  `[patch]` table is active.

---

## Rejected Alternatives & Negative Knowledge

### 1. Keep a local `Config::inspector()` compatibility shim in `terse-app`

- **Why considered**: `Config` is upstream, but Terse could have wrapped it in a
  local extension trait so the call site stayed byte-identical.
- **Why rejected & failure mode**: `optics_app_opts.inspector` no longer exists
  in the C ABI, so the shim could only forward to `devtools(DevtoolsMode::On)` —
  a one-line indirection whose only effect is to hide that activation policy is
  now a three-valued choice. It is exactly the legacy-alias layer the instruction
  set forbids, and it would silently pin the debug-only policy if Terse later
  wants `Env` later.

### 2. Use `DevtoolsMode::Env` in debug builds

- **Why considered**: `ENV` is the mode that lets a developer decide at launch,
  which is closer to "instrumentation I can turn on".
- **Why rejected & failure mode**: `ENV` is *inert* unless `OPTICS_DEVTOOLS=1`
  (or `open`) is exported, so the debug build would lose the always-available
  instrument `config.inspector()` used to provide — a quiet behavioural
  regression that only shows up when someone goes looking for the panel. `On`
  is observable-by-default and can still be suppressed by the
  `-Ddevtools=disabled` build.

### 3. Switch preference resolution to `optics_app::prefers_dark()`

- **Why considered**: it is the app-shell-level accessor introduced in `v0.0.97`,
  so it looks like the more idiomatic call for an `optics-app` host.
- **Why rejected & failure mode**: the function returns the app's *resolved*
  scheme (`g_active_app->dark`), which already folds in `force_dark()`. Feeding
  that into `ThemeMode::resolve` for a persisted `Auto` makes the answer depend
  on the currently forced state, so forcing dark and then returning to `Auto`
  can stick instead of following the desktop again. The raw
  `optics_window_system_prefers_dark()` fallback inside that function is the
  value preference resolution actually needs.

### 4. Adopt `optics-build::compile_shader` and the shader contract

- **Why considered**: `v0.0.98`/`v0.0.99` make it the required way to build a
  custom effect, and `terse-app`/`terse-render` already have build scripts.
- **Why rejected & failure mode**: Terse has no `.slang` sources and no custom
  pipeline — every draw goes through `optics-gfx`'s built-in geometry, text and
  SDF paths. Adding the rule would compile nothing and would imply an effect
  layer the editor does not have; the build scripts correctly keep using
  `optics_build::relay_rpaths` only.

---

## Verification

- `cargo build --workspace` and
  `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets` — the latter
  proves no `#[deprecated]` Optics API remains reachable from Terse.
- `RUSTFLAGS="-D warnings" cargo check -p terse-app --release` — the debug-only
  `DevtoolsMode` import is `#[cfg(debug_assertions)]`-gated, so the release build
  compiles with `-D unused-imports` intact rather than only looking clean in
  debug (this gate caught the un-gated import during the upgrade).
- `cargo test --workspace` (all four crates green: 146 + 58 + 36 + 29 + 1 tests).
- `grep -rn "inspector|F12" crates/ docs/` returns no call site, shim or
  documented shortcut.
- The pin is checked mechanically: `Cargo.toml` names `tag = "v0.0.99"` on all
  six Optics dependencies, matching `Cargo.lock` resolved under the local patch.
- `scripts/check-optics-link.sh --expect static` after a release build, once the
  canonical lockfile is regenerated in the `main` worktree.

---

## Links

- Upstream: [Optics ADR-0195](../../../optics/docs/adr/0195-runtime-devtools-architecture-and-gating.md),
  [Optics ADR-0196](../../../optics/docs/adr/0196-a-field-is-one-widget-and-themes-are-literal.md),
  [Optics ADR-0197](../../../optics/docs/adr/0197-shader-support-three-layer-contract-and-offline-compiler.md),
  [Optics ADR-0198](../../../optics/docs/adr/0198-retained-state-destructors-and-reachable-routes.md),
  [Optics ADR-0199](../../../optics/docs/adr/0199-shader-contract-completion-vertex-output-and-layout-ties.md)
- Local Optics development: [docs/dev/guides/local-worktree.md](../dev/guides/local-worktree.md)
- Keyboard shortcuts: [docs/reference/keyboard-shortcuts.md](../reference/keyboard-shortcuts.md)
- ADR index: [ADR Index](index.md)
