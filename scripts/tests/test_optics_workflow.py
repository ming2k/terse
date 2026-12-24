"""Unit tests for the dual-worktree Optics workflow, cache, and pre-commit hook.

No network access, real GPU, or native toolchain required.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import unittest
from unittest.mock import patch

from lib import optics

SCRIPTS = Path(__file__).resolve().parents[1]
TAG = "v0.0.122"
REV = "a" * 40
SOURCE = f"git+{optics.OPTICS}?tag={TAG}#{REV}"
DIRECT_CRATES = (
    "optics-app",
    "optics-window",
    "optics-ui",
    "optics-gfx",
    "optics-text",
    "optics-build",
)
ALL_CRATES = sorted(set(DIRECT_CRATES) | set(optics.SYS_CRATES))


class OpticsWorkflowTests(unittest.TestCase):
    def setUp(self):
        import tempfile

        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / "terse"
        self.config = self.root / ".cargo/config.toml"
        self.config.parent.mkdir(parents=True)
        self.local = self.root.parent / "optics"
        self.local.mkdir()
        (self.local / "meson.build").touch()
        self.enterContext(patch.object(optics, "ROOT", self.root))
        self.enterContext(
            patch.dict(os.environ, {"XDG_CACHE_HOME": tmp.name}, clear=True)
        )
        self.env = dict(os.environ)
        deps = "\n".join(
            f'{name} = {{ git = "{optics.OPTICS}", tag = "{TAG}" }}'
            for name in DIRECT_CRATES
        )
        (self.root / "Cargo.toml").write_text(f"[workspace.dependencies]\n{deps}\n")
        (self.root / "Cargo.lock").write_text(f'[[package]]\nsource = "{SOURCE}"\n')
        self.calls = []
        self.source = SOURCE
        self.update_switches_to_local = False
        self.enterContext(patch.object(optics, "run", self.command))

    def enable_patch(self):
        entries = "\n".join(
            f'{name} = {{ path = "../optics/crates/{name}" }}' for name in ALL_CRATES
        )
        self.config.write_text(
            f'[patch."{optics.OPTICS}"] # local checkout\n'
            f"{entries}\n\n"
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
                            "source": self.source,
                            "manifest_path": str(
                                self.local / "crates" / name / "Cargo.toml"
                            ),
                        }
                        for name in ALL_CRATES
                    ]
                }
            )
        if args[0] == "git" and "rev-parse" in args:
            return REV
        if args[:2] == ("meson", "install"):
            setup = next(cmd for cmd, _ in self.calls if cmd[:2] == ("meson", "setup"))
            prefix = setup[setup.index("--prefix") + 1]
            staged = args[-1] / prefix.relative_to("/")
            for module in optics.MODULES:
                pc = staged / f"lib/pkgconfig/{module}.pc"
                pc.parent.mkdir(parents=True, exist_ok=True)
                pc.write_text(f"Version: {TAG[1:]}\n")
            for name in optics.COMPONENTS:
                (staged / f"lib/liboptics_{name}.a").write_bytes(b"!<arch>\nfixture")
                (staged / f"lib/liboptics_{name}.so").write_bytes(b"library")
                header = staged / f"include/optics/{name}.h"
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
            f'{name} = {{ path = "../optics/crates/{name}" }}'
            for name in DIRECT_CRATES
        )
        self.config.write_text(f'[patch."{optics.OPTICS}"]\n{partial}\n')
        with self.assertRaisesRegex(ValueError, "incomplete Optics patch"):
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
        lib = Path(env["PKG_CONFIG_PATH"].split(os.pathsep)[0]).parent
        self.assertEqual(env["LD_LIBRARY_PATH"], f"{lib}:/third-party")

    def test_local_env_builds_all_shared_libraries_and_clears_static_flags(self):
        self.enable_patch()
        os.environ.update(
            PKG_CONFIG_ALL_STATIC="1", PKG_CONFIG_DISABLE_UNINSTALLED="1"
        )
        env = optics.build_env(self.local, for_command=True)
        self.assertEqual(env["OPTICS_SOURCE_DIR"], str(self.local))
        self.assertEqual(env["OPTICS_BUILD_DIR"], str(self.local / "build"))
        self.assertEqual(env["OPTICS_DYNAMIC"], "1")
        self.assertNotIn("PKG_CONFIG_ALL_STATIC", env)
        self.assertNotIn("PKG_CONFIG_DISABLE_UNINSTALLED", env)
        compile_cmd = next(
            cmd for cmd, _ in self.calls if cmd[:2] == ("meson", "compile")
        )
        for name in optics.COMPONENTS:
            self.assertIn(f"optics_{name}:shared_library", compile_cmd)
            self.assertIn(
                str(self.local / "build/libs" / name),
                env["LD_LIBRARY_PATH"].split(os.pathsep),
            )

    def test_refresh_runs_cargo_update_only_when_locked_version_differs(self):
        self.enable_patch()
        # Already resolved to local: no cargo update call needed.
        optics.resolve_optics(self.local, refresh=True)
        self.assertFalse(any(cmd[:2] == ("cargo", "update") for cmd, _ in self.calls))

        # Still locked to git tag (e.g. first setup after Optics bumped): triggers update.
        self.calls.clear()
        self.source = SOURCE
        self.update_switches_to_local = True
        optics.resolve_optics(self.local, refresh=True)
        self.assertTrue(
            any(
                cmd[:3] == ("cargo", "update", "--offline") for cmd, _ in self.calls
            )
        )

        # Canonical refresh stays strictly locked.
        self.calls.clear()
        self.source = SOURCE
        optics.resolve_optics(None, refresh=True)
        self.assertIn("--locked", self.calls[-1][0])

    def test_cache_offline_reuse_corruption_detection_and_moved_tag(self):
        prefix = optics.install_release(TAG, REV, self.env)
        self.calls.clear()
        offline = dict(self.env, CARGO_NET_OFFLINE="true")
        self.assertEqual(optics.install_release(TAG, REV, offline), prefix)
        self.assertEqual(self.calls, [])

        for rel in ("lib/liboptics_app.a", "include/optics/ui.h", optics.MANIFEST):
            with self.subTest(rel=rel):
                (prefix / rel).write_bytes(b"corrupt")
                with self.assertRaisesRegex(ValueError, "OFFLINE"):
                    optics.install_release(TAG, REV, offline)
                optics.install_release(TAG, REV, self.env)
                self.assertTrue(optics.cached(prefix, TAG, REV))

        with self.assertRaisesRegex(ValueError, "Cargo.lock pins"):
            optics.install_release(TAG, "b" * 40, self.env)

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
            ["sh", hook], cwd=self.root, capture_output=True, text=True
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
            ["sh", hook], cwd=self.root, capture_output=True, text=True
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
            ["sh", hook], cwd=self.root, capture_output=True, text=True
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("refusing a release-shaped commit", result.stderr)
