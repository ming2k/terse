//! Relay the rpaths published by `optics-app` (`links = "optics_app_rs"`) so
//! the `terse` binary finds `liboptics_app`/`liboptics_ui`/`liboptics_window`/
//! `liboptics_gfx`/`liboptics_text` at runtime without `LD_LIBRARY_PATH`.
//!
//! # Link mode is a build input, not a property of this script
//!
//! Terse does not force a link mode here. Upstream `optics-build` supports
//! both and decides per build: by default it links `liboptics_*.so` when the
//! pkg-config probe finds the shared objects and falls back to `liboptics_*.a`
//! on a static-only tree. Callers select explicitly with the upstream
//! switches:
//!
//! - `OPTICS_STATIC=1` (or the additive `static` Cargo feature) — require
//!   static; fails when no archive exists.
//! - `OPTICS_DYNAMIC=1` — force shared.
//! - neither — the shared-preferred probe, i.e. whatever the host provides.
//!
//! This script only reacts to the outcome. `optics_build::relay_rpaths`
//! turns the directories `optics-app` republishes into `-Wl,-rpath` so the
//! binary and its tests run without `LD_LIBRARY_PATH`; when the probe chose the
//! archives the list is empty and no rpath is emitted.
//!
//! Terse's workspace manifest enables the `static` feature by default so
//! canonical and release builds embed `liboptics_*.a` without extra flags,
//! while linked `local` worktrees set `OPTICS_DYNAMIC=1` in `.cargo/config.toml`
//! for fast shared-library iteration; see `docs/dev/local-worktree.md`.
//! Release artifacts are verified with
//! `scripts/check-optics-link.sh --expect static`.

fn main() {
    optics_build::relay_rpaths(&["DEP_OPTICS_APP_RS_RPATHS"], false);
}
