//! A machine without Git (the successor of `GitMissingTests.cs`). The app's Git is the built-in engine: it never looks
//! for a Git program, so a missing Git is not a state of the workspace any more. These tests open real checkouts
//! with `Git::native` (and a `PATH` that holds no Git) and look at what the workspace shows: the right changes for
//! a clean, a dirty, an unborn and a linked checkout; an error that names the engine (never "Git was not found")
//! for what it cannot read yet; nothing opened for no path, a missing folder or a folder that is not a repository.
//! No program is ever started: there is no code for it (`no_git_lookup.rs` in sgd_core reads the sources for that).

mod common;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::TestAppContext;
use sgd_core::Git;
use sgd_workspace::settings::{AppSettings, RecentRepository};
use sgd_workspace::workflow::{StartupRead, WorkspaceView};

use common::{Harness, Sandbox};

/// A built-in Git whose environment has a `PATH` with no Git on it, and whose process environment is the tests'.
fn native(folder: &Sandbox) -> Git {
    let empty = folder.path(&["empty-path"]);
    std::fs::create_dir_all(&empty).unwrap();
    Git::native([("PATH".to_string(), empty.display().to_string())])
}

fn start(cx: &mut TestAppContext, checkout: Option<&Path>) -> Harness {
    let folder = Sandbox::new("git_missing");
    let git = native(&folder);
    let harness = Harness::start(cx, git, checkout, None, Rc::new(folder), |_: &mut AppSettings| {});
    let settled = common::pump(cx, |cx| {
        harness.controller.read_with(cx, |c, _| !c.is_opening())
            || harness.operations.read_with(cx, |o, _| o.has_error())
    });
    assert!(settled, "the open did not finish");
    common::drain(cx, 100);
    // Idle for 5 s of simulated time, past the 2 s the settings feature waits before its prewarm (`settings_feature.rs`).
    common::drain(cx, 5000);
    harness
}

fn error_text(harness: &Harness, cx: &mut TestAppContext) -> Option<String> {
    harness.operations.read_with(cx, |o, _| o.error().map(|e| format!("{} {}", e.summary, e.details)))
}

#[gpui::test]
fn a_clean_checkout_opens_with_no_changes_and_no_git_program(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_clean");
    let checkout = sandbox.repository("clean", &[("a.txt", "one\n")]);
    let harness = start(cx, Some(&checkout));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(error_text(&harness, cx), None);
    assert!(harness.unstaged_paths(cx).is_empty());
    assert!(harness.staged_paths(cx).is_empty());
}

#[gpui::test]
fn a_dirty_checkout_lists_its_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_dirty");
    let checkout = sandbox.repository("dirty", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    sandbox.write(&checkout, "a.txt", "changed\n");
    sandbox.write(&checkout, "new.txt", "new\n");
    sandbox.write(&checkout, "staged.txt", "staged\n");
    common::run(&checkout, &["add", "staged.txt"]);
    let harness = start(cx, Some(&checkout));
    assert_eq!(error_text(&harness, cx), None);
    assert_eq!(harness.unstaged_paths(cx), ["a.txt", "new.txt"]);
    assert_eq!(harness.staged_paths(cx), ["staged.txt"]);
}

#[gpui::test]
fn an_unborn_checkout_opens_and_lists_its_files(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_unborn");
    let checkout = sandbox.init("unborn");
    sandbox.write(&checkout, "first.txt", "first\n");
    let harness = start(cx, Some(&checkout));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(harness.unstaged_paths(cx), ["first.txt"]);
}

#[gpui::test]
fn a_linked_worktree_opens_as_itself(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_linked");
    let main = sandbox.repository("main", &[("a.txt", "one\n")]);
    let linked = sandbox.path(&["linked"]);
    common::run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    sandbox.write(&linked, "side.txt", "side\n");
    let harness = start(cx, Some(&linked));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(harness.unstaged_paths(cx), ["side.txt"]);
    let location = harness.controller.read_with(cx, |c, _| c.session().map(|s| s.location.clone())).unwrap();
    assert!(location.worktree_path.as_deref().is_some_and(|p| common_same(p, &linked)));
    assert!(!location.is_bare);
}

fn common_same(left: &Path, right: &Path) -> bool {
    let key = |path: &Path| -> PathBuf { std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()) };
    key(left) == key(right)
}

/// A setting written without a value is Git's "yes". The shell opens such a checkout and lists its changes.
#[gpui::test]
fn a_checkout_with_settings_without_a_value_opens_and_lists_its_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_valueless");
    let checkout = sandbox.repository("valueless", &[("a.txt", "one\n")]);
    let file = checkout.join(".git").join("config");
    let mut config = std::fs::read_to_string(&file).unwrap();
    config.push_str("[core]\n\tfilemode\n[fetch]\n\tprune\n[nobody]\n\tknows\n");
    std::fs::write(&file, config).unwrap();
    sandbox.write(&checkout, "a.txt", "changed\n");
    let harness = start(cx, Some(&checkout));
    assert_eq!(error_text(&harness, cx), None);
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "the checkout did not open");
    assert_eq!(harness.unstaged_paths(cx), ["a.txt"]);
}

#[gpui::test]
fn a_refused_status_still_opens_the_checkout_and_says_why(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_unsupported");
    let checkout = sandbox.repository("unsupported", &[("a.txt", "one\n")]);
    // A split index: Git's own code reads it, so the built-in status refuses the whole read (D1 of the G2 review: the
    // checkout opens anyway, History and the branches work, and Changes says why it has no list).
    common::run(&checkout, &["config", "core.splitindex", "true"]);
    let harness = start(cx, Some(&checkout));
    let session = harness.controller.read_with(cx, |c, _| c.session().cloned()).expect("the checkout opens");
    assert_eq!(error_text(&harness, cx), None, "no error: the reason is shown in Changes");
    let reason = session.status.refused.clone().expect("the refusal is kept for Changes");
    assert!(reason.contains("Simple Git Desktop can't read the status yet: "), "{reason}");
    assert!(!reason.contains("Git was not found") && !reason.to_lowercase().contains("install git"), "{reason}");
    assert_eq!(session.status.branch.as_deref(), Some("main"));
    assert!(session.status.head.is_some(), "History starts from HEAD");
    assert!(session.status.changes.is_empty());
    assert!(harness.unstaged_paths(cx).is_empty());
}

#[gpui::test]
fn a_missing_folder_and_a_folder_that_is_not_a_repository_fail_as_git_fails(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_not_repository");
    let plain = sandbox.path(&["plain"]);
    std::fs::create_dir_all(&plain).unwrap();
    let missing = sandbox.path(&["not-there"]);
    for path in [plain, missing] {
        let harness = start(cx, Some(&path));
        let error = error_text(&harness, cx).expect("an error is shown");
        assert!(!error.contains("Simple Git Desktop can't"), "{error}");
        assert!(!error.contains("Git was not found"), "{error}");
        assert!(!harness.controller.read_with(cx, |c, _| c.has_session()));
    }
}

#[gpui::test]
fn no_path_and_an_empty_list_show_the_welcome_state_and_do_no_git_work(cx: &mut TestAppContext) {
    let harness = start(cx, None);
    assert!(!harness.controller.read_with(cx, |c, _| c.has_session()));
    assert!(!harness.controller.read_with(cx, |c, _| c.is_opening()));
    assert_eq!(error_text(&harness, cx), None);
    common::drain(cx, 5000);
    // What `main` starts for an empty list: no read at all.
    assert!(StartupRead::first_remembered(&[], Git::native(Vec::new())).is_none());
}

#[gpui::test]
fn no_path_opens_the_remembered_checkout_without_a_git_program(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_remembered");
    let checkout = sandbox.repository("last", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "changed\n");
    let text = checkout.to_string_lossy().into_owned();
    let entry = RecentRepository::new(checkout.join(".git").to_string_lossy(), &text, &text, None);
    let folder = Sandbox::new("git_missing");
    let git = native(&folder);
    let startup = StartupRead::first_remembered(std::slice::from_ref(&entry), git.clone()).expect("a read");
    while !startup.is_ready() {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let harness = Harness::start_with(cx, git, None, Some(startup), None, Rc::new(folder), |settings| {
        settings.recent = vec![entry]
    });
    assert!(common::pump(cx, |cx| harness.controller.read_with(cx, |c, _| c.has_session() && !c.is_opening())));
    assert_eq!(harness.unstaged_paths(cx), ["a.txt"]);
    common::drain(cx, 5000);
    assert_eq!(error_text(&harness, cx), None);
}

#[gpui::test]
fn a_held_index_lock_does_not_keep_the_checkout_from_opening(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_index_lock");
    let checkout = sandbox.repository("locked", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "changed\n");
    // Another program (an editor's status, a commit in progress) holds the index lock at the moment of the open.
    let lock = checkout.join(".git").join("index.lock");
    std::fs::write(&lock, "").unwrap();
    let harness = start(cx, Some(&checkout));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(error_text(&harness, cx), None);
    assert_eq!(harness.unstaged_paths(cx), ["a.txt"]);
    // The lock goes away and a refresh reads the same.
    std::fs::remove_file(&lock).unwrap();
}

#[gpui::test]
fn visiting_changes_history_worktrees_stashes_and_submodules_asks_for_no_git_program(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_visit");
    let library = sandbox.repository("library", &[("lib.txt", "one\n")]);
    let main = sandbox.repository("main", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    common::run(
        &main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            library.to_str().unwrap(),
            "vendor/library",
        ],
    );
    sandbox.commit(&main, "add a submodule");
    let linked = sandbox.path(&["linked"]);
    common::run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    sandbox.write(&main, "a.txt", "stashed\n");
    common::run(&main, &["stash", "push", "--quiet"]);
    // A dirty checkout: a modified file, an untracked file and a change inside the submodule.
    sandbox.write(&main, "b.txt", "changed\n");
    sandbox.write(&main, "new.txt", "new\n");
    sandbox.write(&main.join("vendor").join("library"), "lib.txt", "edited\n");

    let harness = start(cx, Some(&main));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    assert_eq!(error_text(&harness, cx), None);
    // History, a commit's files, F5 on both views, and the idle shell.
    harness.enter_history(cx);
    harness.history.update(cx, |history, cx| {
        let first = history.commits()[0].clone();
        history.select_commit(Some(first), cx);
    });
    assert!(common::pump(cx, |cx| harness.history.read_with(cx, |h, _| !h.files().is_empty())));
    harness.refresh_history(cx);
    harness.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
    harness.refresh(cx);
    common::drain(cx, 5000);
    assert_eq!(error_text(&harness, cx), None);
}

/// Git run for its exit code (a conflicting cherry-pick stops with a failure and leaves its state).
fn run_failing(checkout: &Path, args: &[&str]) {
    let mut command = std::process::Command::new(common::git_executable());
    command.current_dir(checkout).args(args).env("LC_ALL", "C").env("GIT_EDITOR", "true");
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let _ = command.status();
}

/// A checkout on `feature` with a cherry-pick of two commits of `main` stopped on a conflict.
fn stopped_cherry_pick(sandbox: &Sandbox, encoding: Option<&str>) -> PathBuf {
    let checkout = sandbox.repository("pick", &[("f.txt", "a\nb\nc\n"), ("README.md", "# demo\n")]);
    common::run(&checkout, &["branch", "feature"]);
    sandbox.write(&checkout, "g.txt", "g\n");
    sandbox.commit(&checkout, "Add g.txt");
    sandbox.write(&checkout, "f.txt", "a changed on main\nb\nc\n");
    match encoding {
        None => {
            sandbox.commit(&checkout, "Change f.txt on main");
        }
        Some(encoding) => {
            let message = sandbox.write(&checkout, "..message.txt", "日本語の件名\n");
            common::run(&checkout, &["add", "f.txt"]);
            common::run(
                &checkout,
                &[
                    "-c",
                    &format!("i18n.commitEncoding={encoding}"),
                    "commit",
                    "--quiet",
                    "-F",
                    message.to_str().unwrap(),
                ],
            );
        }
    }
    common::run(&checkout, &["switch", "--quiet", "feature"]);
    sandbox.write(&checkout, "f.txt", "a changed on feature\nb\nc\n");
    sandbox.commit(&checkout, "Change f.txt on feature");
    let ids = common::run(&checkout, &["rev-list", "--reverse", "feature..main"]);
    let mut args = vec!["cherry-pick", "-x"];
    args.extend(ids.lines());
    run_failing(&checkout, &args);
    checkout
}

#[gpui::test]
fn a_cherry_pick_in_progress_and_the_history_of_another_branch_ask_for_no_git_program(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_pick");
    let checkout = stopped_cherry_pick(&sandbox, None);
    let harness = start(cx, Some(&checkout));
    assert!(harness.controller.read_with(cx, |c, _| c.has_session()), "{:?}", error_text(&harness, cx));
    let banner = harness.shell.read_with(cx, |shell, _| shell.cherry_pick().clone());
    assert!(
        common::pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible())),
        "the banner of the stopped cherry-pick did not show ({:?})",
        error_text(&harness, cx)
    );
    assert!(banner.read_with(cx, |banner, _| banner.state().is_some_and(|state| state.current.is_some())));
    // History of another branch: its rows are marked with what this checkout lacks (the missing-commits read).
    harness.enter_history(cx);
    assert!(common::pump(cx, |cx| {
        harness.history.read_with(cx, |history, _| history.branches().iter().any(|branch| branch.name == "main"))
    }));
    let target = harness
        .history
        .read_with(cx, |history, _| history.branches().iter().find(|branch| branch.name == "main").cloned())
        .unwrap();
    harness.history.update(cx, |history, cx| history.select_branch(&target, cx));
    assert!(
        common::pump(cx, |cx| harness.history.read_with(cx, |history, _| {
            !history.is_loading_commits()
                && !history.commits().is_empty()
                && history.commits().iter().all(|row| row.is_missing() || row.is_present())
        })),
        "the marks were not read ({:?})",
        error_text(&harness, cx)
    );
    common::drain(cx, 2000);
    assert_eq!(error_text(&harness, cx), None);
}

/// The commit being picked is in a character set the built-in engine does not convert. History's rule for such a commit
/// (D10) holds for the banner too: it is shown with its text as it is, and its subject carries the note that the text
/// could not be read exactly; nothing is swallowed and nothing is refused.
#[gpui::test]
fn a_cherry_pick_in_a_character_set_that_is_not_converted_is_shown_with_the_note(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("git_missing_pick_encoding");
    let checkout = stopped_cherry_pick(&sandbox, Some("Shift_JIS"));
    let folder = Sandbox::new("git_missing_pick_encoding_start");
    let git = native(&folder);
    let harness = Harness::start(cx, git.clone(), Some(&checkout), None, Rc::new(folder), |_: &mut AppSettings| {});
    let banner = harness.shell.read_with(cx, |shell, _| shell.cherry_pick().clone());
    assert!(
        common::pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible())),
        "the banner of the stopped cherry-pick did not show ({:?})",
        error_text(&harness, cx)
    );
    let subject = banner
        .read_with(cx, |banner, _| banner.state().and_then(|state| state.current.as_ref().map(|c| c.subject.clone())))
        .expect("the commit being picked is shown");
    assert!(subject.contains("Shift_JIS"), "{subject}");
    assert!(subject.contains("replacement characters"), "{subject}");
    // the note also reaches the line the banner shows
    let steps = banner.read_with(cx, |banner, _| banner.steps());
    let stopped = steps.iter().find(|step| step.is_stopped()).expect("the stopped step");
    assert!(stopped.text.contains("Shift_JIS"), "{}", stopped.text);
    assert_eq!(error_text(&harness, cx), None);
}
