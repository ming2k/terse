# Terse Documentation

Documentation for **Terse** is organized by audience and purpose.

## Developer Guides

- [Developer Documentation Index](dev/index.md) — entry point for building, testing, and dual-worktree Optics development.
- [Development Setup](dev/guides/setup.md) — prerequisites, Canonical (`main`) workflow, and Local (`local`) workflow.
- [Local Worktree](dev/guides/local-worktree.md) — managing `terse/` (`main`) alongside `../terse-local/` (`local`) and the Optics and Portico checkouts.
- [Build & Run Guide](dev/guides/build-and-run.md) — compilation, scratch database isolation, automated test tiers, and runtime DevTools.
- [Development Environment Variables](dev/internals/environment-variables.md) — runtime, Vulkan, Cargo, and Optics environment switches.
- [System Invariants](dev/standards/invariants.md) — load-bearing behavioral contracts across the editor, layout, rendering, and persistence layers.

## How-To Guides

- [Configure Settings and Database](how-to/configure-settings-and-database.md) — workspace locations, settings, verified backup, restoration and recovery drafts.

## Reference

- [Settings Reference](reference/settings.md) — persisted `settings` keys, defaults, and clamping bounds.
- [Keyboard Shortcuts](reference/keyboard-shortcuts.md) — navigation, editing, and formatting bindings.

## Architecture Decision Records

- [ADR Index](adr/index.md) — durable technical decisions for Terse.

[Project governance](governance.md)
