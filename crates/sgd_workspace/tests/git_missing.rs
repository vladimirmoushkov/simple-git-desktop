//! A machine without Git (the successor of `GitMissingTests.cs`). The app's Git is the built-in engine: it never looks
//! for a Git program, so a missing Git is not a state of the workspace any more. These tests open real checkouts
//! with `Git::native` (and a `PATH` that holds no Git) and look at what the workspace shows: the right changes for
//! a clean, a dirty, an unborn and a linked checkout; an error that names the engine (never "Git was not found")
//! for what it cannot read yet; nothing opened for no path, a missing folder or a folder that is not a repository.
//! No program is ever started. Without an open checkout nothing is even asked for (`cli_attempts()` is empty); after
//! one opens, the refused attempts are a subset of `ALLOWED_REFUSED_AFTER_OPEN`. `settings_shell.rs` asserts that Settings, Copy
//! diagnostics and an idle shell add no attempt.

mod common;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::TestAppContext;
use sgd_core::{Git, ReadOptions, ReadRoute};
use sgd_workspace::settings::AppSettings;

use common::{Harness, Sandbox};

/// A built-in Git whose environment has a `PATH` with no Git on it, and whose process environment is the tests'.
fn native(folder: &Sandbox) -> Git {
    let empty = folder.path(&["empty-path"]);
    std::fs::create_dir_all(&empty).unwrap();
    Git::native([("PATH".to_string(), empty.display().to_string())])
}

fn start(cx: &mut TestAppContext, checkout: Option<&Path>) -> (Harness, Git) {
    let folder = Sandbox::new("git_missing");
    let git = native(&folder);
    let harness = Harness::start(cx, git.clone(), checkout, None, Rc::new(folder), |_: &mut AppSettings| {});
    let settled = common::pump(cx, |cx| {
        harness.controller.read_with(cx, |c, _| !c.is_opening())
            || harness.operations.read_with(cx, |o, _| o.has_error())
    });
    assert!(settled, "the open did not finish");
    common::drain(cx, 100);
    // An idle shell asks for nothing: 5 s of simulated time, past the 2 s the settings feature waits before its
    // prewarm (`settings_feature.rs`) and the 1.5 s warm-up the C# app had, adds no attempt.
    let before = git.cli_attempts();
    common::drain(cx, 5000);
    assert_eq!(git.cli_attempts(), before, "the idle shell asked for a Git program");
    (harness, git)
}

fn error_text(harness: &Harness, cx: &mut TestAppContext) -> Option<String> {
    harness.operations.read_with(cx, |o, _| o.error().map(|e| format!("{} {}", e.summary, e.details)))
}

/// The reads that are still command-only after wave 1 (the boundary lane's task 3 and the later lanes'): with a
/// checkout open, these may be refused (`Unsupported`) and recorded; nothing else may be. Never `version`, `var`,
/// `diff-tree`, `rev-parse` or any discovery. Wave 2 empties this list. What each name is, as seen in the tests:
/// `for-each-ref` (the branch list and the worktree selector's branches), `worktree` (`worktree list`), `remote` (the
/// remote names), and `stash`, `branch`, `submodule` (their lists). A read that has an in-process route too (History
/// pages, a patch, the sync card's commit range, the inventory, the stash list) is `Unsupported` with its reason
/// and records nothing, so `log` and `diff` are not here (`sgd_core/tests/native_no_command_route.rs`).
const ALLOWED_REFUSED_AFTER_OPEN: [&str; 6] = ["worktree", "for-each-ref", "stash", "remote", "branch", "submodule"];

/// What this instance was refused is a subset of the allow-list.
fn assert_only_allowed_attempts(git: &Git) {
    let refused = git.cli_attempts();
    let stray: Vec<&String> =
        refused.iter().filter(|name| !ALLOWED_REFUSED_AFTER_OPEN.contains(&name.as_str())).collect();
    assert!(stray.is_empty(), "attempts outside the allow-list: {stray:?} (all: {refused:?})");
}

/// No checkout open (or none that opened): nothing at all was asked for.
fn assert_nothing_asked_for_git(git: &Git) {
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}

#[gpui::test]
fn a_clean_checkout_opens_with_no_changes_and_no_git_program(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_clean");
    let checkout = sandbox.repository("clean", &[("a.txt", "one\n")]);
    let (harness, git) = start(cx, Some(&checkout));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(error_text(&harness, cx), None);
    assert!(harness.unstaged_paths(cx).is_empty());
    assert!(harness.staged_paths(cx).is_empty());
    assert_only_allowed_attempts(&git);
}

#[gpui::test]
fn a_dirty_checkout_lists_its_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_dirty");
    let checkout = sandbox.repository("dirty", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    sandbox.write(&checkout, "a.txt", "changed\n");
    sandbox.write(&checkout, "new.txt", "new\n");
    sandbox.write(&checkout, "staged.txt", "staged\n");
    common::run(&checkout, &["add", "staged.txt"]);
    let (harness, git) = start(cx, Some(&checkout));
    assert_eq!(error_text(&harness, cx), None);
    assert_eq!(harness.unstaged_paths(cx), ["a.txt", "new.txt"]);
    assert_eq!(harness.staged_paths(cx), ["staged.txt"]);
    assert_only_allowed_attempts(&git);
}

#[gpui::test]
fn an_unborn_checkout_opens_and_lists_its_files(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_unborn");
    let checkout = sandbox.init("unborn");
    sandbox.write(&checkout, "first.txt", "first\n");
    let (harness, git) = start(cx, Some(&checkout));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(harness.unstaged_paths(cx), ["first.txt"]);
    assert_only_allowed_attempts(&git);
}

#[gpui::test]
fn a_linked_worktree_opens_as_itself(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_linked");
    let main = sandbox.repository("main", &[("a.txt", "one\n")]);
    let linked = sandbox.path(&["linked"]);
    common::run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    sandbox.write(&linked, "side.txt", "side\n");
    let (harness, git) = start(cx, Some(&linked));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(harness.unstaged_paths(cx), ["side.txt"]);
    let location = harness.controller.read_with(cx, |c, _| c.session().map(|s| s.location.clone())).unwrap();
    assert!(location.worktree_path.as_deref().is_some_and(|p| common_same(p, &linked)));
    assert!(!location.is_bare);
    assert_only_allowed_attempts(&git);
}

fn common_same(left: &Path, right: &Path) -> bool {
    let key = |path: &Path| -> PathBuf { std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()) };
    key(left) == key(right)
}

#[gpui::test]
fn what_the_engine_cannot_read_yet_is_an_error_naming_it_never_a_clean_checkout(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_unsupported");
    let checkout = sandbox.repository("unsupported", &[("a.txt", "one\n")]);
    // A staged move: Git pairs the rename itself, and the built-in status declines it.
    common::run(&checkout, &["mv", "a.txt", "b.txt"]);
    let (harness, git) = start(cx, Some(&checkout));
    let error = error_text(&harness, cx).expect("an error is shown");
    assert!(error.contains("isn't supported by the built-in Git engine yet"), "{error}");
    assert!(error.contains("status"), "{error}");
    assert!(!error.contains("Git was not found") && !error.to_lowercase().contains("install git"), "{error}");
    assert!(!harness.controller.read_with(cx, |c, _| c.has_session()), "no session is a clean checkout");
    // The decline is a reason, not a process: nothing asked for a Git program.
    assert_nothing_asked_for_git(&git);
}

#[gpui::test]
fn a_read_forced_onto_the_command_route_is_unsupported_not_a_process(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_forced");
    let checkout = sandbox.repository("forced", &[("a.txt", "one\n")]);
    let folder = Sandbox::new("git_missing_forced_settings");
    let git = native(&folder);
    git.set_read_options(ReadOptions { status: ReadRoute::Command, ..Default::default() });
    let harness = Harness::start(cx, git.clone(), Some(&checkout), None, Rc::new(folder), |_: &mut AppSettings| {});
    assert!(common::pump(cx, |cx| harness.operations.read_with(cx, |o, _| o.has_error())));
    let error = error_text(&harness, cx).unwrap();
    assert!(error.contains("isn't supported by the built-in Git engine yet"), "{error}");
    assert_nothing_asked_for_git(&git);
}

#[gpui::test]
fn a_missing_folder_and_a_folder_that_is_not_a_repository_fail_as_git_fails(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_not_repository");
    let plain = sandbox.path(&["plain"]);
    std::fs::create_dir_all(&plain).unwrap();
    let missing = sandbox.path(&["not-there"]);
    for path in [plain, missing] {
        let (harness, git) = start(cx, Some(&path));
        let error = error_text(&harness, cx).expect("an error is shown");
        assert!(!error.contains("isn't supported by the built-in Git engine"), "{error}");
        assert!(!error.contains("Git was not found"), "{error}");
        assert!(!harness.controller.read_with(cx, |c, _| c.has_session()));
        assert_nothing_asked_for_git(&git);
    }
}

#[gpui::test]
fn no_path_shows_the_welcome_state_and_does_no_git_work(cx: &mut TestAppContext) {
    let (harness, git) = start(cx, None);
    assert!(!harness.controller.read_with(cx, |c, _| c.has_session()));
    assert!(!harness.controller.read_with(cx, |c, _| c.is_opening()));
    assert_eq!(error_text(&harness, cx), None);
    common::drain(cx, 5000);
    assert_nothing_asked_for_git(&git);
}

#[gpui::test]
fn a_held_index_lock_does_not_keep_the_checkout_from_opening(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_index_lock");
    let checkout = sandbox.repository("locked", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "changed\n");
    // Another program (an editor's status, a commit in progress) holds the index lock at the moment of the open.
    let lock = checkout.join(".git").join("index.lock");
    std::fs::write(&lock, "").unwrap();
    let (harness, git) = start(cx, Some(&checkout));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(error_text(&harness, cx), None);
    assert_eq!(harness.unstaged_paths(cx), ["a.txt"]);
    // The lock goes away and a refresh reads the same.
    std::fs::remove_file(&lock).unwrap();
    assert_only_allowed_attempts(&git);
}
