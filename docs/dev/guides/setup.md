# Development Setup

How to build and run Terse for development.

## Prerequisites

| Requirement | Notes |
|-------------|-------|
| Rust toolchain | `rustc` and `cargo`, edition 2024 (1.85+) |
| [Graphics release pins](../../../Cargo.toml) | `scripts/with-optics.sh` installs the locked native libraries in a private cache. Cross-repository development uses `../forma/workspace/optics` and `../forma/workspace/portico-local`. |
| Git, Python 3.11+ and `readelf` | `scripts/dev.py` and `scripts/check-optics-link.sh` verify the resolved Cargo graph and resulting ELF linkage |
| Meson 1.8+, Ninja, `pkg-config` and a C23 compiler | To compile the Optics and Portico native C libraries |
| Vulkan 1.3 runtime & loader | `libvulkan-dev`, `mesa-vulkan-drivers` |
| Typography libraries | `libfreetype-dev`, `libharfbuzz-dev`, `libfontconfig1-dev`, `libfribidi-dev` |
| Windowing libraries | `libwayland-dev`, `wayland-protocols`, `libxkbcommon-dev`, `libx11-dev` |
| SQLite 3 | The bundled `rusqlite` build requires a C compiler even for core tests |
| `slangc` and `spirv-val` | Required when building native Optics shaders |
| CJK font | Used by desktop text layout tests |

For Debian or Ubuntu, install the native dependencies below. Check the
compiler and Meson versions and install `slangc` separately. See the
[Linux CI setup](../../../.github/workflows/persistence.yml) for pinned versions.

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential clang meson ninja-build pkg-config spirv-tools fonts-noto-cjk \
  libvulkan-dev mesa-vulkan-drivers \
  libfreetype-dev libharfbuzz-dev libfontconfig1-dev libfribidi-dev \
  libwayland-dev libxkbcommon-dev wayland-protocols \
  libx11-dev libxkbcommon-x11-dev libxcb1-dev libsystemd-dev
```

---

## Choose Your Workflow

Terse development splits into three modes:

| Mode | Who It's For | Setup |
| :--- | :--- | :--- |
| **Headless Fast-Track** | Working on domain logic, markdown IO, projection, or SQLite schema. | Requires Rust, Git, Python 3.11+ and a C compiler for bundled SQLite.<br>`python3 -B scripts/check_persistence.py` |
| **Canonical Workflow** (`main`) | Contributing to Terse only against the pinned Optics and Portico releases. | `./scripts/with-optics.sh` prepares the pinned Optics and Portico static archives in a private cache. |
| **Local Workflow** (`local`) | Maintaining Terse, Portico and Optics together. | Isolate both path patches, worktree-local `Cargo.lock`, and `target/` in a linked `../terse-local` worktree. See [Local Worktree](local-worktree.md). |

### How Canonical and Local Workflows Differ

| Concern | Canonical (`main`) | Local (`local`) |
|---------|--------------------|-----------------|
| Rust bindings | Locked Git sources (`features = ["static"]`) | `[patch]` entries for both checkouts |
| Native linkage | Static Optics and Portico archives by default through the wrapper | Shared libraries from both Meson trees via `[env] OPTICS_DYNAMIC = "1"` + `-rpath` |
| `.cargo/config.toml` | Absent | Ignored copy of `.cargo/local.toml.example` |
| `Cargo.lock` | Canonical and committed | Worktree-local and excluded from commits |
| `target/` | Primary worktree cache | Linked-worktree cache |
| Both framework checkouts required | No | Yes |

The root `Cargo.toml` always records the canonical Git dependencies.
`.cargo/local.toml.example` is an explicit, opt-in development override so an
independent Terse checkout can use the released graphics libraries.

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

The wrapper builds Optics first, then passes its Meson package metadata to
Portico. If you previously used the single Optics patch, merge the new
template into the ignored Cargo config before running setup.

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

The desktop uses Portico 0.0.2 for the application shell, windows and UI,
and Optics 0.0.139 for graphics and text. Both workflows use the [same Markdown source](../../../crates/magimark/Cargo.toml) included in the checkout. From `main`:

```bash
python3 -B scripts/dev.py setup
./scripts/with-optics.sh cargo check --locked --workspace
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
scratch=$(mktemp -d) &&
  ./scripts/with-optics.sh cargo run --locked --bin terse -- --db "$scratch/workspace.sqlite"
```

`scripts/with-optics.sh` checks each release tag against the revision in
`Cargo.lock`, compiles both libraries with Meson in release mode, verifies a SHA-256
manifest, and caches the installation under
`${XDG_CACHE_HOME:-$HOME/.cache}/terse/{optics,portico}`. Set `CARGO_NET_OFFLINE=true` to
require a warm cache.

For [offscreen tests](../internals/environment-variables.md), select a
software Vulkan driver if needed. Running the desktop still requires a
display session.
