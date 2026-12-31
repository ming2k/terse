"""Unit tests for the dual-worktree Optics workflow, cache, and pre-commit hook.

No network access, real GPU, or native toolchain required.
"""

import json
import os
import shutil
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

from lib import optics

SCRIPTS = Path(__file__).resolve().parents[1]
TAG = "v0.0.139"
VERSIONS = {"optics": TAG[1:], "portico": "0.0.2"}
REV = "a" * 40
SOURCE = f"git+{optics.URLS['optics']}?rev={REV}#{REV}"
DIRECT_CRATES = (
    "optics-build",
    "optics-gfx",
    "optics-text",
    "portico-app",
    "portico-ui",
    "portico-window",
)
ALL_CRATES = optics.CRATES


class OpticsWorkflowTests(unittest.TestCase):
    def setUp(self):
        import tempfile

        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / "terse"
        self.config = self.root / ".cargo/config.toml"
        self.config.parent.mkdir(parents=True)
        self.local = self.root.parent / "optics"
        self.roots = {"optics": self.local, "portico": self.root.parent / "portico"}
        self.roots["portico"].mkdir()
        (self.roots["portico"] / "meson.build").touch()
        self.local.mkdir()
        (self.local / "meson.build").touch()
        self.enterContext(patch.object(optics, "ROOT", self.root))
        self.enterContext(
            patch.dict(os.environ, {"XDG_CACHE_HOME": tmp.name}, clear=True)
        )
        self.env = dict(os.environ)
        deps = "\n".join(
            f'{name} = {{ git = "{optics.URLS[name.split("-")[0]]}", rev = "{REV}", version = "={VERSIONS[name.split("-")[0]]}" }}'
            for name in DIRECT_CRATES
        )
        (self.root / "Cargo.toml").write_text(f"[workspace.dependencies]\n{deps}\n")
        (self.root / "Cargo.lock").write_text(f'[[package]]\nsource = "{SOURCE}"\n')
        self.calls = []
        self.source = SOURCE
        self.update_switches_to_local = False
        self.enterContext(patch.object(optics, "run", self.command))

    def enable_patch(self):
        entries = []
        for project, url in optics.URLS.items():
            entries.append(f'[patch."{url}"]')
            entries.extend(
                f'{name} = {{ path = "../{project}/crates/{name}" }}'
                for name in ALL_CRATES
                if name.startswith(project + "-")
            )
        self.config.write_text(
            "\n".join(entries) + "\n"
            "[env]\n"
            'OPTICS_SOURCE_DIR = { value = "../optics", relative = true }\n'
            'OPTICS_BUILD_DIR = { value = "../optics/build", relative = true }\n'
            'OPTICS_DYNAMIC = "1"\n'
        )
        self.source = None

    def command(self, *args, env=None, capture=False):
        self.calls.append((args, env))
        if args[:2] == ("cargo", "update"):
            if self.update_switches_to_local:
                self.source = None
            return ""
        if args[:2] == ("cargo", "metadata"):
            return json.dumps(
                {
                    "packages": [
                        {
                            "name": name,
                            "version": VERSIONS[name.split("-")[0]],
                            "source": self.source
                            and self.source.replace(
                                "/optics?", "/" + name.split("-")[0] + "?"
                            ),
                            "manifest_path": str(
                                self.roots[name.split("-")[0]]
                                / "crates"
                                / name
                                / "Cargo.toml"
                            ),
                        }
                        for name in ALL_CRATES
                    ]
                }
            )
        if args[0] == "git" and "rev-parse" in args:
            return REV
        if args[:2] == ("meson", "install"):
            setup = next(
                cmd for cmd, _ in reversed(self.calls) if cmd[:2] == ("meson", "setup")
            )
            prefix = setup[setup.index("--prefix") + 1]
            staged = args[-1] / prefix.relative_to("/")
            project = prefix.parents[2].name
            for name in optics.PROJECTS[project]:
                module = f"{project}-{name}"
                pc = staged / f"lib/pkgconfig/{module}.pc"
                pc.parent.mkdir(parents=True, exist_ok=True)
                pc.write_text(f"Version: {VERSIONS[project]}\n")
                (staged / f"lib/lib{project}_{name}.a").write_bytes(b"!<arch>\nfixture")
                (staged / f"lib/lib{project}_{name}.so").write_bytes(b"library")
                header = staged / f"include/{project}/{name}.h"
                header.parent.mkdir(parents=True, exist_ok=True)
                header.write_text("/* fixture */")
        if args[0] == "pkg-config":
            return str(Path(env["PKG_CONFIG_PATH"].split(os.pathsep)[0]).parents[1])
        return ""

    def test_rejects_mismatched_branch_and_patch(self):
        (self.root / ".git").touch()
        with (
            patch.object(optics, "run", return_value="local"),
            self.assertRaisesRegex(ValueError, "local branch"),
        ):
            optics.local_checkout()
        self.enable_patch()
        with (
            patch.object(optics, "run", return_value="main"),
            self.assertRaisesRegex(ValueError, "local branch"),
        ):
            optics.local_checkout()

    def test_detached_head_accepts_only_release_graph(self):
        (self.root / ".git").touch()
        with patch.object(
            optics, "run", side_effect=subprocess.CalledProcessError(1, "git")
        ):
            self.assertIsNone(optics.local_checkout())
            self.enable_patch()
            with self.assertRaisesRegex(ValueError, "local branch"):
                optics.local_checkout()

    def test_rejects_symlink_and_shadowed_cargo_config(self):
        self.config.symlink_to(self.root / "missing")
        with self.assertRaisesRegex(ValueError, "regular Cargo"):
            optics.cargo_config()
        self.config.unlink()
        self.enable_patch()
        shadow = self.config.with_suffix("")
        shadow.touch()
        with self.assertRaisesRegex(ValueError, "both Cargo"):
            optics.local_checkout()

    def test_rejects_partial_patch_and_mismatched_env_paths(self):
        # Missing -sys crates must be rejected before Cargo can touch Cargo.lock.
        partial = "\n".join(
            f'{name} = {{ path = "../optics/crates/{name}" }}' for name in DIRECT_CRATES
        )
        self.config.write_text(f'[patch."{optics.URLS["optics"]}"]\n{partial}\n')
        with self.assertRaisesRegex(ValueError, "incomplete optics patch"):
            optics.local_checkout()
        self.assertEqual(self.calls, [])

        self.enable_patch()
        self.config.write_text(
            self.config.read_text().replace("../optics/build", "../other/build")
        )
        with self.assertRaisesRegex(ValueError, "OPTICS_BUILD_DIR"):
            optics.local_checkout()

    def test_canonical_rejects_stray_optics_env_in_config(self):
        self.config.write_text('[env]\nOPTICS_DYNAMIC = "1"\n')
        with self.assertRaisesRegex(ValueError, "remove OPTICS_DYNAMIC"):
            optics.local_checkout()

    def test_canonical_env_ignores_sibling_pc_and_shell_overrides(self):
        os.environ.update(
            OPTICS_BUILD_DIR="stale", OPTICS_DYNAMIC="1", LD_LIBRARY_PATH="/third-party"
        )
        sibling_pc = self.local / "build/meson-uninstalled"
        sibling_pc.mkdir(parents=True)
        (sibling_pc / "optics-gfx-uninstalled.pc").touch()
        os.environ["PKG_CONFIG_PATH"] = f"{sibling_pc}:/other/pc"

        env = optics.build_env(None, for_command=True)
        self.assertEqual(env["OPTICS_STATIC"], "1")
        self.assertEqual(env["OPTICS_USE_INSTALLED"], "1")
        self.assertNotIn("OPTICS_BUILD_DIR", env)
        self.assertNotIn("OPTICS_DYNAMIC", env)
        self.assertNotIn(str(sibling_pc), env["PKG_CONFIG_PATH"])
        self.assertTrue(env["PKG_CONFIG_PATH"].endswith(":/other/pc"))
        self.assertIn(REV, env["PKG_CONFIG_PATH"])
        portico, optics_pc, _ = env["PKG_CONFIG_PATH"].split(os.pathsep)
        self.assertEqual(
            env["LD_LIBRARY_PATH"],
            f"{Path(optics_pc).parent}:{Path(portico).parent}:/third-party",
        )
        self.assertEqual(env["PORTICO_USE_INSTALLED"], "1")

    def test_local_env_builds_all_shared_libraries_and_clears_static_flags(self):
        self.enable_patch()
        os.environ.update(PKG_CONFIG_ALL_STATIC="1", PKG_CONFIG_DISABLE_UNINSTALLED="1")
        env = optics.build_env(self.roots, for_command=True)
        self.assertEqual(env["OPTICS_SOURCE_DIR"], str(self.local))
        self.assertEqual(env["OPTICS_BUILD_DIR"], str(self.local / "build"))
        self.assertEqual(env["OPTICS_DYNAMIC"], "1")
        self.assertNotIn("PKG_CONFIG_ALL_STATIC", env)
        self.assertNotIn("PKG_CONFIG_DISABLE_UNINSTALLED", env)
        commands = [cmd for cmd, _ in self.calls if cmd[:2] == ("meson", "compile")]
        self.assertEqual(len(commands), 2)
        for cmd, (project, parts) in zip(commands, optics.PROJECTS.items()):
            for name in parts:
                self.assertIn(f"{project}_{name}:shared_library", cmd)
                self.assertIn(
                    str(self.roots[project] / "build/libs" / name),
                    env["LD_LIBRARY_PATH"].split(os.pathsep),
                )

    def test_rejects_partial_portico_patch(self):
        self.enable_patch()
        self.config.write_text(
            self.config.read_text().replace("portico-render-sys =", "unused =")
        )
        with self.assertRaisesRegex(ValueError, "portico-render-sys"):
            optics.local_checkout()

    def test_refresh_runs_cargo_update_only_when_locked_version_differs(self):
        self.enable_patch()
        # Already resolved to local: no cargo update call needed.
        optics.resolve_optics(self.roots, refresh=True)
        self.assertFalse(any(cmd[:2] == ("cargo", "update") for cmd, _ in self.calls))

        # Still locked to git tag (e.g. first setup after Optics bumped): triggers update.
        self.calls.clear()
        self.source = SOURCE
        self.update_switches_to_local = True
        optics.resolve_optics(self.roots, refresh=True)
        self.assertTrue(
            any(cmd[:3] == ("cargo", "update", "--offline") for cmd, _ in self.calls)
        )

        # Canonical refresh stays strictly locked.
        self.calls.clear()
        self.source = SOURCE
        optics.resolve_optics(None, refresh=True)
        self.assertIn("--locked", self.calls[-1][0])

    def test_cache_offline_reuse_corruption_detection_and_moved_tag(self):
        prefix = optics.install_release(TAG, REV, self.env, "optics")
        self.calls.clear()
        offline = dict(self.env, CARGO_NET_OFFLINE="true")
        self.assertEqual(optics.install_release(TAG, REV, offline, "optics"), prefix)
        self.assertEqual(self.calls, [])

        for rel in ("lib/liboptics_gfx.a", "include/optics/text.h", optics.MANIFEST):
            with self.subTest(rel=rel):
                (prefix / rel).write_bytes(b"corrupt")
                with self.assertRaisesRegex(ValueError, "OFFLINE"):
                    optics.install_release(TAG, REV, offline, "optics")
                optics.install_release(TAG, REV, self.env, "optics")
                self.assertTrue(optics.cached(prefix, TAG, REV, "optics"))

        with self.assertRaisesRegex(ValueError, "Cargo.lock pins"):
            optics.install_release(TAG, "b" * 40, self.env, "optics")

    def test_pre_commit_hook_guardrails(self):
        scripts = self.root / "scripts"
        scripts.mkdir()
        shutil.copytree(SCRIPTS / "lib", scripts / "lib")
        shutil.copy(SCRIPTS / "dev.py", scripts)
        hook = SCRIPTS.parent / ".githooks/pre-commit"

        subprocess.run(["git", "init", "-q", "-b", "local"], cwd=self.root, check=True)
        subprocess.run(
            ["git", "config", "user.email", "test@example.com"],
            cwd=self.root,
            check=True,
        )
        subprocess.run(
            ["git", "config", "user.name", "Test"], cwd=self.root, check=True
        )
        self.enable_patch()

        # 1. Refuses staged .cargo/config.toml even if force-added.
        subprocess.run(
            ["git", "add", "-f", ".cargo/config.toml"], cwd=self.root, check=True
        )
        result = subprocess.run(
            ["sh", hook], cwd=self.root, capture_output=True, text=True, check=False
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Refusing to commit local Cargo configuration", result.stderr)
        subprocess.run(
            ["git", "rm", "--cached", "-q", ".cargo/config.toml"],
            cwd=self.root,
            check=True,
        )

        # 2. Refuses staged Cargo.lock in local mode.
        subprocess.run(["git", "add", "Cargo.lock"], cwd=self.root, check=True)
        result = subprocess.run(
            ["sh", hook], cwd=self.root, capture_output=True, text=True, check=False
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("refusing to commit a locally patched Cargo.lock", result.stderr)
        subprocess.run(
            ["git", "rm", "--cached", "-q", "Cargo.lock"], cwd=self.root, check=True
        )

        # 3. Refuses release-shaped version bump in Cargo.toml in local mode.
        with (self.root / "Cargo.toml").open("a") as file:
            file.write('\n[workspace.package]\nversion = "0.2.0"\n')
        subprocess.run(["git", "add", "Cargo.toml"], cwd=self.root, check=True)
        result = subprocess.run(
            ["sh", hook], cwd=self.root, capture_output=True, text=True, check=False
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("refusing a release-shaped commit", result.stderr)
