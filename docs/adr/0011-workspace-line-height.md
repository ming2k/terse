---
id: ADR-0011
title: "Workspace line height presets and fallback"
status: accepted
date: 2026-12-29
scope: [app, store]
superseded_by: null
negative_knowledge: true
---

# ADR-0011 Workspace line height presets and fallback

## Context and Problem Statement

At 17 logical pixels, the old 1.7 leading and 0.8 em block gap put adjacent
single-line paragraphs 42.5 pixels apart. A workspace may explicitly store
1.7, even though that value was also the previous fallback.

## Decision

Use 1.5 for missing or unsupported body leading. Accept 1.4, 1.5, 1.7 and
2.0 from both the preferences panel and the workspace. Keep the existing
`settings.line_height` string key and write only changed effective values.
Derive spacing from adjacent blocks at layout time. It needs no stored keys.

## Consequences

Workspaces without an explicit choice adopt the new default. Saved choices
survive reopening. Older clients may display their own fallback for 1.5.
The table schema, database version, Markdown source and backup format stay
unchanged.

## Rejected Alternatives & Negative Knowledge

Rewriting every 1.7 row would erase deliberate choices. Persisting the
default on open would turn a read into a write and prevent workspaces
without an explicit choice from following later defaults.

## Verification

`line_height_defaults_preserve_explicit_workspace_choices` exercises all
presets and checks that editing another preference preserves an unsupported
value. `pasted_lines_and_explicit_blanks_use_one_boundary_gap` verifies
31.45-pixel paragraph steps and 25.5-pixel blank rows at the default size.

See the [settings reference](../reference/settings.md) and [ADR index](index.md).
