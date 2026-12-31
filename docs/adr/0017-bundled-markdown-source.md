---
id: ADR-0017
title: "Include the Markdown source in release checkouts"
status: draft
date: 2026-12-31
scope: [editor, render, dev]
superseded_by: null
negative_knowledge: true
---

# ADR-0017: Include the Markdown source in release checkouts

## Context and Problem Statement

[ADR-0016](0016-decoupled-markdown-and-rendering-crates.md) separates Markdown
analysis from editing and rendering. Its sibling path requires an extra
checkout even to resolve dependencies. The initial magimark source has no
published revision for CI to reproduce.

## Decision

Keep the independently buildable MIT-licensed magimark 0.1.0 source, license
and tests in [crates/magimark](../../crates/magimark/Cargo.toml). Both workflows
use the same workspace member. Keep editing state, persistence and GPU types
outside it. This proposal changes only how Terse obtains the source.

## Consequences

An archive contains the exact parser used to build it. Upstream changes need
explicit review and synchronization. Compare the source, manifest and license
when updating the snapshot and run the editing and storage contracts together.

## Rejected Alternatives & Negative Knowledge

A sibling symlink depends on the builder's directory layout and can silently
change between builds. A pinned Git dependency becomes viable once a reviewed
commit is published. Moving analysis into the editor would couple the renderer
to document state.

## Verification

Run the [core and full checks](../dev/standards/persistence-guardrails.md)
without a sibling checkout. The core suite exercises magimark on the minimum
toolchain. The full suite also requires standalone rendering, cache reuse and
image resolver transitions on an offscreen device.
