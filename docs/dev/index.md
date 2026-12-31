# Developer Documentation

[Project governance](../governance.md) · [Engineering standards](standards/README.md) · [Guides](guides/) · [Internals](internals/)

Authoritative guides for building, testing, and maintaining Terse.

## Onboarding & Workflows

- [Development Setup](guides/setup.md) — system prerequisites, Headless Fast-Track, Canonical (`main`), and Local (`local`) workflows.
- [Local Worktree](guides/local-worktree.md) — dual-worktree setup (`terse/` + `../terse-local/`), `scripts/dev.py`, `scripts/with-optics.sh`, `.githooks/pre-commit`, promotion to `main`, and synchronization.
- [Build & Run Guide](guides/build-and-run.md) — compiling, scratch database isolation, verification tiers, link-mode verification (`scripts/check-optics-link.sh`), and runtime DevTools.
- [Development Environment Variables](internals/environment-variables.md) — `RUST_LOG`, `VK_DRIVER_FILES`, `OPTICS_*`, and `CARGO_TARGET_DIR`.

## Architecture & Contracts

- [System Invariants](standards/invariants.md) — load-bearing invariants across editor, layout, rendering, and SQLite persistence.
- [Editing semantics](standards/editing-semantics.md) — Unicode, selection, clipboard, undo and visual line checks.
- [Persistence checks and recovery drill](standards/persistence-guardrails.md) — fixture history, failure cases, CI and release evidence.
- [Persistence architecture review (中文)](internals/persistence-review.zh-CN.md) — v7 decisions, compatibility tests, release criteria and the original v6 findings.
- [ADR Index](../adr/index.md) — architecture decision records.

## Verification Quick Reference

```bash
# Verify worktree mode and Optics dependency graph
python3 -B scripts/dev.py doctor

# Run Python unit tests for the dual-worktree workflow and pre-commit hook
python3 -B -m unittest discover -s scripts/tests -t scripts -v

# Headless core tests (C compiler for SQLite, no GPU required)
python3 -B scripts/check_persistence.py

# Full workspace check and test with matching Optics environment
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full

# Lint and formatting
cargo fmt --all -- --check
./scripts/with-optics.sh cargo clippy --locked --workspace --all-targets -- -D warnings
```
