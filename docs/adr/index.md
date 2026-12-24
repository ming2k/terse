# Architecture Decision Records

Durable technical decisions for Terse. Records are numbered, immutable, and
append-only: supersede an accepted record with a new one rather than editing it.
New records start from [the template](template.md).

| ADR | Title | Status |
|:---|:---|:---|
| [0001](0001-synchronize-with-optics-v0-0-91-per-context-icons-and-rrect.md) | Synchronize with Optics v0.0.91: per-context icons, per-corner radii, and the rpath relay | Accepted (Amended by [0003](0003-synchronize-with-optics-v0-0-99-runtime-devtools.md)) |
| [0002](0002-incremental-block-relayout.md) | Layout keyed on each block's own inputs: a keystroke re-wraps one block, not the document | Accepted |
| [0003](0003-synchronize-with-optics-v0-0-99-runtime-devtools.md) | Synchronize with Optics v0.0.99: runtime DevTools replace the developer inspector | Accepted |
| [0004](0004-persistence-hardening.md) | Persistence hardening: honest failure taxonomy, derived titles, segmented search | Amended by [0006](0006-self-contained-workspaces.md) and [0007](0007-document-commit-protocol.md) |
| [0005](0005-content-addressed-blob-persistence.md) | Content-addressed multimedia blob persistence and grace-period garbage collection | Superseded by [0006](0006-self-contained-workspaces.md) |
| [0006](0006-self-contained-workspaces.md) | Self-contained SQLite workspaces and verified recovery | Amended by [0008](0008-persistence-regression-guards.md) |
| [0007](0007-document-commit-protocol.md) | Document versions, save acknowledgements and derived state | Amended by [0008](0008-persistence-regression-guards.md) |
| [0008](0008-persistence-regression-guards.md) | Persistence compatibility tests and protection of recovery points | Accepted |
