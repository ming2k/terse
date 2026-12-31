# Architecture Decision Records

Durable technical decisions for Terse. Records are numbered, immutable, and
append-only: supersede an accepted record with a new one rather than editing it.
New records start from [the template](template.md).

| ADR | Title | Status |
|:---|:---|:---|
| [0001](0001-synchronize-with-optics-v0-0-91-per-context-icons-and-rrect.md) | Synchronize with Optics v0.0.91: per-context icons, per-corner radii, and the rpath relay | Accepted (Amended by [0003](0003-synchronize-with-optics-v0-0-99-runtime-devtools.md)) |
| [0002](0002-incremental-block-relayout.md) | Layout keyed on each block's own inputs: a keystroke re-wraps one block, not the document | Accepted (Amended by [0010](0010-live-markdown-engine-overhaul.md)) |
| [0003](0003-synchronize-with-optics-v0-0-99-runtime-devtools.md) | Synchronize with Optics v0.0.99: runtime DevTools replace the developer inspector | Accepted |
| [0004](0004-persistence-hardening.md) | Persistence hardening: honest failure taxonomy, derived titles, segmented search | Amended by [0006](0006-self-contained-workspaces.md) and [0007](0007-document-commit-protocol.md) |
| [0005](0005-content-addressed-blob-persistence.md) | Content-addressed multimedia blob persistence and grace-period garbage collection | Superseded by [0006](0006-self-contained-workspaces.md) |
| [0006](0006-self-contained-workspaces.md) | Self-contained SQLite workspaces and verified recovery | Amended by [0008](0008-persistence-regression-guards.md) |
| [0007](0007-document-commit-protocol.md) | Document versions, save acknowledgements and derived state | Amended by [0008](0008-persistence-regression-guards.md) and [0009](0009-empty-workspace-and-optional-open-document.md) |
| [0008](0008-persistence-regression-guards.md) | Persistence compatibility tests and protection of recovery points | Accepted |
| [0009](0009-empty-workspace-and-optional-open-document.md) | Empty workspaces and optional open-document sessions | Accepted |
| [0010](0010-live-markdown-engine-overhaul.md) | Unified live Markdown engine: nested linear parsing, single-pass visual geometry, and viewport-windowed media | Accepted |
| [0011](0011-workspace-line-height.md) | Workspace line height presets and fallback | Accepted |
| [0012](0012-reading-layout-and-font-default.md) | Reading layout and workspace font fallback | Draft |
| [0013](0013-editor-breaks-and-plain-text-exchange.md) | Visible line breaks and plain source exchange | Accepted |
| [0014](0014-selection-boundaries-and-clipboard-integrity.md) | Shared editing boundaries and clipboard integrity | Draft |
| [0015](0015-rebuild-search-in-a-verified-copy.md) | Rebuild search in a verified copy | Draft |
| [0016](0016-decoupled-markdown-and-rendering-crates.md) | Standalone magimark Markdown core and decoupled Optics rendering engine | Accepted |
| [0017](0017-bundled-markdown-source.md) | Include the Markdown source in release checkouts | Draft |
