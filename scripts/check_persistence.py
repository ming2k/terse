"""Run the persistence contract against synthetic workspaces only."""

import argparse
from itertools import chain
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from xml.etree import ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = "crates/terse-store/src/schema.rs"
FIXTURES = "crates/terse-store/tests/fixtures"

# Guard specific failure modes. Extra tests cannot compensate for losing
# coverage of a previously observed data-loss path.
CORE = {
    "every_released_format_upgrades_without_losing_data",
    "a_read_only_workspace_opens_and_reports_read_only_on_write",
    "v6_live_wal_commits_reach_both_the_upgrade_and_rollback_image",
    "missing_or_changed_external_media_never_replaces_the_original",
    "intermediate_versions_are_accepted_only_with_their_own_layout",
    "invalid_legacy_ranges_and_unrepresentable_payloads_leave_disk_untouched",
    "interrupted_wal_publication_can_be_retried_from_the_old_version",
    "unrelated_and_future_databases_are_rejected_byte_for_byte",
    "document_lifecycle_matches_reference_across_reopens_and_restores",
    "abrupt_process_exit_preserves_committed_content_and_discards_partial_edits",
    "exports_preserve_neighbours_and_recovery_images_but_can_replace_markdown",
    "protected_names_stay_unused_even_when_targets_are_missing",
    "recovery_bundle_files_are_write_once_even_for_the_same_workspace",
    "sqlite_full_rolls_back_the_document_and_allows_retry",
    "background_backup_reads_the_last_commit_during_a_write",
    "verified_restore_includes_committed_wal_and_assets_and_never_overwrites",
    "failed_preimage_verification_blocks_collection_and_rolls_back_its_repairs",
    "destructive_collection_keeps_a_verified_standalone_preimage",
    "partial_capture_uris_do_not_generate_noop_collection_images",
    "damaged_or_unresolved_media_prevents_unrelated_deletions",
}
DESKTOP = {
    "app::tests::failed_flush_aborts_document_switch",
    "app::tests::conflict_on_exit_saves_a_discoverable_draft_without_overwriting_the_note",
    "workspace::tests::production_rotation_only_counts_complete_owned_snapshots",
    "workspace::tests::failed_media_check_preserves_every_recovery_point_until_repaired",
    "workspace::tests::unresolved_references_never_displace_resolved_recovery_points",
    "app::tests::failed_replacement_keeps_the_active_draft_and_rolls_back_the_trash",
    "media::tests::portable_export_respects_reserved_or_redirected_asset_directories",
    "isolated_recovery_drill_preserves_content_and_rejects_damaged_copies",
}


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def check_contract(base=None, staged=False):
    """Read either the proposed index or the working tree, never a mixture."""
    def read(name):
        if staged:
            entry = git("ls-files", "--stage", "--", name)
            if not entry.startswith(b"100644 "):
                raise ValueError(f"missing regular staged file {name}")
            return git("show", f":{name}")
        path = ROOT / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"missing regular file {name}")
        return path.read_bytes()

    if base:
        commit = git("rev-parse", "--verify", "--end-of-options", f"{base}^{{commit}}").decode().strip()
        names = git("ls-tree", "-rz", "--name-only", commit, "--", FIXTURES)
        for name in names.decode().split("\0"):
            if name.endswith(".sql") and git("show", f"{commit}:{name}") != read(name):
                raise ValueError(f"historical fixture changed: {name}. Add a new version instead.")

    versions = re.findall(rb"(?m)^pub const SCHEMA_VERSION: i64 = ([0-9]+);", read(SCHEMA))
    if len(versions) != 1 or int(versions[0]) < 7:
        raise ValueError("expected a single SCHEMA_VERSION declaration at v7 or later")
    version = int(versions[0])
    for n in chain((1, 6), range(7, version + 1)):
        if not read(f"{FIXTURES}/v{n}.sql").strip():
            raise ValueError(f"empty v{n} fixture")
    # A lower constant would otherwise quietly stop replaying the latest
    # fixture, even if its SQL had never been touched.
    if staged:
        files = git("ls-files", "-z", "--", FIXTURES).decode().split("\0")
    else:
        files = [str(p) for p in (ROOT / FIXTURES).glob("*.sql")]
    for name in files:
        match = re.fullmatch(r"v([0-9]+)\.sql", Path(name).name)
        if match and int(match[1]) > version:
            raise ValueError(f"{name} is newer than SCHEMA_VERSION {version}")
    print(f"Persistence fixtures through v{version} checked", flush=True)


def check_results(output, full):
    passed = set(re.findall(r"(?m)^test (\S+) \.\.\. ok$", output))
    required = CORE | DESKTOP if full else CORE
    missing = required - passed
    if missing:
        raise ValueError("missing successful persistence tests: " + ", ".join(sorted(missing)))
    print(f"All {len(required)} required persistence scenarios passed.")


def test_environment(home):
    """Redirect accidental default-path access while keeping Cargo's toolchain."""
    env = os.environ.copy()
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    # The render tests use system and per-user fonts. Preserve only that
    # discovery path, without exposing the default workspace as application data.
    fonts = Path(env.get("XDG_DATA_HOME") or Path.home() / ".local/share") / "fonts"
    if sys.platform.startswith("linux") and fonts.is_dir():
        config = Path(home) / "fontconfig"
        config.mkdir()
        root = ET.Element("fontconfig")
        ET.SubElement(root, "dir").text = str(fonts)
        ET.ElementTree(root).write(config / "fonts.conf", encoding="utf-8")
    env.update(
        HOME=home, USERPROFILE=home, XDG_DATA_HOME=home, XDG_CONFIG_HOME=home,
        LOCALAPPDATA=home, APPDATA=home,
    )
    return env


def run_suite(full):
    graph = subprocess.check_output(
        ["cargo", "tree", "--locked", "-p", "terse-app", "-e", "normal,build,features",
         "-i", "terse-store", "--color", "never"], cwd=ROOT, encoding="utf-8",
    )
    if 'terse-store feature "test-support"' in graph:
        raise ValueError("the shipping application enables raw test-only database access")
    packages = ["--workspace"] if full else ["-p", "terse-editor", "-p", "terse-store"]
    with tempfile.TemporaryDirectory(prefix="terse-test-profile-") as home:
        result = subprocess.run(
            ["cargo", "test", "--locked", *packages, "--", "--include-ignored",
             "--format", "pretty", "--color", "never"],
            cwd=ROOT, env=test_environment(home), stdout=subprocess.PIPE,
            encoding="utf-8", errors="replace",
        )
        if any(Path(home).rglob("workspace.sqlite")):
            raise ValueError("a test initialized a default user workspace")
    print(result.stdout, end="", flush=True)
    result.check_returncode()
    check_results(result.stdout, full)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="compare historical SQL against this Git commit (default HEAD)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--staged", action="store_true", help="check only the proposed Git index")
    mode.add_argument("--full", action="store_true", help="also run desktop and CLI tests with Optics")
    args = parser.parse_args()
    base = args.base
    if base is None and (ROOT / ".git").exists():
        # A new repository may not have a first commit yet.
        if not args.staged or subprocess.run(
            ["git", "rev-parse", "--verify", "--quiet", "HEAD"], cwd=ROOT,
            stdout=subprocess.DEVNULL,
        ).returncode == 0:
            base = "HEAD"
    check_contract(base, args.staged)
    if not args.staged:
        run_suite(args.full)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"persistence check failed: {error}")
