//! Port of `CherryPickGitTests.cs`: cherry-pick through the real shell, its commands and dialogs over real Git on
//! disposable repositories. History of another branch and its marks, the dialog (order, the left-out commits, -x and its
//! warning, a merge commit's parent, uncommitted changes), and the banner's flows (conflict then continue, skip, abort,
//! an empty commit, a state found at start).

mod common;
#[path = "common/large.rs"]
mod large;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gpui::{AppContext as _, TestAppContext};
use sgd_workspace::commands::{CommandRegistry, cherry_pick_commands as ids, merge_commands};
use sgd_workspace::dialogs::{AnyDialog, ConfirmationDialog, DialogModel};
use sgd_workspace::workflow::{
    AbortMergeDialog, CherryPickActions, CherryPickBanner, CherryPickDialog, CherryPickStepKind, CommitItem,
    HistoryBranch, WorkspaceView,
};

use common::{Harness, Sandbox, pump, run};
use large::{LARGE, LARGE_ID, LargeServer, MINE, MINE_ID, attach_header, cancel_once_asked, large_file_server};
use sgd_workspace::secret::Secret;
use sgd_workspace::signin::CredentialsDialog;

const LINES: &str = "a\nb\nc\nd\ne\nf\n";

/// main: Initial commit, Base (f.txt), then "Log the sensor that timed out" (log.txt), "Retry sensor reads after a
/// timeout" (edits f.txt line a) and "Add g.txt". feature (checked out, from Base): "Feature edits line a" (conflicts
/// with the retry).
fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let checkout = sandbox.init(name);
    sandbox.write(
        &checkout,
        "README.md",
        "# demo
",
    );
    sandbox.commit(&checkout, "Initial commit");
    sandbox.write(&checkout, "f.txt", LINES);
    sandbox.commit(&checkout, "Base");
    run(&checkout, &["branch", "feature"]);
    sandbox.write(&checkout, "log.txt", "log the sensor\n");
    sandbox.commit(&checkout, "Log the sensor that timed out");
    sandbox.write(&checkout, "f.txt", &format!("a retry\n{}", &LINES[2..]));
    sandbox.commit(&checkout, "Retry sensor reads after a timeout");
    sandbox.write(&checkout, "g.txt", "g\n");
    sandbox.commit(&checkout, "Add g.txt");
    run(&checkout, &["switch", "--quiet", "feature"]);
    sandbox.write(&checkout, "f.txt", &format!("a feature\n{}", &LINES[2..]));
    sandbox.commit(&checkout, "Feature edits line a");
    checkout
}

fn id(checkout: &Path, revision: &str) -> String {
    run(checkout, &["rev-parse", revision]).trim().to_string()
}

fn subjects(checkout: &Path, count: usize) -> Vec<String> {
    run(checkout, &["log", "--format=%s", &format!("-{count}")]).lines().map(str::to_string).collect()
}

fn status(checkout: &Path) -> String {
    run(checkout, &["status", "--porcelain"]).trim().to_string()
}

fn message_of(checkout: &Path, revision: &str) -> String {
    run(checkout, &["log", "-1", "--format=%B", revision]).trim_end().to_string()
}

/// Git run for its exit code (an expected failure).
fn try_run(checkout: &Path, args: &[&str]) -> bool {
    let mut command = Command::new(common::git_executable());
    command.current_dir(checkout).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command.status().expect("start git").success()
}

// ---------------------------------------------------------------------------------------------- helpers

fn registry(h: &Harness, cx: &mut TestAppContext) -> gpui::Entity<CommandRegistry> {
    h.shell.read_with(cx, |shell, _| shell.commands().clone())
}

fn execute(h: &Harness, cx: &mut TestAppContext, id: &str) -> bool {
    let commands = registry(h, cx);
    let window = cx.add_empty_window();
    window.update(|window, cx| CommandRegistry::execute(&commands, id, window, cx))
}

fn command_text(h: &Harness, cx: &mut TestAppContext, id: &str) -> (String, String, bool, bool) {
    registry(h, cx).read_with(cx, |commands, _| {
        let command = commands.get(id).unwrap();
        (command.label().to_string(), command.tooltip().to_string(), command.is_enabled(), command.is_visible())
    })
}

fn banner(h: &Harness, cx: &mut TestAppContext) -> gpui::Entity<CherryPickBanner> {
    h.shell.read_with(cx, |shell, _| shell.cherry_pick().clone())
}

fn banner_visible(h: &Harness, cx: &mut TestAppContext) -> bool {
    banner(h, cx).read_with(cx, |banner, _| banner.is_visible())
}

fn show_history(h: &Harness, cx: &mut TestAppContext) {
    h.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::History, cx));
}

fn branch_named(h: &Harness, cx: &mut TestAppContext, name: &str) -> Option<HistoryBranch> {
    h.history.read_with(cx, |history, _| history.branches().iter().find(|branch| branch.name == name).cloned())
}

/// Shows History of `branch` and waits for its rows and, unless `marks` is false, their marks.
fn show_branch(h: &Harness, cx: &mut TestAppContext, branch: &str, marks: bool) {
    show_history(h, cx);
    assert!(
        pump(cx, |cx| {
            branch_named(h, cx, branch).is_some() && !h.history.read_with(cx, |history, _| history.is_loading_commits())
        }),
        "the branches were not read"
    );
    let target = branch_named(h, cx, branch).unwrap();
    h.history.update(cx, |history, cx| history.select_branch(&target, cx));
    if marks {
        wait_marks(h, cx);
    } else {
        assert!(pump(cx, |cx| h.history.read_with(cx, |history, _| {
            !history.is_loading_commits() && history.is_other_branch() && !history.commits().is_empty()
        })));
    }
}

fn wait_marks(h: &Harness, cx: &mut TestAppContext) {
    assert!(
        pump(cx, |cx| h.history.read_with(cx, |history, _| {
            !history.is_loading_commits()
                && !history.commits().is_empty()
                && history.commits().iter().all(|row| row.is_missing() || row.is_present())
        })),
        "the marks were not read"
    );
}

fn row(h: &Harness, cx: &mut TestAppContext, subject: &str) -> std::sync::Arc<CommitItem> {
    h.history
        .read_with(cx, |history, _| history.commits().iter().find(|row| row.subject == subject).cloned())
        .unwrap_or_else(|| panic!("{subject} is not listed"))
}

/// Clicked in this order: the last one is the primary.
fn select(h: &Harness, cx: &mut TestAppContext, subjects: &[&str]) {
    let rows: Vec<_> = subjects.iter().map(|subject| row(h, cx, subject)).collect();
    let primary = rows.last().cloned();
    h.history.update(cx, |history, cx| history.set_selection(rows, primary, cx));
}

fn cherry_pick_reason(h: &Harness, cx: &mut TestAppContext) -> (bool, String) {
    h.history.read_with(cx, |history, _| (history.cherry_pick().allowed, history.cherry_pick().reason.clone()))
}

fn wait_notice(h: &Harness, cx: &mut TestAppContext, text: &str) {
    assert!(
        pump(cx, |cx| h.notice(cx).as_deref() == Some(text)),
        "no notice {text:?}; have {:?}, error {:?}",
        h.notice(cx),
        h.operations.read_with(cx, |operations, _| operations.error().map(|error| error.summary.to_string()))
    );
}

/// What a row without room says in place of the notice.
fn short(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    h.operations.read_with(cx, |operations, _| operations.notice_short().map(ToString::to_string))
}

fn wait_idle(h: &Harness, cx: &mut TestAppContext) {
    assert!(pump(cx, |cx| h.operations.read_with(cx, |operations, _| !operations.is_busy())));
    common::drain(cx, 20);
}

fn accept_open(h: &Harness, cx: &mut TestAppContext) {
    h.accept(cx);
}

fn cancel_open(h: &Harness, cx: &mut TestAppContext) {
    let current = h.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("a dialog is open");
    cx.update(|cx| current.cancel(cx));
}

fn accept_secondary_open(h: &Harness, cx: &mut TestAppContext) {
    let current: AnyDialog =
        h.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("a dialog is open");
    cx.update(|cx| current.accept_secondary(cx));
}

fn open_dialog(h: &Harness, cx: &mut TestAppContext) -> gpui::Entity<CherryPickDialog> {
    assert!(execute(h, cx, ids::START));
    h.wait_dialog::<CherryPickDialog>(cx)
}

fn refresh_and_wait(h: &Harness, cx: &mut TestAppContext) {
    h.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    h.when_idle(cx);
}

// ---------------------------------------------------------------------------------------------- tests

#[gpui::test]
fn history_of_another_branch_marks_what_the_checkout_lacks_and_an_earlier_copy_counts_as_present(
    cx: &mut TestAppContext,
) {
    let sandbox = Sandbox::new("cp_marks");
    let checkout = repository(&sandbox, "marks");
    run(&checkout, &["cherry-pick", &id(&checkout, "main")]);
    let h = Harness::open(cx, &checkout);
    show_history(&h, cx);
    assert!(pump(cx, |cx| h
        .history
        .read_with(cx, |history, _| history.branches().len() == 2 && !history.is_loading_commits())));
    let branches: Vec<_> = h.history.read_with(cx, |history, _| {
        history.branches().iter().map(|branch| (branch.name.clone(), branch.is_current, branch.caption())).collect()
    });
    assert_eq!(branches, [("feature".to_string(), true, "checked out here"), ("main".to_string(), false, "")]);
    h.history.read_with(cx, |history, _| {
        assert_eq!(history.shown_branch().unwrap().name, "feature");
        assert!(!history.is_other_branch());
        assert_eq!(history.marks_note(), "");
    });
    assert_eq!(
        cherry_pick_reason(&h, cx),
        (false, "Choose another branch in History of… to cherry-pick its commits".to_string())
    );

    show_branch(&h, cx, "main", true);

    h.history.read_with(cx, |history, _| {
        assert_eq!(history.shown_branch().unwrap().name, "main");
        assert!(history.is_other_branch());
        assert_eq!(history.other_branch_note(), "not checked out here");
        assert_eq!(history.marks_note(), "marks commits that feature does not have");
        let rows: Vec<_> = history.commits().iter().map(|row| (row.subject.to_string(), row.is_missing())).collect();
        assert_eq!(
            rows,
            [
                ("Add g.txt".to_string(), false),
                ("Retry sensor reads after a timeout".to_string(), true),
                ("Log the sensor that timed out".to_string(), true),
                ("Base".to_string(), false),
                ("Initial commit".to_string(), false),
            ]
        );
        assert!(history.summary().starts_with("1–5"), "{}", history.summary());
    });
    assert!(row(&h, cx, "Add g.txt").is_present());
    let missing = row(&h, cx, "Log the sensor that timed out");
    assert!(missing.accessible_name(chrono::Utc::now()).ends_with(", not on the checked-out branch"));

    // Undo and squash need this checkout's own history (and leave the menu); going back clears the marks.
    h.history.read_with(cx, |history, _| {
        assert_eq!(history.undo().reason, "Show this checkout's history to undo a commit");
    });
    select(&h, cx, &["Retry sensor reads after a timeout", "Log the sensor that timed out"]);
    assert!(!command_text(&h, cx, sgd_workspace::commands::history_commands::SQUASH_COMMITS).3);
    select(&h, cx, &["Log the sensor that timed out"]);
    assert!(!command_text(&h, cx, sgd_workspace::commands::history_commands::UNDO_COMMIT).3);
    let own = branch_named(&h, cx, "feature").unwrap();
    h.history.update(cx, |history, cx| history.select_branch(&own, cx));
    assert!(pump(cx, |cx| h.history.read_with(cx, |history, _| {
        !history.is_loading_commits() && history.commits()[0].subject == "Add g.txt" && !history.is_other_branch()
    })));
    h.history.read_with(cx, |history, _| {
        assert!(history.commits().iter().all(|row| !(row.is_missing() || row.is_present())));
    });
}

#[gpui::test]
fn the_dialog_applies_oldest_first_with_x_and_leaves_out_what_is_there(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_happy");
    let checkout = repository(&sandbox, "happy");
    run(&checkout, &["cherry-pick", &id(&checkout, "main")]);
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    // Clicked newest last, an already present commit among them.
    select(&h, cx, &["Log the sensor that timed out", "Add g.txt"]);
    assert!(cherry_pick_reason(&h, cx).0, "{:?}", cherry_pick_reason(&h, cx));
    assert_eq!(command_text(&h, cx, ids::START).0, "Cherry-pick 1 commit to feature…");
    select(&h, cx, &["Add g.txt"]);
    assert_eq!(cherry_pick_reason(&h, cx), (false, "This commit is already on feature".to_string()));

    run(&checkout, &["reset", "--quiet", "--hard", "HEAD~1"]);
    refresh_and_wait(&h, cx);
    wait_marks(&h, cx);
    select(&h, cx, &["Add g.txt", "Log the sensor that timed out"]);
    assert_eq!(command_text(&h, cx, ids::START).0, "Cherry-pick 2 commits to feature…");
    let gesture = registry(&h, cx)
        .read_with(cx, |commands, _| commands.get(ids::START).unwrap().gesture_text().map(|text| text.to_string()));
    assert_eq!(gesture.unwrap().replace("⇧⌘", "Ctrl+Shift+"), "Ctrl+Shift+C");

    let dialog = open_dialog(&h, cx);
    let log = id(&checkout, "main~2");
    let add = id(&checkout, "main");
    dialog.read_with(cx, |dialog, _| {
        let state = dialog.dialog();
        assert_eq!(state.title.as_ref(), "Cherry-pick 2 commits to feature");
        assert_eq!(state.subtitle.as_deref(), Some("From main · applied oldest first, each as a new commit"));
        let commits: Vec<_> = dialog
            .commits
            .iter()
            .map(|commit| (commit.number, commit.subject.clone(), commit.short_id.clone()))
            .collect();
        assert_eq!(
            commits,
            [
                (1, "Log the sensor that timed out".to_string(), log[..8].to_string()),
                (2, "Add g.txt".to_string(), add[..8].to_string())
            ]
        );
        assert_eq!(
            dialog.trace_text(),
            format!(
                "Each new commit ends with “(cherry picked from commit {}…)”, so it can be traced back.",
                &log[..8]
            )
        );
        assert_eq!(dialog.command_line(), format!("git cherry-pick -x {} {}", &log[..8], &add[..8]));
        assert_eq!(state.primary_text.as_ref(), "Cherry-pick 2 commits");
        assert_eq!(state.secondary_text, None);
        assert!(!dialog.options_expanded());
        assert_eq!(dialog.options_label(), "Options");
        assert!(!dialog.has_merge());
        assert_eq!(dialog.already_there_note(), None);
    });
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-picked 2 commits to feature");
    assert_eq!(short(&h, cx).as_deref(), Some("2 picked"));

    assert_eq!(subjects(&checkout, 3), ["Add g.txt", "Log the sensor that timed out", "Feature edits line a"]);
    assert!(message_of(&checkout, "HEAD").ends_with(&format!("(cherry picked from commit {add})")));
    assert!(!banner_visible(&h, cx));
    assert_eq!(status(&checkout), "");

    // The notice's quiet Show button selects the new commits in this checkout's history (History of main is shown now).
    let actions = h.operations.read_with(cx, |operations, _| operations.notice_actions().to_vec());
    assert_eq!(actions.len(), 1);
    assert_eq!(
        (actions[0].label.to_string(), actions[0].tooltip.as_ref().map(|tip| tip.to_string())),
        ("Show".to_string(), Some("Select the 2 new commits in History".to_string()))
    );
    assert!(h.history.read_with(cx, |history, _| history.is_other_branch()));
    // "Show" can stand over the page "Compare branches", which may be opened while the cherry-pick runs: it closes the
    // page, so that the rows are seen. (Opening the page here takes the notice away, so the button is taken before.)
    h.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    let compare = h.controller.read_with(cx, |controller, _| controller.compare().clone());
    assert!(compare.read_with(cx, |compare, _| compare.is_open()));
    let window = cx.add_empty_window();
    window.update(|window, cx| (actions[0].run)(window, cx));
    assert_eq!(h.notice(cx), None);
    assert!(pump(cx, |cx| h.history.read_with(cx, |history, _| {
        !history.is_other_branch() && history.selection_count() == 2 && !history.is_loading_commits()
    })));
    let selected: Vec<String> = h.history.read_with(cx, |history, _| {
        history.selected_in_list_order().iter().map(|row| row.subject.to_string()).collect()
    });
    assert_eq!(selected, ["Add g.txt", "Log the sensor that timed out"]);
    assert!(!compare.read_with(cx, |compare, _| compare.is_open()), "the page still covers the rows");
    assert_eq!(h.controller.read_with(cx, |controller, _| controller.view()), WorkspaceView::History);
}

#[gpui::test]
fn a_commit_already_there_is_named_in_the_dialog_and_left_out(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_leftout");
    let checkout = repository(&sandbox, "leftout");
    run(&checkout, &["cherry-pick", &id(&checkout, "main")]);
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Add g.txt", "Log the sensor that timed out"]);

    let dialog = open_dialog(&h, cx);
    dialog.read_with(cx, |dialog, _| {
        let state = dialog.dialog();
        assert_eq!(state.title.as_ref(), "Cherry-pick 1 commit to feature");
        assert_eq!(state.subtitle.as_deref(), Some("From main · applied as a new commit"));
        assert_eq!(
            dialog.already_there_note().as_deref(),
            Some("1 selected commit is already on feature and is left out: “Add g.txt”.")
        );
        let picked: Vec<_> = dialog.commits.iter().map(|commit| commit.subject.clone()).collect();
        assert_eq!(picked, ["Log the sensor that timed out"]);
    });
    cancel_open(&h, cx);
    common::drain(cx, 50);
    assert_eq!(subjects(&checkout, 1)[0], "Add g.txt");
}

#[gpui::test]
fn turning_x_off_warns_shows_in_the_collapsed_link_and_is_not_remembered(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_nox");
    let checkout = repository(&sandbox, "nox");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Log the sensor that timed out"]);

    let dialog = open_dialog(&h, cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.record_origin()));
    dialog.update(cx, |dialog, cx| {
        dialog.set_options_expanded(true, cx);
        dialog.set_record_origin(false, cx);
    });
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.show_record_warning());
        assert!(
            dialog.record_warning().starts_with(
                "Nothing will link the copies to the originals, so a later merge of main can bring the same change twice"
            ),
            "{}",
            dialog.record_warning()
        );
        assert_eq!(dialog.options_label(), "Options");
        assert_eq!(dialog.trace_text(), "The new commits will not say where they came from.");
    });
    dialog.update(cx, |dialog, cx| dialog.set_options_expanded(false, cx));
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.options_label(), "Options (source not recorded)");
        assert_eq!(dialog.command_line(), format!("git cherry-pick {}", &id(&checkout, "main~2")[..8]));
    });
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-picked 1 commit to feature");
    assert_eq!(message_of(&checkout, "HEAD"), "Log the sensor that timed out");

    // The next dialog opens with -x on again.
    wait_marks(&h, cx);
    select(&h, cx, &["Add g.txt"]);
    let next = open_dialog(&h, cx);
    next.read_with(cx, |dialog, _| {
        assert!(dialog.record_origin());
        assert!(!dialog.show_record_warning());
        assert_eq!(dialog.options_label(), "Options");
        assert!(dialog.command_line().starts_with("git cherry-pick -x "), "{}", dialog.command_line());
    });
    cancel_open(&h, cx);
}

#[gpui::test]
fn staging_without_a_commit_says_so_on_the_button_and_stages_the_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_nocommit");
    let checkout = repository(&sandbox, "nocommit");
    let head = id(&checkout, "HEAD");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Add g.txt", "Log the sensor that timed out"]);

    let dialog = open_dialog(&h, cx);
    dialog.update(cx, |dialog, cx| dialog.set_no_commit(true, cx));
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Stage 2 commits");
        assert!(dialog.command_line().contains(" --no-commit "), "{}", dialog.command_line());
    });
    accept_open(&h, cx);
    wait_notice(&h, cx, "Staged the changes to commit");
    assert_eq!(id(&checkout, "HEAD"), head);
    assert_eq!(status(&checkout), "A  g.txt\nA  log.txt");
    // Nothing new to show in History.
    assert!(h.operations.read_with(cx, |operations, _| operations.notice_actions().is_empty()));
    assert!(!banner_visible(&h, cx));
}

/// Git leaves no cherry-pick in progress then: the conflicts are said all the same, and Changes has them.
#[gpui::test]
fn one_commit_staged_without_committing_that_conflicts_is_said_to_have_stopped(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_nocommit_conflict");
    let checkout = repository(&sandbox, "nocommit_conflict");
    let head = id(&checkout, "HEAD");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Retry sensor reads after a timeout"]);
    let dialog = open_dialog(&h, cx);
    dialog.update(cx, |dialog, cx| dialog.set_no_commit(true, cx));
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-pick stopped: 1 file has conflicts");
    assert_eq!(short(&h, cx).as_deref(), Some("Conflicts in 1 file"));
    assert_eq!(id(&checkout, "HEAD"), head);
    assert_eq!(status(&checkout), "UU f.txt");
    assert!(!banner_visible(&h, cx));
}

/// Several commits without committing: the stop leaves no `CHERRY_PICK_HEAD`, and the band says what stopped it and what
/// to do, not that the commit could not be started.
#[gpui::test]
fn a_conflict_of_a_pick_without_committing_says_so_and_how_to_go_on(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_nocommit_stop");
    let checkout = repository(&sandbox, "nocommit_stop");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Retry sensor reads after a timeout", "Add g.txt"]);
    let dialog = open_dialog(&h, cx);
    dialog.update(cx, |dialog, cx| dialog.set_no_commit(true, cx));
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-pick stopped: 1 file has conflicts");
    let banner = banner(&h, cx);
    assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible() && banner.conflicts().len() == 1)));
    banner.read_with(cx, |banner, _| {
        assert_eq!(banner.headline(), "Cherry-picking 1 of 2 stopped: 1 file has conflicts");
        assert_eq!(
            banner.explanation().as_deref(),
            Some("Nothing is committed for you here: resolve the conflicts and commit, then Continue. Or skip this commit, or abort.")
        );
        assert!(!banner.skip_is_default());
        assert_eq!(banner.continue_reason(), "Resolve and stage f.txt first");
    });

    // Resolved and staged: Git goes on only once it is committed.
    std::fs::write(checkout.join("f.txt"), LINES).unwrap();
    run(&checkout, &["add", "f.txt"]);
    refresh_and_wait(&h, cx);
    assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.conflicts().is_empty())));
    banner.read_with(cx, |banner, _| {
        assert_eq!(
            banner.explanation().as_deref(),
            Some("Nothing is committed for you here: commit the staged changes, then Continue.")
        );
        assert!(!banner.can_continue());
        assert_eq!(banner.continue_reason(), "Commit or unstage the staged changes first");
    });

    run(&checkout, &["commit", "--quiet", "--allow-empty", "-m", "by hand"]);
    refresh_and_wait(&h, cx);
    assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.can_continue())));
    assert!(execute(&h, cx, ids::CONTINUE));
    assert!(pump(cx, |cx| !banner_visible(&h, cx)));
    assert_eq!(status(&checkout), "A  g.txt");
}

#[gpui::test]
fn a_conflict_shows_the_banner_and_the_tools_and_continue_finishes_with_the_original_message(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_conflict");
    let checkout = repository(&sandbox, "conflict");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Add g.txt", "Retry sensor reads after a timeout", "Log the sensor that timed out"]);
    let retry = id(&checkout, "main~1");

    assert!(execute(&h, cx, ids::START));
    h.wait_dialog::<CherryPickDialog>(cx);
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-pick stopped: 1 file has conflicts");
    let banner = banner(&h, cx);
    assert!(
        pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible() && banner.conflicts().len() == 1)),
        "the banner did not appear"
    );

    banner.read_with(cx, |banner, _| {
        assert_eq!(banner.headline(), "Cherry-picking 2 of 3 stopped: 1 file has conflicts");
        let steps: Vec<_> = banner.steps().iter().map(|step| (step.kind, step.text.clone())).collect();
        assert_eq!(
            steps,
            [
                (
                    CherryPickStepKind::Applied,
                    format!("Log the sensor that timed out · applied as {}", &id(&checkout, "HEAD")[..8])
                ),
                (CherryPickStepKind::Stopped, format!("Retry sensor reads after a timeout ({})", &retry[..8])),
                (CherryPickStepKind::Remaining, "1 more after it".to_string()),
            ]
        );
        assert!(!banner.can_continue());
        assert_eq!(banner.continue_reason(), "Resolve and stage f.txt first");
        assert!(!banner.skip_is_default());
        assert_eq!(
            banner.message_note().as_deref(),
            Some(
                format!(
                    "Commit message: the original's, ending with “(cherry picked from commit {}…)”. Continue commits it.",
                    &retry[..8]
                )
                .as_str()
            )
        );
    });
    assert_eq!(h.controller.read_with(cx, |controller, _| controller.view()), WorkspaceView::Changes);
    let (_, tooltip, enabled, _) = command_text(&h, cx, ids::CONTINUE);
    assert!(!enabled);
    assert_eq!(tooltip, "Resolve and stage f.txt first");

    let conflict = h.changes.read_with(cx, |changes, _| {
        changes.unstaged().iter().find(|file| file.is_conflict()).cloned().expect("a conflicted file")
    });
    h.changes.update(cx, |changes, cx| changes.select(Some(&conflict), cx));
    let ours = command_text(&h, cx, ids::USE_OURS);
    let theirs = command_text(&h, cx, ids::USE_THEIRS);
    assert_eq!(
        (ours.0, theirs.0, theirs.2),
        ("Use feature's version".to_string(), format!("Use {}'s version", &retry[..8]), true)
    );
    assert!(execute(&h, cx, ids::USE_THEIRS));
    assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.can_continue())));
    assert_eq!(
        banner.read_with(cx, |banner, _| banner.headline()),
        "Cherry-picking 2 of 3 stopped: conflicts resolved"
    );
    assert_eq!(status(&checkout), "M  f.txt");
    wait_notice(&h, cx, "Resolved f.txt");
    // Continue commits it: the composer steps aside, so a message typed there cannot replace the original's.
    h.type_message(cx, "My own message");
    assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.owns_commit())));
    h.composer.read_with(cx, |composer, cx| {
        assert!(!composer.can_commit(cx));
        assert_eq!(
            composer.commit_blocked_reason(cx).as_deref(),
            Some("Continue the cherry-pick instead: it commits with the original message")
        );
    });
    assert_eq!(
        std::fs::read_to_string(checkout.join("f.txt")).unwrap().replace("\r\n", "\n"),
        format!("a retry\n{}", &LINES[2..])
    );

    assert!(execute(&h, cx, ids::CONTINUE));
    wait_notice(&h, cx, "Cherry-picked 3 commits to feature");
    assert!(pump(cx, |cx| !banner_visible(&h, cx)));
    assert_eq!(
        subjects(&checkout, 4),
        ["Add g.txt", "Retry sensor reads after a timeout", "Log the sensor that timed out", "Feature edits line a"]
    );
    assert_eq!(
        message_of(&checkout, "HEAD~1"),
        format!("Retry sensor reads after a timeout\n\n(cherry picked from commit {retry})")
    );
    // Continue counts every commit the sequence made, so Show selects all three.
    let actions = h.operations.read_with(cx, |operations, _| operations.notice_actions().to_vec());
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].label.as_ref(), "Show");
    assert_eq!(actions[0].tooltip.as_ref().unwrap().as_ref(), "Select the 3 new commits in History");
    assert_eq!(status(&checkout), "");
    assert!(!banner.read_with(cx, |banner, _| banner.owns_commit()));
}

#[gpui::test]
fn skip_leaves_the_stopped_commit_out_and_abort_returns_the_branch_after_confirming(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_skipabort");
    let checkout = repository(&sandbox, "skipabort");
    let original = id(&checkout, "HEAD");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    let banner = banner(&h, cx);

    select(&h, cx, &["Retry sensor reads after a timeout", "Add g.txt"]);
    assert!(execute(&h, cx, ids::START));
    h.wait_dialog::<CherryPickDialog>(cx);
    accept_open(&h, cx);
    assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible() && banner.conflicts().len() == 1)));
    wait_idle(&h, cx);
    assert!(execute(&h, cx, ids::SKIP));
    assert!(pump(cx, |cx| !banner_visible(&h, cx)));
    wait_notice(&h, cx, "Cherry-picked 1 commit to feature");
    assert_eq!(subjects(&checkout, 2), ["Add g.txt", "Feature edits line a"]);
    let tip = h.operations.read_with(cx, |operations, _| operations.notice_actions()[0].tooltip.clone().unwrap());
    assert_eq!(tip.as_ref(), "Select the new commit in History");

    run(&checkout, &["reset", "--quiet", "--hard", &original]);
    refresh_and_wait(&h, cx);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Log the sensor that timed out", "Retry sensor reads after a timeout"]);
    assert!(execute(&h, cx, ids::START));
    h.wait_dialog::<CherryPickDialog>(cx);
    accept_open(&h, cx);
    assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible() && banner.conflicts().len() == 1)));
    wait_idle(&h, cx);
    assert!(execute(&h, cx, ids::ABORT));
    let confirm = h.wait_dialog::<ConfirmationDialog>(cx);
    confirm.read_with(cx, |confirm, _| {
        let state = confirm.dialog();
        assert_eq!(state.title.as_ref(), "Abort the cherry-pick?");
        assert_eq!(state.primary_text.as_ref(), "Abort cherry-pick");
        assert!(state.destructive);
        assert_eq!(
            confirm.message.as_ref(),
            "This returns feature to where it was before the cherry-pick: the 1 commit it applied and any conflict resolution are removed."
        );
    });
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-pick aborted · feature is back where it was");
    assert!(pump(cx, |cx| !banner_visible(&h, cx)));
    assert_eq!(id(&checkout, "HEAD"), original);
    assert_eq!(status(&checkout), "");
}

/// A file the built-in engine cannot remove (its folder may not be written) stays, as with Git, and the notice names it:
/// after a finished pick, after one that stops, and after its abort.
#[cfg(unix)]
#[gpui::test]
fn a_file_a_pick_or_its_abort_cannot_remove_is_named_in_the_notice(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("cp_kept");
    let checkout = repository(&sandbox, "kept");
    run(&checkout, &["switch", "--quiet", "main"]);
    std::fs::create_dir(checkout.join("held")).unwrap();
    for name in ["one", "two"] {
        sandbox.write(&checkout, &format!("held/{name}.txt"), "x\n");
    }
    sandbox.commit(&checkout, "Held files");
    run(&checkout, &["branch", "work"]);
    std::fs::remove_file(checkout.join("held/one.txt")).unwrap();
    sandbox.commit(&checkout, "Remove one");
    std::fs::remove_file(checkout.join("held/two.txt")).unwrap();
    sandbox.write(&checkout, "g.txt", "g of main\n");
    sandbox.commit(&checkout, "Remove two");
    sandbox.write(&checkout, "held/new.txt", "new\n");
    sandbox.write(&checkout, "g.txt", "g of main again\n");
    sandbox.commit(&checkout, "Add new");
    run(&checkout, &["switch", "--quiet", "work"]);
    sandbox.write(&checkout, "g.txt", "g of work\n");
    sandbox.commit(&checkout, "Work on g");

    let held = checkout.join("held");
    let rights = |mode: u32| std::fs::set_permissions(&held, std::fs::Permissions::from_mode(mode)).unwrap();
    rights(0o555);
    let stops = std::fs::write(held.join("probe"), "").is_err();
    rights(0o755);
    if !stops {
        eprintln!("not run: a folder's rights stop nothing here");
        return;
    }
    let (h, _) = Harness::open_native(cx, &checkout);
    show_branch(&h, cx, "main", true);
    let pick = |cx: &mut TestAppContext, subject: &str| {
        select(&h, cx, &[subject]);
        assert!(execute(&h, cx, ids::START));
        h.wait_dialog::<CherryPickDialog>(cx);
        accept_open(&h, cx);
    };
    let missing = std::cell::RefCell::new(Vec::new());
    let named = |cx: &mut TestAppContext, start: &str, file: &str| {
        let right = |text: Option<String>| {
            text.is_some_and(|text| text.starts_with(start) && text.contains(&format!("{file} could not be removed")))
        };
        if !pump(cx, |cx| right(h.notice(cx).map(|text| text.to_string()))) {
            missing.borrow_mut().push(format!("{start} .. {file}: {:?}", h.notice(cx)));
        }
    };

    rights(0o555);
    pick(cx, "Remove one");
    named(cx, "Cherry-picked 1 commit to work.", "held/one.txt");
    wait_idle(&h, cx);
    rights(0o755);
    std::fs::remove_file(held.join("one.txt")).unwrap();
    refresh_and_wait(&h, cx);

    // a pick that stops at g.txt
    show_branch(&h, cx, "main", true);
    rights(0o555);
    pick(cx, "Remove two");
    named(cx, "Cherry-pick stopped: 1 file has conflicts.", "held/two.txt");
    wait_idle(&h, cx);
    rights(0o755);
    std::fs::remove_file(held.join("two.txt")).unwrap();
    run(&checkout, &["cherry-pick", "--abort"]);
    refresh_and_wait(&h, cx);

    // the abort of one that made held/new.txt
    show_branch(&h, cx, "main", true);
    pick(cx, "Add new");
    assert!(pump(cx, |cx| banner_visible(&h, cx)));
    wait_idle(&h, cx);
    rights(0o555);
    assert!(execute(&h, cx, ids::ABORT));
    h.wait_dialog::<ConfirmationDialog>(cx);
    accept_open(&h, cx);
    named(cx, "Cherry-pick aborted.", "held/new.txt");
    wait_idle(&h, cx);
    rights(0o755);
    assert!(missing.borrow().is_empty(), "not named: {:#?}", missing.borrow());
}

#[gpui::test]
fn a_cherry_pick_found_at_start_shows_the_banner_and_an_empty_commit_offers_skip(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_found");
    let checkout = repository(&sandbox, "found");
    let log = id(&checkout, "main~2");
    run(&checkout, &["cherry-pick", &log]);
    // Started in a terminal: the same change again stops as empty ("The previous cherry-pick is now empty").
    assert!(!try_run(&checkout, &["cherry-pick", &log, &id(&checkout, "main")]));
    let h = Harness::open(cx, &checkout);
    let banner = banner(&h, cx);
    assert!(
        pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible())),
        "the banner did not appear for the state found at start"
    );

    banner.read_with(cx, |banner, _| {
        assert_eq!(banner.headline(), "Cherry-picking 1 of 2 stopped: feature already has this change");
        assert!(banner.is_empty());
        assert!(banner.skip_is_default());
        assert!(!banner.can_continue());
        assert_eq!(
            banner.explanation().as_deref(),
            Some("Nothing is left to commit: feature already has this change, so the copy would be empty. Skip it to go on.")
        );
        assert_eq!(banner.message_note(), None);
    });
    assert_eq!(
        command_text(&h, cx, ids::CONTINUE).1,
        "Nothing to commit: feature already has this change. Skip this commit instead"
    );
    // The banner owns the state: the status row shows the checkout's path, not "Continue in Terminal" (C#: `IdleText`).
    let status_row = h.shell.read_with(cx, |shell, _| shell.status().clone());
    let text = status_row.read_with(cx, |status, _| status.idle_text().to_string());
    assert!(text.ends_with("found"), "the status row says {text:?}");
    // History can't start another cherry-pick meanwhile.
    show_branch(&h, cx, "main", false);
    select(&h, cx, &["Retry sensor reads after a timeout"]);
    assert_eq!(cherry_pick_reason(&h, cx).1, "Finish the cherry-pick in progress first");

    assert!(execute(&h, cx, ids::SKIP));
    assert!(pump(cx, |cx| !banner_visible(&h, cx)));
    assert_eq!(subjects(&checkout, 2), ["Add g.txt", "Log the sensor that timed out"]);
}

#[gpui::test]
fn a_merge_commit_is_picked_against_the_parent_chosen_and_names_the_parents(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_merge");
    let checkout = repository(&sandbox, "merge");
    run(&checkout, &["switch", "--quiet", "-c", "side", "main~3"]);
    sandbox.write(&checkout, "side.txt", "side\n");
    sandbox.commit(&checkout, "Side work");
    run(&checkout, &["switch", "--quiet", "main"]);
    run(&checkout, &["merge", "--quiet", "--no-ff", "-m", "Merge side", "side"]);
    run(&checkout, &["switch", "--quiet", "feature"]);
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Merge side"]);

    let dialog = open_dialog(&h, cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.has_merge()));
    assert!(
        pump(cx, |cx| dialog.read_with(cx, |dialog, _| {
            dialog.parent_choices().len() == 2 && dialog.parent_choices()[0].label.ends_with("Add g.txt")
        })),
        "the parents were not named"
    );
    dialog.read_with(cx, |dialog, _| {
        let labels: Vec<_> = dialog.parent_choices().iter().map(|choice| choice.label.clone()).collect();
        assert_eq!(labels, ["Parent 1 (mainline) · Add g.txt", "Parent 2 · Side work"]);
        assert_eq!(dialog.selected_parent().unwrap().number, 1);
        assert!(dialog.command_line().contains(" -x -m 1 "), "{}", dialog.command_line());
    });
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-picked 1 commit to feature");
    assert_eq!(subjects(&checkout, 1)[0], "Merge side");
    assert!(checkout.join("side.txt").exists());
    assert_eq!(run(&checkout, &["log", "-1", "--format=%P"]).trim().split(' ').count(), 1);
}

#[gpui::test]
fn uncommitted_changes_are_stashed_first_or_kept_and_staged_ones_must_be_stashed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_dirty");
    let checkout = repository(&sandbox, "dirty");
    sandbox.write(&checkout, "README.md", "# work in progress\n");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Log the sensor that timed out"]);

    let dialog = open_dialog(&h, cx);
    dialog.read_with(cx, |dialog, _| {
        let state = dialog.dialog();
        assert_eq!(state.primary_text.as_ref(), "Stash and cherry-pick 1 commit");
        assert_eq!(state.secondary_text.as_deref(), Some("Keep changes"));
        assert_eq!(
            dialog.changes_note().as_deref(),
            Some("1 changed file uncommitted on feature. Stash it so the cherry-pick starts clean, or keep it if the commits don't touch it.")
        );
    });
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-picked 1 commit to feature · changes stashed");
    assert_eq!(subjects(&checkout, 1)[0], "Log the sensor that timed out");
    assert_eq!(status(&checkout), "");
    assert_eq!(
        run(&checkout, &["stash", "list"]).trim(),
        "stash@{0}: On feature: Before cherry-picking 1 commit from main"
    );

    // Kept: a change the commit doesn't touch stays where it is.
    sandbox.write(&checkout, "README.md", "# more work\n");
    refresh_and_wait(&h, cx);
    wait_marks(&h, cx);
    select(&h, cx, &["Add g.txt"]);
    let dialog = open_dialog(&h, cx);
    accept_secondary_open(&h, cx);
    assert!(!dialog.read_with(cx, |dialog, _| dialog.stash_first()));
    wait_notice(&h, cx, "Cherry-picked 1 commit to feature");
    assert_eq!(subjects(&checkout, 1)[0], "Add g.txt");
    assert_eq!(status(&checkout), "M README.md");

    // Staged changes: Git refuses over them, so there is no "Keep changes".
    run(&checkout, &["add", "README.md"]);
    refresh_and_wait(&h, cx);
    wait_marks(&h, cx);
    select(&h, cx, &["Retry sensor reads after a timeout"]);
    let dialog = open_dialog(&h, cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(!dialog.can_keep_changes());
        assert_eq!(dialog.dialog().secondary_text, None);
        assert_eq!(
            dialog.changes_note().as_deref(),
            Some("1 changed file uncommitted on feature, staged. A cherry-pick needs a clean index, so it is stashed first.")
        );
    });
    dialog.update(cx, |dialog, cx| dialog.set_no_commit(true, cx));
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.can_keep_changes());
        assert_eq!(dialog.dialog().secondary_text.as_deref(), Some("Keep changes"));
    });
    cancel_open(&h, cx);
}

#[gpui::test]
fn an_untracked_file_in_the_way_offers_the_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_untracked");
    let checkout = repository(&sandbox, "untracked");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Add g.txt"]);
    // Created after the dialog read the status: Git finds it in the way.
    let dialog = open_dialog(&h, cx);
    let _ = dialog;
    sandbox.write(&checkout, "g.txt", "mine\n");
    accept_open(&h, cx);
    let offer = h.wait_dialog::<ConfirmationDialog>(cx);
    offer.read_with(cx, |offer, _| {
        assert_eq!(offer.dialog().title.as_ref(), "Could not cherry-pick to feature");
        assert_eq!(offer.target.as_deref(), Some("g.txt"));
        assert_eq!(offer.dialog().primary_text.as_ref(), "Stash and cherry-pick");
    });
    accept_open(&h, cx);
    wait_notice(&h, cx, "Cherry-picked 1 commit to feature · changes stashed");
    assert_eq!(subjects(&checkout, 1)[0], "Add g.txt");
    assert_eq!(std::fs::read_to_string(checkout.join("g.txt")).unwrap().replace("\r\n", "\n"), "g\n");
    assert_eq!(
        run(&checkout, &["stash", "list"]).trim(),
        "stash@{0}: On feature: Before cherry-picking 1 commit from main"
    );
    assert!(!banner_visible(&h, cx));
}

#[gpui::test]
fn the_start_command_is_off_in_this_checkouts_own_history_and_says_why(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_own");
    let checkout = repository(&sandbox, "own");
    let h = Harness::open(cx, &checkout);
    h.enter_history(cx);
    assert!(pump(cx, |cx| !h.history.read_with(cx, |history, _| history.branches().is_empty())));
    let (_, tooltip, enabled, visible) = command_text(&h, cx, ids::START);
    assert!(!enabled && !visible);
    assert_eq!(tooltip, "Choose another branch in History of… to cherry-pick its commits");
    assert!(!execute(&h, cx, ids::START));
    // The banner's commands are off, with their reasons, while nothing is in progress.
    for command in [ids::CONTINUE, ids::SKIP, ids::ABORT] {
        assert!(!command_text(&h, cx, command).2, "{command}");
    }
    assert_eq!(command_text(&h, cx, ids::SKIP).1, "No cherry-pick is in progress");
    assert_eq!(command_text(&h, cx, ids::USE_OURS).1, "Select a file with a conflict");
    assert_eq!(command_text(&h, cx, ids::USE_OURS).0, "Use this checkout's version");
}

/// While "Compare branches" covers History, the shortcut does not act on the commits that are selected behind it.
#[gpui::test]
fn the_start_command_is_off_while_the_commits_are_covered(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_covered");
    let checkout = repository(&sandbox, "covered");
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Add g.txt"]);
    assert!(command_text(&h, cx, ids::START).2);
    h.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    h.when_idle(cx);
    let (_, tooltip, enabled, _) = command_text(&h, cx, ids::START);
    assert_eq!((tooltip.as_str(), enabled), ("Leave “Compare branches” first", false));
    assert!(!execute(&h, cx, ids::START));

    let compare = h.controller.read_with(cx, |controller, _| controller.compare().clone());
    compare.update(cx, |compare, cx| compare.close(cx));
    h.wait_commits(cx);
    wait_marks(&h, cx);
    assert!(command_text(&h, cx, ids::START).2, "{:?}", command_text(&h, cx, ids::START));
}

// C#: CherryPickGitTests.Parent_two_with_ordinary_commits_is_refused_in_the_dialog.
#[gpui::test]
fn parent_two_with_ordinary_commits_is_refused_in_the_dialog(cx: &mut TestAppContext) {
    use sgd_core::Commit;
    use sgd_workspace::workflow::CherryPickPlan;
    let make = |id: char, parents: &[char], subject: &str| Commit {
        id: id.to_string().repeat(40),
        parents: parents.iter().map(|parent| parent.to_string().repeat(40)).collect(),
        author: "Sam Lee".into(),
        date: "2026-01-05T09:00:00+00:00".into(),
        subject: subject.into(),
    };
    let merge = make('a', &['b', 'c'], "Merge side");
    let plain = make('d', &['b'], "Plain");
    let plan = CherryPickPlan {
        oldest_first: vec![plain, merge],
        already_there: Vec::new(),
        source: "main".into(),
        target: "feature".into(),
        expected_head: "e".repeat(40),
    };
    let dialog = cx.new(|_| CherryPickDialog::new(plan, 0, false));
    assert!(dialog.read_with(cx, |dialog, cx| dialog.can_accept(cx)));
    dialog.update(cx, |dialog, cx| dialog.set_selected_parent(2, cx));
    dialog.read_with(cx, |dialog, cx| {
        assert!(!dialog.can_accept(cx));
        assert_eq!(
            dialog.parent_problem().as_deref(),
            Some("Parent 2 applies to every commit, and not every selected commit has one. Cherry-pick the merge commit on its own.")
        );
        assert_eq!(dialog.command_line(), "git cherry-pick -x -m 2 dddddddd aaaaaaaa");
    });
}

// -------------------------------------------------------------------------- the recheck of T5d: after "Stash and cherry-pick"

/// The text the status row and the Details dialog show when the engine declines a pick by name (or a lock another
/// program holds, or Git refuses) after the changes went to the stash: the stash is named first, then the reason.
#[test]
fn a_failure_after_the_stash_says_the_changes_are_in_it_whatever_the_failure() {
    let stash = "Before cherry-picking 2 commits from main";
    let declined = anyhow::Error::new(sgd_core::Unsupported {
        operation: "cherry-pick".into(),
        requirement: "a commit is a root commit, which is not picked here yet; nothing was changed".into(),
    });
    let text = CherryPickActions::after_stash(declined, stash).to_string();
    assert!(
        text.starts_with(&format!("The cherry-pick was not done. Your changes are safe in the stash “{stash}”.\n\n"))
    );
    assert!(text.contains("can't cherry-pick yet"), "{text}");

    let held = anyhow::Error::new(sgd_core::native_write::LockHeld {
        operation: "cherry-pick".into(),
        lock: "index.lock".into(),
        folder: None,
    });
    let text = CherryPickActions::after_stash(held, stash).to_string();
    assert!(text.contains(&format!("safe in the stash “{stash}”")), "{text}");
    assert!(text.contains("index.lock"), "{text}");

    let refused = anyhow::Error::new(sgd_core::GitError { message: "fatal: refused".into(), exit_code: 128 });
    let wrapped = CherryPickActions::after_stash(refused, stash);
    assert_eq!(
        wrapped.to_string(),
        format!("Could not cherry-pick. Your changes are safe in the stash “{stash}”.\n\nfatal: refused")
    );
    assert_eq!(wrapped.downcast_ref::<sgd_core::GitError>().map(|e| e.exit_code), Some(128));
}

/// A pick that stops after the first commit, once the changes were stashed: the status row says so.
#[gpui::test]
fn a_pick_that_stops_after_a_commit_once_the_changes_are_stashed_says_where_they_are(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_stop_after_stash");
    let checkout = repository(&sandbox, "stopafter");
    sandbox.write(&checkout, "README.md", "# work in progress\n");
    // the second commit of the pick is refused by a hook: the first one passes
    let hook = checkout.join(".git").join("hooks").join("prepare-commit-msg");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\nn=$(cat .git/hook-count 2>/dev/null || echo 0)\necho $((n+1)) > .git/hook-count\n[ \"$n\" -ge 1 ] && exit 1\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // without the executable bit neither Git nor the engine runs a hook
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Log the sensor that timed out", "Add g.txt"]);
    let _dialog = open_dialog(&h, cx);
    accept_open(&h, cx);
    assert!(
        pump(cx, |cx| h.operations.read_with(cx, |operations, _| operations.has_error())),
        "no error; notice {:?}",
        h.notice(cx)
    );
    let error = h.operations.read_with(cx, |operations, _| operations.error().cloned()).unwrap();
    let stash = "Before cherry-picking 2 commits from main";
    assert!(
        error.details.contains(&format!("Your changes are safe in the stash “{stash}”")),
        "{} / {}",
        error.summary,
        error.details
    );
    assert_eq!(run(&checkout, &["stash", "list"]).trim(), format!("stash@{{0}}: On feature: {stash}"));
}

/// With one commit and a failure that is no stop: `commit.cleanup` with no value is refused by name before any pick, so
/// nothing was changed and the stashed changes come back.
#[gpui::test]
fn a_pick_refused_after_the_changes_are_stashed_brings_them_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_refused_after_stash");
    let checkout = repository(&sandbox, "refusedafter");
    sandbox.write(&checkout, "README.md", "# work in progress\n");
    let config = checkout.join(".git").join("config");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}[commit]\n\tcleanup\n")).unwrap();
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Add g.txt"]);
    let _dialog = open_dialog(&h, cx);
    accept_open(&h, cx);
    assert!(
        pump(cx, |cx| h.operations.read_with(cx, |operations, _| operations.has_error())),
        "no error; notice {:?}",
        h.notice(cx)
    );
    let error = h.operations.read_with(cx, |operations, _| operations.error().cloned()).unwrap();
    let text = format!("{}\n{}", error.summary, error.details);
    assert!(!text.contains("stash"), "{text}");
    assert!(text.contains("commit.cleanup"), "{text}");
    assert_eq!(run(&checkout, &["stash", "list"]).trim(), "");
    assert_eq!(std::fs::read_to_string(checkout.join("README.md")).unwrap(), "# work in progress\n");
}

/// A folder, or junk, in the place of one of the files of a cherry-pick of two commits stopped on the first. The band
/// shows all the same, says that the details cannot be shown, and offers only Abort, which works where the engine can
/// (it needs `sequencer/head`).
fn damaged_state_still_shows_the_band(cx: &mut TestAppContext, while_open: bool) {
    let files = ["CHERRY_PICK_HEAD", "sequencer/todo", "sequencer/opts", "sequencer/head", "MERGE_MSG"];
    for (file, folder) in files.into_iter().flat_map(|file| [(file, true), (file, false)]) {
        // (any text is a message)
        if file == "MERGE_MSG" && !folder {
            continue;
        }
        let case = format!("{file}, {}, while open: {while_open}", if folder { "a folder" } else { "junk" });
        let sandbox = Sandbox::new("cp_damaged");
        let checkout = repository(&sandbox, "damaged");
        let original = id(&checkout, "HEAD");
        assert!(!try_run(&checkout, &["cherry-pick", &id(&checkout, "main~1"), &id(&checkout, "main")]));
        let damage = || {
            let path = checkout.join(".git").join(file);
            let _ = std::fs::remove_file(&path);
            match folder {
                true => std::fs::create_dir_all(&path).unwrap(),
                false => std::fs::write(&path, "junk\n").unwrap(),
            }
        };
        if !while_open {
            damage();
        }
        let (h, _git) = Harness::open_native(cx, &checkout);
        let banner = banner(&h, cx);
        if while_open {
            assert!(pump(cx, |cx| banner_visible(&h, cx)), "{case}: no band before the damage");
            damage();
            refresh_and_wait(&h, cx);
        }
        let unread = |banner: &CherryPickBanner| banner.state().is_some_and(|state| state.unread.is_some());
        assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| unread(banner))), "{case}: no band");
        banner.read_with(cx, |banner, _| {
            assert_eq!(banner.headline(), "Cherry-pick stopped", "{case}");
            let said = banner.explanation().unwrap();
            assert!(said.starts_with("This cherry-pick's details cannot be shown: "), "{case}: {said}");
            assert!(said.contains(file) && said.ends_with(". It can be aborted."), "{case}: {said}");
            assert!(!banner.can_continue() && !banner.skip_is_default(), "{case}");
        });
        for command in [ids::CONTINUE, ids::SKIP] {
            let (_, tooltip, enabled, _) = command_text(&h, cx, command);
            assert!(!enabled && tooltip.contains("details cannot be shown"), "{case}: {command} {enabled} {tooltip}");
        }
        wait_idle(&h, cx);
        assert!(execute(&h, cx, ids::ABORT), "{case}: Abort is off");
        h.wait_dialog::<ConfirmationDialog>(cx);
        accept_open(&h, cx);
        if file == "sequencer/head" {
            assert!(pump(cx, |cx| h.operations.read_with(cx, |operations, _| operations.error().is_some())), "{case}");
            assert_ne!(id(&checkout, "HEAD"), "", "{case}");
        } else {
            wait_notice(&h, cx, "Cherry-pick aborted · feature is back where it was");
            let gone = pump(cx, |cx| !banner_visible(&h, cx));
            let left: Vec<_> =
                std::fs::read_dir(checkout.join(".git")).unwrap().map(|e| e.unwrap().file_name()).collect();
            let shown = banner.read_with(cx, |banner, _| banner.state().cloned());
            assert!(gone, "{case}: {left:?} {shown:?}");
            assert_eq!(id(&checkout, "HEAD"), original, "{case}");
        }
    }
}

#[gpui::test]
fn a_cherry_pick_with_unreadable_details_is_shown_and_can_be_aborted(cx: &mut TestAppContext) {
    damaged_state_still_shows_the_band(cx, false);
}

#[gpui::test]
fn the_band_stays_when_the_details_become_unreadable_while_open(cx: &mut TestAppContext) {
    damaged_state_still_shows_the_band(cx, true);
}

/// The question was about one cherry-pick; a terminal ends it and begins another while it stays open: the answer takes
/// nothing of the new one back.
#[gpui::test]
fn an_abort_answered_after_another_pick_began_throws_nothing_away(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_abort_late");
    let checkout = repository(&sandbox, "abortlate");
    let pick = |subject: &str| {
        let commit = id(&checkout, &format!("main^{{/{subject}}}"));
        assert!(!try_run(&checkout, &["cherry-pick", &commit]), "the pick was to stop on a conflict");
    };
    pick("Retry sensor reads");
    let (h, _git) = Harness::open_native(cx, &checkout);
    assert!(pump(cx, |cx| banner_visible(&h, cx)));
    wait_idle(&h, cx);
    assert!(execute(&h, cx, ids::ABORT));
    h.wait_dialog::<ConfirmationDialog>(cx);
    run(&checkout, &["cherry-pick", "--abort"]);
    sandbox.write(&checkout, "log.txt", "the feature's own log\n");
    sandbox.commit(&checkout, "Log here");
    pick("Log the sensor");
    sandbox.write(&checkout, "log.txt", "resolved by hand\n");
    let state = |checkout: &Path| (id(checkout, "HEAD"), id(checkout, "CHERRY_PICK_HEAD"), status(checkout));
    let before = state(&checkout);
    accept_open(&h, cx);
    assert!(pump(cx, |cx| h.operations.read_with(cx, |operations, _| operations.has_error())), "nothing is said");
    wait_idle(&h, cx);
    assert_eq!(state(&checkout), before);
    assert_eq!(std::fs::read_to_string(checkout.join("log.txt")).unwrap(), "resolved by hand\n");
}

// ------------------------------------------------------------------------- "Stash and cherry-pick" that does not go

/// `main` checked out; `side` has one commit with a large file that only the server at `port` can give, and a change of
/// `f.txt`. With `clash`, `main` has changed that file too. The person has a staged, an unstaged and a new file.
fn large_pick(sandbox: &Sandbox, port: u16, clash: bool) -> PathBuf {
    let main = sandbox.repository("large", &[("README.md", "# readme\n"), ("f.txt", "one\n")]);
    sandbox.write(&main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    run(&main, &["add", ".gitattributes"]);
    run(&main, &["commit", "--quiet", "-m", "Large files"]);
    run(&main, &["switch", "--quiet", "-c", "side"]);
    // (no filter is set up yet, so the pointer is stored as it is written)
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
    sandbox.write(&main, "big.bin", &pointer);
    sandbox.write(&main, "f.txt", "side\n");
    run(&main, &["add", "big.bin", "f.txt"]);
    run(&main, &["commit", "--quiet", "-m", "Side"]);
    run(&main, &["switch", "--quiet", "main"]);
    if clash {
        sandbox.write(&main, "f.txt", "main\n");
        run(&main, &["commit", "--quiet", "-am", "Main"]);
    }
    run(&main, &["remote", "add", "origin", &format!("http://127.0.0.1:{port}/r.git")]);
    sandbox.write(&main, "staged.txt", "staged\n");
    run(&main, &["add", "staged.txt"]);
    sandbox.write(&main, "README.md", "# unstaged\n");
    sandbox.write(&main, "new.txt", "new\n");
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        run(&main, &["config", key, value]);
    }
    main
}

/// HEAD, what is changed and how, what the person's files hold, and the stashes.
fn as_left(main: &Path) -> (String, String, Vec<Option<String>>, String) {
    let held = ["README.md", "staged.txt", "new.txt"].map(|name| std::fs::read_to_string(main.join(name)).ok());
    (
        run(main, &["rev-parse", "HEAD"]),
        run(main, &["status", "--porcelain"]),
        held.to_vec(),
        run(main, &["stash", "list"]),
    )
}

fn stash_and_pick(h: &Harness, cx: &mut TestAppContext) {
    show_branch(h, cx, "side", true);
    select(h, cx, &["Side"]);
    let dialog = open_dialog(h, cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.stash_first()));
    accept_open(h, cx);
}

#[gpui::test]
fn a_pick_that_cannot_get_a_large_file_gives_the_stashed_changes_back(cx: &mut TestAppContext) {
    for (name, mode) in [("gone", LargeServer::Gone), ("sign_in", LargeServer::SignIn)] {
        let sandbox = Sandbox::new(&format!("cp_large_{name}"));
        let main = large_pick(&sandbox, large_file_server(mode).0, false);
        let before = as_left(&main);
        let h = Harness::open(cx, &main);
        stash_and_pick(&h, cx);
        assert!(pump(cx, |cx| h.operations.read_with(cx, |o, _| o.has_error() && !o.is_busy())), "{name}");
        let said = h.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone()).unwrap_or_default());
        assert!(!said.contains("stash"), "{name}: {said}");
        assert_eq!(as_left(&main), before, "{name}");
    }
}

#[gpui::test]
fn a_cancelled_download_of_a_pick_gives_the_stashed_changes_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_large_cancel");
    let (port, asked) = large_file_server(LargeServer::Stalls);
    let main = large_pick(&sandbox, port, false);
    let before = as_left(&main);
    let h = Harness::open(cx, &main);
    let _cancel = cancel_once_asked(&h.operations, cx, asked, "ick");
    stash_and_pick(&h, cx);
    wait_notice(&h, cx, "Cherry-pick cancelled. Your changes are back.");
    wait_idle(&h, cx);
    assert!(!h.operations.read_with(cx, |o, _| o.has_error()));
    assert_eq!(as_left(&main), before);
}

#[gpui::test]
fn a_pick_that_stops_on_a_conflict_leaves_the_changes_in_the_stash_and_says_so(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_large_conflict");
    let main = large_pick(&sandbox, large_file_server(LargeServer::Gives).0, true);
    let h = Harness::open(cx, &main);
    stash_and_pick(&h, cx);
    wait_notice(&h, cx, "Cherry-pick stopped: 1 file has conflicts · changes stashed");
    wait_idle(&h, cx);
    assert_eq!(run(&main, &["stash", "list"]).lines().count(), 1);
    assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE);
    // nothing of the person's changes is in the checkout beside the conflict
    assert!(!main.join("new.txt").exists() && !main.join("staged.txt").exists());
}

fn sign_in(h: &Harness, cx: &mut TestAppContext) {
    let dialog = h.wait_dialog::<CredentialsDialog>(cx);
    dialog.update(cx, |dialog, _| {
        dialog.set_username("ann");
        dialog.set_secret(Secret::from_text("not-a-real-password"));
        dialog.set_save(false);
    });
    h.accept(cx);
}

#[gpui::test]
fn a_pick_asks_for_the_sign_in_of_a_large_file_and_goes_on(cx: &mut TestAppContext) {
    for given in [false, true] {
        let sandbox = Sandbox::new(&format!("cp_large_sign{given}"));
        let main = large_pick(&sandbox, large_file_server(LargeServer::SignIn).0, false);
        let before = as_left(&main);
        let h = Harness::open(cx, &main);
        attach_header(&h.shell, cx);
        stash_and_pick(&h, cx);
        h.wait_dialog::<CredentialsDialog>(cx);
        // while the question is open the changes are where the person left them
        assert_eq!(as_left(&main), before);
        if !given {
            cancel_open(&h, cx);
            wait_notice(&h, cx, "Cherry-pick cancelled. Your changes are back.");
            wait_idle(&h, cx);
            assert_eq!(as_left(&main), before);
            continue;
        }
        sign_in(&h, cx);
        wait_notice(&h, cx, "Cherry-picked 1 commit to main · changes stashed");
        wait_idle(&h, cx);
        assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE);
        assert_eq!(run(&main, &["stash", "list"]).lines().count(), 1);
    }
}

/// `side` has two commits: one that conflicts with `main`, then one with a large file, which is therefore asked for only
/// when the pick goes on. Picked here, resolved and staged: Continue or Skip is next.
fn stopped_before_a_large_file(sandbox: &Sandbox, port: u16, h_cx: &mut TestAppContext) -> (PathBuf, Harness) {
    let main = sandbox.repository("large", &[("f.txt", "one\n")]);
    sandbox.write(&main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    run(&main, &["add", ".gitattributes"]);
    run(&main, &["commit", "--quiet", "-m", "Large files"]);
    run(&main, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(&main, "f.txt", "side\n");
    run(&main, &["commit", "--quiet", "-am", "Clash"]);
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
    sandbox.write(&main, "big.bin", &pointer);
    run(&main, &["add", "big.bin"]);
    run(&main, &["commit", "--quiet", "-m", "Big"]);
    run(&main, &["switch", "--quiet", "main"]);
    sandbox.write(&main, "f.txt", "main\n");
    run(&main, &["commit", "--quiet", "-am", "Main"]);
    run(&main, &["remote", "add", "origin", &format!("http://127.0.0.1:{port}/r.git")]);
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        run(&main, &["config", key, value]);
    }
    let h = Harness::open(h_cx, &main);
    attach_header(&h.shell, h_cx);
    show_branch(&h, h_cx, "side", true);
    select(&h, h_cx, &["Big", "Clash"]);
    open_dialog(&h, h_cx);
    accept_open(&h, h_cx);
    wait_notice(&h, h_cx, "Cherry-pick stopped: 1 file has conflicts");
    wait_idle(&h, h_cx);
    sandbox.write(&main, "f.txt", "both\n");
    run(&main, &["add", "f.txt"]);
    refresh_and_wait(&h, h_cx);
    let banner = banner(&h, h_cx);
    assert!(pump(h_cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible() && banner.can_continue())));
    (main, h)
}

#[gpui::test]
fn continue_and_skip_ask_for_the_sign_in_and_go_on_where_they_were(cx: &mut TestAppContext) {
    for (skip, given) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("skip {skip}, signing in {given}");
        let sandbox = Sandbox::new(&format!("cp_large_go{skip}{given}"));
        let (main, h) = stopped_before_a_large_file(&sandbox, large_file_server(LargeServer::SignIn).0, cx);
        let held = || {
            (
                run(&main, &["rev-parse", "HEAD"]),
                run(&main, &["status", "--porcelain"]),
                std::fs::read_to_string(main.join("f.txt")).unwrap(),
                main.join(".git/CHERRY_PICK_HEAD").exists(),
            )
        };
        let before = held();
        assert!(execute(&h, cx, if skip { ids::SKIP } else { ids::CONTINUE }), "{case}");
        // (Skip asks first: the resolution that is staged goes with the commit)
        if skip {
            h.wait_dialog::<ConfirmationDialog>(cx);
            h.accept(cx);
        }
        pump(cx, |cx| h.dialog::<CredentialsDialog>(cx).is_some());
        assert!(
            h.dialog::<CredentialsDialog>(cx).is_some(),
            "{case}: no question; notice {:?}, error {:?}, HEAD {:?}",
            h.notice(cx),
            h.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone())),
            subjects(&main, 3)
        );
        assert_eq!(held(), before, "{case}");
        if !given {
            cancel_open(&h, cx);
            let what = if skip { "Skip" } else { "Continue" };
            wait_notice(&h, cx, &format!("{what} cancelled. Nothing was changed."));
            wait_idle(&h, cx);
            assert_eq!(held(), before, "{case}");
            continue;
        }
        sign_in(&h, cx);
        assert!(pump(cx, |cx| !banner_visible(&h, cx)), "{case}");
        wait_idle(&h, cx);
        assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE, "{case}");
        let made = if skip { vec!["Big", "Main"] } else { vec!["Big", "Clash", "Main"] };
        assert_eq!(subjects(&main, made.len()), made, "{case}");
    }
}

#[cfg(unix)]
#[gpui::test]
fn a_cancel_between_two_commits_says_how_far_the_pick_got(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("cp_cancel_between");
    let checkout = repository(&sandbox, "between");
    sandbox.write(&checkout, "README.md", "# work in progress\n");
    // the hook after the first commit waits until the Cancel has been pressed
    let hook = checkout.join(".git/hooks/post-commit");
    let mark = checkout.join(".git/first-commit-made");
    std::fs::write(&hook, format!("#!/bin/sh\n: > '{}'\nsleep 1\n", mark.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let h = Harness::open(cx, &checkout);
    show_branch(&h, cx, "main", true);
    select(&h, cx, &["Add g.txt", "Log the sensor that timed out"]);
    open_dialog(&h, cx);
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = asked.clone();
    std::thread::spawn(move || {
        while !mark.exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        seen.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let _cancel = cancel_once_asked(&h.operations, cx, asked, "ick");
    accept_open(&h, cx);
    assert!(pump(cx, |cx| h.operations.read_with(cx, |o, _| o.has_error() && !o.is_busy())));
    let error = h.operations.read_with(cx, |o, _| o.error().cloned()).unwrap();
    let text = format!("{}\n{}", error.summary, error.details);
    let stash = "Before cherry-picking 2 commits from main";
    assert!(
        text.contains(&format!("Cancelled after 1 of 2 commits. Your changes are safe in the stash “{stash}”.")),
        "{text}"
    );
    assert_eq!(run(&checkout, &["stash", "list"]).lines().count(), 1);
}

/// Among the person's changes is a large file as its pointer, which only the server can fill: `mine.bin`, which HEAD has
/// with another content. So bringing the changes back needs a download.
fn with_a_way_back_that_downloads(sandbox: &Sandbox, main: &Path) {
    const SMALL_ID: &str = "4c47b3e816fbe7d40cef9f665ba8f0be1ae68b5e8e7ed70f5b6bab7f70528e8f";
    let pointer =
        |id: &str, size: usize| format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize {size}\n");
    let store = main.join(".git/lfs/objects").join(&SMALL_ID[..2]).join(&SMALL_ID[2..4]);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join(SMALL_ID), "small\n").unwrap();
    sandbox.write(main, "mine.bin", &pointer(SMALL_ID, 6));
    // (the pointer is stored as it is written, without git-lfs)
    let plain = ["-c", "filter.lfs.process=", "-c", "filter.lfs.required=false"];
    run(main, &[&plain[..], &["add", "mine.bin"]].concat());
    run(main, &[&plain[..], &["commit", "--quiet", "-m", "Mine", "--", "mine.bin"]].concat());
    sandbox.write(main, "mine.bin", &pointer(MINE_ID, MINE.len()));
}

/// The operation's own Cancel has been used; the way back downloads all the same.
#[gpui::test]
fn the_way_back_downloads_large_files_after_a_cancel(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_way_back");
    let (port, asked) = large_file_server(LargeServer::Stalls);
    let main = large_pick(&sandbox, port, false);
    with_a_way_back_that_downloads(&sandbox, &main);
    let before = as_left(&main);
    let h = Harness::open(cx, &main);
    let _cancel = cancel_once_asked(&h.operations, cx, asked, "ick");
    stash_and_pick(&h, cx);
    wait_notice(&h, cx, "Cherry-pick cancelled. Your changes are back.");
    wait_idle(&h, cx);
    assert_eq!(as_left(&main), before);
    assert_eq!(std::fs::read_to_string(main.join("mine.bin")).unwrap(), MINE);
}

/// A Cancel during the way back leaves the changes in the stash, and the message names it.
#[gpui::test]
fn a_cancel_of_the_way_back_leaves_the_stash_and_names_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_way_back_cancel");
    let (port, asked) = large_file_server(LargeServer::GoneAndMineStalls);
    let main = large_pick(&sandbox, port, false);
    with_a_way_back_that_downloads(&sandbox, &main);
    let h = Harness::open(cx, &main);
    let _cancel = cancel_once_asked(&h.operations, cx, asked, "ick");
    stash_and_pick(&h, cx);
    let said = |cx: &mut TestAppContext| {
        let error = h.operations.read_with(cx, |o, _| o.error().map(|e| format!("{}\n{}", e.summary, e.details)));
        format!("{}\n{}", h.notice(cx).unwrap_or_default(), error.unwrap_or_default())
    };
    assert!(pump(cx, |cx| said(cx).contains("Before cherry-picking")), "{}", said(cx));
    wait_idle(&h, cx);
    assert_eq!(run(&main, &["stash", "list"]).lines().count(), 1);
    assert_eq!(std::fs::read_to_string(main.join("mine.bin")).unwrap(), "small\n");
    assert!(!main.join("new.txt").exists());
}

/// The first attempt stashes, meets the sign-in and brings the changes back with a Cancel step of its own; the same
/// operation then runs again, and Cancel stops its download.
#[gpui::test]
fn a_cancel_after_the_sign_in_stops_the_second_attempt(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_second");
    let (port, asked) = large_file_server(LargeServer::SignInThenStalls);
    let main = large_pick(&sandbox, port, false);
    with_a_way_back_that_downloads(&sandbox, &main);
    let before = as_left(&main);
    let h = Harness::open(cx, &main);
    attach_header(&h.shell, cx);
    let _cancel = cancel_once_asked(&h.operations, cx, asked, "ick");
    stash_and_pick(&h, cx);
    sign_in(&h, cx);
    wait_notice(&h, cx, "Cherry-pick cancelled. Your changes are back.");
    wait_idle(&h, cx);
    assert_eq!(as_left(&main), before);
    assert_eq!(run(&main, &["stash", "list"]), "");
}

/// What names the stash is a new error of words only: it can never be taken for a question, which would run the pick
/// again with the changes left in the stash.
#[gpui::test]
fn an_error_that_names_the_stash_asks_no_question(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_named");
    let main = large_pick(&sandbox, large_file_server(LargeServer::SignIn).0, false);
    run(&main, &["checkout", "--quiet", "--", "."]);
    run(&main, &["reset", "--quiet", "--hard"]);
    run(&main, &["clean", "--quiet", "-fd"]);
    let h = Harness::open(cx, &main);
    let session = h.controller.read_with(cx, |controller, _| controller.session().cloned()).unwrap();
    let side = run(&main, &["rev-parse", "side"]).trim().to_string();
    let picked =
        session.git.cherry_pick(&session.location, &[side], &Default::default(), None, &sgd_core::Cancel::new());
    let refused = picked.unwrap_err();
    assert!(sgd_core::needs_sign_in(&refused).is_some(), "{refused:#}");
    let named = CherryPickActions::after_stash(refused, "Mine");
    assert!(named.to_string().contains("safe in the stash “Mine”"), "{named}");
    assert!(sgd_core::needs_sign_in(&named).is_none());
    assert_eq!(named.chain().count(), 1, "no cause survives: {named:#}");
}

fn labels(h: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    h.operations.read_with(cx, |o, _| o.notice_actions().iter().map(|action| action.label.to_string()).collect())
}

/// Presses the button of the notice.
fn press(h: &Harness, cx: &mut TestAppContext, label: &'static str) {
    let operations = h.operations.clone();
    let window = cx.add_empty_window();
    window.update(|window, cx| operations.update(cx, |tracker, cx| tracker.run_notice_action(label, window, cx)));
}

/// After "Stash and cherry-pick" that stopped, the changes can't come back while the pick is in progress: the button is
/// there once it has been continued, skipped or aborted.
#[gpui::test]
fn the_end_of_a_stopped_pick_offers_to_bring_the_changes_back(cx: &mut TestAppContext) {
    for way in ["continue", "skip", "abort"] {
        let sandbox = Sandbox::new(&format!("cp_bring_{way}"));
        let checkout = sandbox.repository("bring", &[("f.txt", "one\n"), ("g.txt", "one\n")]);
        run(&checkout, &["switch", "--quiet", "-c", "side"]);
        sandbox.write(&checkout, "f.txt", "side\n");
        run(&checkout, &["commit", "--quiet", "-am", "Clash"]);
        run(&checkout, &["switch", "--quiet", "main"]);
        sandbox.write(&checkout, "f.txt", "main\n");
        run(&checkout, &["commit", "--quiet", "-am", "Main"]);
        sandbox.write(&checkout, "g.txt", "mine\n");
        let h = Harness::open(cx, &checkout);
        attach_header(&h.shell, cx);
        show_branch(&h, cx, "side", true);
        select(&h, cx, &["Clash"]);
        open_dialog(&h, cx);
        accept_open(&h, cx);
        wait_notice(&h, cx, "Cherry-pick stopped: 1 file has conflicts · changes stashed");
        assert_eq!(short(&h, cx).as_deref(), Some("Conflicts in 1 file"), "{way}: after the stash");
        wait_idle(&h, cx);
        assert_eq!(labels(&h, cx), Vec::<String>::new(), "{way}: not while the pick is in the way");
        let banner = banner(&h, cx);
        if way == "continue" {
            sandbox.write(&checkout, "f.txt", "both\n");
            // (the stashed change of g.txt then conflicts when it comes back)
            sandbox.write(&checkout, "g.txt", "of the pick\n");
            run(&checkout, &["add", "f.txt", "g.txt"]);
            refresh_and_wait(&h, cx);
            assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.can_continue())));
            assert!(execute(&h, cx, ids::CONTINUE));
        } else if way == "skip" {
            assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible())));
            assert!(execute(&h, cx, ids::SKIP));
        } else {
            assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible())));
            assert!(execute(&h, cx, ids::ABORT));
            h.wait_dialog::<ConfirmationDialog>(cx);
            let dialog = h.dialog::<ConfirmationDialog>(cx).unwrap();
            assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| !dialog.waiting)));
            accept_open(&h, cx);
        }
        assert!(
            pump(cx, |cx| labels(&h, cx).iter().any(|label| label == "Bring them back")),
            "{way}: {:?}",
            h.notice(cx)
        );
        wait_idle(&h, cx);
        press(&h, cx, "Bring them back");
        if way == "continue" {
            assert!(
                pump(cx, |cx| short(&h, cx).as_deref() == Some("Conflicts in 1 file · stash kept")),
                "{:?}",
                h.notice(cx)
            );
            wait_idle(&h, cx);
            assert_eq!(run(&checkout, &["stash", "list"]).lines().count(), 1);
            continue;
        }
        assert!(pump(cx, |_| run(&checkout, &["stash", "list"]).is_empty()), "{way}: {:?}", h.notice(cx));
        wait_idle(&h, cx);
        assert_eq!(std::fs::read_to_string(checkout.join("g.txt")).unwrap(), "mine\n", "{way}");
    }
}

/// The pick did not happen and the changes could not come back by themselves (a file appeared meanwhile): the button.
#[gpui::test]
fn changes_that_stay_in_the_stash_have_a_button(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_bring_kept");
    let (port, asked) = large_file_server(LargeServer::Stalls);
    let main = large_pick(&sandbox, port, false);
    let before = as_left(&main);
    let h = Harness::open(cx, &main);
    attach_header(&h.shell, cx);
    let changed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (flag, meanwhile) = (changed.clone(), main.join("meanwhile.txt"));
    std::thread::spawn(move || {
        while !asked.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::fs::write(meanwhile, "x\n").unwrap();
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let _cancel = cancel_once_asked(&h.operations, cx, changed, "ick");
    stash_and_pick(&h, cx);
    assert!(pump(cx, |cx| labels(&h, cx) == ["Bring them back"]), "{:?}", h.notice(cx));
    wait_idle(&h, cx);
    assert!(h.notice(cx).unwrap().starts_with("Cancelled. Your changes are in the stash"));
    press(&h, cx, "Bring them back");
    assert!(pump(cx, |_| run(&main, &["stash", "list"]).is_empty()), "{:?}", h.notice(cx));
    wait_idle(&h, cx);
    std::fs::remove_file(main.join("meanwhile.txt")).unwrap();
    assert_eq!(as_left(&main), before);
}

/// A file in conflict edited while the question of Skip or Abort is open: nothing is done, and the question comes again
/// with the file.
#[gpui::test]
fn a_file_in_conflict_edited_under_the_question_is_asked_about_again(cx: &mut TestAppContext) {
    for way in [ids::SKIP, ids::ABORT] {
        let sandbox = Sandbox::new("cp_lost_edited");
        let checkout = sandbox.repository("edited", &[("f.txt", "one\n")]);
        run(&checkout, &["switch", "--quiet", "-c", "side"]);
        sandbox.write(&checkout, "f.txt", "side\n");
        run(&checkout, &["commit", "--quiet", "-am", "Clash"]);
        run(&checkout, &["switch", "--quiet", "main"]);
        sandbox.write(&checkout, "f.txt", "main\n");
        run(&checkout, &["commit", "--quiet", "-am", "Main"]);
        let stopped = common::command().current_dir(&checkout).args(["cherry-pick", "side"]).output().unwrap();
        assert!(!stopped.status.success(), "the pick should stop");
        sandbox.write(&checkout, "staged.txt", "x\n");
        run(&checkout, &["add", "staged.txt"]);
        let h = Harness::open(cx, &checkout);
        let banner = banner(&h, cx);
        assert!(pump(cx, |cx| banner.read_with(cx, |banner, _| banner.is_visible())));
        wait_idle(&h, cx);
        let ready = |cx: &mut TestAppContext| {
            h.wait_dialog::<ConfirmationDialog>(cx);
            let dialog = h.dialog::<ConfirmationDialog>(cx).unwrap();
            assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| !dialog.waiting)));
            dialog
        };
        assert!(execute(&h, cx, way));
        let dialog = ready(cx);
        // Git wrote the conflict and nobody touched it: not listed.
        dialog.read_with(cx, |dialog, _| {
            assert_eq!((dialog.target.as_deref(), dialog.also.is_none()), (Some("staged.txt"), true), "{way}");
        });
        sandbox.write(&checkout, "f.txt", "resolved meanwhile\n");
        accept_open(&h, cx);
        assert!(
            pump(cx, |cx| h.dialog::<ConfirmationDialog>(cx).is_some_and(|dialog| {
                dialog.read_with(cx, |dialog, _| dialog.also.as_ref().is_some_and(|(_, files)| files == "f.txt"))
            })),
            "{way}: {:?}",
            h.notice(cx)
        );
        assert!(checkout.join(".git/CHERRY_PICK_HEAD").exists(), "{way} went through");
        assert_eq!(std::fs::read_to_string(checkout.join("f.txt")).unwrap(), "resolved meanwhile\n");
        ready(cx);
        accept_open(&h, cx);
        assert!(pump(cx, |_| !checkout.join(".git/CHERRY_PICK_HEAD").exists()), "{way}: {:?}", h.notice(cx));
        wait_idle(&h, cx);
    }
}

/// A clone stopped by Git at a conflict in `big.bin`, without any large content: main has one large file and `side`
/// another. `mains_large`: main's is the one the server is asked for, else side's.
fn large_conflict(sandbox: &Sandbox, port: u16, command: &str, mains_large: bool) -> PathBuf {
    let main = sandbox.repository("large", &[("README.md", "# readme\n")]);
    sandbox.write(&main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    run(&main, &["add", ".gitattributes"]);
    run(&main, &["commit", "--quiet", "-m", "Large files"]);
    // (no filter is set up yet, so the pointers are stored as they are written)
    let pointer =
        |id: &str, size: usize| format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize {size}\n");
    let (wanted, other) = (pointer(LARGE_ID, LARGE.len()), pointer(MINE_ID, MINE.len()));
    let (mains, sides) = if mains_large { (wanted, other) } else { (other, wanted) };
    for (branch, content) in [("side", sides), ("main", mains)] {
        if branch == "side" {
            run(&main, &["switch", "--quiet", "-c", "side"]);
        } else {
            run(&main, &["switch", "--quiet", "main"]);
        }
        sandbox.write(&main, "big.bin", &content);
        run(&main, &["add", "big.bin"]);
        run(&main, &["commit", "--quiet", "-m", branch]);
    }
    let stopped = common::command().current_dir(&main).args([command, "side"]).output().unwrap();
    assert!(!stopped.status.success(), "the premise: a conflict");
    run(&main, &["remote", "add", "origin", &format!("http://127.0.0.1:{port}/r.git")]);
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        run(&main, &["config", key, value]);
    }
    main
}

fn select_the_conflict(h: &Harness, cx: &mut TestAppContext) {
    let changes = h.changes.clone();
    assert!(pump(cx, |cx| changes.read_with(cx, |changes, _| changes.unstaged().iter().any(|item| item.is_conflict()))));
    changes.update(cx, |changes, cx| {
        let item = changes.unstaged().iter().find(|item| item.is_conflict()).cloned();
        changes.select(item.as_ref(), cx);
    });
    wait_idle(h, cx);
}

/// Taking a side downloads the large file first; Cancel leaves the conflict and the selection as they were.
#[gpui::test]
fn taking_a_side_downloads_the_large_file_and_can_be_cancelled(cx: &mut TestAppContext) {
    for (name, mode) in [("gives", LargeServer::Gives), ("stalls", LargeServer::Stalls)] {
        let sandbox = Sandbox::new(&format!("cp_take_{name}"));
        let (port, asked) = large_file_server(mode);
        let main = large_conflict(&sandbox, port, "merge", false);
        let held = std::fs::read(main.join("big.bin")).unwrap();
        let h = Harness::open(cx, &main);
        select_the_conflict(&h, cx);
        let _cancel =
            (mode == LargeServer::Stalls).then(|| cancel_once_asked(&h.operations, cx, asked, "version for big.bin"));
        assert!(execute(&h, cx, ids::USE_THEIRS));
        if mode == LargeServer::Gives {
            wait_notice(&h, cx, "Resolved big.bin");
            wait_idle(&h, cx);
            assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE);
            assert_eq!(run(&main, &["ls-files", "--unmerged"]), "");
        } else {
            wait_notice(&h, cx, "Cancelled. Nothing was changed.");
            wait_idle(&h, cx);
            assert!(!h.operations.read_with(cx, |o, _| o.has_error()));
            assert_eq!(std::fs::read(main.join("big.bin")).unwrap(), held);
            assert_ne!(run(&main, &["ls-files", "--unmerged"]), "");
            let changes = h.changes.clone();
            assert!(changes.read_with(cx, |changes, _| changes.selected().is_some_and(|item| item.path == "big.bin")));
        }
    }
}

/// An Abort that has to download a large file first shows it with Cancel. A server that wants a sign-in does not keep
/// the person in the conflict: the pointer is there, and the notice says why.
#[gpui::test]
fn abort_downloads_the_large_file_first_and_can_be_cancelled(cx: &mut TestAppContext) {
    for command in ["cherry-pick", "merge"] {
        for (name, mode) in
            [("gives", LargeServer::Gives), ("stalls", LargeServer::Stalls), ("sign_in", LargeServer::SignIn)]
        {
            let case = format!("{command}, {name}");
            let sandbox = Sandbox::new(&format!("cp_abort_{command}_{name}"));
            let (port, asked) = large_file_server(mode);
            let main = large_conflict(&sandbox, port, command, true);
            let held = std::fs::read(main.join("big.bin")).unwrap();
            let pending = main.join(".git").join(if command == "merge" { "MERGE_HEAD" } else { "CHERRY_PICK_HEAD" });
            let h = Harness::open(cx, &main);
            attach_header(&h.shell, cx);
            let abort = if command == "merge" { merge_commands::ABORT } else { ids::ABORT };
            assert!(
                pump(cx, |cx| registry(&h, cx).read_with(cx, |commands, cx| commands.can_execute(abort, cx))),
                "{case}"
            );
            wait_idle(&h, cx);
            let _cancel = (mode == LargeServer::Stalls).then(|| cancel_once_asked(&h.operations, cx, asked, "Abort"));
            assert!(execute(&h, cx, abort));
            if command == "merge" {
                h.wait_dialog::<AbortMergeDialog>(cx);
                let dialog = h.dialog::<AbortMergeDialog>(cx).unwrap();
                assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, cx| dialog.can_accept(cx))));
            } else {
                h.wait_dialog::<ConfirmationDialog>(cx);
                let dialog = h.dialog::<ConfirmationDialog>(cx).unwrap();
                assert!(pump(cx, |cx| dialog.read_with(cx, |dialog, _| !dialog.waiting)));
            }
            accept_open(&h, cx);
            match mode {
                LargeServer::Stalls => wait_notice(&h, cx, "Abort cancelled. Nothing was changed."),
                _ => assert!(pump(cx, |_| !pending.exists()), "{case}: {:?}", h.notice(cx)),
            }
            wait_idle(&h, cx);
            let said = h.notice(cx).unwrap_or_default();
            if mode == LargeServer::Gives {
                assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE, "{case}");
                assert!(said.contains("aborted"), "{case}: {said}");
            } else if mode == LargeServer::SignIn {
                assert!(said.contains("asks for a sign-in") && said.contains("Download LFS files"), "{case}: {said}");
                assert!(std::fs::read_to_string(main.join("big.bin")).unwrap().contains(LARGE_ID), "{case}");
            } else {
                assert!(pending.exists(), "{case}");
                assert_eq!(std::fs::read(main.join("big.bin")).unwrap(), held, "{case}");
            }
        }
    }
}
