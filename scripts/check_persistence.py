"""Run the persistence and editing contracts against synthetic workspaces only."""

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
    "reindex_copy_rejects_non_search_damage_and_reserved_destinations",
    "reindex_copy_includes_committed_wal_and_restores_search_membership",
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
    "maintenance_commands_are_headless_and_refuse_overwrite",
    "reindex_copy_repairs_legacy_titles_without_touching_the_source",
    "app::tests::failed_flush_aborts_document_switch",
    "app::tests::conflict_on_exit_saves_a_discoverable_draft_without_overwriting_the_note",
    "workspace::tests::production_rotation_only_counts_complete_owned_snapshots",
    "workspace::tests::failed_media_check_preserves_every_recovery_point_until_repaired",
    "workspace::tests::unresolved_references_never_displace_resolved_recovery_points",
    "app::tests::failed_replacement_keeps_the_active_draft_and_rolls_back_the_trash",
    "media::tests::portable_export_respects_reserved_or_redirected_asset_directories",
    "isolated_recovery_drill_preserves_content_and_rejects_damaged_copies",
}


# Use the same isolated Cargo run for the editing contract. Keep the names
# separate so the persistence scenario count still describes recovery coverage.
EDITOR_CORE = {
    "enter_splices_at_the_selected_separator_before_unicode_resegmentation",
    "inserting_before_a_combining_tail_keeps_the_next_keystroke_after_the_cluster",
    "table_enter_preserves_the_header_delimiter_pair_and_whole_line_endings",
    "exiting_a_fence_removes_the_whole_blank_row_without_touching_the_delimiter",
    "enter_after_a_divider_keeps_the_rule_and_opens_a_paragraph",
    "a_detached_selection_cannot_copy_or_delete_half_of_a_new_cluster",
    "indent_keeps_the_caret_outside_a_leading_combining_sequence",
    "markdown::tests::table_does_not_swallow_a_new_block_or_an_inline_code_example",
    "markdown::tests::annotated_records_distinguish_original_cr_from_windows_transport",
    "unmatched_backticks_keep_following_table_columns_editable",
    "heading_closers_and_dividers_never_cross_explicit_rows",
    "history::tests::history_keeps_the_latest_ack_and_allocation_cursor",
    "formatting_does_not_slice_a_multibyte_neighbour",
    "every_format_at_every_byte_of_mixed_source_replays_exactly",
    "multiline_paste_preserves_surviving_edge_ids_and_allocates_only_new_blocks",
    "word_actions_never_split_a_grapheme",
    "navigation_and_double_click_only_return_grapheme_stops",
    "copy_delete_and_undo_agree_at_every_selection_boundary",
    "replacing_a_boundary_cannot_move_the_insert_before_a_newly_combined_character",
    "adjacent_selection_and_direct_deletion_use_the_same_motion",
    "clipboard::tests::plain_paste_splices_exactly_at_both_edges_and_in_the_middle",
    "history::tests::abandoned_redo_branch_cannot_evict_reachable_undo_steps",
    "markdown::tests::source_grouping_requires_a_matching_table_header",
    "markdown::tests::annotated_records_keep_blank_and_multiline_blocks_and_literal_comments",
    "reveal_checks_at_most_one_touched_atom_per_source_atom",
    "tx::tests::every_explicit_break_ends_a_typing_run_on_both_sides",
}
EDITOR_DESKTOP = {
    "markdown::tests::markdown_view_streaming_append_reuses_unchanged_blocks_by_move",
    "markdown::tests::markdown_view_supports_custom_uri_image_resolver_and_paints_gpu_texture",
    "markdown::tests::standalone_markdown_view_renders_rich_document_and_hits_interactive_targets",
    "editor_view::tests::visible_image_hashes_respects_viewport_and_prefetch_window",
    "image_cache::tests::missing_images_over_budget_settle_until_the_window_changes",
    "app::tests::return_echo_is_one_edit_and_preserves_the_kind_of_break",
    "app::tests::navigating_back_to_the_same_caret_starts_a_new_undo_step",
    "app::tests::copy_code_action_uses_the_visible_header_without_moving_the_caret",
    "app::clipboard::tests::native_host_cut_paste_and_undo_restore_source_and_selection",
    "app::clipboard::tests::focus_or_motion_in_one_input_batch_invalidates_a_delayed_paste",
    "app::clipboard::tests::a_cancelled_editor_reply_cannot_land_in_a_focused_search_field",
    "editor_view::tests::fence_header_preserves_editable_spaces_and_never_splits_crlf",
    "layout::tests::long_whitespace_rows_bound_the_shaping_window_and_preserve_every_stop",
    "canvas::tests::draw_image_rrect_paints_pixels_and_clips_rounded_corners",
    "app::input::tests::enter_and_shift_enter_differ_in_structure_but_copy_the_same_source",
    "app::input::tests::toggling_fences_twice_preserves_explicit_breaks_and_the_caret",
    "app::tests::cut_and_undo_restore_both_kinds_of_break_and_the_selection",
    "app::tests::ime_commit_is_one_undo_step_and_return_does_not_split_the_block",
    "app::clipboard::transport::tests::host_queue_never_admits_a_truncated_utf8_prefix",
    "app::clipboard::tests::oversized_cut_and_host_paste_leave_selection_and_history_intact",
    "app::clipboard::tests::literal_blocks_request_text_and_preserve_image_paths",
    "app::clipboard::tests::delayed_responses_cannot_move_to_another_selection_or_session",
    "app::clipboard::tests::new_text_requests_discard_replies_already_queued_by_an_older_request",
    "editor_view::tests::logical_breaks_match_painted_rows_navigation_and_prefix_reveal",
    "editor_view::tests::explicit_break_uses_line_leading_and_block_boundary_adds_prose_gap",
    "editor_view::pixel_tests::selected_separators_paint_once_even_when_both_local_ranges_are_empty",
    "editor_view::tests::large_selected_block_emits_one_run_per_delimiter_and_content_interval",
}

if sys.platform.startswith("linux"):
    EDITOR_DESKTOP.update({
        "app::clipboard::tests::wayland_timeout_does_not_let_a_retry_adopt_a_late_reply",
        "app::clipboard::tests::overlapping_native_offers_cannot_supply_the_next_request",
        "app::clipboard::tests::only_a_middle_press_in_the_editor_accepts_a_primary_selection",
    })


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
    for domain, core, desktop in (
        ("persistence", CORE, DESKTOP),
        ("editing", EDITOR_CORE, EDITOR_DESKTOP),
    ):
        required = core | desktop if full else core
        missing = required - passed
        if missing:
            raise ValueError(f"missing successful {domain} tests: " + ", ".join(sorted(missing)))
        print(f"All {len(required)} required {domain} scenarios passed.")


def test_environment(home, full=False):
    """Redirect accidental default-path access while keeping Cargo's toolchain."""
    env = os.environ.copy()
    if full:
        env["TERSE_REQUIRE_GRAPHICS_TESTS"] = "1"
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


def check_architecture_boundaries():
    """Enforce [INV-ARCH-02], [INV-ARCH-05], and [INV-ARCH-06] via Cargo's graph."""
    def deps_of(pkg):
        out = subprocess.check_output(
            ["cargo", "tree", "--locked", "-p", pkg, "-e", "normal,build",
             "--prefix", "none", "--color", "never"],
            cwd=ROOT, encoding="utf-8",
        )
        return {line.split()[0] for line in out.splitlines() if line.strip()} - {pkg}

    markdown_deps = deps_of("magimark")
    if markdown_deps:
        raise ValueError(
            f"[INV-ARCH-05] magimark must have zero dependencies, found: {sorted(markdown_deps)}"
        )

    editor_forbidden = {
        dep for dep in deps_of("terse-editor")
        if dep == "terse-store" or dep.startswith(("optics-", "portico-"))
    }
    if editor_forbidden:
        raise ValueError(
            f"[INV-ARCH-02] terse-editor pulled forbidden dependencies: {sorted(editor_forbidden)}"
        )

    render_forbidden = {
        dep for dep in deps_of("terse-render")
        if dep in {"terse-editor", "terse-store"} or dep.startswith("portico-")
    }
    if render_forbidden:
        raise ValueError(
            f"[INV-ARCH-06] terse-render pulled forbidden dependencies: {sorted(render_forbidden)}"
        )


def run_suite(full):
    graph = subprocess.check_output(
        ["cargo", "tree", "--locked", "-p", "terse-app", "-e", "normal,build,features",
         "-i", "terse-store", "--color", "never"], cwd=ROOT, encoding="utf-8",
    )
    if 'terse-store feature "test-support"' in graph:
        raise ValueError("the shipping application enables raw test-only database access")
    check_architecture_boundaries()
    packages = ["--workspace"] if full else ["-p", "magimark", "-p", "terse-editor", "-p", "terse-store"]
    with tempfile.TemporaryDirectory(prefix="terse-test-profile-") as home:
        result = subprocess.run(
            ["cargo", "test", "--locked", *packages, "--", "--include-ignored",
             "--format", "pretty", "--color", "never"],
            cwd=ROOT, env=test_environment(home, full), stdout=subprocess.PIPE,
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
