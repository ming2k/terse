# Architecture Decision Records

Durable technical decisions for Terse. Records are numbered, immutable, and
append-only: supersede an accepted record with a new one rather than editing it.
New records start from [the template](template.md), following the
[ADR standards](../dev/standards/adr.md). For background and how the decisions
fit together, see [System Architecture](../explanation/architecture.md).

| ADR | Title | Status |
|:---|:---|:---|
| [0001](0001-structured-doc-authority.md) | Structured document is the authority, not Markdown | Accepted |
| [0002](0002-utf8-byte-offsets.md) | UTF-8 byte offsets for in-block positions | Accepted |
| [0003](0003-snapshot-undo.md) | Snapshot-based undo/redo with command coalescing | Accepted |
| [0004](0004-sqlite-wal-fk.md) | Single SQLite authority store, WAL + FK | Accepted |
| [0005](0005-fts5-rowid-shadow.md) | FTS5 with rowid-mirrored shadow tables | Accepted |
| [0006](0006-borrow-iris-device.md) | Borrow iris's flux device; never open a second | Accepted (Amended by [0023](0023-synchronize-with-optics-v0-0-74-lifecycle-and-standards.md)) |
| [0007](0007-inherit-wisp-theme.md) | Inherit the visual theme from wisp | Accepted |
| [0008](0008-per-document-block-ids.md) | Per-document block ids, composite primary key | Accepted |
| [0009](0009-rolling-backups-vacuum-into.md) | Rolling backups via VACUUM INTO | Accepted |
| [0010](0010-input-rules-and-editor-interaction.md) | Markdown input rules, pending marks, mouse and visual-line navigation | Accepted |
| [0011](0011-reveal-on-cursor-virtual-delimiters.md) | Reveal-on-cursor — virtual delimiters in the layout layer | Superseded by [0021](0021-inline-atom-integrity-and-lifecycle.md) |
| [0012](0012-note-trash-context-menu.md) | Note deletion — right-click context menus with a two-step trash | Accepted |
| [0013](0013-user-settings-in-meta-table.md) | User settings in the workspace meta table | Accepted |
| [0014](0014-two-track-ci.md) | Two-track CI — headless-first, optics full build as the gate | Accepted |
| [0015](0015-synchronize-with-optics-v0-0-53.md) | Synchronize with Optics v0.0.53 and Glyph Runtime | Accepted (Amended by [0023](0023-synchronize-with-optics-v0-0-74-lifecycle-and-standards.md)) |
| [0016](0016-headless-editor-engine-and-crate-decomposition.md) | Headless Editor Engine Decomposition and Elimination of Core Junk Drawer | Accepted |
| [0017](0017-markdown-wysiwyg-interaction-and-deletion-semantics.md) | Markdown WYSIWYG Interaction and Deletion Semantics | Accepted |
| [0018](0018-structured-projectional-native-hci-paradigm.md) | Structured Projectional Native HCI Architecture and Paradigm | Accepted |
| [0019](0019-time-invariant-inline-syntax-reconciliation.md) | Time-Invariant Inline Syntax Reconciliation in Structured WYSIWYG | Superseded by [0021](0021-inline-atom-integrity-and-lifecycle.md) |
| [0020](0020-operable-marker-materialization-and-in-place-format-toggling.md) | In-Place Mark Toggling, Boundary Continuation, and Marker Materialization | Superseded by [0021](0021-inline-atom-integrity-and-lifecycle.md) |
| [0021](0021-inline-atom-integrity-and-lifecycle.md) | Source-Authoritative Inline Span Projection and Atomic Decorations | Accepted (Extended by [0024](0024-marker-slots-and-reveal-invariant-geometry.md)) |
| [0022](0022-block-tier-source-authority.md) | Block-Tier Source Authority: markers live in the text, structure is derived | Accepted (Amended by [0024](0024-marker-slots-and-reveal-invariant-geometry.md)) |
| [0023](0023-synchronize-with-optics-v0-0-74-lifecycle-and-standards.md) | Synchronize with Optics v0.0.74, Lifecycle Hooks, and Standards Consolidation | Accepted |
| [0024](0024-marker-slots-and-reveal-invariant-geometry.md) | Marker Slots: a revealed marker occupies the slot its ornament occupied | Accepted |
| [0025](0025-demand-driven-frame-pacing-and-opaque-wayland-surface.md) | Demand-Driven Frame Pacing, Opaque Wayland Surface, and Quiescent Compositor Load | Accepted (Amended by [0026](0026-repaint-is-derived-not-declared.md)) |
| [0026](0026-repaint-is-derived-not-declared.md) | Repaint is Derived, Not Declared: a canvas signature replaces the dirty flag | Accepted |
| [0027](0027-synchronize-with-optics-v0-0-91-per-context-icons-and-rrect.md) | Synchronize with Optics v0.0.91: per-context icons, per-corner radii, and the rpath relay | Accepted (Amended by [0029](0029-synchronize-with-optics-v0-0-99-runtime-devtools.md)) |
| [0028](0028-incremental-block-relayout.md) | Layout keyed on each block's own inputs: a keystroke re-wraps one block, not the document | Accepted |
| [0029](0029-synchronize-with-optics-v0-0-99-runtime-devtools.md) | Synchronize with Optics v0.0.99: runtime DevTools replace the developer inspector | Accepted |
| [0030](0030-persistence-hardening.md) | Persistence hardening: honest failure taxonomy, derived titles, segmented search | Accepted |
