"""Select the Cargo graphics graph and prepare matching native libraries."""

import fcntl
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:
    sys.exit("Terse dev scripts require Python 3.11 or newer (tomllib)")

ROOT = Path(__file__).resolve().parents[2]
PROJECTS = {"optics": ("gfx", "text"), "portico": ("window", "render", "ui", "app")}
URLS = {name: f"https://github.com/formastack/{name}" for name in PROJECTS}
MODULES = [f"{project}-{part}" for project, parts in PROJECTS.items() for part in parts]
CRATES = sorted(
    [name for name in MODULES if name != "portico-render"]
    + [name + "-sys" for name in MODULES]
    + [name + "-build" for name in PROJECTS]
)


def run(*cmd, env=None, capture=False):
    result = subprocess.run(
        cmd,
        cwd=ROOT,
        env=env,
        check=True,
        text=True,
        stdout=subprocess.PIPE if capture else sys.stderr,
    )
    return result.stdout.strip() if capture else None


def read_toml(path):
    with path.open("rb") as file:
        return tomllib.load(file)


def cargo_config():
    config = ROOT / ".cargo/config"
    for path in (config, config.with_suffix(".toml")):
        if path.is_symlink() or (path.exists() and not path.is_file()):
            raise ValueError("Expected a regular Cargo configuration file")
    if config.exists() and config.with_suffix(".toml").exists():
        raise ValueError("both Cargo config files exist; keep only one")
    if not config.exists():
        config = config.with_suffix(".toml")
    return config


def local_checkout():
    config = cargo_config()
    data = read_toml(config) if config.exists() else {}
    patches = data.get("patch", {})
    env = data.get("env", {})
    roots = {}
    for project, url in URLS.items():
        if url in patches and url + ".git" in patches:
            raise ValueError(f"duplicate {project} patch sources")
        patch = patches.get(url, patches.get(url + ".git"))
        if patch is None:
            continue
        if not isinstance(patch, dict) or not patch:
            raise ValueError(f"invalid {project} patch")
        root = None
        for name in CRATES:
            if not name.startswith(project + "-"):
                continue
            entry = patch.get(name)
            path = entry.get("path") if isinstance(entry, dict) else None
            if not isinstance(path, str) or not path:
                raise ValueError(
                    f"incomplete {project} patch in {config}, missing {name}"
                )
            crate = (ROOT / path).resolve()
            root = root or crate.parent.parent
            if crate != root / "crates" / name:
                raise ValueError(f"inconsistent {project} patch for {name}")
        roots[project] = root
        for suffix, expected in (("SOURCE", root), ("BUILD", root / "build")):
            key = f"{project.upper()}_{suffix}_DIR"
            value = env.get(key)
            if key in env and (
                not isinstance(value, dict)
                or value.get("relative") is not True
                or (ROOT / value.get("value", "")).resolve() != expected
            ):
                raise ValueError(f"{key} does not match the patched {project} checkout")
    if roots and roots.keys() != PROJECTS.keys():
        raise ValueError("patch both Optics and Portico together")
    if (ROOT / ".git").exists():
        try:
            branch = run(
                "git", "symbolic-ref", "--quiet", "--short", "HEAD", capture=True
            )
        except subprocess.CalledProcessError as error:
            if error.returncode != 1:
                raise
            branch = None  # Detached HEAD in CI.
        if (branch == "local") != bool(roots):
            raise ValueError("Only the local branch uses the graphics patches.")
    if not roots:
        for key in env:
            if key.startswith(("OPTICS_", "PORTICO_")) and key not in (
                "OPTICS_SLANGC",
                "OPTICS_SPIRV_VAL",
            ):
                raise ValueError(
                    f"remove {key} from {config} to build the locked release"
                )
    return roots or None


def resolve_optics(local, *, refresh=False):
    def packages():
        flags = [] if local and refresh else ["--locked"]
        graph = json.loads(
            run("cargo", "metadata", "--format-version=1", *flags, capture=True)
        )
        return [
            p
            for p in graph["packages"]
            if p["name"].startswith(("optics-", "portico-"))
        ]

    resolved = packages()
    if local and refresh and any(p["source"] for p in resolved):
        args = [arg for name in CRATES for arg in ("-p", name)]
        try:
            run("cargo", "update", "--offline", *args)
        except subprocess.CalledProcessError:
            run("cargo", "update", *args)
        resolved = packages()
    if sorted(p["name"] for p in resolved) != CRATES:
        raise ValueError(
            "missing or duplicate graphics bindings in the Cargo dependency graph"
        )
    deps = read_toml(ROOT / "Cargo.toml")["workspace"]["dependencies"]
    releases = {}
    for p in resolved:
        name = p["name"]
        project = name.split("-")[0]
        if local:
            manifest = local[project] / "crates" / name / "Cargo.toml"
            if p["source"] or Path(p["manifest_path"]).resolve() != manifest:
                raise ValueError(f"patch did not resolve to {manifest}")
            continue
        pin = deps[project + ("-app" if project == "portico" else "-gfx")]
        rev = pin.get("rev", "")
        version = p["version"]
        if (
            not re.fullmatch(r"[0-9a-f]{40}", rev)
            or not re.fullmatch(r"\d+\.\d+\.\d+", version)
            or pin.get("version") != "=" + version
            or p["source"] != f"git+{URLS[project]}?rev={rev}#{rev}"
        ):
            raise ValueError(f"unexpected locked {name} version or revision")
        releases[project] = ("v" + version, rev)
    return releases


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


MANIFEST = ".terse-optics.json"


def installation_record(prefix, tag, revision):
    files = {}
    for path in sorted(prefix.rglob("*")):
        if path == prefix / MANIFEST:
            continue
        name = str(path.relative_to(prefix))
        if path.is_symlink():
            files[name] = {"link": str(path.readlink())}
        elif path.is_file():
            files[name] = digest(path)
    return {
        "version": 1,
        "tag": tag,
        "revision": revision,
        "architecture": os.uname().machine,
        "files": files,
    }


def cached(prefix, tag, revision, project):
    try:
        record = json.loads((prefix / MANIFEST).read_text())
        return record == installation_record(prefix, tag, revision) and installed(
            prefix, tag[1:], project
        )
    except (OSError, ValueError):
        return False


def installed(prefix, version, project):
    for name in PROJECTS[project]:
        module = f"{project}-{name}"
        pc = prefix / f"lib/pkgconfig/{module}.pc"
        if not pc.is_file() or f"Version: {version}" not in pc.read_text().splitlines():
            return False
        archive = prefix / f"lib/lib{project}_{name}.a"
        if (
            not archive.is_file()
            or not (prefix / f"lib/lib{project}_{name}.so").is_file()
        ):
            return False
        with archive.open("rb") as stream:
            if stream.read(8) != b"!<arch>\n" or not stream.read(1):
                return False
        header = prefix / f"include/{project}/{name}.h"
        if not header.is_file() or not header.stat().st_size:
            return False
    return True


def compile_release(src, build, prefix, tag, revision, env, project):
    """Build exactly the revision Cargo resolved, for CI or a private prefix."""
    run(
        "git",
        "clone",
        "--depth=1",
        "--branch",
        tag,
        "--single-branch",
        URLS[project] + ".git",
        src,
        env=env,
    )
    actual = run("git", "-C", src, "rev-parse", "HEAD", capture=True, env=env)
    if actual != revision:
        raise ValueError(
            f"{project} {tag} resolves to {actual}, Cargo.lock pins {revision}"
        )
    run(
        "meson",
        "setup",
        build,
        src,
        "--prefix",
        prefix,
        "--libdir=lib",
        "--buildtype=release",
        "-Dexamples=false",
        "-Dtests=false",
        env=env,
    )
    run("meson", "compile", "-C", build, env=env)


def install_release(tag, revision, env, project, upstream=""):
    cache = Path(env.get("XDG_CACHE_HOME") or Path.home() / ".cache").resolve()
    base = (
        cache / "terse" / project / f"{tag}-{revision}{upstream}" / os.uname().machine
    )
    base.mkdir(parents=True, exist_ok=True)
    prefix = base / "install"
    # Serialize cold builds across worktrees. Meson records the final prefix in
    # .pc files, so stage with DESTDIR and only publish a complete installation.
    with (base / "build.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if cached(prefix, tag, revision, project):
            return prefix
        if env.get("CARGO_NET_OFFLINE", "").lower() in ("1", "true"):
            raise ValueError(
                f"{project} {tag} cache is missing or invalid and CARGO_NET_OFFLINE is set"
            )
        print(
            f"Installing {project} {tag} ({revision[:12]}) in {prefix}", file=sys.stderr
        )
        with tempfile.TemporaryDirectory(dir=base) as tmp:
            src = Path(tmp) / "src"
            build = Path(tmp) / "build"
            stage = Path(tmp) / "stage"
            compile_release(src, build, prefix, tag, revision, env, project)
            run(
                "meson",
                "install",
                "--no-rebuild",
                "-C",
                build,
                "--destdir",
                stage,
                env=env,
            )
            staged = stage / prefix.relative_to("/")
            if not installed(staged, tag[1:], project):
                raise ValueError(f"incomplete {project} {tag} installation")
            record = installation_record(staged, tag, revision)
            (staged / MANIFEST).write_text(json.dumps(record, indent=2))
            if prefix.exists():
                prefix.rename(Path(tmp) / "incomplete")
            staged.rename(prefix)
    return prefix


def build_env(local, *, for_command=False):
    release = resolve_optics(local)
    env = os.environ.copy()
    # Do not let a previous shell's source, shader or link overrides mix the two modes.
    for key in list(env):
        if key.startswith(("OPTICS_", "PORTICO_")) and key not in (
            "OPTICS_SLANGC",
            "OPTICS_SPIRV_VAL",
        ):
            del env[key]
    for key in (
        "PKG_CONFIG_ALL_STATIC",
        "PKG_CONFIG_ALL_DYNAMIC",
        "PKG_CONFIG_DISABLE_UNINSTALLED",
    ):
        env.pop(key, None)
    paths = [
        path
        for path in env.get("PKG_CONFIG_PATH", "").split(os.pathsep)
        if path
        and not any((Path(path) / f"{m}-uninstalled.pc").exists() for m in MODULES)
    ]
    runtime_libs = []
    if not local:
        env.update(
            OPTICS_USE_INSTALLED="1",
            PORTICO_USE_INSTALLED="1",
            OPTICS_STATIC="1",
            PKG_CONFIG_DISABLE_UNINSTALLED="1",
        )
    # Portico's Meson probe needs the exact Optics tree selected above.
    for project, parts in PROJECTS.items():
        env["PKG_CONFIG_PATH"] = os.pathsep.join(paths)
        if local:
            root = local[project]
            build = root / "build"
            with (root / "meson.build").open("rb") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                if not (build / "build.ninja").exists():
                    run(
                        "meson",
                        "setup",
                        build,
                        root,
                        "--buildtype=debugoptimized",
                        "-Dtests=false",
                        "-Dexamples=false",
                        env=env,
                    )
                targets = [f"{project}_{part}:shared_library" for part in parts]
                run("meson", "compile", "-C", build, *targets, env=env)
            env[f"{project.upper()}_SOURCE_DIR"] = str(root)
            env[f"{project.upper()}_BUILD_DIR"] = str(build)
            env["OPTICS_DYNAMIC"] = "1"
            paths.insert(0, str(build / "meson-uninstalled"))
            runtime_libs.extend(build / "libs" / part for part in parts)
        else:
            upstream = "-" + release["optics"][1] if project == "portico" else ""
            prefix = install_release(*release[project], env, project, upstream)
            paths.insert(0, str(prefix / "lib/pkgconfig"))
            runtime_libs.append(prefix / "lib")
            env["PKG_CONFIG_PATH"] = os.pathsep.join(paths)
            for part in parts:
                module = f"{project}-{part}"
                if run(
                    "pkg-config", "--variable=prefix", module, env=env, capture=True
                ) != str(prefix):
                    raise ValueError(
                        f"pkg-config did not select {module} from {prefix}"
                    )
    env["PKG_CONFIG_PATH"] = os.pathsep.join(paths)
    if for_command:
        inherited = env.get("LD_LIBRARY_PATH")
        search = [str(path) for path in runtime_libs]
        if inherited:
            search.append(inherited)
        env["LD_LIBRARY_PATH"] = os.pathsep.join(search)
    return env
