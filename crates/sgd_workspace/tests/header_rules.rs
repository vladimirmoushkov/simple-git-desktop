//! Port of `HeaderRulesTests.cs`: `SyncRulesTests`, `WorktreeRulesTests`, `RepositoryRegistryTests` (the registry
//! half), `CloseGuardTests`, `CloneDialogTests` (without the settings' authentication slot, which is a seam here) and
//! `HeaderSelectorTests`. None of these starts Git.
//!
//! The settings halves live with the settings: `Removing_a_repository_forgets_…` is ported here for the registry
//! entries and in `tests/settings_shell.rs` for the identity and the saved authentication, and
//! `Saved_authentication_keeps_the_latest_per_remote…` is `saved_modes_follow_r32_rules` in
//! `settings/authentication_tests.rs` (see docs/RUST-TESTS.md).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AppContext as _, TestAppContext};
use sgd_core::{BranchReference, BranchTracking, RepositoryStatus, Worktree};
use sgd_workspace::commands::{
    self, CommandRegistry, changes_commands, repository_commands as ids, workspace_commands,
};
use sgd_workspace::dialogs::DialogService;
use sgd_workspace::dialogs::form::edit;
use sgd_workspace::header::{
    CloneDialog, CloseGuard, NewWorktreeDialog, RepositoryRegistry, SyncCardKind, SyncRules, SyncVerb, WorktreeRules,
};
use sgd_workspace::operations::{OperationOptions, OperationTracker};
use sgd_workspace::platform::OsFamily;
use sgd_workspace::selectors::{BranchItem, RepositoryItem, SelectorEvent, SelectorSource, SelectorViewModel};
use sgd_workspace::settings::{AppSettings, RecentRepository};
use sgd_workspace::shell::SyncViewModel;

const HEAD: &str = "0123456789012345678901234567890123456789";

fn origin() -> Vec<String> {
    vec!["origin".to_string()]
}

fn status(ahead: u32, behind: u32) -> RepositoryStatus {
    RepositoryStatus {
        head: Some(HEAD.into()),
        branch: Some("main".into()),
        upstream: Some("origin/main".into()),
        ahead,
        behind,
        ..RepositoryStatus::default()
    }
}

/// A path that is absolute on this system (the C# tests' `TestPaths.Rooted`).
fn rooted(path: &str) -> String {
    if cfg!(windows) {
        path.to_string()
    } else {
        let rest = path.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == ':').replace('\\', "/");
        if rest.starts_with('/') { rest } else { format!("/{rest}") }
    }
}

// ---------------------------------------------------------------------------------------------- SyncRulesTests

#[test]
fn nothing_open_hides_the_button() {
    let state = SyncRules::compute(None, true, Some(&origin()));
    assert_eq!(state.verb, SyncVerb::None);
    assert!(!state.is_visible());
    assert!(!state.can_fetch());
}

#[test]
fn the_verb_follows_r32() {
    // R32 order: resolve, (no remote: configure), push, pull, publish, fetch; level with the upstream fetches.
    struct Case(u32, u32, Option<&'static str>, Option<&'static str>, SyncVerb, &'static str, &'static str);
    let cases = [
        Case(1, 0, Some("origin/main"), Some("main"), SyncVerb::Push, "Push", "↑1"),
        Case(0, 3, Some("origin/main"), Some("main"), SyncVerb::Pull, "Pull", "↓3"),
        Case(0, 0, Some("origin/main"), Some("main"), SyncVerb::Fetch, "Fetch", ""),
        Case(0, 0, None, Some("main"), SyncVerb::Publish, "Publish", ""),
        Case(2, 1, Some("origin/main"), Some("main"), SyncVerb::Diverged, "Resolve", "↑2 ↓1"),
        Case(0, 0, None, None, SyncVerb::Fetch, "Fetch", ""),
        Case(12, 0, Some("origin/main"), Some("main"), SyncVerb::Push, "Push", "↑12"),
    ];
    for Case(ahead, behind, upstream, branch, verb, label, counts) in cases {
        let mut value = status(ahead, behind);
        value.upstream = upstream.map(String::from);
        value.branch = branch.map(String::from);
        let state = SyncRules::compute(Some(&value), true, Some(&origin()));
        assert_eq!(state.verb, verb, "{ahead} {behind} {upstream:?} {branch:?}");
        assert_eq!(state.label, label);
        assert_eq!(state.counts, counts);
    }
}

#[test]
fn level_with_the_upstream_the_verb_is_fetch_and_pull_stays_in_the_menu() {
    let state = SyncRules::compute(Some(&status(0, 0)), true, Some(&origin()));
    assert_eq!(state.verb, SyncVerb::Fetch);
    assert_eq!(state.label, "Fetch");
    assert_eq!(state.icon, "IconFetch");
    assert_eq!(state.tooltip, "Fetch from origin\n0 ahead · 0 behind origin/main at last fetch");
    assert_eq!(state.card, SyncCardKind::UpToDate);
    assert_eq!(state.summary, "Up to date with origin/main");
    assert!(state.can_fetch());
    assert!(state.can_pull());
    assert!(state.push_blocked.as_deref().unwrap().contains("Nothing to push"));
    let behind = SyncRules::compute(Some(&status(0, 1)), true, Some(&origin()));
    assert_eq!(behind.verb, SyncVerb::Pull);
    let mut unpublished = status(0, 0);
    unpublished.upstream = None;
    assert_eq!(SyncRules::compute(Some(&unpublished), true, Some(&origin())).verb, SyncVerb::Publish);
    unpublished.branch = None;
    assert_eq!(SyncRules::compute(Some(&unpublished), true, Some(&origin())).card, SyncCardKind::Message);
}

#[test]
fn conflicts_are_resolved_in_the_app_and_only_what_it_cannot_continue_goes_to_a_terminal() {
    let mut value = status(0, 0);
    value.operation = Some("Merge in progress".into());
    let clean = SyncRules::compute(Some(&value), true, Some(&origin()));
    assert_eq!((clean.verb, clean.label.as_str()), (SyncVerb::Commit, "Commit"));
    assert!(clean.tooltip.starts_with("Merge in progress. Commit to finish the merge"), "{}", clean.tooltip);
    assert!(!clean.can_pull() && !clean.can_push() && !clean.can_rewrite());
    value.changes.push(sgd_core::Change {
        path: "a.txt".into(),
        old_path: None,
        index_code: 'U',
        worktree_code: 'U',
        is_untracked: false,
        is_unmerged: true,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    });
    let state = SyncRules::compute(Some(&value), true, Some(&origin()));
    assert_eq!(state.verb, SyncVerb::Resolve);
    assert_eq!(state.counts, "");
    assert!(state.tooltip.starts_with("Merge in progress"));
    assert!(!state.can_pull());
    assert!(!state.can_push());
    assert!(!state.can_rewrite());

    let conflicted = std::mem::take(&mut value.changes);
    // (the operation, with a file in conflict, the verb, its command, the tooltip's end)
    let (here, terminal) = (changes_commands::SHOW_CONFLICTS, workspace_commands::OPEN_TERMINAL);
    for (operation, conflict, verb, command, says) in [
        ("Merge in progress", true, SyncVerb::Resolve, here, "Resolve, then commit"),
        ("Merge in progress", false, SyncVerb::Commit, changes_commands::COMMIT, "Commit to finish the merge"),
        ("Cherry-pick in progress", true, SyncVerb::Resolve, here, "Continue or abort it below the header"),
        ("Cherry-pick in progress", false, SyncVerb::Resolve, here, "Continue or abort it below the header"),
        ("Rebase in progress", true, SyncVerb::Resolve, here, "Resolve the conflicts, then continue in a terminal"),
        ("Rebase in progress", false, SyncVerb::Continue, terminal, "Continue in a terminal"),
    ] {
        value.operation = Some(operation.into());
        value.changes = if conflict { conflicted.clone() } else { Vec::new() };
        // (a branch that has diverged as well: the operation comes first)
        for (ahead, behind) in [(0, 0), (1, 1)] {
            (value.ahead, value.behind) = (ahead, behind);
            let state = SyncRules::compute(Some(&value), true, Some(&origin()));
            assert_eq!(state.verb, verb, "{operation}, conflict {conflict}");
            assert_eq!(SyncViewModel::verb_command(&state), Some(command), "{operation}, conflict {conflict}");
            assert!(state.tooltip.starts_with(&format!("{operation}. {says}\n")), "{}", state.tooltip);
        }
    }
    let diverged = SyncRules::compute(Some(&status(1, 1)), true, Some(&origin()));
    assert_eq!(SyncViewModel::verb_command(&diverged), Some(ids::RESOLVE_DIVERGED));
}

#[test]
fn without_remotes_the_verb_is_add_remote() {
    let mut value = status(0, 0);
    value.upstream = None;
    let state = SyncRules::compute(Some(&value), true, Some(&[]));
    assert_eq!(state.verb, SyncVerb::Configure);
    assert_eq!(state.label, "Add remote…");
    assert_eq!(state.fetch_blocked.as_deref(), Some("Add a remote first"));
    assert!(state.tooltip.contains("Local only"));
}

#[test]
fn unknown_remotes_show_a_neutral_pending_state_not_add_remote() {
    // Inconsistency 11: R32 showed "Add remote…" until the remotes were read.
    let mut value = status(0, 0);
    value.upstream = None;
    let state = SyncRules::compute(Some(&value), true, None);
    assert_eq!(state.verb, SyncVerb::Pending);
    assert!(!state.is_actionable());
    assert_eq!(state.fetch_blocked.as_deref(), Some(SyncRules::READING_REMOTES));
    // A verb that does not depend on remotes is shown at once.
    assert_eq!(SyncRules::compute(Some(&status(1, 1)), true, None).verb, SyncVerb::Diverged);
}

#[test]
fn a_bare_repository_fetches_and_never_pulls_or_pushes() {
    let value = RepositoryStatus { head: Some(HEAD.into()), ..RepositoryStatus::default() };
    let state = SyncRules::compute(Some(&value), false, Some(&origin()));
    assert_eq!(state.verb, SyncVerb::Fetch);
    assert!(state.tooltip.contains("Bare repository"));
    assert!(!state.can_pull());
    assert!(!state.can_push());
    assert!(state.can_fetch());
}

#[test]
fn push_is_blocked_with_a_reason_when_it_cannot_succeed() {
    let blocked = |value: &RepositoryStatus| {
        SyncRules::compute(Some(value), true, Some(&origin())).push_blocked.unwrap_or_default()
    };
    assert!(blocked(&status(0, 2)).contains("Pull first"));
    assert!(blocked(&status(0, 0)).contains("Nothing to push"));
    let mut empty = status(0, 0);
    empty.upstream = None;
    empty.head = None;
    assert!(blocked(&empty).contains("no commits"));
    let mut unpublished = status(0, 0);
    unpublished.upstream = None;
    let publish = SyncRules::compute(Some(&unpublished), true, Some(&origin()));
    assert!(publish.can_push());
    assert!(publish.push_publishes);
    let diverged = SyncRules::compute(Some(&status(1, 1)), true, Some(&origin()));
    assert!(diverged.pull_blocked.as_deref().unwrap().contains("diverged"));
}

#[test]
fn rewrite_is_offered_behind_one_to_five_and_ahead_at_most_five() {
    // Inconsistency 1: the item follows the handler's rule, so a diverged branch within 5 commits is eligible.
    for (ahead, behind, expected) in [
        (0, 1, true),
        (0, 5, true),
        (1, 1, true),
        (5, 5, true),
        (0, 0, false),
        (3, 0, false),
        (0, 6, false),
        (6, 1, false),
    ] {
        assert_eq!(SyncRules::can_rewrite(&status(ahead, behind), true, true), expected, "{ahead} {behind}");
        assert_eq!(
            SyncRules::compute(Some(&status(ahead, behind)), true, Some(&origin())).can_rewrite(),
            expected,
            "{ahead} {behind}"
        );
    }
}

#[test]
fn rewrite_needs_a_tracked_branch_a_head_a_worktree_and_no_operation() {
    let mut value = status(0, 1);
    value.upstream = None;
    assert!(!SyncRules::can_rewrite(&value, true, true));
    let mut value = status(0, 1);
    value.branch = None;
    assert!(!SyncRules::can_rewrite(&value, true, true));
    let mut value = status(0, 1);
    value.head = None;
    assert!(!SyncRules::can_rewrite(&value, true, true));
    let mut value = status(0, 1);
    value.operation = Some("Rebase in progress".into());
    assert!(!SyncRules::can_rewrite(&value, true, true));
    assert!(!SyncRules::can_rewrite(&status(0, 1), false, true));
    assert!(!SyncRules::can_rewrite(&status(0, 1), true, false));
}

#[gpui::test]
fn the_view_model_relabels_push_as_publish_and_routes_the_primary_segment(cx: &mut TestAppContext) {
    let registry = cx.new(|_| {
        let mut registry = CommandRegistry::new(OsFamily::Windows);
        commands::register_all(&mut registry).expect("the shell's registrations are valid");
        registry
    });
    let mut sync = SyncViewModel::new();
    let handler = SyncViewModel::primary_handler(sync.cell());
    registry.update(cx, |r, cx| r.set_handler(ids::SYNC_PRIMARY, handler, cx));
    let mut unpublished = status(0, 0);
    unpublished.upstream = None;
    fn apply(
        cx: &mut TestAppContext,
        registry: &gpui::Entity<CommandRegistry>,
        sync: &mut SyncViewModel,
        value: &RepositoryStatus,
        remotes: Option<&[String]>,
    ) -> Option<&'static str> {
        let state = SyncRules::compute(Some(value), true, remotes);
        cx.update(|cx| sync.apply(state.clone(), registry, cx));
        SyncViewModel::verb_command(&state)
    }
    let label = |cx: &mut TestAppContext| registry.read_with(cx, |r, _| r.get(ids::PUSH).unwrap().label().to_string());

    let remotes = origin();
    assert_eq!(apply(cx, &registry, &mut sync, &unpublished, Some(&remotes)), Some(ids::PUSH));
    assert_eq!(label(cx), "Publish…");
    apply(cx, &registry, &mut sync, &status(1, 0), Some(&remotes));
    assert_eq!(label(cx), "Push");
    assert_eq!(apply(cx, &registry, &mut sync, &unpublished, Some(&[])), Some(sgd_workspace::shell::CONFIGURE_REMOTE));
    assert_eq!(apply(cx, &registry, &mut sync, &status(1, 1), Some(&remotes)), Some(ids::RESOLVE_DIVERGED));
    assert_eq!(apply(cx, &registry, &mut sync, &unpublished, None), None);
    let tooltip = registry.read_with(cx, |r, _| r.get(ids::SYNC_PRIMARY).unwrap().tooltip().to_string());
    assert_eq!(tooltip, SyncRules::READING_REMOTES);
}

// ---------------------------------------------------------------------------------------------- WorktreeRulesTests

fn tree(path: &str, main: bool, bare: bool, locked: bool, prunable: bool) -> Worktree {
    let branch = if bare { None } else { Some("b".to_string()) };
    Worktree {
        path: PathBuf::from(path),
        head: Some("0123456789".into()),
        is_detached: branch.is_none(),
        branch,
        is_main: main,
        is_bare: bare,
        is_locked: locked,
        lock_reason: locked.then(|| "why".to_string()),
        is_prunable: prunable,
        prune_reason: prunable.then(|| "gone".to_string()),
        removal_pending: false,
    }
}

#[test]
fn worktree_actions_follow_r32_per_row() {
    let main = tree(&rooted(r"C:\r\main"), true, false, false, false);
    let bare = tree(&rooted(r"C:\r\repo.git"), true, true, false, false);
    let linked = tree(&rooted(r"C:\r\wt"), false, false, false, false);
    let locked = tree(&rooted(r"C:\r\locked"), false, false, true, false);
    let missing = tree(&rooted(r"C:\r\gone"), false, false, false, true);
    // (the folder of a missing one can have been moved: "Move…" asks where it is, unless "Delete…" finishes its removal)
    let removed = Worktree { removal_pending: true, ..missing.clone() };
    assert!(WorktreeRules::can_move(&missing) && !WorktreeRules::can_move(&removed));
    assert!(WorktreeRules::can_delete(&removed));
    for tree in [&main, &bare, &missing] {
        assert!(!WorktreeRules::can_lock(tree));
        assert!(tree.is_prunable || !WorktreeRules::can_move(tree));
        assert!(!WorktreeRules::can_unlock(tree));
        assert!(!WorktreeRules::can_delete(tree));
    }
    assert!(WorktreeRules::can_lock(&linked) && WorktreeRules::can_move(&linked) && WorktreeRules::can_delete(&linked));
    assert!(!WorktreeRules::can_unlock(&linked));
    assert!(WorktreeRules::can_unlock(&locked));
    assert!(
        !(WorktreeRules::can_lock(&locked) || WorktreeRules::can_move(&locked) || WorktreeRules::can_delete(&locked))
    );
}

#[test]
fn deleting_the_open_worktree_falls_back_to_the_main_checkout_or_another_present_one() {
    let main = tree(&rooted(r"C:\r\main"), true, false, false, false);
    let a = tree(&rooted(r"C:\r\a"), false, false, false, false);
    let b = tree(&rooted(r"C:\r\b"), false, false, false, false);
    let gone = tree(&rooted(r"C:\r\gone"), false, false, false, true);
    let all = [main.clone(), a.clone(), b.clone()];
    assert_eq!(WorktreeRules::delete_fallback(&all, &a), Some(&all[0]));
    let main_missing = Worktree { is_prunable: true, ..main.clone() };
    let some = [main_missing, a.clone(), gone.clone(), b.clone()];
    assert_eq!(WorktreeRules::delete_fallback(&some, &a), Some(&some[3]));
    let none = [gone, a.clone()];
    assert_eq!(WorktreeRules::delete_fallback(&none, &a), None);
}

fn temp_folder(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "simplegit-header-rules-{}-{name}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn move_puts_the_worktree_inside_an_existing_folder_and_refuses_an_existing_target() {
    let root = temp_folder("move");
    let tree = tree(&root.join("wt").display().to_string(), false, false, false, false);
    std::fs::create_dir_all(root.join("parent")).unwrap();
    let text = |path: &Path| path.display().to_string();
    assert_eq!(
        WorktreeRules::move_destination(&tree, &text(&root.join("parent"))).unwrap(),
        root.join("parent").join("wt")
    );
    assert_eq!(WorktreeRules::move_destination(&tree, &text(&root.join("new-name"))).unwrap(), root.join("new-name"));
    std::fs::create_dir_all(root.join("parent").join("wt")).unwrap();
    let error = WorktreeRules::move_destination(&tree, &text(&root.join("parent"))).unwrap_err();
    assert_eq!(error.to_string(), "An item already exists at the destination path.");
    assert!(WorktreeRules::move_destination(&tree, "  ").is_err());
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn a_new_folder_must_be_missing_or_empty() {
    let root = temp_folder("folder");
    let text = |path: &Path| path.display().to_string();
    assert_eq!(WorktreeRules::new_folder_problem(&text(&root.join("new"))), None);
    assert_eq!(WorktreeRules::new_folder_problem(&text(&root)), None);
    std::fs::write(root.join("file.txt"), "x").unwrap();
    assert!(WorktreeRules::new_folder_problem(&text(&root)).is_some());
    assert!(WorktreeRules::new_folder_problem(&text(&root.join("file.txt"))).is_some());
    std::fs::remove_dir_all(&root).ok();
}

// ---------------------------------------------------------------------------------------------- RepositoryRegistryTests

#[test]
fn removing_a_repository_forgets_its_entries() {
    let mut settings = AppSettings::default();
    let orchard = rooted(r"C:\dev\orchard\.git");
    let atlas = rooted(r"C:\dev\atlas\.git");
    settings.recent.push(RecentRepository::new(
        orchard.clone(),
        rooted(r"C:\dev\orchard"),
        rooted(r"C:\dev\wt\hotfix"),
        Some("Orchard"),
    ));
    settings.recent.push(RecentRepository::new(atlas.clone(), rooted(r"C:\dev\atlas"), rooted(r"C:\dev\atlas"), None));
    settings.recent.push(RecentRepository::new(
        format!("{}/", orchard.replace('\\', "/")),
        rooted(r"C:\dev\orchard"),
        rooted(r"C:\dev\orchard"),
        None,
    ));
    // Paths compare as PathKeys does: ignoring case on Windows and macOS, with case on Linux; a trailing separator
    // never matters.
    let other_case = rooted(r"C:\DEV\Orchard\.git\");
    let removed = if cfg!(target_os = "linux") {
        assert_eq!(RepositoryRegistry::remove_entry(&mut settings, &other_case), None);
        assert_eq!(settings.recent.len(), 3);
        rooted(r"C:\dev\orchard\.git\")
    } else {
        other_case
    };
    assert_eq!(RepositoryRegistry::remove_entry(&mut settings, &removed), Some("Orchard".to_string()));
    let left: Vec<&str> = settings.recent.iter().map(|entry| entry.common_directory.as_str()).collect();
    assert_eq!(left, [atlas.as_str()]);
    assert_eq!(RepositoryRegistry::remove_entry(&mut settings, &rooted(r"C:\dev\nothing\.git")), None);
}

#[test]
fn the_clone_folder_is_named_after_the_repository() {
    for (url, name) in [
        ("https://github.com/team/orchard.git", Some("orchard")),
        ("https://github.com/team/orchard/", Some("orchard")),
        ("git@github.com:team/orchard.git", Some("orchard")),
        ("ssh://git@host:22/srv/atlas.git", Some("atlas")),
        (r"C:\repos\site.git", Some("site")),
        ("  ", None),
    ] {
        assert_eq!(RepositoryRegistry::repository_name_from_url(Some(url)).as_deref(), name, "{url}");
    }
}

#[test]
fn worktree_folders_are_suggested_next_to_the_main_checkout() {
    let suggested =
        RepositoryRegistry::suggest_worktree_folder(&rooted(r"C:\dev\orchard"), "orchard", "feature/redirect-cleanup");
    let expected = Path::new(&rooted(r"C:\dev")).join("orchard-redirect-cleanup");
    assert_eq!(Path::new(&suggested), expected);
    assert_eq!(RepositoryRegistry::slug("x/a b"), "a-b");
}

#[test]
fn branch_names_are_checked_before_a_write() {
    for (name, valid) in [
        ("feature/x", true),
        ("release-1.2", true),
        ("", false),
        ("has space", false),
        ("-dash", false),
        ("a..b", false),
        ("a.lock", false),
        ("a/", false),
        ("a/.hidden", false),
        ("a~1", false),
        ("HEAD", false),
        ("x@{y", false),
    ] {
        assert_eq!(RepositoryRegistry::branch_name_problem(Some(name)).is_none(), valid, "{name:?}");
    }
}

// ---------------------------------------------------------------------------------------------- CloseGuardTests

fn tracker_and_guard(cx: &mut TestAppContext) -> (gpui::Entity<OperationTracker>, gpui::Entity<CloseGuard>) {
    let tracker = cx.new(OperationTracker::new);
    let guard = {
        let tracker = tracker.clone();
        cx.new(|cx| CloseGuard::new(tracker, None, cx))
    };
    (tracker, guard)
}

#[gpui::test]
fn closing_is_immediate_without_a_write_and_cancels_reads(cx: &mut TestAppContext) {
    let (tracker, guard) = tracker_and_guard(cx);
    let read = tracker
        .update(cx, |t, cx| t.start("Reading commits…", OperationOptions::BACKGROUND_READ, cx))
        .expect("a read starts");
    let closed = cx.update(|cx| CloseGuard::request_close(&guard, Box::new(|_| panic!("not deferred")), cx));
    assert!(closed);
    assert!(read.is_cancelled());
}

#[gpui::test]
fn a_cancellable_write_is_cancelled_and_the_window_closes_when_it_stopped(cx: &mut TestAppContext) {
    let (tracker, guard) = tracker_and_guard(cx);
    let fetch =
        tracker.update(cx, |t, cx| t.start("Fetching…", OperationOptions::TRANSFER, cx)).expect("a write starts");
    let closed = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = closed.clone();
    let now = cx.update(|cx| CloseGuard::request_close(&guard, Box::new(move |_| counter.set(counter.get() + 1)), cx));
    assert!(!now);
    assert!(fetch.is_cancelled());
    assert_eq!(closed.get(), 0);
    tracker.update(cx, |t, cx| t.cancelled(fetch.id(), cx));
    a_moment_later(cx);
    assert_eq!(closed.get(), 1);
    assert!(!guard.read_with(cx, |g, _| g.is_close_pending()));
}

#[gpui::test]
fn a_write_that_must_finish_finishes_first_and_says_the_window_will_close(cx: &mut TestAppContext) {
    let (tracker, guard) = tracker_and_guard(cx);
    let push = tracker
        .update(cx, |t, cx| t.start("Pushing main…", OperationOptions::UNCANCELLABLE_WRITE, cx))
        .expect("a write starts");
    let closed = std::rc::Rc::new(std::cell::Cell::new(0));
    for _ in 0..2 {
        let counter = closed.clone();
        let now =
            cx.update(|cx| CloseGuard::request_close(&guard, Box::new(move |_| counter.set(counter.get() + 1)), cx));
        assert!(!now);
    }
    assert!(!push.is_cancelled());
    let text = tracker.read_with(cx, |t, _| t.running()[0].text().to_string());
    assert_eq!(text, format!("Pushing main…{}", CloseGuard::CLOSING_SUFFIX));
    // A read starting meanwhile does not close the window early; finishing the write does.
    let read = tracker
        .update(cx, |t, cx| t.start("Refreshing…", OperationOptions::BACKGROUND_READ, cx))
        .expect("a read starts");
    tracker.update(cx, |t, cx| t.complete(read.id(), None, Vec::new(), cx));
    a_moment_later(cx);
    assert_eq!(closed.get(), 0);
    tracker.update(cx, |t, cx| t.complete(push.id(), None, Vec::new(), cx));
    a_moment_later(cx);
    assert_eq!(closed.get(), 1);
}

/// The guard's moment after the last write has passed.
fn a_moment_later(cx: &mut TestAppContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
}

/// Asks the guard to close; the counter says how often the window went.
fn close(
    cx: &mut TestAppContext,
    guard: &gpui::Entity<CloseGuard>,
    closed: &std::rc::Rc<std::cell::Cell<i32>>,
) -> bool {
    let closed = closed.clone();
    cx.update(|cx| CloseGuard::request_close(guard, Box::new(move |_| closed.set(closed.get() + 1)), cx))
}

/// The rule goes by the kind of the write, not by whether Cancel is offered.
#[gpui::test]
fn closing_waits_for_every_local_write_and_cancels_only_what_a_server_is_waited_for(cx: &mut TestAppContext) {
    for (options, waited) in [
        (OperationOptions::WRITE, true),
        (OperationOptions::UNCANCELLABLE_WRITE, true),
        (OperationOptions::TRANSFER, false),
    ] {
        let (tracker, guard) = tracker_and_guard(cx);
        let closed = std::rc::Rc::default();
        let write = tracker.update(cx, |t, cx| t.start("Working…", options, cx)).expect("a write starts");
        assert!(!close(cx, &guard, &closed));
        assert_eq!(!write.is_cancelled(), waited, "{options:?}");
        let (text, can_cancel) =
            tracker.read_with(cx, |t, _| (t.running()[0].text().to_string(), t.running()[0].can_cancel()));
        let expected = if waited { "Working… · closing when done" } else { "Cancelling…" };
        assert_eq!((text.as_str(), can_cancel), (expected, waited && options.can_cancel));
        // The text that the work reports meanwhile says it too.
        write.report(Some("Still working…"), None);
        cx.run_until_parked();
        let text = tracker.read_with(cx, |t, _| t.running()[0].text().to_string());
        assert_eq!(text, if waited { "Still working… · closing when done" } else { "Cancelling…" });
        tracker.update(cx, |t, cx| match waited {
            true => t.complete(write.id(), None, Vec::new(), cx),
            false => t.cancelled(write.id(), cx),
        });
        a_moment_later(cx);
        assert_eq!(closed.get(), 1, "{options:?}");
    }
}

/// A pull that has come to the merge changes files here: it is waited for from there on, also while it is signed.
#[gpui::test]
fn closing_waits_for_a_transfer_that_has_come_to_its_local_part(cx: &mut TestAppContext) {
    for signing in [false, true] {
        let (tracker, guard) = tracker_and_guard(cx);
        let pull =
            tracker.update(cx, |t, cx| t.start("Pulling…", OperationOptions::TRANSFER, cx)).expect("a write starts");
        match signing {
            true => pull.wait_for_program("Waiting for your signing program…"),
            false => pull.enter_finishing(Some("Finishing…")),
        }
        cx.run_until_parked();
        assert!(!close(cx, &guard, &std::rc::Rc::default()));
        assert!(!pull.is_cancelled(), "signing: {signing}");
    }
}

/// After an error, and after a Cancel of the person's own, the window stays and the row says what happened.
#[gpui::test]
fn the_window_stays_when_the_write_it_waited_for_failed_or_was_cancelled(cx: &mut TestAppContext) {
    for cancelled in [false, true] {
        let (tracker, guard) = tracker_and_guard(cx);
        let closed = std::rc::Rc::default();
        let commit = tracker.update(cx, |t, cx| t.start("Committing…", OperationOptions::WRITE, cx)).unwrap();
        assert!(!close(cx, &guard, &closed));
        if cancelled {
            assert!(tracker.update(cx, |t, cx| t.cancel(cx)), "Cancel is still offered");
            tracker.update(cx, |t, cx| t.cancelled(commit.id(), cx));
        } else {
            tracker.update(cx, |t, cx| t.fail_with(commit.id(), &anyhow::anyhow!("The hook said no."), cx));
        }
        a_moment_later(cx);
        assert_eq!(closed.get(), 0, "cancelled: {cancelled}");
        assert!(!guard.read_with(cx, |guard, _| guard.is_close_pending()));
        tracker.read_with(cx, |t, _| match cancelled {
            true => assert_eq!(t.notice().map(|notice| notice.as_ref()), Some("Cancelled")),
            false => {
                let error = t.error().expect("the error is shown");
                assert_eq!(
                    (error.summary.as_str(), error.operation.as_deref()),
                    ("The hook said no.", Some("Committing…"))
                );
            }
        });
        // The next close goes at once.
        assert!(close(cx, &guard, &closed));
    }
}

/// Cancel first and Close after it: the person knows of the Cancel, and the window goes when the write has ended.
#[gpui::test]
fn the_window_goes_after_a_write_that_was_cancelled_before(cx: &mut TestAppContext) {
    for cancel_after_the_first_close in [false, true] {
        let (tracker, guard) = tracker_and_guard(cx);
        let closed = std::rc::Rc::default();
        let commit = tracker.update(cx, |t, cx| t.start("Committing…", OperationOptions::WRITE, cx)).unwrap();
        if cancel_after_the_first_close {
            assert!(!close(cx, &guard, &closed));
        }
        assert!(tracker.update(cx, |t, cx| t.cancel(cx)));
        assert!(!close(cx, &guard, &closed), "closed before the write had ended");
        tracker.update(cx, |t, cx| t.cancelled(commit.id(), cx));
        a_moment_later(cx);
        assert_eq!(closed.get(), 1, "Cancel after a first close: {cancel_after_the_first_close}");
    }
}

/// What follows a write is waited for as well: another write it starts, and what the window's own parts still do.
#[gpui::test]
fn the_window_waits_for_what_follows_the_write(cx: &mut TestAppContext) {
    let (tracker, guard) = tracker_and_guard(cx);
    let closed = std::rc::Rc::default();
    let busy = std::rc::Rc::new(std::cell::Cell::new(true));
    let seen = busy.clone();
    guard.update(cx, |guard, _| guard.wait_also(move |_| seen.get()));
    let first = tracker.update(cx, |t, cx| t.start("Stashing…", OperationOptions::WRITE, cx)).unwrap();
    assert!(!close(cx, &guard, &closed));
    tracker.update(cx, |t, cx| t.complete(first.id(), None, Vec::new(), cx));
    cx.run_until_parked();
    let second = tracker.update(cx, |t, cx| t.start("Switching…", OperationOptions::WRITE, cx)).unwrap();
    a_moment_later(cx);
    assert_eq!(closed.get(), 0, "closed between two writes");
    let text = tracker.read_with(cx, |t, _| t.running()[0].text().to_string());
    assert_eq!(text, "Switching… · closing when done");
    tracker.update(cx, |t, cx| t.complete(second.id(), None, Vec::new(), cx));
    a_moment_later(cx);
    assert_eq!(closed.get(), 0, "closed before the message was cleared");
    busy.set(false);
    a_moment_later(cx);
    assert_eq!(closed.get(), 1);
}

/// A question that comes at the end of the write keeps the window; one that was open at the close does not, nor one that
/// was there when the person closed a second time.
#[gpui::test]
fn a_question_at_the_end_of_the_write_keeps_the_window(cx: &mut TestAppContext) {
    for (before, after, again, goes) in
        [(false, true, false, false), (true, false, false, true), (false, true, true, true)]
    {
        let tracker = cx.new(OperationTracker::new);
        let dialogs = cx.new(|_| DialogService::new());
        let guard = {
            let (tracker, dialogs) = (tracker.clone(), dialogs.clone());
            cx.new(|cx| CloseGuard::new(tracker, Some(dialogs), cx))
        };
        let ask = |cx: &mut TestAppContext| {
            dialogs.update(cx, |dialogs, cx| drop(dialogs.show_message("A question", "Anything?", None, false, cx)));
        };
        let closed = std::rc::Rc::default();
        if before {
            ask(cx);
        }
        let write = tracker.update(cx, |t, cx| t.start("Undoing…", OperationOptions::WRITE, cx)).unwrap();
        assert!(!close(cx, &guard, &closed));
        if after {
            ask(cx);
        }
        if again {
            assert!(!close(cx, &guard, &closed));
        }
        tracker.update(cx, |t, cx| t.complete(write.id(), None, Vec::new(), cx));
        a_moment_later(cx);
        assert_eq!(closed.get(), i32::from(goes), "before: {before}, after: {after}, closed again: {again}");
        let says_that_it_closes =
            tracker.read_with(cx, |t, _| t.notice().is_some_and(|notice| notice == CloseGuard::CLOSING_NOTICE));
        assert!(goes || !says_that_it_closes, "the window stays and says that it closes");
    }
}

// ---------------------------------------------------------------------------------------------- CloneDialogTests

#[gpui::test]
fn the_clone_dialog_suggests_the_destination_from_the_url(cx: &mut TestAppContext) {
    let parent = rooted(r"C:\dev");
    let dialog = cx.new(|cx| CloneDialog::new(Some(parent.clone()), None, false, OsFamily::Windows, cx));
    dialog.update(cx, |dialog, cx| {
        let url = dialog.url;
        edit(dialog, cx, |form| form.set_text(url, "https://github.com/team/orchard.git"));
    });
    let destination = dialog.read_with(cx, |dialog, _| dialog.destination_text());
    assert_eq!(Path::new(&destination), Path::new(&parent).join("orchard"));
    assert_eq!(dialog.read_with(cx, |dialog, cx| dialog.authentication(cx)), None);
}

// ---------------------------------------------------------------------------------------------- HeaderSelectorTests

#[test]
fn branch_rows_show_upstream_counts_and_where_they_are_checked_out() {
    let main = rooted(r"C:\main");
    let item = BranchItem::new(
        BranchReference { name: "feature/x".into(), worktree_path: Some(PathBuf::from(rooted(r"C:\wt\x"))) },
        false,
        Some(&main),
        Some(BranchTracking { upstream: "origin/feature/x".into(), ahead: Some(1), behind: Some(2) }),
    );
    assert_eq!(item.item.detail.as_deref(), Some("origin ↑1 ↓2"));
    let other = BranchItem::new(
        BranchReference { name: "x".into(), worktree_path: None },
        false,
        None,
        Some(BranchTracking { upstream: "upstream/other".into(), ahead: Some(3), behind: Some(0) }),
    );
    assert_eq!(other.item.detail.as_deref(), Some("upstream/other ↑3"));
    assert_eq!(item.item.subtitle.as_deref(), Some("Checked out in x"));
    assert!(item.is_checked_out_elsewhere(Some(&main)));
    assert!(!item.is_checked_out_elsewhere(Some(&format!("{}{}", rooted(r"C:\wt\x"), std::path::MAIN_SEPARATOR))));
    let gone = BranchItem::new(
        BranchReference { name: "old".into(), worktree_path: None },
        false,
        Some(&main),
        Some(BranchTracking { upstream: "origin/old".into(), ahead: None, behind: None }),
    );
    assert_eq!(gone.item.detail.as_deref(), Some("origin/old (gone)"));
    let local =
        BranchItem::new(BranchReference { name: "local".into(), worktree_path: None }, false, Some(&main), None);
    assert_eq!(local.item.detail, None);
}

fn branch_rows(current: &str) -> Vec<Arc<BranchItem>> {
    ["alpha", "beta", "gamma", "delta"]
        .iter()
        .map(|name| {
            Arc::new(BranchItem::new(
                BranchReference { name: (*name).into(), worktree_path: None },
                *name == current,
                None,
                None,
            ))
        })
        .collect()
}

fn branch_selector(cx: &mut TestAppContext) -> gpui::Entity<SelectorViewModel<BranchItem>> {
    cx.new(|_| {
        SelectorViewModel::new(
            "Branches",
            "Filter",
            "None",
            &[],
            SelectorSource {
                prepare_stamp: None,
                prepare_read: None,
                accept: std::rc::Rc::new(|_, _| {}),
                before_open: None,
            },
        )
    })
}

fn highlighted(selector: &gpui::Entity<SelectorViewModel<BranchItem>>, cx: &mut TestAppContext) -> Option<String> {
    selector.read_with(cx, |s, _| s.highlighted().map(|item| item.item.key.clone()))
}

#[gpui::test]
fn a_flyout_opens_on_the_current_item_even_when_its_cached_rows_marked_another(cx: &mut TestAppContext) {
    let selector = branch_selector(cx);
    selector.update(cx, |s, cx| s.set_items(branch_rows("gamma"), None, cx));
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("gamma"));

    // The cached rows marked "beta" current; the re-read rows mark "delta": the highlight follows to "delta".
    selector.update(cx, |s, cx| {
        s.closed(cx);
        s.set_items(branch_rows("beta"), None, cx);
    });
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("beta"));
    selector.update(cx, |s, cx| s.set_items(branch_rows("delta"), None, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("delta"));

    // A highlight the user moved stays on its row when the rows are re-read.
    selector.update(cx, |s, cx| s.move_by(-1, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("gamma"));
    selector.update(cx, |s, cx| s.set_items(branch_rows("delta"), None, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("gamma"));

    // Typing moves it to the first match; clearing the filter goes back to the current item.
    selector.update(cx, |s, cx| s.set_filter("a", cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("alpha"));
    selector.update(cx, |s, cx| s.set_filter("", cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("delta"));
}

#[test]
fn a_current_row_says_current_once() {
    let main = rooted(r"C:\main");
    let current = BranchItem::new(
        BranchReference { name: "main".into(), worktree_path: Some(PathBuf::from(&main)) },
        true,
        Some(&main),
        None,
    );
    assert_eq!(current.item.accessible_name(), "main, Current");
    let other = BranchItem::new(BranchReference { name: "main".into(), worktree_path: None }, false, Some(&main), None);
    assert_eq!(other.item.accessible_name(), "main");
}

#[test]
fn a_registered_repository_whose_folders_are_gone_is_missing() {
    let root = temp_folder("registry");
    let text = |path: &Path| path.display().to_string();
    let present = RepositoryItem::check(
        RecentRepository::new(text(&root.join(".git")), text(&root), text(&root.join("gone")), None),
        false,
    );
    assert!(!present.is_missing);
    assert_eq!(present.open_path, text(&root));
    let gone = root.join("nothing");
    let missing =
        RepositoryItem::check(RecentRepository::new(text(&gone.join(".git")), text(&gone), text(&gone), None), false);
    assert!(missing.is_missing);
    assert!(!missing.item.is_enabled);
    assert!(missing.item.tags.iter().any(|tag| tag == "Missing"));
    std::fs::remove_dir_all(&root).ok();
}

#[gpui::test]
fn request_close_closes_only_an_open_selector(cx: &mut TestAppContext) {
    let selector = branch_selector(cx);
    let closes = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = closes.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&selector, move |_, event: &SelectorEvent, _| {
            if matches!(event, SelectorEvent::CloseRequested) {
                counter.set(counter.get() + 1);
            }
        })
    });
    selector.update(cx, |s, cx| s.request_close(cx));
    assert_eq!(closes.get(), 0);
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    selector.update(cx, |s, cx| s.request_close(cx));
    assert_eq!(closes.get(), 1);
}

// A NewWorktreeDialog needs no Git: its branch-follows-folder rule is covered with the dialog tests in header.rs.
#[allow(dead_code)]
fn _uses(_: Option<NewWorktreeDialog>, _: HashSet<String>) {}
