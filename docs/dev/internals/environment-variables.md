# Development Environment Variables

Contributor reference for the environment variables that influence a local
Terse build or run. User-facing preferences are *not* environment variables —
they persist in the workspace `settings` table (see the
[Settings Reference](../../reference/settings.md)).

---

## 1. Variable Reference

| Variable | Values | Default | Effect |
| :--- | :--- | :--- | :--- |
| `RUST_LOG` | any `env_filter` directive | `terse=warn` | Log verbosity, per crate or per module. |
| `TERSE_REQUIRE_GRAPHICS_TESTS` | `1` | unset for direct Cargo tests | Fail editor view, image canvas and headless GPU tests when graphics initialization fails. The full [editing checks](../standards/editing-semantics.md) set this automatically. |
| `VK_DRIVER_FILES` | Vulkan driver manifest path | loader discovery | Select a Vulkan driver for offscreen tests, such as Mesa Lavapipe. |
| `WAYLAND_DISPLAY` | e.g. `wayland-0` | inherited | The display portico-window opens on a Wayland session. |
| `PORTICO_SOURCE_DIR`, `PORTICO_BUILD_DIR` | paths | unset | Select the local Portico checkout and its Meson build tree. |
| `CARGO_TARGET_DIR` | a path | `target/` | Never point two worktrees at one value; the primary `main` and linked `local` worktrees must keep separate caches (see [Local Worktree](../guides/local-worktree.md)). |
| `OPTICS_SOURCE_DIR` | a path | unset (installed Optics) | Points the `-sys` build scripts at a source checkout (set by `.cargo/local.toml.example`, so it is relative to the workspace root). |
| `OPTICS_BUILD_DIR` | a path | unset | Points the `-sys` build scripts at a Meson build tree instead of an installed prefix. |
| `OPTICS_STATIC` | `1` / `0` / `true` / `false` | unset | Force static Optics and Portico archives. The `static` Cargo feature and `OPTICS_STATIC=1` are equivalent; falsy values fall back to the default probe. |
| `OPTICS_DYNAMIC` | `1` / `0` / `true` / `false` | unset | Force shared Optics and Portico objects. `.cargo/local.toml.example` sets it to `1`; the wrapper selects dynamic linkage on local and static linkage on main. See [link checks](../guides/local-worktree.md). |

There is no `NO_COLOR` handling in this binary: `env_logger` writes plain
`LEVEL prefix: message` lines with no ANSI styling to disable.

---

## 2. Recipes

### Headless / CI run with software Vulkan

```bash
# Use the installed Lavapipe manifest for your distribution and architecture.
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json \
  ./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
```

### Verbose store logging against a scratch database

```bash
scratch=$(mktemp -d) &&
  RUST_LOG=terse=debug,terse_store=trace ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

### Run against a fresh database

```bash
scratch=$(mktemp -d) &&
  ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

The `--db` flag relocates the database, its WAL siblings, the advisory lock and
the `<database>.backups/<workspace-id>/` directory beside the given path.
Crash logs and fallback draft recovery can still use the application profile.
Use the [test runner](../standards/persistence-guardrails.md) for isolated automated drills.
