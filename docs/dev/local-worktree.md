# Local Worktree

Use one repository with a primary checkout on `main` (`terse/`) and an adjacent linked checkout on `local` (`../terse-local/`). Both consume the same tracked dependency declarations. The `local` worktree alone overrides the Optics source. Keep a separate Cargo target directory in each checkout.

| Component | `main` (`terse/`) | `local` (`../terse-local/`) |
| --- | --- | --- |
| Rust bindings | Git tag and revision from `Cargo.lock` | Sibling `../optics/crates/*` |
| Native libraries | Verified static installation in `${XDG_CACHE_HOME:-$HOME/.cache}/terse/optics` (or system install) | Shared libraries in `../optics/build` via `[env] OPTICS_DYNAMIC = "1"` + `-rpath` |
| Cargo config | No Optics overrides (`.cargo/config.toml` absent) | Ignored copy of [the template](../../.cargo/optics-local.toml) |
| `Cargo.lock` | Reviewed canonical release graph | Patched working copy, never staged |
| `target/` | Primary worktree cache | Linked-worktree cache |

## Workspace Setup

Install the prerequisites in [Development Setup](setup.md). Run from a clean primary checkout on `main`:

```bash
python3 -B scripts/dev.py setup
git worktree add -b local ../terse-local main
cd ../terse-local
python3 -B scripts/dev.py setup
python3 -B scripts/dev.py doctor
git worktree list
```

Skip `git worktree add` when `../terse-local` already exists. `scripts/dev.py setup` enables `.githooks` per worktree via `extensions.worktreeConfig`. On `local`, it copies `.cargo/optics-local.toml` to `.cargo/config.toml` if missing, preserves an existing file, and refreshes the worktree-local `Cargo.lock`. On `main`, the graph must already be locked. Setup stops if a custom `core.hooksPath` is active; integrate `.githooks/pre-commit` manually before switching paths. Keep only one of `.cargo/config` or `.cargo/config.toml`.

## Daily Development

When schema or historical SQL paths are staged, the hook checks the proposed
index against HEAD. Unstaged changes cannot repair a broken staged fixture.
See the [persistence checks](persistence-guardrails.md) for how to add a format.

Run `python3 -B scripts/dev.py doctor` for read-only graph verification. After changing an Optics binding or updating `.cargo/optics-local.toml`, compare it with the ignored local config and rerun setup explicitly:

```bash
git diff --no-index .cargo/optics-local.toml .cargo/config.toml
python3 -B scripts/dev.py setup
```

Preserve personal settings when updating the patch. Never hide `Cargo.lock` changes with Git index flags (`--assume-unchanged` / `--skip-worktree`).

Build and test through [with-optics.sh](../../scripts/with-optics.sh) so the sibling Meson build tree is compiled and the matching native environment is exported without modifying your shell:

```bash
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
scratch=$(mktemp -d) &&
  ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

`dev.py doctor`, `with-optics.sh`, and `.githooks/pre-commit` enforce that only the `local` branch uses the Optics `[patch]` table. A local static check (`OPTICS_DYNAMIC=0 cargo build --locked --release --bin terse && scripts/check-optics-link.sh --expect static`) still uses patched sources; canonical release verification belongs in `main`.

## Promote to `main`

1. Review `git log main..local` and `git diff main...local`. Ensure every feature being promoted works against a published Optics release tag.
2. In a clean `main` checkout (`../terse`), integrate changes with `git merge --squash local` (for a reviewed batch) or cherry-pick individual commits.
3. Inspect the staged diff. If an Optics version bump is required, update the `tag = "vX.Y.Z"` entries in `Cargo.toml` and refresh the canonical `Cargo.lock` with `cargo metadata --format-version=1`.
4. Verify the canonical graph and locked checks before committing:

```bash
python3 -B scripts/dev.py verify-graph
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full --base main
```

## Synchronize `local`

Keep the local `Cargo.lock` unstaged. Compare it with `HEAD` and preserve any intentional non-Optics dependency edits separately. If upstream changes require a clean lock for synchronization, save the working lock outside the checkout and restore only `Cargo.lock` from `HEAD`.

- Fast-forward with `git merge --ff-only main` when possible.
- Squash promotion leaves divergent history: inspect it, then merge `main` into `local` or rebase only the unpromoted commits after preserving all work.
- Rerun `python3 -B scripts/dev.py setup` to refresh the worktree-local `Cargo.lock`.

Do not discard work or force-push as a routine synchronization step.

## Troubleshooting

- **Partial patch, duplicate config, or stale native directory**: compare `.cargo/config.toml` against `.cargo/optics-local.toml` and check all 11 Optics crates (`optics-app`, `optics-window`, `optics-ui`, `optics-gfx`, `optics-text`, `optics-build`, and the five `optics-*-sys` crates).
- **Lockfile failure on `main`**: review `Cargo.toml` and `Cargo.lock`; do not run an unlocked build to silence it.
- **Pre-commit hook refuses `Cargo.lock` on `local`**: unstage it with `git restore --staged -- Cargo.lock`. Canonical lockfile updates are committed only on `main`.
- **Offline builds on `main`**: set `CARGO_NET_OFFLINE=true` to require a warm Optics cache under `${XDG_CACHE_HOME:-$HOME/.cache}/terse/optics` and existing Cargo dependencies.
