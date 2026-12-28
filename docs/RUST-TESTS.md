# Rust test parity

Every C# test of `tests/SimpleGit.Core.Tests` and `tests/SimpleGit.Workspace.Tests` and the Rust test that answers it, or the reason there is none. Rust tests keep the C# name in snake_case; where the name differs, the table says which tests cover it. Paths are relative to `crates/`; `file::name` is an integration test under `tests/` or a unit test in `src/`.

Both test projects use the same Git discipline as the Rust ones: real Git in disposable repositories, a private Git configuration, no network. The C# `Theory` cases are Rust loops over the same cases inside one test (the literal arguments of every C# theory case were checked against the Rust source).

Totals: 524 C# tests. Not ported: 4 (listed below, each with its reason). Gone with what they tested: 5, marked **gone** in their row, and `AuthenticationSimulationTests`. Everything else has at least one Rust counterpart. That each Rust test named here is in the file given is checked by `sgd_core/tests/shell_git_lint.rs::every_test_that_the_list_names_is_there`.

Not ported:
- `HelperTests.Cancelled_requests_never_leave_bytes_for_the_next_request`
- `LatestRequestTests.Beginning_a_request_cancels_and_retires_the_previous_one`
- `CloneDialogTests.The_authentication_slot_receives_the_url_field_and_follows_it`
- `SyncCardTimingTests.A_slow_read_says_reading_after_150_ms_and_the_rows_replace_it`

## CherryPickTests (Core tests, `CherryPickTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Options_become_Git_arguments_in_the_order_the_dialog_shows` | `sgd_core/src/cherry_pick.rs::options_become_arguments_in_the_order_the_app_shows_them` |
| `Commits_are_applied_in_the_order_given_each_recording_where_it_came_from` | `sgd_core/tests/cherry_pick.rs::commits_are_applied_in_the_order_given_each_recording_where_it_came_from` |
| `Without_record_origin_the_message_is_the_original` | `sgd_core/tests/cherry_pick.rs::without_record_origin_the_message_is_the_original` |
| `No_commit_stages_the_changes_of_every_commit_and_leaves_nothing_in_progress` | `sgd_core/tests/cherry_pick.rs::no_commit_stages_the_changes_of_every_commit_and_leaves_nothing_in_progress` |
| `A_conflict_stops_on_its_commit_and_continue_commits_the_resolution_with_the_original_message` | `sgd_core/tests/cherry_pick.rs::a_conflict_stops_on_its_commit_and_continue_commits_the_resolution_with_the_original_message` |
| `Continue_with_conflicts_left_fails_and_keeps_the_state` | `sgd_core/tests/cherry_pick.rs::continue_with_conflicts_left_fails_and_keeps_the_state` |
| `Skip_drops_the_stopped_commit_and_picks_the_rest` | `sgd_core/tests/cherry_pick.rs::skip_drops_the_stopped_commit_and_picks_the_rest` |
| `Abort_returns_the_branch_to_where_it_was` | `sgd_core/tests/cherry_pick.rs::abort_returns_the_branch_to_where_it_was` |
| `A_commit_whose_change_is_already_there_stops_as_empty_and_skip_goes_on` | `sgd_core/tests/cherry_pick.rs::a_commit_whose_change_is_already_there_stops_as_empty_and_skip_goes_on` |
| `A_merge_commit_is_applied_against_the_chosen_parent_also_beside_an_ordinary_commit` | `sgd_core/tests/cherry_pick.rs::a_merge_commit_is_applied_against_the_chosen_parent_and_refused_beside_another` (the built-in engine picks a merge commit on its own only) |
| `A_merge_commit_without_a_parent_is_refused_and_leaves_nothing_in_progress` | `sgd_core/tests/cherry_pick.rs::a_merge_commit_without_a_parent_is_refused_and_leaves_nothing_in_progress` |
| `A_sequence_that_stops_before_a_merge_without_a_parent_is_read_as_in_progress_and_skip_goes_on` | `sgd_core/tests/cherry_pick.rs::a_merge_commit_without_a_parent_is_refused_and_leaves_nothing_in_progress` (no such sequence is begun) |
| `Staged_changes_refuse_the_start_and_stay_as_they_were` | `sgd_core/tests/cherry_pick.rs::staged_changes_refuse_the_start_and_stay_as_they_were` |
| `An_untracked_file_in_the_way_refuses_the_start_and_names_it` | `sgd_core/tests/cherry_pick.rs::an_untracked_file_in_the_way_refuses_the_start_and_names_it` |
| `A_cherry_pick_started_in_a_terminal_is_read_from_its_state_files` | `sgd_core/tests/cherry_pick.rs::a_cherry_pick_started_in_a_terminal_is_read_from_its_state_files` |
| `A_revert_is_not_a_cherry_pick` | `sgd_core/tests/cherry_pick.rs::a_revert_is_not_a_cherry_pick` |
| `Missing_commits_leave_out_those_HEAD_has_also_as_an_earlier_cherry_pick` | `sgd_core/tests/cherry_pick.rs::missing_commits_leave_out_those_head_has_also_as_an_earlier_cherry_pick` |
| `Taking_a_side_resolves_and_stages_the_path_and_a_deleted_side_stages_the_deletion` | `sgd_core/tests/cherry_pick.rs::taking_a_side_resolves_and_stages_the_path_and_a_deleted_side_stages_the_deletion` |
| `Branch_tips_list_local_branches_first_and_leave_out_symbolic_references` | `sgd_core/tests/cherry_pick.rs::branch_tips_list_local_branches_first_and_leave_out_symbolic_references` |

## CommitReadEquivalenceTests (Core tests, `CommitReadEquivalenceTests.cs`)

| C# test | Rust test |
| --- | --- |
| `File_lists_match_git_for_every_commit_and_parent` | `sgd_core/tests/commit_read_equivalence.rs::file_lists_match_git_for_every_commit_and_parent` |
| `Porcelain_only_settings_send_parent_comparisons_to_the_command_line` | `sgd_core/tests/commit_read_equivalence.rs::diff_relative_changes_no_file_list_and_needs_no_command_line` |
| `Syntax_sources_match_cat_file_for_every_kind_and_side` | `sgd_core/tests/commit_read_equivalence.rs::syntax_sources_match_cat_file_for_every_kind_and_side` |

## GitLocationsCacheTests (Core tests, `GitLocationsCacheTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_settings_variable_moves_the_cache_next_to_the_settings_file` | `sgd_core/tests/locations_cache.rs::the_settings_variable_moves_the_cache_next_to_the_settings_file` |
| `An_isolated_run_writes_and_reads_the_cache_next_to_its_settings_file` | `sgd_core/tests/locations_cache.rs::an_isolated_run_writes_and_reads_the_cache_next_to_its_settings_file` |
| `Core_takes_the_variable_from_its_environment` | `sgd_core/tests/locations_cache.rs::git_confirms_its_locations_into_the_cache_next_to_the_settings_file` |

## HelperTests (Core tests, `HelperTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Cancelled_requests_never_leave_bytes_for_the_next_request` | **not ported**: C# only: the long-lived `git cat-file --batch` helper whose byte stream a cancelled request could corrupt is replaced by in-process blob reads in Rust. |
| `Helpers_stop_on_close_and_dispose_and_never_lock_the_index` | **gone**: the app has no helper process. |
| `A_write_through_the_library_releases_helpers_first` | `sgd_core/tests/writes.rs::worktrees_add_lock_move_and_remove` (no helper process; what the engine has read of a worktree does not stop its removal) |
| `Removing_a_worktree_finishes_while_a_reader_still_holds_its_entry` | `sgd_core/tests/native_worktree_remove.rs::a_removal_that_fails_at_any_step_loses_nothing_and_can_be_finished`<br>`sgd_core/tests/native_worktree_remove.rs::a_file_held_open_by_another_program_stops_the_removal_before_anything_is_deleted`<br>`sgd_core/tests/native_worktree_remove.rs::a_main_a_missing_and_a_locked_worktree_are_refused_as_git_refuses_them` |

## HistoryTests (Core tests, `HistoryTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Merges_equal_dates_clock_skew_and_odd_messages_match_git_log` | `sgd_core/tests/history.rs::merges_equal_dates_clock_skew_and_odd_messages_match_git_log` |
| `Fixture_first_pages_match_git_log` | `sgd_core/tests/history.rs::fixture_first_pages_match_git_log_medium`<br>`sgd_core/tests/history.rs::fixture_first_pages_match_git_log_large` |
| `Search_by_commit_id_matches_rev_parse_and_git_log_without_a_process` | `sgd_core/tests/history.rs::search_by_commit_id_matches_rev_parse_and_git_log_without_a_process` |
| `Dates_follow_strict_iso_8601` | `sgd_core/src/native.rs::dates_follow_strict_iso_8601` |
| `Subjects_follow_format_subject` | `sgd_core/src/native.rs::subjects_follow_format_subject` |

## IndexFileTests (Core tests, `IndexAndHandleTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Entries_match_ls_files_for_every_index_version` | `sgd_core/src/index_tests.rs::entries_match_ls_files_for_index_version_2`<br>`sgd_core/src/index_tests.rs::entries_match_ls_files_for_index_version_3`<br>`sgd_core/src/index_tests.rs::entries_match_ls_files_for_index_version_4` |
| `Conflict_stages_are_reported_and_have_no_stage_zero_entry` | `sgd_core/src/index_tests.rs::conflict_stages_are_reported_and_have_no_stage_zero_entry` |

## HandleReuseTests (Core tests, `IndexAndHandleTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Changes_made_by_git_are_visible_to_a_reused_handle` | `sgd_core/tests/handle_reuse.rs::changes_made_by_git_are_visible_to_a_reused_handle` |

## InventoryTests (Core tests, `InventoryTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Branches_worktrees_and_remotes_match_git` | `sgd_core/tests/inventory.rs::branches_worktrees_and_remotes_match_git` |
| `A_bare_repository_with_worktrees_matches_git` | `sgd_core/tests/inventory.rs::a_bare_repository_with_worktrees_matches_git` |
| `Stamp_notices_each_kind_of_change_and_inventory_is_reused_otherwise` | `sgd_core/tests/inventory.rs::stamp_notices_each_kind_of_change_and_inventory_is_reused_otherwise` |

## OperationTests (Core tests, `OperationTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Progress_lines_are_parsed` | `sgd_core/src/progress.rs::progress_lines_are_parsed` |
| `Cancelling_a_fetch_while_receiving_leaves_the_repository_unchanged_and_usable` | `sgd_core/tests/network_native.rs::a_cancelled_fetch_changes_no_reference_and_no_pack`<br>`sgd_core/tests/native_transport.rs::a_fetch_cancelled_during_the_pack_leaves_no_reference_and_no_pack` |
| `Cancelling_a_push_while_writing_leaves_both_repositories_unchanged_and_usable` | `sgd_core/tests/native_push_into_folder.rs::a_cancelled_push_did_nothing_or_all` |
| `Remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing` | `sgd_core/tests/transfers.rs::remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing` |
| `A_cancellation_during_local_reference_updates_is_ignored_and_the_fetch_completes` | `sgd_core/tests/transfers.rs::a_cancel_during_the_reference_updates_stops_all_of_them_or_none` |
| `Cancelling_a_clone_removes_the_new_directory` | `sgd_core/tests/transfers.rs::cancelling_a_clone_removes_the_new_directory` |
| `Local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled` | `sgd_core/tests/operations.rs::local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled`<br>`sgd_core/tests/transfers.rs::local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled` |

## PatchEquivalenceTests (Core tests, `PatchEquivalenceTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Commit_and_worktree_patches_match_git_for_special_cases` | `sgd_core/tests/patch_equivalence.rs::commit_and_worktree_patches_match_git_for_special_cases` |
| `Patch_read_options_deliver_complete_lines_and_carriage_returns_on_both_routes` | `sgd_core/tests/patch_equivalence.rs::complete_patches_keep_long_lines_and_carriage_returns` |
| `Index_abbreviations_follow_the_object_count_and_stay_unique` | `sgd_core/tests/patch_equivalence.rs::index_abbreviations_follow_the_object_count_and_stay_unique` |
| `Fixture_history_patches_match_git` | `sgd_core/tests/patch_equivalence.rs::fixture_history_patches_match_git_medium`<br>`sgd_core/tests/patch_equivalence.rs::fixture_history_patches_match_git_large` |

## RefreshReadTests (Core tests, `RefreshReadTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_stash_list_read_in_process_equals_gits` | `sgd_core/tests/refresh_read.rs::the_stash_list_read_in_process_equals_gits` |
| `Packed_references_and_an_empty_list_match_git` | `sgd_core/tests/refresh_read.rs::packed_references_and_an_empty_list_match_git` |
| `Replace_references_leave_the_stash_list_to_git` | `sgd_core/tests/native_replaced_absent.rs::a_replacement_of_an_object_that_is_here_is_refused` (the stash list is one of the reads) |
| `The_configured_author_is_read_once_while_the_configuration_is_unchanged` | `sgd_core/tests/refresh_read.rs::the_configured_author_is_read_once_while_the_configuration_is_unchanged` |
| `An_onbranch_include_is_read_again_after_a_branch_switch` | `sgd_core/tests/refresh_read.rs::an_onbranch_include_is_read_again_after_a_branch_switch` |

## RouteSelectorTests (Core tests, `RouteSelectorTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_slow_first_native_read_is_a_warm_up_and_the_next_read_measures_native_again` | `sgd_core/src/route_selector_tests.rs::a_slow_first_native_read_is_a_warm_up_and_the_next_read_measures_native_again` |
| `A_native_route_that_stays_slow_is_compared_with_git_after_the_warm_up` | `sgd_core/src/route_selector_tests.rs::a_native_route_that_stays_slow_is_compared_with_git_after_the_warm_up` |
| `A_declined_native_read_is_not_retried_as_a_warm_up` | `sgd_core/src/route_selector_tests.rs::a_declined_native_read_is_not_retried_as_a_warm_up` |

## SpeedUpTests (Core tests, `SpeedUpTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_Git_build_line_gives_the_version_and_the_daemon_feature` | `sgd_core/src/speed_up.rs::the_git_build_line_gives_the_version_and_the_daemon_feature` |
| `The_version_line_is_the_first_line_git_version_prints` | `sgd_core/tests/speed_up.rs::the_version_line_is_the_first_line_git_version_prints` |
| `Read_reports_support_and_the_local_values_without_writing` | `sgd_core/tests/speed_up.rs::read_reports_support_and_the_local_values_without_writing` |
| `Apply_sets_the_local_keys_and_writes_the_caches_and_remove_takes_them_out` | `sgd_core/tests/speed_up.rs::apply_sets_the_local_keys_and_writes_the_caches_and_remove_takes_them_out` |
| `Initialized_submodules_get_the_settings_in_their_own_configuration` | `sgd_core/tests/speed_up.rs::initialized_submodules_get_the_settings_in_their_own_configuration` |
| `After_the_warm_up_the_refresh_and_the_submodule_read_use_the_untracked_cache` | `sgd_core/tests/speed_up.rs::after_the_warm_up_the_refresh_and_the_submodule_read_use_the_untracked_cache` |
| `A_folder_that_is_not_a_checkout_top_or_a_bare_repository_is_refused_without_writing` | `sgd_core/tests/speed_up.rs::a_folder_that_is_not_a_checkout_top_or_a_bare_repository_is_refused_without_writing` |
| `Without_a_file_monitor_only_the_untracked_cache_is_turned_on` | `sgd_core/tests/speed_up.rs::without_a_file_monitor_on_linux_only_the_untracked_cache_is_turned_on`<br>`sgd_core/tests/speed_up.rs::without_a_file_monitor_on_old_git_only_the_untracked_cache_is_turned_on`<br>`sgd_core/tests/speed_up.rs::without_a_file_monitor_in_a_build_without_the_daemon_only_the_untracked_cache_is_turned_on` |
| `On_a_network_drive_the_file_monitor_is_skipped_and_the_untracked_cache_follows_Gits_test` | `sgd_core/tests/speed_up.rs::on_a_network_drive_the_file_monitor_is_skipped_and_the_untracked_cache_follows_gits_test` |
| `A_file_monitor_hook_the_user_configured_is_kept` | `sgd_core/tests/speed_up.rs::a_file_monitor_hook_the_user_configured_is_kept` |
| `A_worktree_whose_file_monitor_runs_can_be_deleted` | `sgd_core/tests/native_file_monitor.rs::a_worktree_that_gits_file_monitor_watches_is_deleted_whole` |
| `A_worktree_whose_file_monitor_runs_can_be_moved_and_its_daemon_is_stopped_first` | `sgd_core/tests/native_file_monitor.rs::a_worktree_that_gits_file_monitor_watches_is_moved_whole_and_git_sees_the_next_edit` |
| `A_commit_that_waits_behind_a_speed_up_is_counted_until_the_speed_up_ends` | `sgd_core/tests/speed_up.rs::a_commit_that_waits_behind_a_speed_up_is_counted_until_the_speed_up_ends` |
| `Stopping_a_file_monitor_that_does_not_run_is_quiet` | `sgd_core/tests/speed_up.rs::stopping_a_file_monitor_that_does_not_run_is_quiet` |

## StashTests (Core tests, `StashTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Stash_subjects_name_the_branch_and_the_message` | `sgd_core/src/stash.rs::stash_subjects_name_the_branch_and_the_message` |
| `Stashes_list_newest_first_with_branch_message_and_time` | `sgd_core/tests/stash.rs::stashes_list_newest_first_with_branch_message_and_time` |
| `Nothing_to_stash_is_a_result_not_an_error` | `sgd_core/tests/stash.rs::nothing_to_stash_is_a_result_not_an_error` |
| `An_untracked_only_stash_lists_its_files_as_added_and_compares_them` | `sgd_core/tests/stash.rs::an_untracked_only_stash_lists_its_files_as_added_and_compares_them` |
| `Stash_files_combine_tracked_changes_and_untracked_files_and_compare_against_the_base` | `sgd_core/tests/stash.rs::stash_files_combine_tracked_changes_and_untracked_files_and_compare_against_the_base` |
| `Apply_restores_staged_and_unstaged_changes_and_keeps_the_stash` | `sgd_core/tests/stash.rs::apply_restores_staged_and_unstaged_changes_and_keeps_the_stash` |
| `Apply_without_the_staged_state_when_Git_cannot_restore_the_index` | `sgd_core/tests/stash.rs::a_staged_change_over_a_change_in_head_is_refused_by_name_with_nothing_changed` |
| `A_conflict_is_reported_with_its_paths_and_keeps_the_stash` | `sgd_core/tests/stash.rs::a_conflict_is_reported_with_its_paths_and_keeps_the_stash` |
| `Local_changes_in_the_way_are_an_error_and_change_nothing` | `sgd_core/tests/stash.rs::local_changes_in_the_way_are_an_error_and_change_nothing` |
| `A_changed_stash_list_is_refused_by_commit_id` | `sgd_core/tests/stash.rs::a_changed_stash_list_is_refused_by_commit_id` |
| `Drop_removes_only_that_stash` | `sgd_core/tests/stash.rs::drop_removes_only_that_stash` |
| `A_detached_HEAD_stash_has_no_branch` | `sgd_core/tests/stash.rs::a_detached_head_stash_has_no_branch` |
| `Stashes_are_shared_by_every_worktree_and_the_stamp_follows_them` | `sgd_core/tests/stash.rs::stashes_are_shared_by_every_worktree_and_the_stamp_follows_them` |
| `A_bare_repository_has_no_stash_list` | `sgd_core/tests/stash.rs::a_bare_repository_has_no_stash_list` |

## StatusEquivalenceTests (Core tests, `StatusEquivalenceTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Ordinary_changes_match_git` | `sgd_core/tests/status_equivalence.rs::ordinary_changes_match_git_without_autocrlf`<br>`sgd_core/tests/status_equivalence.rs::ordinary_changes_match_git_with_autocrlf` |
| `Upstream_tracking_and_detached_head_match_git` | `sgd_core/tests/status_equivalence.rs::upstream_tracking_and_detached_head_match_git` |
| `Declines_rather_than_differs_for_renames_attributes_and_new_index_formats` | `sgd_core/tests/native_status_wave2.rs::staged_renames_pair_the_way_git_pairs_them`<br>`sgd_core/tests/native_status_g2.rs::d2_an_attribute_rule_concerns_the_files_it_matches`<br>`sgd_core/tests/native_status_g2.rs::d5_an_intent_to_add_entry_is_refused_for_that_file_only`<br>`sgd_core/tests/native_status_wave2.rs::big_and_version_4_indexes_match_git` |
| `Linked_worktrees_use_git_because_libgit2_misses_their_repository_configuration` | `sgd_core/tests/status_equivalence.rs::linked_worktrees_match_git` |
| `Route_choice_follows_the_index_header` | `sgd_core/tests/native_status_wave2.rs::big_and_version_4_indexes_match_git` (there is no choice: the built-in engine reads an index of any size) |

## SubmoduleRepositoryTests (Core tests, `SubmoduleRepositoryTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_list_comes_from_files_and_matches_git` | `sgd_core/tests/submodules.rs::the_list_comes_from_files_and_matches_git` |
| `A_branch_in_packed_refs_is_read_from_there` | `sgd_core/tests/submodules.rs::a_branch_in_packed_refs_is_read_from_there` |
| `The_status_says_which_submodule_change_can_be_staged` | `sgd_core/tests/submodule_status.rs::the_status_record_says_what_is_inside_and_what_moved`<br>(same assertions on `changed_inside`, `commit_moved`, `can_stage`, `head_object`/`index_object` and a staged pointer, on that test's fixture) |
| `Compare_counts_and_lists_the_commits_between_recorded_and_checked_out` | `sgd_core/tests/submodules.rs::compare_counts_and_lists_the_commits_between_recorded_and_checked_out` |
| `Compare_names_a_commit_the_submodule_does_not_have` | `sgd_core/tests/submodules.rs::compare_names_a_commit_the_submodule_does_not_have` |
| `Changes_inside_are_counted_up_to_the_limit` | `sgd_core/tests/submodules.rs::changes_inside_are_counted_up_to_the_limit` |
| `Declarations_come_from_gitmodules` | `sgd_core/tests/submodules.rs::declarations_come_from_gitmodules` |
| `A_submodule_checkout_names_its_superproject` | `sgd_core/tests/submodules.rs::a_submodule_checkout_names_its_superproject` |
| `Initialize_clones_and_checks_out_the_recorded_commit` | `sgd_core/tests/submodules.rs::initialize_clones_and_checks_out_the_recorded_commit` |
| `Check_out_recorded_and_latest_move_the_submodule_as_git_does` | `sgd_core/tests/submodules.rs::check_out_recorded_and_latest_move_the_submodule_as_git_does` |
| `Sync_copies_the_url_from_gitmodules` | `sgd_core/tests/submodules.rs::sync_copies_the_url_from_gitmodules` |
| `Add_and_remove_leave_what_git_leaves` | `sgd_core/tests/submodules.rs::add_and_remove_leave_what_git_leaves` |
| `Unreferenced_commits_are_counted_only_for_a_detached_checkout` | `sgd_core/tests/submodules.rs::unreferenced_commits_are_counted_only_for_a_detached_checkout` |

## SubmoduleStatusTests (Core tests, `SubmoduleStatusTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Dirt_inside_a_submodule_is_read_separately_and_together_matches_git` | `sgd_core/tests/submodule_status.rs::dirt_inside_a_submodule_is_read_separately_and_together_matches_git` |
| `A_clean_submodule_has_no_changes_inside_and_its_stamp_follows_commits_not_edits` | `sgd_core/tests/submodule_status.rs::a_clean_submodule_has_no_changes_inside_and_its_stamp_follows_commits_not_edits` |
| `An_ignore_rule_reads_gits_own_answer` | `sgd_core/tests/submodule_status.rs::an_ignore_rule_in_gitmodules_reads_gits_own_answer`<br>`sgd_core/tests/submodule_status.rs::an_ignore_rule_in_the_configuration_reads_gits_own_answer` |
| `A_private_global_configuration_is_the_one_checked_for_ignore_rules` | `sgd_core/tests/submodule_status.rs::a_private_global_configuration_without_a_rule_leaves_the_content_out`<br>`sgd_core/tests/submodule_status.rs::a_private_global_configuration_with_a_rule_reads_gits_own_answer` |
| `A_checkout_without_submodules_lists_none` | `sgd_core/tests/submodule_status.rs::a_checkout_without_submodules_lists_none` |

## SyncCommitsTests (Core tests, `SyncCommitsTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Older_Git_missing_upstream_answers_mean_no_upstream` | `sgd_core/src/sync_commits.rs::older_git_missing_upstream_answers_mean_no_upstream` |
| `Ahead_lists_what_a_push_sends` | `sgd_core/tests/sync_commits.rs::ahead_lists_what_a_push_sends` |
| `Behind_lists_what_a_pull_brings_with_the_authors` | `sgd_core/tests/sync_commits.rs::behind_lists_what_a_pull_brings_with_the_authors` |
| `A_diverged_branch_lists_both_sides` | `sgd_core/tests/sync_commits.rs::a_diverged_branch_lists_both_sides` |
| `More_commits_than_the_limit_keep_the_newest_and_count_them_all` | `sgd_core/tests/sync_commits.rs::more_commits_than_the_limit_keep_the_newest_and_count_them_all` |
| `No_upstream_detached_unborn_and_a_gone_upstream_have_no_range` | `sgd_core/tests/sync_commits.rs::no_upstream_detached_unborn_and_a_gone_upstream_have_no_range` |
| `Unpublished_commits_are_those_on_no_remote` | `sgd_core/tests/sync_commits.rs::unpublished_commits_are_those_on_no_remote` |
| `The_last_fetch_is_the_newest_FETCH_HEAD_of_the_repository_and_its_worktrees` | `sgd_core/tests/sync_commits.rs::the_last_fetch_is_the_newest_fetch_head_of_the_repository_and_its_worktrees` |

## UnpushedTests (Core tests, `UnpushedTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_linear_branch_ahead_by_three` | `sgd_core/tests/unpushed.rs::a_linear_branch_ahead_by_three` |
| `A_merge_brings_its_side_commits` | `sgd_core/tests/unpushed.rs::a_merge_brings_its_side_commits` |
| `No_upstream_detached_and_unborn_are_empty` | `sgd_core/tests/unpushed.rs::no_upstream_detached_and_unborn_are_empty` |
| `A_diverged_branch_lists_only_its_own_commits` | `sgd_core/tests/unpushed.rs::a_diverged_branch_lists_only_its_own_commits` |
| `More_commits_than_the_cap_are_truncated_like_max_count_and_cached_until_refs_move` | `sgd_core/tests/unpushed.rs::more_commits_than_the_cap_are_truncated_like_max_count_and_cached_until_refs_move` |

## WriteRouteTests (Core tests, `WriteRouteTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Hooks_see_the_same_environment_as_through_the_wrapper` | `sgd_core/tests/write_route.rs::hooks_see_the_same_environment_as_through_the_wrapper` |

## AuthenticationSimulationTests (Workspace tests, `AuthenticationSimulationTests.cs`)

Not ported any more: they drove a command Git with a fake `ssh` or `plink` and a `GIT_SSH_COMMAND`. The built-in engine starts an SSH client program only where the settings need one, which `sgd_core/tests/native_ssh_program.rs` tests beside Git; its modes are tested in `settings/authentication_tests.rs`, the sign-in flow in `signin/tests.rs`.

## AuthenticationTests (Workspace tests, `AuthenticationTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Modes_are_offered_per_os_with_pageant_on_windows_only` | `sgd_workspace/src/settings/authentication_tests.rs::the_same_four_modes_are_offered_on_every_os` (Pageant is one of the agents) |
| `Each_mode_maps_to_git_arguments_and_environment` | `sgd_core/src/network_ssh_choice.rs::a_profile_names_its_client_with_its_options` (the options of a client program; Git gets none) |
| `Host_key_verification_is_never_turned_off` | `sgd_core/src/network_ssh_choice.rs::a_profile_names_its_client_with_its_options`<br>`sgd_core/tests/native_transport.rs::ssh_asks_before_trusting_a_new_host_key_and_never_writes_known_hosts_by_itself`<br>`sgd_core/tests/native_transport.rs::ssh_refuses_a_changed_or_revoked_host_key` |
| `Paths_with_quotes_are_shell_safe` | `sgd_core/src/network_ssh_choice.rs::a_profile_names_its_client_with_its_options` (the client of a mode starts without a shell) |
| `Validation_matches_core_and_the_url` | `sgd_workspace/src/settings/authentication_tests.rs::validation_matches_the_mode_and_the_url` |
| `Ssh_urls` | `sgd_workspace/src/settings/authentication_tests.rs::ssh_urls` |
| `Core_runs_every_mode_itself_except_Pageant_outside_Windows` | `sgd_workspace/src/settings/authentication_tests.rs::the_same_four_modes_are_offered_on_every_os` (a saved Pageant mode is the agent mode on every system) |
| `Saved_modes_follow_r32_rules` | `sgd_workspace/src/settings/authentication_tests.rs::saved_modes_keep_only_what_the_mode_uses` |
| `No_secret_reaches_settings` | `sgd_workspace/src/settings/authentication_tests.rs::no_secret_reaches_settings` |
| `Repository_data_is_forgotten_with_the_registration` | `sgd_workspace/src/settings/authentication_tests.rs::repository_data_is_forgotten_with_the_registration` |

## LruCacheTests (Workspace tests, `CacheAndCancellationTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Evicts_least_recently_used_entry_beyond_the_entry_limit` | `sgd_workspace/src/caching/lru_cache.rs::evicts_least_recently_used_entry_beyond_the_entry_limit` |
| `Evicts_until_under_the_byte_limit_and_drops_oversized_entries` | `sgd_workspace/src/caching/lru_cache.rs::evicts_until_under_the_byte_limit_and_drops_oversized_entries` |

## ComparisonKeyTests (Workspace tests, `CacheAndCancellationTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Worktree_key_changes_when_the_file_changes` | `sgd_workspace/tests/comparison.rs::worktree_key_changes_when_the_file_changes` |
| `Worktree_key_changes_when_the_index_or_head_changes` | `sgd_workspace/tests/comparison.rs::worktree_key_changes_when_the_index_or_head_changes` |
| `Commit_key_is_immutable_and_ignores_the_worktree` | `sgd_workspace/tests/comparison.rs::commit_key_is_immutable_and_ignores_the_worktree` |

## LatestRequestTests (Workspace tests, `CacheAndCancellationTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Beginning_a_request_cancels_and_retires_the_previous_one` | **not ported**: C# only, by design: Rust has no `LatestRequest` type. The latest request wins by replacing the read's stored `Task` (dropping cancels it) and checking a generation number (docs/RUST.md, "Porting"); the behaviour is covered by `latest_selection_wins_and_an_older_result_is_never_shown` (`sgd_workspace/tests/comparison.rs`) and `cancelling_a_search_is_acknowledged_at_once_and_no_late_result_appears` (`sgd_workspace/tests/history.rs`). |

## ComparisonWorkflowTests (Workspace tests, `CacheAndCancellationTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Latest_selection_wins_and_an_older_result_is_never_shown` | `sgd_workspace/tests/comparison.rs::latest_selection_wins_and_an_older_result_is_never_shown` |
| `Completed_worktree_comparison_is_reused_until_the_file_changes` | `sgd_workspace/tests/comparison.rs::completed_worktree_comparison_is_reused_until_the_file_changes` |

## ChangesGitTests (Workspace tests, `ChangesGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Staging_in_one_linked_worktree_leaves_the_other_untouched` | `sgd_workspace/tests/changes_actions.rs::staging_in_one_linked_worktree_leaves_the_other_untouched` |
| `Renames_stage_and_unstage_as_one_change` | `sgd_workspace/tests/changes_actions.rs::renames_stage_and_unstage_as_one_change` |
| `Paths_with_spaces_Unicode_and_glob_characters_stage_literally` | `sgd_workspace/tests/changes_actions.rs::paths_with_spaces_unicode_and_glob_characters_stage_literally` |
| `Deletions_CRLF_LF_and_binary_files_stage_byte_for_byte` | `sgd_workspace/tests/changes_actions.rs::deletions_crlf_lf_and_binary_files_stage_byte_for_byte` |
| `Conflicts_are_marked_block_the_commit_and_stage_as_resolved` | `sgd_workspace/tests/changes_actions.rs::conflicts_are_marked_block_the_commit_and_stage_as_resolved` |
| `The_first_commit_of_an_empty_repository_and_its_undo` | `sgd_workspace/tests/changes_actions.rs::the_first_commit_of_an_empty_repository_and_its_undo` |
| `Undo_with_a_clean_index_returns_the_changes_to_Unstaged` | `sgd_workspace/tests/changes_actions.rs::undo_with_a_clean_index_returns_the_changes_to_unstaged` |
| `Undo_with_staged_changes_keeps_the_staging_and_adds_the_commit` | `sgd_workspace/tests/changes_actions.rs::undo_with_staged_changes_keeps_the_staging_and_adds_the_commit` |
| `A_detached_HEAD_commits_but_offers_no_strip_or_undo` | `sgd_workspace/tests/changes_actions.rs::a_detached_head_commits_but_offers_no_strip_or_undo` |
| `A_failing_hook_keeps_the_draft_and_its_output_is_in_the_details` | `sgd_workspace/tests/changes_actions.rs::a_failing_hook_keeps_the_draft_and_its_output_is_in_the_details` |
| `An_explicit_identity_is_the_commit_author` | `sgd_workspace/tests/changes_actions.rs::an_explicit_identity_is_the_commit_author` |
| `Drafts_are_kept_per_checkout_across_switches_and_restarts_until_committed` | `sgd_workspace/tests/changes_actions.rs::drafts_are_kept_per_checkout_across_switches_and_restarts_until_committed` |
| `An_edit_during_the_commit_keeps_the_new_draft` | `sgd_workspace/tests/changes_actions.rs::an_edit_during_the_commit_keeps_the_new_draft` |
| `Refresh_with_nothing_changed_keeps_lists_selection_and_comparison` | `sgd_workspace/tests/changes.rs::refresh_with_nothing_changed_keeps_lists_selection_and_comparison` |
| `A_selection_made_while_Git_reads_after_a_write_is_respected` | `sgd_workspace/tests/changes_actions.rs::a_selection_made_while_git_reads_after_a_write_is_respected` |
| `The_unpushed_strip_leaves_once_the_commit_is_on_the_upstream` | `sgd_workspace/tests/changes_actions.rs::the_unpushed_strip_leaves_once_the_commit_is_on_the_upstream` |
| `The_undo_dialog_says_whether_the_message_comes_back_or_the_draft_stays` | `sgd_workspace/tests/changes_actions.rs::the_undo_dialog_says_whether_the_message_comes_back_or_the_draft_stays` |

## ChangeSelectionTests (Workspace tests, `ChangesUnitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Restore_keeps_the_paths_in_the_owning_section_then_follows_them_to_the_other` | `sgd_workspace/tests/changes.rs::restore_keeps_the_paths_in_the_owning_section_then_follows_them_to_the_other` |
| `After_staging_the_selection_moves_to_the_file_that_took_its_place` | `sgd_workspace/tests/changes.rs::after_staging_the_selection_moves_to_the_file_that_took_its_place` |
| `After_staging_everything_the_selection_follows_the_files_to_Staged` | `sgd_workspace/tests/changes.rs::after_staging_everything_the_selection_follows_the_files_to_staged` |
| `A_partially_staged_file_stays_and_is_not_reselected` | `sgd_workspace/tests/changes.rs::a_partially_staged_file_stays_and_is_not_reselected` |
| `Section_commands_select_all_clear_and_invert` | `sgd_workspace/tests/changes.rs::section_commands_select_all_clear_and_invert` |
| `Selections_compare_by_files_section_and_primary` | `sgd_workspace/tests/changes.rs::selections_compare_by_files_section_and_primary` |
| `Menu_labels_count_exactly` | `sgd_workspace/src/workflow/changes_actions.rs::menu_labels_count_exactly` |
| `Staging_passes_unique_changes_and_never_unstages_conflicts` | `sgd_workspace/src/workflow/changes_actions.rs::staging_passes_unique_changes_and_never_unstages_conflicts` |
| `Rows_name_the_file_its_status_and_section_for_screen_readers` | `sgd_workspace/tests/changes.rs::rows_name_the_file_its_status_and_section_for_screen_readers` |
| `History_rows_have_names_not_type_names` | `sgd_workspace/tests/changes.rs::history_rows_have_names_not_type_names` |

## ComposerIdentityTests (Workspace tests, `ChangesUnitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Automatic_uses_the_settings_rules_and_passes_no_override_when_Git_already_gives_it` | `sgd_workspace/src/workflow/commit_identity.rs::automatic_uses_the_settings_rules_and_passes_no_override_when_git_already_gives_it` |
| `A_profile_and_App_default_are_passed_to_the_commit_and_App_default_follows_the_default` | `sgd_workspace/src/workflow/commit_identity.rs::a_profile_and_app_default_are_passed_to_the_commit_and_app_default_follows_the_default` |
| `Previewing_a_choice_does_not_store_it` | `sgd_workspace/src/workflow/commit_identity.rs::previewing_a_choice_does_not_store_it` |
| `Profiles_are_the_saved_complete_ones_without_duplicates` | `sgd_workspace/src/workflow/commit_identity.rs::profiles_are_the_saved_complete_ones_without_duplicates` |
| `Initials_use_the_first_and_last_name` | `sgd_workspace/src/workflow/commit_identity.rs::initials_use_the_first_and_last_name` |

## DraftStoreTests (Workspace tests, `ChangesUnitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Drafts_survive_a_restart_and_an_empty_draft_is_removed` | `sgd_workspace/src/workflow/draft_store.rs::drafts_survive_a_restart_and_an_empty_draft_is_removed` |
| `Typing_is_saved_after_a_pause_not_per_keystroke` | `sgd_workspace/src/workflow/draft_store.rs::typing_is_saved_after_a_pause_not_per_keystroke` |
| `A_damaged_file_is_ignored` | `sgd_workspace/src/workflow/draft_store.rs::a_damaged_file_is_ignored` |

## CommitMarkdownTests (Workspace tests, `ChangesUnitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Strikethrough_is_strikethrough_not_bold_or_italic` | `sgd_workspace/src/workflow/commit_markdown.rs::strikethrough_is_strikethrough_not_bold_or_italic` |
| `Escapes_render_as_literal_characters` | `sgd_workspace/src/workflow/commit_markdown.rs::escapes_render_as_literal_characters` |
| `Headings_keep_their_level_and_lists_their_numbers` | `sgd_workspace/src/workflow/commit_markdown.rs::headings_keep_their_level_and_lists_their_numbers` |
| `Tables_and_html_show_the_source_as_written` | `sgd_workspace/src/workflow/commit_markdown.rs::tables_and_html_show_the_source_as_written` |

## CherryPickGitTests (Workspace tests, `CherryPickGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `History_of_another_branch_marks_what_the_checkout_lacks_and_an_earlier_copy_counts_as_present` | `sgd_workspace/tests/cherry_pick.rs::history_of_another_branch_marks_what_the_checkout_lacks_and_an_earlier_copy_counts_as_present` |
| `The_dialog_applies_oldest_first_with_x_and_leaves_out_what_is_there` | `sgd_workspace/tests/cherry_pick.rs::the_dialog_applies_oldest_first_with_x_and_leaves_out_what_is_there` |
| `A_commit_already_there_is_named_in_the_dialog_and_left_out` | `sgd_workspace/tests/cherry_pick.rs::a_commit_already_there_is_named_in_the_dialog_and_left_out` |
| `Turning_x_off_warns_shows_in_the_collapsed_link_and_is_not_remembered` | `sgd_workspace/tests/cherry_pick.rs::turning_x_off_warns_shows_in_the_collapsed_link_and_is_not_remembered` |
| `Staging_without_a_commit_says_so_on_the_button_and_stages_the_changes` | `sgd_workspace/tests/cherry_pick.rs::staging_without_a_commit_says_so_on_the_button_and_stages_the_changes` |
| `A_conflict_shows_the_banner_and_the_tools_and_continue_finishes_with_the_original_message` | `sgd_workspace/tests/cherry_pick.rs::a_conflict_shows_the_banner_and_the_tools_and_continue_finishes_with_the_original_message` |
| `Skip_leaves_the_stopped_commit_out_and_abort_returns_the_branch_after_confirming` | `sgd_workspace/tests/cherry_pick.rs::skip_leaves_the_stopped_commit_out_and_abort_returns_the_branch_after_confirming` |
| `A_cherry_pick_found_at_start_shows_the_banner_and_an_empty_commit_offers_skip` | `sgd_workspace/tests/cherry_pick.rs::a_cherry_pick_found_at_start_shows_the_banner_and_an_empty_commit_offers_skip` |
| `A_merge_commit_is_picked_against_the_parent_chosen_and_names_the_parents` | `sgd_workspace/tests/cherry_pick.rs::a_merge_commit_is_picked_against_the_parent_chosen_and_names_the_parents` |
| `Parent_two_with_ordinary_commits_is_refused_in_the_dialog` | `sgd_workspace/tests/cherry_pick.rs::parent_two_with_ordinary_commits_is_refused_in_the_dialog` |
| `Uncommitted_changes_are_stashed_first_or_kept_and_staged_ones_must_be_stashed` | `sgd_workspace/tests/cherry_pick.rs::uncommitted_changes_are_stashed_first_or_kept_and_staged_ones_must_be_stashed` |
| `An_untracked_file_in_the_way_offers_the_stash` | `sgd_workspace/tests/cherry_pick.rs::an_untracked_file_in_the_way_offers_the_stash` |

## CommitIdentityTests (Workspace tests, `CommitIdentityTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_repository_profile_wins_over_everything` | `sgd_workspace/src/settings/commit_identities.rs::a_repository_profile_wins_over_everything` |
| `Automatic_prefers_repository_git_config_then_the_app_default_then_global_git_config` | `sgd_workspace/src/settings/commit_identities.rs::automatic_prefers_repository_git_config_then_the_app_default_then_global_git_config` |
| `App_default_follows_later_changes_to_the_default` | `sgd_workspace/src/settings/commit_identities.rs::app_default_follows_later_changes_to_the_default` |
| `Detected_identities_are_offered_not_saved` | `sgd_workspace/src/settings/commit_identities.rs::detected_identities_are_offered_not_saved` |
| `Editing_and_removing_profiles_remaps_the_default_and_repositories` | `sgd_workspace/src/settings/identity_editor.rs::editing_and_removing_profiles_remaps_the_default_and_repositories` |
| `Removing_the_default_profile_clears_the_default` | `sgd_workspace/src/settings/identity_editor.rs::removing_the_default_profile_clears_the_default` |

## CommitLabelTests (Workspace tests, `CommitLabelTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_button_names_the_branch_and_its_tooltip_and_name_count_the_files` | `sgd_workspace/tests/changes_actions.rs::the_button_names_the_branch_and_its_tooltip_and_name_count_the_files` |
| `A_detached_head_and_an_unborn_branch` | `sgd_workspace/tests/changes_actions.rs::a_detached_head_and_an_unborn_branch` |

## ComparisonAlignmentTests (Workspace tests, `ComparisonAlignmentTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Replacement_pairs_removed_and_added_lines_on_the_same_split_row` | `sgd_model/src/tests.rs::replacement_pairs_removed_and_added_lines_on_the_same_split_row` |
| `Unbalanced_change_gets_hatched_filler_on_the_shorter_side` | `sgd_model/src/tests.rs::unbalanced_change_gets_hatched_filler_on_the_shorter_side` |
| `Unified_lists_removed_lines_before_added_lines_per_block` | `sgd_model/src/tests.rs::unified_lists_removed_lines_before_added_lines_per_block` |
| `Hunk_gap_becomes_a_note_with_the_hidden_line_count` | `sgd_model/src/tests.rs::hunk_gap_becomes_a_note_with_the_hidden_line_count` |
| `Missing_newline_marker_tags_the_line_it_follows_instead_of_adding_a_row` | `sgd_model/src/tests.rs::missing_newline_marker_tags_the_line_it_follows_instead_of_adding_a_row` |
| `Binary_patch_sets_the_message_without_rows` | `sgd_model/src/tests.rs::binary_patch_sets_the_message_without_rows` |
| `Tabs_expand_to_four_column_stops_and_ascii_is_detected` | `sgd_model/src/tests.rs::tabs_expand_to_four_column_stops_and_ascii_is_detected` |
| `Context_rows_are_shared_by_both_panes_and_recorded_once_as_sources` | `sgd_model/src/tests.rs::context_rows_are_shared_by_both_panes_and_recorded_once_as_sources` |
| `Large_replacement_run_spills_and_still_aligns` | `sgd_model/src/tests.rs::large_replacement_run_spills_and_still_aligns` |
| `Inline_difference_marks_an_inserted_argument` | `sgd_model/src/tests.rs::inline_difference_marks_an_inserted_argument` |

## ComparisonNewlineGitTests (Workspace tests, `ComparisonNewlineGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_retargeted_symbolic_link_shows_its_targets_without_a_newline_note_or_band` | `sgd_workspace/tests/comparison.rs::a_retargeted_symbolic_link_shows_its_targets_without_a_newline_note_or_band` |
| `The_side_without_a_final_newline_is_tagged_where_git_marks_it` | `sgd_workspace/tests/comparison.rs::the_side_without_a_final_newline_is_tagged_where_git_marks_it` |

## ConflictComparisonGitTests (Workspace tests, `ConflictComparisonGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Conflicts_compare_this_side_with_the_working_file_as_git_diff_HEAD_does` | `sgd_workspace/tests/conflict_comparison.rs::conflicts_compare_this_side_with_the_working_file_as_git_diff_head_does` |

## DiagnosticsTests (Workspace tests, `DiagnosticsTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_text_has_one_fact_per_line_and_the_home_folder_as_a_tilde` | `sgd_workspace/src/settings/diagnostics_tests.rs::the_text_has_one_fact_per_line_and_the_home_folder_as_a_tilde` |
| `Unknown_facts_say_so_and_a_bare_repository_has_no_speed_up_lines` | `sgd_workspace/src/settings/diagnostics_tests.rs::unknown_facts_say_so_and_a_bare_repository_has_no_speed_up_lines` |
| `Paths_lose_the_home_folder_and_any_folder_named_like_the_user` | `sgd_workspace/src/settings/diagnostics_tests.rs::paths_lose_the_home_folder_and_any_folder_named_like_the_user` |
| `The_edition_follows_the_package` | `sgd_workspace/src/settings/diagnostics_tests.rs::the_edition_follows_the_package` |
| `Settings_has_Check_for_updates_on_by_default_and_Save_keeps_the_choice` | `sgd_workspace/src/settings/settings_dialog_tests.rs::settings_has_check_for_updates_on_by_default_and_save_keeps_the_choice` |
| `The_store_edition_has_no_update_setting_and_Save_leaves_it_alone` | `sgd_workspace/src/settings/settings_dialog_tests.rs::the_store_edition_has_no_update_setting_and_save_leaves_it_alone` |
| `Copy_diagnostics_says_so_in_Settings_and_in_the_status_row` | `sgd_workspace/src/settings/settings_dialog_tests.rs::copy_diagnostics_says_so_in_settings`<br>`sgd_workspace/tests/settings_shell.rs::copy_diagnostics_without_a_repository_says_none_is_open_and_says_so_in_the_status_row` |
| `Without_a_repository_the_text_says_none_is_open` | `sgd_workspace/tests/settings_shell.rs::copy_diagnostics_without_a_repository_says_none_is_open_and_says_so_in_the_status_row` |

## DiagnosticsGitTests (Workspace tests, `DiagnosticsTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Copy_diagnostics_reports_counts_and_never_names_the_user_or_the_repository` | `sgd_workspace/tests/settings_shell.rs::copy_diagnostics_reports_counts_and_never_names_the_user_or_the_repository` |

## FetchRemoteTests (Workspace tests, `FetchRemoteTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_fetch_text_names_the_remote_git_contacts` | `sgd_workspace/tests/header.rs::the_fetch_text_names_the_remote_git_contacts` |
| `The_description_before_the_remotes_are_known_promises_no_more_than_one_fetch` | `sgd_workspace/tests/header.rs::the_description_before_the_remotes_are_known_promises_no_more_than_one_fetch` |

## FormattingTests (Workspace tests, `FormattingTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Relative_uses_the_commit_row_buckets` | `sgd_workspace/src/formatting/relative_time_formatter.rs::relative_uses_the_commit_row_buckets` |
| `Future_dates_read_as_just_now` | `sgd_workspace/src/formatting/relative_time_formatter.rs::future_dates_read_as_just_now` |
| `Absolute_is_the_long_local_date_in_the_culture` | `sgd_workspace/src/formatting/relative_time_formatter.rs::absolute_is_the_long_local_date` |
| `Next_change_is_the_end_of_the_current_bucket` | `sgd_workspace/src/formatting/relative_time_formatter.rs::next_change_is_the_end_of_the_current_bucket` |

## GitMissingTests (Workspace tests, `GitMissingTests.cs`)

| C# test | Rust test |
| --- | --- |
| `No_git_marks_the_workspace_and_another_look_finds_a_git_installed_meanwhile` | none: the app has no Git program to find. Replaced by `sgd_workspace/tests/git_missing.rs` (checkouts open with `Git::native`; unsupported reads say so; no attempt outside the allow-list) |
| `The_messages_name_the_git_to_install_and_where_to_get_it` | none: the app never asks for Git to be installed, so there is no such message (`git_requirement.rs` is deleted). `sgd_workspace/tests/git_missing.rs` asserts that no error says "Git was not found" or "install Git" |

## GitOperationProgressTests (Workspace tests, `GitOperationProgressTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_transfer_shows_Git_phases_then_Finishing_without_Cancel` | `sgd_workspace/src/operations/tests.rs::a_transfer_shows_git_phases_then_finishing_without_cancel` |
| `A_transfer_that_does_not_start_says_it_waits_for_sign_in` | `sgd_workspace/src/settings/sign_in_watch.rs::a_transfer_that_does_not_start_says_it_waits_for_the_server` |
| `A_local_write_keeps_its_text_and_adds_the_phase` | `sgd_workspace/src/operations/tests.rs::a_local_write_keeps_its_text_and_adds_the_phase` |
| `Waiting_for_another_write_is_said` | `sgd_workspace/src/operations/tests.rs::waiting_for_another_write_is_said` |

## HeaderGitTests (Workspace tests, `HeaderGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Linked_locked_detached_and_missing_worktrees_match_git` | `sgd_workspace/tests/header.rs::linked_locked_detached_and_missing_worktrees_match_git` |
| `A_bare_repository_with_linked_worktrees_has_no_branch_chip_and_lists_its_worktrees` | `sgd_workspace/tests/header.rs::a_bare_repository_with_linked_worktrees_has_no_branch_chip_and_lists_its_worktrees` |
| `An_empty_repository_shows_its_unborn_branch_and_add_remote` | `sgd_workspace/tests/header.rs::an_empty_repository_shows_its_unborn_branch_and_add_remote` |
| `A_detached_head_fetches_and_the_branch_chip_names_the_commit` | `sgd_workspace/tests/header.rs::a_detached_head_fetches_and_the_branch_chip_names_the_commit` |
| `A_branch_checked_out_in_another_worktree_opens_that_worktree` | `sgd_workspace/tests/header.rs::a_branch_checked_out_in_another_worktree_opens_that_worktree` |
| `New_worktree_lock_move_unlock_and_delete_with_real_git` | `sgd_workspace/tests/header.rs::new_worktree_lock_move_unlock_and_delete_with_real_git` |
| `Deleting_the_open_worktree_runs_from_the_main_checkout_and_opens_it` | `sgd_workspace/tests/header.rs::deleting_the_open_worktree_runs_from_the_main_checkout_and_opens_it` |
| `Switch_new_merge_and_delete_branches_with_real_git` | `sgd_workspace/tests/header.rs::switch_new_merge_and_delete_branches_with_real_git` |
| `The_first_push_publishes_and_sets_the_upstream` | `sgd_workspace/tests/header.rs::the_first_push_publishes_and_sets_the_upstream` |
| `Pull_fast_forwards_and_a_diverged_pull_is_rejected_leaving_head_unchanged` | `sgd_workspace/tests/header.rs::pull_fast_forwards_and_a_diverged_pull_is_rejected_leaving_head_unchanged` |
| `Rewrite_pins_the_lease_to_the_last_fetch_and_a_stale_lease_is_rejected` | `sgd_workspace/tests/header.rs::rewrite_pins_the_lease_to_the_last_fetch_and_a_stale_lease_is_rejected` |
| `Cancelling_a_fetch_mid_transfer_leaves_the_repository_consistent` | `sgd_workspace/tests/header.rs::cancelling_a_fetch_mid_transfer_leaves_the_repository_consistent` |
| `Pull_can_be_cancelled_during_its_network_phase` | `sgd_workspace/tests/header.rs::pull_can_be_cancelled_during_its_network_phase` |
| `Rewrite_can_be_cancelled_while_it_sends` | `sgd_workspace/tests/header.rs::rewrite_can_be_cancelled_while_it_sends` |
| `Clone_runs_in_the_dialog_opens_the_clone_and_a_cancelled_clone_leaves_nothing` | `sgd_workspace/tests/header.rs::clone_runs_in_the_dialog_opens_the_clone_and_a_cancelled_clone_leaves_nothing` |
| `Initialize_creates_a_repository_or_opens_an_existing_one` | `sgd_workspace/tests/header.rs::initialize_creates_a_repository_or_opens_an_existing_one` |
| `Removing_the_open_repository_closes_it_and_forgets_what_was_saved_for_it` | `sgd_workspace/tests/header.rs::removing_the_open_repository_closes_it_and_forgets_what_was_saved_for_it` |
| `A_new_repository_shows_pending_never_add_remote_and_worktree_switches_keep_the_verb` | `sgd_workspace/tests/header.rs::a_new_repository_shows_pending_never_add_remote_and_worktree_switches_keep_the_verb` |

## SyncRulesTests (Workspace tests, `HeaderRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Nothing_open_hides_the_button` | `sgd_workspace/tests/header_rules.rs::nothing_open_hides_the_button` |
| `The_verb_follows_R32` | `sgd_workspace/tests/header_rules.rs::the_verb_follows_r32` |
| `Level_with_the_upstream_the_verb_is_fetch_and_pull_stays_in_the_menu` | `sgd_workspace/tests/header_rules.rs::level_with_the_upstream_the_verb_is_fetch_and_pull_stays_in_the_menu` |
| `An_operation_in_progress_resolves_in_a_terminal` | `sgd_workspace/tests/header_rules.rs::an_operation_in_progress_resolves_in_a_terminal` |
| `Without_remotes_the_verb_is_add_remote` | `sgd_workspace/tests/header_rules.rs::without_remotes_the_verb_is_add_remote` |
| `Unknown_remotes_show_a_neutral_pending_state_not_add_remote` | `sgd_workspace/tests/header_rules.rs::unknown_remotes_show_a_neutral_pending_state_not_add_remote` |
| `A_bare_repository_fetches_and_never_pulls_or_pushes` | `sgd_workspace/tests/header_rules.rs::a_bare_repository_fetches_and_never_pulls_or_pushes` |
| `Push_is_blocked_with_a_reason_when_it_cannot_succeed` | `sgd_workspace/tests/header_rules.rs::push_is_blocked_with_a_reason_when_it_cannot_succeed` |
| `Rewrite_is_offered_behind_one_to_five_and_ahead_at_most_five` | `sgd_workspace/tests/header_rules.rs::rewrite_is_offered_behind_one_to_five_and_ahead_at_most_five` |
| `Rewrite_needs_a_tracked_branch_a_head_a_worktree_and_no_operation` | `sgd_workspace/tests/header_rules.rs::rewrite_needs_a_tracked_branch_a_head_a_worktree_and_no_operation` |
| `The_view_model_relabels_push_as_publish_and_routes_the_primary_segment` | `sgd_workspace/tests/header_rules.rs::the_view_model_relabels_push_as_publish_and_routes_the_primary_segment` |

## WorktreeRulesTests (Workspace tests, `HeaderRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Actions_follow_R32_per_row` | `sgd_workspace/tests/header_rules.rs::worktree_actions_follow_r32_per_row` |
| `Deleting_the_open_worktree_falls_back_to_the_main_checkout_or_another_present_one` | `sgd_workspace/tests/header_rules.rs::deleting_the_open_worktree_falls_back_to_the_main_checkout_or_another_present_one` |
| `Move_puts_the_worktree_inside_an_existing_folder_and_refuses_an_existing_target` | `sgd_workspace/tests/header_rules.rs::move_puts_the_worktree_inside_an_existing_folder_and_refuses_an_existing_target` |
| `A_new_folder_must_be_missing_or_empty` | `sgd_workspace/tests/header_rules.rs::a_new_folder_must_be_missing_or_empty` |

## RepositoryRegistryTests (Workspace tests, `HeaderRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Removing_a_repository_forgets_its_entries_identity_and_authentication` | `sgd_workspace/tests/header_rules.rs::removing_a_repository_forgets_its_entries`<br>`sgd_workspace/tests/settings_shell.rs::removing_a_repository_forgets_its_identity_and_remote_authentication` |
| `Saved_authentication_keeps_the_latest_per_remote_and_git_defaults_removes_it` | `sgd_workspace/src/settings/authentication_tests.rs::saved_modes_keep_only_what_the_mode_uses` |
| `The_clone_folder_is_named_after_the_repository` | `sgd_workspace/tests/header_rules.rs::the_clone_folder_is_named_after_the_repository` |
| `Worktree_folders_are_suggested_next_to_the_main_checkout` | `sgd_workspace/tests/header_rules.rs::worktree_folders_are_suggested_next_to_the_main_checkout` |
| `Branch_names_are_checked_before_a_write` | `sgd_workspace/tests/header_rules.rs::branch_names_are_checked_before_a_write` |

## CloseGuardTests (Workspace tests, `HeaderRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Closing_is_immediate_without_a_write_and_cancels_reads` | `sgd_workspace/tests/header_rules.rs::closing_is_immediate_without_a_write_and_cancels_reads` |
| `A_cancellable_write_is_cancelled_and_the_window_closes_when_it_stopped` | `sgd_workspace/tests/header_rules.rs::a_cancellable_write_is_cancelled_and_the_window_closes_when_it_stopped` |
| `A_write_that_must_finish_finishes_first_and_says_the_window_will_close` | `sgd_workspace/tests/header_rules.rs::a_write_that_must_finish_finishes_first_and_says_the_window_will_close` |

## CloneDialogTests (Workspace tests, `HeaderRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_authentication_slot_receives_the_url_field_and_follows_it` | **not ported**: C# only, by design: the `Choice` slot (a callback that hands the URL field to a settings-owned authentication field) is a C# seam. The Rust `CloneDialog` holds its authentication fields itself; that behaviour is covered by `the_clone_dialog_has_authentication_fields_and_refuses_a_mode_that_does_not_fit_the_url` (`sgd_workspace/tests/settings_shell.rs`) and the clone-folder rule by `the_clone_folder_is_named_after_the_repository`. |

## HeaderSelectorTests (Workspace tests, `HeaderRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Branch_rows_show_upstream_counts_and_where_they_are_checked_out` | `sgd_workspace/tests/header_rules.rs::branch_rows_show_upstream_counts_and_where_they_are_checked_out` |
| `A_flyout_opens_on_the_current_item_even_when_its_cached_rows_marked_another` | `sgd_workspace/tests/header_rules.rs::a_flyout_opens_on_the_current_item_even_when_its_cached_rows_marked_another` |
| `A_current_row_says_current_once` | `sgd_workspace/tests/header_rules.rs::a_current_row_says_current_once` |
| `A_registered_repository_whose_folders_are_gone_is_missing` | `sgd_workspace/tests/header_rules.rs::a_registered_repository_whose_folders_are_gone_is_missing` |
| `RequestClose_closes_only_an_open_selector` | `sgd_workspace/tests/header_rules.rs::request_close_closes_only_an_open_selector` |

## HistoryGitTests (Workspace tests, `HistoryGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Pages_follow_core_with_the_total_and_are_reused` | `sgd_workspace/tests/history.rs::pages_follow_core_with_the_total_and_are_reused` |
| `Leaving_and_returning_reuses_the_page_files_and_comparison_and_a_moved_tip_reloads` | `sgd_workspace/tests/history.rs::leaving_and_returning_reuses_the_page_files_and_comparison_and_a_moved_tip_reloads` |
| `A_search_without_the_selected_commit_shows_no_commit_until_one_is_selected` | `sgd_workspace/tests/history.rs::a_search_without_the_selected_commit_shows_no_commit_until_one_is_selected` |
| `Search_finds_messages_and_ids_and_clearing_returns_to_the_cached_history` | `sgd_workspace/tests/history.rs::search_finds_messages_and_ids_and_clearing_returns_to_the_cached_history` |
| `Cancelling_a_search_is_acknowledged_at_once_and_no_late_result_appears` | `sgd_workspace/tests/history.rs::cancelling_a_search_is_acknowledged_at_once_and_no_late_result_appears` |
| `Merge_parents_compare_with_each_parent_like_git_diff` | `sgd_workspace/tests/history.rs::merge_parents_compare_with_each_parent_like_git_diff` |
| `Root_commit_renames_binary_crlf_unicode_and_long_lines_match_the_command_line` | `sgd_workspace/tests/history.rs::root_commit_renames_binary_crlf_unicode_and_long_lines_match_the_command_line` |
| `A_submodule_link_is_listed_and_compared` | `sgd_workspace/tests/history.rs::a_submodule_link_is_listed_and_compared` |
| `Squashing_three_commits_keeps_later_commits_and_staged_work` | `sgd_workspace/tests/history_actions.rs::squashing_three_commits_keeps_later_commits_and_staged_work` |
| `Undo_moves_the_branch_back_and_keeps_the_changes` | `sgd_workspace/tests/history_actions.rs::undo_moves_the_branch_back_and_keeps_the_changes` |
| `A_branch_that_moved_underneath_is_rejected_by_squash_and_undo` | `sgd_workspace/tests/history_actions.rs::a_branch_that_moved_underneath_is_rejected_by_squash_and_undo` |
| `Medium_fixture_history_matches_the_command_line` | `sgd_workspace/tests/history_actions.rs::medium_fixture_history_matches_the_command_line` |
| `Copy_messages_are_read_in_history_order` | `sgd_workspace/tests/history_actions.rs::copy_messages_are_read_in_history_order` |

## HistoryRulesTests (Workspace tests, `HistoryRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Undo_is_offered_only_for_the_single_selected_tip` | `sgd_workspace/src/workflow/history_rules.rs::undo_is_offered_only_for_the_single_selected_tip` |
| `Squash_needs_consecutive_non_merge_commits_on_the_first_parent_chain_to_the_tip` | `sgd_workspace/src/workflow/history_rules.rs::squash_needs_consecutive_non_merge_commits_on_the_first_parent_chain_to_the_tip` |
| `Squash_rejects_merges_in_the_selection_and_between_the_selection_and_the_tip` | `sgd_workspace/src/workflow/history_rules.rs::squash_rejects_merges_in_the_selection_and_between_the_selection_and_the_tip` |
| `Squash_explains_when_the_chain_to_the_tip_is_not_loaded` | `sgd_workspace/src/workflow/history_rules.rs::squash_explains_when_the_chain_to_the_tip_is_not_loaded` |
| `Unpushed_marks_follow_the_first_parent_chain_and_stop_at_a_merge` | `sgd_workspace/src/workflow/history_rules.rs::unpushed_marks_follow_the_first_parent_chain_and_stop_at_a_merge` |
| `Copy_order_is_history_order_not_selection_order` | `sgd_workspace/src/workflow/history_rules.rs::copy_order_is_history_order_not_selection_order` |
| `Terminal_needs_a_full_object_id` | `sgd_workspace/src/workflow/history_rules.rs::terminal_needs_a_full_object_id` |
| `Page_keys_include_the_tip_so_a_moved_tip_misses_and_the_cache_evicts_least_recent` | `sgd_workspace/src/workflow/history_rules.rs::page_keys_include_the_tip_so_a_moved_tip_misses_and_the_cache_evicts_least_recent` |

## ComparisonStateTests (Workspace tests, `HistoryRulesTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_rename_without_changes_has_a_notice_and_no_rows` | `sgd_model/src/tests.rs::a_rename_without_changes_has_a_notice_and_no_rows` |
| `A_rename_with_changes_shows_rows_and_no_notice` | `sgd_model/src/tests.rs::a_rename_with_changes_shows_rows_and_no_notice` |
| `Mode_submodule_binary_and_empty_files_have_their_own_notices` | `sgd_model/src/tests.rs::mode_submodule_binary_and_empty_files_have_their_own_notices` |
| `Line_ending_and_tab_changes_get_a_tag_instead_of_an_empty_highlight` | `sgd_model/src/tests.rs::line_ending_and_tab_changes_get_a_tag_instead_of_an_empty_highlight` |
| `A_comparison_past_the_row_bound_stops_as_too_large_and_releases_its_rows` | `sgd_model/src/tests.rs::a_comparison_past_the_row_bound_stops_as_too_large_and_releases_its_rows` |
| `Wide_characters_count_two_columns` | `sgd_model/src/tests.rs::wide_characters_count_two_columns` |
| `Intra_line_marks_are_ordered_and_leave_the_same_text_on_both_sides` | `sgd_model/src/tests.rs::intra_line_marks_are_ordered_and_leave_the_same_text_on_both_sides` |
| `Intra_line_marks_follow_words` | `sgd_model/src/tests.rs::intra_line_marks_follow_words` |
| `A_ten_thousand_character_line_aligns_and_diffs_without_the_lcs_budget` | `sgd_model/src/tests.rs::a_ten_thousand_character_line_aligns_and_diffs_without_the_lcs_budget` |

## HistoryUnpushedTests (Workspace tests, `HistoryUnpushedTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Marks_follow_rev_list_including_the_side_commits_of_a_merge_and_arrive_after_the_rows` | `sgd_workspace/tests/history.rs::marks_follow_rev_list_including_the_side_commits_of_a_merge_and_arrive_after_the_rows` |

## InstantDialogTests (Workspace tests, `InstantDialogTests.cs`)

| C# test | Rust test |
| --- | --- |
| `New_branch_opens_before_the_branches_are_read_and_validation_follows_the_fresh_list` | `sgd_workspace/tests/header.rs::new_branch_opens_before_the_branches_are_read_and_validation_follows_the_fresh_list` |
| `Confirming_a_new_branch_before_the_read_ends_goes_ahead_and_Git_rejects_a_real_conflict` | `sgd_workspace/tests/header.rs::confirming_a_new_branch_before_the_read_ends_goes_ahead_and_git_rejects_a_real_conflict` |
| `New_worktree_opens_at_once_and_branches_and_remote_start_points_arrive_behind_it` | `sgd_workspace/tests/header.rs::new_worktree_opens_at_once_and_branches_and_remote_start_points_arrive_behind_it` |
| `Delete_worktree_confirms_at_once_and_its_check_refuses_a_dirty_worktree_inside_the_dialog` | `sgd_workspace/tests/header.rs::delete_worktree_confirms_at_once_and_its_check_refuses_a_dirty_worktree_inside_the_dialog` |
| `Confirming_a_delete_before_its_check_ends_waits_for_the_check` | `sgd_workspace/tests/header.rs::confirming_a_delete_before_its_check_ends_waits_for_the_check` |
| `Lock_and_move_open_at_once_from_a_row` | `sgd_workspace/tests/header.rs::lock_and_move_open_at_once_from_a_row` |
| `Rewrite_remote_opens_at_once_and_names_the_remote_commit_once_prepared` | `sgd_workspace/tests/header.rs::rewrite_remote_opens_at_once_and_names_the_remote_commit_once_prepared` |
| `Publish_opens_at_once_with_the_cached_remotes` | `sgd_workspace/tests/header.rs::publish_opens_at_once_with_the_cached_remotes` |
| `Squash_opens_at_once_on_the_subjects_and_the_full_messages_replace_them` | `sgd_workspace/tests/history_actions.rs::squash_opens_at_once_on_the_subjects_and_the_full_messages_replace_them` |
| `Squash_keeps_the_users_edits_when_the_full_messages_arrive` | `sgd_workspace/tests/history_actions.rs::squash_keeps_the_users_edits_when_the_full_messages_arrive` |
| `Confirming_a_squash_before_the_messages_arrive_uses_the_field_as_it_is` | `sgd_workspace/tests/history_actions.rs::confirming_a_squash_before_the_messages_arrive_uses_the_field_as_it_is` |
| `A_choice_list_updated_in_place_keeps_its_selection` | `sgd_workspace/src/dialogs/tests.rs::a_choice_list_updated_in_place_keeps_its_selection` |

## IntegrationWiringTests (Workspace tests, `IntegrationWiringTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Removing_a_repository_drops_the_drafts_of_all_its_checkouts_only` | `sgd_workspace/src/workflow/draft_store.rs::removing_a_repository_removes_its_checkouts_and_the_oldest_drafts_go_beyond_the_limit` |
| `Forgetting_a_repository_clears_its_identity_choice_and_saved_authentication` | `sgd_workspace/src/settings/commit_identities.rs::forgetting_a_repository_removes_its_choice`<br>`sgd_workspace/tests/settings_shell.rs::removing_a_repository_forgets_its_identity_and_remote_authentication` |

## LinuxLaunchTests (Workspace tests, `LinuxLaunchTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Launchers_run_xdg_open_dbus_and_terminals_from_path` | `sgd_workspace/src/platform/linux_launch_tests.rs::launchers_run_xdg_open_dbus_and_terminals_from_path` |
| `Discovery_finds_fake_git_ssh_and_gcm_on_path` | `sgd_workspace/src/platform/linux_launch_tests.rs::discovery_finds_fake_ssh_and_gcm_on_path` |

## OperationErrorTests (Workspace tests, `OperationErrorTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_headline_is_the_first_fatal_line_else_the_first_error_line_else_the_first_line` | `sgd_workspace/src/operations/tests.rs::the_headline_is_the_first_fatal_line_else_the_first_error_line_else_the_first_line` |
| `A_worktree_that_cannot_be_created_is_summarised_by_gits_fatal_line` | `sgd_workspace/tests/header.rs::a_worktree_that_cannot_be_created_is_summarised_by_gits_fatal_line` |

## PackagedAppTests (Workspace tests, `PackagedAppTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_process_without_package_identity_is_not_packaged` | `sgd_workspace/src/platform/packaged_app.rs::a_process_without_package_identity_is_not_packaged` |
| `The_store_manifest_keeps_the_partner_center_identity_and_only_full_trust` | `sgd_workspace/tests/packaging.rs::the_store_manifest_keeps_the_partner_center_identity_and_only_full_trust` |

## PackagingReadmeTests (Workspace tests, `PackagingReadmeTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_linux_readme_names_cjk_and_emoji_fonts_for_each_tested_family` | `sgd_workspace/tests/packaging.rs::the_linux_readme_names_cjk_and_emoji_fonts_for_each_tested_family` |

## ToolDiscoveryTests (Workspace tests, `PlatformDiscoveryTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Windows_git_comes_from_path_then_git_for_windows_locations` | **gone**: the app looks for no Git program (`sgd_core/tests/no_git_lookup.rs::production_sources_never_look_for_or_start_a_git_program`). |
| `Mac_skips_the_usr_bin_shim_without_developer_tools_and_prefers_homebrew` | **gone**: the app looks for no Git program (`sgd_core/tests/no_git_lookup.rs::production_sources_never_look_for_or_start_a_git_program`). |
| `A_git_reached_through_a_linked_folder_is_listed_once_under_the_first_path_found` | `sgd_workspace/src/platform/tool_discovery.rs::a_client_reached_through_a_linked_folder_is_listed_once_under_the_first_path_found` (an SSH client) |
| `The_real_path_resolves_a_linked_folder` | `sgd_workspace/src/platform/system_probe.rs::the_machine_probe_reads_this_machines_files_and_folders` |
| `Linux_git_comes_from_path_then_distribution_paths` | **gone**: the app looks for no Git program (`sgd_core/tests/no_git_lookup.rs::production_sources_never_look_for_or_start_a_git_program`). |
| `Git_for_windows_root_is_found_from_cmd_bin_or_mingw` | **gone**: the app looks for no Git program (`sgd_core/tests/no_git_lookup.rs::production_sources_never_look_for_or_start_a_git_program`). |
| `Windows_editors_include_path_user_installs_program_files_and_rider` | `sgd_workspace/src/platform/tool_discovery.rs::windows_editors_include_path_user_installs_program_files_and_rider` |
| `Mac_editors_are_app_bundles_and_linux_editors_are_commands` | `sgd_workspace/src/platform/tool_discovery.rs::mac_editors_are_app_bundles_and_linux_editors_are_commands` |
| `Windows_openssh_prefers_system32_then_the_selected_git_bundle_then_path` | `sgd_workspace/src/platform/tool_discovery.rs::windows_openssh_prefers_system32_then_path_and_never_derives_a_git_bundle` |
| `Windows_openssh_without_a_git_path_never_guesses_program_files_usr_bin` | `sgd_workspace/src/platform/tool_discovery.rs::windows_openssh_prefers_system32_then_path_and_never_derives_a_git_bundle` |
| `Plink_prefers_putty_cac_and_is_windows_only` | `sgd_workspace/src/platform/tool_discovery.rs::plink_prefers_putty_cac_and_is_windows_only` |
| `Unix_openssh_clients` | `sgd_workspace/src/platform/tool_discovery.rs::unix_openssh_clients` |
| `Credential_manager_is_detected_per_os_and_reported_when_missing` | `sgd_workspace/src/platform/tool_discovery.rs::credential_manager_is_detected_per_os_and_reported_when_missing` |
| `Agents_windows_service_pageant_and_ssh_auth_sock` | `sgd_workspace/src/platform/tool_discovery.rs::agents_windows_service_pageant_and_ssh_auth_sock` |

## LaunchPlannerTests (Workspace tests, `PlatformDiscoveryTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Windows_launchers` | `sgd_workspace/src/platform/launch_planner.rs::windows_launchers` |
| `Windows_terminal_falls_back_to_cmd_only` | `sgd_workspace/src/platform/launch_planner.rs::windows_terminal_falls_back_to_cmd_only` |
| `Mac_launchers` | `sgd_workspace/src/platform/launch_planner.rs::mac_launchers` |
| `Linux_launchers` | `sgd_workspace/src/platform/launch_planner.rs::linux_launchers` |

## CheckoutWatchTests (Workspace tests, `RefreshSkipTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_working_tree_and_the_git_directories_are_separate_roots` | `sgd_workspace/tests/refresh_skip.rs::the_working_tree_and_the_git_directories_are_separate_roots` |
| `Working_files_and_references_count_but_objects_and_the_own_index_do_not` | `sgd_workspace/tests/refresh_skip.rs::working_files_and_references_count_but_objects_and_the_own_index_do_not` |
| `A_folder_sequence_moves_only_for_events_below_it_or_lost_events` | `sgd_workspace/tests/refresh_skip.rs::a_folder_sequence_moves_only_for_events_below_it_or_lost_events` |
| `A_root_that_cannot_be_watched_means_not_watching` | `sgd_workspace/tests/refresh_skip.rs::a_root_that_cannot_be_watched_means_not_watching` |
| `Stopping_drops_the_watches_and_no_watcher_never_watches` | `sgd_workspace/tests/refresh_skip.rs::stopping_drops_the_watches_and_no_watcher_never_watches` |

## RefreshSkipTests (Workspace tests, `RefreshSkipTests.cs`)

| C# test | Rust test |
| --- | --- |
| `An_unchanged_checkout_is_not_read_again` | `sgd_workspace/tests/refresh_skip.rs::an_unchanged_checkout_is_not_read_again` |
| `An_edit_the_watcher_reports_is_read` | `sgd_workspace/tests/refresh_skip.rs::an_edit_the_watcher_reports_is_read` |
| `Object_files_alone_do_not_count` | `sgd_workspace/tests/refresh_skip.rs::object_files_alone_do_not_count` |
| `Lost_events_count_as_a_change` | `sgd_workspace/tests/refresh_skip.rs::lost_events_count_as_a_change` |
| `A_commit_the_watcher_missed_is_seen_by_the_stamps` | `sgd_workspace/tests/refresh_skip.rs::a_commit_the_watcher_missed_is_seen_by_the_stamps` |
| `A_stash_the_watcher_missed_is_seen_by_the_stash_stamp` | `sgd_workspace/tests/refresh_skip.rs::a_stash_the_watcher_missed_is_seen_by_the_stash_stamp` |
| `A_write_by_the_app_counts_as_a_change` | `sgd_workspace/tests/refresh_skip.rs::a_write_by_the_app_counts_as_a_change` |
| `F5_always_reads` | `sgd_workspace/tests/refresh_skip.rs::f5_always_reads` |

## SettingsDialogTests (Workspace tests, `SettingsDialogTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Settings_opens_at_once_while_discovery_is_still_running` | `sgd_workspace/src/settings/settings_dialog_tests.rs::settings_opens_at_once_while_discovery_is_still_running` |
| `Theme_applies_live_and_cancel_restores_it` | `sgd_workspace/src/settings/settings_dialog_tests.rs::theme_applies_live_and_cancel_restores_it` |
| `Save_stores_theme_editor_and_default_identity` | `sgd_workspace/src/settings/settings_dialog_tests.rs::save_stores_theme_editor_and_default_identity` |
| `Missing_executables_are_rejected_with_r32_message` | `sgd_workspace/src/settings/settings_dialog_tests.rs::missing_executables_are_rejected_with_r32_message` |
| `Identity_edits_inside_settings_are_kept_until_settings_is_saved` | `sgd_workspace/src/settings/settings_dialog_tests.rs::identity_edits_inside_settings_are_kept_until_settings_is_saved` |
| `The_identities_command_is_its_own_save_and_cancel_unit` | `sgd_workspace/src/settings/settings_dialog_tests.rs::the_identities_command_is_its_own_save_and_cancel_unit` |
| `Removing_an_identity_asks_naming_it_and_defaults_to_keep` | `sgd_workspace/src/settings/settings_dialog_tests.rs::removing_an_identity_asks_naming_it_and_defaults_to_keep` |
| `Repository_settings_open_once_and_save_alias_and_app_default` | `sgd_workspace/src/settings/settings_dialog_tests.rs::repository_settings_save_alias_and_app_default_without_git`<br>`sgd_workspace/tests/settings_shell.rs::repository_settings_open_once_apply_the_speed_up_and_remotes_need_a_checkout` |
| `Nested_dialogs_return_to_the_covered_one_and_queued_ones_wait` | `sgd_workspace/src/dialogs/tests.rs::nested_dialogs_return_to_the_covered_one_and_queued_ones_wait` |

## SettingsStoreTests (Workspace tests, `SettingsStoreTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Resolves_the_default_location_and_the_imports_per_os` | `sgd_workspace/src/settings/settings_location.rs::resolves_the_default_location_and_the_imports_per_os` |
| `Override_variable_wins_without_import_and_must_be_fully_qualified` | `sgd_workspace/src/settings/settings_location.rs::override_variable_wins_without_import_and_must_be_fully_qualified` |
| `First_run_imports_r32_settings_without_touching_the_r32_file` | `sgd_workspace/src/settings/settings_store.rs::first_run_imports_r32_settings_without_touching_the_r32_file` |
| `First_run_imports_the_pre_release_settings_once_without_touching_them` | `sgd_workspace/src/settings/settings_store.rs::first_run_imports_the_pre_release_settings_once_without_touching_them` |
| `Pre_release_settings_win_over_r32_settings_and_neither_file_is_touched` | `sgd_workspace/src/settings/settings_store.rs::pre_release_settings_win_over_r32_settings_and_neither_file_is_touched` |
| `R32_settings_are_imported_when_the_pre_release_file_is_missing_or_unusable` | `sgd_workspace/src/settings/settings_store.rs::r32_settings_are_imported_when_the_pre_release_file_is_missing_or_unusable` |
| `Existing_settings_are_never_replaced_by_an_import` | `sgd_workspace/src/settings/settings_store.rs::existing_settings_are_never_replaced_by_an_import` |
| `The_resolved_location_imports_from_the_pre_release_folder_into_its_own_folder` | `sgd_workspace/src/settings/settings_store.rs::the_resolved_location_imports_from_the_pre_release_folder_into_its_own_folder` |
| `Missing_files_give_defaults_without_a_problem` | `sgd_workspace/src/settings/settings_store.rs::missing_files_give_defaults_without_a_problem` |
| `R32_shaped_settings_round_trip_with_unknown_properties_and_normalised_keys` | `sgd_workspace/src/settings/settings_store.rs::r32_shaped_settings_round_trip_with_unknown_properties_and_normalised_keys` |
| `Unknown_theme_values_read_as_system` | `sgd_workspace/src/settings/settings_store.rs::unknown_theme_values_read_as_system` |
| `Clone_is_deep` | `sgd_workspace/src/settings/app_settings.rs::clone_is_deep` |
| `Concurrent_updates_leave_only_the_latest_snapshot_and_no_temp_files` | `sgd_workspace/src/settings/settings_store.rs::concurrent_updates_leave_only_the_latest_snapshot_and_no_temp_files` |
| `A_file_held_for_a_moment_is_still_replaced` | `sgd_workspace/src/settings/settings_store.rs::a_file_held_for_a_moment_is_still_replaced` |
| `A_save_that_keeps_failing_is_reported_and_kept_for_the_next_save` | `sgd_workspace/src/settings/settings_store.rs::a_save_that_keeps_failing_is_reported_and_kept_for_the_next_save` |
| `Corrupt_file_is_preserved_and_reported_then_a_fresh_file_is_saved` | `sgd_workspace/src/settings/settings_store.rs::corrupt_file_is_preserved_and_reported_then_a_fresh_file_is_saved` |
| `Null_root_counts_as_corrupt` | `sgd_workspace/src/settings/settings_store.rs::null_root_counts_as_corrupt` |
| `Unreadable_file_makes_the_store_read_only` | `sgd_workspace/src/settings/settings_store.rs::unreadable_file_makes_the_store_read_only` |
| `RememberRecent_follows_r32_rules` | `sgd_workspace/src/settings/settings_store.rs::remember_recent_follows_r32_rules` |

## OperationTrackerTests (Workspace tests, `ShellTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Progress_becomes_visible_only_after_150_ms` | `sgd_workspace/src/operations/tests.rs::progress_becomes_visible_only_after_150_ms` |
| `A_short_operation_never_shows_progress` | `sgd_workspace/src/operations/tests.rs::a_short_operation_never_shows_progress` |
| `Cancel_is_acknowledged_at_once_and_withdrawn_in_the_finishing_phase` | `sgd_workspace/src/operations/tests.rs::cancel_is_acknowledged_at_once_and_withdrawn_in_the_finishing_phase` |
| `An_operation_without_cancel_never_offers_it` | `sgd_workspace/src/operations/tests.rs::an_operation_without_cancel_never_offers_it` |
| `Errors_stay_until_dismissed_or_a_user_operation_starts` | `sgd_workspace/src/operations/tests.rs::errors_stay_until_dismissed_or_a_user_operation_starts` |
| `Only_one_write_runs_at_a_time` | `sgd_workspace/src/operations/tests.rs::only_one_write_runs_at_a_time` |
| `The_operation_underneath_keeps_its_own_clock` | `sgd_workspace/src/operations/tests.rs::the_operation_underneath_keeps_its_own_clock` |
| `A_write_keeps_the_status_row_and_Cancel_while_reads_start` | `sgd_workspace/src/operations/tests.rs::a_write_keeps_the_status_row_and_cancel_while_reads_start` |
| `An_automatic_read_does_not_take_the_status_row_from_the_users_operation` | `sgd_workspace/src/operations/tests.rs::an_automatic_read_does_not_take_the_status_row_from_the_users_operation` |
| `RunAsync_reports_failures_and_cancellations` | `sgd_workspace/src/operations/tests.rs::run_reports_failures_and_cancellations` |
| `Status_row_shows_idle_busy_and_error` | `sgd_workspace/tests/shell.rs::status_row_shows_idle_busy_and_error` |

## CommandRegistryTests (Workspace tests, `ShellTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Every_registered_gesture_is_unique_and_not_reserved` | `sgd_workspace/src/commands/command_registry.rs::every_registered_gesture_is_unique_and_not_reserved`<br>`sgd_workspace/tests/shell.rs::every_registered_gesture_is_unique_and_not_reserved` |
| `A_duplicate_gesture_is_rejected` | `sgd_workspace/src/commands/command_registry.rs::a_duplicate_gesture_is_rejected` |
| `Duplicate_access_keys_in_one_scope_are_rejected` | `sgd_workspace/src/commands/command_registry.rs::duplicate_access_keys_in_one_scope_are_rejected` |
| `Gestures_use_Ctrl_on_Windows_and_Linux_and_Cmd_on_macOS` | `sgd_workspace/src/commands/gesture.rs::gestures_use_ctrl_on_windows_and_linux_and_cmd_on_macos` |
| `Unimplemented_commands_are_disabled_with_a_tooltip_and_writes_wait_for_running_ones` | `sgd_workspace/src/commands/command_registry.rs::unimplemented_commands_are_disabled_with_a_tooltip_and_writes_wait_for_running_ones` |
| `Handler_failures_go_to_the_error_sink` | `sgd_workspace/src/commands/command_registry.rs::handler_failures_go_to_the_error_sink` |

## SelectorTests (Workspace tests, `ShellTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Empty_filter_keeps_order` | `sgd_workspace/src/selectors/tests.rs::empty_filter_keeps_order` |
| `Every_word_must_match_case_insensitively` | `sgd_workspace/src/selectors/tests.rs::every_word_must_match_case_insensitively` |
| `Title_prefix_ranks_before_word_start_before_other_fields` | `sgd_workspace/src/selectors/tests.rs::title_prefix_ranks_before_word_start_before_other_fields` |
| `Keyboard_highlight_moves_within_the_filtered_rows_and_Enter_accepts` | `sgd_workspace/src/selectors/tests.rs::keyboard_highlight_moves_within_the_filtered_rows_and_enter_accepts` |
| `Worktree_rows_show_tags_and_missing_ones_cannot_be_chosen` | `sgd_workspace/src/selectors/tests.rs::worktree_rows_show_tags_and_missing_ones_cannot_be_chosen` |

## DialogServiceTests (Workspace tests, `ShellTests.cs`)

| C# test | Rust test |
| --- | --- |
| `One_dialog_at_a_time_and_the_rest_wait` | `sgd_workspace/src/dialogs/tests.rs::one_dialog_at_a_time_and_the_rest_wait` |
| `Form_fields_validate_before_accepting` | `sgd_workspace/src/dialogs/tests.rs::form_fields_validate_before_accepting` |

## SpeedUpGitTests (Workspace tests, `SpeedUpGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Labels_and_hints_name_what_each_platform_turns_on` | `sgd_workspace/tests/settings_shell.rs::labels_and_hints_name_what_each_platform_turns_on` |
| `The_clone_checkbox_is_ticked_by_default_and_follows_the_last_answer` | `sgd_workspace/tests/settings_shell.rs::the_clone_checkbox_is_ticked_by_default_and_follows_the_last_answer` |
| `Add_existing_speeds_up_a_new_repository_with_Undo_and_Undo_turns_it_off_with_real_Git` | `sgd_workspace/tests/settings_shell.rs::add_existing_speeds_up_a_new_repository_with_undo_and_undo_turns_it_off_with_real_git` |
| `Add_existing_leaves_a_listed_repository_alone_and_follows_a_no` | `sgd_workspace/tests/settings_shell.rs::add_existing_leaves_a_listed_repository_alone_and_follows_a_no` |
| `Initialize_speeds_up_the_new_repository_silently_with_Undo` | `sgd_workspace/tests/settings_shell.rs::initialize_speeds_up_the_new_repository_silently_with_undo` |
| `Clone_speeds_up_when_ticked_without_Undo_and_unticked_remembers_no` | `sgd_workspace/tests/settings_shell.rs::clone_speeds_up_when_ticked_without_undo_and_unticked_remembers_no` |
| `Repository_settings_show_the_state_read_behind_and_apply_a_change_after_Save` | `sgd_workspace/src/settings/settings_dialog_tests.rs::repository_settings_show_the_state_read_behind_and_apply_a_change_after_save` |
| `Repository_settings_explain_why_part_of_the_speed_up_cannot_run_or_could_not_be_read` | `sgd_workspace/src/settings/settings_dialog_tests.rs::repository_settings_explain_why_part_of_the_speed_up_cannot_run_or_could_not_be_read` |
| `The_offer_asks_once_after_the_startup_open_and_counts_folders_that_exist` | `sgd_workspace/tests/settings_shell.rs::the_offer_asks_once_after_the_startup_open_and_counts_folders_that_exist` |
| `An_empty_list_is_never_asked_about` | `sgd_workspace/tests/settings_shell.rs::an_empty_list_is_never_asked_about` |
| `Speed_up_goes_through_the_list_one_at_a_time_and_skips_missing_folders_and_bare_repositories` | `sgd_workspace/tests/settings_shell.rs::speed_up_goes_through_the_list_one_at_a_time_and_skips_missing_folders_and_bare_repositories` |
| `A_failed_repository_is_reported_with_details_and_the_others_still_run` | `sgd_workspace/tests/settings_shell.rs::a_failed_repository_is_reported_with_details_and_the_others_still_run` |
| `A_write_waiting_behind_a_speed_up_names_it_after_300_ms_and_gets_its_text_back` | `sgd_workspace/tests/settings_shell.rs::a_write_waiting_behind_a_speed_up_names_it_after_300_ms_and_gets_its_text_back` |
| `Notice_buttons_go_with_their_notice_and_run_once` | `sgd_workspace/src/operations/tests.rs::notice_buttons_go_with_their_notice_and_run_once`<br>`sgd_workspace/src/operations/tests.rs::a_notice_with_three_buttons_is_refused` |

## StashGitTests (Workspace tests, `StashGitTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_row_counts_the_stashes_and_names_those_from_this_branch` | `sgd_workspace/tests/stash.rs::the_row_counts_the_stashes_and_names_those_from_this_branch` |
| `A_stash_row_shows_the_relative_time_and_its_tooltip_the_absolute_local_date` | `sgd_workspace/tests/stash.rs::a_stash_row_shows_the_relative_time_and_its_tooltip_the_absolute_local_date` |
| `A_stash_made_elsewhere_appears_after_a_refresh_and_a_detached_one_has_no_branch` | `sgd_workspace/tests/stash.rs::a_stash_made_elsewhere_appears_after_a_refresh_and_a_detached_one_has_no_branch` |
| `The_list_opens_a_stash_with_its_files_and_goes_back` | `sgd_workspace/tests/stash.rs::the_list_opens_a_stash_with_its_files_and_goes_back` |
| `Stash_changes_asks_for_a_message_and_names_the_stash` | `sgd_workspace/tests/stash.rs::stash_changes_asks_for_a_message_and_names_the_stash` |
| `Apply_returns_to_Changes_with_the_files_and_keeps_the_stash` | `sgd_workspace/tests/stash.rs::apply_returns_to_changes_with_the_files_and_keeps_the_stash` |
| `Apply_and_delete_drops_the_stash_after_a_clean_apply` | `sgd_workspace/tests/stash.rs::apply_and_delete_drops_the_stash_after_a_clean_apply` |
| `A_conflict_keeps_the_stash_and_selects_the_conflicted_file` | `sgd_workspace/tests/stash.rs::a_conflict_keeps_the_stash_and_selects_the_conflicted_file` |
| `Delete_confirms_naming_the_stash_and_returns_to_the_list_then_to_Changes` | `sgd_workspace/tests/stash.rs::delete_confirms_naming_the_stash_and_returns_to_the_list_then_to_changes` |
| `A_stash_list_changed_elsewhere_is_refused_and_the_open_stash_follows_its_commit` | `sgd_workspace/tests/stash.rs::a_stash_list_changed_elsewhere_is_refused_and_the_open_stash_follows_its_commit` |
| `Stash_apply_and_delete_are_disabled_during_a_merge_and_without_changes` | `sgd_workspace/tests/stash.rs::stash_apply_and_delete_are_disabled_during_a_merge_and_without_changes` |
| `Switching_with_changes_asks_and_Stash_and_switch_starts_the_branch_clean` | `sgd_workspace/tests/header.rs::switching_with_changes_asks_and_stash_and_switch_starts_the_branch_clean` |
| `Bring_changes_switches_with_them_and_Cancel_changes_nothing` | `sgd_workspace/tests/header.rs::bring_changes_switches_with_them_and_cancel_changes_nothing` |
| `Bring_changes_that_would_be_overwritten_shows_Git_s_files_and_offers_to_stash` | `sgd_workspace/tests/header.rs::bring_changes_that_would_be_overwritten_shows_gits_files_and_offers_to_stash` |
| `A_failed_switch_after_stashing_says_the_changes_are_safe_in_the_stash` | `sgd_workspace/tests/header.rs::a_failed_switch_after_stashing_brings_the_changes_back` |
| `A_new_branch_keeps_the_changes_without_asking` | `sgd_workspace/tests/header.rs::a_new_branch_keeps_the_changes_without_asking` |
| `Apply_notices_say_what_happened` | `sgd_workspace/src/workflow/stash_actions.rs::apply_notices_say_what_happened` |

## SubmoduleScanTests (Workspace tests, `SubmoduleScanTests.cs`)

| C# test | Rust test |
| --- | --- |
| `The_caption_arrives_after_the_status_and_matches_gits_recursive_answer` | `sgd_workspace/tests/submodule_scan.rs::the_caption_arrives_after_the_status_and_matches_gits_recursive_answer` |
| `An_activation_reads_only_the_submodule_the_watcher_saw_change` | `sgd_workspace/tests/submodule_scan.rs::an_activation_reads_only_the_submodule_the_watcher_saw_change` |
| `F5_reads_every_submodule_again` | `sgd_workspace/tests/submodule_scan.rs::f5_reads_every_submodule_again` |
| `Cleaning_a_submodule_removes_its_row_after_the_next_read` | `sgd_workspace/tests/submodule_scan.rs::cleaning_a_submodule_removes_its_row_after_the_next_read` |

## SubmoduleListTests (Workspace tests, `SubmoduleScanTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_submodule_with_changes_inside_is_placed_in_path_order_before_untracked_files` | `sgd_workspace/tests/submodule_scan.rs::a_submodule_with_changes_inside_is_placed_in_path_order_before_untracked_files` |
| `A_staged_submodule_commit_with_changes_inside_also_shows_unstaged` | `sgd_workspace/tests/submodule_scan.rs::a_staged_submodule_commit_with_changes_inside_also_shows_unstaged` |

## SubmoduleWorkflowTests (Workspace tests, `SubmoduleWorkflowTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Rows_say_what_changed_and_only_what_git_can_stage_is_staged` | `sgd_workspace/tests/submodule_workflow.rs::rows_say_what_changed_and_only_what_git_can_stage_is_staged` |
| `A_selected_submodule_shows_its_commits_instead_of_a_diff` | `sgd_workspace/tests/submodule_workflow.rs::a_selected_submodule_shows_its_commits_instead_of_a_diff` |
| `The_list_reads_on_demand_and_orders_by_attention` | `sgd_workspace/tests/submodule_workflow.rs::the_list_reads_on_demand_and_orders_by_attention` |
| `Initialize_open_and_back` | `sgd_workspace/tests/submodule_workflow.rs::initialize_open_and_back` |
| `Check_out_recorded_asks_first_when_there_are_changes_inside_and_pull_latest_moves_it` | `sgd_workspace/tests/submodule_workflow.rs::check_out_recorded_asks_first_when_there_are_changes_inside_and_pull_latest_moves_it` |
| `Add_and_remove_stage_what_git_stages` | `sgd_workspace/tests/submodule_workflow.rs::add_and_remove_stage_what_git_stages` |
| `A_detached_checkout_with_commits_on_no_branch_names_them_before_it_moves` | `sgd_workspace/tests/submodule_workflow.rs::a_detached_checkout_with_commits_on_no_branch_names_them_before_it_moves` |

## SyncCardRulesTests (Workspace tests, `SyncCardTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Headers_count_in_singular_and_plural` | `sgd_workspace/tests/sync_card.rs::headers_count_in_singular_and_plural` |
| `The_card_follows_the_verb` | `sgd_workspace/tests/sync_card.rs::the_card_follows_the_verb` |
| `Ahead_lists_up_to_six_commits_with_id_and_age_and_counts_the_rest` | `sgd_workspace/tests/sync_card.rs::ahead_lists_up_to_six_commits_with_id_and_age_and_counts_the_rest` |
| `Behind_names_the_authors_of_the_commits_to_pull` | `sgd_workspace/tests/sync_card.rs::behind_names_the_authors_of_the_commits_to_pull` |
| `Diverged_shows_pull_first_and_says_what_the_resolve_verb_does` | `sgd_workspace/tests/sync_card.rs::diverged_shows_pull_first_and_says_what_the_resolve_verb_does` |
| `Up_to_date_says_when_the_repository_last_fetched` | `sgd_workspace/tests/sync_card.rs::up_to_date_says_when_the_repository_last_fetched` |
| `Publish_counts_the_commits_no_remote_has` | `sgd_workspace/tests/sync_card.rs::publish_counts_the_commits_no_remote_has` |
| `Other_states_show_one_line_in_the_tooltip_words` | `sgd_workspace/tests/sync_card.rs::other_states_show_one_line_in_the_tooltip_words` |
| `While_reading_the_rows_keep_their_height_and_a_failed_read_is_one_line` | `sgd_workspace/tests/sync_card.rs::while_reading_the_rows_keep_their_height_and_a_failed_read_is_one_line` |
| `The_summary_says_what_the_card_says` | `sgd_workspace/tests/sync_card.rs::the_summary_says_what_the_card_says` |
| `Ages_are_short` | `sgd_workspace/tests/sync_card.rs::ages_are_short` |

## SyncCardTimingTests (Workspace tests, `SyncCardTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Resting_350_ms_on_the_segment_opens_it_and_leaving_both_closes_it_150_ms_later` | `sgd_workspace/tests/sync_card.rs::resting_350_ms_on_the_segment_opens_it_and_leaving_both_closes_it_150_ms_later` |
| `A_short_visit_never_opens_it_and_reads_nothing` | `sgd_workspace/tests/sync_card.rs::a_short_visit_never_opens_it_and_reads_nothing` |
| `Keyboard_focus_opens_it_after_600_ms_and_keeps_it_open` | `sgd_workspace/tests/sync_card.rs::keyboard_focus_opens_it_after_600_ms_and_keeps_it_open` |
| `A_dismissed_card_reopens_only_after_the_pointer_left_and_came_back` | `sgd_workspace/tests/sync_card.rs::a_dismissed_card_reopens_only_after_the_pointer_left_and_came_back` |
| `The_menu_and_the_card_are_never_open_together` | `sgd_workspace/tests/sync_card.rs::the_menu_and_the_card_are_never_open_together` |
| `A_slow_read_says_reading_after_150_ms_and_the_rows_replace_it` | **not ported**: Needs a read held open while the clock advances. GPUI's test executor runs background work on the test thread, so a reader that waits would block the pump (and a reader that answers at once finishes before the 150 ms timer can be observed). The rows with the note are covered by `while_reading_the_rows_keep_their_height_and_a_failed_read_is_one_line` (`SyncCardRules::build` with `show_reading`); the timer is the app's `--selfcheck --area header`, once the views exist. |
| `A_failed_read_is_one_muted_line` | `sgd_workspace/tests/sync_card.rs::a_failed_read_is_one_muted_line` |
| `A_refresh_reads_again_only_while_open_and_the_latest_read_wins` | `sgd_workspace/tests/sync_card.rs::a_refresh_reads_again_only_while_open_and_the_latest_read_wins` |
| `Another_checkout_never_shows_the_previous_rows_and_nothing_open_closes_it` | `sgd_workspace/tests/sync_card.rs::another_checkout_never_shows_the_previous_rows_and_nothing_open_closes_it` |

## SyncCardReadsTests (Workspace tests, `SyncCardTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Reopening_over_an_unchanged_branch_reads_no_range_again` | `sgd_workspace/tests/sync_card.rs::reopening_over_an_unchanged_branch_reads_no_range_again` |
| `Unpublished_commits_are_read_again_after_a_refresh` | `sgd_workspace/tests/sync_card.rs::unpublished_commits_are_read_again_after_a_refresh` |
| `Up_to_date_reads_the_last_fetch_and_whether_the_upstream_resolves` | `sgd_workspace/tests/sync_card.rs::up_to_date_reads_the_last_fetch_and_whether_the_upstream_resolves` |

## ReleaseVersionTests (Workspace tests, `UpdateCheckTests.cs`)

| C# test | Rust test |
| --- | --- |
| `Newer_versions_compare_greater` | `sgd_workspace/src/settings/release_version.rs::newer_versions_compare_greater` |
| `Equal_versions_are_equal` | `sgd_workspace/src/settings/release_version.rs::equal_versions_are_equal` |
| `Garbage_is_not_a_version` | `sgd_workspace/src/settings/release_version.rs::garbage_is_not_a_version` |
| `Parts_and_text_round_trip_without_v_or_build_metadata` | `sgd_workspace/src/settings/release_version.rs::parts_and_text_round_trip_without_v_or_build_metadata` |
| `The_running_version_is_the_entry_assemblys_and_the_user_agent_names_only_it` | `sgd_workspace/src/settings/update_check/tests.rs::the_user_agent_names_only_the_product_and_its_version`<br>(the running version is `CARGO_PKG_VERSION` of `sgd_app`, handed to `UpdateCheck::new`: a library cannot see the binary's version, so there is no entry-assembly lookup to test) |

## UpdateCheckTests (Workspace tests, `UpdateCheckTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_newer_release_is_offered_in_the_status_row_with_Download_and_Skip` | `sgd_workspace/src/settings/update_check/tests.rs::a_newer_release_is_offered_in_the_status_row_with_download_and_skip` |
| `Skip_this_version_hides_that_release_but_not_a_later_one` | `sgd_workspace/src/settings/update_check/tests.rs::skip_this_version_hides_that_release_but_not_a_later_one` |
| `The_same_or_an_older_release_is_not_offered` | `sgd_workspace/src/settings/update_check/tests.rs::the_same_or_an_older_release_is_not_offered` |
| `A_development_build_of_the_next_version_is_offered_that_release` | `sgd_workspace/src/settings/update_check/tests.rs::a_development_build_of_the_next_version_is_offered_that_release` |
| `Drafts_pre_releases_and_tags_that_are_not_versions_are_ignored` | `sgd_workspace/src/settings/update_check/tests.rs::drafts_pre_releases_and_tags_that_are_not_versions_are_ignored` |
| `An_unreadable_running_version_offers_nothing` | `sgd_workspace/src/settings/update_check/tests.rs::an_unreadable_running_version_offers_nothing` |
| `Download_opens_only_a_release_page_of_this_project_on_github` | `sgd_workspace/src/settings/update_check/tests.rs::download_opens_only_a_release_page_of_this_project_on_github` |
| `At_most_one_request_in_24_hours_also_across_restarts` | `sgd_workspace/src/settings/update_check/tests.rs::at_most_one_request_in_24_hours_also_across_restarts` |
| `A_clock_moved_back_past_the_last_request_makes_it_due` | `sgd_workspace/src/settings/update_check/tests.rs::a_clock_moved_back_past_the_last_request_makes_it_due` |
| `With_the_setting_off_nothing_is_asked` | `sgd_workspace/src/settings/update_check/tests.rs::with_the_setting_off_nothing_is_asked` |
| `The_store_edition_never_asks_even_when_handed_a_client` | `sgd_workspace/src/settings/update_check/tests.rs::the_store_edition_never_asks_even_when_handed_a_client` |
| `Without_the_apps_client_nothing_is_asked` | `sgd_workspace/src/settings/update_check/tests.rs::without_the_apps_client_nothing_is_asked` |
| `Failures_are_silent_and_not_retried_before_the_next_interval` | `sgd_workspace/src/settings/update_check/tests.rs::failures_are_silent_and_not_retried_before_the_next_interval` |
| `A_request_that_does_not_answer_is_given_up_after_the_limit` | `sgd_workspace/src/settings/update_check/tests.rs::a_request_is_given_the_limit_as_its_time_and_a_timeout_is_a_silent_failure` |
| `The_notice_waits_for_another_notice_to_go` | `sgd_workspace/src/settings/update_check/tests.rs::the_notice_waits_for_another_notice_to_go` |
| `The_notice_waits_for_a_user_operation_but_not_for_a_background_read` | `sgd_workspace/src/settings/update_check/tests.rs::the_notice_waits_for_a_user_operation_but_not_for_a_background_read` |
| `A_notice_button_that_starts_an_operation_keeps_the_row_for_it` | `sgd_workspace/src/settings/update_check/tests.rs::a_notice_button_that_starts_an_operation_keeps_the_row_for_it` |
| `An_error_in_the_row_keeps_the_notice_waiting_until_it_is_dismissed` | `sgd_workspace/src/settings/update_check/tests.rs::an_error_in_the_row_keeps_the_notice_waiting_until_it_is_dismissed` |
| `The_startup_check_waits_for_the_delay_and_then_runs_every_24_hours_while_open` | `sgd_workspace/src/settings/update_check/tests.rs::the_startup_check_waits_for_the_delay_and_then_runs_every_24_hours_while_open` |
| `The_startup_check_waits_while_an_operation_runs` | `sgd_workspace/src/settings/update_check/tests.rs::the_startup_check_waits_while_the_workspace_opens_or_an_operation_runs` |
| `Turning_the_setting_on_checks_soon` | `sgd_workspace/src/settings/update_check/tests.rs::turning_the_setting_on_checks_soon` |
| `The_shell_never_checks_by_itself` | `sgd_workspace/tests/settings_shell.rs::the_shell_never_checks_by_itself` |
| `The_settings_file_keeps_the_choices` | `sgd_workspace/src/settings/update_check/tests.rs::the_settings_file_keeps_the_choices` |

## WindowSizingTests (Workspace tests, `WindowSizingTests.cs`)

| C# test | Rust test |
| --- | --- |
| `A_screen_with_room_keeps_the_design_minimum_and_the_size` | `sgd_workspace/src/shell/window_sizing.rs::a_screen_with_room_keeps_the_design_minimum_and_the_size` |
| `Scale_two_on_a_1920_by_1080_screen_shrinks_the_minimum_and_the_size_to_the_working_area` | `sgd_workspace/src/shell/window_sizing.rs::scale_two_on_a_1920_by_1080_screen_shrinks_the_minimum_and_the_size_to_the_working_area` |
| `A_window_partly_off_its_screen_moves_inside_it_and_a_small_one_keeps_its_place` | `sgd_workspace/src/shell/window_sizing.rs::a_window_partly_off_its_screen_moves_inside_it_and_a_small_one_keeps_its_place` |

## Compare branches (new in the Rust edition)

No C# tests. `sgd_core/tests/branch_compare.rs` sets counts, base, commits, files and patches beside Git's own output;
`sgd_workspace/tests/compare.rs` is the page's state over real repositories; `sgd_app/src/views/history/compare_tests.rs`
is the page in the window (layout, keyboard, names).
