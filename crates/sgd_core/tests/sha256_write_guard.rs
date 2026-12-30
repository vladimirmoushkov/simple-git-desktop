//! No write of the engine reaches a repository with SHA-256 object names, one with its references in a reftable, or one with
//! objects that Git reads in the place of others, unless `write_guard` lists it as proven.
//!
//! 1. Every public method of `Git` is in one of the lists below, so a new one has to be put into one.
//! 2. Every write is called in a repository of each kind, with arguments that work in the same SHA-1 repository, and is
//!    refused by name with nothing changed, or is proven ([`PROVEN_WITH_SHA256`]) and works.
//! 3. Every read is called in both and changes nothing, so a write among the reads is found.

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "common/writes.rs"]
mod writes;

use common::run;
use formats::Kind;
use git_does::{Plain, Writes as _};
use sgd_core::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use writes::{
    Call, Row, Scene, absolute_remote, change, clean, dated, done, half_made, merging, moved_submodule, recorded,
    request, row, seen_pick, slashed, writes,
};

/// Makes a new repository, which is always SHA-1; a clone of a SHA-256 one is refused (`native_other_formats`).
const NEW_REPOSITORY: &[&str] =
    &["initialize", "clone_repository", "clone_repository_noticing", "clone_repository_with_progress"];

/// Has no repository: the program, sign-ins, settings of the `Git` value.
const NO_REPOSITORY: &[&str] = &[
    "find",
    "with_executable",
    "with_environment",
    "native",
    "is_native",
    "executable",
    "cli_attempts",
    "cli_attempts_total",
    "set_read_options",
    "read_options",
    "version",
    "last_route",
    "native_handles_opened",
    "processes_started",
    "locations",
    "comparison_children",
    "credential_manager_version",
    "list_github_accounts",
    "sign_in_to_github",
    "forget_github_account",
    "choose_sign_in",
    "finish_chosen_sign_in",
    "forget_former_sign_in",
    "set_network_timeouts",
    "set_server_work_limit",
    "set_credential_store",
    "set_session_credential",
    "clear_session_credentials",
    "approve_windows_sign_in",
    "forget_windows_sign_in",
    "approved_windows_sign_ins",
    "set_approved_windows_sign_ins",
    "forget_trusted_certificate",
    "set_trusted_certificate_fingerprints",
    "set_ssh_passphrase",
    "trust_certificate",
    "rejected_sign_ins",
    "forget_rejection",
    "save_sign_in",
    "forget_saved_sign_in",
    "trust_certificate_fingerprint",
    "can_save_sign_ins",
    "save_session_sign_in",
    "saved_github_accounts",
    "trust_host_key",
    "read_version",
    "validate_executable",
    "set_speed_up",
    "is_missing_upstream",
    "stash_diff_request",
    "answer_ssh_question_with",
    "set_signing_passphrase",
    "set_signing_question",
    "set_ssh_question_helper",
    "signing_passphrases",
];

/// Starts a Git program, which the built-in engine has none of.
const ONLY_WITH_GIT: &[&str] = &["run_git", "stop_file_monitor"];

/// These work with SHA-256 names; that they do as Git does is shown in `native_sha256_writes`.
const PROVEN_WITH_SHA256: &[&str] = &[
    "fetch",
    "fetch_with_progress",
    "fetch_noticing",
    "pull",
    "pull_with_progress",
    "pull_noticing",
    "push",
    "push_with_progress",
    "push_noticing",
    "push_to_noticing",
    "rewrite_remote",
    "rewrite_remote_noticing",
    "squash_commits",
    "squash_commits_with",
    "stage",
    "stage_cancellable",
    "stage_agreed",
    "stage_with_progress",
    "unstage",
    "unstage_cancellable",
    "apply_lines",
    "commit",
    "commit_as_seen",
    "undo_commit",
    "undo_commit_agreed",
    "undo_commit_with_placement",
    "switch",
    "switch_noticing",
    "bring_large_files_for_switch",
    "check_switch_before_stash",
    "create_branch",
    "delete_branch",
    "stash",
    "stash_with_progress",
    "apply_stash",
    "apply_stash_with_progress",
    "drop_stash",
    "discard",
    "undo_discard",
    "take_conflict_side",
    "take_conflict_side_noticing",
    "take_conflict_side_with_progress",
    "abort_merge",
    "download_large_files",
    "abort_merge_as_seen",
    "merge_branch",
    "merge_branch_noticing",
    "finish_interrupted_merge",
    "forget_interrupted_merge",
    "leave_stopped_switch",
    "cherry_pick",
    "continue_cherry_pick",
    "continue_cherry_pick_as_seen",
    "skip_cherry_pick",
    "skip_cherry_pick_as_seen",
    "abort_cherry_pick",
    "abort_cherry_pick_as_seen",
    "abort_cherry_pick_noticing",
];

/// Of these, the ones that find nothing to do in the scene, which has no large files. (`native_lfs_download` has them.)
const NOTHING_TO_WRITE_HERE: &[&str] = &["bring_large_files_for_switch", "check_switch_before_stash"];

/// The built-in engine does not have these for any repository, so they cannot succeed with SHA-1.
const NOT_IN_THE_ENGINE: &[&str] = &["apply_speed_up", "remove_speed_up"];

/// These say that before they come to the write lock.
const REFUSED_FOR_EVERY_REPOSITORY: &[&str] = &["apply_speed_up", "remove_speed_up"];

fn reads() -> Vec<Row> {
    vec![
        row("open", |git, on| done(git.open(&on.fixture.repo))),
        row("release_objects", |git, on| {
            git.release_objects(&on.repo.common_directory.join("objects"));
            Ok(())
        }),
        row("close_repository", |git, on| {
            git.close_repository(&on.repo);
            Ok(())
        }),
        row("read_branches", |git, on| {
            let parts = sgd_core::BranchParts { details: true, tips: true };
            done(git.read_branches(&on.repo, parts, &Cancel::new()))
        }),
        row("read_branch_details", |git, on| done(git.read_branch_details(&on.repo, &Cancel::new()))),
        row("read_cherry_pick_state", |git, on| done(git.read_cherry_pick_state(&on.stopped))),
        row("staged_lost_with_pick", |git, on| {
            let seen = seen_pick(on);
            done(git.staged_lost_with_pick(&on.stopped, &seen))
        }),
        row("lost_with_pick", |git, on| {
            let seen = seen_pick(on);
            done(git.lost_with_pick(&on.stopped, &seen))
        }),
        row("read_cherry_pick_for_show", |git, on| done(git.read_cherry_pick_for_show(&on.stopped))),
        row("half_made_worktrees", |git, on| {
            anyhow::ensure!(git.half_made_worktrees(&on.repo)?.len() == 1, "not found");
            Ok(())
        }),
        row("lost_with_half_made_worktree", |git, on| done(git.lost_with_half_made_worktree(&on.repo, "half"))),
        row("interrupted_merge", |git, on| done(git.interrupted_merge(&on.side))),
        row("large_files_not_here", |git, on| done(git.large_files_not_here(&on.repo, &Cancel::new()))),
        row("stopped_switch", |git, on| done(git.stopped_switch(&on.side, &Cancel::new()))),
        row("read_merge_message", |git, on| done(git.read_merge_message(&on.stopped))),
        row("merge_to_abort", |git, on| done(git.merge_to_abort(&on.side))),
        row("discard_preview", |git, on| {
            let files = [change("src/code.txt", '.', 'M')];
            done(git.discard_preview(&on.repo, &files, sgd_core::DiscardList::Unstaged))
        }),
        row("count_lost_with_merge", |git, on| done(git.count_lost_with_merge(&on.side))),
        row("list_missing_commits", |git, on| {
            done(git.list_missing_commits(&on.repo, Some(&on.id("main")), &on.id("side"), &Cancel::new()))
        }),
        row("list_branch_tips", |git, on| done(git.list_branch_tips(&on.repo))),
        row("patch", |git, on| done(git.patch(&on.repo, &request(&on.repo, DiffKind::Worktree, "src/code.txt")))),
        row("export_diff", |git, on| {
            git.export_diff(&request(&on.repo, DiffKind::Worktree, "src/code.txt"), &mut Vec::new(), None)
        }),
        row("export_patch", |git, on| {
            git.export_patch(&on.repo, &request(&on.repo, DiffKind::Index, "notes.txt"), &mut Vec::new(), None)
        }),
        row("side_text", |git, on| {
            done(git.side_text(&on.repo, &request(&on.repo, DiffKind::Worktree, "src/code.txt"), true))
        }),
        row("blame", |git, on| {
            for at in [BlameAt::Checkout, BlameAt::Commit(on.id("main"))] {
                let request = BlameRequest {
                    path: "src/code.txt".to_string(),
                    at,
                    ignore_whitespace: false,
                    lines: None,
                    ignored: BlameIgnored::AsGit,
                };
                git.blame(&on.repo, &request, &mut |_| (), &Cancel::new())?;
            }
            Ok(())
        }),
        row("file_text", |git, on| {
            git.file_text(&on.repo, "src/code.txt", None, &Cancel::new())?;
            done(git.file_text(&on.repo, "src/code.txt", Some(&on.id("main")), &Cancel::new()))
        }),
        row("grep", |git, on| {
            for place in [GrepPlace::Checkout { new_files: true }, GrepPlace::Staged, GrepPlace::Commit(on.id("main"))]
            {
                let request = GrepRequest {
                    pattern: "[a-z]".into(),
                    kind: PatternKind::Extended,
                    ignore_case: true,
                    whole_words: false,
                    place: place.clone(),
                    paths: Vec::new(),
                    limits: GrepLimits::default(),
                };
                let mut found = Vec::new();
                git.grep(&on.repo, &request, &Cancel::new(), &mut |file| found.push(file))?;
                anyhow::ensure!(found.iter().any(|file| file.path == "src/code.txt"), "{place:?}: found {found:?}");
            }
            Ok(())
        }),
        row("history_page", |git, on| done(git.history_page(&on.repo, &on.id("main"), 0, 50))),
        row("history_command", |git, on| done(git.history_command(&on.repo, &on.id("main"), 0, 50))),
        row("history_search_page", |git, on| done(git.history_search_page(&on.repo, &on.id("main"), "merge", 0, 50))),
        row("file_history", |git, on| {
            let request = sgd_core::FileHistoryRequest {
                tip: on.id("main"),
                path: b"src/code.txt".to_vec(),
                follow: true,
                search: String::new(),
                from: sgd_core::FileHistoryFrom::Page(0),
                page_size: 50,
            };
            done(git.file_history(&on.repo, &request, &Cancel::new()))
        }),
        row("commit_files", |git, on| done(git.commit_files(&on.repo, &on.id("main"), None))),
        row("commit_files_to_keep", |git, on| done(git.commit_files_to_keep(&on.repo, &on.id("main"), None))),
        row("compare_commits", |git, on| {
            done(git.compare_commits(&on.repo, &on.id("main"), &on.id("side"), &Cancel::new()))
        }),
        row("changed_files_to_keep", |git, on| {
            done(git.changed_files_to_keep(&on.repo, &on.id("main"), &on.id("side"), &Cancel::new()))
        }),
        row("list_changed_files", |git, on| {
            done(git.list_changed_files(&on.repo, &on.id("main"), &on.id("side"), &Cancel::new()))
        }),
        row("list_commits_without", |git, on| {
            done(git.list_commits_without(&on.repo, &on.id("main"), &on.id("side"), 0, 50, 50, &Cancel::new()))
        }),
        row("commit_files_command", |git, on| done(git.commit_files_command(&on.repo, &on.id("main"), None))),
        row("read_inventory", |git, on| done(git.read_inventory(&on.repo, None))),
        row("try_read_inventory", |git, on| {
            let _ = git.try_read_inventory(&on.repo, &git.read_repository_stamp(&on.repo));
            Ok(())
        }),
        row("line_staging_blocker", |git, on| done(git.line_staging_blocker(&on.repo, "src/code.txt"))),
        row("paths_ignored", |git, on| {
            let _ = git.paths_ignored(&on.repo, &["new file ü.txt"]);
            Ok(())
        }),
        row("write_blocked", |git, on| {
            let _ = git.write_blocked(&on.repo, sgd_core::WriteKind::Stage);
            Ok(())
        }),
        row("list_remotes", |git, on| done(git.list_remotes(&on.repo))),
        row("push_plan", |git, on| done(git.push_plan(&on.repo, "main"))),
        row("unusable_remotes", |git, on| done(git.unusable_remotes(&on.repo))),
        row("get_remote_page", |git, on| done(git.get_remote_page(&on.repo, Some("main")))),
        row("get_remote_page_for", |git, on| done(git.get_remote_page_for(&on.repo, "origin"))),
        row("status", |git, on| done(git.status(&on.repo))),
        row("status_since", |git, on| {
            done(git.status_since(&on.repo, &WatchJournal { since: 0, now: 1, paths: None }))
        }),
        row("status_or_refusal", |git, on| done(git.status_or_refusal(&on.repo))),
        row("status_since_or_refusal", |git, on| {
            done(git.status_since_or_refusal(&on.repo, &WatchJournal { since: 0, now: 1, paths: None }))
        }),
        row("status_without_changes", |git, on| {
            let _ = git.status_without_changes(&on.repo, anyhow::anyhow!("no status"));
            Ok(())
        }),
        row("status_command", |git, on| done(git.status_command(&on.repo))),
        row("status_recursive", |git, on| done(git.status_recursive(&on.repo))),
        row("resolve_tip", |git, on| done(git.resolve_tip(&on.repo))),
        row("worktrees", |git, on| done(git.worktrees(&on.repo))),
        row("branches", |git, on| done(git.branches(&on.repo))),
        row("identity", |git, on| done(git.identity(&on.repo))),
        row("moved_worktree_folder", |git, on| {
            let (tree, chosen) = (on.worktree(&on.fixture.side), on.fixture.sandbox.path(&["moved"]));
            done(git.moved_worktree_folder(&on.repo, &tree, &chosen))
        }),
        row("worktree_removal_pending", |git, on| {
            git.worktree_removal_pending(&on.repo, &on.worktree(&on.fixture.side));
            Ok(())
        }),
        row("read_pending_tip", |git, on| done(git.read_pending_tip(&on.repo, &on.id("main"), false, &Cancel::new()))),
        row("count_commits", |git, on| done(git.count_commits(&on.repo, &on.id("main")))),
        row("count_commits_cancellable", |git, on| {
            done(git.count_commits_cancellable(&on.repo, &on.id("main"), &Cancel::new()))
        }),
        row("read_messages", |git, on| done(git.read_messages(&on.repo, &[on.id("main")], &Cancel::new()))),
        row("upstream_tip", |git, on| done(git.upstream_tip(&on.repo, "main"))),
        row("prepare_remote_rewrite", |git, on| {
            done(git.prepare_remote_rewrite(&on.repo, "main", &on.id("main"), &Cancel::new()))
        }),
        row("configured_identity", |git, on| done(git.configured_identity(Some(&on.repo)))),
        row("configured_author", |git, on| done(git.configured_author(Some(&on.repo)))),
        row("get_remote", |git, on| done(git.get_remote(&on.repo, "origin"))),
        row("repository_sign_in", |git, on| done(git.repository_sign_in(&on.repo, "origin"))),
        row("history_arguments", |git, on| done(git.history_arguments(&on.repo, &on.id("main"), None))),
        row("read_speed_up", |git, on| done(git.read_speed_up(&on.repo, &Cancel::new()))),
        row("read_native_refresh", |git, on| done(git.read_native_refresh(&on.repo))),
        row("wait_for_held_files_again", |git, on| {
            git.wait_for_held_files_again(&on.repo);
            Ok(())
        }),
        row("read_repository_stamp", |git, on| {
            git.read_repository_stamp(&on.repo);
            Ok(())
        }),
        row("read_stash_stamp", |git, on| {
            git.read_stash_stamp(&on.repo);
            Ok(())
        }),
        row("stashes", |git, on| done(git.stashes(&on.repo))),
        row("stash_changes", |git, on| done(git.stash_changes(&on.repo, &on.stash(1)))),
        row("write_in_progress", |git, on| {
            assert!(!git.write_in_progress(&on.repo));
            Ok(())
        }),
        row("writes_waiting_behind", |git, on| {
            assert_eq!(git.writes_waiting_behind(&on.repo, SPEED_UP_WRITE), 0);
            Ok(())
        }),
        row("find_superproject", |git, on| {
            let _ = git.find_superproject(&on.fixture.repo);
            Ok(())
        }),
        row("read_sync_tips", |git, on| done(git.read_sync_tips(&on.repo))),
        row("list_incoming_commits", |git, on| done(git.list_incoming_commits(&on.repo, 10))),
        row("list_incoming_commits_cancellable", |git, on| {
            done(git.list_incoming_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("list_outgoing_commits", |git, on| done(git.list_outgoing_commits(&on.repo, 10))),
        row("list_outgoing_commits_cancellable", |git, on| {
            done(git.list_outgoing_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("list_unpublished_commits", |git, on| done(git.list_unpublished_commits(&on.repo, 10))),
        row("list_unpublished_commits_cancellable", |git, on| {
            done(git.list_unpublished_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("read_last_fetch_time", |_, on| {
            let _ = Git::read_last_fetch_time(&on.repo);
            Ok(())
        }),
        row("is_on_upstream", |git, on| done(git.is_on_upstream(&on.repo, &on.id("main")))),
        row("is_on_upstream_cancellable", |git, on| {
            done(git.is_on_upstream_cancellable(&on.repo, &on.id("main"), &Cancel::new()))
        }),
        row("list_unpushed_commits", |git, on| done(git.list_unpushed_commits(&on.repo, 10))),
        row("list_unpushed_commits_cancellable", |git, on| {
            done(git.list_unpushed_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("check_remote", |git, on| git.check_remote(&on.repo, "origin", &Cancel::new(), None)),
    ]
}

/// The reads of submodules, in a repository that has one.
fn submodule_reads() -> Vec<Row> {
    let calls: [(&'static str, Call); 13] = [
        ("list_submodules", |git, on| {
            let _ = git.list_submodules(&on.repo);
            Ok(())
        }),
        ("list_submodules_of", |git, on| {
            let _ = git.list_submodules_of(&on.fixture.repo);
            Ok(())
        }),
        ("read_submodule_declarations", |git, on| done(git.read_submodule_declarations(&on.repo, &Cancel::new()))),
        ("count_lost_with_submodule", |git, on| done(git.count_lost_with_submodule(&on.repo, "library"))),
        ("lost_with_submodule", |git, on| done(git.lost_with_submodule(&on.repo, "library"))),
        ("stays_with_submodule", |git, on| done(git.stays_with_submodule(&on.repo, "library", 1, &Cancel::new()))),
        ("count_changes_inside", |git, on| done(git.count_changes_inside(&submodule(on), 10, &Cancel::new()))),
        ("has_changes_inside", |git, on| done(git.has_changes_inside(&submodule(on), &Cancel::new()))),
        ("compare_submodule_commits", |git, on| {
            let (from, to) = submodule_commits(on);
            done(git.compare_submodule_commits(&submodule(on).directory, &from, &to, 10, &Cancel::new()))
        }),
        ("count_submodule_distance", |git, on| {
            let (from, to) = submodule_commits(on);
            done(git.count_submodule_distance(&submodule(on).directory, &from, &to, &Cancel::new()))
        }),
        ("count_unreferenced_commits", |git, on| {
            let checkout = submodule(on);
            let head = submodule_commits(on).1;
            let entry = SubmoduleEntry {
                path: checkout.path,
                recorded: head.clone(),
                directory: checkout.directory,
                git_directory: Some(checkout.git_directory),
                head: Some(head),
                branch: Some("main".to_string()),
                stamp: None,
                linked: false,
            };
            done(git.count_unreferenced_commits(&entry, &Cancel::new()))
        }),
        ("list_submodule_checkouts", |git, on| {
            let _ = git.list_submodule_checkouts(&on.repo);
            Ok(())
        }),
        ("can_leave_submodule_content", |git, on| {
            git.can_leave_submodule_content(&on.repo);
            Ok(())
        }),
    ];
    calls.into_iter().map(|(name, call)| row(name, call)).collect()
}

fn submodule(scene: &Scene) -> SubmoduleCheckout {
    SubmoduleCheckout {
        path: "library".to_string(),
        directory: scene.fixture.repo.join("library"),
        git_directory: scene.repo.common_directory.join("modules").join("library"),
        stamp: String::new(),
    }
}

fn submodule_commits(scene: &Scene) -> (String, String) {
    let id = |revision: &str| run(&scene.fixture.repo.join("library"), &["rev-parse", revision]).trim().to_string();
    (id("HEAD~1"), id("HEAD"))
}

/// The public methods of `Git`, from the sources.
fn methods() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let mut inside = false;
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                if line.starts_with("impl") {
                    inside = line.trim_end_matches(['{', ' ']).ends_with(" Git") && !line.contains(" for ");
                } else if line == "}" {
                    inside = false;
                } else if inside && let Some(rest) = line.strip_prefix("    pub fn ") {
                    let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                    found.insert(name);
                }
            }
        }
    }
    found
}

#[test]
fn every_public_method_is_a_write_a_read_or_neither() {
    let (writes, reads, inside) = (writes(), reads(), submodule_reads());
    let mut listed: Vec<&str> = writes.iter().chain(&reads).chain(&inside).map(|row| row.name).collect();
    listed.extend([NEW_REPOSITORY, NO_REPOSITORY, ONLY_WITH_GIT].concat());
    let count = listed.len();
    let listed: BTreeSet<String> = listed.into_iter().map(String::from).collect();
    assert_eq!(listed.len(), count, "a method is listed twice");
    let methods = methods();
    assert!(methods.len() > 150, "the sources were not read: {}", methods.len());
    let missing: Vec<_> = methods.difference(&listed).collect();
    assert!(missing.is_empty(), "say in this file whether these write to a repository: {missing:?}");
    let gone: Vec<_> = listed.difference(&methods).collect();
    assert!(gone.is_empty(), "these are no methods of Git any more: {gone:?}");
}

/// The writes of `native_write` do not take the lock themselves: only `Git` may call them, never the app.
#[test]
fn the_app_writes_through_git_only() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut folders: Vec<PathBuf> =
        ["sgd_workspace", "sgd_app", "sgd_model"].iter().map(|name| crates.join(name).join("src")).collect();
    let mut read = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") && !path.ends_with("tests.rs") {
                read += 1;
                for line in std::fs::read_to_string(&path).unwrap().lines() {
                    let other = line.replace("native_write::set_failpoint", "");
                    assert!(!other.contains("native_write::"), "{}: {line}", path.display());
                }
            }
        }
    }
    assert!(read > 50, "the sources of the app were not read");
}

/// The paths that differ, without the bytes.
fn differences(before: &Scene, taken: &std::collections::BTreeMap<PathBuf, Kept>) -> Vec<PathBuf> {
    let now = formats::snapshot(&before.fixture.sandbox.root);
    let mut paths: Vec<PathBuf> =
        taken.iter().filter(|(path, kept)| now.get(*path) != Some(kept)).map(|p| p.0.clone()).collect();
    paths.extend(now.keys().filter(|path| !taken.contains_key(*path)).cloned());
    paths
}

type Kept = (std::time::SystemTime, Option<Vec<u8>>);

#[test]
fn every_write_works_or_is_refused_by_name_in_a_sha256_repository_and_works_in_a_sha1_one() {
    let mut wrong = refused_with(Kind::FilesSha256, "SHA-256");
    for Row { name, before, call } in writes() {
        let scene = Scene::new(Kind::FilesSha1, "guard");
        before(&scene);
        match call(&common::native([]), &scene) {
            Ok(()) => {}
            Err(error)
                if NOT_IN_THE_ENGINE.contains(&name)
                    && unsupported(&error).is_some_and(|refusal| !refusal.requirement.contains("SHA-256")) => {}
            Err(error) => wrong.push(format!("{name}: the call does not work with SHA-1 either: {error:#}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// (The same calls work with files: the test above.)
#[test]
fn every_write_is_refused_by_name_in_a_repository_with_a_reftable() {
    let mut wrong = refused_with(Kind::ReftableSha1, "reftable");
    // of two things a write is not proven for it names the first
    wrong.extend(refused_with(Kind::ReftableSha256, "SHA-256"));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What is wrong with the refusals of a repository of this kind; `word` is in each.
fn refused_with(kind: Kind, word: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    for Row { name, before, call } in writes() {
        let scene = Scene::new(kind, "guard");
        before(&scene);
        let taken = formats::snapshot(&scene.fixture.sandbox.root);
        let proven = PROVEN_WITH_SHA256.contains(&name);
        if proven && kind == Kind::FilesSha256 {
            if let Err(error) = call(&common::native([]), &scene) {
                wrong.push(format!("{name}: {error:#}"));
            }
            if differences(&scene, &taken).is_empty() != NOTHING_TO_WRITE_HERE.contains(&name) {
                wrong.push(format!(
                    "{name}: nothing was written, or something by a call that has nothing to write here"
                ));
            }
            continue;
        }
        let word = if proven && kind == Kind::ReftableSha256 { "reftable" } else { word };
        match call(&common::native([]), &scene) {
            Ok(()) => wrong.push(format!("{name}: not refused, {kind:?}")),
            Err(error) => {
                let named = unsupported(&error).is_some_and(|refusal| {
                    REFUSED_FOR_EVERY_REPOSITORY.contains(&name)
                        || refusal.requirement.contains(word)
                            && refusal.requirement.contains("the built-in engine does not")
                });
                if !named {
                    wrong.push(format!("{name}: refused for another reason, {kind:?}: {error:#}"));
                }
            }
        }
        let changed = differences(&scene, &taken);
        if !changed.is_empty() {
            wrong.push(format!("{name}: refused after it changed {changed:?}, {kind:?}"));
        }
    }
    wrong
}

#[test]
fn no_read_changes_a_repository() {
    let mut wrong = Vec::new();
    let mut errors = Vec::new();
    for kind in [Kind::FilesSha1, Kind::FilesSha256, Kind::ReftableSha1, Kind::ReftableSha256] {
        let mut failed = Vec::new();
        for with_submodule in [false, true] {
            let rows = if with_submodule { submodule_reads() } else { reads() };
            let scene = Scene::new(kind, "reads");
            if with_submodule {
                moved_submodule(&scene);
            } else {
                absolute_remote(&scene);
                merging(&scene);
                half_made(&scene);
            }
            let git = common::native([]);
            for Row { name, call, .. } in rows {
                let taken = formats::snapshot(&scene.fixture.sandbox.root);
                if let Err(error) = call(&git, &scene) {
                    failed.push(format!("{name}: {error:#}"));
                }
                let changed = differences(&scene, &taken);
                if !changed.is_empty() {
                    wrong.push(format!("{name}, {kind:?}: changed {changed:?}"));
                }
            }
        }
        println!("{kind:?}: {} reads gave an error:\n{}", failed.len(), failed.join("\n"));
        errors.push(failed.iter().map(|text| text.split(':').next().unwrap().to_string()).collect::<Vec<_>>());
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // what was not read was not tried either: only what the engine has for no repository may fail
    for other in &errors[1..] {
        assert_eq!(other, &errors[0], "reads that fail in another format (left) and with SHA-1 and files (right)");
    }
}

/// Another repository can be put into the folder after it was opened: the format is read again under the lock.
#[test]
fn a_repository_that_was_replaced_since_it_was_opened_is_refused() {
    for (kind, word) in [(Kind::FilesSha256, "SHA-256"), (Kind::ReftableSha1, "reftable")] {
        let old = Scene::new(Kind::FilesSha1, "replaced_old");
        let new = Scene::new(kind, "replaced_new");
        let git = common::native([]);
        let opened = git.open(&old.fixture.repo).unwrap();
        let side = old.worktree(&old.fixture.side);
        std::fs::rename(&old.fixture.repo, old.fixture.sandbox.path(&["away"])).unwrap();
        std::fs::rename(&new.fixture.repo, &old.fixture.repo).unwrap();
        let taken = formats::snapshot(&old.fixture.sandbox.root);
        let error = git.lock_worktree(&opened, &side, None).expect_err("the repository is another one");
        assert!(unsupported(&error).is_some_and(|refusal| refusal.requirement.contains(word)), "{error}");
        assert_eq!(differences(&old, &taken), Vec::<PathBuf>::new());
        if kind == Kind::FilesSha256 {
            // what is proven works with the names of the repository that is there now
            git.stage(&opened, &[change("src/code.txt", '.', 'M')]).unwrap();
            assert_eq!(run(&old.fixture.repo, &["diff", "--name-only", "--", "src"]), "");
            formats::verify(&old.fixture.repo);
        }
    }
}

/// So is a format that another program writes into the settings meanwhile, however it writes it. A settings file with such a
/// word in another place is no obstacle.
#[test]
fn a_format_that_appears_after_the_opening_is_found() {
    let scene = Scene::new(Kind::FilesSha1, "appears");
    let (repo, side) = (&scene.repo, scene.worktree(&scene.fixture.side));
    let config = repo.common_directory.join("config");
    let plain = std::fs::read_to_string(&config).unwrap();
    let more = scene.fixture.sandbox.path(&["more"]);
    let tables = |name: &str| format!("[core]\n\trepositoryFormatVersion = 1\n[{name}]\n\trefStorage = reftable\n");
    std::fs::write(&more, tables("extensions")).unwrap();
    let included = |name: &str| format!("[{name}]\n\tpath = {}\n", slashed(&more));
    let mut wrong = Vec::new();
    for (text, refused) in [
        (format!("{plain}{}", tables("extensions")), true),
        (format!("{plain}{}", tables("Extensions")), true),
        (format!("\u{feff}{plain}{}", tables("EXTENSIONS")), true),
        (format!("{plain}{}", included("include")), true),
        (format!("{plain}{}", included("INCLUDE")), true),
        // (a condition about the repository, which the file by itself does not have: the repository that is opened then says it)
        (format!("{plain}{}", included("includeIf \"gitdir:**\"")), false),
        (format!("{plain}# extensions, include\n"), false),
        (format!("{plain}[a]\n\tb = extensions\n\tc = include\n"), false),
        (format!("{plain}{}", tables("extension")), false),
    ] {
        std::fs::write(&config, &plain).unwrap();
        let git = common::native([]);
        git.open(&scene.fixture.repo).unwrap();
        std::fs::write(&config, &text).unwrap();
        let answer = git.lock_worktree(repo, &side, None);
        let by_name =
            |error: &anyhow::Error| unsupported(error).is_some_and(|refusal| refusal.requirement.contains("reftable"));
        match &answer {
            Ok(()) if !refused => git.unlock_worktree(repo, &side).unwrap(),
            Err(error) if refused && by_name(error) => {}
            _ => wrong.push(format!("{text}\n{answer:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Settings that were spoilt since the repository was opened stop each write before it changes something, also where
/// nothing in the text speaks of a format.
#[test]
fn with_spoilt_settings_no_write_changes_anything() {
    type Spoil = fn(&Path);
    let spoilt: [(&str, Spoil); 3] = [
        ("a section that does not end", |config| {
            let text = std::fs::read_to_string(config).unwrap();
            std::fs::write(config, format!("{text}[branch \"mai")).unwrap();
        }),
        ("a version that is no number", |config| {
            let text = std::fs::read_to_string(config).unwrap();
            std::fs::write(config, format!("{text}[core]\n\trepositoryFormatVersion = one\n")).unwrap();
        }),
        ("a folder in its place", |config| {
            std::fs::remove_file(config).unwrap();
            std::fs::create_dir(config).unwrap();
        }),
    ];
    let rows: Vec<_> = spoilt.iter().flat_map(|spoil| writes().into_iter().map(move |row| (*spoil, row))).collect();
    let wrong = in_turns(rows, |((how, spoil), Row { name, before, call })| {
        let scene = Scene::new(Kind::FilesSha1, "spoilt");
        before(&scene);
        spoil(&scene.repo.common_directory.join("config"));
        let taken = formats::snapshot(&scene.fixture.sandbox.root);
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(&common::native([]), &scene)));
        let changed = differences(&scene, &taken);
        println!(
            "{name}, {how}: {}",
            match &answer {
                Ok(Ok(())) => "done".to_string(),
                Ok(Err(error)) => format!("{error:#}").replace(&slashed(&scene.fixture.sandbox.root), "<root>"),
                Err(_) => "(Git could not be asked)".to_string(),
            }
        );
        let refused = !matches!(answer, Ok(Ok(())));
        (!refused || !changed.is_empty()).then(|| format!("{name}, {how}: {refused}, {changed:?}"))
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A submodule takes the format of its source; one the engine does not write is not put into the superproject.
#[test]
fn a_sha256_repository_is_not_added_as_a_submodule() {
    let scene = Scene::new(Kind::FilesSha1, "add_submodule");
    clean(&scene);
    let library = scene.fixture.sandbox.path(&["library"]);
    formats::init(Kind::FilesSha256, &library, &[]);
    scene.fixture.sandbox.write(&library, "library.txt", "one\n");
    scene.fixture.sandbox.commit(&library, "one");
    let status = run(&scene.fixture.repo, &["status", "--porcelain"]);
    let config = std::fs::read(scene.repo.common_directory.join("config")).unwrap();
    let error = common::native([])
        .add_submodule(&scene.repo, &slashed(&library), "library", None, None, &Cancel::new())
        .expect_err("refused");
    assert!(error.to_string().contains("SHA-256"), "{error}");
    assert_eq!(status, run(&scene.fixture.repo, &["status", "--porcelain"]));
    assert_eq!(config, std::fs::read(scene.repo.common_directory.join("config")).unwrap());
    assert!(!scene.fixture.repo.join("library").exists() && !scene.fixture.repo.join(".gitmodules").exists());
    assert!(!scene.repo.common_directory.join("modules").join("library").exists());
}

/// What the app disables is what the guard refuses, by the same list.
#[test]
fn a_blocked_write_is_one_the_guard_refuses() {
    for (kind, blocked) in [
        (Kind::FilesSha1, None),
        (Kind::FilesSha256, Some(sgd_core::NOT_YET_WITH_SHA256)),
        (Kind::ReftableSha1, Some(sgd_core::READ_ONLY_REFTABLE)),
    ] {
        let scene = Scene::new(kind, "blocked");
        let git = common::native([]);
        let locked = git.lock_worktree(&scene.repo, &scene.worktree(&scene.fixture.side), None);
        assert_eq!(locked.is_err(), blocked.is_some());
        assert_eq!(git.write_blocked(&scene.repo, sgd_core::WriteKind::LockWorktree), blocked);
        let blocked = blocked.filter(|_| kind != Kind::FilesSha256);
        assert_eq!(git.stage(&scene.repo, &[change("src/code.txt", '.', 'M')]).is_err(), blocked.is_some());
        for write in [sgd_core::WriteKind::Stage, sgd_core::WriteKind::Unstage, sgd_core::WriteKind::Commit] {
            assert_eq!(git.write_blocked(&scene.repo, write), blocked);
        }
    }
}

const TEMPORARY_BRANCH: &str = "refs/heads/sgd-renaming-4294967294-1";

/// What writes that died leave in the Git folders of `repo` and `side`: a private index, the owner files of a switch,
/// a branch under the temporary name of a rename and, with `locks`, lock files. All of it is hours old.
fn leftovers(scene: &Scene, locks: bool) -> Vec<PathBuf> {
    let tip = scene.id("gone");
    let message = "Branch: renamed refs/heads/before to refs/heads/after";
    run(&scene.fixture.repo, &["update-ref", "--create-reflog", "-m", message, TEMPORARY_BRANCH, &tip]);
    let mut names = vec!["index.sgd-4294967294-1", "sgd-switch-owner", "sgd-switch-owner.4294967294.stale"];
    if locks {
        names.extend(["index.lock", "HEAD.lock", "config.lock"]);
    }
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
    let mut made = Vec::new();
    for folder in [&scene.repo.git_directory, &scene.side.git_directory] {
        for name in &names {
            let path = folder.join(name);
            std::fs::write(&path, "left behind\n").unwrap();
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(old).unwrap();
            made.push(path);
        }
    }
    made
}

/// Nothing is put in order by what does not write: opening, reading and the refused writes leave the files of a dead write
/// where they are. A write does remove them, so they are the real thing, and it removes the same with both formats.
#[test]
fn what_a_dead_write_left_stays_in_a_sha256_repository() {
    let mut wrong = Vec::new();
    for locks in [false, true] {
        let scene = Scene::new(Kind::FilesSha256, "leftovers");
        absolute_remote(&scene);
        leftovers(&scene, locks);
        let taken = formats::snapshot(&scene.fixture.sandbox.root);
        let git = common::native([]);
        for place in [&scene.fixture.repo, &scene.fixture.side, &scene.fixture.stopped] {
            git.open(place).unwrap();
        }
        assert!(
            sgd_core::native_write::interrupted_rename(&scene.repo).unwrap().is_some(),
            "the rename is not recognised"
        );
        for Row { name, call, .. } in reads() {
            let _ = call(&git, &scene);
            let changed = differences(&scene, &taken);
            if !changed.is_empty() {
                wrong.push(format!("{name}, locks {locks}: changed {changed:?}"));
            }
        }
        // these need nothing but the scene
        let ready = ["add_worktree", "lock_worktree", "save_remote"];
        let rows: Vec<Row> = writes().into_iter().filter(|row| ready.contains(&row.name)).collect();
        assert_eq!(rows.len(), ready.len());
        for Row { name, call, .. } in rows {
            let error = call(&git, &scene).expect_err(name);
            if !unsupported(&error).is_some_and(|refusal| refusal.requirement.contains("SHA-256")) {
                wrong.push(format!("{name}, locks {locks}: refused for another reason: {error:#}"));
            }
            let changed = differences(&scene, &taken);
            if !changed.is_empty() {
                wrong.push(format!("{name}, locks {locks}: changed {changed:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    let kept = [Kind::FilesSha1, Kind::FilesSha256].map(|kind| {
        let scene = Scene::new(kind, "leftovers");
        let made = leftovers(&scene, false);
        common::native([]).stage(&scene.repo, &[change("src/code.txt", '.', 'M')]).unwrap();
        assert!(!made[0].exists(), "{kind:?}: a write did not remove {}", made[0].display());
        formats::verify(&scene.fixture.repo);
        let files: Vec<bool> = made.iter().map(|path| path.exists()).collect();
        (files, scene.fixture.neutral(&formats::refs(&scene.fixture.repo)))
    });
    assert_eq!(kept[0], kept[1], "what a write leaves with SHA-1 and with SHA-256 names");

    let scene = Scene::new(Kind::FilesSha1, "leftovers");
    let made = leftovers(&scene, false);
    let git = common::native([]);
    git.stage(&scene.repo, &[change("src/code.txt", '.', 'M')]).unwrap();
    git.switch(&scene.side, "feature/größe", None, &Cancel::new()).unwrap();
    let side = made.iter().filter(|path| path.starts_with(&scene.side.git_directory));
    let kept: Vec<_> = side.chain(&made[..1]).filter(|path| path.exists()).collect();
    assert!(kept.is_empty(), "a write with SHA-1 did not remove {kept:?}");
}

/// What `git replace` (or a graft) puts in the place of something the writes read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Replaced {
    Commits,
    Trees,
    Files,
    Parents,
    Ancestor,
    Grafts,
}

/// The commits a write starts from: the branches, the stashes and the commit of the stopped cherry-pick.
const TIPS: [&str; 7] = ["main", "side", "gone", "feature/größe", "refs/remotes/origin/main", "stash@{0}", "stash@{1}"];

fn replace(scene: &Scene, what: Replaced) {
    let repo = &scene.fixture.repo;
    let ask = |args: &[&str]| formats::git_at(20, repo, args).trim().to_string();
    let set = |old: &str, new: &str| {
        if old != new {
            run(repo, &["replace", "--force", old, new]);
        }
    };
    let root = ask(&["rev-list", "--max-parents=0", "main"]).lines().next().unwrap().to_string();
    let mut tips: Vec<String> = TIPS.iter().map(|tip| ask(&["rev-parse", tip])).collect();
    tips.sort();
    tips.dedup();
    let other_file = common::run_input(repo, "the content that is read instead\n", &["hash-object", "-w", "--stdin"]);
    let entry = format!("100644 blob {}\tinstead.txt\n", other_file.trim());
    let other_tree = common::run_input(repo, &entry, &["mktree"]).trim().to_string();
    let read: Vec<(String, String, String)> = tips
        .iter()
        .map(|tip| {
            (tip.clone(), ask(&["rev-parse", &format!("{tip}^{{tree}}")]), ask(&["rev-parse", &format!("{tip}^@")]))
        })
        .collect();
    let commit = |tree: &str, parents: &str| {
        let mut args = vec!["commit-tree", tree, "-m", "another commit"];
        parents.lines().for_each(|parent| args.extend(["-p", parent]));
        ask(&args)
    };
    match what {
        Replaced::Commits => read.iter().for_each(|(tip, _, parents)| set(tip, &commit(&other_tree, parents))),
        Replaced::Trees => read.iter().for_each(|(_, tree, _)| set(tree, &other_tree)),
        Replaced::Files => {
            for line in ask(&["ls-files", "--stage"]).lines() {
                let id = line.split(' ').nth(1).unwrap();
                if line.starts_with("100") {
                    set(id, other_file.trim());
                }
            }
        }
        Replaced::Parents => {
            for (tip, tree, _) in read.iter().filter(|(tip, ..)| *tip != root) {
                set(tip, &commit(tree, ""));
            }
        }
        Replaced::Ancestor => {
            for pair in [["main", "side"], ["side", "feature/größe"], ["main", "feature/größe"]] {
                let base = ask(&["merge-base", pair[0], pair[1]]);
                if !tips.contains(&base) {
                    set(&base, &commit(&other_tree, ""));
                }
            }
        }
        Replaced::Grafts => {
            let lines: Vec<String> = tips.iter().filter(|tip| **tip != root).map(|tip| format!("{tip}\n")).collect();
            let folder = scene.repo.common_directory.join("info");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("grafts"), lines.concat()).unwrap();
        }
    }
}

/// Every file of the sandbox that Git's own answers do not cover, and those answers.
fn left_behind(scene: &Scene, outcome: &anyhow::Result<()>) -> Vec<String> {
    let root = &scene.fixture.sandbox.root;
    let neutral = |text: String| text.replace(&slashed(root), "<root>");
    let mut left = vec![if outcome.is_ok() { "done".to_string() } else { "an error".to_string() }];
    for place in [&scene.fixture.repo, &scene.fixture.side, &scene.fixture.stopped] {
        if !place.exists() {
            left.push(format!("no {}", place.file_name().unwrap().to_string_lossy()));
            continue;
        }
        let plain = |args: &[&str]| {
            let output = formats::git_output(place, 50, None, &[&["--no-replace-objects"], args].concat());
            neutral(String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned())
        };
        left.extend(plain(&["ls-files", "--stage"]).lines().map(|line| format!("index {line}")));
        left.push(plain(&["log", "-1", "--format=HEAD %H tree %T parents %P %B"]));
        left.push(plain(&["symbolic-ref", "HEAD"]));
        let folder =
            PathBuf::from(plain(&["rev-parse", "--absolute-git-dir"]).trim().replace("<root>", &slashed(root)));
        for name in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "sgd-merging"] {
            left.extend(std::fs::read_to_string(folder.join(name)).map(|text| format!("{name} {text}")));
        }
        left.extend(plain(&["reflog", "show", "--format=%H %gs"]).lines().map(|line| format!("log {line}")));
    }
    let repo = &scene.fixture.repo;
    left.extend(run(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().map(String::from));
    left.push(neutral(run(repo, &["worktree", "list", "--porcelain"])));
    left.push(neutral(run(repo, &["config", "--local", "--list"])));
    left.push(run(&root.join("origin.git"), &["for-each-ref"]));
    for (path, (_, bytes)) in formats::snapshot(root) {
        let name = slashed(path.strip_prefix(root).unwrap());
        if !name.contains(".git/") && !name.starts_with("origin.git") && !name.ends_with(".git") {
            left.push(format!("{name}: {:?}", bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())));
        }
    }
    // the address in `.gitmodules` is that of this sandbox, and so are the ids of what holds it
    if repo.join(".gitmodules").exists() {
        let head = recorded(repo, &["rev-parse", "HEAD"]);
        // (what replaces that commit holds its tree)
        let instead = format!("refs/replace/{} ", head.trim());
        for line in left.iter_mut().filter(|line| line.starts_with(&instead)) {
            *line = format!(
                "{instead}<{}>",
                recorded(repo, &["log", "-1", "--format=%P %s", &line[instead.len()..]]).trim()
            );
        }
        for revision in ["HEAD", "HEAD^{tree}", "HEAD:.gitmodules", ":.gitmodules"] {
            let id = recorded(repo, &["rev-parse", revision]);
            left.iter_mut().for_each(|line| *line = line.replace(id.trim(), &format!("<{revision}>")));
        }
    }
    left.iter_mut().for_each(|line| *line = line.replace(&slashed(root), "<root>"));
    left.sort();
    left
}

/// Runs `check` for each item, a few at a time, and returns what they said.
fn in_turns<T: Send>(items: Vec<T>, check: impl Fn(T) -> Option<String> + Sync) -> Vec<String> {
    // one first: `common::prepare` changes the environment
    drop(Scene::new(Kind::FilesSha1, "first"));
    let items = std::sync::Mutex::new(items);
    let said = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                loop {
                    let Some(item) = items.lock().unwrap().pop() else { return };
                    let answer = check(item);
                    said.lock().unwrap().extend(answer);
                }
            });
        }
    });
    let mut said = said.into_inner().unwrap();
    said.sort();
    said
}

/// These read no object whose replacement could change the result.
const PROVEN_WITH_REPLACED: &[&str] = &[
    "create_branch",
    "move_worktree",
    "lock_worktree",
    "unlock_worktree",
    "save_remote",
    "set_repository_sign_in",
    "forget_repository_sign_in",
    "sync_submodule_url",
    "turn_off_git_speed_ups",
];

/// What a person sees nothing of in the scene when Git has done it: the remote has nothing new, and no file is a large one.
const NOTHING_TO_SEE: &[&str] = &["fetch", "fetch_with_progress", "fetch_noticing", "bring_large_files_for_switch"];

/// What Git does not do in the scene with grafts, which cut off the parents: the two sides have nothing in common then.
const GIT_REFUSES: &[&str] = &[
    "merge_branch",
    "merge_branch_noticing",
    "pull",
    "pull_with_progress",
    "pull_noticing",
    "push",
    "push_with_progress",
    "push_noticing",
    "push_to_noticing",
    "squash_commits",
    "squash_commits_with",
];

/// The app's note of a merge that did not end.
fn note_of_a_merge(checkout: &Path) -> PathBuf {
    Path::new(run(checkout, &["rev-parse", "--absolute-git-dir"]).trim()).join("sgd-merging")
}

/// What a person types for the write `name` of [`writes`], in the same scene; several commands, or a file changed by hand,
/// where Git has no single one. None: nobody has written it down here, and the test that asks fails.
fn typed(name: &str) -> Option<fn(&Plain, &Scene) -> anyhow::Result<()>> {
    fn git(git: &Plain, folder: &Path, args: &[&str]) -> anyhow::Result<()> {
        git.run(folder, args).ok().map(drop)
    }
    /// The index and the files as HEAD has them. (`git reset --hard` does the same and writes "reset: moving to HEAD" into
    /// the reflog, though HEAD stays where it is; the app writes no line there.)
    fn back_to_head(plain: &Plain, folder: &Path) -> anyhow::Result<()> {
        git(plain, folder, &["restore", "--source=HEAD", "--staged", "--worktree", "--", "."])
    }
    Some(match name {
        "stage" | "stage_cancellable" | "stage_agreed" | "stage_with_progress" => {
            |plain, on| plain.stage(&on.repo, &[change("src/code.txt", '.', 'M')])
        }
        "unstage" | "unstage_cancellable" => |plain, on| plain.unstage(&on.repo, &[change("notes.txt", 'M', '.')]),
        "apply_lines" => |plain, on| {
            let added = vec![PickedLine { number: 21, text: "not staged".into() }];
            let pick = LinePick { removed: Vec::new(), added };
            plain.apply_lines(&on.repo, &request(&on.repo, DiffKind::Worktree, "src/code.txt"), &pick)
        },
        "take_conflict_side" | "take_conflict_side_noticing" | "take_conflict_side_with_progress" => {
            |plain, on| plain.take_conflict_side(&on.stopped, "shared.txt", ConflictSide::Ours, &Cancel::new())
        }
        "commit" | "commit_as_seen" => |plain, on| plain.commit(&on.repo, "a commit", None, None, &Cancel::new()),
        "switch" | "switch_noticing" => |plain, on| plain.switch(&on.side, "feature/größe", None, &Cancel::new()),
        // (no file of that branch is a large one, so there is nothing to bring)
        "bring_large_files_for_switch" => |_, _| Ok(()),
        "merge_branch" | "merge_branch_noticing" => {
            |plain, on| plain.merge_branch(&on.side, "side", &on.id("side"), "feature/größe", None, &Cancel::new())
        }
        // (first the question whether one follows the other)
        "squash_commits" | "squash_commits_with" => |plain, on| {
            let commits = [on.id("side"), on.id("side~1")];
            git(plain, &on.fixture.side, &["merge-base", "--is-ancestor", &commits[1], &commits[0]])?;
            plain.squash_commits(&on.side, "side", &on.id("side"), &commits, "one commit", None)
        },
        "continue_cherry_pick" | "continue_cherry_pick_as_seen" => {
            |plain, on| done(plain.continue_cherry_pick(&on.stopped, None, &Cancel::new()))
        }
        "skip_cherry_pick" | "skip_cherry_pick_as_seen" => {
            |plain, on| done(plain.skip_cherry_pick(&on.stopped, None, &Cancel::new()))
        }
        "abort_cherry_pick" | "abort_cherry_pick_as_seen" | "abort_cherry_pick_noticing" => {
            |plain, on| done(plain.abort_cherry_pick_noticing(&on.stopped, None, &Cancel::new()))
        }
        "add_worktree" => |plain, on| {
            let path = slashed(&on.fixture.sandbox.path(&["added"]));
            git(plain, &on.fixture.repo, &["worktree", "add", "-b", "added", "--", &path, "main"])
        },
        "remove_worktree" => {
            |plain, on| git(plain, &on.fixture.repo, &["worktree", "remove", "--", &slashed(&on.fixture.side)])
        }
        "remove_worktree_with" | "remove_worktree_with_cancel" => |plain, on| {
            git(plain, &on.fixture.repo, &["worktree", "remove", "--force", "--", &slashed(&on.fixture.side)])
        },
        "fetch" | "fetch_with_progress" | "fetch_noticing" => |plain, on| git(plain, &on.fixture.repo, &["fetch"]),
        "pull" | "pull_with_progress" | "pull_noticing" => {
            |plain, on| git(plain, &on.fixture.repo, &["pull", "--ff-only"])
        }
        "push" | "push_with_progress" | "push_noticing" | "push_to_noticing" => {
            |plain, on| git(plain, &on.fixture.repo, &["push", "origin", "main"])
        }
        "rewrite_remote" | "rewrite_remote_noticing" => |plain, on| {
            let lease = format!("--force-with-lease=refs/heads/main:{}", on.id("refs/remotes/origin/main"));
            let what = format!("{}:refs/heads/main", on.id("main"));
            git(plain, &on.fixture.repo, &["push", &lease, "--", "origin", &what])
        },
        "initialize_submodules" => {
            |plain, on| git(plain, &on.fixture.repo, &["submodule", "update", "--init", "--recursive", "--", "library"])
        }
        "check_out_recorded_submodules" => {
            |plain, on| git(plain, &on.fixture.repo, &["submodule", "update", "--recursive", "--", "library"])
        }
        "check_out_latest_submodule" => {
            |plain, on| git(plain, &on.fixture.repo, &["submodule", "update", "--remote", "--", "library"])
        }
        "add_submodule" => |plain, on| {
            let address = slashed(&on.fixture.sandbox.path(&["library"]));
            done(plain.add_submodule(&on.repo, &address, "second", None, None, &Cancel::new()))
        },
        "remove_submodule" => |plain, on| {
            git(plain, &on.fixture.repo, &["submodule", "deinit", "--force", "--", "library"])?;
            git(plain, &on.fixture.repo, &["rm", "--quiet", "--", "library"])
        },
        "delete_branch" => |plain, on| plain.delete_branch(&on.repo, "gone"),
        "abort_merge" | "abort_merge_as_seen" => |plain, on| git(plain, &on.fixture.side, &["merge", "--abort"]),
        // (Git knows no merge there: its files go, and the merge is made again up to its conflict; it was begun before the
        // grafts were there)
        "finish_interrupted_merge" => |plain, on| {
            back_to_head(plain, &on.fixture.side)?;
            let mut variables = dated();
            variables.push(("GIT_GRAFT_FILE".to_string(), "no-grafts".to_string()));
            let again = Plain::with(variables).run(&on.fixture.side, &["merge", "main"]);
            anyhow::ensure!(again.code == 1, "no conflict: {}{}", again.output, again.error);
            std::fs::remove_file(note_of_a_merge(&on.fixture.side)).map_err(Into::into)
        },
        // (the note is the app's own: no command of Git takes it away)
        "forget_interrupted_merge" => {
            |_, on| std::fs::remove_file(note_of_a_merge(&on.fixture.side)).map_err(Into::into)
        }
        // (for Git the branch was never left: the files that the switch changed or made go back)
        "leave_stopped_switch" => |plain, on| {
            back_to_head(plain, &on.fixture.side)?;
            git(plain, &on.fixture.side, &["clean", "--quiet", "--force", "-d"])
        },
        // (forced twice, because it is locked while it is made; the branch stays)
        "remove_half_made_worktree" => |plain, on| {
            let half = slashed(&on.fixture.sandbox.path(&["half"]));
            git(plain, &on.fixture.repo, &["worktree", "remove", "--force", "--force", "--", &half])
        },
        // (Git without the program of Git LFS has no command: the content is put in the place of its pointer by hand)
        "download_large_files" => |_, on| {
            on.fixture.sandbox.write(&on.fixture.repo, "large.bin", "one\n");
            Ok(())
        },
        "create_branch" => |plain, on| plain.create_branch(&on.repo, "new"),
        "move_worktree" => |plain, on| {
            let (from, to) = (slashed(&on.fixture.side), slashed(&on.fixture.sandbox.path(&["moved"])));
            git(plain, &on.fixture.repo, &["worktree", "move", &from, &to])
        },
        "lock_worktree" => |plain, on| {
            git(plain, &on.fixture.repo, &["worktree", "lock", "--reason", "away", &slashed(&on.fixture.side)])
        },
        "unlock_worktree" => {
            |plain, on| git(plain, &on.fixture.repo, &["worktree", "unlock", &slashed(&on.fixture.side)])
        }
        "save_remote" | "forget_repository_sign_in" => {
            |plain, on| git(plain, &on.fixture.repo, &["remote", "add", "second", "https://example.com/second.git"])
        }
        "set_repository_sign_in" => |plain, on| {
            git(plain, &on.fixture.repo, &["remote", "add", "second", "https://example.com/second.git"])?;
            git(plain, &on.fixture.repo, &["config", "credential.https://example.com.useHttpPath", "true"])
        },
        "sync_submodule_url" => {
            |plain, on| git(plain, &on.fixture.repo, &["submodule", "sync", "--recursive", "--", "library"])
        }
        "turn_off_git_speed_ups" => {
            |plain, on| git(plain, &on.fixture.repo, &["config", "--unset-all", "core.untrackedCache"])
        }
        _ => return None,
    })
}

/// What differs between the write by the engine and by Git with `what` replaced. A refusal by name that changed nothing is
/// no difference when `may_refuse`.
fn twins_differ(row: &Row, what: Replaced, may_refuse: bool) -> Option<String> {
    let made = || {
        let scene = Scene::new(Kind::FilesSha1, "replaced");
        (row.before)(&scene);
        replace(&scene, what);
        scene
    };
    let ours = made();
    let before = formats::snapshot(&ours.fixture.sandbox.root);
    let outcome = (row.call)(&common::native(dated()), &ours);
    if let Err(error) = &outcome
        && may_refuse
        && unsupported(error).is_some()
    {
        let changed = differences(&ours, &before);
        return (!changed.is_empty()).then(|| format!("{} {what:?}: refused, but changed {changed:?}", row.name));
    }
    let Some(typed) = typed(row.name) else { return Some(format!("{} {what:?}: what does a person type?", row.name)) };
    let theirs = made();
    let untouched = left_behind(&theirs, &Ok(()));
    let answer = typed(&Plain::with(dated()), &theirs);
    let (left, right) = (left_behind(&ours, &outcome), left_behind(&theirs, &answer));
    // (two that were refused are alike, whatever the reasons: so it is written down what Git refuses)
    if answer.is_err() != GIT_REFUSES.contains(&row.name) {
        return Some(format!("{} {what:?}: does Git refuse this? {answer:?}; ours {outcome:?}", row.name));
    }
    // (two that did nothing are alike as well)
    if (right == untouched) != NOTHING_TO_SEE.contains(&row.name) {
        return Some(format!("{} {what:?}: is what Git does seen here? {answer:?}", row.name));
    }
    // (a line that is there twice on one side only is a difference, too)
    let only = |a: &[String], b: &[String]| {
        let mut others = b.to_vec();
        let mut is_there = |line: &String| others.iter().position(|other| other == line).map(|at| others.remove(at));
        a.iter().filter(|line| is_there(line).is_none()).cloned().collect::<Vec<_>>()
    };
    (left != right).then(|| {
        format!(
            "{} {what:?}: ours {outcome:?} {:#?}\nGit {answer:?} {:#?}",
            row.name,
            only(&left, &right),
            only(&right, &left)
        )
    })
}

const REPLACED: [Replaced; 5] =
    [Replaced::Commits, Replaced::Trees, Replaced::Files, Replaced::Parents, Replaced::Ancestor];

/// libgit2 does not read what `git replace` put in the place of an object. Before the guard a merge, a cherry-pick, a
/// switch, an undo, a squash, a stash, the staging of lines and others reported success with another result than Git's.
#[test]
fn with_replaced_objects_a_write_does_as_git_or_is_refused_by_name() {
    let cases = writes().into_iter().flat_map(|row| REPLACED.map(|what| (row.name, what))).collect();
    let wrong = in_turns(cases, |(name, what)| {
        let row = writes().into_iter().find(|row| row.name == name).unwrap();
        if PROVEN_WITH_REPLACED.contains(&name) {
            return twins_differ(&row, what, false);
        }
        let scene = Scene::new(Kind::FilesSha1, "replaced");
        (row.before)(&scene);
        replace(&scene, what);
        // packed or not
        if what == Replaced::Trees {
            run(&scene.fixture.repo, &["pack-refs", "--all"]);
        }
        let before = formats::snapshot(&scene.fixture.sandbox.root);
        let error = (row.call)(&common::native(dated()), &scene).err();
        let changed = differences(&scene, &before);
        let named = error.as_ref().is_some_and(|error| {
            unsupported(error).is_some()
                && (format!("{error:#}").contains("git replace") || REFUSED_FOR_EVERY_REPOSITORY.contains(&name))
        });
        (!named || !changed.is_empty()).then(|| format!("{name} {what:?}: {error:?}, changed {changed:?}"))
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// libgit2 follows `info/grafts`. Dropping a stash whose commit was grafted succeeded where Git refuses it.
#[test]
fn with_grafted_commits_a_write_does_as_git_or_is_refused_by_name() {
    let wrong = in_turns(writes(), |row| twins_differ(&row, Replaced::Grafts, true));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Other names for the replacements, or none of them, come from the environment. Nothing that reads objects goes on then.
#[test]
fn with_replacements_named_by_the_environment_a_write_is_refused() {
    let variables = [("GIT_REPLACE_REF_BASE", "refs/other/"), ("GIT_NO_REPLACE_OBJECTS", "1"), ("GIT_GRAFT_FILE", "x")];
    let cases = writes().into_iter().flat_map(|row| variables.map(|variable| (row.name, variable))).collect();
    let wrong = in_turns(cases, |(name, (variable, value))| {
        if PROVEN_WITH_REPLACED.contains(&name) {
            return None;
        }
        let row = writes().into_iter().find(|row| row.name == name).unwrap();
        let scene = Scene::new(Kind::FilesSha1, "variable");
        (row.before)(&scene);
        let before = formats::snapshot(&scene.fixture.sandbox.root);
        let error = (row.call)(&common::native([(variable.to_string(), value.to_string())]), &scene).err();
        let changed = differences(&scene, &before);
        let named = error.as_ref().is_some_and(|error| unsupported(error).is_some());
        (!named || !changed.is_empty()).then(|| format!("{name} {variable}: {error:?}, changed {changed:?}"))
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The repository of a submodule has replacements of its own: its files are not moved by commits Git reads otherwise.
#[test]
fn a_submodule_with_replaced_objects_is_left_alone() {
    let names = [
        "initialize_submodules",
        "check_out_recorded_submodules",
        "check_out_latest_submodule",
        "sync_submodule_url",
        "remove_submodule",
    ];
    // the tree of the submodule's commit, or of one that only its remote has: a removal brings no object and works then
    let cases = names.into_iter().flat_map(|name| [(name, true), (name, false)]);
    for (name, is_here) in cases {
        let scene = Scene::new(Kind::FilesSha1, "inside");
        let row = writes().into_iter().find(|row| row.name == name).unwrap();
        (row.before)(&scene);
        let modules = scene.repo.common_directory.join("modules").join("library");
        let other = common::run_input(&scene.fixture.repo, "", &["mktree"]);
        let from = if is_here { scene.fixture.repo.join("library") } else { scene.fixture.sandbox.path(&["library"]) };
        let tree = recorded(&from, &["rev-parse", "HEAD^{tree}"]);
        let folder = modules.join("refs").join("replace");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(tree.trim()), other).unwrap();
        // (removing one takes its locks before it looks, which changes the time of a folder)
        let kept = || {
            let files = formats::snapshot(&scene.fixture.sandbox.root).into_iter();
            files.map(|(path, (time, bytes))| (path, bytes.is_some().then_some(time), bytes)).collect::<Vec<_>>()
        };
        let before = kept();
        let done = (row.call)(&common::native([]), &scene);
        if name == "remove_submodule" && !is_here {
            done.unwrap_or_else(|error| panic!("{name}: {error:#}"));
            continue;
        }
        let error = done.expect_err(name);
        assert!(format!("{error:#}").contains("replace"), "{name}: {error:#}");
        assert!(kept() == before, "{name}: something changed");
    }
}

/// What the app disables follows the repository: at its opening, and at the next status after `git replace`.
#[test]
fn a_write_is_blocked_once_an_object_is_replaced() {
    for (what, write, reason) in [
        (Replaced::Trees, WriteKind::Commit, NOT_YET_WITH_REPLACED),
        (Replaced::Grafts, WriteKind::DropStash, NOT_YET_WITH_GRAFTS),
    ] {
        let scene = Scene::new(Kind::FilesSha1, "blocked");
        let git = common::native([]);
        let location = git.open(&scene.fixture.repo).unwrap();
        assert_eq!(git.write_blocked(&location, write), None);
        replace(&scene, what);
        // the status itself does not follow them yet either
        let _ = git.status(&location);
        assert_eq!(git.write_blocked(&location, write), Some(reason));
        assert_eq!(git.write_blocked(&location, WriteKind::CreateBranch), None);
        let again = common::native([]);
        let location = again.open(&scene.fixture.repo).unwrap();
        assert_eq!(again.write_blocked(&location, write), Some(reason));
    }
}
