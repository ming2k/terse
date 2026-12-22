# Developer Documentation

Authoritative guides for building, testing, and maintaining Terse.

## Onboarding & Workflows

- [Development Setup](setup.md) — system prerequisites, Headless Fast-Track, Canonical (`main`), and Local (`local`) workflows.
- [Local Worktree](local-worktree.md) — dual-worktree setup (`terse/` + `../terse-local/`), `scripts/dev.py`, `scripts/with-optics.sh`, `.githooks/pre-commit`, promotion to `main`, and synchronization.
- [Build & Run Guide](build-and-run.md) — compiling, scratch database isolation, verification tiers, link-mode verification (`scripts/check-optics-link.sh`), and runtime DevTools.
- [Development Environment Variables](environment-variables.md) — `RUST_LOG`, `LIBGL_ALWAYS_SOFTWARE`, `OPTICS_*`, and `CARGO_TARGET_DIR`.

## Architecture & Contracts

- [System Invariants](invariants.md) — load-bearing invariants across editor, layout, rendering, and SQLite persistence.
- [ADR Index](../adr/index.md) — architecture decision records.

## Verification Quick Reference

```bash
# Verify worktree mode and Optics dependency graph
python3 -B scripts/dev.py doctor

# Run Python unit tests for the dual-worktree workflow and pre-commit hook
python3 -B -m unittest discover -s scripts/tests -t scripts -v

# Headless fast-track tests (no GPU / C libraries required)
cargo test --locked -p terse-editor -p terse-store

# Full workspace check and test with matching Optics environment
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh cargo test --locked --workspace

# Lint and formatting
cargo fmt --all -- --check
./scripts/with-optics.sh cargo clippy --locked --workspace --all-targets -- -D warnings
```
