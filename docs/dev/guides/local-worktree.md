# Local Worktree

Keep machine-specific paths in `.cargo/config.toml` in the linked
worktree. The shared `.cargo/local.toml.example` is a setup template.
When upgrading, preserve any edits to the old template in the ignored
copy before pulling. Check `git check-ignore -v .cargo/config.toml`
and review `git diff --cached -- .cargo Cargo.lock` before promoting changes
to `main`.

Use one repository with a primary checkout on `main` (`terse/`) and an adjacent linked checkout on `local` (`../terse-local/`). Both consume the same tracked dependency declarations. The `local` worktree alone overrides both graphics sources. Keep a separate Cargo target directory in each checkout.

| Component | `main` (`terse/`) | `local` (`../terse-local/`) |
| --- | --- | --- |
| Rust bindings | Git revisions from `Cargo.lock` | `../forma/workspace/optics` and `../forma/workspace/portico-local` |
| Native libraries | Verified static installation in `${XDG_CACHE_HOME:-$HOME/.cache}/terse/{optics,portico}` | Shared libraries from both build trees via `[env] OPTICS_DYNAMIC = "1"` + `-rpath` |
| Cargo config | No graphics overrides (`.cargo/config.toml` absent) | Ignored copy of [the template](../../../.cargo/local.toml.example) |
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

Skip `git worktree add` when `../terse-local` already exists. `scripts/dev.py setup` enables `.githooks` per worktree via `extensions.worktreeConfig`. On `local`, it copies `.cargo/local.toml.example` to `.cargo/config.toml` if missing, preserves an existing file, and refreshes the worktree-local `Cargo.lock`. On `main`, the graph must already be locked. Setup stops if a custom `core.hooksPath` is active; integrate `.githooks/pre-commit` manually before switching paths. Keep only one of `.cargo/config` or `.cargo/config.toml`.

## Daily Development

When schema or historical SQL paths are staged, the hook checks the proposed
index against HEAD. Unstaged changes cannot repair a broken staged fixture.
See the [persistence checks](../standards/persistence-guardrails.md) for how to add a format.

Run `python3 -B scripts/dev.py doctor` for read-only graph verification. After changing a graphics binding or updating `.cargo/local.toml.example`, compare it with the ignored local config and rerun setup explicitly:

```bash
git diff --no-index .cargo/local.toml.example .cargo/config.toml
python3 -B scripts/dev.py setup
```

Preserve personal settings when updating the patch. Never hide `Cargo.lock` changes with Git index flags (`--assume-unchanged` / `--skip-worktree`).

Build and test through [with-optics.sh](../../../scripts/with-optics.sh) so both Meson build trees are compiled and the matching native environment is exported without modifying your shell:

```bash
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
scratch=$(mktemp -d) &&
  ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

`dev.py doctor`, `with-optics.sh`, and `.githooks/pre-commit` enforce that only the `local` branch uses the two graphics `[patch]` tables.

To test static linking locally, refresh the native archives first. The
wrapper normally builds only shared libraries in this worktree.

```bash
meson compile -C ../forma/workspace/optics/build optics_{gfx,text}:static_library
meson compile -C ../forma/workspace/portico-local/build portico_{window,ui,render,app}:static_library
OPTICS_DYNAMIC=0 cargo build --locked --release --bin terse
scripts/check-optics-link.sh --expect static target/release/terse
```

## Check compatibility before promotion

A local static build still includes unpublished sibling changes. To check
the working sources against the committed dependency graph, run the
following in Bash from the repository root. The temporary copy includes
untracked source files and excludes the local Cargo configuration. Use a
temporary directory outside both repositories.

```bash
(
  set -eu
  candidate=$(mktemp -d)
  trap 'rm -rf -- "$candidate"' EXIT
  mkdir "$candidate/terse"
  cp -R Cargo.toml crates scripts "$candidate/terse/"
  git show HEAD:Cargo.lock > "$candidate/terse/Cargo.lock"
  cd "$candidate/terse"
  unset CARGO_TARGET_DIR
  python3 -B scripts/dev.py verify-graph
  ./scripts/with-optics.sh cargo check --locked --workspace --all-targets
)
```

For a dependency change, the previous lock can fail verification. In the
temporary copy only, run `cargo metadata --format-version=1 >/dev/null`,
review the lock diff against HEAD and repeat the locked checks. Carry the
reviewed release lock into the promotion on main. Keep the patched lock in
the local worktree.

Graph verification checks dependency identity. Compilation also checks the
API used by production code and tests. If an API is missing, determine which
published tag supplies it before updating the canonical pin. Run the full
checks in the canonical checkout so fixture history is available.

## Promote to `main`

1. Review `git log main..local` and `git diff main...local`. Ensure every feature being promoted works against the published framework revisions.
2. In a clean `main` checkout (`../terse`), integrate changes with `git merge --squash local` (for a reviewed batch) or cherry-pick individual commits.
3. Inspect the staged diff. If a graphics update is required, match Portico’s Optics revision and update the `rev` and `version` entries in `Cargo.toml` and refresh the canonical `Cargo.lock` with `cargo metadata --format-version=1`.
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

- **Partial patch, duplicate config, or stale native directory**: compare `.cargo/config.toml` against `.cargo/local.toml.example` and check all five Optics and eight Portico crate paths.
- **Lockfile failure on `main`**: review `Cargo.toml` and `Cargo.lock`; do not run an unlocked build to silence it.
- **Pre-commit hook refuses `Cargo.lock` on `local`**: unstage it with `git restore --staged -- Cargo.lock`. Canonical lockfile updates are committed only on `main`.
- **Offline builds on `main`**: set `CARGO_NET_OFFLINE=true` to require both framework caches under `${XDG_CACHE_HOME:-$HOME/.cache}/terse/{optics,portico}` and existing Cargo dependencies.
