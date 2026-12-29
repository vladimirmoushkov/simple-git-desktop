//! Port of the action side of `HistoryGitTests.cs` (squash, undo, a branch that moved underneath, the copy messages and
//! the medium fixture) and of the History and comparison commands of `HistoryActions.cs`, through the real shell, its
//! command registry, its dialogs and real Git. The platform (clipboard, terminal, editor, file picker) is a fake: no
//! test touches the real clipboard or starts a terminal.

mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{App, Entity, Task, TestAppContext};
use sgd_workspace::commands::{CommandRegistry, history_commands};
use sgd_workspace::dialogs::{ConfirmationDialog, DialogDefault, DialogModel};
use sgd_workspace::header::SavePathDialog;
use sgd_workspace::platform::{
    ClipboardService, EditorLauncher, FileFilter, FilePicker, ShellLaunchError, ShellLauncher,
};
use sgd_workspace::workflow::{
    CommitItem, CompareSide, CompareView, HistoryActions, HistoryPlatform, SquashDialog, UndoCommitDialog,
    WorkspaceView,
};

use common::{Harness, Sandbox, head, pump, run};

// ---------------------------------------------------------------------------------------------- fakes

#[derive(Default)]
struct FakeClipboard {
    texts: RefCell<Vec<String>>,
    fail: RefCell<bool>,
}

impl ClipboardService for FakeClipboard {
    fn set_text(&self, text: &str, _: &mut App) -> anyhow::Result<()> {
        if *self.fail.borrow() {
            anyhow::bail!("The clipboard is locked.");
        }
        self.texts.borrow_mut().push(text.to_string());
        Ok(())
    }
}

#[derive(Default)]
struct FakeShell {
    calls: Mutex<Vec<String>>,
    terminal: bool,
    fail: bool,
}

impl FakeShell {
    fn record(&self, call: String) -> Result<(), ShellLaunchError> {
        self.calls.lock().unwrap().push(call);
        if self.fail { Err(ShellLaunchError::new("The launcher refused.")) } else { Ok(()) }
    }
}

impl ShellLauncher for FakeShell {
    fn open_folder(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("open_folder {path}"))
    }

    fn reveal_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("reveal_file {path}"))
    }

    fn open_terminal(&self, directory: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("open_terminal {directory}"))
    }

    fn open_file(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("open_file {path}"))
    }

    fn open_uri(&self, uri: &str) -> Result<(), ShellLaunchError> {
        self.record(format!("open_uri {uri}"))
    }

    fn can_run_in_terminal(&self) -> bool {
        self.terminal
    }

    fn run_in_terminal(&self, directory: &str, program: &str, arguments: &[String]) -> Result<(), ShellLaunchError> {
        self.record(format!("run_in_terminal {directory} | {program} | {}", arguments.join(" ")))
    }
}

#[derive(Default)]
struct FakeEditor {
    calls: Mutex<Vec<(Option<String>, String)>>,
}

impl EditorLauncher for FakeEditor {
    fn open_in_editor(&self, editor_path: Option<&str>, file: &str) -> Result<(), ShellLaunchError> {
        self.calls.lock().unwrap().push((editor_path.map(str::to_string), file.to_string()));
        Ok(())
    }
}

struct FakeFiles {
    answer: Option<String>,
    asked: RefCell<Vec<String>>,
    /// The system has no save dialog.
    unavailable: std::cell::Cell<bool>,
}

impl FilePicker for FakeFiles {
    fn pick_folder(&self, _: &str, _: Option<&str>, _: &mut App) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }

    fn pick_file(
        &self,
        _: &str,
        _: Option<&str>,
        _: &[FileFilter],
        _: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }

    fn pick_save_file(
        &self,
        title: &str,
        suggested: Option<&str>,
        start: Option<&str>,
        filters: &[FileFilter],
        _: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        if self.unavailable.get() {
            return Task::ready(Err(anyhow::anyhow!("File dialogs are not available.")));
        }
        self.asked.borrow_mut().push(format!(
            "{title} | {} | {} | {}",
            suggested.unwrap_or(""),
            start.unwrap_or(""),
            filters.iter().map(|filter| filter.name.clone()).collect::<Vec<_>>().join(",")
        ));
        Task::ready(Ok(self.answer.clone()))
    }
}

struct Fakes {
    clipboard: Rc<FakeClipboard>,
    shell: Arc<FakeShell>,
    editor: Arc<FakeEditor>,
    files: Rc<FakeFiles>,
}

fn install(h: &Harness, cx: &mut TestAppContext, terminal: bool, answer: Option<PathBuf>) -> Fakes {
    let fakes = Fakes {
        clipboard: Rc::new(FakeClipboard::default()),
        shell: Arc::new(FakeShell { terminal, ..FakeShell::default() }),
        editor: Arc::new(FakeEditor::default()),
        files: Rc::new(FakeFiles {
            unavailable: Default::default(),
            answer: answer.map(|path| path.display().to_string()),
            asked: RefCell::default(),
        }),
    };
    let platform = HistoryPlatform {
        clipboard: fakes.clipboard.clone(),
        shell: Some(fakes.shell.clone()),
        editor: Some(fakes.editor.clone()),
        files: Some(fakes.files.clone()),
    };
    actions(h, cx).update(cx, |actions, cx| actions.set_platform(platform, cx));
    fakes
}

// ---------------------------------------------------------------------------------------------- helpers

fn actions(h: &Harness, cx: &mut TestAppContext) -> Entity<HistoryActions> {
    h.shell.read_with(cx, |shell, _| shell.history_actions().clone())
}

fn registry(h: &Harness, cx: &mut TestAppContext) -> Entity<CommandRegistry> {
    h.shell.read_with(cx, |shell, _| shell.commands().clone())
}

fn execute(h: &Harness, cx: &mut TestAppContext, id: &str) -> bool {
    let commands = registry(h, cx);
    let window = cx.add_empty_window();
    window.update(|window, cx| CommandRegistry::execute(&commands, id, window, cx))
}

fn can_execute(h: &Harness, cx: &mut TestAppContext, id: &str) -> bool {
    registry(h, cx).read_with(cx, |commands, cx| commands.can_execute(id, cx))
}

/// The command's tooltip while it is disabled: why it is.
fn blocked(h: &Harness, cx: &mut TestAppContext, id: &str) -> Option<String> {
    registry(h, cx).read_with(cx, |commands, _| {
        let command = commands.get(id).unwrap();
        (!command.is_enabled()).then(|| command.tooltip().to_string())
    })
}

fn label(h: &Harness, cx: &mut TestAppContext, id: &str) -> String {
    registry(h, cx).read_with(cx, |commands, _| commands.get(id).unwrap().label().to_string())
}

fn visible(h: &Harness, cx: &mut TestAppContext, id: &str) -> bool {
    registry(h, cx).read_with(cx, |commands, _| commands.get(id).unwrap().is_visible())
}

fn row(h: &Harness, cx: &mut TestAppContext, subject: &str) -> Arc<CommitItem> {
    h.history
        .read_with(cx, |history, _| history.commits().iter().find(|row| row.subject == subject).cloned())
        .unwrap_or_else(|| panic!("{subject} is not listed"))
}

fn select(h: &Harness, cx: &mut TestAppContext, subjects: &[&str]) {
    let rows: Vec<_> = subjects.iter().map(|subject| row(h, cx, subject)).collect();
    let primary = rows.first().cloned();
    h.history.update(cx, |history, cx| history.set_selection(rows, primary, cx));
}

fn linear(sandbox: &Sandbox, name: &str, count: usize) -> (PathBuf, Vec<String>) {
    let repo = sandbox.init(name);
    let mut ids = Vec::new();
    for index in 1..=count {
        sandbox.write(&repo, &format!("f{index}.txt"), &format!("{index}\n"));
        ids.push(sandbox.commit(&repo, &format!("commit {index}")));
    }
    (repo, ids)
}

fn wait_notice(h: &Harness, cx: &mut TestAppContext, text: &str) {
    assert!(
        pump(cx, |cx| h.notice(cx).as_deref() == Some(text)),
        "no notice {text:?}; have {:?}, error {:?}, dialog open {}",
        h.notice(cx),
        error_summary(h, cx),
        h.is_dialog_open(cx)
    );
}

fn error_summary(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    h.operations.read_with(cx, |operations, _| operations.error().map(|error| error.summary.to_string()))
}

fn lines(directory: &Path, args: &[&str]) -> Vec<String> {
    run(directory, args).lines().map(str::to_string).collect()
}

// ---------------------------------------------------------------------------------------------- published

/// `linear` with the upstream `origin/main` at commit number `pushed`.
fn pushed(sandbox: &Sandbox, name: &str, pushed: usize) -> PathBuf {
    let (repo, ids) = linear(sandbox, name, 4);
    run(&repo, &["remote", "add", "origin", "https://example.invalid/station.git"]);
    run(&repo, &["update-ref", "refs/remotes/origin/main", &ids[pushed - 1]]);
    run(&repo, &["branch", "--set-upstream-to=origin/main"]);
    repo
}

fn cancel(h: &Harness, cx: &mut TestAppContext) {
    let current = h.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("a dialog is open");
    cx.update(|cx| current.cancel(cx));
    pump(cx, |cx| !h.is_dialog_open(cx));
}

fn subtitle_after_reading<D: DialogModel>(cx: &mut TestAppContext, dialog: &Entity<D>) -> String {
    assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading())));
    dialog.read_with(cx, |dialog, _| dialog.dialog().subtitle.clone().unwrap_or_default().to_string())
}

#[gpui::test]
fn undo_and_squash_say_when_the_commits_are_already_on_the_remote(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("published");
    for (up_to, undo, squash) in [
        (4, "Already on origin: the next push must replace it.", "Already on origin: the next push must replace them."),
        (3, "", "Some are already on origin: the next push must replace them."),
        (2, "", ""),
    ] {
        let repo = pushed(&sandbox, &format!("repo{up_to}"), up_to);
        let h = Harness::open(cx, &repo);
        h.enter_history(cx);
        select(&h, cx, &["commit 4", "commit 3"]);
        assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
        let dialog = h.wait_dialog::<SquashDialog>(cx);
        let said = subtitle_after_reading(cx, &dialog);
        assert!(
            said.ends_with(&format!("Later commits are kept on top of it. {squash}").trim_end().to_string()),
            "{said}"
        );
        cancel(&h, cx);

        select(&h, cx, &["commit 4"]);
        assert!(execute(&h, cx, history_commands::UNDO_COMMIT));
        let dialog = h.wait_dialog::<UndoCommitDialog>(cx);
        let said = subtitle_after_reading(cx, &dialog);
        assert!(said.ends_with(&format!("the commit before it. {undo}").trim_end().to_string()), "{said}");
        cancel(&h, cx);
    }
}

// ---------------------------------------------------------------------------------------------- squash

// C#: HistoryGitTests.Squashing_three_commits_keeps_later_commits_and_staged_work (through the command and its dialog).
#[gpui::test]
fn squashing_three_commits_keeps_later_commits_and_staged_work(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("squash");
    let (repo, ids) = linear(&sandbox, "repo", 6);
    let tip_tree = run(&repo, &["rev-parse", "HEAD^{tree}"]).trim().to_string();
    sandbox.write(&repo, "staged.txt", "staged work\n");
    run(&repo, &["add", "staged.txt"]);

    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    select(&h, cx, &["commit 5", "commit 4", "commit 3"]);
    let plan_ids = h.history.read_with(cx, |history, _| {
        assert!(history.squash().allowed, "{}", history.squash().reason);
        history.squash_plan().unwrap().ids()
    });
    assert_eq!(plan_ids, vec![ids[2].clone(), ids[3].clone(), ids[4].clone()]);
    assert_eq!(label(&h, cx, history_commands::SQUASH_COMMITS), "Squash 3 commits…");
    assert!(visible(&h, cx, history_commands::SQUASH_COMMITS));
    assert!(!visible(&h, cx, history_commands::UNDO_COMMIT));

    assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
    let dialog = h.wait_dialog::<SquashDialog>(cx);
    // The dialog opens on the subjects already held; the full messages load behind it.
    assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading())));
    dialog.update(cx, |dialog, cx| dialog.set_message("squashed 3-5", cx));
    h.accept(cx);
    wait_notice(&h, cx, "Squashed 3 commits");

    assert_eq!(lines(&repo, &["log", "--format=%s", "main"]), ["commit 6", "squashed 3-5", "commit 2", "commit 1"]);
    assert_eq!(run(&repo, &["rev-parse", "HEAD^{tree}"]).trim(), tip_tree);
    assert_eq!(run(&repo, &["rev-parse", "HEAD~2"]).trim(), ids[1]);
    assert_eq!(run(&repo, &["diff", "--cached", "--name-only"]).trim(), "staged.txt");

    assert!(pump(cx, |cx| h.history.read_with(cx, |history, _| history.commits().len() == 4)));
    assert_eq!(h.history.read_with(cx, |history, _| history.selected_commit().unwrap().commit.id.clone()), head(&repo));
}

#[gpui::test]
fn the_squash_dialog_holds_the_full_messages_and_needs_one(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("squash_dialog");
    let repo = sandbox.init("repo");
    for (index, message) in ["one\n\nfirst body", "two", "three\n\nthird body"].iter().enumerate() {
        sandbox.write(&repo, "a.txt", &format!("{index}\n"));
        sandbox.commit(&repo, message);
    }
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    select(&h, cx, &["three", "two", "one"]);
    assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
    let dialog = h.wait_dialog::<SquashDialog>(cx);
    assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading())));
    let message = dialog.read_with(cx, |dialog, _| dialog.message().to_string());
    assert_eq!(message, "one\n\nfirst body\n\ntwo\n\nthree\n\nthird body");
    // The dialog can be confirmed only with a message.
    dialog.update(cx, |dialog, cx| dialog.set_message("   ", cx));
    assert!(!dialog.read_with(cx, |dialog, cx| dialog.can_accept(cx)));
    dialog.update(cx, |dialog, cx| dialog.set_message("all three", cx));
    assert!(dialog.read_with(cx, |dialog, cx| dialog.can_accept(cx)));
    h.dialogs.read_with(cx, |dialogs, _| assert!(dialogs.is_open()));
    // Cancelling leaves the branch alone.
    let current = h.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    cx.update(|cx| current.cancel(cx));
    assert_eq!(lines(&repo, &["log", "--format=%s"]), ["three", "two", "one"]);
}

// ---------------------------------------------------------------------------------------------- undo

// C#: HistoryGitTests.Undo_moves_the_branch_back_and_keeps_the_changes (through the command and its dialog).
#[gpui::test]
fn undo_moves_the_branch_back_and_keeps_the_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "1\n");
    let first = sandbox.commit(&repo, "first");
    sandbox.write(&repo, "a.txt", "2\n");
    sandbox.commit(&repo, "second message");

    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    assert!(h.history.read_with(cx, |history, _| history.undo().allowed));
    assert!(can_execute(&h, cx, history_commands::UNDO_COMMIT));
    assert!(execute(&h, cx, history_commands::UNDO_COMMIT));
    h.wait_dialog::<UndoCommitDialog>(cx);
    h.accept(cx);
    wait_notice(&h, cx, "Commit undone · changes unstaged");

    assert_eq!(head(&repo), first);
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap().trim(), "2");
    assert_eq!(run(&repo, &["diff", "--name-only"]).trim(), "a.txt");
    // The message comes back in the composer and the Changes tab shows it.
    assert_eq!(h.message(cx), "second message");
    assert_eq!(h.controller.read_with(cx, |controller, _| controller.view()), WorkspaceView::Changes);
}

#[gpui::test]
fn cancelling_the_undo_confirmation_changes_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo_cancel");
    let (repo, ids) = linear(&sandbox, "repo", 2);
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    assert!(execute(&h, cx, history_commands::UNDO_COMMIT));
    h.wait_dialog::<UndoCommitDialog>(cx);
    let current = h.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    cx.update(|cx| current.cancel(cx));
    common::drain(cx, 50);
    assert_eq!(head(&repo), ids[1]);
    assert_eq!(h.notice(cx), None);
}

// ---------------------------------------------------------------------------------------------- moved underneath

// C#: HistoryGitTests.A_branch_that_moved_underneath_is_rejected_by_squash_and_undo.
#[gpui::test]
fn a_branch_that_moved_underneath_is_rejected_by_squash_and_undo(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("moved");
    let repo = sandbox.init("repo");
    for index in 1..=4 {
        sandbox.write(&repo, "a.txt", &format!("{index}\n"));
        sandbox.commit(&repo, &format!("commit {index}"));
    }
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    select(&h, cx, &["commit 4", "commit 3", "commit 2"]);

    // The squash dialog is open when another program commits: Core refuses (it checks the tip under its own lock).
    assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
    let dialog = h.wait_dialog::<SquashDialog>(cx);
    assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading())));
    sandbox.write(&repo, "a.txt", "moved\n");
    let moved = sandbox.commit(&repo, "moved underneath");
    h.accept(cx);
    assert!(pump(cx, |cx| error_summary(&h, cx).is_some()), "the refusal was not shown");
    assert_eq!(head(&repo), moved);
    assert_eq!(lines(&repo, &["log", "--format=%s", "-5"])[0], "moved underneath");
    assert_eq!(run(&repo, &["rev-list", "--count", "HEAD"]).trim(), "5");

    // After a refresh the workflow sees the new tip and offers undo on it, not on the old one.
    h.refresh_history(cx);
    assert_eq!(h.history.read_with(cx, |history, _| history.selected_commit().unwrap().commit.id.clone()), moved);
    assert!(h.history.read_with(cx, |history, _| history.undo().allowed));
}

#[gpui::test]
fn a_tip_that_moved_while_a_dialog_was_open_is_reported_when_the_app_saw_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("moved_seen");
    let (repo, ids) = linear(&sandbox, "repo", 4);
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);

    // Undo: the dialog is open, the app refreshes after another program moved the branch, then the user confirms.
    assert!(execute(&h, cx, history_commands::UNDO_COMMIT));
    h.wait_dialog::<UndoCommitDialog>(cx);
    sandbox.write(&repo, "other.txt", "x\n");
    let moved = sandbox.commit(&repo, "elsewhere");
    h.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    assert!(pump(cx, |cx| h
        .controller
        .read_with(cx, |c, _| c.session().is_some_and(|s| s.status.head.as_deref() == Some(moved.as_str())))));
    h.accept(cx);
    assert!(pump(cx, |cx| error_summary(&h, cx).is_some()));
    assert_eq!(
        error_summary(&h, cx).as_deref(),
        Some("The checkout changed. Select the latest commit again to undo it.")
    );
    assert_eq!(head(&repo), moved);
    let _ = ids;
}

// ---------------------------------------------------------------------------------------------- copy

// C#: HistoryGitTests.Copy_messages_are_read_in_history_order (through the command and the clipboard).
#[gpui::test]
fn copy_messages_are_read_in_history_order(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("copy_messages");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "1\n");
    sandbox.commit(&repo, "first\n\nbody one");
    sandbox.write(&repo, "a.txt", "2\n");
    sandbox.commit(&repo, "second");
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    h.enter_history(cx);

    // Clicked oldest first: the list order still wins.
    let rows = [row(&h, cx, "first"), row(&h, cx, "second")];
    let primary = rows.first().cloned();
    h.history.update(cx, |history, cx| history.set_selection(rows.to_vec(), primary, cx));
    let ordered: Vec<String> = h.history.read_with(cx, |history, _| {
        history.selected_in_list_order().iter().map(|item| item.commit.subject.clone()).collect()
    });
    assert_eq!(ordered, ["second", "first"]);
    assert_eq!(label(&h, cx, history_commands::COPY_COMMIT_MESSAGE), "Copy 2 commit messages");

    // The workflow's own read.
    let commits: Vec<_> = h
        .history
        .read_with(cx, |history, _| history.selected_in_list_order().iter().map(|item| item.commit.clone()).collect());
    let read = h.history.update(cx, |history, cx| history.read_messages(&commits, cx));
    let slot = common::Slot::of(read, cx);
    assert!(h.history.read_with(cx, |history, _| history.is_reading_revisions()));
    assert!(!can_execute(&h, cx, history_commands::COPY_COMMIT_MESSAGE));
    assert_eq!(slot.wait(cx).unwrap(), ["second", "first\n\nbody one"]);
    assert!(!h.history.read_with(cx, |history, _| history.is_reading_revisions()));

    // The command.
    assert!(execute(&h, cx, history_commands::COPY_COMMIT_MESSAGE));
    wait_notice(&h, cx, "Copied 2 commit messages");
    assert_eq!(fakes.clipboard.texts.borrow().as_slice(), ["second\n\nfirst\n\nbody one"]);
}

#[gpui::test]
fn copying_ids_names_the_count_and_a_failure_shows_in_the_status_row(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("copy_ids");
    let (repo, ids) = linear(&sandbox, "repo", 3);
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    h.enter_history(cx);

    select(&h, cx, &["commit 3"]);
    assert_eq!(label(&h, cx, history_commands::COPY_COMMIT_ID), "Copy commit ID");
    assert!(execute(&h, cx, history_commands::COPY_COMMIT_ID));
    assert_eq!(h.notice(cx).as_deref(), Some(format!("Copied {}", &ids[2][..8]).as_str()));
    assert!(execute(&h, cx, history_commands::COPY_SHOWN_COMMIT_ID));
    assert_eq!(fakes.clipboard.texts.borrow().as_slice(), [ids[2].clone(), ids[2].clone()]);

    select(&h, cx, &["commit 1", "commit 3"]);
    assert_eq!(label(&h, cx, history_commands::COPY_COMMIT_ID), "Copy 2 commit IDs");
    assert!(execute(&h, cx, history_commands::COPY_COMMIT_ID));
    assert_eq!(h.notice(cx).as_deref(), Some("Copied 2 commit IDs"));
    assert_eq!(fakes.clipboard.texts.borrow().last().unwrap(), &format!("{}\n{}", ids[2], ids[0]));

    *fakes.clipboard.fail.borrow_mut() = true;
    assert!(execute(&h, cx, history_commands::COPY_COMMIT_ID));
    assert!(pump(cx, |cx| error_summary(&h, cx).is_some()));
    assert!(error_summary(&h, cx).unwrap().contains("The clipboard is locked."));
}

#[gpui::test]
fn the_shown_commit_is_the_compare_pages_while_it_covers_history(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("copy_compared");
    let (repo, ids) = linear(&sandbox, "repo", 3);
    run(&repo, &["branch", "base", &ids[1]]);
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    h.enter_history(cx);
    select(&h, cx, &["commit 1"]);

    let base = CompareSide::Branch("refs/heads/base".into());
    h.controller.update(cx, |controller, cx| controller.open_compare(Some(base), cx));
    let compare = h.controller.read_with(cx, |controller, _| controller.compare().clone());
    assert!(pump(cx, |cx| compare.read_with(cx, |compare, _| compare.is_idle() && !compare.commits().is_empty())));
    assert!(!can_execute(&h, cx, history_commands::COPY_SHOWN_COMMIT_ID), "no commit is shown on the page");

    let only = compare.read_with(cx, |compare, _| compare.commits()[0].clone());
    compare.update(cx, |compare, cx| compare.select_commit(Some(only), cx));
    assert!(pump(cx, |cx| compare.read_with(cx, |compare, _| compare.is_idle())));
    assert!(execute(&h, cx, history_commands::COPY_SHOWN_COMMIT_ID));
    assert_eq!(fakes.clipboard.texts.borrow().as_slice(), [ids[2].clone()]);
}

#[gpui::test]
fn the_file_commands_of_the_compare_page_are_off_in_a_bare_repository(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("bare_compared");
    let (source, ids) = linear(&sandbox, "source", 3);
    run(&source, &["branch", "base", &ids[1]]);
    let bare = sandbox.path(&["bare.git"]);
    run(&source, &["clone", "--quiet", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
    let (h, _git) = Harness::open_native(cx, &bare);
    install(&h, cx, true, None);
    let base = CompareSide::Branch("refs/heads/base".into());
    h.controller.update(cx, |controller, cx| controller.open_compare(Some(base), cx));
    let comparison = h.controller.read_with(cx, |controller, cx| controller.active_comparison(cx));
    let shown = |cx: &mut TestAppContext| {
        comparison.read_with(cx, |c, _| c.is_idle() && c.is_current() && c.request().is_some())
    };
    assert!(pump(cx, shown), "no file of the page is compared");
    for id in [
        history_commands::REVEAL_FILE,
        history_commands::OPEN_FILE_EXTERNALLY,
        history_commands::OPEN_IN_EDITOR,
        history_commands::OPEN_TERMINAL_HERE,
        history_commands::COPY_PATH,
    ] {
        assert!(!can_execute(&h, cx, id) && !execute(&h, cx, id), "{id}");
        assert_eq!(blocked(&h, cx, id).as_deref(), Some("A bare repository has no working files"), "{id}");
    }
}

/// `feature` changes `a.txt` in one commit, then `b.txt`, `logo.bin` and `sub/c.txt`; `base` is where it began.
fn two_branches(sandbox: &Sandbox) -> PathBuf {
    let files = [("a.txt", "a\n"), ("b.txt", "b\n"), ("logo.bin", "\0one"), ("sub/c.txt", "c\n")];
    let repo = sandbox.repository("repo", &files);
    run(&repo, &["branch", "base"]);
    run(&repo, &["switch", "--quiet", "-c", "feature"]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    sandbox.commit(&repo, "One");
    for (path, text) in [("b.txt", "b changed\n"), ("logo.bin", "\0two"), ("sub/c.txt", "c changed\n")] {
        sandbox.write(&repo, path, text);
    }
    sandbox.commit(&repo, "Two");
    repo
}

/// "History of this file" from "Compare branches" is that of the side whose files are listed, also from the differences
/// for a file that only the second side has, and the page closes.
#[gpui::test]
fn the_history_of_a_compared_file_is_that_of_its_side(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compared_history");
    let repo = two_branches(&sandbox);
    run(&repo, &["switch", "--quiet", "base"]);
    sandbox.write(&repo, "only-base.txt", "base\n");
    sandbox.commit(&repo, "On base");
    run(&repo, &["switch", "--quiet", "feature"]);
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    let compare = h.controller.read_with(cx, |controller, _| controller.compare().clone());
    let take = |cx: &mut TestAppContext, view: CompareView, path: &str| {
        let base = CompareSide::Branch("refs/heads/base".into());
        h.controller.update(cx, |controller, cx| controller.open_compare(Some(base), cx));
        assert!(pump(cx, |cx| compare.read_with(cx, |compare, _| compare.is_idle() && !compare.files().is_empty())));
        compare.update(cx, |compare, cx| compare.set_view(view, cx));
        let find = |cx: &mut TestAppContext| {
            compare.read_with(cx, |compare, _| compare.files().iter().find(|file| file.path == path).cloned())
        };
        assert!(pump(cx, |cx| find(cx).is_some() && compare.read_with(cx, |compare, _| compare.is_idle())));
        let file = find(cx);
        compare.update(cx, |compare, cx| compare.select_file(file, cx));
        shows(&h, cx, path, "the page");
        assert!(
            execute(&h, cx, history_commands::FILE_HISTORY),
            "{:?}",
            blocked(&h, cx, history_commands::FILE_HISTORY)
        );
        h.wait_commits(cx);
        assert!(!compare.read_with(cx, |compare, _| compare.is_open()));
        h.history.read_with(cx, |history, _| {
            assert_eq!(history.only_file(), Some(path));
            history.commits().iter().map(|row| row.commit.id.clone()).collect::<Vec<_>>()
        })
    };
    let of = |branch: &str, path: &str| lines(&repo, &["log", "--follow", "--format=%H", branch, "--", path]);
    assert_eq!(take(cx, CompareView::Ahead, "a.txt"), of("feature", "a.txt"));
    assert_eq!(take(cx, CompareView::Differences, "only-base.txt"), of("base", "only-base.txt"));
    assert_eq!(take(cx, CompareView::Differences, "b.txt"), of("feature", "b.txt"));
}

/// From Changes the history is the checkout's, whichever branch History shows, of the name that HEAD has the file by. Only a
/// file that HEAD does not have is new.
#[gpui::test]
fn the_history_of_a_changed_file_is_the_checkouts(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changed_history");
    let repo = two_branches(&sandbox);
    // both sides add `both.txt`, this one `ours.txt`, the other one `theirs.txt`
    sandbox.write(&repo, "both.txt", "feature\n");
    sandbox.commit(&repo, "Both, on feature");
    run(&repo, &["switch", "--quiet", "base"]);
    sandbox.write(&repo, "both.txt", "base\n");
    sandbox.commit(&repo, "Both, on base");
    run(&repo, &["switch", "--quiet", "feature"]);
    run(&repo, &["rm", "--quiet", "--cached", "b.txt"]);
    sandbox.write(&repo, "new.txt", "new\n");
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    let branch = |name: &str, cx: &mut TestAppContext| {
        h.history.read_with(cx, |history, _| history.branches().iter().find(|branch| branch.name == name).cloned())
    };
    assert!(pump(cx, |cx| branch("base", cx).is_some()));
    let base = branch("base", cx).unwrap();
    let take = |cx: &mut TestAppContext, path: &str, staged: bool| -> Result<Vec<String>, String> {
        h.history.update(cx, |history, cx| history.select_branch(&base, cx));
        h.wait_commits(cx);
        h.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
        let listed = if staged { h.staged_paths(cx) } else { h.unstaged_paths(cx) };
        assert!(listed.iter().any(|one| one == path), "{path} is not among {listed:?}");
        let row = if staged { h.staged(cx, path) } else { h.unstaged(cx, path) };
        h.changes.update(cx, |changes, cx| changes.select(Some(&row), cx));
        shows(&h, cx, path, "Changes");
        if !execute(&h, cx, history_commands::FILE_HISTORY) {
            return Err(blocked(&h, cx, history_commands::FILE_HISTORY).unwrap_or_default());
        }
        h.wait_commits(cx);
        assert!(h.controller.read_with(cx, |controller, _| controller.view() == WorkspaceView::History));
        Ok(h.history.read_with(cx, |history, _| {
            assert!(!history.is_other_branch());
            history.commits().iter().map(|row| row.commit.id.clone()).collect()
        }))
    };
    let of = |path: &str| lines(&repo, &["log", "--follow", "--format=%H", "feature", "--", path]);
    // (removed from the index and still there: a staged deletion and a file that is not tracked)
    assert_eq!(take(cx, "b.txt", true), Ok(of("b.txt")));
    assert_eq!(take(cx, "b.txt", false), Ok(of("b.txt")));
    assert_eq!(take(cx, "new.txt", false), Err("A new file has no history yet".to_string()));

    // a file that both sides added is in HEAD, too
    run(&repo, &["reset", "--quiet"]);
    let merge = common::command().current_dir(&repo).args(["merge", "--quiet", "base"]).output().unwrap();
    assert!(!merge.status.success());
    h.refresh(cx);
    assert_eq!(take(cx, "both.txt", false), Ok(of("both.txt")));
}

/// Waits until the visible comparison shows `path`.
fn shows(h: &Harness, cx: &mut TestAppContext, path: &str, place: &str) {
    let mut last = None;
    let shown = pump(cx, |cx| {
        let comparison = h.controller.read_with(cx, |controller, cx| controller.active_comparison(cx));
        comparison.read_with(cx, |c, _| {
            last = c.request().map(|request| request.path.clone());
            c.is_idle() && c.is_current() && last.as_deref() == Some(path)
        })
    });
    assert!(shown, "{place}: {last:?} is shown, not {path}");
}

/// The commands on a file act on the one that is shown, wherever that is: History, the page "Compare branches" over it
/// (another file, one commit, the other way round), and History again.
#[gpui::test]
fn the_file_commands_act_on_the_file_the_compare_page_shows(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("files_compared");
    let repo = two_branches(&sandbox);
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    let acts_on = |cx: &mut TestAppContext, path: &str, place: &str| {
        shows(&h, cx, path, place);
        let file = path.split('/').fold(repo.clone(), |folder, name| folder.join(name));
        let folder = canonical(&file.parent().unwrap().display().to_string());
        let file = canonical(&file.display().to_string());
        assert!(
            execute(&h, cx, history_commands::COPY_PATH),
            "{place}: {:?}",
            blocked(&h, cx, history_commands::COPY_PATH)
        );
        let copied = fakes.clipboard.texts.borrow().last().cloned().unwrap();
        assert_eq!(canonical(&copied), file, "{place}: copied");
        assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::OPEN_IN_EDITOR)), "{place}");
        fakes.editor.calls.lock().unwrap().clear();
        assert!(execute(&h, cx, history_commands::OPEN_IN_EDITOR), "{place}");
        assert!(pump(cx, |_| !fakes.editor.calls.lock().unwrap().is_empty()), "{place}");
        assert_eq!(canonical(&fakes.editor.calls.lock().unwrap()[0].1), file, "{place}: opened in the editor");
        for (id, call, target) in [
            (history_commands::REVEAL_FILE, "reveal_file ", &file),
            (history_commands::OPEN_TERMINAL_HERE, "open_terminal ", &folder),
        ] {
            fakes.shell.calls.lock().unwrap().clear();
            assert!(execute(&h, cx, id), "{place}: {id}");
            assert!(pump(cx, |_| !fakes.shell.calls.lock().unwrap().is_empty()), "{place}: {id}");
            let made = fakes.shell.calls.lock().unwrap()[0].clone();
            assert_eq!(made.strip_prefix(call).map(canonical).as_ref(), Some(target), "{place}: {made}");
        }
    };
    h.enter_history(cx);
    acts_on(cx, "b.txt", "History");

    let base = CompareSide::Branch("refs/heads/base".into());
    h.controller.update(cx, |controller, cx| controller.open_compare(Some(base), cx));
    acts_on(cx, "a.txt", "the page");
    let compare = h.controller.read_with(cx, |controller, _| controller.compare().clone());
    let press = |cx: &mut TestAppContext, path: &str| {
        compare.update(cx, |compare, cx| {
            let file = compare.visible_files().iter().find(|file| file.path == path).cloned();
            compare.select_file(Some(file.expect("listed")), cx);
        });
    };
    press(cx, "sub/c.txt");
    acts_on(cx, "sub/c.txt", "another file of the page");
    compare.update(cx, |compare, cx| {
        let two = compare.commits()[0].clone();
        assert_eq!(two.commit.subject, "Two");
        compare.select_commit(Some(two), cx);
    });
    acts_on(cx, "b.txt", "one commit of the page");
    compare.update(cx, |compare, cx| compare.back(cx));
    acts_on(cx, "a.txt", "all commits of the page again");

    compare.update(cx, |compare, cx| compare.set_view(CompareView::Differences, cx));
    acts_on(cx, "a.txt", "Differences");
    press(cx, "sub/c.txt");
    acts_on(cx, "sub/c.txt", "another file of Differences");
    compare.update(cx, |compare, cx| compare.swap(cx));
    acts_on(cx, "sub/c.txt", "Differences after Swap");
    press(cx, "a.txt");
    acts_on(cx, "a.txt", "another file after Swap");

    compare.update(cx, |compare, cx| compare.close(cx));
    acts_on(cx, "b.txt", "History after the page");
}

/// The same after F5, which derives the file again: the next file of the page is the one that is copied and opened, not
/// the one that was shown at F5.
#[gpui::test]
fn the_file_commands_follow_the_compare_page_after_a_refresh(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("files_compared_again");
    let repo = two_branches(&sandbox);
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    h.enter_history(cx);
    let base = CompareSide::Branch("refs/heads/base".into());
    h.controller.update(cx, |controller, cx| controller.open_compare(Some(base), cx));
    shows(&h, cx, "a.txt", "the page");
    h.refresh(cx);
    shows(&h, cx, "a.txt", "the page after F5");
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::OPEN_IN_EDITOR)));
    let compare = h.controller.read_with(cx, |controller, _| controller.compare().clone());
    compare.update(cx, |compare, cx| {
        let file = compare.visible_files().iter().find(|file| file.path == "sub/c.txt").cloned();
        compare.select_file(Some(file.expect("listed")), cx);
    });
    shows(&h, cx, "sub/c.txt", "another file of the page");
    let file = canonical(&repo.join("sub").join("c.txt").display().to_string());
    assert!(execute(&h, cx, history_commands::COPY_PATH));
    let copied = fakes.clipboard.texts.borrow().last().cloned().unwrap();
    assert_eq!(canonical(&copied), file, "copied");
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::OPEN_IN_EDITOR)));
    assert!(execute(&h, cx, history_commands::OPEN_IN_EDITOR));
    assert!(pump(cx, |_| !fakes.editor.calls.lock().unwrap().is_empty()));
    assert_eq!(canonical(&fakes.editor.calls.lock().unwrap()[0].1), file, "opened in the editor");
}

/// Where a file is only named as binary, the comparison offers to open it: in Changes, in History and on the page "Compare
/// branches".
#[gpui::test]
fn a_binary_file_can_be_opened_from_every_comparison(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("binary_compared");
    let repo = two_branches(&sandbox);
    sandbox.write(&repo, "logo.bin", "\0three");
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    let file = canonical(&repo.join("logo.bin").display().to_string());
    let opens = |cx: &mut TestAppContext, place: &str| {
        shows(&h, cx, "logo.bin", place);
        let comparison = h.controller.read_with(cx, |controller, cx| controller.active_comparison(cx));
        let (label, message, action) = comparison.read_with(cx, |c, cx| {
            let state = c.state().read(cx);
            (state.action_label().cloned(), state.message().clone(), state.action().cloned())
        });
        assert_eq!(label.as_ref().map(|label| label.as_ref()), Some("Open externally"), "{place}: {message}");
        fakes.shell.calls.lock().unwrap().clear();
        cx.add_empty_window().update(|window, cx| action.expect("an action")(window, cx));
        assert!(pump(cx, |_| !fakes.shell.calls.lock().unwrap().is_empty()), "{place}");
        let made = fakes.shell.calls.lock().unwrap()[0].clone();
        assert_eq!(made.strip_prefix("open_file ").map(canonical).as_ref(), Some(&file), "{place}: {made}");
    };
    let item = h.unstaged(cx, "logo.bin");
    h.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
    opens(cx, "Changes");

    h.enter_history(cx);
    shows(&h, cx, "b.txt", "History");
    h.history.update(cx, |history, cx| {
        let logo = history.visible_files().iter().find(|file| file.path == "logo.bin").cloned();
        history.select_file(Some(logo.expect("listed")), cx);
    });
    opens(cx, "History");

    let base = CompareSide::Branch("refs/heads/base".into());
    h.controller.update(cx, |controller, cx| controller.open_compare(Some(base), cx));
    shows(&h, cx, "a.txt", "the page");
    let compare = h.controller.read_with(cx, |controller, _| controller.compare().clone());
    compare.update(cx, |compare, cx| {
        let logo = compare.visible_files().iter().find(|file| file.path == "logo.bin").cloned();
        compare.select_file(Some(logo.expect("listed")), cx);
    });
    opens(cx, "the page");
}

#[gpui::test]
fn no_selection_disables_the_selection_commands_with_a_reason(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("no_selection");
    let (repo, _) = linear(&sandbox, "repo", 2);
    let h = Harness::open(cx, &repo);
    install(&h, cx, true, None);
    h.enter_history(cx);
    h.history.update(cx, |history, cx| history.set_selection(Vec::new(), None, cx));
    for id in [
        history_commands::COPY_COMMIT_ID,
        history_commands::COPY_SHOWN_COMMIT_ID,
        history_commands::COPY_COMMIT_MESSAGE,
    ] {
        assert!(!can_execute(&h, cx, id), "{id}");
        assert!(blocked(&h, cx, id).is_some(), "{id} says nothing about why it is off");
    }
    assert!(!can_execute(&h, cx, history_commands::COPY_COMMIT_DETAILS));
    assert!(!can_execute(&h, cx, history_commands::SQUASH_COMMITS));
}

// ---------------------------------------------------------------------------------------------- commit details

#[gpui::test]
fn copy_commit_details_copies_the_commit_and_names_why_it_cannot(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("details");
    let (repo, ids) = linear(&sandbox, "repo", 2);
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    select(&h, cx, &["commit 2"]);

    let fakes = install(&h, cx, false, None);
    assert!(can_execute(&h, cx, history_commands::COPY_COMMIT_DETAILS));
    select(&h, cx, &["commit 2", "commit 1"]);
    assert!(!can_execute(&h, cx, history_commands::COPY_COMMIT_DETAILS));
    assert_eq!(blocked(&h, cx, history_commands::COPY_COMMIT_DETAILS).as_deref(), Some("Select one commit"));
    select(&h, cx, &["commit 2"]);

    assert!(execute(&h, cx, history_commands::COPY_COMMIT_DETAILS));
    let texts = fakes.clipboard.texts.borrow().clone();
    assert_eq!(texts.len(), 1);
    assert!(texts[0].starts_with(&format!("commit {}\n", ids[1])), "{}", texts[0]);
    assert!(texts[0].contains("\nAuthor: "), "{}", texts[0]);
    assert!(texts[0].contains("\nDate:   "), "{}", texts[0]);
    assert!(texts[0].trim_end().ends_with("commit 2"), "{}", texts[0]);
    // Nothing was launched: there is no terminal command any more.
    assert!(fakes.shell.calls.lock().unwrap().is_empty());
}

#[gpui::test]
fn a_clipboard_that_fails_reports_under_the_commands_label(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("details_fails");
    let (repo, _) = linear(&sandbox, "repo", 1);
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, false, None);
    *fakes.clipboard.fail.borrow_mut() = true;
    h.enter_history(cx);
    select(&h, cx, &["commit 1"]);
    assert!(execute(&h, cx, history_commands::COPY_COMMIT_DETAILS));
    assert!(pump(cx, |cx| error_summary(&h, cx).is_some()));
    assert_eq!(error_summary(&h, cx).as_deref(), Some("The clipboard is locked."));
    let operation = h.operations.read_with(cx, |operations, _| operations.error().unwrap().operation.clone());
    assert_eq!(operation.as_deref(), Some("Copy commit details"));
}

// ---------------------------------------------------------------------------------------------- the comparison's files

fn open_changed_file(sandbox: &Sandbox, cx: &mut TestAppContext, name: &str) -> (PathBuf, Harness) {
    let repo = sandbox.repository(name, &[("src/a.txt", "one\n"), ("keep.txt", "keep\n")]);
    sandbox.write(&repo, "src/a.txt", "one\ntwo\n");
    let h = Harness::open(cx, &repo);
    let item = h.unstaged(cx, "src/a.txt");
    h.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
    h.changes.read_with(cx, |changes, _| assert_eq!(changes.selected().unwrap().path, "src/a.txt"));
    (repo, h)
}

/// The same folder under its short (8.3) and long names compares equal.
fn canonical(path: &str) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    normalized(resolved.to_string_lossy().trim_start_matches("\\?\\"))
}

fn normalized(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

#[gpui::test]
fn the_file_commands_follow_the_visible_comparison(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("files");
    let (repo, h) = open_changed_file(&sandbox, cx, "repo");
    // No launcher yet: the commands wait for the platform.
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::COPY_PATH)));
    assert!(!can_execute(&h, cx, history_commands::OPEN_IN_EDITOR));
    let fakes = install(&h, cx, true, None);
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::OPEN_IN_EDITOR)));
    for id in [
        history_commands::REVEAL_FILE,
        history_commands::OPEN_FILE_EXTERNALLY,
        history_commands::OPEN_TERMINAL_HERE,
        history_commands::COPY_PATH,
    ] {
        assert!(can_execute(&h, cx, id), "{id}");
    }

    let file = repo.join("src").join("a.txt");
    assert!(execute(&h, cx, history_commands::COPY_RELATIVE_PATH));
    assert_eq!(fakes.clipboard.texts.borrow().last().map(String::as_str), Some("src/a.txt"));
    assert_eq!(h.notice(cx).as_deref(), Some("Copied src/a.txt"));
    assert!(execute(&h, cx, history_commands::COPY_PATH));
    let copied = fakes.clipboard.texts.borrow().last().cloned().unwrap();
    assert!(normalized(&copied).ends_with("/src/a.txt"), "{copied}");
    let _ = file;
    assert_eq!(h.notice(cx).as_deref(), Some(format!("Copied {copied}").as_str()));

    assert!(execute(&h, cx, history_commands::REVEAL_FILE));
    assert!(execute(&h, cx, history_commands::OPEN_FILE_EXTERNALLY));
    assert!(execute(&h, cx, history_commands::OPEN_TERMINAL_HERE));
    assert!(execute(&h, cx, history_commands::OPEN_IN_EDITOR));
    assert!(
        pump(cx, |_| fakes.shell.calls.lock().unwrap().len() >= 3 && !fakes.editor.calls.lock().unwrap().is_empty())
    );
    let calls = fakes.shell.calls.lock().unwrap().clone();
    assert!(
        calls.iter().any(|call| call.starts_with("reveal_file ") && normalized(call).ends_with("src/a.txt")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|call| call.starts_with("open_file ") && normalized(call).ends_with("src/a.txt")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|call| call.starts_with("open_terminal ") && normalized(call).ends_with("/src")),
        "{calls:?}"
    );
    let editor = fakes.editor.calls.lock().unwrap().clone();
    assert_eq!(editor.len(), 1);
    assert_eq!(editor[0].0, None);
    assert!(normalized(&editor[0].1).ends_with("src/a.txt"));
}

/// Waits until the comparison of `path` has ended, with lines or without: the engine doesn't compare a new link.
fn is_asked_for(h: &Harness, cx: &mut TestAppContext, path: &str) {
    let mut last = None;
    let ended = pump(cx, |cx| {
        let comparison = h.controller.read_with(cx, |controller, cx| controller.active_comparison(cx));
        comparison.read_with(cx, |c, _| {
            last = c.request().map(|request| request.path.clone());
            c.is_idle() && last.as_deref() == Some(path)
        })
    });
    assert!(ended, "{last:?} is asked for, not {path}");
}

/// A link in the checkout is shown in the file manager as itself, wherever it leads. One to a full path is not looked at by the
/// app, so nothing says that its goal is missing: on Windows it doesn't open, elsewhere the click opens it.
#[gpui::test]
fn the_file_commands_show_a_link_and_look_at_a_full_path_only_by_a_click(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("files_links");
    let repo = sandbox.repository("repo", &[("d/f.txt", "one\n"), ("keep.txt", "keep\n")]);
    let outside = sandbox.path(&["outside.txt"]);
    std::fs::write(&outside, "outside\n").unwrap();
    let link = |goal: &Path, name: &str| {
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(goal, repo.join(name));
        #[cfg(unix)]
        return std::os::unix::fs::symlink(goal, repo.join(name));
    };
    let missing = "The file does not exist in this checkout";
    let full = cfg!(windows).then_some("This link leads to a full path, so it is not opened from here.");
    // the name, what it leads to, why it doesn't open
    let links = [
        ("inside", PathBuf::from("d").join("f.txt"), None),
        ("dangling", PathBuf::from("none"), Some(missing)),
        ("full", outside, full),
        ("gone", sandbox.path(&["nothing.txt"]), full),
    ];
    // committed ones, each in a commit of its own, and new ones
    for (name, goal, _) in &links {
        if let Err(error) = link(goal, name) {
            eprintln!("not run: this account may not make links ({error})");
            return;
        }
        sandbox.commit(&repo, &format!("link {name}"));
    }
    for (name, goal, _) in &links {
        link(goal, &format!("new-{name}")).unwrap();
    }
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    let mut wrong = Vec::new();
    for place in ["Changes", "History"] {
        if place == "History" {
            h.enter_history(cx);
        }
        for (name, _, closed) in &links {
            let path = if place == "History" { name.to_string() } else { format!("new-{name}") };
            if place == "History" {
                select(&h, cx, &[&format!("link {name}")]);
                shows(&h, cx, &path, place);
            } else {
                let item = h.unstaged(cx, &path);
                h.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
                is_asked_for(&h, cx, &path);
            }
            assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::REVEAL_FILE)), "{place}, {path}");
            for id in [history_commands::OPEN_FILE_EXTERNALLY, history_commands::OPEN_IN_EDITOR] {
                let why = blocked(&h, cx, id);
                if why.as_deref() != *closed {
                    wrong.push(format!("{place}, {path}: {id} is off because of {why:?}, not {closed:?}"));
                }
            }
            for (id, call) in [
                (history_commands::REVEAL_FILE, "reveal_file "),
                (history_commands::OPEN_FILE_EXTERNALLY, "open_file "),
            ] {
                if !can_execute(&h, cx, id) {
                    continue;
                }
                fakes.shell.calls.lock().unwrap().clear();
                assert!(execute(&h, cx, id), "{place}, {path}: {id}");
                assert!(pump(cx, |_| !fakes.shell.calls.lock().unwrap().is_empty()), "{place}, {path}: {id}");
                let made = normalized(&fakes.shell.calls.lock().unwrap()[0]);
                // (the link itself, not what it leads to)
                if !made.starts_with(call) || !made.ends_with(&format!("repo/{path}")) {
                    let made = made.rsplit_once("files_links").map_or(made.as_str(), |(_, end)| end).to_string();
                    wrong.push(format!("{place}, {path}: {id} did not {call}the link but {made}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The history of a bare repository: the lines of each file, and its patch to save. Nothing opens or copies a file that is not
/// there, also when the repository's own folder has one of the same name (`config`, `HEAD`, a hook).
#[gpui::test]
fn the_history_of_a_bare_repository_shows_the_lines_and_offers_no_files(cx: &mut TestAppContext) {
    const OWN_NAMES: [&str; 3] = ["HEAD", "config", "hooks/pre-commit"];
    let sandbox = Sandbox::new("bare_history");
    let first: Vec<(&str, &str)> =
        OWN_NAMES.iter().map(|name| (*name, "one\n")).chain([("image.bin", "a\0b")]).collect();
    let repo = sandbox.repository("repo", &first);
    for name in OWN_NAMES {
        sandbox.write(&repo, name, "one\ntwo\n");
    }
    sandbox.write(&repo, "image.bin", "a\0c");
    sandbox.commit(&repo, "second");
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", &repo.display().to_string(), &bare.display().to_string()]);
    std::fs::create_dir_all(bare.join("hooks")).unwrap();
    std::fs::write(bare.join("hooks/pre-commit"), "the repository's own\n").unwrap();
    std::fs::write(bare.join("image.bin"), "the repository's own\n").unwrap();

    let (h, git) = Harness::open_native(cx, &bare);
    assert!(h.controller.read_with(cx, |c, _| c.session().unwrap().location.is_bare));
    let patch = sandbox.path(&["saved.patch"]);
    let fakes = install(&h, cx, true, Some(patch.clone()));
    h.enter_history(cx);
    let comparison = h.history.read_with(cx, |history, _| history.comparison().clone());
    let shown = |cx: &mut TestAppContext, path: &str| {
        pump(cx, |cx| comparison.read_with(cx, |c, _| c.is_idle() && c.is_current()));
        comparison.read_with(cx, |c, cx| {
            let request = c.request().expect("a file is selected");
            assert_eq!(request.path, path);
            let document = &c.document().unwrap_or_else(|| panic!("{path}: {}", c.state().read(cx).message())).document;
            (document.error.clone(), document.row_count(sgd_model::Layout::Split), c.state().read(cx).has_action())
        })
    };
    let select = |cx: &mut TestAppContext, path: &str| {
        let file = h.history.read_with(cx, |history, _| history.files().iter().find(|f| f.path == path).cloned());
        h.history.update(cx, |history, cx| history.select_file(Some(file.expect("listed")), cx));
    };
    let offers_no_file = |cx: &mut TestAppContext, path: &str| {
        assert!(bare.join(path).is_file(), "the repository's own {path}");
        for id in [
            history_commands::REVEAL_FILE,
            history_commands::OPEN_FILE_EXTERNALLY,
            history_commands::OPEN_IN_EDITOR,
            history_commands::OPEN_TERMINAL_HERE,
            history_commands::COPY_PATH,
        ] {
            assert!(!can_execute(&h, cx, id) && !execute(&h, cx, id), "{path}: {id}");
            assert_eq!(blocked(&h, cx, id).as_deref(), Some("A bare repository has no working files"), "{path}: {id}");
        }
    };
    // the first file of the newest commit is selected by itself
    for (n, name) in OWN_NAMES.into_iter().enumerate() {
        if n > 0 {
            select(cx, name);
        }
        let (error, rows, has_action) = shown(cx, name);
        assert_eq!((error, has_action), (None, false), "{name}");
        assert!(rows >= 2, "{name}: {rows} rows");
        offers_no_file(cx, name);
        assert!(execute(&h, cx, history_commands::COPY_RELATIVE_PATH));
        assert_eq!(fakes.clipboard.texts.borrow().last().map(String::as_str), Some(name));
    }
    select(cx, "config");
    shown(cx, "config");
    assert!(execute(&h, cx, history_commands::EXPORT_PATCH));
    assert!(pump(cx, |_| patch.exists()));
    let whole = run(&bare, &["show", "--format=", "main", "--", "config"]);
    assert_eq!(std::fs::read_to_string(&patch).unwrap(), whole);

    // a binary file says so, without "Open externally"
    select(cx, "image.bin");
    let (error, _, has_action) = shown(cx, "image.bin");
    assert_eq!((error, has_action), (None, false));
    offers_no_file(cx, "image.bin");

    // the root commit
    let root = h.history.read_with(cx, |history, _| history.commits()[1].clone());
    h.history.update(cx, |history, cx| history.select_commit(Some(root), cx));
    assert!(pump(cx, |cx| h.history.read_with(cx, |history, _| !history.is_loading_files())));
    let (error, rows, _) = shown(cx, "HEAD");
    assert_eq!(error, None);
    assert!(rows >= 1);
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

#[gpui::test]
fn a_deleted_file_reveals_its_nearest_existing_folder_and_cannot_open(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("files_deleted");
    let repo = sandbox.repository("repo", &[("gone/deep/a.txt", "one\n"), ("keep.txt", "keep\n")]);
    std::fs::remove_dir_all(repo.join("gone")).unwrap();
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    let item = h.unstaged(cx, "gone/deep/a.txt");
    h.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::REVEAL_FILE)));
    assert!(!can_execute(&h, cx, history_commands::OPEN_FILE_EXTERNALLY));
    assert!(!can_execute(&h, cx, history_commands::OPEN_IN_EDITOR));
    assert_eq!(
        blocked(&h, cx, history_commands::OPEN_FILE_EXTERNALLY).as_deref(),
        Some("The file does not exist in this checkout")
    );
    assert!(execute(&h, cx, history_commands::REVEAL_FILE));
    assert!(pump(cx, |_| !fakes.shell.calls.lock().unwrap().is_empty()));
    let calls = fakes.shell.calls.lock().unwrap().clone();
    // The checkout itself is the nearest existing folder: it opens, the file is not revealed.
    assert!(calls[0].starts_with("open_folder "), "{calls:?}");
    assert_eq!(canonical(calls[0].trim_start_matches("open_folder ")), canonical(&repo.display().to_string()));
}

#[gpui::test]
fn exporting_a_patch_saves_git_s_patch_and_opens_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("export");
    let repo = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&repo, "a.txt", "one\ntwo\n");
    let target = sandbox.path(&["out", "a.txt.patch"]);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, Some(target.clone()));
    let item = h.unstaged(cx, "a.txt");
    h.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::EXPORT_PATCH)));

    assert!(execute(&h, cx, history_commands::EXPORT_PATCH));
    wait_notice(&h, cx, "Saved a.txt.patch");
    let asked = fakes.files.asked.borrow().clone();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("Save patch | a.txt.patch | "), "{asked:?}");
    assert!(asked[0].ends_with("Patch files,All files"), "{asked:?}");

    let expected = run(&repo, &["diff", "--no-ext-diff", "--no-color", "--", "a.txt"]);
    let written = std::fs::read_to_string(&target).unwrap();
    let body = |text: &str| text.lines().skip_while(|line| !line.starts_with("@@")).collect::<Vec<_>>().join("\n");
    assert_eq!(body(&written), body(&expected));
    assert!(written.contains("+two"));
    // No temporary file is left next to it, and the editor opened the patch.
    let leftovers: Vec<_> = std::fs::read_dir(target.parent().unwrap()).unwrap().flatten().collect();
    assert_eq!(leftovers.len(), 1);
    assert!(pump(cx, |_| !fakes.editor.calls.lock().unwrap().is_empty()));
    assert_eq!(fakes.editor.calls.lock().unwrap()[0].1, target.display().to_string());
}

/// Where there is no save dialog the path is typed, starting in the checkout, and a file that is there is replaced
/// only after a question that names it.
#[gpui::test]
fn a_typed_patch_path_never_replaces_a_file_without_asking(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("export_typed");
    let repo = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&repo, "a.txt", "one\ntwo\n");
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    fakes.files.unavailable.set(true);
    let item = h.unstaged(cx, "a.txt");
    h.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::EXPORT_PATCH)));
    let dialogs = h.dialogs.clone();
    let typed = |cx: &mut TestAppContext| {
        assert!(execute(&h, cx, history_commands::EXPORT_PATCH));
        assert!(pump(cx, |cx| dialogs.read_with(cx, |dialogs, _| dialogs.is_open())), "nothing was asked");
        let dialog = dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
        (dialog.downcast::<SavePathDialog>().expect("the path is asked"), dialog)
    };
    let confirmation = |cx: &mut TestAppContext| {
        let found = |cx: &mut TestAppContext| {
            dialogs.read_with(cx, |dialogs, _| dialogs.current().and_then(|d| d.downcast::<ConfirmationDialog>()))
        };
        assert!(pump(cx, |cx| found(cx).is_some()), "it did not ask before replacing");
        let dialog = dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
        (dialog.downcast::<ConfirmationDialog>().unwrap(), dialog)
    };

    let (model, dialog) = typed(cx);
    let offered = model.read_with(cx, |model, _| model.path_text());
    assert!(normalized(&offered).ends_with("/repo/a.txt.patch"), "{offered}");
    cx.update(|cx| dialog.accept(cx));
    wait_notice(&h, cx, "Saved a.txt.patch");
    let target = repo.join("a.txt.patch");
    assert!(std::fs::read_to_string(&target).unwrap().contains("+two"));

    std::fs::write(&target, "mine\n").unwrap();
    let (_, dialog) = typed(cx);
    cx.update(|cx| dialog.accept(cx));
    let (model, dialog) = confirmation(cx);
    model.read_with(cx, |model, _| {
        assert_eq!(model.dialog().title.as_ref(), "Replace a.txt.patch?");
        assert_eq!(model.dialog().default_button(), DialogDefault::Cancel);
    });
    cx.update(|cx| dialog.cancel(cx));
    common::drain(cx, 100);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "mine\n");

    let (_, dialog) = typed(cx);
    cx.update(|cx| dialog.accept(cx));
    let (_, dialog) = confirmation(cx);
    cx.update(|cx| dialog.accept(cx));
    assert!(pump(cx, |_| std::fs::read_to_string(&target).unwrap().contains("+two")), "not replaced");
}

#[gpui::test]
fn cancelling_the_save_dialog_exports_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("export_cancel");
    let repo = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&repo, "a.txt", "one\ntwo\n");
    let h = Harness::open(cx, &repo);
    let fakes = install(&h, cx, true, None);
    let item = h.unstaged(cx, "a.txt");
    h.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
    assert!(pump(cx, |cx| can_execute(&h, cx, history_commands::EXPORT_PATCH)));
    assert!(execute(&h, cx, history_commands::EXPORT_PATCH));
    common::drain(cx, 100);
    assert_eq!(h.notice(cx), None);
    assert!(fakes.editor.calls.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------------------------------------- the medium fixture

// C#: HistoryGitTests.Medium_fixture_history_matches_the_command_line. Read-only; skipped when the fixture is absent.
#[gpui::test]
fn medium_fixture_history_matches_the_command_line(cx: &mut TestAppContext) {
    let root = std::env::var_os("SIMPLE_GIT_DESKTOP_SCALE_FIXTURES")
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/fixtures"));
    let fixture = root.join("medium").join("repo");
    if !fixture.is_dir() {
        eprintln!("skipped: the medium fixture is not on this machine ({})", fixture.display());
        return;
    }
    let h = Harness::open(cx, &fixture);
    h.enter_history(cx);
    let tip = h.controller.read_with(cx, |controller, _| controller.session().unwrap().status.head.clone().unwrap());
    let cli = |args: &[&str]| -> String {
        {
            let mut all = vec!["--no-optional-locks"];
            all.extend_from_slice(args);
            run(&fixture, &all)
        }
    };

    let expected: Vec<String> = cli(&["log", "-z", "--format=%H", "-n", "200", &tip, "--"])
        .split('\0')
        .filter(|id| !id.trim().is_empty())
        .map(|id| id.trim().to_string())
        .collect();
    let listed: Vec<String> =
        h.history.read_with(cx, |history, _| history.commits().iter().map(|row| row.commit.id.clone()).collect());
    assert_eq!(listed, expected);
    let total: u64 = cli(&["rev-list", "--count", &tip, "--"]).trim().parse().unwrap();
    assert!(pump(cx, |cx| h.history.read_with(cx, |history, _| history.summary().contains(" of ") || total <= 200)));
    let summary = h.history.read_with(cx, |history, _| history.summary().to_string());
    let digits = total.to_string();
    let grouped: String = digits
        .chars()
        .rev()
        .collect::<Vec<_>>()
        .chunks(3)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(",")
        .chars()
        .rev()
        .collect();
    assert!(summary.ends_with(&format!(" of {grouped}")), "{summary}");

    let single: Vec<Arc<CommitItem>> = h.history.read_with(cx, |history, _| {
        history.commits().iter().filter(|row| row.commit.parents.len() == 1).take(3).cloned().collect()
    });
    for item in single {
        h.history.update(cx, |history, cx| history.select_commit(Some(item.clone()), cx));
        assert!(pump(cx, |cx| !h.history.read_with(cx, |history, _| history.is_loading_files())));
        let parent = item.commit.parents[0].clone();
        let mut files: Vec<String> =
            cli(&["-c", "core.quotepath=false", "diff", "--name-only", "-z", "-M", &parent, &item.commit.id, "--"])
                .split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect();
        files.sort();
        let mut shown: Vec<String> =
            h.history.read_with(cx, |history, _| history.files().iter().map(|file| file.path.clone()).collect());
        shown.sort();
        assert_eq!(shown, files);
    }
}

/// A squash whose signing program waits for the person: Cancel ends it, and nothing was changed. (The test executor runs the
/// squash on the test thread, so the token is cancelled from a thread of its own.)
#[cfg(unix)]
#[gpui::test]
fn a_squash_that_waits_for_the_signing_program_is_cancelled(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("squash_signing");
    let (repo, _) = linear(&sandbox, "repo", 4);
    let signer = sandbox.write(&repo, ".git/signer", "#!/bin/sh\necho started > .git/started\nsleep 60\n");
    std::fs::set_permissions(&signer, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    run(&repo, &["config", "commit.gpgsign", "true"]);
    run(&repo, &["config", "gpg.program", &signer.to_string_lossy()]);
    let before = head(&repo);
    let (h, _git) = Harness::open_native(cx, &repo);
    h.enter_history(cx);
    select(&h, cx, &["commit 3", "commit 2"]);
    assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
    let dialog = h.wait_dialog::<SquashDialog>(cx);
    assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading())));
    let asked = Rc::new(std::cell::Cell::new(false));
    let _subscription = cx.update(|cx| {
        let (asked, marker) = (asked.clone(), repo.join(".git/started"));
        cx.subscribe(&h.operations, move |tracker, _: &sgd_workspace::operations::OperationEvent, cx| {
            let tracker = tracker.read(cx);
            let Some(operation) = tracker.running().iter().find(|op| op.text().starts_with("Squashing")) else {
                return;
            };
            if asked.replace(true) {
                return;
            }
            let (token, marker) = (operation.cancel_token().clone(), marker.clone());
            std::thread::spawn(move || {
                let give_up = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while !marker.exists() && std::time::Instant::now() < give_up {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                token.cancel();
            });
        })
    });
    h.accept(cx);
    wait_notice(&h, cx, "Squash cancelled. Nothing was changed.");
    assert!(asked.get() && repo.join(".git/started").exists());
    assert_eq!(head(&repo), before);
    assert!(!repo.join(".git/HEAD.lock").exists());
}

// ---------------------------------------------------------------------------------------------- instant dialogs

/// C#: InstantDialogTests.SquashReady: three commits with bodies on main, History open with the newest two selected.
fn squash_ready(sandbox: &Sandbox, cx: &mut TestAppContext, name: &str) -> (PathBuf, Harness) {
    let repo = sandbox.init(name);
    sandbox.write(&repo, "README.md", "# demo\n");
    sandbox.commit(&repo, "Initial commit");
    for index in 1..=3 {
        sandbox.write(&repo, &format!("f{index}.txt"), &format!("{index}\n"));
        run(&repo, &["add", "--", &format!("f{index}.txt")]);
        sandbox.commit_staged(&repo, &format!("Subject {index}\n\nBody of commit {index}."));
    }
    let h = Harness::open(cx, &repo);
    h.enter_history(cx);
    select(&h, cx, &["Subject 3", "Subject 2"]);
    h.history.read_with(cx, |history, _| assert!(history.squash().allowed, "{}", history.squash().reason));
    (repo, h)
}

// C#: InstantDialogTests.Squash_opens_at_once_on_the_subjects_and_the_full_messages_replace_them.
#[gpui::test]
fn squash_opens_at_once_on_the_subjects_and_the_full_messages_replace_them(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant_squash");
    let (_, h) = squash_ready(&sandbox, cx, "instant-squash");
    assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
    // In the same frame: before anything was pumped.
    let dialog = h.dialog::<SquashDialog>(cx).expect("the dialog opens at once");
    dialog.read_with(cx, |dialog, cx| {
        assert!(dialog.dialog().is_loading());
        assert_eq!(dialog.message(), "Subject 2\n\nSubject 3");
        assert!(dialog.can_accept(cx));
        assert!(!dialog.is_edited());
    });
    assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading())));
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.message(), "Subject 2\n\nBody of commit 2.\n\nSubject 3\n\nBody of commit 3.");
        assert_eq!(dialog.dialog().loading_text(), None);
    });
    let current = h.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    cx.update(|cx| current.cancel(cx));
}

// C#: InstantDialogTests.Squash_keeps_the_users_edits_when_the_full_messages_arrive.
#[gpui::test]
fn squash_keeps_the_users_edits_when_the_full_messages_arrive(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant_squash_edit");
    let (_, h) = squash_ready(&sandbox, cx, "instant-squash-edit");
    assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
    let dialog = h.dialog::<SquashDialog>(cx).expect("the dialog opens at once");
    dialog.update(cx, |dialog, cx| dialog.set_message("My own message", cx));
    assert!(dialog.read_with(cx, |dialog, _| dialog.is_edited()));
    assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading())));
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.message(), "My own message");
        assert_eq!(
            dialog.dialog().loading_text().map(|text| text.to_string()).as_deref(),
            Some(SquashDialog::EDITS_KEPT)
        );
    });
    let current = h.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    cx.update(|cx| current.cancel(cx));
}

// C#: InstantDialogTests.Confirming_a_squash_before_the_messages_arrive_uses_the_field_as_it_is.
#[gpui::test]
fn confirming_a_squash_before_the_messages_arrive_uses_the_field_as_it_is(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant_squash_early");
    let (repo, h) = squash_ready(&sandbox, cx, "instant-squash-early");
    assert!(execute(&h, cx, history_commands::SQUASH_COMMITS));
    let dialog = h.dialog::<SquashDialog>(cx).expect("the dialog opens at once");
    assert!(dialog.read_with(cx, |dialog, _| dialog.dialog().is_loading()));
    h.accept(cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.dialog().is_closed()));
    wait_notice(&h, cx, "Squashed 2 commits");
    assert_eq!(run(&repo, &["log", "-1", "--format=%B"]).trim_end(), "Subject 2\n\nSubject 3");
    assert_eq!(lines(&repo, &["log", "--format=%s"]), ["Subject 2", "Subject 1", "Initial commit"]);
}
