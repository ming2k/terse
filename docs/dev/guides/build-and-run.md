# Build & Run Guide

This document is the authoritative developer guide for building, running, and
verifying Terse on your local machine.

---

## 1. Prerequisites & Toolchain Setup

Use Rust 1.85 or newer. The desktop needs Optics for graphics and text
and Portico for UI, windows and the application shell. Install the
[build prerequisites](setup.md) first.

When building alongside a local Optics development tree in the `../terse-local` worktree (see [Local Worktree](local-worktree.md)):

```bash
python3 -B scripts/dev.py setup
python3 -B scripts/dev.py doctor
```

---

## 2. Compiling Terse

Use `./scripts/with-optics.sh` to prepare the matching Optics and Portico libraries
automatically (cached static release on `main`, sibling Meson shared libraries
on `local`):

```bash
# Debug build
./scripts/with-optics.sh cargo build --locked --bin terse

# Release profile. The local wrapper still selects shared libraries.
./scripts/with-optics.sh cargo build --locked --release --bin terse

# Only in the canonical checkout, verify the graph and embedded symbols.
python3 -B scripts/dev.py verify-graph
./scripts/check-optics-link.sh --expect static target/release/terse
```

---

## 3. Running Terse

To register a verified Linux release in your desktop menu, install ImageMagick
7 and desktop-file-utils and run `scripts/install-desktop.sh target/release/terse`.
The launcher uses the absolute path to that executable. Keep it in place or
rerun the installer after moving it. Launching from the menu opens the default
workspace.

### Safety & Scratch Database Isolation

> [!IMPORTANT]
> **Always run development builds against an isolated scratch database.**
> Never launch experimental builds against your live personal database (`~/.local/share/terse/workspace.sqlite`).

Run with an explicit scratch path:

```bash
scratch=$(mktemp -d) &&
  ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

---

## 4. Automated Verification & Testing

Terse supports multiple verification tiers depending on whether native graphics libraries are available:

### A. Headless editor and store tests

The [persistence checks](../standards/persistence-guardrails.md) need Rust, Git, Python
3.11+ and a C compiler for SQLite. No graphics stack is required.

```bash
python3 -B scripts/check_persistence.py
```

### B. Full Workspace Test Suite (Requires Compiled Optics Stack)

```bash
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
```

### C. Headless Vulkan for CI / Container Environments

The full suite creates an offscreen device. If the host has no hardware GPU,
[select Lavapipe](../internals/environment-variables.md) before running it.
A failed device initialization fails the full suite.

### D. Formatting & Clippy Linting

```bash
cargo fmt --all -- --check
./scripts/with-optics.sh cargo clippy --locked --workspace --all-targets -- -D warnings
```

---

## 5. Runtime Diagnostics

### Runtime DevTools

With debug assertions enabled, Terse requests `DevtoolsMode::On`. Press
**Ctrl+Shift+I** to toggle the inspector if the native Portico build
includes DevTools. The canonical wrapper builds Portico in release mode
even for a Rust debug build. For the inspector, use a local Portico build
with Meson option `-Ddevtools=enabled`.

### Startup and storage

- **Database locks**. Close any other writer, check permissions and preserve all SQLite sidecars. For a fresh scratch run, choose a new filename. Follow the [recovery guide](../../how-to/configure-settings-and-database.md) for existing data.
- **Display Server**: Terse is a Wayland-native application using Portico. Ensure `$WAYLAND_DISPLAY` is set or run inside an active Wayland session.
- **Dead keys and Compose**. If xkbcommon logs `XKB-679`, install the
  distribution's X11 locale data for the session locale or provide a valid
  user Compose table in `~/.XCompose`. Portico can still draw a window without
  a table, but dead keys can fall through as ordinary key presses. Check
  accented input on the target desktop before release.
