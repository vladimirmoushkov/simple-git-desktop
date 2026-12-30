//! Three shapes in which text that is not UTF-8 changes a decision without a word. This test reads the sources and counts
//! the places of every function; a new one fails until somebody has judged it and entered it below with a reason.
//!
//! 1. A lossy conversion. Decoded text may be shown. It is never written to a file, used as a path, a reference or a
//!    setting name, compared to decide something, or given to a hook, SSH or a helper: a byte that is not UTF-8 becomes
//!    U+FFFD in it, and the result names something else. Keep the bytes (`&[u8]`, `Path`, `OsStr`), or refuse the name.
//!    A conversion inside the words of an error or of the log (`MESSAGES`) needs no entry.
//! 2. A setting or a variable read with git2's or std's own functions, which say "error" for a value that is not text:
//!    `.ok()` and `if let Ok` make "not set" of it. Settings are read through `config_value.rs`.
//! 3. A file read as text (`READERS`) whose error does not go to the caller: `.ok()`, `unwrap_or_default()`, `let Ok(..)
//!    else`, `if let Ok`, a `match`. One byte that is not UTF-8, in a comment or a name nobody asked for, makes "not
//!    there" of the whole file. Read the bytes, or tell the two apart.
//!
//! A place that is not repaired yet has a reason that begins with "open", its severity and the lane that has it. The
//! test prints how many there are. A repaired one is taken off the list, or the test fails.
//!
//! It does not see a function that gets such a value from another one, nor a dropped name of an entry (`entry.name()`).

#![allow(clippy::type_complexity)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// File below `src`, function, number of conversions in it, reason.
type Place = (&'static str, &'static str, usize, &'static str);

const CONVERSIONS: &[&str] = &["from_utf8_lossy", "from_utf16_lossy", "to_string_lossy", "display"];

/// What reads a file as text. (`std::fs::read_to_string` and `Read::read_to_string`, and the engine's own over them.)
const READERS: &[&str] = &["read_to_string", "head_text"];

/// The calls that make a message: their arguments are shown to a person.
const MESSAGES: &[&str] = &[
    "Decline::new",
    "Decline::transient",
    "anyhow",
    "bail",
    "git_error",
    "lock_error",
    "log::debug",
    "log::error",
    "log::info",
    "log::trace",
    "log::warn",
    "nothing_changed",
    "partial_error",
    "refused",
    "unsupported",
    "unsupported_error",
];

const SHOWN: &str = "shown to a person only";
const ASCII: &str = "compared with ASCII words, digits or ids: a replaced byte is never equal to one";
const TEXT: &str = "made from text: nothing to replace";
const OPENED: &str = "a folder of the opened repository, which is text (the check belongs in `native_open`)";
const COMMAND: &str = "the command route only, which the built-in engine does not take";
const WINDOWS: &str = "Windows only (or nothing is done with it elsewhere): a name there is UTF-16";

/// (Not for a setting that protects or refuses: [`PROTECTING`].)
const KEYWORD: &str = "a word, a number or yes/no that protects nothing: not text is no valid value either (Git stops, here \
                       the default is used)";
const PRESENCE: &str = "asks whether it is set, whatever the value is";
const BYTES: &str = "the value's bytes are looked at, or the path keeps them";
const ERROR: &str = "an error that is not \"not found\" goes to the caller";
/// The function itself, or the check that runs before it, refuses the operation.
const NAMED: &str = "a value that is not text is refused by its name";
const OWN: &str = "a switch of this engine's own, for its tests";

const LOSSY: &[Place] = &[
    ("attribute_lines.rs", "state", 1, "open LOW, core: the name of a diff driver in the configuration"),
    ("blame/settings.rs", "ignored", 1, "the path in the words of an error"),
    (
        "blame/walk.rs",
        "commit_record",
        4,
        "shown; and the name of a character set: one that is not text is none that is known, and the answer says so",
    ),
    ("blame/walk.rs", "deleted", 1, "a name that is not text is marked, and refused by name if the file had it before"),
    ("cherry_pick.rs", "sequencer_files", 1, "ids and options; the subjects and the message are shown"),
    ("config_context.rs", "include_directory", 1, TEXT),
    ("config_value.rs", "file_of", 1, SHOWN),
    ("config_value.rs", "shown", 1, SHOWN),
    ("file_history.rs", "shown", 1, SHOWN),
    (
        "grep/mod.rs",
        "file",
        1,
        "shown; attribute rules see a name that is not text with its bytes replaced (ARCHITECTURE)",
    ),
    ("grep/mod.rs", "search", 1, SHOWN),
    ("grep/pattern.rs", "class", 1, TEXT),
    ("grep/scan.rs", "replaced", 3, SHOWN),
    (
        "grep/sources.rs",
        "entry_names",
        1,
        "a key to meet the names that were read with U+FFFD; the bytes are what is kept and used",
    ),
    (
        "grep/sources.rs",
        "untracked",
        1,
        "counted against the names that the walk replaced in the same way: how many of them are tracked; no file is opened by it",
    ),
    ("ignored_submodules.rs", "of", 1, SHOWN),
    ("ignored_submodules.rs", "word", 1, SHOWN),
    ("index.rs", "expand_sparse_dirs", 1, "`invalid_text` goes with it and is asked before a decision"),
    ("index.rs", "parse", 3, "`invalid_text` goes with it and is asked before a decision"),
    ("inside.rs", "is_full_path", 1, WINDOWS),
    ("inventory.rs", "compare_paths", 1, "the order of a list"),
    ("inventory.rs", "linked_worktree", 1, SHOWN),
    ("inventory.rs", "read_worktrees", 1, OPENED),
    ("inventory.rs", "real_path", 1, OPENED),
    ("kept_commits.rs", "named", 1, SHOWN),
    ("lfs/only_here.rs", "only_here", 1, "named in a question or a refusal only"),
    ("lfs/outgoing.rs", "tree", 1, "named in the refusal of a push only"),
    ("lfs/owner.rs", "system", 2, ASCII),
    ("lfs/ssh_sign_in.rs", "shown", 1, "what an ssh program said, in a message only"),
    ("lfs/store.rs", "shown", 1, "named in a notice only"),
    ("line_staging.rs", "apply_lines", 1, SHOWN),
    ("line_staging.rs", "parse", 1, ASCII),
    ("line_staging.rs", "shown_text", 1, SHOWN),
    ("locations.rs", "cache_key", 1, COMMAND),
    ("locations.rs", "to_text", 2, COMMAND),
    ("locations.rs", "write_cache", 1, COMMAND),
    ("model.rs", "name", 3, SHOWN),
    ("native.rs", "align_search_paths", 1, ASCII),
    ("native.rs", "commit_texts_shown", 1, SHOWN),
    ("native.rs", "decode_text", 1, SHOWN),
    ("native.rs", "open", 1, OPENED),
    ("native.rs", "read_status_from", 1, OPENED),
    ("native.rs", "recorded_ignore", 1, ASCII),
    ("native.rs", "same_path", 1, OPENED),
    ("native.rs", "text", 1, SHOWN),
    ("native.rs", "unfollowed_condition", 1, SHOWN),
    ("native_conflict_side.rs", "refuse_other_capitals", 1, SHOWN),
    ("native_conflict_side.rs", "take", 1, SHOWN),
    (
        "native_ignore.rs",
        "answer_bytes",
        1,
        "looked for among names shown the same way; one that is there makes it \"cannot tell\"",
    ),
    ("native_ignore.rs", "look_at", 1, SHOWN),
    ("native_lfs.rs", "key", 1, OPENED),
    ("native_open.rs", "ownership_message", 1, SHOWN),
    ("native_patch.rs", "goal_of", 1, SHOWN),
    ("native_patch.rs", "io_stop", 3, SHOWN),
    ("native_patch.rs", "read_working", 1, SHOWN),
    (
        "native_patch.rs",
        "request_file",
        1,
        "compared with a request that is text: another name is never equal by accident of the file system",
    ),
    ("native_patch.rs", "try_patch", 2, SHOWN),
    ("native_patch.rs", "working_side", 2, SHOWN),
    ("native_rows.rs", "names", 1, "looked for by a name that is text: one with a replaced byte is never it"),
    ("native_rows.rs", "of", 1, SHOWN),
    ("native_stash_apply.rs", "apply_commit", 1, SHOWN),
    ("native_stash_apply.rs", "flatten", 1, SHOWN),
    ("native_stash_apply.rs", "refuse_changed_under_staged", 1, SHOWN),
    ("native_stash_apply.rs", "refuse_unreadable", 1, SHOWN),
    ("native_worktree_remove.rs", "finish_folder", 1, SHOWN),
    (
        "native_worktree_remove.rs",
        "marker_matches_gone",
        1,
        "a hint for the list, compared with the file this engine wrote",
    ),
    (
        "native_worktree_remove.rs",
        "marker_state",
        2,
        "compared with the file this engine wrote, beside HEAD and the entries",
    ),
    ("native_worktree_remove.rs", "plan_leftovers", 2, SHOWN),
    ("native_worktree_remove.rs", "removal_pending", 1, TEXT),
    ("native_worktree_remove.rs", "remove", 1, TEXT),
    (
        "native_worktree_remove.rs",
        "validate",
        2,
        "both sides of the comparison come from the registration of this worktree",
    ),
    ("native_worktrees.rs", "add", 1, TEXT),
    ("native_worktrees.rs", "lock", 1, TEXT),
    ("native_worktrees.rs", "lock_reason", 2, SHOWN),
    ("native_worktrees.rs", "real_text", 1, "compared or shown; `written_path` refuses it for what goes into a file"),
    (
        "native_worktrees.rs",
        "refuse_submodules",
        1,
        "open LOW, leftovers: a submodule with such a name does not stop the move",
    ),
    ("native_worktrees.rs", "refuse_unmakeable_name", 2, WINDOWS),
    ("native_worktrees.rs", "moved_worktree_folder", 1, TEXT),
    ("native_worktrees.rs", "point", 1, SHOWN),
    ("native_worktrees.rs", "relocate", 4, "`written_path` refuses such a destination first; two are shown only"),
    ("native_worktrees.rs", "undo", 1, SHOWN),
    ("native_worktrees.rs", "unlock", 1, TEXT),
    ("native_write/branches.rs", "finish_interrupted_rename", 1, SHOWN),
    ("native_write/branches.rs", "install", 1, SHOWN),
    ("native_write/branches.rs", "refuse_name_conflict", 1, SHOWN),
    ("native_write/branches.rs", "rename_branch", 1, SHOWN),
    ("native_write/branches.rs", "rename_through_a_temporary_name", 2, SHOWN),
    ("native_write/commit.rs", "git_path", 1, OPENED),
    ("native_write/commit.rs", "merge_heads", 1, ASCII),
    ("native_write/config_text.rs", "begin_file", 2, SHOWN),
    ("native_write/config_text.rs", "remove", 1, SHOWN),
    ("native_write/config_text.rs", "take_back_whole", 1, SHOWN),
    ("native_write/discard.rs", "refuse_in_the_index", 1, SHOWN),
    ("native_write/guards.rs", "folder_of", 1, SHOWN),
    (
        "native_write/guards.rs",
        "unsupported_text_setting_of",
        1,
        "compared with ASCII words; any other value is refused, and shown",
    ),
    ("native_write/guards.rs", "unknown_branch_of", 2, SHOWN),
    ("native_write/guards.rs", "used_branches", 2, SHOWN),
    ("native_write/half_made.rs", "fmt", 1, SHOWN),
    ("native_write/half_made.rs", "remove_half_made", 2, SHOWN),
    ("native_write/half_made.rs", "undo_after", 2, SHOWN),
    ("native_write/interrupted_merge.rs", "unread", 1, SHOWN),
    ("native_write/hooks.rs", "configured_folder", 1, SHOWN),
    ("native_write/leftovers.rs", "finish", 4, SHOWN),
    ("native_write/hooks.rs", "index_environment", 1, OPENED),
    ("native_write/hooks.rs", "spawn_and_wait", 1, SHOWN),
    ("native_write/hooks.rs", "with_slashes", 1, WINDOWS),
    ("native_write/index_tree.rs", "files_are_there", 1, "shown in the error"),
    ("native_write/kept_modules.rs", "reason", 2, SHOWN),
    ("native_write/kept_modules.rs", "repositories", 3, SHOWN),
    ("native_write/index_txn.rs", "read_racy_file", 1, "a link that differs is only smudged once more"),
    ("native_write/index_txn.rs", "sweep", 1, ASCII),
    ("native_write/integrate.rs", "staged_in", 1, "whether there are any, and the names shown"),
    ("native_write/integrate.rs", "worked_tree", 4, SHOWN),
    ("native_write/lock_file.rs", "create_new_with", 1, SHOWN),
    ("native_write/lock_owner.rs", "host_name", 2, "compared with what this function wrote"),
    ("native_write/lock_owner.rs", "local_stable_volume", 3, ASCII),
    ("native_write/lock_owner.rs", "sweep_litter", 1, ASCII),
    ("native_write/merge_compute.rs", "blob_text", 1, "looked through for ASCII words, which a replaced byte is not"),
    ("native_write/merge_compute.rs", "folded", 1, "two names that become one are refused"),
    ("native_write/merge_compute.rs", "marker_size_attribute", 1, SHOWN),
    ("native_write/merge_compute.rs", "of", 1, SHOWN),
    ("native_write/merge_compute.rs", "path_text", 1, SHOWN),
    ("native_write/merge_compute.rs", "refuse_case_collisions", 1, "two names that become one are refused"),
    ("native_write/merge_compute.rs", "refuse_changed_case_collisions", 1, "two names that become one are refused"),
    (
        "native_write/merge_compute.rs",
        "scan_attributes",
        1,
        "looked through for ASCII words, which a replaced byte is not",
    ),
    ("native_write/merge_state.rs", "with_names", 1, "`worked_tree` refuses a moved file with a name that is not text"),
    ("native_write/merge_state.rs", "write_file", 1, SHOWN),
    ("native_write/mod.rs", "advice", 1, SHOWN),
    ("native_write/mod.rs", "real_folder", 1, WINDOWS),
    ("native_write/mod.rs", "same_folder", 1, OPENED),
    ("native_write/new_branch.rs", "read", 1, SHOWN),
    ("native_write/path_removal.rs", "delete_folder_checked", 1, SHOWN),
    ("native_write/path_removal.rs", "empty_pinned", 2, SHOWN),
    ("native_write/path_removal.rs", "file_system_name", 1, WINDOWS),
    (
        "native_write/path_removal.rs",
        "remove_untracked_in",
        1,
        "shown, and looked at for ASCII; the path itself is what is removed",
    ),
    ("native_write/path_removal.rs", "shown", 1, SHOWN),
    ("native_write/path_removal.rs", "spelled_exactly", 2, SHOWN),
    ("native_write/path_removal.rs", "wide", 1, WINDOWS),
    ("native_write/path_removal/held_walk.rs", "above_changed", 1, SHOWN),
    ("native_write/path_removal/held_walk.rs", "delete_entry", 1, SHOWN),
    ("native_write/pick.rs", "abort_cherry_pick", 1, SHOWN),
    ("native_write/pick.rs", "no_way_back", 1, SHOWN),
    ("native_write/pick.rs", "staged_beside_conflicts", 1, "both sides are made alike, and only a notice rests on it"),
    ("native_write/pick.rs", "list_of_picks", 1, "looked through for commands, empty and comment lines"),
    ("native_write/remote_rules.rs", "check_all", 1, SHOWN),
    ("native_write/remote_rules.rs", "of", 1, SHOWN),
    ("native_write/signing.rs", "shown", 1, SHOWN),
    (
        "native_write/staging.rs",
        "spelled_as_on_disk",
        1,
        "the name asked for is text and is not equal to a name with a replaced byte",
    ),
    ("native_write/staging.rs", "text", 1, SHOWN),
    ("native_write/worktree_guard.rs", "link_bytes", 1, WINDOWS),
    ("native_write/worktree_guard.rs", "prove_first_checkout", 1, SHOWN),
    ("native_write/worktree_guard.rs", "prove_move_with", 1, SHOWN),
    ("native_write/worktree_guard.rs", "refusal", 1, SHOWN),
    ("native_write/worktree_guard.rs", "relative", 1, SHOWN),
    ("native_write/worktree_guard.rs", "too_long", 1, WINDOWS),
    (
        "native_write/worktree_guard.rs",
        "uncovered_below",
        1,
        "a name that is not in the change is reported and stops it",
    ),
    ("native_write/worktree_writer.rs", "apply_counting", 2, TEXT),
    ("native_write/worktree_writer.rs", "drive_relative_to_checkout", 1, WINDOWS),
    ("native_write/worktree_writer.rs", "rel", 1, SHOWN),
    ("network.rs", "clone_repository", 1, COMMAND),
    ("network.rs", "clone_repository_with_progress", 2, COMMAND),
    ("network.rs", "refuse_a_place_that_is_not_text", 1, SHOWN),
    ("network_auth.rs", "from_wide", 1, WINDOWS),
    ("network_clone_files.rs", "first_link", 1, SHOWN),
    ("network_clone_files.rs", "tree_changes", 1, SHOWN),
    ("network_clone_files.rs", "tree_paths", 1, SHOWN),
    ("network_conn.rs", "agent_key_of_public_file", 1, SHOWN),
    ("network_error.rs", "fmt", 2, SHOWN),
    ("network_native.rs", "check_heads", 1, OPENED),
    ("network_native.rs", "clone_address", 1, TEXT),
    ("network_native.rs", "decide_pull", 1, SHOWN),
    ("network_native.rs", "fetch_named", 1, OPENED),
    ("network_native.rs", "native_clone_once", 1, SHOWN),
    ("network_native.rs", "native_unusable_remotes", 1, SHOWN),
    ("network_native.rs", "on_sideband", 1, SHOWN),
    ("network_native.rs", "connected_address", 1, OPENED),
    ("network_native.rs", "remote_heads", 2, "`valid_text` goes with it and is asked before a reference is written"),
    ("network_native.rs", "submodule_changed_by", 1, SHOWN),
    ("network_packed.rs", "parse", 1, ASCII),
    ("network_policy.rs", "check_local_push_target", 2, ASCII),
    ("network_policy.rs", "check_values_present", 1, "compared with ASCII words, and shown"),
    ("network_policy.rs", "checked_out_in", 1, SHOWN),
    ("network_policy.rs", "local_path", 1, WINDOWS),
    ("network_policy.rs", "shown_folder", 1, SHOWN),
    ("network_policy/proxy.rs", "is_this_computer", 1, ASCII),
    ("network_refs.rs", "known_names", 1, "only adds names that could be confused, where capitals are folded"),
    ("network_refs.rs", "of", 1, ASCII),
    ("network_refs.rs", "windows_account_name", 1, WINDOWS),
    ("network_ssh_address.rs", "check_options", 1, SHOWN),
    (
        "network_ssh.rs",
        "include_files",
        2,
        "only compared with a pattern, as some letter; the paths that are read keep their bytes",
    ),
    ("network_ssh.rs", "key_type_of_file", 1, ASCII),
    ("network_ssh.rs", "read", 1, "a value with a replaced byte that counts is refused by its name"),
    ("network_ssh.rs", "read_included", 1, "as `read`"),
    ("network_ssh.rs", "read_known_hosts", 1, ASCII),
    ("network_ssh_program.rs", "said", 1, SHOWN),
    ("network_stage.rs", "sweep_with", 3, ASCII),
    ("operations.rs", "same_directory", 2, OPENED),
    ("parse.rs", "in_progress", 1, ASCII),
    ("patchformat.rs", "abbreviate", 1, ASCII),
    ("patchformat.rs", "cached_with_doubling", 1, OPENED),
    ("patchformat.rs", "inspect_counts", 2, ASCII),
    ("patchformat.rs", "read_multi_pack_index", 1, ASCII),
    ("paths.rs", "full_path", 1, WINDOWS),
    ("process.rs", "apply_wrapper_environment", 1, COMMAND),
    ("process.rs", "copy_output", 1, COMMAND),
    ("process.rs", "existing_executables", 3, COMMAND),
    ("process.rs", "find_local_client", 2, COMMAND),
    ("process.rs", "finish_segment", 1, COMMAND),
    ("process.rs", "run_owned", 2, COMMAND),
    ("process.rs", "run_tracked", 2, COMMAND),
    ("process.rs", "spawn", 1, COMMAND),
    ("process.rs", "stream", 1, COMMAND),
    ("process.rs", "windows_root", 2, COMMAND),
    ("reads.rs", "read_status", 1, OPENED),
    ("reads.rs", "scan_key", 1, OPENED),
    ("reads.rs", "use_native_status", 1, OPENED),
    ("ref_store/own_names.rs", "list", 1, SHOWN),
    ("ref_store/packed_order.rs", "refuse", 1, SHOWN),
    ("ref_store/stash_log.rs", "read_reference", 1, ASCII),
    ("ref_store/stash_log.rs", "take", 1, OPENED),
    ("repository.rs", "text", 1, OPENED),
    ("same_names.rs", "first_pair", 1, SHOWN),
    ("settings.rs", "configured_author", 1, OPENED),
    ("settings.rs", "unescape", 1, SHOWN),
    ("source_text.rs", "decode", 2, SHOWN),
    (
        "ssh_askpass.rs",
        "ask",
        1,
        "a question: matched with OpenSSH's own words, else shown; it must reach the app in any case",
    ),
    (
        "ssh_askpass.rs",
        "serve",
        1,
        "a question: matched with OpenSSH's own words, else shown; it must be answered in any case",
    ),
    ("speed_up.rs", "is_network_path", 1, OPENED),
    ("speed_up.rs", "network_mount_of", 1, OPENED),
    ("speed_up.rs", "populated_submodules", 1, COMMAND),
    ("speed_up.rs", "remove_speed_up", 1, COMMAND),
    ("stamp.rs", "collect_files", 1, "part of a fingerprint, beside size and time"),
    ("stamp.rs", "includes", 2, "open LOW, core: the path of an included file: its change is not noticed"),
    ("stamp.rs", "read_stamp", 3, "part of a fingerprint, beside size and time"),
    ("set_aside.rs", "left", 1, "the name is compared with the ASCII start this engine gives"),
    ("set_aside.rs", "shown", 1, "counted and shown; two names that look alike count twice (`more_than`)"),
    ("stash.rs", "stash_changes", 1, "only marks a row; two names that look alike are marked alike"),
    ("stash.rs", "try_read_stash_list", 2, "ids and ASCII names are looked for"),
    ("state.rs", "in_write_lock_with_progress", 1, OPENED),
    ("state.rs", "write_in_progress", 1, OPENED),
    ("state.rs", "writes_waiting_behind", 1, OPENED),
    ("submodule_add.rs", "native_add_submodule", 2, SHOWN),
    ("submodule_add.rs", "refuse_other_capitals", 1, SHOWN),
    ("submodule_clone.rs", "place_submodule", 1, SHOWN),
    ("submodule_clone.rs", "refuse_staged_changes", 1, SHOWN),
    ("submodule_clone.rs", "relative_path", 1, OPENED),
    ("submodule_clone.rs", "undo", 8, SHOWN),
    ("submodule_config.rs", "read", 2, "`not_text` says so, and `refuse_what_is_not_text` refuses it by name"),
    (
        "submodule_details.rs",
        "find_superproject",
        3,
        "compared with names of an index and shown; nothing is opened by it",
    ),
    ("submodule_details.rs", "read_head", 1, SHOWN),
    ("submodule_folder.rs", "refuse_unless_new", 1, SHOWN),
    (
        "submodule_native.rs",
        "index_links",
        1,
        "`raw_path` keeps the bytes, and `refuse_what_is_not_text` refuses it by name",
    ),
    ("submodule_native.rs", "named", 1, SHOWN),
    ("submodule_unfinished.rs", "clear_pointer", 1, ASCII),
    ("submodule_unfinished.rs", "sweep_stages", 1, ASCII),
    ("native_write/state_files.rs", "retried", 1, TEXT),
    ("native_write/state_files.rs", "sequencer_folder", 1, SHOWN),
    ("submodule_native.rs", "open_submodule", 3, SHOWN),
    (
        "submodule_native.rs",
        "refuse_what_needs_files",
        1,
        "`raw_path` keeps the bytes, and `refuse_what_is_not_text` refuses it by name",
    ),
    ("submodule_native.rs", "resolve_relative", 1, OPENED),
    (
        "submodule_remove.rs",
        "native_remove_submodule",
        2,
        "a path that is not text is only looked for to refuse it by name; shown",
    ),
    (
        "submodule_remove.rs",
        "refuse_foreign_repositories",
        2,
        "compared with the spellings of `.git`; the folder is shown",
    ),
    ("submodule_remove.rs", "left_aside", 1, SHOWN),
    ("submodule_remove.rs", "undo_after", 3, SHOWN),
    ("submodule_update.rs", "add_submodule", 1, SHOWN),
    ("submodules.rs", "sets_submodule_ignore", 1, ASCII),
    ("tracked.rs", "run_tracked_command", 1, SHOWN),
    ("unpushed.rs", "list_unpushed_commits_cancellable_once", 1, OPENED),
    ("written.rs", "close", 1, "the name of a point where a test makes it fail"),
];

const SETTINGS: &[Place] = &[
    ("config_context.rs", "git_for_windows_roots", 1, WINDOWS),
    ("ignored_submodules.rs", "general", 1, ERROR),
    ("inventory.rs", "read_worktrees", 2, KEYWORD),
    ("lib.rs", "config_context", 1, "a variable that is not text is named, and nothing is read then"),
    ("lib.rs", "variable", 1, "its callers are judged one by one; `variable_os` tells the two apart"),
    ("lib.rs", "variable_os", 1, "the bytes of the process's variable come after it"),
    ("locations.rs", "cache_key", 1, COMMAND),
    ("locations.rs", "cache_path", 1, COMMAND),
    ("locations.rs", "predicted", 2, COMMAND),
    ("locations.rs", "variable", 1, COMMAND),
    ("native.rs", "collect_changes", 1, KEYWORD),
    (
        "native.rs",
        "command_attribute_files",
        1,
        "the command route; for the built-in engine `config_context` refuses a variable that is not text",
    ),
    ("native.rs", "config_bool", 1, KEYWORD),
    ("native.rs", "config_has", 1, PRESENCE),
    ("native.rs", "env", 1, WINDOWS),
    ("native.rs", "stat_rules", 1, KEYWORD),
    ("native_attributes.rs", "foreign_files", 1, "the path keeps its bytes"),
    ("native_attributes.rs", "named_file", 1, BYTES),
    ("native_attributes.rs", "new", 2, PRESENCE),
    ("native_convert.rs", "on_a_system_with", 1, BYTES),
    ("native_ignore.rs", "new", 1, KEYWORD),
    ("native_ignore.rs", "of", 1, KEYWORD),
    ("native_open.rs", "own_worktree_value", 3, "a value that is not text is declined, like one without a value"),
    ("native_open.rs", "linked_worktree_is_bare_for_git", 1, KEYWORD),
    ("native_open.rs", "worktree_config_extension", 1, KEYWORD),
    ("native_patch.rs", "abbrev_setting", 2, BYTES),
    ("native_patch.rs", "diff_options", 2, KEYWORD),
    ("native_patch.rs", "prepare", 2, ERROR),
    ("native_patch.rs", "try_export_patch", 1, KEYWORD),
    ("native_patch.rs", "working_mode", 1, KEYWORD),
    (
        "native_picks.rs",
        "line_staging_blocker",
        1,
        "open LOW, core: a textconv command that is not text does not stop line staging",
    ),
    ("native_picks.rs", "merge_values", 1, "open LOW, core: the first merge value is passed over"),
    ("native_picks.rs", "upstream", 1, "open LOW, core: a remote whose name is not text: no upstream"),
    ("native_stash_apply.rs", "log_index_reset", 1, KEYWORD),
    ("native_stash_push.rs", "push", 1, KEYWORD),
    ("native_worktree_remove.rs", "remove_clean", 1, KEYWORD),
    ("native_worktrees.rs", "add", 1, KEYWORD),
    ("native_worktrees.rs", "context", 1, KEYWORD),
    ("native_write/branches.rs", "finish_interrupted_rename", 1, KEYWORD),
    ("native_write/branches.rs", "rename_branch", 1, KEYWORD),
    (
        "native_write/branches.rs",
        "resolve_target",
        2,
        "a preferred remote that is not text leaves the name ambiguous, which is refused",
    ),
    ("native_write/commit.rs", "check_cleanup_value", 1, KEYWORD),
    ("native_write/commit.rs", "cleanup_mode", 1, KEYWORD),
    ("native_write/commit.rs", "commit_cleaning", 1, KEYWORD),
    ("native_write/config.rs", "target", 1, "`config_context` has refused a variable that is not text"),
    ("native_write/guards.rs", "main_is_bare", 1, KEYWORD),
    ("native_write/guards.rs", "unsupported_commit_setting", 1, ERROR),
    (
        "native_write/guards.rs",
        "unsupported_text_setting_of",
        2,
        "open LOW, writer: a commit.cleanup that is not text is not refused",
    ),
    ("native_write/hooks.rs", "configured_folder", 1, NAMED),
    ("native_write/hooks.rs", "locate", 1, WINDOWS),
    ("native_write/hooks.rs", "shell_available", 1, WINDOWS),
    ("native_write/identity.rs", "part", 1, NAMED),
    ("native_write/identity.rs", "refuse_unreadable_date", 1, NAMED),
    ("native_write/identity.rs", "setting", 2, NAMED),
    ("native_write/identity.rs", "signature", 1, NAMED),
    ("native_write/index_txn.rs", "from", 2, KEYWORD),
    ("native_write/integrate.rs", "merge_branch_run", 1, KEYWORD),
    (
        "native_write/merge_compute.rs",
        "as_libgit2_reads",
        1,
        "the rename limits: what is no number counts as not set, as for libgit2",
    ),
    ("native_write/merge_compute.rs", "configured", 1, OWN),
    (
        "native_write/merge_compute.rs",
        "of_merges",
        2,
        "a value that is not text becomes an unknown word, which is refused",
    ),
    ("native_write/merge_compute.rs", "refuse_case_collisions", 1, KEYWORD),
    ("native_write/merge_compute.rs", "refuse_changed_case_collisions", 1, KEYWORD),
    ("native_write/merge_compute.rs", "scan_attributes", 1, BYTES),
    ("native_write/signing.rs", "of", 2, "Windows only, or the home folder: without it a path with `~` is refused"),
    ("native_write/path_removal.rs", "relative_deletes", 1, OWN),
    ("native_write/pick.rs", "open", 1, KEYWORD),
    ("native_write/pick.rs", "started_with", 1, "a value that is not text is refused by the file's name"),
    ("native_write/pick.rs", "step", 2, KEYWORD),
    ("native_write/staging.rs", "advice_setting", 1, KEYWORD),
    (
        "native_write/staging.rs",
        "blocker_in",
        1,
        "open LOW, writer: a textconv command that is not text does not stop line staging",
    ),
    ("native_write/worktree_guard.rs", "prelook_at", 1, OWN),
    ("native_write/worktree_guard.rs", "too_long", 1, KEYWORD),
    ("network_conn.rs", "known_hosts_files", 1, WINDOWS),
    ("network_conn.rs", "way_of_ssh", 1, WINDOWS),
    ("network_native.rs", "decide_pull", 2, KEYWORD),
    ("network_native.rs", "fetch_named", 2, KEYWORD),
    ("network_native.rs", "fetch_refspecs", 1, NAMED),
    ("network_packed.rs", "ignores_case", 1, KEYWORD),
    ("network_policy/authorities.rs", "check", 1, WINDOWS),
    ("network_pull.rs", "refuse_before_fetch", 1, KEYWORD),
    ("network_pull.rs", "refuse_cherry_pick", 1, KEYWORD),
    ("network_refs.rs", "account_ident", 1, "`check_committer` refuses it by its name first"),
    ("network_refs.rs", "committer", 2, "`check_committer` refuses it by its name first"),
    ("network_refs.rs", "follow_remote_head", 1, KEYWORD),
    (
        "network_ssh.rs",
        "local_host_name",
        2,
        "a host name is ASCII; without one a Match rule that asks for it does not apply",
    ),
    ("network_ssh_choice.rs", "for_the_shell", 1, WINDOWS),
    ("network_ssh_program.rs", "find", 1, WINDOWS),
    ("object_id.rs", "extension_in", 3, ERROR),
    ("other_repository.rs", "format_of_source", 1, "only \"not found\" is not set; any other error gives no answer"),
    ("process.rs", "variable_in", 1, COMMAND),
    ("ref_store/head.rs", "take", 1, KEYWORD),
    ("ref_store/refs.rs", "packed_timeout", 1, KEYWORD),
    ("speed_up.rs", "read_native_refresh", 1, KEYWORD),
    (
        "ssh_askpass.rs",
        "answer_ssh_question",
        1,
        "the token is the app's own hexadecimal text; any other is not repeated, and the helper counts as one that does not start",
    ),
    (
        "ssh_askpass.rs",
        "ask",
        2,
        "the token is the app's own hexadecimal text, the hint a word of OpenSSH's; any other token or hint gets no answer",
    ),
    ("stamp.rs", "read_stamp", 7, "a fingerprint, no setting"),
    ("submodule_native.rs", "native_update_remote", 1, "`refuse_what_is_not_text` refuses it by name first"),
    ("submodule_native.rs", "strategy_of", 1, "`refuse_what_is_not_text` refuses it by name first"),
    ("submodule_native.rs", "update_one", 1, "`refuse_what_is_not_text` refuses it by name first"),
    (
        "submodules.rs",
        "can_leave_submodule_content",
        3,
        "the command route; for the built-in engine `config_context` refuses a variable that is not text",
    ),
];

/// Settings that check, protect or refuse. Read by words of one's own, a spelling that Git counts as "on" (no value, `2`)
/// switches the check off without a word. They are read by [`READS_AS_GIT`], or listed in [`PROTECTIONS`].
const PROTECTING: &[&str] = &[
    "commit.gpgsign",
    "core.hookspath",
    "core.protecthfs",
    "core.protectntfs",
    "core.safecrlf",
    "fetch.fsckobjects",
    "gpg.mintrustlevel",
    "http.pinnedpubkey",
    "http.sslverify",
    "http.sslversion",
    "lfs.locksverify",
    "locksverify",
    "merge.verifysignatures",
    "pinnedpubkey",
    "protocol.allow",
    "push.gpgsign",
    "push.recursesubmodules",
    "rerere.enabled",
    "sslverify",
    "sslversion",
    "submodule.recurse",
    "transfer.credentialsinurl",
    "transfer.fsckobjects",
];

/// `config_value`'s own functions, and those that go through them.
const READS_AS_GIT: &[&str] = &["flag_or_word", "http_settings", "is_on", "lfs_settings"];

const SAID: &str = "named in a refusal";
const LFSCONFIG: &str = "in `.lfsconfig`, which git-lfs reads in its own way";

const PROTECTIONS: &[Place] = &[
    ("lfs/settings.rs", "may_verify_locks", 1, LFSCONFIG),
    ("lfs/settings.rs", "verifies_locks", 1, LFSCONFIG),
    ("native_write/guards.rs", "unsupported_commit_setting", 2, "what git2 can't read is refused by name"),
    ("native_write/hooks.rs", "configured_folder", 1, NAMED),
    (
        "native_write/signing.rs",
        "prepare",
        2,
        "every line is read by `any_of`, and one that Git does not know is refused",
    ),
    ("network_policy.rs", "check_protocol_allowed_as", 1, SAID),
    ("network_policy.rs", "check_transfer_settings", 2, SAID),
    ("network_policy.rs", "submodule_recurse_counts", 1, "a name for the reader, two lines below"),
    ("network_policy/protections.rs", "check_passwords", 1, "a name for the reader, below"),
    ("network_policy/protections.rs", "check_signed_push", 1, "a name for the reader, below"),
    ("network_policy/receive.rs", "read", 1, "a name for the message; its values are read as Git reads them, above"),
    ("revisions.rs", "squash_commits_with", 1, COMMAND),
];

const OURS: &str = "a file this engine writes, as text; one that cannot be read is as one that is not ours";
const IDS: &str = "holds ids, numbers or ASCII words; anything else is no valid file, as for Git";

const FILES: &[Place] = &[
    ("commit_graph.rs", "open", 1, IDS),
    ("config_context.rs", "include_directory", 1, OURS),
    (
        "held_file.rs",
        "files_of_tables",
        1,
        "a list that cannot be read is in the answer itself, and is asked whether it is held",
    ),
    ("held_file.rs", "read_to_string", 1, "gives the error to its callers, which are judged here themselves"),
    ("layout.rs", "locate", 2, "None: not found here; nothing in the app asks it"),
    ("lfs/owner.rs", "system", 1, "nothing is known of the owner then, and its files stay for a day"),
    ("locations.rs", "read_cache", 1, COMMAND),
    ("locations.rs", "write_cache", 1, COMMAND),
    ("native_patch.rs", "try_blob_side", 1, "the read is refused by name"),
    ("native_worktree_remove.rs", "marker_is_current", 1, OURS),
    ("native_worktree_remove.rs", "marker_matches_gone", 1, OURS),
    ("submodule_unfinished.rs", "holds_left", 1, OURS),
    (
        "native_worktree_remove.rs",
        "marker_matches_missing_folder",
        1,
        "no marker of ours then: the removal is not taken for a pending one",
    ),
    (
        "native_write/branches.rs",
        "finish_interrupted_rename",
        1,
        "compared with a name that is text, which one that is not never is",
    ),
    (
        "native_write/branches.rs",
        "interrupted_rename",
        1,
        "compared with a name that is text, which one that is not never is",
    ),
    ("native_write/branches.rs", "leave_branch_state", 1, IDS),
    ("native_write/half_made.rs", "record_of", 1, "as without a record: the person is asked who makes it"),
    ("native_write/lock_owner.rs", "local_stable_volume", 1, "no: a lock is then not taken over"),
    ("native_write/lock_owner.rs", "lock_is_owners", 1, OURS),
    (
        "native_write/lock_owner.rs",
        "process_start",
        1,
        "open LOW, writer: a process whose name is not text has no start time",
    ),
    ("native_write/lock_owner.rs", "read_owner", 1, OURS),
    ("native_write/worktree_writer.rs", "load", 1, OURS),
    ("native_write/worktree_writer.rs", "record_temps", 1, OURS),
    ("network_ssh.rs", "key_needs_passphrase", 1, IDS),
    ("network_stage.rs", "marker_state", 1, "a marker that cannot be read counts as held"),
    ("ref_store/head.rs", "content", 1, "equal to no HEAD that was expected: the write stops"),
    ("ref_store/refs.rs", "delete_ref", 1, ERROR),
    ("ref_store/refs.rs", "lock", 1, ERROR),
    ("repository.rs", "worktree_entry_directory", 1, COMMAND),
    (
        "speed_up.rs",
        "network_mount_of",
        1,
        "open LOW, core: a mount point that is not text, and no drive is a network drive",
    ),
];

/// The one file that reads settings with git2's functions.
const SETTINGS_READER: &str = "config_value.rs";

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Lossy,
    Setting,
    File,
    /// A setting's value is taken out of its entry.
    Value,
    /// The entry is asked whether it has one.
    Asked,
    /// The name of a setting that protects, given to anything but the reader or a message.
    Protection,
}

#[test]
fn every_lossy_conversion_has_been_judged() {
    judge(Shape::Lossy, LOSSY, "lossy text conversions");
}

#[test]
fn every_setting_is_read_through_the_reader_or_judged() {
    judge(Shape::Setting, SETTINGS, "settings and variables read outside config_value.rs");
}

#[test]
fn every_setting_that_protects_is_read_as_git_reads_it_or_judged() {
    judge(Shape::Protection, PROTECTIONS, "settings that protect, named outside the reader");
}

#[test]
fn every_file_read_as_text_tells_unreadable_from_missing_or_is_judged() {
    judge(Shape::File, FILES, "files read as text whose error is dropped");
}

fn judge(shape: Shape, list: &[Place], what: &str) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source, &mut files);
    assert!(files.len() > 50, "the sources were not found in {}", source.display());
    let mut found: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for file in &files {
        let name = file.strip_prefix(&source).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("_tests.rs") || (shape == Shape::Setting && name == SETTINGS_READER) {
            continue;
        }
        for (line, function) in places(&std::fs::read_to_string(file).unwrap(), shape) {
            found.entry((name.clone(), function)).or_default().push(line);
        }
    }
    let open: Vec<&Place> = list.iter().filter(|place| place.3.starts_with("open")).collect();
    println!("{what}: {} open places in {} functions", open.iter().map(|place| place.2).sum::<usize>(), open.len());
    for severity in SEVERITIES {
        let of_it: Vec<_> = open.iter().filter(|place| place.3.starts_with(&format!("open {severity}, "))).collect();
        println!("  {severity}: {} in {}", of_it.iter().map(|place| place.2).sum::<usize>(), of_it.len());
    }
    let wrong = compare(found, list);
    assert!(wrong.is_empty(), "{what} and the list in tests/lossy_text_lint.rs differ:\n{}", wrong.join("\n"));
}

const SEVERITIES: [&str; 3] = ["HIGH", "MEDIUM", "LOW"];

/// What the sources have and the list does not, and the other way round.
fn compare(mut found: BTreeMap<(String, String), Vec<usize>>, list: &[Place]) -> Vec<String> {
    let mut wrong = Vec::new();
    for (file, function, count, reason) in list {
        let rated = SEVERITIES.iter().any(|severity| reason.starts_with(&format!("open {severity}, ")));
        if reason.trim().is_empty() || (reason.starts_with("open") && !rated) {
            wrong.push(format!(
                "src/{file}: `{function}` needs a reason, or \"open <severity>, <lane>: what goes wrong\""
            ));
        }
        let lines = found.remove(&(file.to_string(), function.to_string())).unwrap_or_default();
        if lines.len() > *count {
            wrong.push(format!(
                "src/{file}: `{function}` has {} (lines {lines:?}), {count} judged: judge the new one",
                lines.len()
            ));
        } else if lines.len() < *count {
            wrong.push(format!(
                "src/{file}: `{function}` has {}, {count} listed: lower the number or take it off the list",
                lines.len()
            ));
        }
    }
    for ((file, function), lines) in found {
        wrong.push(format!("src/{file}: `{function}` (lines {lines:?}) is not judged yet"));
    }
    wrong
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// A bracket that is open: the call it belongs to, and the function whose body it begins.
struct Open {
    brace: bool,
    call: String,
    function: Option<String>,
}

/// Whether the word at `at` is a place of this shape; `rest` begins with the word, `before` ends in front of it.
fn is_place(shape: Shape, before: &str, word: &str, rest: &str) -> bool {
    let after = &rest[word.len()..];
    match shape {
        // `value()` is a name other types use too: it counts in a file that reads configuration entries.
        Shape::Value => {
            let entries = ["ConfigEntry", "multivar(", "get_entry(", "entries(None)", "entries(Some("];
            before.ends_with('.')
                && after.starts_with("()")
                && (word == "value_bytes"
                    || word == "value" && entries.iter().any(|sign| before.contains(sign) || rest.contains(sign)))
        }
        Shape::Asked => word == "has_value",
        Shape::Protection => false, // (a name between quotation marks: see `places`)
        Shape::File => READERS.contains(&word) && after.starts_with('(') && !goes_to_the_caller(after),
        Shape::Lossy => CONVERSIONS.contains(&word) && (word != "display" || after.starts_with('(')),
        Shape::Setting => {
            if word == "var" {
                return before.ends_with("env::") && after.starts_with('(');
            }
            (before.ends_with('.') || before.ends_with("Config::"))
                && match word {
                    "get_string" | "get_str" | "get_bool" | "get_i32" | "get_i64" | "get_entry" | "variable" => {
                        after.starts_with('(')
                    }
                    "value" | "fetch_refspecs" | "push_refspecs" => after.starts_with("()"),
                    // an index and a tree have a `get_path` too, which takes a `Path`
                    "get_path" => after.strip_prefix('(').is_some_and(|argument| {
                        let argument = argument.trim_start().trim_start_matches('&');
                        ["\"", "format!", "key"].iter().any(|text| argument.starts_with(text))
                    }),
                    _ => false,
                }
        }
    }
}

/// Whether the error of the call whose brackets `rest` begins with is passed on: `?` or `.map_err(` behind them.
fn goes_to_the_caller(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    let (mut at, mut depth) = (0, 0);
    while at < bytes.len() {
        if let Some(length) = comment(&rest[at..]).or_else(|| literal(&rest[at..])) {
            at += length;
            continue;
        }
        match bytes[at] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        at += 1;
        if depth == 0 {
            let behind = rest[at..].trim_start();
            return behind.starts_with('?') || behind.starts_with(".map_err(");
        }
    }
    false
}

/// git2's `ConfigEntry::value` and `value_bytes` panic for a setting written without a value, which Git allows for any
/// name. A function that calls one of them asks `has_value` too, in every crate's sources.
#[test]
fn no_value_of_a_setting_is_read_before_it_is_known_to_be_there() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for member in std::fs::read_dir(crates).unwrap().map(|entry| entry.unwrap().path().join("src")) {
        if member.is_dir() {
            rust_files(&member, &mut files);
        }
    }
    let mut read = 0;
    let mut unasked = Vec::new();
    for file in &files {
        let name = file.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/");
        if name.ends_with("_tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(file).unwrap();
        let asked: Vec<String> = places(&text, Shape::Asked).into_iter().map(|(_, function)| function).collect();
        for (line, function) in places(&text, Shape::Value) {
            read += 1;
            if !asked.contains(&function) {
                unasked.push(format!("{name}:{line}: `{function}` reads a value without has_value()"));
            }
        }
    }
    assert!(read > 10, "the reads of values were not found");
    assert!(unasked.is_empty(), "{}", unasked.join("\n"));
}

/// The places of one file, as line and function; lossy conversions inside messages are left out. A small reader of
/// Rust's brackets, strings and comments: it does not depend on where the lines are broken.
fn places(text: &str, shape: Shape) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let word_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let mut found = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    let mut path = String::new(); // the path before the place: `log::debug`
    let mut last = String::new(); // the word before the place
    let mut function: Option<String> = None; // named, its body has not begun
    let mut test_item = false; // after `#[cfg(test)]`, before the item's body
    let mut test_body: Option<usize> = None; // the brackets that were open before that body
    let mut at = 0;
    while at < bytes.len() {
        let rest = &text[at..];
        if let Some(length) = comment(rest).or_else(|| literal(rest)) {
            if shape == Shape::Protection
                && test_body.is_none()
                && PROTECTING.contains(&rest[..length].trim_matches('"').to_ascii_lowercase().as_str())
                && !open.iter().rev().take_while(|open| !open.brace).any(|open| {
                    let name = open.call.rsplit("::").next().unwrap_or_default();
                    open.call.contains("config_value::") || READS_AS_GIT.contains(&name) || MESSAGES.contains(&name)
                })
            {
                let inside = open.iter().rev().find_map(|open| open.function.clone());
                found.push((text[..at].matches('\n').count() + 1, inside.unwrap_or_default()));
            }
            at += length;
            path.clear();
            last.clear();
            continue;
        }
        let byte = bytes[at];
        if word_byte(byte) {
            let length = rest.bytes().take_while(|byte| word_byte(*byte)).count();
            let word = &rest[..length];
            if last == "fn" {
                function = Some(word.to_string());
            } else if test_body.is_none()
                && is_place(shape, &text[..at], word, rest)
                && !(shape == Shape::Lossy && open.iter().any(|open| MESSAGES.contains(&open.call.as_str())))
            {
                let line = text[..at].matches('\n').count() + 1;
                let inside = open.iter().rev().find_map(|open| open.function.clone());
                found.push((line, inside.unwrap_or_default()));
            }
            if !path.ends_with("::") {
                path.clear();
            }
            path.push_str(word);
            last = word.to_string();
            at += length;
            continue;
        }
        if rest.starts_with("#[cfg(test)]") {
            test_item = true;
            at += "#[cfg(test)]".len();
            continue;
        }
        if rest.starts_with("::") {
            path.push_str("::");
            at += 2;
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => {
                if byte == b'{' && std::mem::take(&mut test_item) && test_body.is_none() {
                    test_body = Some(open.len());
                }
                let begins = if byte == b'{' { function.take() } else { None };
                let call = if byte == b'{' { String::new() } else { path.clone() };
                open.push(Open { brace: byte == b'{', call, function: begins });
            }
            b')' | b']' | b'}' => {
                open.pop();
                if test_body == Some(open.len()) {
                    test_body = None;
                }
            }
            b';' if open.last().is_none_or(|open| open.brace) => {
                // a function without a body, or an item on one line
                function = None;
                test_item = false;
            }
            _ => {}
        }
        // `name!(` is a call too
        if byte != b'!' && !byte.is_ascii_whitespace() {
            path.clear();
            last.clear();
        }
        at += rest.chars().next().map_or(1, char::len_utf8);
    }
    assert!(open.is_empty(), "the brackets were not read well");
    found
}

/// The length of the comment `rest` begins with.
fn comment(rest: &str) -> Option<usize> {
    if rest.starts_with("//") {
        return Some(rest.find('\n').unwrap_or(rest.len()));
    }
    rest.starts_with("/*").then(|| rest.find("*/").map_or(rest.len(), |end| end + 2))
}

/// The length of the string or character `rest` begins with (a lifetime is only its quotation mark).
fn literal(rest: &str) -> Option<usize> {
    let quoted = |from: usize, quote: char| {
        let mut escaped = false;
        for (at, character) in rest[from..].char_indices() {
            match character {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                _ if character == quote => return Some(from + at + 1),
                _ => {}
            }
        }
        Some(rest.len())
    };
    let plain = rest.strip_prefix('b').unwrap_or(rest);
    let prefix = rest.len() - plain.len();
    if plain.starts_with('"') {
        return quoted(prefix + 1, '"');
    }
    if let Some(raw) = plain.strip_prefix('r') {
        let hashes = raw.bytes().take_while(|byte| *byte == b'#').count();
        if raw[hashes..].starts_with('"') {
            let begin = prefix + 1 + hashes + 1;
            let end = format!("\"{}", "#".repeat(hashes));
            return Some(rest[begin..].find(&end).map_or(rest.len(), |at| begin + at + end.len()));
        }
    }
    if let Some(after) = plain.strip_prefix('\'') {
        let mut characters = after.chars();
        let first = characters.next()?;
        return if first == '\\' || characters.next() == Some('\'') {
            quoted(prefix + 1, '\'')
        } else {
            Some(prefix + 1)
        };
    }
    None
}

/// The lint itself: what it must find and what it must leave alone.
#[test]
fn the_lint_finds_each_kind_of_place() {
    let value = "fn a(entry: &ConfigEntry) { let v = entry.value_bytes(); let t = entry.value(); }";
    assert_eq!(places(value, Shape::Value).len(), 2);
    assert_eq!(places("fn a(stamp: Stamp) { stamp.value(); }", Shape::Value), Vec::new());
    assert_eq!(places("fn a(e: &ConfigEntry) { if e.has_value() { } }", Shape::Asked).len(), 1);
    for (body, count) in [
        (r#"if setting(&c, "merge.verifysignatures").is_some_and(|v| is_true(&v)) { }"#, 1),
        (r#"c.get_bool("commit.gpgSign").unwrap_or(false)"#, 1),
        (r#"const KEY: &str = "http.sslVerify"; for key in ["core.protectNTFS"] { }"#, 2),
        (r#"config_value::flag(&c, "submodule.recurse").refused()?"#, 0),
        (r#"config_value::any_of(&c, &[MORE, "submodule.recurse"])?; is_on(&c, "merge.verifysignatures", OP)?"#, 0),
        (r#"refused(OP, "merge.verifysignatures".to_string()); // "commit.gpgsign""#, 0),
        (r#"c.get_bool("merge.stat")"#, 0),
    ] {
        assert_eq!(places(&format!("fn a() {{ {body}\n}}"), Shape::Protection).len(), count, "{body}");
    }
    for bad in [
        "fn a() { let name = String::from_utf8_lossy(&bytes); }",
        "fn a() { let name = path.to_string_lossy(); }",
        "fn a() { let lock = format!(\"{}.lock\", path.display()); }",
        "fn a() { names.map(OsStr::to_string_lossy); }",
        "fn a() {\n    let name = path\n        .to_string_lossy();\n}",
        "fn a() { check(path.to_string_lossy()).map_err(|e| git_error(e.to_string(), 1))?; }",
        "fn a() { if x { return Err(git_error(\"no\", 1)); } let name = path.to_string_lossy(); }",
        "fn a() { let quote = '\"'; let name = path.to_string_lossy(); let other = '\"'; }",
        "fn a<'x>(b: &'x str) { let c = '\\''; let name = path.to_string_lossy(); }",
        "fn a() { let raw = r#\"a \" b\"#; let name = path.to_string_lossy(); }",
        "fn a(b: [u8; 4]) { let name = path.to_string_lossy(); }",
        "#[cfg(test)]\nmod tests { fn b() { x.to_string_lossy(); } }\nfn a() { x.to_string_lossy(); }",
        "#[cfg(test)]\nuse x;\nfn a() { x.to_string_lossy(); }",
    ] {
        let found = places(bad, Shape::Lossy);
        assert_eq!(found.len(), 1, "{bad}");
        assert_eq!(found[0].1, "a", "{bad}");
    }
    for good in [
        "fn a() { let name = std::str::from_utf8(&bytes)?; }",
        "// path.to_string_lossy()\n/* path.display() */",
        "fn a() { let text = \"to_string_lossy\"; }",
        "fn a() { return Err(git_error(format!(\"{} is gone\", path.display()), 128)); }",
        "fn a() { log::debug!(\"{}\", path.display()); }",
        "fn a() { x.map_err(|e| Decline::new(format!(\"{}: {e}\", file.display())))?; }",
        "fn display(git: &Git) { }",
        "#[cfg(test)]\nmod tests { fn b() { x.to_string_lossy(); } }",
        "#[cfg(test)]\npub(crate) fn b() { x.to_string_lossy(); }",
    ] {
        assert_eq!(places(good, Shape::Lossy), Vec::new(), "{good}");
    }
    for bad in [
        "fn a() { let v = config.get_string(key).ok(); }",
        "fn a() { let Ok(v) = config\n    .get_string(\n key) else { return }; }",
        "fn a() { config.get_path(\"core.hookspath\").ok(); }",
        "fn a() { if let Ok(value) = entry.value() { } }",
        "fn a() { if config.get_bool(key).unwrap_or(false) { } }",
        "fn a() { git.variable(name).is_some_and(|value| !value.is_empty()); }",
        "fn a() { std::env::var(key).ok(); }",
        "fn a() { config.and_then(|c| git2::Config::get_string(c, key).ok()); }",
        "fn a() { return Err(refused(config.get_string(key).unwrap_or_default())); }",
    ] {
        assert_eq!(places(bad, Shape::Setting).len(), 1, "{bad}");
    }
    for good in [
        "fn a() { let v = config_value::text(&config, key)?; }",
        "fn a() { index.get_path(Path::new(name), 0); }",
        "fn a() { std::env::var_os(key); }",
        "fn variable(git: &Git) { }",
        "// config.get_string(key).ok()",
    ] {
        assert_eq!(places(good, Shape::Setting), Vec::new(), "{good}");
    }
    for bad in [
        "fn a() { let text = std::fs::read_to_string(&path).ok()?; }",
        "fn a() { let Ok(text) = fs::read_to_string(path.join(\"a)\")) else { return }; }",
        "fn a() { let text = std::fs::read_to_string(path)\n    .unwrap_or_default(); }",
        "fn a() { if file.read_to_string(&mut text).is_err() { } }",
        "fn a() { match std::fs::read_to_string(path) { Ok(_) => {} Err(_) => {} } }",
        "fn a() { let head = crate::ref_store::head_text(git_dir).ok(); }",
    ] {
        assert_eq!(places(bad, Shape::File).len(), 1, "{bad}");
    }
    for good in [
        "fn a() { let text = std::fs::read_to_string(path.join(name(1)))?; }",
        "fn a() { let text = std::fs::read_to_string(path)\n    .map_err(|e| git_error(e, 1))?; }",
        "fn a() { let bytes = std::fs::read(path).ok()?; }",
        "fn head_text(path: &Path) { }",
    ] {
        assert_eq!(places(good, Shape::File), Vec::new(), "{good}");
    }
    let unrated: &[Place] = &[("a.rs", "a", 1, "open: soon")];
    let list: &[Place] = &[("a.rs", "a", 1, "shown")];
    let found = |function: &str, lines: &[usize]| {
        BTreeMap::from([(("a.rs".to_string(), function.to_string()), lines.to_vec())])
    };
    assert_eq!(compare(found("a", &[7]), list), Vec::<String>::new(), "the line does not matter");
    assert_eq!(compare(found("a", &[7, 9]), list).len(), 1, "a second one in a judged function");
    assert_eq!(compare(found("b", &[7]), list).len(), 2, "another function, and an entry that is out of date");
    assert_eq!(compare(found("a", &[7]), unrated).len(), 1, "an open place has a severity");
    assert_eq!(compare(BTreeMap::new(), list).len(), 1, "an entry that is out of date");
}
