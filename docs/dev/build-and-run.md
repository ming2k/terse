# Build & Run Guide

This document is the authoritative developer guide for building, running, and
verifying Terse on your local machine.

---

## 1. Prerequisites & Toolchain Setup

Terse requires Rust 1.85+ and the native Optics graphics stack (`gfx`, `text`, `ui`, `window`, `app`):

```bash
rustc --version                  # rustc >= 1.85
```

When building alongside a local Optics development tree in the `../terse-local` worktree (see [Local Worktree](local-worktree.md)):

```bash
python3 -B scripts/dev.py setup
python3 -B scripts/dev.py doctor
```

---

## 2. Compiling Terse

Use `./scripts/with-optics.sh` to prepare the matching native Optics libraries
automatically (cached static release on `main`, sibling Meson shared libraries
on `local`):

```bash
# Debug build
./scripts/with-optics.sh cargo build --locked --bin terse

# Release build
./scripts/with-optics.sh cargo build --locked --release --bin terse

# Canonical release builds must embed Optics and retain the symbol evidence.
./scripts/check-optics-link.sh --expect static target/release/terse
```

---

## 3. Running Terse

### Safety & Scratch Database Isolation

> [!IMPORTANT]
> **Always run development builds against an isolated scratch database.**
> Never launch experimental builds against your live personal database (`~/.local/share/terse/workspace.sqlite`).

Run with an explicit scratch path:

```bash
scratch=$(mktemp -d) &&
  cargo run --bin terse -- --db "$scratch/workspace.sqlite"
```

---

## 4. Automated Verification & Testing

Terse supports multiple verification tiers depending on whether native graphics libraries are available:

### A. Headless editor and store tests

The [persistence checks](persistence-guardrails.md) need Rust, Git, Python
3.11+ and a C compiler for SQLite. No graphics stack is required.

```bash
python3 -B scripts/check_persistence.py
```

### B. Full Workspace Test Suite (Requires Compiled Optics Stack)

```bash
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
```

### C. Headless Vulkan for CI / Container Environments

When running in headless container environments without a physical display:

```bash
LIBGL_ALWAYS_SOFTWARE=1 ./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
```

### D. Formatting & Clippy Linting

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

---

## 5. Runtime Diagnostics

### Developer DevTools (debug builds)

A debug build requests `DevtoolsMode::On` (ADR-0003), so the in-process runtime
DevTools shipped by `liboptics_ui` / `liboptics_app` (Optics ADR-0195) are available:

- Toggle with **`Ctrl+Shift+I`** (**`Cmd+Option+I`** on macOS). The shortcut is
  owned by `liboptics_app` and stripped before `build` runs.
- Four panels: **Elements** (live node tree and box model), **Rendering** (layout
  bounds / damage overlays), **Frame** (timing, arena gauges), and **Input &
  A11y**. Overlays are painted outside the UI tree, so they add zero nodes and
  perturb zero UI damage.
- Release builds carry no DevTools code at all — upstream compiles it out unless
  Meson opts in with `-Ddevtools=enabled`.

If the panel does not appear, the linked Optics stack was built with DevTools
disabled (`OPTICS_DEVTOOLS_ENABLED == 0`); the call is then a zero-cost no-op.

### Startup and storage

- **Database locks**. Close any other writer, check permissions and preserve all SQLite sidecars. For a fresh scratch run, choose a new filename. Follow the [recovery guide](../how-to/configure-settings-and-database.md) for existing data.
- **Display Server**: Terse is a Wayland-native application powered by Optics. Ensure `$WAYLAND_DISPLAY` is set or run inside an active Wayland session.
