"""Exercise the persistence gate against disposable Git repositories."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import check_persistence as gate


class PersistenceGateTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.hook = gate.ROOT / ".githooks/pre-commit"
        self.enterContext(patch.object(gate, "ROOT", self.root))
        # Inherited GIT_DIR / GIT_INDEX_FILE can redirect even a command
        # launched from the temporary directory into the caller's checkout.
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(HOME=tmp.name, XDG_CONFIG_HOME=tmp.name, GIT_CONFIG_NOSYSTEM="1")
        self.enterContext(patch.dict(os.environ, env, clear=True))
        self.schema = self.root / gate.SCHEMA
        self.samples = self.root / gate.FIXTURES
        for folder in (self.schema.parent, self.samples):
            folder.mkdir(parents=True)
        self.set_version(7)
        for n in (1, 6, 7):
            (self.samples / f"v{n}.sql").write_bytes(b"original\n")
        gate.git("init", "-q", "-b", "main")
        gate.git("add", ".")
        gate.git("-c", "user.email=local@example.org", "-c", "user.name=Local",
                 "-c", "commit.gpgsign=false", "commit", "-qm", "baseline")

    def set_version(self, version):
        self.schema.write_bytes(f"pub const SCHEMA_VERSION: i64 = {version};\n".encode())

    def test_hook_reads_staged_bytes_even_after_unstaged_repair(self):
        scripts = self.root / "scripts"
        scripts.mkdir()
        shutil.copy(Path(gate.__file__), scripts)
        sample = self.samples / "v6.sql"
        sample.write_bytes(b"weakened\n")
        gate.git("add", gate.FIXTURES)
        sample.write_bytes(b"original\n")
        gate.check_contract("HEAD")
        out = subprocess.run(["sh", self.hook], cwd=self.root, capture_output=True, text=True)
        self.assertNotEqual(out.returncode, 0)
        self.assertIn("historical fixture changed", out.stderr)
        self.assertEqual(gate.git("show", f":{gate.FIXTURES}/v6.sql"), b"weakened\n")

    def test_renamed_or_deleted_fixtures_are_blocked(self):
        sample = self.samples / "v1.sql"
        sample.rename(self.samples / "v2.sql")
        gate.git("add", "-A")
        for staged in (False, True):
            with self.assertRaisesRegex(ValueError, "v1.sql"):
                gate.check_contract("HEAD", staged)

    def test_base_comparison_detects_changes_already_committed_on_branch(self):
        (self.samples / "v7.sql").write_bytes(b"rewritten\n")
        gate.git("-c", "user.email=local@example.org", "-c", "user.name=Local",
                 "-c", "commit.gpgsign=false", "commit", "-qam", "changed fixture")
        gate.check_contract("HEAD")
        with self.assertRaisesRegex(ValueError, "historical fixture changed"):
            gate.check_contract("HEAD^")

    def test_new_schema_and_fixture_must_land_together(self):
        self.set_version(8)
        gate.git("add", gate.SCHEMA)
        (self.samples / "v8.sql").write_bytes(b"new\n")
        with self.assertRaisesRegex(ValueError, "v8.sql"):
            gate.check_contract("HEAD", staged=True)
        gate.git("add", gate.FIXTURES)
        gate.check_contract("HEAD", staged=True)
        self.set_version(7)
        with self.assertRaisesRegex(ValueError, "newer"):
            gate.check_contract("HEAD")

    def test_missing_case_is_not_offset_by_extra_successes(self):
        passing = [f"test {t} ... ok" for t in gate.CORE | gate.EDITOR_CORE]
        gate.check_results("\n".join(passing), False)
        with self.assertRaisesRegex(ValueError, "missing successful"):
            gate.check_results("\n".join(passing), True)
        incomplete = passing[1:] + ["test extra ... ok"] * 100
        with self.assertRaisesRegex(ValueError, "missing successful"):
            gate.check_results("\n".join(incomplete), False)

    def test_full_run_needs_an_executed_graphics_contract(self):
        self.assertEqual(gate.test_environment(self.root, full=True)["TERSE_REQUIRE_GRAPHICS_TESTS"], "1")
        required = gate.CORE | gate.DESKTOP | gate.EDITOR_CORE | gate.EDITOR_DESKTOP
        missing = "editor_view::pixel_tests::selected_separators_paint_once_even_when_both_local_ranges_are_empty"
        passing = [f"test {t} ... ok" for t in required - {missing}]
        with self.assertRaisesRegex(ValueError, "missing successful editing tests"):
            gate.check_results("\n".join(passing + [f"test {missing} ... ignored"]), True)
        gate.check_results("\n".join(passing + [f"test {missing} ... ok"]), True)

    def test_shipping_graph_rejects_test_only_connection_access(self):
        with (
            patch.object(subprocess, "check_output", return_value='terse-store feature "test-support"'),
            self.assertRaisesRegex(ValueError, "test-only"),
        ):
            gate.run_suite(False)

    def test_architecture_boundaries_reject_forbidden_crate_edges(self):
        def fake_tree(violation):
            def _run(cmd, **_kwargs):
                pkg = cmd[cmd.index("-p") + 1]
                trees = {
                    "magimark": "magimark v0.1.0\n",
                    "terse-editor": "terse-editor v0.1.1\nmagimark v0.1.0\n",
                    "terse-render": "terse-render v0.1.1\nmagimark v0.1.0\noptics-gfx v0.0.139\n",
                }
                trees.update(violation)
                return trees[pkg]
            return _run

        with patch.object(subprocess, "check_output", side_effect=fake_tree({})):
            gate.check_architecture_boundaries()

        for violation, expected in (
            ({"magimark": "magimark v0.1.0\nunicode-segmentation v1.0.0\n"}, "INV-ARCH-05"),
            ({"terse-editor": "terse-editor v0.1.1\noptics-gfx v0.0.139\n"}, "INV-ARCH-02"),
            ({"terse-render": "terse-render v0.1.1\nterse-store v0.1.1\n"}, "INV-ARCH-06"),
            ({"terse-render": "terse-render v0.1.1\nterse-editor v0.1.1\n"}, "INV-ARCH-06"),
            ({"terse-editor": "terse-editor v0.1.1\nportico-window-sys v0.0.2\n"}, "INV-ARCH-02"),
            ({"terse-render": "terse-render v0.1.1\nportico-render-sys v0.0.2\n"}, "INV-ARCH-06"),
            ({"terse-render": "terse-render v0.1.1\nportico-ui v0.0.2\n"}, "INV-ARCH-06"),
        ):
            with (
                patch.object(subprocess, "check_output", side_effect=fake_tree(violation)),
                self.assertRaisesRegex(ValueError, expected),
            ):
                gate.check_architecture_boundaries()

    def test_redirects_profile_without_losing_the_toolchain(self):
        profile = self.root / "profile"
        profile.mkdir()
        toolchain = dict(CARGO_HOME="cargo-cache", RUSTUP_HOME="rustup-cache")
        with patch.dict(os.environ, toolchain):
            original = os.environ.copy()
            env = gate.test_environment(str(profile))
            self.assertEqual(os.environ, original)
        for key in ("HOME", "USERPROFILE", "XDG_DATA_HOME", "XDG_CONFIG_HOME",
                    "APPDATA", "LOCALAPPDATA"):
            self.assertEqual(env[key], str(profile))
        for key, value in toolchain.items():
            self.assertEqual(env[key], value)
