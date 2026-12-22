# Development Environment Variables

Contributor reference for the environment variables that influence a local
Terse build or run. User-facing preferences are *not* environment variables —
they persist in the workspace `meta` table (see the
[Settings Reference](../reference/settings.md)).

---

## 1. Variable Reference

| Variable | Values | Default | Effect |
| :--- | :--- | :--- | :--- |
| `RUST_LOG` | any `env_filter` directive | `terse=warn` | Log verbosity, per crate or per module. |
| `LIBGL_ALWAYS_SOFTWARE` | `1` | unset | Forces Mesa's `lavapipe` software Vulkan rasterizer. Required on GPU-less CI runners and VMs. |
| `WAYLAND_DISPLAY` | e.g. `wayland-0` | inherited | The display optics-window opens on a Wayland session. |
| `DISPLAY` | e.g. `:0` | inherited | The display optics-window opens on an X11 session. |
| `CARGO_TARGET_DIR` | a path | `target/` | Never point two worktrees at one value; the primary `main` and linked `local` worktrees must keep separate caches (see [Local Worktree](local-worktree.md)). |
| `OPTICS_SOURCE_DIR` | a path | unset (installed Optics) | Points the `-sys` build scripts at a source checkout (set by `.cargo/optics-local.toml`, so it is relative to the workspace root). |
| `OPTICS_BUILD_DIR` | a path | unset | Points the `-sys` build scripts at a Meson build tree instead of an installed prefix. |
| `OPTICS_STATIC` | `1` / `0` / `true` / `false` | unset | Force static Optics archives. The `static` Cargo feature and `OPTICS_STATIC=1` are equivalent; falsy values fall back to the default probe. |
| `OPTICS_DYNAMIC` | `1` / `0` / `true` / `false` | unset | Force shared Optics objects. `.cargo/optics-local.toml` sets it to `1`; run `OPTICS_DYNAMIC=0` to verify the production static link. |

There is no `NO_COLOR` handling in this binary: `env_logger` writes plain
`LEVEL prefix: message` lines with no ANSI styling to disable.

---

## 2. Recipes

### Headless / CI run with software Vulkan

```bash
LIBGL_ALWAYS_SOFTWARE=1 cargo test --workspace
```

### Verbose store logging against a scratch database

```bash
RUST_LOG=terse=debug,terse_store=trace \
cargo run --bin terse -- --db /tmp/scratch.sqlite
```

### Isolated workspace that never touches your real notes

```bash
mkdir -p /tmp/terse-dev
cargo run --bin terse -- --db /tmp/terse-dev/workspace.sqlite
```

The `--db` flag relocates the database, its WAL siblings, the advisory lock and
the `backups/` directory beside the given path, so a scratch run cannot collide
with your primary workspace.
