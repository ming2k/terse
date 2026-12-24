# Development Setup

How to build and run Terse for development.

## Prerequisites

| Requirement | Notes |
|-------------|-------|
| Rust toolchain | `rustc` and `cargo`, edition 2024 (1.85+) |
| Optics `v0.0.122` | `scripts/with-optics.sh` installs the locked native release in a private cache. Cross-repository development uses a sibling checkout at `../optics`. |
| Git, Python 3.11+ and `readelf` | `scripts/dev.py` and `scripts/check-optics-link.sh` verify the resolved Cargo graph and resulting ELF linkage |
| Meson 1.8+, Ninja, `pkg-config` and a C23 compiler | To compile the Optics native C libraries |
| Vulkan 1.3 runtime & loader | `libvulkan-dev`, `mesa-vulkan-drivers` |
| Typography libraries | `libfreetype-dev`, `libharfbuzz-dev`, `libfontconfig1-dev`, `libfribidi-dev` |
| Windowing libraries | `libwayland-dev`, `wayland-protocols`, `libxkbcommon-dev`, `libx11-dev` |
| SQLite 3 | The bundled `rusqlite` build requires a C compiler even for core tests |
| `slangc` and `spirv-val` | Required when building native Optics shaders |
| CJK font | Used by desktop text layout tests |

For Debian or Ubuntu, install the native dependencies below. Check the
compiler and Meson versions and install `slangc` separately. See the
[Linux CI setup](../../.github/workflows/persistence.yml) for pinned versions.

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential clang meson ninja-build pkg-config spirv-tools fonts-noto-cjk \
  libvulkan-dev mesa-vulkan-drivers \
  libfreetype-dev libharfbuzz-dev libfontconfig1-dev libfribidi-dev \
  libwayland-dev libxkbcommon-dev wayland-protocols \
  libx11-dev libxkbcommon-x11-dev libxcb1-dev
```

---

## Choose Your Workflow

Terse development splits into three modes:

| Mode | Who It's For | Setup |
| :--- | :--- | :--- |
| **Headless Fast-Track** | Working on domain logic, markdown IO, projection, or SQLite schema. | Requires Rust, Git, Python 3.11+ and a C compiler for bundled SQLite.<br>`python3 -B scripts/check_persistence.py` |
| **Canonical Workflow** (`main`) | Contributing to Terse only against the pinned Optics release. | `./scripts/with-optics.sh` prepares the pinned Optics `v0.0.122` static archives in a private cache, or use system-installed Optics libraries. |
| **Local Workflow** (`local`) | Maintaining Terse and Optics together. | Isolate the sibling `../optics` patch, worktree-local `Cargo.lock`, and `target/` in a linked `../terse-local` worktree. See [Local Worktree](local-worktree.md). |

### How Canonical and Local Workflows Differ

| Concern | Canonical (`main`) | Local (`local`) |
|---------|--------------------|-----------------|
| Rust bindings | Locked Optics `v0.0.122` Git source (`features = ["static"]`) | `[patch]` entries for `../optics/crates/*` |
| Native linkage | Static `liboptics_*.a` archives by default (override with `OPTICS_DYNAMIC=1`) | Shared `liboptics_*.so` from `../optics/build` via `[env] OPTICS_DYNAMIC = "1"` + `-rpath` |
| `.cargo/config.toml` | Absent | Ignored copy of `.cargo/optics-local.toml` |
| `Cargo.lock` | Canonical and committed | Worktree-local and excluded from commits |
| `target/` | Primary worktree cache | Linked-worktree cache |
| Sibling `../optics` required | No | Yes |

The root `Cargo.toml` always records the canonical Git dependencies.
`.cargo/optics-local.toml` is an explicit, opt-in development override so an
independent Terse checkout never requires a sibling repository.

---

## Local Workflow (Dual Maintainer)

Keep the primary `terse/` checkout on `main` in canonical mode and create one
long-lived linked worktree on `local`:

```bash
python3 -B scripts/dev.py setup
git worktree add -b local ../terse-local main
cd ../terse-local
python3 -B scripts/dev.py setup
python3 -B scripts/dev.py doctor
```

Build the sibling Optics Meson tree once (or let `./scripts/with-optics.sh`
configure and compile it automatically):

```bash
meson setup ../optics/build ../optics --buildtype=debugoptimized -Dtests=false -Dexamples=false
meson compile -C ../optics/build
```

Verify the patched graph and run the workspace checks:

```bash
python3 -B scripts/dev.py doctor
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
```

Run Terse against an isolated scratch workspace:

```bash
scratch=$(mktemp -d) &&
  ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

Follow [Local Worktree](local-worktree.md) for daily commits, rebases, release
promotion, and synchronizing `local` with `main`.

---

## Canonical Workflow (Contributor)

You do **not** need a sibling `../optics` checkout. From `main`:

```bash
python3 -B scripts/dev.py setup
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
scratch=$(mktemp -d) &&
  ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

`scripts/with-optics.sh` clones the exact Optics tag and commit pinned by
`Cargo.lock`, compiles it with Meson in release mode, verifies a SHA-256
manifest, and caches the installation under
`${XDG_CACHE_HOME:-$HOME/.cache}/terse/optics`. Set `CARGO_NET_OFFLINE=true` to
require a warm cache.

To run software Vulkan in headless environments or VMs:

```bash
scratch=$(mktemp -d) &&
  LIBGL_ALWAYS_SOFTWARE=1 ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```
