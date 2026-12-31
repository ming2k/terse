# Persistence checks and recovery drill

[ADR-0008](../../adr/0008-persistence-regression-guards.md) defines the release
contract. All automated failure cases use temporary data. A production
workspace, an exported customer database or a developer profile is never a
test fixture.

The same isolated Cargo run verifies the [editing contract](editing-semantics.md).
Core mode also tests the bundled Markdown parser. Full mode requires an
offscreen graphics device for the editor and standalone renderer pixel tests.
The two sets of required scenarios are reported separately.

## Run the checks

From the repository root with a matching locked dependency graph, run the
core gate on any supported development platform. It requires Python 3.11+,
Git, Rust and a C compiler for bundled SQLite.

```bash
python3 -B scripts/check_persistence.py
```

For desktop, export, retention and CLI changes, also run the full gate in
the [Optics environment](../guides/setup.md). Use an available CJK font for text layout.

```bash
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
python3 -B -m unittest discover -s scripts/tests -t scripts -v
cargo fmt --all -- --check
./scripts/with-optics.sh cargo clippy --locked --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" ./scripts/with-optics.sh cargo doc --locked --no-deps --workspace
docgov check
```

The gate uses the installed Rust toolchain. Select `RUSTUP_TOOLCHAIN=1.85.0`
for the minimum-version core check. Set `CARGO_NET_OFFLINE=true` to use a
prepared cache. The temporary profile redirects common application-data
environment variables. Per-user fonts remain available to Fontconfig.
This is an accident-prevention measure. Tests must still supply explicit
temporary paths. Environment variables do not sandbox arbitrary code.

## Check search recovery

The [search recovery proposal](../../adr/0015-rebuild-search-in-a-verified-copy.md)
keeps ordinary verification strict. Core tests check WAL visibility, reserved
paths and refusal of unrelated damage. The full run also executes
`reindex_copy_repairs_legacy_titles_without_touching_the_source` through the
CLI, including the failure paths for verify, backup and restore.

## Protect a released format

1. On a schema or fixture change, the [hook](../../../.githooks/pre-commit)
   runs `python3 -B scripts/check_persistence.py --staged` on the index.
   It never stages files. Enable hooks using the [worktree setup](../guides/local-worktree.md).
2. To compare a series of commits with a particular release, pass
   `--base <commit>` to the normal or full gate. The default base in a
   checkout is HEAD. A source archive with no Git history can replay fixtures
   but cannot compare history. CI supplies the PR base or previous main commit.
3. Keep every published SQL sample. A new format requires a schema version
   increment, a forward migration and a new populated `vN.sql` in
   [fixtures](../../../crates/terse-store/tests/fixtures). Build it from the
   actual new format with synthetic data. Retain the v7 scenario's known
   workspace ID, note 12, block order, revisions, reserved IDs, unknown
   preference and attachment. Add coverage for the new semantics.
4. Extend the forward steps in [the migration transaction](../../../crates/terse-store/src/schema.rs).
   Advance the installed version only after the step succeeds. Keep v7
   initialization, workspace ID assignment and legacy media import confined
   to their original transitions. An incomplete chain must abort before the
   version marker is written.
5. Replay the unmodified old samples and verify their first write. A
   version bump alone cannot satisfy the schema and content comparisons.
   The hook checks file history and presence. The Rust tests execute the SQL
   and check the result, including the stored version.
   Review the migration, fixtures, test expectations and recovery guide
   together. A renamed mandatory case must keep equivalent coverage and
   update [the gate](../../../scripts/check_persistence.py).

## Evidence expected before release

| Risk | Check and required result |
|---|---|
| Legacy corruption or unsupported format | [Migration tests](../../../crates/terse-store/tests/real_db_migrate.rs) and [schema replay](../../../crates/terse-store/tests/schema_equivalence.rs) preserve rejected inputs. Interrupted publication retries from a complete old database. |
| Lost receipt, stale draft, deletion or undo | [Reference model](../../../crates/terse-store/tests/document_lifecycle.rs) compares 252 edits across 12 rounds with independent expectations and restored copies. |
| SQLite full, unfinished writes and background reads | [File tests](../../../crates/terse-store/tests/workspace_lifecycle.rs) verify rollback, retry, and the previous committed view during a write. |
| Lost attachment or stale index | [Media tests](../../../crates/terse-store/tests/blob_persistence.rs) require a usable pre-GC image. Failed verification preserves candidate bytes and rolls back changes. |
| Backup rotation over damage | [Production worker tests](../../../crates/terse-app/src/workspace.rs) compare names and bytes before and after failed rotation. Losing both a record and its bytes preserves five fully resolved copies alongside five recent snapshots. A restore supplies the missing bytes and retention returns to five. |
| Hidden dependency on the old workspace | [CLI drill](../../../crates/terse-app/tests/maintenance.rs) removes the synthetic source directory, restores elsewhere, compares state and reads back a new commit. A corrupted copy must fail without publishing a destination. |
| Gate regression | [Gate tests](../../../scripts/tests/test_persistence_gate.py) cover altered, renamed and missing fixtures, partial staging, test removal and production feature leakage. |

The [CI workflow](../../../.github/workflows/persistence.yml) defines Linux,
macOS and Windows core checks, plus Linux minimum Rust and desktop jobs.
Review the actual results for the proposed commit. A workflow file alone
does not enforce merge protection. When hosting on GitHub, make each
Persistence job required in the branch rules and review changes to the
workflow, hook, fixtures and test runner. Preserve the run ID, commit,
platforms, dependency graph, failures and recovery results as release evidence.

## On failure

Stop the release. Preserve the failing fixture and logs. Reproduce on a new
temporary copy with the same revision and dependencies. Add a regression
case, fix the failure and rerun the full gate. Do not clear a database,
discard a WAL, regenerate old fixtures or skip a required case to recover a
green build.

Before claiming a recovery time or loss budget, separately test realistic
storage sizes on the supported filesystems. Recover from an independent
device, measure elapsed time and the age of the last committed note, and
check attachment bytes and the first subsequent write. Simulate power loss
only on dedicated disposable infrastructure. SQLite page limits simulate
SQLITE_FULL and a child process exit simulates process loss. Neither
exercises a storage device's flush implementation.
