# Editing semantics and regression checks

[Visible line breaks](../../adr/0013-editor-breaks-and-plain-text-exchange.md)
define the writing style. The [boundary proposal](../../adr/0014-selection-boundaries-and-clipboard-integrity.md)
explains the implementation and its limits. The [keyboard guide](../../reference/keyboard-shortcuts.md)
describes the user controls.

## Run the checks

For quick feedback on source edits, run the public integration suite.

```bash
cargo test --locked -p terse-editor --test editing_semantics
```

The existing isolated runner verifies **both** the editing and persistence
contracts from the same Cargo output. Its core mode needs no GPU. Full mode
sets `TERSE_REQUIRE_GRAPHICS_TESTS=1` and requires a working offscreen device
and a CJK font. A software Vulkan device is sufficient.

```bash
python3 -B scripts/check_persistence.py
./scripts/with-optics.sh python3 -B scripts/check_persistence.py --full
python3 -B -m unittest discover -s scripts/tests -t scripts -v
```

For a focused pixel check with mandatory device initialization, run

```bash
TERSE_REQUIRE_GRAPHICS_TESTS=1 ./scripts/with-optics.sh cargo test --locked -p terse-app selected_separators
```

## What must stay observable

| Contract | Regression evidence |
| --- | --- |
| A Return key with a matching bare LF echo is one edit. Committed multiline IME text is retained. | `return_echo_is_one_edit_and_preserves_the_kind_of_break`, `ime_commit_is_one_undo_step_and_return_does_not_split_the_block` |
| Replacing a separator and typing before a combining mark preserve the intended insertion point. | `enter_splices_at_the_selected_separator_before_unicode_resegmentation`, `inserting_before_a_combining_tail_keeps_the_next_keystroke_after_the_cluster` |
| Formatting preserves UTF-8 and selection direction. Keyboard and pointer actions land on grapheme boundaries. | `formatting_does_not_slice_a_multibyte_neighbour`, `every_format_at_every_byte_of_mixed_source_replays_exactly`, `word_actions_never_split_a_grapheme` |
| The selected bytes match what gets copied, deleted, restored and painted. Both directions include the same empty fragments. | `copy_delete_and_undo_agree_at_every_selection_boundary`, `selected_separators_paint_once_even_when_both_local_ranges_are_empty` |
| Explicit rows agree before and after layout. Wrapping never changes the source. | `logical_breaks_match_painted_rows_navigation_and_prefix_reveal`, `soft_wrap_has_two_distinct_reachable_caret_positions` |
| The table header and delimiter must agree. An explicit fence separator is removed exactly once when toggling back to prose. | `source_grouping_requires_a_matching_table_header`, `toggling_fences_twice_preserves_explicit_breaks_and_the_caret` |
| Table rows end at a new block. Enter keeps the header and delimiter together. Fence header spaces remain editable. | `table_does_not_swallow_a_new_block_or_an_inline_code_example`, `table_enter_preserves_the_header_delimiter_pair_and_whole_line_endings`, `fence_header_preserves_editable_spaces_and_never_splits_crlf` |
| The host round-trips cut text. Focus changes cannot pass cancelled editor content into search. | `native_host_cut_paste_and_undo_restore_source_and_selection`, `a_cancelled_editor_reply_cannot_land_in_a_focused_search_field` |
| A pending paste belongs to its original target. Drain old replies before requesting text. | `delayed_responses_cannot_move_to_another_selection_or_session`, `new_text_requests_discard_replies_already_queued_by_an_older_request` |
| A possible partial host delivery must leave the selection, document and history intact. | `host_queue_never_admits_a_truncated_utf8_prefix`, `oversized_cut_and_host_paste_leave_selection_and_history_intact` |
| A history branch retains every reachable undo step that fits. Replaying a step preserves save and allocator progress. | `abandoned_redo_branch_cannot_evict_reachable_undo_steps`, `history_keeps_the_latest_ack_and_allocation_cursor` |
| Long whitespace rows retain every insertion point and bound the amount of text measured per row. | `long_whitespace_rows_bound_the_shaping_window_and_preserve_every_stop` |
| Reveal checks scale with the number of source atoms. Nested formatting keeps the same visible intervals. | `reveal_checks_at_most_one_touched_atom_per_source_atom`, `run_sweep_matches_nested_and_clipped_style_membership`, `large_selected_block_emits_one_run_per_delimiter_and_content_interval` |

The [runner](../../../scripts/check_persistence.py) names mandatory cases in
`EDITOR_CORE` and `EDITOR_DESKTOP`. Keep those sets aligned with test renames.
Device setup failures must fail the full run. Raw Cargo tests can skip graphics
on machines without a device. Queue tests use synthetic payloads in a headless
UI. The cut and paste integration test uses the in-memory clipboard callbacks
of the headless application. Linux cases also simulate primary selection
offers, overlapping requests and the Wayland timeout. These tests do not
access the system clipboard or certify external clipboard providers. Use operation counts for complexity checks and report wall-clock
measurements separately from shaping and painting.
