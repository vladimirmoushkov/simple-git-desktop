# What the built-in engine refuses

State of `nogit/leftovers` with next22 c3115a86 (the signing rows; the LFS and sparse rows are their lanes' and may be older). Line numbers are of 1cf64847 (rows that did not change since).

How to read it:

- **Message**: most refusals say `Simple Git Desktop can't <action> yet: <reason>. Nothing was changed.` Network ones
  give the reason and `Nothing was sent.` The column quotes the reason, shortened.
- **BUILD004** (`v1.0.0-rc.1.build.4`) runs the Git program for its actions, so "works" means Git does it. All of
  that column was **read** (the tag's code), not run; nothing was run against that build. It needs Git installed.
- **How common** is a judgement, not a measurement.
- **Test**: a test that shows the refusal. Most also check that nothing changed; where only a name was matched, the
  test was not read line by line.
- **Allowed**: on the release list, PLAN.md section 6.6.
- Files are under `crates/sgd_core/src/`; tests under `crates/sgd_core/tests/` unless said otherwise.

## Everyday (for the people who use the feature)

The LFS rows were run with git-lfs 3.0.2 (`git lfs install --local`); an LFS lane owns this area now.

| Action | Condition | Reason shown | Where | BUILD004 | Why that common | Test | Allowed |
|---|---|---|---|---|---|---|---|
| Stage a changed file with another `filter` than Git LFS's or a `working-tree-encoding` (LFS files are staged since 2026-12-25); its unstaged diff | The file itself | "Git runs the “own” filter on x (a clean filter), which this engine does not do yet" | native_write/staging.rs:293, native_convert.rs:87 | works | LFS repositories | run: a probe with real git-lfs; native_staging `files_with_a_filter_or_an_encoding_are_refused_by_name` | no |
| Stash | A changed or new file with another filter than Git LFS's, or with a `working-tree-encoding`. (Git LFS files go into the stash since 2026-12-25) | "1 path has a filter or working-tree-encoding attribute (...), which is not applied here: x" | guards.rs, native_stash_large.rs | works | own filters | native_lfs_stash `what_is_not_followed_is_refused_by_name` | no |
| Switch, merge, fast-forward, cherry-pick, add worktree | They would **write** such a file | the same | guards.rs:612, 681, native_worktrees.rs:765 | works | LFS repositories | run: probe with real git-lfs (switch, fast-forward, cherry-pick) | no |
| Stash | A filter **not** named lfs whose file's stat data are settled or touched, although unchanged | "x could not be read (the filter "own" converts it, which only Git applies)" | stash path | works | own clean/smudge filters | run: probe with a `cat` filter | no |
| Stash | A `.gitattributes` is deleted in the same step, and its `ident` rule would take what stood in `$Id: … $` out of a changed file | "Your local changes to the following files would be overwritten by stash: x" (each file is named) | stash path, the check that nothing is lost | not looked at | rare | native_stash_push.rs, `a_deleted_attributes_file_is_read_as_git_reads_it` | no |

Run with real git-lfs 3.0.2 and **not** refused: status, stage, unstage and commit of other files, commit of an LFS file
that Git staged, stash of a plain change, switch, true merge and fast-forward that touch no LFS file (settled, racy
and touched time stamps).

## Sometimes

| Action | Condition | Reason shown | Where | BUILD004 | Why that common | Test | Allowed |
|---|---|---|---|---|---|---|---|
| Stash apply / pop (**being built**, merge agent) | The stash conflicts with the branch | "the stash conflicts with the files in x, and conflicts of a stash are not written into the files here" | native_stash_apply.rs:595 | works | ordinary work | native_stash_conflict_parity `a_stash_that_conflicts_is_refused_by_name_and_changes_nothing` (run) | no |
| Clone, fetch, pull, push over SSH with the person's `ssh` (`core.sshCommand`, `GIT_SSH*`, `ProxyJump`, `ProxyCommand` and the like work now) | The program asks a question (password, passphrase, unknown server), and it is an OpenSSH before 8.5 (on Windows 8.6), plink, or a program of unknown kind. Otherwise the app's dialogs ask | The operation fails and says what to do | network_ssh_program.rs | works where Git can ask | company networks | native_ssh_program (`a_question_nobody_can_answer_fails_and_sends_nothing`) | no |
| The same, and signing with an SSH key | The program asks a question, and the app is the Microsoft Store edition (nobody has tried yet whether ssh may start the app's helper there), or the app's file was removed or does not start any more | As above: ssh is kept from asking, so that it sends the server no empty password | ssh_askpass/proof.rs, sgd_app app.rs `question_helper` | works where Git can ask | Store edition; an update while the app runs | native_ssh_program `a_helper_that_does_not_start_is_not_given_to_ssh`; app.rs `the_store_edition_names_no_helper_for_the_questions_of_ssh` | no |
| Commit, squash, merge, cherry-pick signed with an SSH key | The key file has a passphrase, it is not in the SSH agent, no `SSH_ASKPASS` of the person's is set, and the app runs on Windows. Elsewhere the app's dialog asks | The commit fails with ssh-keygen's words; a merge or cherry-pick stays in progress | native_write/signing.rs | works where Git can ask | people who sign with SSH | native_signing, native_signing_passphrase (the dialog's side; not run on Windows) | no |
| Merge, cherry-pick, pull | A file was renamed on one side and edited on the other, with a conflict (also rename/delete, rename/rename, rename/add). Also **false**: a clean rename plus an unrelated content conflict is refused and names the unrelated file as moved (run; the merge agent has it) | "'x' was moved and conflicts, and that conflict cannot be shown here" | native_write/integrate.rs:127 | works | refactorings | none found | no |
| Merge, cherry-pick | A conflicting file is binary or partly binary | "'x' conflicts and is partly binary" | native_write/integrate.rs:178 | works | assets | none found by message | no |
| Merge, cherry-pick | `rerere.enabled` or `rerere.autoupdate`, or an `rr-cache` folder exists | "rerere.enabled is on, and Git would reuse recorded resolutions" | native_write/merge_state.rs:49 | works | experienced users; the folder stays after turning it off | t5d_state `settings_that_change_the_texts_are_refused_by_name` | no |
| Merge, cherry-pick | `merge.log`, `merge.autostash`, `merge.signoff`, `merge.verifySignatures`, `merge.branchDesc`, `merge.suppressDest`, `branch.x.mergeOptions` | "<key> is on" | native_write/merge_state.rs:60-90 | works | personal settings | same test | no |
| Merge, cherry-pick, pull | A file's merge is set to the user's own merge driver | "'x' is to be merged by a program of its own (the merge driver 'y'), which is not run here" | native_write/merge_compute.rs (merge driver) | works | lock files | native_merge_cases `a_file_a_custom_driver_merges_is_refused_and_no_other` | no |
| Pull | `merge.autostash`, `submodule.recurse`, `merge.verifySignatures` or other merge options (fetch done, merge not) | "<key> is on, so Git would ..., which this engine does not do" | network_pull.rs:227-245 | works | personal settings | native_pull `a_pull_with_merge_autostash_on_is_declined_by_name` | no |
| Push | `push.recurseSubmodules` or `submodule.recurse` | "... pushes or checks the submodules too" | network_policy.rs `submodule_recurse_counts` | works | submodule users | native_push_worktrees `a_push_for_which_git_pushes_the_submodules_is_refused_by_name` | no |
| Fetch, push over HTTPS | `http.sslVerify=false` or `GIT_SSL_NO_VERIFY` | "... turns certificate checks off ... refuses that setting" | network_policy.rs `check_remote` | works | company servers | native_transport `settings_that_cannot_be_honoured_are_refused_by_name_before_any_connection` | no |
| Fetch, push over HTTPS | A client certificate (`http.sslCert`, `sslKey`, environment) | "... does not support client certificates yet" | network_policy.rs `check_remote` | works | company servers | same test | no |
| Adding a worktree | Sparse checkout: `info/sparse-checkout` cannot be read, `index.sparse` is on, or `config.worktree` includes a file by a relative path | "info/sparse-checkout cannot be read", "index.sparse is on, and a sparse index is not written here", "includes the file '...' by a relative path" | native_worktree_setup.rs `TakenOver::read` | writes every file; makes a sparse index; the included settings no longer count | rare | native_sparse_writes `a_worktree_that_would_not_be_sparse_alike_is_refused_and_a_failed_one_leaves_nothing` | no |
| Adding or removing a submodule | Sparse checkout (`core.sparseCheckout`): **every** such write | "core.sparseCheckout is on in this repository, which is not supported here" | native_write/guards.rs:143 | works | monorepos | native_write checkout `sparse_checkout_is_refused_for_switch_and_reset` | no |
| Switch, merge, pick, their abort, pull, undo | Sparse checkout: a link stands in the place of a folder outside, and something behind it has the name of a left-out file | "the link '...' stands in the place of a folder outside the sparse checkout" | native_write/sparse_move.rs `refuse_names_behind_a_link` | works, and shows the file as deleted | rare | native_sparse_writes `an_undo_refuses_a_link_that_hides_a_left_out_file` | no |
| Merge, pick, applying a stash | Sparse checkout: a file outside is on the disk all the same, clean, and would come into conflict | "... it would be in conflict: Git would take the file away and leave the conflict without one" | native_write/sparse_move.rs `refuse_conflicts_without_a_file` | leaves the conflict without a file | rare | native_sparse_writes `generated_merges_end_as_gits_or_lose_nothing` | no |
| Stage | Sparse checkout: a file outside that is not in conflict, or a conflict there with a link in the place of its folder | Git's list of the paths left alone; "the link '...' stands in the place of a folder outside the sparse checkout" | native_write/staging.rs `Outside`, `behind_a_link` | refuses too | monorepos | native_staging `sparse`, native_sparse_writes `a_conflict_outside_marked_as_resolved_ends_as_gits_with_sparse` | no |
| Stash | Sparse checkout with `sparse.expectFilesOutsideOfPatterns`: a file inside is marked as left out and is there all the same | "'...' is marked as left out (skip-worktree), and it is there, so its changes would not be in the stash" | native_stash_push.rs `push` | writes HEAD's version over it | rare | native_sparse_writes `a_stash_that_would_write_over_an_unseen_file_is_refused` | no |
| Undo | Sparse checkout with `sparse.expectFilesOutsideOfPatterns`: a left-out file that the commit changed is on the disk | "... and Git does not undo that either" | native_write/rewrite.rs `SparseUndo::plan` | refuses too | rare | native_sparse_writes `an_undo_ends_as_gits` | no |
| Files of a commit (History, comparison) | `diff.orderFile`, `diff.ignoreSubmodules` or `submodule.x.ignore` in the configuration, or more renames than can be paired | "... a setting (diff.orderFile, diff.relative, a submodule ignore rule) that is not reproduced yet" | history.rs:134, native.rs:2865 | works | submodule users with ignore rules | native_commit_files_tree (orderFile, line 572) | orderFile yes; the others no |
| Unstaged diff | The file is intent-to-add (`git add -N`), assume-unchanged or skip-worktree | "the file is marked intent-to-add" | native_patch.rs:998, 1001 | works | some workflows | native_staging lines (intent-to-add) | no |
| Clone over the network | The server's repository is itself shallow (a clone of a shallow folder or `file://` source works) | libgit2's "invalid packet line"; nothing is left on the disk. Way round: clone from the full repository, or with Git | libgit2 (the list of first commits is not read) | works (the clone is shallow too) | shallow mirrors | native_shallow `a_clone_of_a_shallow_repository_is_shallow`, the http case (the writer lane's; https and SSH expected the same, not run) | stays refused for RC2 |

## Decisions, proof and cost

Decisions are those of `g1-decisions.md`; `network-decisions.md` is in no branch and was not read. "Run" means the
refusal was made to happen by this survey (on 89112344) and the repository was unchanged.

| Refusal | Decided | What it would take | Run |
|---|---|---|---|
| Filters and Git LFS | decision 5, "LFS support is a later project"; the LFS lane since 2026-12-23 | own LFS code: large; a first step (stash and stage through pointers): medium | yes |
| Stash conflicts | no decision found | being built (merge agent) | yes |
| SSH program's questions | the owner allows the person's `ssh` (2026-12-23) | being built | no |
| Rename conflicts | no decision found | only moved paths: small; showing layouts: medium | yes |
| Binary conflicts | no decision found | not sized | no (run showed Git-like handling of whole binary files) |
| `rerere`, `merge.log`, `merge.autostash` and other merge settings; also refuse fast-forwards and cherry-picks | no decision found | fast-forward: small (merge agent); the settings themselves: not sized | yes (rerere, rr-cache, merge.log, merge.autostash) |
| Own merge driver | no decision found (a program; not on the owner's list) | needs the owner | yes (test) |
| Sparse checkout | no decision found; a sparse lane since 2026-12-23 | large (staging inside the cone: medium) | yes (stash) |
| `push.recurseSubmodules` | no decision found | medium | yes |
| `sslVerify=false`, client certificates | decision 12, "for now" | `sslVerify=false`: small; client certificates: large | yes |
| Hooks on Windows without `sh` | decision 4 | not sized | no |
| Push to a local folder with hooks or a work tree | decision 13 | not sized | no |

Done since the first version of this table: `core.abbrev` with stash and `push.followTags` (both as Git, twin tests),
`core.sshCommand`/`ProxyJump`/`ProxyCommand` (ssh-program lane), signing at Commit and squash (signing lane).

## Rare

Decisions of these rows: none found, unless the row says otherwise. None of them was run by this survey; "Test" names the
test found.

| Action | Condition | Reason shown | Where | BUILD004 | Why rare | Test | Allowed |
|---|---|---|---|---|---|---|---|
| Cherry-pick without committing | Several commits while something is staged, or added with `git add -N` | "there are staged changes, and Skip or Abort after a conflict would throw them away with the commits' changes" | native_write/pick.rs `cherry_pick` | works, and Skip or Abort can lose the staged changes | special option | t5d_pick `several_commits_without_committing_are_staged_one_after_the_other` | yes (known difference) |
| Cherry-pick without committing | A root or merge commit is among several | the commit named | native_write/pick.rs `cherry_pick` | works (merge commit among several: not checked) | special option | t5d_pick `a_root_commit_among_several_is_declined_before_anything_is_picked` | no |
| Continue, skip | The cherry-pick was started in a terminal with an option not followed | "it was started with x, which is not followed here" | native_write/pick.rs:866 | works | terminal users | t5d_pick `an_option_that_is_not_done_here_stops_continue_and_skip_by_name` | no |
| Almost everything on a repository with SHA-256 names (**being built**) | Clone, fetch, push, merge, pick, squash, worktrees, submodules, remotes (stage, commit, undo, switch, branch create/delete and stash work) | "Simple Git Desktop can't do this in a repository with SHA-256 object names yet." (commands disabled) | write_guard.rs:65-80, 171 | works | few such repositories | sha256_write_guard, native_sha256_writes | no (must work after stream F) |
| Every write on a reftable repository (**being built**) | `extensions.refStorage=reftable` | "... Simple Git Desktop can only read it for now." | write_guard.rs:82 | works | new format | sha256_write_guard; sgd_workspace read_only | no (must work after stream F) |
| Many writes | `git replace` objects, or `info/grafts` | "... has replaced objects (git replace) ..." | write_guard.rs:84-170 | works | old or special repositories | sha256_write_guard | yes |
| Status-reading views, history | Replace refs or grafts | "the repository has replace refs or grafts, which libgit2 does not apply as Git does" | native.rs:991 | works | same | native_no_command_route | yes |
| Switch, merge, pull, cherry-pick | A file, or a folder of files, comes where a submodule's folder holds something | "this would put files where the submodule x is, and its folder is not empty, so what is in it would be deleted. Move the folder away and try again" | native_write/checkout_guards.rs `refuse_submodule_removal` | deletes the folder, uncommitted work included | submodule repositories | native_local_writes `a_file_in_the_place_of_a_submodule_with_files_is_refused` | no |
| Merge | Both sides moved a submodule | "both sides moved the submodule 'x'" | native_write/merge_compute.rs:1943 | refuses too in most cases (Git cannot merge diverged submodule commits); not checked | submodule repositories | none found | no |
| Merge | Both sides changed a symbolic link; a custom `conflict-marker-size`; `merge.renormalize` with conversion | the file named | integrate.rs:135, 184; merge_compute.rs:1674 | works | unusual | renormalize: native_merge_cases (not checked); others none found | no |
| Merge | Histories that were merged into each other before and now conflict; two names differing in capitals on a case-insensitive disk; more added and deleted files than the rename limit | "they were merged into each other before ..." | merge_compute.rs:2548, 2099, 2686 | works | unusual shapes | native_merge_bases `several_bases_of_one_date_are_as_git_or_refused`; native_merge_cases `a_case_clash_refuses_only_when_...`; rename limit none found | no |
| Commit and other writes with hooks | Windows without any `sh` (no Git for Windows) | "the x hook is active in this repository and needs `sh`, which was not found" | native_write/hooks.rs:233 | BUILD004 needs Git installed, so has it | the point of the new build is no Git | none found by message | no |
| Everything that runs hooks | A `hook.<name>` setting that stops Git at every hook: an event without a command, a hook with the name of an event, a key without a value | "hook.x.event is set, and hook.x.command is not, which stops Git too" | native_write/hooks.rs `Configured::read` | Git refuses too | a mistake | native_configured_hooks `a_hook_counts_when_git_runs_it_or_stops_on_it` | yes |
| Push to a local folder | The configuration names a receive hook for the target | "hook.x in the Git configuration is a pre-receive hook, which Git would run in ..." | network_policy.rs `check_local_push_target` | works | rare | native_configured_hooks `a_push_into_a_folder_whose_configuration_names_a_hook_is_refused` | no |
| Writes with hooks | `core.hooksPath` of a form not followed | "core.hooksPath cannot be followed as Git follows it" | native_write/hooks.rs:152 | works | unusual | native_unreadable_text `a_hooks_path_is_followed_as_git_follows_it_or_refused` | no |
| Commit, rewrite | `i18n.commitEncoding` not UTF-8; `commit.cleanup=scissors`; squash of a message that is not UTF-8 | the setting named | guards.rs:46-70, rewrite.rs:284 | works | old projects | native_unreadable_text (encoding) | no |
| Stash | A submodule added or removed; a nested repository among untracked files; assume-unchanged, skip-worktree, intent-to-add entries; multi-pack index near a length boundary | the thing named | native_stash_push.rs:185, 202, 274 | works | unusual states | native_stash_submodule `a_submodule_that_was_added_or_removed_is_not_stashed_and_nothing_changes` | no |
| Stash apply | Staged changes of files changed since; some untracked files already there; a submodule/file clash | the files named | native_stash_apply.rs:189, 362-390, 479 | partly (Git refuses some of these too); not checked | unusual states | native_stash_staged_state, native_stash_submodule | no |
| Add worktree | `extensions.worktreeConfig`, `worktree.useRelativePaths` | the setting named | native_worktrees.rs:497, 797 | works | unusual settings | native_worktree_add (same test as above) | no |
| Remove worktree | The folder is a link or junction | "Git would delete what it points to, and this engine does not" | native_worktree_remove.rs:136 | works (deletes the target) | unusual | native_worktree_remove (not checked) | no |
| New branch, new worktree, switch to a remote's branch | Two remotes' fetch rules write the reference it starts from | "more than one remote's fetch rules map ..., so what the new branch follows is not clear; nothing was changed" | native_write/new_branch.rs `copied_branch` | makes the branch without an upstream, and ends with an error | unusual settings | native_odd_remotes `a_new_worktree_counts_a_remote_whose_name_is_not_utf8` | yes |
| Create, rename branch | Names differ only in capitals on such a disk | explained | native_write/branches.rs:527, 970 | partly | unusual | not checked | no |
| Fetch | `fetch.fsckObjects` / `transfer.fsckObjects` | "... does not do that check yet, so it does not fetch" | network_policy.rs `check_transfer_settings` | works | security setups | native_fetch_differences (as above) | no |
| Fetch, pull, push, connection check | `remote.<name>.uploadpack` / `receivepack` names another program (not over HTTP, where Git ignores it too) | "... another program for the remote's side of the connection. Simple Git Desktop does not start it" | network_policy.rs `check_remote_side_program` | works (starts it) | servers with Git in an unusual folder | native_ssh_program `another_program_for_the_remote_side_is_refused_where_git_starts_it` | no |
| Pull | Detached HEAD, branch with no commit, another operation in progress, or the fetch would update a branch checked out elsewhere | explained | network_native.rs `decide_pull`, `guard_current_branch`; network_pull.rs `refuse_state` | partly (Git stops some); not checked | unusual states | native_pull `a_pull_in_the_middle_of_a_revert_is_declined_by_name` | no |
| Push | A remote with several push addresses | "Git pushes to all of them, which Simple Git Desktop does not do" | network_native.rs `push` | works | mirrors | network_native `a_remote_with_several_addresses_fetches_from_the_first_and_refuses_to_push` | no |
| Push to a local folder | The target has a working tree, receive hooks or `receive.*` settings | explained | network_policy.rs `check_local_push_target` | partly (Git refuses the checked-out branch) | local remotes | network_native `a_push_into_a_repository_that_would_run_something_is_refused` | no |
| SSH | Security key (FIDO) or SSH certificate, and no `ssh` is installed (with one, that `ssh` is used) | "... needs OpenSSH, and no ssh program was found" | network_conn.rs `only_openssh_can_use` | works | special keys | native_ssh_program (`a_key_only_openssh_can_use_starts_the_program`) | no |
| SSH | A control character in the user, host or port of the address, or a NUL anywhere in it | "the name of its server holds a line break or another control character", without repeating it | network_ssh_address.rs `check_characters` | works (hands it to ssh) | an address somebody else wrote (.gitmodules) | native_ssh_program `a_control_character_in_the_name_of_the_server_starts_nothing` | no |
| SSH with the person's `ssh` | A blank, a comma or a character for the shell (`"$&'();<>\\{}`, a backtick, a vertical bar) in the server's name, or one of those but the blank and the comma in the user | "the name of its server holds ;, which a current OpenSSH does not allow either" | network_ssh_address.rs `for_a_program` | hands it to ssh, which refuses it in current versions | none that work with a current OpenSSH | native_ssh_program `a_name_that_a_shell_could_act_on_starts_nothing` | no |
| SSH | `IdentityFile` with no matching agent key | explained | network_conn.rs | works | special keys | none found | no |
| Network | git:// proxy program, remote helper addresses, Kerberos proxy sign-in off Windows, `protocol.*.allow` | explained | network_policy/proxy.rs `check_git_proxy_program`; network_policy.rs `check_remote`, `check_protocol_allowed_as`; network_conn.rs `map_error` | works (protocol.allow: refuses too) | rare setups | native_proxy, network_native, native_challenges | no |
| Fetch, pull, push, clone, connection check | An address whose server can be read in two ways (http, https, git: `?`, `#`, `\` or a blank before the first slash, a `%` in the host name, a port above 65535; ssh: `host:x@other:y`) | "An address whose server can be read in two ways is refused; nothing was sent" | one_server.rs `check` | partly (Git takes `\` and `%`) | nearly none | native_one_server | no |
| SSH, built-in connection | A user, server or port that can't be written plainly for it (`h!x`, `a@b@h:x`, an IPv6 zone, a port that is no number up to 65535); a path with a control character, or that is not UTF-8 | "The built-in SSH connection can't take the user, the server or the port ..." with a hint at core.sshCommand | one_server.rs `check_built_in` | works, or ssh finds no such host | nearly none | network_conn.rs `the_built_in_ssh_connection_gets_a_plain_address` | no |
| Submodule update | `update=rebase/merge` or a command; `submodule.active`; wildcard paths; staged changes left in a removed submodule's repository | explained | submodule_native.rs:271, 484; submodule_clone.rs:552 | works | unusual settings | native_submodules `a_nested_submodule_that_would_be_rebased_is_declined_before_anything_moves` | no |
| Submodule add | `.gitmodules` is in conflict | ".gitmodules is in conflict, and adding a submodule would record it as resolved" | submodule_add.rs `refuse_without_gitmodules` | works, and records the conflict as resolved | rare | native_submodules `add_never_loses_the_sections_of_the_other_submodules` | no |
| Submodule remove, add | A nested repository inside; its `.git` is a folder; the folder already holds a repository | what to do is said | submodule_remove.rs:155, 417; submodule_add.rs:107 | partly: not checked | unusual layouts | native_submodule_remove `what_cannot_be_removed_is_refused_before_anything_changes` | no |
| Reading a repository | `includeIf "hasconfig:"` that applies; `GIT_*` variables; `core.worktree` elsewhere; a path that is not UTF-8 | explained | native.rs:580, config_context.rs:253, native_open.rs:293, 226 | works | special environments | config_context `include_if_hasconfig_is_declined_not_ignored`; native_core_worktree; native_names_not_text | `GIT_*` yes, others no |
| Save a remote | Legacy `remotes/` or `branches/` file; a config file that cannot be edited byte for byte (continued lines, `[a.b]` headers) | explained | native_remote_config.rs:51, 235 | works | old files | native_remote_save `what_it_cannot_read_the_way_git_does_is_refused_by_name` | legacy files yes; the config forms no |
| Status, comparison | Split index; a broken `.gitmodules`; a text file over the size limit; a lone carriage return; a side over `core.bigFileThreshold` shown as text | explained | native.rs:966, 3083; native_patch.rs:234, 262 | works (large files: not checked) | unusual | native_write index_features `split_index_is_refused_without_changes`; native_status_refusals `a_broken_gitmodules_is_named_by_the_refusal` | split index, `.gitmodules` yes; the text cases no |

## Not refusals, but missing against BUILD004

- Git's speed-ups (file monitor, untracked cache) are not offered or applied with the built-in engine.
- Credential helpers other than Git Credential Manager's store are not run (network_auth.rs:4): the person is asked
  to sign in instead.

## What this table does not cover

It was made from the refusal sites in the source (about 600), grouped by hand. Refusals for damaged data (a bad id in
the index, an unreadable object, a file held open by another program) are left out: Git stops there too. Submodule
sites 16 and 17 of the allowed list were not matched to a message. Rows marked "not checked" or "none found" are gaps in
this survey, not proof that no test exists.

## Ignored tests

No `#[ignore]` in the test trees says "not implemented" or "not yet". The ignores left are probes, speed measurements
and child processes started by another test. One comment is out of date: the head of
`native_stash_conflict_parity.rs` still says every test there is ignored as "not implemented natively yet"; none is.
