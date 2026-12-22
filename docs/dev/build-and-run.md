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

# Verify Optics link mode on a built binary
./scripts/check-optics-link.sh target/release/terse
```

---

## 3. Running Terse

### Safety & Scratch Database Isolation

> [!IMPORTANT]
> **Always run development builds against an isolated scratch database.**
> Never launch experimental builds against your live personal database (`~/.local/share/terse/workspace.sqlite`).

Run with an explicit scratch path:

```bash
cargo run --bin terse -- --db /tmp/terse-test.sqlite
```

---

## 4. Automated Verification & Testing

Terse supports multiple verification tiers depending on whether native graphics libraries are available:

### A. Headless Fast Track (Zero C / GPU Dependencies)

Runs pure data model, state machine, grapheme editor, and SQLite migration tests in sub-second time:

```bash
cargo test -p terse-editor -p terse-store
```

### B. Full Workspace Test Suite (Requires Compiled Optics Stack)

```bash
cargo test --workspace
```

### C. Headless Vulkan for CI / Container Environments

When running in headless container environments without a physical display:

```bash
LIBGL_ALWAYS_SOFTWARE=1 cargo test --workspace
```

### D. Formatting & Clippy Linting

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

---

## 5. Runtime Diagnostics

### Developer DevTools (debug builds)

A debug build requests `DevtoolsMode::On` (ADR-0029), so the in-process runtime
DevTools shipped by `liboptics_ui` / `liboptics_app` (ADR-0195) are available:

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

- **Database Locks**: If a previous run crashed while holding a write transaction on SQLite, ensure the WAL file (`/tmp/terse-test.sqlite-wal`) is checkpointed or remove `/tmp/terse-test.sqlite*`.
- **Display Server**: Terse is a Wayland-native application powered by Optics. Ensure `$WAYLAND_DISPLAY` is set or run inside an active Wayland session.
