//! Port of `HeaderGitTests.cs` (with `HeaderHarness.cs`), `FetchRemoteTests.cs`, the header cases of
//! `InstantDialogTests.cs` and the worktree case of `OperationErrorTests.cs`: the title bar's flows over real Git on
//! disposable repositories, through the real shell view model and its commands, compared with the Git command line.
//!
//! The transport tests use only local bare repositories; the cancel tests use a server of this computer that never
//! answers (no network, no credential helper). Nothing here reaches a real remote.
//!
//! Left out: the `Squash_*` cases of `InstantDialogTests` (History, not the header) and the settings-owned part of
//! the removal test (`AuthorByRepository`; `RemoteAuthentications` is checked).

mod common;
#[path = "common/large.rs"]
mod large;
#[cfg(target_os = "linux")]
#[path = "../../sgd_core/tests/common/other_owner.rs"]
mod other_owner;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, Task, TestAppContext};
use sgd_core::{Cancel, Git, HalfMadeKind, HalfMadeWorktree, Worktree};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::commands::{CommandRegistry, repository_commands as ids};
use sgd_workspace::dialogs::form::edit;
use sgd_workspace::dialogs::{AnyDialog, ConfirmationDialog, DialogModel, DialogService, FieldId, FormModel};
use sgd_workspace::header::{
    CloneDialog, CloseGuard, FolderPathDialog, LockWorktreeDialog, MoveWorktreeDialog, NewBranchDialog,
    NewWorktreeDialog, NoHeaderHooks, PublishDialog, RemoveLeftDialog, RepositoryRegistry, RewriteRemoteDialog,
    RowTarget, SwitchWithChangesDialog, SyncRules, SyncVerb,
};
use sgd_workspace::operations::{
    Download, GitOperationProgress, OperationHandle, OperationOptions, OperationTracker, WAIT_FOR_WRITE,
};
use sgd_workspace::platform::{FileFilter, FilePicker, OsInfo};
use sgd_workspace::platform::{ShellLaunchError, ShellLauncher};
use sgd_workspace::selectors::{BranchItem, RepositoryItem, SelectorRow, SelectorViewModel, WorktreeItem};
use sgd_workspace::settings::{
    GitAuthentication, GitAuthenticationKind, PathKeys, SavedRemoteAuthentication, SettingsLocation, SettingsStore,
};
use sgd_workspace::shell::{ShellOptions, ShellViewModel, TitleBarViewModel};
use sgd_workspace::workflow::WorkspaceController;

use common::{Sandbox, drain, head, pump, run};
use large::{LARGE, LARGE_ID, LargeServer, large_file_server};

// ---------------------------------------------------------------------------------------------- the harness

/// C#: `TestFiles`.
#[derive(Default)]
struct TestFiles {
    folders: RefCell<VecDeque<Option<String>>>,
    /// The system has no folder dialog (on Linux: no desktop portal).
    unavailable: std::cell::Cell<bool>,
}

impl FilePicker for TestFiles {
    fn pick_folder(
        &self,
        _title: &str,
        _start_directory: Option<&str>,
        _cx: &mut gpui::App,
    ) -> Task<anyhow::Result<Option<String>>> {
        if self.unavailable.get() {
            return Task::ready(Err(anyhow::anyhow!("File dialogs are not available.")));
        }
        Task::ready(Ok(self.folders.borrow_mut().pop_front().flatten()))
    }

    fn pick_file(
        &self,
        _title: &str,
        _start_directory: Option<&str>,
        _filters: &[FileFilter],
        _cx: &mut gpui::App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }

    fn pick_save_file(
        &self,
        _title: &str,
        _suggested_name: Option<&str>,
        _start_directory: Option<&str>,
        _filters: &[FileFilter],
        _cx: &mut gpui::App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }
}

/// C#: `HeaderHarness`: the real shell over real Git with the header's actions attached, a test file picker and
/// throwaway settings.
struct Header {
    shell: Entity<ShellViewModel>,
    controller: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    settings: Entity<SettingsStore>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    title: Entity<TitleBarViewModel>,
    actions: Entity<sgd_workspace::header::HeaderActions>,
    files: Rc<TestFiles>,
    clock: Arc<sgd_workspace::threading::ManualClock>,
    _settings_folder: Sandbox,
}

fn text_of(path: &Path) -> String {
    path.display().to_string()
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Header {
    /// The shell with nothing open (the welcome screen).
    fn new(cx: &mut TestAppContext) -> Header {
        Header::new_over(cx, common::git())
    }

    /// As `new`, over `git` (the built-in engine, for the tests of the in-process writes and the tests that must start
    /// no Git program).
    fn with_git(cx: &mut TestAppContext, git: Git) -> Header {
        Header::new_over(cx, git)
    }

    fn new_over(cx: &mut TestAppContext, git: Git) -> Header {
        let clock = sgd_workspace::threading::ManualClock::new();
        let folder = Sandbox::new("header-settings");
        let mut settings = SettingsStore::new(SettingsLocation::new(folder.path(&["settings.json"])));
        settings.load();
        let shell = cx.new(|cx| {
            ShellViewModel::new(
                ShellOptions {
                    git,
                    watcher: None,
                    settings,
                    comparisons: None,
                    os: OsInfo::current(),
                    clock: clock.clone(),
                },
                cx,
            )
        });
        let files = Rc::new(TestFiles::default());
        let actions = shell.update(cx, |shell, cx| {
            let actions = shell.attach_header_actions(files.clone(), Rc::new(NoHeaderHooks), cx);
            shell.start(None, cx);
            actions
        });
        let (controller, operations, settings, commands, dialogs, title) = shell.read_with(cx, |shell, _| {
            (
                shell.workspace().clone(),
                shell.operations().clone(),
                shell.settings().clone(),
                shell.commands().clone(),
                shell.dialogs().clone(),
                shell.title().clone(),
            )
        });
        let header = Header {
            shell,
            controller,
            operations,
            settings,
            commands,
            dialogs,
            title,
            actions,
            files,
            _settings_folder: folder,
            clock,
        };
        header.settle(cx);
        header
    }

    /// A shell with `checkout` open, its status and remotes read.
    fn opened(cx: &mut TestAppContext, checkout: &Path) -> Header {
        let header = Header::new(cx);
        header.open(cx, checkout);
        header
    }

    /// `opened`, with the engine handed back.
    fn opened_with(cx: &mut TestAppContext, checkout: &Path) -> (Header, Git) {
        let (header, git) = Header::new_with(cx);
        header.open(cx, checkout);
        (header, git)
    }

    fn new_with(cx: &mut TestAppContext) -> (Header, Git) {
        let git = Git::native(Vec::<(String, String)>::new());
        (Header::new_over(cx, git.clone()), git)
    }

    /// C#: `Open`.
    fn open(&self, cx: &mut TestAppContext, path: &Path) {
        self.controller.update(cx, |controller, cx| controller.open(path, cx));
        self.wait_for_checkout(cx, path);
    }

    /// C#: `WaitForCheckout`: the checkout (compared by its folder name: Git reports long paths) is open and its
    /// remotes are read.
    fn wait_for_checkout(&self, cx: &mut TestAppContext, path: &Path) {
        let wanted = name_of(path);
        let opened = pump(cx, |cx| {
            let open = self.controller.read_with(cx, |c, _| {
                c.session().is_some_and(|session| name_of(Path::new(&session.checkout_path())) == wanted)
                    && !c.is_opening()
            });
            open && self.title.read_with(cx, |title, cx| title.remotes(cx).is_some())
                && self.operations.read_with(cx, |o, _| o.running().is_empty())
        });
        assert!(
            opened,
            "{} did not open: {:?}; session {:?}",
            path.display(),
            self.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone())),
            self.controller.read_with(cx, |c, _| c.session().map(|s| s.checkout_path())),
        );
    }

    /// C#: `Settle`: the background work a write started (refresh, list reads) has finished.
    fn settle(&self, cx: &mut TestAppContext) {
        drain(cx, 30);
        assert!(pump(cx, |cx| self.is_idle(cx)), "work did not settle");
        drain(cx, 150);
        assert!(pump(cx, |cx| self.is_idle(cx)), "work did not settle");
    }

    fn is_idle(&self, cx: &mut TestAppContext) -> bool {
        self.operations.read_with(cx, |o, _| o.running().is_empty())
            && !self.controller.read_with(cx, |c, _| c.is_opening())
            && (self.controller.read_with(cx, |c, _| !c.has_session())
                || self.title.read_with(cx, |title, cx| title.remotes(cx).is_some()))
    }

    /// Runs a command like the keyboard or a menu does; false when it could not run (disabled or unknown).
    fn execute(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let registry = self.commands.clone();
        let window = cx.add_empty_window();
        window.update(|window, cx| CommandRegistry::execute(&registry, id, window, cx))
    }

    fn can_execute(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.commands.read_with(cx, |registry, cx| registry.can_execute(id, cx))
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> String {
        self.commands.read_with(cx, |registry, _| registry.get(id).map(|c| c.label().to_string()).unwrap_or_default())
    }

    /// A row's action (the flyout's per-row buttons).
    fn row_action(&self, cx: &mut TestAppContext, id: &str, row: RowTarget) -> bool {
        let actions = self.title.read_with(cx, |title, _| title.actions().cloned()).expect("the actions are attached");
        actions.update(cx, |actions, cx| actions.run_row_action(id, row, cx))
    }

    fn current_dialog(&self, cx: &mut TestAppContext) -> Option<AnyDialog> {
        self.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned())
    }

    /// The dialog the command showed before returning (nothing was pumped, so no read has finished).
    fn shown_at_once<D: DialogModel>(&self, cx: &mut TestAppContext) -> Entity<D> {
        self.current_dialog(cx)
            .and_then(|dialog| dialog.downcast::<D>())
            .unwrap_or_else(|| panic!("expected {} at once", std::any::type_name::<D>()))
    }

    /// C#: `Dialog<T>`.
    fn dialog<D: DialogModel>(&self, cx: &mut TestAppContext) -> Entity<D> {
        let found = pump(cx, |cx| self.current_dialog(cx).and_then(|dialog| dialog.downcast::<D>()).is_some());
        assert!(
            found,
            "expected {}, got a different dialog; error: {:?}",
            std::any::type_name::<D>(),
            self.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone()))
        );
        self.shown_at_once(cx)
    }

    /// C#: `Accept`: accepts and waits until the dialog closed or showed its error.
    fn accept<D: DialogModel>(&self, cx: &mut TestAppContext, dialog: &Entity<D>) {
        let any = self.current_dialog(cx).expect("a dialog is open");
        assert_eq!(any.entity_id(), dialog.entity_id(), "another dialog is on top");
        let (can, error) = dialog.read_with(cx, |d, cx| (d.can_accept(cx), d.dialog().error.clone()));
        assert!(can, "the dialog cannot be accepted: {error:?}");
        cx.update(|cx| any.accept(cx));
        pump(cx, |cx| {
            dialog.read_with(cx, |d, _| d.dialog().is_closed() || (d.dialog().has_error() && !d.dialog().is_busy()))
        });
    }

    fn cancel<D: DialogModel>(&self, cx: &mut TestAppContext, dialog: &Entity<D>) {
        let any = self.current_dialog(cx).expect("a dialog is open");
        assert_eq!(any.entity_id(), dialog.entity_id());
        cx.update(|cx| any.cancel(cx));
    }

    fn set_text<D: FormModel>(&self, cx: &mut TestAppContext, dialog: &Entity<D>, field: FieldId, text: &str) {
        dialog.update(cx, |dialog, cx| {
            edit(dialog, cx, |form| form.set_text(field, text));
        });
    }

    fn operation_text(&self, cx: &mut TestAppContext) -> Option<String> {
        self.operations.read_with(cx, |o, _| o.current().map(|op| op.text().to_string()))
    }

    fn ended_downloads_for(&self, cx: &mut TestAppContext) -> Option<Download> {
        self.operations.read_with(cx, |o, _| o.ended_downloads_for())
    }

    fn notice(&self, cx: &mut TestAppContext) -> Option<String> {
        self.operations.read_with(cx, |o, _| o.notice().map(|n| n.to_string()))
    }

    fn error_details(&self, cx: &mut TestAppContext) -> String {
        self.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone()).unwrap_or_default())
    }

    fn error_summary(&self, cx: &mut TestAppContext) -> String {
        self.operations.read_with(cx, |o, _| o.error().map(|e| e.summary.clone()).unwrap_or_default())
    }

    fn has_error(&self, cx: &mut TestAppContext) -> bool {
        self.operations.read_with(cx, |o, _| o.has_error())
    }

    fn verb(&self, cx: &mut TestAppContext) -> SyncVerb {
        self.title.read_with(cx, |title, _| title.sync().verb())
    }

    fn refresh(&self, cx: &mut TestAppContext) {
        self.controller.update(cx, |controller, cx| controller.refresh(false, cx));
        self.settle(cx);
    }

    // ---- selectors

    fn worktree_rows(&self, cx: &mut TestAppContext) -> Vec<Arc<WorktreeItem>> {
        let selector = self.title.read_with(cx, |title, _| title.worktree_selector().clone());
        rows(cx, &selector)
    }

    fn branch_rows(&self, cx: &mut TestAppContext) -> Vec<Arc<BranchItem>> {
        let selector = self.title.read_with(cx, |title, _| title.branch_selector().clone());
        rows(cx, &selector)
    }

    fn worktree_row(&self, cx: &mut TestAppContext, folder: &Path) -> Arc<WorktreeItem> {
        let wanted = name_of(folder);
        self.worktree_rows(cx)
            .into_iter()
            .find(|row| name_of(&row.tree.path) == wanted)
            .unwrap_or_else(|| panic!("no worktree row for {}", folder.display()))
    }

    fn branch_row(&self, cx: &mut TestAppContext, name: &str) -> Arc<BranchItem> {
        self.branch_rows(cx)
            .into_iter()
            .find(|row| row.item.title == name)
            .unwrap_or_else(|| panic!("no branch {name}"))
    }
}

/// C#: `Rows`: opens the flyout, waits for its rows, closes it.
fn rows<T: SelectorRow>(cx: &mut TestAppContext, selector: &Entity<SelectorViewModel<T>>) -> Vec<Arc<T>> {
    cx.update(|cx| SelectorViewModel::opened(selector, cx));
    let loaded = pump(cx, |cx| selector.read_with(cx, |s, _| !s.is_loading() && !s.items().is_empty()));
    assert!(loaded, "the selector did not load: {:?}", selector.read_with(cx, |s, _| s.message()));
    let items = selector.read_with(cx, |s, _| s.items().to_vec());
    selector.update(cx, |s, cx| s.closed(cx));
    items
}

// ---------------------------------------------------------------------------------------------- repositories

fn cli(directory: &Path, args: &[&str]) -> String {
    run(directory, args).trim().to_string()
}

/// C#: `GitSandbox.Init`: a repository with one commit on main.
fn init(sandbox: &Sandbox, name: &str) -> PathBuf {
    sandbox.repository(name, &[("README.md", &format!("# {name}\n"))])
}

/// C#: `GitSandbox.Published`: a bare origin with main, and a clone of it tracking origin/main.
fn published(sandbox: &Sandbox, name: &str) -> (PathBuf, PathBuf) {
    let source = init(sandbox, name);
    let origin = sandbox.path(&[&format!("{name}-origin.git")]);
    run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &text_of(&origin)]);
    run(&source, &["remote", "add", "origin", &text_of(&origin)]);
    run(&source, &["push", "--quiet", "-u", "origin", "main"]);
    (origin, source)
}

fn clone_of(sandbox: &Sandbox, origin: &Path, name: &str) -> PathBuf {
    let path = sandbox.path(&[name]);
    run(&sandbox.root, &["clone", "--quiet", &text_of(origin), &text_of(&path)]);
    path
}

fn commit(sandbox: &Sandbox, directory: &Path, file: &str, content: &str, message: &str) -> String {
    sandbox.write(directory, file, content);
    sandbox.commit(directory, message)
}

fn sibling(path: &Path, name: &str) -> PathBuf {
    path.parent().expect("a parent folder").join(name)
}

fn assert_names(rows: &[Arc<WorktreeItem>], expected: &[String]) {
    let names: Vec<String> = rows.iter().map(|row| name_of(&row.tree.path)).collect();
    assert_eq!(names, expected);
}

// ---------------------------------------------------------------------------------------------- worktree rows

#[gpui::test]
fn linked_locked_detached_and_missing_worktrees_match_git(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("rows");
    let main = init(&sandbox, "rows");
    let wt = |name: &str| sibling(&main, name);
    cli(&main, &["worktree", "add", "--quiet", "-b", "linked", &text_of(&wt("linked"))]);
    cli(&main, &["worktree", "add", "--quiet", "-b", "locked", &text_of(&wt("locked"))]);
    cli(&main, &["worktree", "lock", "--reason", "usb drive", &text_of(&wt("locked"))]);
    cli(&main, &["worktree", "add", "--quiet", "--detach", &text_of(&wt("detached")), "HEAD"]);
    cli(&main, &["worktree", "add", "--quiet", "-b", "gone", &text_of(&wt("gone"))]);
    common::try_delete(&wt("gone"));

    let header = Header::opened(cx, &main);
    let rows = header.worktree_rows(cx);
    let porcelain: Vec<String> = cli(&main, &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(|path| name_of(Path::new(path.trim())))
        .collect();
    assert_names(&rows, &porcelain);
    let row = |name: &str| rows.iter().find(|row| row.item.title == name).unwrap_or_else(|| panic!("no row {name}"));
    let main_name = name_of(&main);
    assert!(row(&main_name).item.is_current);
    assert_eq!(row(&main_name).item.tags, ["Main"]);
    assert_eq!(row("locked").item.tags, ["Locked"]);
    assert!(row("locked").item.tooltip.as_deref().unwrap().contains("usb drive"));
    let commands =
        |name: &str| -> Vec<String> { row(name).item.actions.iter().map(|a| a.command.to_string()).collect() };
    assert_eq!(commands("locked"), [ids::UNLOCK_WORKTREE]);
    assert!(row("detached").item.detail.as_deref().unwrap().ends_with("(detached)"));
    assert_eq!(row("gone").item.tags, ["Missing"]);
    assert!(!row("gone").item.is_enabled);
    assert_eq!(commands("gone"), [ids::MOVE_WORKTREE]);
    assert_eq!(commands("linked"), [ids::LOCK_WORKTREE, ids::MOVE_WORKTREE, ids::DELETE_WORKTREE]);
}

#[gpui::test]
fn a_bare_repository_with_linked_worktrees_has_no_branch_chip_and_lists_its_worktrees(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("bare");
    let (origin, _) = published(&sandbox, "bare");
    let linked = sibling(&origin, "bare-linked");
    cli(&origin, &["worktree", "add", "--quiet", "-b", "feature", &text_of(&linked), "main"]);

    let header = Header::opened(cx, &origin);
    assert!(header.controller.read_with(cx, |c, _| c.session().unwrap().location.is_bare));
    assert!(!header.title.read_with(cx, |title, _| title.show_branch()));
    assert!(!header.can_execute(cx, ids::NEW_BRANCH));
    let rows = header.worktree_rows(cx);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].item.tags, ["Main", "Bare"]);
    assert!(rows[0].item.actions.is_empty());
    assert_eq!(rows[1].item.detail.as_deref(), Some("feature"));
    assert!(rows[1].item.has_actions());
    // No remote in the bare repository itself: the verb is "Add remote…".
    assert_eq!(header.verb(cx), SyncVerb::Configure);

    // Opening the linked worktree shows its branch.
    header.open(cx, &linked);
    assert!(header.title.read_with(cx, |title, _| title.show_branch()));
    assert_eq!(header.title.read_with(cx, |title, _| title.branch_text().to_string()), "feature");
}

#[gpui::test]
fn an_empty_repository_shows_its_unborn_branch_and_add_remote(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("empty");
    let path = sandbox.init("empty");
    let header = Header::opened(cx, &path);
    let rows = header.branch_rows(cx);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].item.title, "main");
    assert!(rows[0].item.is_current);
    assert_eq!(header.verb(cx), SyncVerb::Configure);
    assert!(!header.can_execute(cx, ids::PUSH));
}

#[gpui::test]
fn a_detached_head_fetches_and_the_branch_chip_names_the_commit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("detached");
    let (_, clone) = published(&sandbox, "detached");
    let tip = head(&clone);
    cli(&clone, &["switch", "--quiet", "--detach"]);
    let header = Header::opened(cx, &clone);
    assert_eq!(
        header.title.read_with(cx, |title, _| title.branch_text().to_string()),
        format!("Detached at {}", &tip[..8])
    );
    assert_eq!(header.verb(cx), SyncVerb::Fetch);
    assert!(!header.can_execute(cx, ids::PULL));
    assert_eq!(header.worktree_rows(cx)[0].item.detail.as_deref(), Some(format!("{} (detached)", &tip[..8]).as_str()));
    assert!(!header.can_execute(cx, ids::MERGE_BRANCH));
}

#[gpui::test]
fn a_branch_row_compares_with_the_current_branch(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("row-compare");
    let main = init(&sandbox, "row-compare");
    cli(&main, &["branch", "other"]);
    cli(&main, &["switch", "--quiet", "-c", "topic"]);
    let header = Header::opened(cx, &main);
    let rows = header.branch_rows(cx);
    for row in &rows {
        let offered = row.item.actions.iter().any(|action| action.command == ids::COMPARE_BRANCHES);
        assert_eq!(offered, !row.item.is_current, "{}", row.item.title);
    }
    let current = header.branch_row(cx, "topic");
    assert!(!header.row_action(cx, ids::COMPARE_BRANCHES, RowTarget::Branch(current)));
    let row = header.branch_row(cx, "other");
    assert!(header.row_action(cx, ids::COMPARE_BRANCHES, RowTarget::Branch(row)));
    header.settle(cx);
    let compare = header.controller.read_with(cx, |controller, _| controller.compare().clone());
    compare.read_with(cx, |compare, _| {
        assert!(compare.is_open());
        assert_eq!((compare.side_name(true), compare.side_name(false)), ("topic".into(), "other".into()));
    });
}

#[gpui::test]
fn compare_is_offered_during_a_write_and_not_on_an_unborn_branch(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare-offered");
    let main = init(&sandbox, "compare-offered");
    let header = Header::opened(cx, &main);
    let write = header
        .operations
        .update(cx, |operations, cx| operations.start("Writing…", OperationOptions::WRITE, cx).expect("free"));
    assert!(!header.can_execute(cx, ids::NEW_WORKTREE));
    assert!(header.can_execute(cx, ids::COMPARE_BRANCHES));
    header.operations.update(cx, |operations, cx| operations.complete(write.id(), None, Vec::new(), cx));

    let unborn = sandbox.init("unborn");
    let header = Header::opened(cx, &unborn);
    assert!(!header.can_execute(cx, ids::COMPARE_BRANCHES));
    let said = header
        .commands
        .read_with(cx, |registry, _| registry.get(ids::COMPARE_BRANCHES).map(|command| command.tooltip().to_string()));
    assert_eq!(said.as_deref(), Some("This branch has no commits yet"));
}

// ---------------------------------------------------------------------------------------------- routing

#[gpui::test]
fn a_branch_checked_out_in_another_worktree_opens_that_worktree(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("route");
    let main = init(&sandbox, "route");
    let other = sibling(&main, "route-other");
    cli(&main, &["worktree", "add", "--quiet", "-b", "busy", &text_of(&other)]);
    let header = Header::opened(cx, &main);
    let busy = header.branch_row(cx, "busy");
    assert!(!busy.item.actions.iter().any(|a| a.command == ids::DELETE_BRANCH));
    let selector = header.title.read_with(cx, |title, _| title.branch_selector().clone());
    cx.update(|cx| SelectorViewModel::accept(&selector, Some(busy), cx));
    header.wait_for_checkout(cx, &other);
    header.settle(cx);
    let notice = header.notice(cx).unwrap_or_default();
    assert!(notice.starts_with("busy is already checked out in "), "{notice}");
    assert!(notice.ends_with("route-other."), "{notice}");
    // The branch of the main checkout is unchanged (no switch happened).
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");

    // New worktree on an occupied branch routes too.
    assert!(header.execute(cx, ids::NEW_WORKTREE));
    let dialog = header.dialog::<NewWorktreeDialog>(cx);
    let branch = dialog.read_with(cx, |d, _| d.branch);
    header.set_text(cx, &dialog, branch, "main");
    assert_eq!(dialog.read_with(cx, |d, _| d.dialog().primary_text.to_string()), "Open worktree");
    header.accept(cx, &dialog);
    header.settle(cx);
    header.wait_for_checkout(cx, &main);
}

// ---------------------------------------------------------------------------------------------- worktree writes

#[gpui::test]
fn new_worktree_lock_move_unlock_and_delete_with_real_git(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("wt");
    let main = init(&sandbox, "wt");
    let header = Header::opened(cx, &main);

    assert!(header.execute(cx, ids::NEW_WORKTREE));
    let create = header.dialog::<NewWorktreeDialog>(cx);
    let (branch, folder_field, lock) = create.read_with(cx, |d, _| (d.branch, d.folder, d.lock));
    header.set_text(cx, &create, branch, "feature/one");
    let suggested = create.read_with(cx, |d, _| d.folder_text());
    assert_eq!(name_of(Path::new(&suggested)), "wt-one");
    assert_eq!(Path::new(&suggested).parent().map(name_of), main.parent().map(name_of));
    let _ = folder_field;
    assert_eq!(create.read_with(cx, |d, _| d.start_point_text()).as_deref(), Some("main"));
    create.update(cx, |d, cx| {
        edit(d, cx, |form| form.set_checked(lock, true));
    });
    header.accept(cx, &create);
    header.settle(cx);
    let folder = PathBuf::from(&suggested);
    header.wait_for_checkout(cx, &folder);
    assert_eq!(cli(&folder, &["branch", "--show-current"]), "feature/one");
    let listing = cli(&main, &["worktree", "list", "--porcelain"]);
    assert!(listing.contains("wt-one"), "{listing}");
    assert!(listing.contains("locked"));

    header.open(cx, &main);
    let row = header.worktree_row(cx, &folder);
    assert!(header.row_action(cx, ids::UNLOCK_WORKTREE, RowTarget::Worktree(row)));
    header.settle(cx);
    assert!(!cli(&main, &["worktree", "list", "--porcelain"]).contains("locked"));

    let row = header.worktree_row(cx, &folder);
    assert!(header.row_action(cx, ids::LOCK_WORKTREE, RowTarget::Worktree(row)));
    let lock_dialog = header.dialog::<LockWorktreeDialog>(cx);
    let reason = lock_dialog.read_with(cx, |d, _| d.reason);
    header.set_text(cx, &lock_dialog, reason, "external disk");
    header.accept(cx, &lock_dialog);
    header.settle(cx);
    assert!(cli(&main, &["worktree", "list", "--porcelain"]).contains("locked external disk"));
    let row = header.worktree_row(cx, &folder);
    assert!(header.row_action(cx, ids::UNLOCK_WORKTREE, RowTarget::Worktree(row)));
    header.settle(cx);

    let parent = sandbox.path(&["moved"]);
    std::fs::create_dir_all(&parent).unwrap();
    let row = header.worktree_row(cx, &folder);
    assert!(header.row_action(cx, ids::MOVE_WORKTREE, RowTarget::Worktree(row)));
    let move_dialog = header.dialog::<MoveWorktreeDialog>(cx);
    let target = move_dialog.read_with(cx, |d, _| d.target);
    header.set_text(cx, &move_dialog, target, &text_of(&parent));
    header.accept(cx, &move_dialog);
    header.settle(cx);
    let moved = parent.join("wt-one");
    assert!(moved.is_dir());
    assert_eq!(cli(&moved, &["branch", "--show-current"]), "feature/one");

    // A dirty worktree is explained in the confirmation, which cannot delete it.
    std::fs::write(moved.join("notes.txt"), "x").unwrap();
    let row = header.worktree_row(cx, &moved);
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let refused = header.dialog::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    assert!(pump(cx, |cx| refused.read_with(cx, |d, _| d.is_checked())));
    assert!(refused.read_with(cx, |d, _| d.dialog().error.clone()).unwrap().contains("uncommitted changes"));
    assert!(!refused.read_with(cx, |d, cx| d.can_accept(cx)));
    header.cancel(cx, &refused);
    header.settle(cx);
    assert!(moved.is_dir());

    std::fs::remove_file(moved.join("notes.txt")).unwrap();
    let row = header.worktree_row(cx, &moved);
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let confirm = header.dialog::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    assert!(confirm.read_with(cx, |d, _| d.dialog().destructive));
    assert_eq!(
        confirm.read_with(cx, |d, _| d.dialog().default_button()),
        sgd_workspace::dialogs::DialogDefault::Cancel
    );
    assert_eq!(name_of(Path::new(confirm.read_with(cx, |d, _| d.target.clone()).unwrap().as_ref())), "wt-one");
    assert!(pump(cx, |cx| confirm.read_with(cx, |d, _| d.is_checked())));
    // The removal counts first what submodules would lose, so the window's Cancel is offered for it.
    let cancellable = Rc::new(std::cell::Cell::new(None));
    let seen = cancellable.clone();
    cx.update(|cx| {
        cx.observe(&header.operations, move |operations, cx| {
            if let Some(operation) = operations.read(cx).current().filter(|op| op.is_running()) {
                seen.set(seen.get().or(Some(operation.can_cancel())));
            }
        })
        .detach();
    });
    header.accept(cx, &confirm);
    header.settle(cx);
    assert_eq!(cancellable.get(), Some(true));
    assert!(!moved.exists());
    assert!(!cli(&main, &["worktree", "list"]).contains("wt-one"));
}

#[gpui::test]
fn deleting_the_open_worktree_runs_from_the_main_checkout_and_opens_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("active");
    let main = init(&sandbox, "active");
    let linked = sibling(&main, "active-linked");
    cli(&main, &["worktree", "add", "--quiet", "-b", "side", &text_of(&linked)]);
    let header = Header::opened(cx, &linked);
    let row = header.worktree_rows(cx).into_iter().find(|item| item.item.is_current).expect("the open worktree");
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let confirm = header.dialog::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    assert!(pump(cx, |cx| confirm.read_with(cx, |d, _| d.is_checked())));
    header.accept(cx, &confirm);
    header.settle(cx);
    header.wait_for_checkout(cx, &main);
    assert!(!linked.exists());
}

// ---------------------------------------------------------------------------------------------- branches

#[gpui::test]
fn switch_new_merge_and_delete_branches_with_real_git(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("branches");
    let main = init(&sandbox, "branches");
    cli(&main, &["branch", "merged"]);
    cli(&main, &["switch", "--quiet", "-c", "unmerged"]);
    commit(&sandbox, &main, "u.txt", "u", "Unmerged work");
    cli(&main, &["switch", "--quiet", "main"]);
    let header = Header::opened(cx, &main);

    assert!(header.execute(cx, ids::NEW_BRANCH));
    let create = header.dialog::<NewBranchDialog>(cx);
    let name = create.read_with(cx, |d, _| d.name);
    header.set_text(cx, &create, name, "main");
    assert!(!create.read_with(cx, |d, cx| d.can_accept(cx)));
    header.set_text(cx, &create, name, "topic");
    header.accept(cx, &create);
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "topic");
    assert_eq!(header.notice(cx).as_deref(), Some("Switched to topic"));

    let row = header.branch_row(cx, "main");
    assert!(header.row_action(cx, ids::SWITCH_BRANCH, RowTarget::Branch(row)));
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");

    // Merge fast-forwards main to the unmerged branch.
    let row = header.branch_row(cx, "unmerged");
    assert!(header.row_action(cx, ids::MERGE_BRANCH, RowTarget::Branch(row)));
    let merge = header.dialog::<ConfirmationDialog>(cx);
    assert_eq!(merge.read_with(cx, |d, _| d.target.clone()).as_deref(), Some("unmerged → main"));
    header.accept(cx, &merge);
    header.settle(cx);
    assert_eq!(cli(&main, &["rev-parse", "unmerged"]), cli(&main, &["rev-parse", "HEAD"]));

    // Delete: a merged branch goes; an unmerged one is refused by Git and stays.
    cli(&main, &["branch", "lonely", "HEAD~1"]);
    commit(&sandbox, &main, "m.txt", "m", "Main moves on");
    cli(&main, &["switch", "--quiet", "-c", "ahead"]);
    commit(&sandbox, &main, "a.txt", "a", "Ahead work");
    cli(&main, &["switch", "--quiet", "main"]);
    header.refresh(cx);
    let row = header.branch_row(cx, "merged");
    assert!(header.row_action(cx, ids::DELETE_BRANCH, RowTarget::Branch(row)));
    let confirm = header.dialog::<ConfirmationDialog>(cx);
    header.accept(cx, &confirm);
    header.settle(cx);
    let branches = cli(&main, &["branch", "--format=%(refname:short)"]);
    assert!(!branches.lines().any(|line| line == "merged"), "{branches}");
    let row = header.branch_row(cx, "ahead");
    assert!(header.row_action(cx, ids::DELETE_BRANCH, RowTarget::Branch(row)));
    let confirm = header.dialog::<ConfirmationDialog>(cx);
    header.accept(cx, &confirm);
    header.settle(cx);
    let branches = cli(&main, &["branch", "--format=%(refname:short)"]);
    assert!(branches.lines().any(|line| line == "ahead"), "{branches}");
    assert!(header.error_details(cx).contains("not fully merged"), "{}", header.error_details(cx));
}

/// `main` has `held/one.txt`; `side` is one commit ahead without it, and `held` of `main` lets nothing be removed:
/// going to `side` leaves the file. None where a folder's rights stop nothing.
#[cfg(unix)]
fn a_file_that_stays(sandbox: &Sandbox, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let main = init(sandbox, name);
    std::fs::create_dir(main.join("held")).unwrap();
    commit(sandbox, &main, "held/one.txt", "x", "A held file");
    cli(&main, &["switch", "--quiet", "-c", "side"]);
    std::fs::remove_file(main.join("held/one.txt")).unwrap();
    cli(&main, &["commit", "--quiet", "-am", "Remove it"]);
    cli(&main, &["switch", "--quiet", "main"]);
    let held = main.join("held");
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(held.join("probe"), "").is_ok() {
        std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
        return None;
    }
    Some(main)
}

/// The full notice and its short form for a row without room.
#[cfg(unix)]
fn said(header: &Header, cx: &mut TestAppContext) -> (String, String) {
    header.operations.read_with(cx, |o, _| {
        let text = |notice: Option<&gpui::SharedString>| notice.map(ToString::to_string).unwrap_or_default();
        (text(o.notice()), text(o.notice_short()))
    })
}

#[cfg(unix)]
#[gpui::test]
fn a_switch_and_a_merge_that_leave_a_file_say_so_in_a_row_without_room(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    for way in ["switch", "merge", "stash and switch", "bring changes"] {
        let sandbox = Sandbox::new(&format!("stays{}", way.replace(' ', "")));
        let Some(main) = a_file_that_stays(&sandbox, "stays") else {
            eprintln!("not run: a folder's rights stop nothing here");
            return;
        };
        if way != "switch" && way != "merge" {
            std::fs::write(main.join("mine.txt"), "mine").unwrap();
        }
        let header = Header::opened(cx, &main);
        if way == "merge" {
            let row = header.branch_row(cx, "side");
            assert!(header.row_action(cx, ids::MERGE_BRANCH, RowTarget::Branch(row)));
            let merge = header.dialog::<ConfirmationDialog>(cx);
            header.accept(cx, &merge);
        } else {
            switch_to(&header, cx, "side");
            if way != "switch" {
                let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
                if way == "bring changes" {
                    accept_secondary(&header, cx, &dialog);
                } else {
                    header.accept(cx, &dialog);
                }
            }
        }
        header.settle(cx);
        let (notice, short) = said(&header, cx);
        std::fs::set_permissions(main.join("held"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(notice.contains("held/one.txt could not be removed"), "{way}: {notice}");
        assert_eq!(short, "1 file left as is", "{way}: {notice}");
    }
}

// ---------------------------------------------------------------------------------------------- sync

#[gpui::test]
fn the_first_push_publishes_and_sets_the_upstream(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("publish");
    let (origin, clone) = published(&sandbox, "publish");
    cli(&clone, &["switch", "--quiet", "-c", "feature"]);
    commit(&sandbox, &clone, "f.txt", "f", "Feature");
    let header = Header::opened(cx, &clone);
    assert_eq!(header.verb(cx), SyncVerb::Publish);
    assert_eq!(header.label(cx, ids::PUSH), "Publish…");
    assert!(header.execute(cx, ids::SYNC_PRIMARY));
    let dialog = header.dialog::<PublishDialog>(cx);
    assert_eq!(dialog.read_with(cx, |d, _| d.selected_remote()).as_deref(), Some("origin"));
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(cli(&clone, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]), "origin/feature");
    assert_eq!(cli(&clone, &["rev-parse", "HEAD"]), cli(&origin, &["rev-parse", "feature"]));
    assert_eq!(header.notice(cx).as_deref(), Some("Published feature to origin"));
    // Published and level with its upstream: the button offers Fetch.
    assert_eq!(header.verb(cx), SyncVerb::Fetch);
}

#[gpui::test]
fn pull_fast_forwards_and_a_diverged_pull_is_rejected_leaving_head_unchanged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("pull");
    let (origin, clone) = published(&sandbox, "pull");
    let other = clone_of(&sandbox, &origin, "pull-other");
    let remote_tip = commit(&sandbox, &other, "r.txt", "r", "Remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);

    let header = Header::opened(cx, &clone);
    // Not fetched yet, so level with origin/main as far as this checkout knows: Fetch is the verb, Pull is in the menu.
    assert_eq!(header.verb(cx), SyncVerb::Fetch);
    assert!(header.execute(cx, ids::PULL));
    header.settle(cx);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_eq!(cli(&clone, &["rev-parse", "HEAD"]), remote_tip);
    assert_eq!(header.notice(cx).as_deref(), Some("Pull completed"));

    // Diverge: a local commit, and a remote one this checkout has not fetched yet.
    let local_tip = commit(&sandbox, &clone, "l.txt", "l", "Local work");
    cli(&other, &["pull", "--quiet", "--ff-only"]);
    commit(&sandbox, &other, "r2.txt", "r2", "More remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    header.refresh(cx);
    assert_eq!(header.verb(cx), SyncVerb::Push);
    assert!(header.execute(cx, ids::PULL));
    header.settle(cx);
    assert!(header.has_error(cx));
    assert_eq!(cli(&clone, &["rev-parse", "HEAD"]), local_tip);
    assert_eq!(cli(&clone, &["status", "--porcelain"]), "");
    // The row says what happened and where to go; what was fetched is there.
    assert_eq!(
        header.error_summary(cx),
        "This branch and its upstream have diverged. What was fetched is here; Merge in the sync button joins the two."
    );
    assert_eq!(cli(&clone, &["rev-parse", "origin/main"]), cli(&origin, &["rev-parse", "main"]));
    // After the failed pull the refreshed status knows it diverged, with Rewrite offered (1 ahead, 1 behind).
    assert_eq!(header.verb(cx), SyncVerb::Diverged);
    assert!(header.can_execute(cx, ids::REWRITE_REMOTE));
    assert!(!header.can_execute(cx, ids::PULL));
}

/// A clone whose `feature` follows `origin/main` and has one commit of its own.
fn follows_main(sandbox: &Sandbox, name: &str) -> (PathBuf, PathBuf) {
    let (origin, clone) = published(sandbox, name);
    cli(&clone, &["switch", "--quiet", "-c", "feature", "--track", "origin/main"]);
    commit(sandbox, &clone, "f.txt", "f", "Feature");
    (origin, clone)
}

/// Every reference of a repository with what it names.
fn refs_of(directory: &Path) -> String {
    cli(directory, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

/// The question, with its title, its message and its two buttons; Cancel is the one that Enter runs.
fn asked(header: &Header, cx: &mut TestAppContext) -> (Entity<ConfirmationDialog>, [String; 4]) {
    let dialog = header.dialog::<ConfirmationDialog>(cx);
    let words = dialog.read_with(cx, |d, _| {
        let state = d.dialog();
        assert_eq!(state.default_button(), sgd_workspace::dialogs::DialogDefault::Cancel);
        [
            state.title.to_string(),
            d.message.to_string(),
            state.primary_text.to_string(),
            state.secondary_text.as_ref().map(ToString::to_string).unwrap_or_default(),
        ]
    });
    (dialog, words)
}

#[gpui::test]
fn a_branch_that_follows_another_name_is_asked_about_before_anything_is_sent(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("othername");
    let (origin, clone) = follows_main(&sandbox, "othername");
    let before = refs_of(&origin);
    let header = Header::opened(cx, &clone);

    assert!(header.execute(cx, ids::PUSH));
    let (dialog, words) = asked(&header, cx);
    assert_eq!(
        words,
        [
            "Push \"feature\" to origin/main?",
            "This branch follows origin/main, which has another name. Your commit goes to origin/main.",
            "Push to origin/main",
            "Publish as origin/feature",
        ]
    );
    header.cancel(cx, &dialog);
    header.settle(cx);
    assert_eq!(refs_of(&origin), before);

    assert!(header.execute(cx, ids::PUSH));
    let (dialog, _) = asked(&header, cx);
    accept_secondary(&header, cx, &dialog);
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Published feature to origin"));
    assert_eq!(cli(&clone, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]), "origin/feature");
    assert_eq!(cli(&origin, &["rev-parse", "feature"]), cli(&clone, &["rev-parse", "HEAD"]));
    assert_eq!(cli(&origin, &["rev-parse", "main"]), cli(&clone, &["rev-parse", "origin/main"]));
}

#[gpui::test]
fn the_question_pushes_to_the_upstream_and_refuses_one_that_changed_behind_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("toupstream");
    let (origin, clone) = follows_main(&sandbox, "toupstream");
    let header = Header::opened(cx, &clone);
    let before = refs_of(&origin);

    assert!(header.execute(cx, ids::PUSH));
    let (dialog, _) = asked(&header, cx);
    cli(&clone, &["config", "branch.feature.merge", "refs/heads/elsewhere"]);
    header.accept(cx, &dialog);
    header.settle(cx);
    assert!(header.has_error(cx));
    assert!(header.error_details(cx).contains("changed meanwhile; nothing was sent"), "{}", header.error_details(cx));
    assert_eq!(refs_of(&origin), before);

    cli(&clone, &["config", "branch.feature.merge", "refs/heads/main"]);
    let header = Header::opened(cx, &clone);
    assert!(header.execute(cx, ids::PUSH));
    let (dialog, _) = asked(&header, cx);
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Push completed"));
    assert_eq!(cli(&origin, &["rev-parse", "main"]), cli(&clone, &["rev-parse", "HEAD"]));
    assert_eq!(cli(&clone, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]), "origin/main");
}

#[gpui::test]
fn with_push_default_upstream_nothing_is_asked(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("noquestion");
    let (origin, clone) = follows_main(&sandbox, "noquestion");
    cli(&clone, &["config", "push.default", "upstream"]);
    let header = Header::opened(cx, &clone);
    assert!(header.execute(cx, ids::PUSH));
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Push completed"));
    assert_eq!(cli(&origin, &["rev-parse", "main"]), cli(&clone, &["rev-parse", "HEAD"]));
}

#[gpui::test]
fn push_settings_that_name_another_remote_are_asked_about(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("forkpush");
    let (origin, clone) = follows_main(&sandbox, "forkpush");
    let fork = sandbox.path(&["forkpush-fork.git"]);
    run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &text_of(&fork)]);
    cli(&clone, &["remote", "add", "fork", &text_of(&fork)]);
    cli(&clone, &["config", "remote.pushDefault", "fork"]);
    let before = refs_of(&origin);
    let header = Header::opened(cx, &clone);

    assert!(header.execute(cx, ids::PUSH));
    let (dialog, words) = asked(&header, cx);
    assert_eq!(
        words,
        [
            "Push \"feature\" to origin/main?",
            "Your Git settings send pushes to fork, but this branch follows origin/main.",
            "Push to origin/main",
            "Push to fork/feature",
        ]
    );
    accept_secondary(&header, cx, &dialog);
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Pushed feature to fork/feature"));
    assert_eq!(cli(&fork, &["rev-parse", "feature"]), cli(&clone, &["rev-parse", "HEAD"]));
    assert_eq!(cli(&clone, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]), "origin/main");
    assert_eq!(refs_of(&origin), before);

    // A place that is no remote of this repository is not named and not offered.
    cli(&clone, &["config", "remote.pushDefault", &text_of(&fork)]);
    assert!(header.execute(cx, ids::PUSH));
    let (dialog, words) = asked(&header, cx);
    assert_eq!(words[1], "Your Git settings send pushes to another place, but this branch follows origin/main.");
    assert_eq!(words[3], "");
    header.cancel(cx, &dialog);
    header.settle(cx);

    // A branch that follows nothing is published there.
    cli(&clone, &["config", "remote.pushDefault", "fork"]);
    cli(&clone, &["switch", "--quiet", "-c", "new"]);
    let header = Header::opened(cx, &clone);
    assert!(header.execute(cx, ids::PUSH));
    let dialog = header.shown_at_once::<PublishDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.selected_remote().as_deref() == Some("fork"))));
    header.cancel(cx, &dialog);
    header.settle(cx);
}

/// `branch.<name>.remote` can be an address with a name and a password in it. The status then has no upstream, so Push
/// publishes; nothing a person reads names the address.
#[gpui::test]
fn publishing_beside_an_address_as_the_upstream_shows_neither_it_nor_its_password(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("addressupstream");
    let (origin, clone) = published(&sandbox, "addressupstream");
    cli(&clone, &["switch", "--quiet", "-c", "feature"]);
    cli(&clone, &["config", "branch.feature.remote", "https://ann:secret@example.invalid/a.git"]);
    cli(&clone, &["config", "branch.feature.merge", "refs/heads/main"]);
    commit(&sandbox, &clone, "f.txt", "f", "Feature");
    let header = Header::opened(cx, &clone);
    let clean = |what: &str, text: String| {
        for hidden in ["secret", "ann:", "example.invalid"] {
            assert!(!text.contains(hidden), "{what}: {text}");
        }
    };

    assert_eq!(header.verb(cx), SyncVerb::Publish);
    clean("the button", header.label(cx, ids::PUSH));
    assert!(header.execute(cx, ids::PUSH));
    let dialog = header.shown_at_once::<PublishDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| !d.dialog().is_loading())));
    let words = dialog.read_with(cx, |d, _| {
        let state = d.dialog();
        format!("{} {:?} {:?} {:?}", state.title, state.subtitle, state.error, d.remotes())
    });
    clean("the dialog", words);
    header.accept(cx, &dialog);
    header.settle(cx);
    let said = [header.notice(cx).unwrap_or_default(), header.error_summary(cx), header.error_details(cx)].join("\n");
    clean("after it", said);
    // It goes to the remote the person chose, under the branch's own name.
    assert_eq!(header.notice(cx).as_deref(), Some("Published feature to origin"), "{}", header.error_details(cx));
    assert_eq!(cli(&origin, &["rev-parse", "feature"]), cli(&clone, &["rev-parse", "HEAD"]));
    assert_eq!(cli(&clone, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]), "origin/feature");
}

#[gpui::test]
fn a_branch_that_follows_one_in_this_repository_is_published(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("localupstream");
    let (origin, clone) = published(&sandbox, "localupstream");
    cli(&clone, &["switch", "--quiet", "-c", "feature", "--track", "main"]);
    commit(&sandbox, &clone, "f.txt", "f", "Feature");
    let header = Header::opened(cx, &clone);
    assert!(header.execute(cx, ids::PUSH));
    let (dialog, words) = asked(&header, cx);
    assert_eq!(
        words,
        [
            "Publish \"feature\" to origin?",
            "This branch follows main in this repository, not a server.",
            "Publish as origin/feature",
            "",
        ]
    );
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(cli(&origin, &["rev-parse", "feature"]), cli(&clone, &["rev-parse", "HEAD"]));
    assert_eq!(cli(&clone, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]), "origin/feature");

    // Without a remote there is nowhere to push to: the button offers to add one, as for every branch.
    cli(&clone, &["remote", "remove", "origin"]);
    cli(&clone, &["branch", "--quiet", "--set-upstream-to=main"]);
    let header = Header::opened(cx, &clone);
    assert_eq!(header.verb(cx), SyncVerb::Configure);
    assert!(!header.can_execute(cx, ids::PUSH));
}

/// A clone with one commit of its own and one, fetched, that only origin/main has.
fn diverged(sandbox: &Sandbox, name: &str) -> (PathBuf, PathBuf, String, String) {
    let (origin, clone) = published(sandbox, name);
    let other = clone_of(sandbox, &origin, &format!("{name}-other"));
    let theirs = commit(sandbox, &other, "r.txt", "r", "Remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    cli(&clone, &["fetch", "--quiet"]);
    let ours = commit(sandbox, &clone, "l.txt", "l", "Local work");
    (clone, other, ours, theirs)
}

#[gpui::test]
fn the_merge_of_a_diverged_branch_asks_with_the_counts_and_joins_both(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("diverged_merge");
    let (clone, _, ours, theirs) = diverged(&sandbox, "joined");
    let header = Header::opened(cx, &clone);
    assert_eq!(header.verb(cx), SyncVerb::Diverged);

    assert!(header.execute(cx, ids::RESOLVE_DIVERGED));
    let question = header.shown_at_once::<ConfirmationDialog>(cx);
    question.read_with(cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Merge origin/main into main?");
        assert_eq!(
            dialog.message.as_ref(),
            "main has 1 commit that isn't on origin/main, and origin/main has 1 that isn't in main. A merge commit \
             joins them; after it you can push. If there are conflicts, the merge stops for you to resolve them."
        );
    });
    header.accept(cx, &question);
    header.settle(cx);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_eq!(cli(&clone, &["rev-parse", "HEAD^1", "HEAD^2"]), format!("{ours}\n{theirs}"));
    assert_eq!(cli(&clone, &["log", "-1", "--format=%s"]), "Merge remote-tracking branch 'origin/main'");
    assert_eq!(header.notice(cx).as_deref(), Some("Merged origin/main into main"));
    assert_eq!(header.verb(cx), SyncVerb::Push);
}

#[gpui::test]
fn an_upstream_that_moves_behind_the_question_is_not_merged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("diverged_moved");
    let (clone, other, ours, _) = diverged(&sandbox, "moved");
    let header = Header::opened(cx, &clone);
    assert!(header.execute(cx, ids::RESOLVE_DIVERGED));
    let question = header.shown_at_once::<ConfirmationDialog>(cx);
    // (the reference is read as the question opens; a fetch by another program moves it behind the question)
    header.settle(cx);
    commit(&sandbox, &other, "r2.txt", "r2", "More remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    cli(&clone, &["fetch", "--quiet"]);
    header.accept(cx, &question);
    header.settle(cx);
    assert_eq!(cli(&clone, &["rev-parse", "HEAD"]), ours);
    assert_eq!(cli(&clone, &["status", "--porcelain"]), "");
    let said = header.notice(cx).unwrap_or_else(|| header.error_details(cx));
    assert!(said.contains("changed"), "{said}");
}

#[gpui::test]
fn an_upstream_that_cannot_be_read_is_said_as_an_error(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("diverged_unreadable");
    let (clone, _, ours, _) = diverged(&sandbox, "unreadable");
    let header = Header::opened(cx, &clone);
    assert!(header.execute(cx, ids::RESOLVE_DIVERGED));
    let question = header.shown_at_once::<ConfirmationDialog>(cx);
    // (nothing was pumped yet: the read behind the question finds this)
    std::fs::write(clone.join(".git/refs/remotes/origin/main"), "no id\n").unwrap();
    header.accept(cx, &question);
    header.settle(cx);
    assert!(header.has_error(cx), "{:?}", header.notice(cx));
    assert_eq!(cli(&clone, &["rev-parse", "HEAD"]), ours);
}

#[gpui::test]
fn rewrite_pins_the_lease_to_the_last_fetch_and_a_stale_lease_is_rejected(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lease");
    let (origin, clone) = published(&sandbox, "lease");
    let other = clone_of(&sandbox, &origin, "lease-other");
    commit(&sandbox, &other, "r.txt", "r", "Remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    cli(&clone, &["fetch", "--quiet"]);
    let local_tip = commit(&sandbox, &clone, "l.txt", "l", "Local replacement");

    let header = Header::opened(cx, &clone);
    assert!(header.title.read_with(cx, |title, _| title.sync().can_rewrite_remote()));

    // Prepared and confirmed while the remote moves on: the push must be refused.
    assert!(header.execute(cx, ids::REWRITE_REMOTE));
    let dialog = header.dialog::<RewriteRemoteDialog>(cx);
    assert!(dialog.read_with(cx, |d, _| d.dialog().destructive));
    assert_eq!(dialog.read_with(cx, |d, _| d.remote_branch()), "main");
    let confirmation = dialog.read_with(cx, |d, _| d.confirmation);
    header.set_text(cx, &dialog, confirmation, "Main");
    assert!(!dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    header.set_text(cx, &dialog, confirmation, "main");
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.rewrite().is_some())));
    commit(&sandbox, &other, "r2.txt", "r2", "Remote moved after the fetch");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    let moved_tip = cli(&origin, &["rev-parse", "main"]);
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(cli(&origin, &["rev-parse", "main"]), moved_tip);
    assert!(header.error_summary(cx).contains("moved after your last fetch"), "{}", header.error_summary(cx));
    assert!(header.error_details(cx).contains("stale info"), "{}", header.error_details(cx));

    // After fetching, the lease matches and the rewrite goes through.
    assert!(header.execute(cx, ids::FETCH));
    header.settle(cx);
    assert!(header.execute(cx, ids::REWRITE_REMOTE));
    let dialog = header.dialog::<RewriteRemoteDialog>(cx);
    header.set_text(cx, &dialog, confirmation, "main");
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.rewrite().is_some())));
    header.accept(cx, &dialog);
    header.settle(cx);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_eq!(cli(&origin, &["rev-parse", "main"]), local_tip);
}

/// A server of ours that takes the connection and never answers: the operation waits until it is cancelled (this
/// computer only). The connection waits in the listener's queue, so no thread is needed; it ends with the listener.
fn silent_server() -> (std::net::TcpListener, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/a.git", listener.local_addr().unwrap().port());
    (listener, url)
}

/// The test executor runs a background task on the test thread, so a Git process that waits blocks the pump and the
/// test cannot press Cancel from it. This cancels the next write that starts (`text_starts`), from a thread of its
/// own, `after_ms` after it started: the same token the Cancel button cancels (C# `Operations.Cancel()`).
fn cancel_next_write(
    cx: &mut TestAppContext,
    header: &Header,
    text_starts: &'static str,
    after_ms: u64,
) -> gpui::Subscription {
    let done = Rc::new(std::cell::Cell::new(false));
    cx.update(|cx| {
        cx.subscribe(&header.operations, move |tracker, _: &sgd_workspace::operations::OperationEvent, cx| {
            if done.get() {
                return;
            }
            let operation = tracker.read(cx).running().iter().find(|op| op.text().starts_with(text_starts));
            if let Some(operation) = operation {
                assert!(operation.can_cancel(), "{} offers Cancel", operation.text());
                done.set(true);
                let token = operation.cancel_token().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(after_ms));
                    token.cancel();
                });
            }
        })
    })
}

#[gpui::test]
fn cancelling_a_fetch_mid_transfer_leaves_the_repository_consistent(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("cancel");
    let (_, clone) = published(&sandbox, "cancel");
    cli(&clone, &["remote", "set-url", "origin", &silent]);
    let refs_before = cli(&clone, &["for-each-ref"]);
    let header = Header::opened(cx, &clone);
    let _cancel = cancel_next_write(cx, &header, "Fetching", 700);
    let started = Instant::now();
    assert!(header.execute(cx, ids::FETCH));
    assert_eq!(header.operation_text(cx).as_deref(), Some("Fetching…"));
    header.settle(cx);
    assert!(started.elapsed().as_secs() < 15, "cancel took {:?}", started.elapsed());
    assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"));
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_eq!(cli(&clone, &["for-each-ref"]), refs_before);
    run(&clone, &["fsck", "--no-progress", "--no-dangling"]);
    assert!(lock_files(&clone.join(".git")).is_empty());
}

fn lock_files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else { return found };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(lock_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "lock") {
            found.push(path);
        }
    }
    found
}

#[gpui::test]
fn pull_can_be_cancelled_during_its_network_phase(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("pullcancel");
    let (_, clone) = published(&sandbox, "pullcancel");
    cli(&clone, &["remote", "set-url", "origin", &silent]);
    let tip = cli(&clone, &["rev-parse", "HEAD"]);
    let header = Header::opened(cx, &clone);
    let _cancel = cancel_next_write(cx, &header, "Pulling", 500);
    assert!(header.execute(cx, ids::PULL));
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"));
    assert_eq!(cli(&clone, &["rev-parse", "HEAD"]), tip);
}

#[gpui::test]
fn rewrite_can_be_cancelled_while_it_sends(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("rewritecancel");
    let (origin, clone) = published(&sandbox, "rewritecancel");
    let other = clone_of(&sandbox, &origin, "rewritecancel-other");
    commit(&sandbox, &other, "r.txt", "r", "Remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    cli(&clone, &["fetch", "--quiet"]);
    commit(&sandbox, &clone, "l.txt", "l", "Local replacement");
    // The push goes to a transport that never answers; the lease and the checks are unchanged.
    cli(&clone, &["remote", "set-url", "--push", "origin", &silent]);
    let remote_tip = cli(&origin, &["rev-parse", "main"]);

    let header = Header::opened(cx, &clone);
    assert!(header.title.read_with(cx, |title, _| title.sync().can_rewrite_remote()));
    assert!(header.execute(cx, ids::REWRITE_REMOTE));
    let dialog = header.dialog::<RewriteRemoteDialog>(cx);
    let confirmation = dialog.read_with(cx, |d, _| d.confirmation);
    header.set_text(cx, &dialog, confirmation, "main");
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.rewrite().is_some())));
    let _cancel = cancel_next_write(cx, &header, "Rewriting", 700);
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"));
    assert_eq!(cli(&origin, &["rev-parse", "main"]), remote_tip);
}

// ---------------------------------------------------------------------------------------------- registry

#[gpui::test]
fn clone_runs_in_the_dialog_opens_the_clone_and_a_cancelled_clone_leaves_nothing(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("clones");
    let (origin, _) = published(&sandbox, "cloneme");
    let parent = sandbox.path(&["clones"]);
    std::fs::create_dir_all(&parent).unwrap();
    let header = Header::new(cx);

    // Cancelled: the transport waits, Cancel stops Git and removes the folder.
    assert!(header.execute(cx, ids::CLONE));
    let dialog = header.dialog::<CloneDialog>(cx);
    let (url, destination) = dialog.read_with(cx, |d, _| (d.url, d.destination));
    header.set_text(cx, &dialog, url, &silent);
    header.set_text(cx, &dialog, destination, &text_of(&parent.join("slow")));
    let _cancel = cancel_next_write(cx, &header, "Cloning", 800);
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"));
    assert!(!parent.join("slow").exists());

    // A real clone from a local origin opens and is registered.
    assert!(header.execute(cx, ids::CLONE));
    let dialog = header.dialog::<CloneDialog>(cx);
    header.set_text(cx, &dialog, url, &text_of(&origin));
    header.set_text(cx, &dialog, destination, &text_of(&parent.join("copy")));
    header.accept(cx, &dialog);
    header.settle(cx);
    let copy = parent.join("copy");
    header.wait_for_checkout(cx, &copy);
    assert_eq!(header.notice(cx).as_deref(), Some("Repository cloned"));
    assert_eq!(cli(&origin, &["rev-parse", "main"]), cli(&copy, &["rev-parse", "HEAD"]));
    let recent = header.settings.read_with(cx, |s, _| s.current().recent.clone());
    assert!(recent.iter().any(|entry| name_of(Path::new(&entry.main_path)) == "copy"), "{recent:?}");
}

/// What there is to say about a clone beside its success (files left as stored, a sign-in that could not be saved) is still
/// said when the repository is open.
#[gpui::test]
fn what_a_clone_has_to_say_stays_when_it_is_opened(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("clone_says");
    let (origin, source) = published(&sandbox, "cloneme");
    commit(&sandbox, &source, "note.enc", "text\n", "a note");
    commit(&sandbox, &source, ".gitattributes", "*.enc working-tree-encoding=ISO-8859-1\n", "its encoding");
    run(&source, &["push", "--quiet", "origin", "main"]);
    let copy = sandbox.path(&["copy"]);
    let header = Header::new(cx);
    assert!(header.execute(cx, ids::CLONE));
    let dialog = header.dialog::<CloneDialog>(cx);
    let (url, destination) = dialog.read_with(cx, |d, _| (d.url, d.destination));
    header.set_text(cx, &dialog, url, &text_of(&origin));
    header.set_text(cx, &dialog, destination, &text_of(&copy));
    header.accept(cx, &dialog);
    header.settle(cx);
    header.wait_for_checkout(cx, &copy);
    let notice = header.notice(cx).unwrap_or_default();
    assert!(notice.starts_with("Repository cloned. ") && notice.contains("note.enc"), "{notice}");
}

/// A clone that can't be opened (on another computer it needs an entry in `safe.directory` first) is there, and the failure says
/// so. Here a `post-checkout` hook, the last thing that a clone runs, gives the new repository a format that nobody opens.
#[cfg(unix)]
#[gpui::test]
fn a_clone_that_cannot_be_opened_is_not_called_a_failed_one(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("clone_unopened");
    let (origin, _) = published(&sandbox, "cloneme");
    let template = sandbox.path(&["template"]);
    std::fs::create_dir_all(template.join("hooks")).unwrap();
    let hook = template.join("hooks/post-checkout");
    std::fs::write(&hook, "#!/bin/sh\nprintf '[core]\\n\\trepositoryformatversion = 99\\n' >> .git/config\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let copy = sandbox.path(&["copy"]);
    let git = Git::native([("GIT_TEMPLATE_DIR".to_string(), text_of(&template))]);
    let details = clone_that_is_not_opened(cx, git, &origin, &copy);
    assert!(details.contains("99"), "{details}");
}

/// The same on a disk that gives new files another owner: the message is the one for `safe.directory`.
#[cfg(target_os = "linux")]
#[test]
fn a_clone_where_new_files_get_another_owner() {
    other_owner::again("a_clone_that_belongs_to_another_user", 1);
}

#[cfg(target_os = "linux")]
#[gpui::test]
#[ignore = "started by a_clone_where_new_files_get_another_owner"]
fn a_clone_that_belongs_to_another_user(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("clone_anothers");
    let (origin, _) = published(&sandbox, "cloneme");
    let copy = sandbox.path(&["disk", "copy"]);
    std::fs::create_dir(sandbox.path(&["disk"])).unwrap();
    other_owner::others(&[format!("{}/", text_of(&sandbox.path(&["disk"])))]);
    let details = clone_that_is_not_opened(cx, Git::native([]), &origin, &copy);
    let why = format!("The folder {} belongs to another user", text_of(&copy));
    assert!(details.contains(&why) && details.contains("safe.directory"), "{details}");
}

/// Clones in the window into `copy`, which can't be opened then, and gives the details of the message.
#[cfg(unix)]
fn clone_that_is_not_opened(cx: &mut TestAppContext, git: Git, origin: &Path, copy: &Path) -> String {
    let header = Header::with_git(cx, git);
    assert!(header.execute(cx, ids::CLONE));
    let dialog = header.dialog::<CloneDialog>(cx);
    let (url, destination) = dialog.read_with(cx, |d, _| (d.url, d.destination));
    header.set_text(cx, &dialog, url, &text_of(origin));
    header.set_text(cx, &dialog, destination, &text_of(copy));
    header.accept(cx, &dialog);
    header.settle(cx);
    assert!(pump(cx, |cx| !header.error_summary(cx).is_empty()), "it cannot be opened");
    let (summary, details) = (header.error_summary(cx), header.error_details(cx));
    assert!(summary.starts_with("Repository cloned. It could not be opened: "), "{summary}");
    assert!(details.contains(&format!("It is in {}", text_of(copy))), "{details}");
    assert_eq!(cli(origin, &["ls-tree", "--name-only", "main"]).lines().find(|file| !copy.join(file).exists()), None);
    assert!(copy.join(".git/HEAD").is_file(), "the clone stays");
    details
}

#[gpui::test]
fn cancelling_a_clone_preserves_a_destination_created_after_dialog_validation(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("clone_preserves_destination");
    let destination = sandbox.path(&["copy"]);
    let header = Header::new(cx);
    assert!(header.execute(cx, ids::CLONE));
    let dialog = header.dialog::<CloneDialog>(cx);
    let (url, folder) = dialog.read_with(cx, |d, _| (d.url, d.destination));
    header.set_text(cx, &dialog, url, &silent);
    header.set_text(cx, &dialog, folder, &text_of(&destination));
    // The operation starts after the dialog checked the path. Another client creates it before Git runs.
    let _cancel = cx.update(|cx| {
        let destination = destination.clone();
        cx.subscribe(&header.operations, move |tracker, _: &sgd_workspace::operations::OperationEvent, cx| {
            if let Some(op) = tracker.read(cx).current()
                && op.text().starts_with("Cloning")
                && !op.cancel_token().is_cancelled()
            {
                std::fs::create_dir(&destination).unwrap();
                std::fs::write(destination.join("keep.txt"), b"mine\n").unwrap();
                op.cancel_token().cancel();
            }
        })
    });
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"));
    assert_eq!(std::fs::read(destination.join("keep.txt")).unwrap(), b"mine\n");
}

// ---------------------------------------------------------------------------- a Clone dialog that goes while it clones

/// A server of ours that answers every request with `status` (this computer only). The flag says it has been asked.
fn answering_server(status: &'static str) -> (Arc<AtomicBool>, String) {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/a.git", listener.local_addr().unwrap().port());
    let asked = Arc::new(AtomicBool::new(false));
    let flag = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            flag.store(true, Ordering::SeqCst);
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (asked, url)
}

/// A server that asks for a sign-in and has nothing for whoever gives one.
fn server_that_has_nothing_for_you() -> String {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/a.git", listener.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut asked = [0; 4096];
            let length = stream.read(&mut asked).unwrap_or(0);
            let signed = String::from_utf8_lossy(&asked[..length]).contains("Authorization:");
            let status =
                if signed { "404 Not Found" } else { "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"" };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    url
}

/// After a 404 the sign-in dialog asks again; Cancel there leaves the Clone dialog open with what the server said, so
/// that the address can be corrected.
#[gpui::test]
fn cancel_after_a_404_leaves_the_clone_dialog_with_the_failure(cx: &mut TestAppContext) {
    let url = server_that_has_nothing_for_you();
    let sandbox = Sandbox::new("clone_dialog_404");
    let header = Header::new(cx);
    // the sign-in dialog of this id, once it is on top (the clone runs on behind it, so nothing settles meanwhile)
    let asking = |cx: &mut TestAppContext, before: Option<gpui::EntityId>| {
        header
            .current_dialog(cx)
            .and_then(|dialog| dialog.downcast::<sgd_workspace::signin::CredentialsDialog>())
            .filter(|dialog| Some(dialog.entity_id()) != before)
    };
    clone_until(cx, &header, &url, &sandbox.path(&["copy"]), |cx| asking(cx, None).is_some());
    let asked = asking(cx, None).unwrap();
    asked.update(cx, |dialog, _| {
        dialog.set_username("ann");
        dialog.set_secret(sgd_workspace::secret::Secret::from_text("not-a-real-password"));
        dialog.set_save(false);
    });
    let first = asked.entity_id();
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    assert!(pump(cx, |cx| asking(cx, Some(first)).is_some()), "it did not ask again");
    let again = asking(cx, Some(first)).unwrap();
    again.read_with(cx, |dialog, _| {
        assert!(dialog.message().contains("or that ann may not see it"), "{}", dialog.message());
        assert_eq!(dialog.username(), "");
    });
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.cancel(cx));
    header.settle(cx);
    let clone = header.dialog::<CloneDialog>(cx);
    let shown = clone.read_with(cx, |dialog, _| {
        assert!(!dialog.dialog().is_closed());
        dialog.dialog().error.as_ref().map(ToString::to_string).unwrap_or_default()
    });
    assert!(shown.contains("says there is no repository at this address, or that ann may not see it"), "{shown}");
    assert!(!sandbox.path(&["copy"]).exists());
}

/// Accepts the Clone dialog and runs the executor task by task until `until` holds, so that the dialog can be
/// cancelled between the clone's own work and what follows it.
fn clone_until(
    cx: &mut TestAppContext,
    header: &Header,
    url: &str,
    destination: &Path,
    mut until: impl FnMut(&mut TestAppContext) -> bool,
) {
    assert!(header.execute(cx, ids::CLONE));
    let dialog = header.dialog::<CloneDialog>(cx);
    let (url_field, folder) = dialog.read_with(cx, |d, _| (d.url, d.destination));
    header.set_text(cx, &dialog, url_field, url);
    header.set_text(cx, &dialog, folder, &text_of(destination));
    drop(dialog);
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    let started = Instant::now();
    while !until(cx) {
        assert!(started.elapsed() < Duration::from_secs(30), "the clone did not get there");
        if !cx.executor().tick() {
            std::thread::sleep(Duration::from_millis(2));
            cx.executor().advance_clock(Duration::from_millis(50));
        }
    }
}

fn cloning(cx: &mut TestAppContext, header: &Header) -> Option<Cancel> {
    header.operations.read_with(cx, |operations, _| {
        operations.running().iter().find(|op| op.text().starts_with("Cloning")).map(|op| op.cancel_token().clone())
    })
}

// The executor picks the order of what is ready by its seed, and only in some orders is the dialog released before the
// work goes on: so the rows run over sixteen seeds.

/// Cancel and Escape of the dialog are this one call.
fn cancel_the_dialog(cx: &mut TestAppContext, header: &Header) {
    let any = header.current_dialog(cx).expect("the Clone dialog is open");
    cx.update(|cx| any.cancel(cx));
    // (the last handle of the test goes: the dialog can be released, as it is in the window)
    drop(any);
    cx.update(|_| {});
    // One task at a time, each followed by an update as in the window: an entity that nothing holds any more is
    // released before the next task runs.
    while cx.executor().tick() {
        cx.update(|_| {});
    }
}

/// Writing is possible again: nothing runs, and a next clone's dialog opens.
fn nothing_is_held(cx: &mut TestAppContext, header: &Header) {
    assert!(!header.operations.read_with(cx, |operations, _| operations.is_writing()), "a write is still held");
    assert!(header.execute(cx, ids::CLONE));
    let _ = header.dialog::<CloneDialog>(cx);
    cancel_the_dialog(cx, header);
}

/// A clone against a server that never answers, its dialog cancelled. The thread is the test's own way out of a
/// clone that has begun to wait on the test's thread.
fn cancel_a_waiting_clone(cx: &mut TestAppContext, header: &Header, destination: &Path, url: &str) {
    clone_until(cx, header, url, destination, |cx| cloning(cx, header).is_some());
    let token = cloning(cx, header).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        token.cancel();
    });
    cancel_the_dialog(cx, header);
}

#[gpui::test(iterations = 16)]
fn cancel_in_the_dialog_ends_a_clone_that_waits_for_the_server(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("clone_dialog_cancel");
    let header = Header::new(cx);
    cancel_a_waiting_clone(cx, &header, &sandbox.path(&["copy"]), &silent);
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"));
    assert!(!sandbox.path(&["copy"]).exists());
    nothing_is_held(cx, &header);
}

#[gpui::test(iterations = 16)]
fn the_window_closes_after_a_clone_whose_dialog_was_cancelled(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("clone_dialog_close");
    let header = Header::new(cx);
    cancel_a_waiting_clone(cx, &header, &sandbox.path(&["copy"]), &silent);
    let closed = Rc::new(std::cell::Cell::new(false));
    let guard = cx.new(|cx| CloseGuard::new(header.operations.clone(), None, cx));
    let now = closed.clone();
    let may = cx.update(|cx| CloseGuard::request_close(&guard, Box::new(move |_| now.set(true)), cx));
    header.settle(cx);
    assert!(may || closed.get(), "the window never closes");
}

#[gpui::test]
fn closing_the_window_cancels_a_clone_and_then_closes(cx: &mut TestAppContext) {
    let (_server, silent) = silent_server();
    let sandbox = Sandbox::new("clone_window_close");
    let header = Header::new(cx);
    clone_until(cx, &header, &silent, &sandbox.path(&["copy"]), |cx| cloning(cx, &header).is_some());
    let closed = Rc::new(std::cell::Cell::new(false));
    let guard = cx.new(|cx| CloseGuard::new(header.operations.clone(), None, cx));
    let now = closed.clone();
    assert!(!cx.update(|cx| CloseGuard::request_close(&guard, Box::new(move |_| now.set(true)), cx)));
    header.settle(cx);
    assert!(closed.get(), "the window never closes");
    assert!(!header.operations.read_with(cx, |operations, _| operations.is_writing()));
}

#[gpui::test(iterations = 16)]
fn a_clone_that_finishes_after_its_dialog_was_cancelled_is_said_and_not_opened(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("clone_dialog_finished");
    let (origin, _) = published(&sandbox, "cloneme");
    let copy = sandbox.path(&["copy"]);
    let header = Header::new(cx);
    // (the clone runs whole in one task: the folder is there once it has)
    clone_until(cx, &header, &text_of(&origin), &copy, |_| copy.join(".git").exists());
    cancel_the_dialog(cx, &header);
    header.settle(cx);
    let notice = header.notice(cx).unwrap_or_default();
    assert!(notice.starts_with("Repository cloned to "), "{notice}");
    assert!(notice.ends_with("copy. It was not opened."), "{notice}");
    assert!(!header.controller.read_with(cx, |controller, _| controller.has_session()));
    nothing_is_held(cx, &header);
}

#[gpui::test(iterations = 16)]
fn a_clone_that_fails_after_its_dialog_was_cancelled_says_so_in_the_status_row(cx: &mut TestAppContext) {
    let (asked, url) = answering_server("500 Internal Server Error");
    let sandbox = Sandbox::new("clone_dialog_failed");
    let header = Header::new(cx);
    clone_until(cx, &header, &url, &sandbox.path(&["copy"]), |_| asked.load(Ordering::SeqCst));
    cancel_the_dialog(cx, &header);
    header.settle(cx);
    assert!(header.has_error(cx), "notice: {:?}", header.notice(cx));
    nothing_is_held(cx, &header);
}

#[gpui::test(iterations = 16)]
fn a_sign_in_is_not_asked_for_a_clone_whose_dialog_was_cancelled(cx: &mut TestAppContext) {
    let (asked, url) = answering_server("401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"");
    let sandbox = Sandbox::new("clone_dialog_question");
    let header = Header::new(cx);
    clone_until(cx, &header, &url, &sandbox.path(&["copy"]), |_| asked.load(Ordering::SeqCst));
    cancel_the_dialog(cx, &header);
    header.settle(cx);
    assert!(header.current_dialog(cx).is_none(), "a question opened over nothing");
    assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"));
    nothing_is_held(cx, &header);
}

#[gpui::test]
fn initialize_creates_a_repository_or_opens_an_existing_one(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("init");
    let folder = sandbox.path(&["fresh"]);
    std::fs::create_dir_all(&folder).unwrap();
    let header = Header::new(cx);
    header.files.folders.borrow_mut().push_back(Some(text_of(&folder)));
    assert!(header.execute(cx, ids::INITIALIZE));
    header.settle(cx);
    header.wait_for_checkout(cx, &folder);
    assert!(folder.join(".git").is_dir());
    assert_eq!(header.notice(cx).as_deref(), Some("Repository initialized"));
    assert_eq!(cli(&folder, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(cli(&folder, &["status", "--porcelain"]), "");
}

/// Where the system cannot show a folder dialog, "Add existing…" and "Initialize…" ask for the path, take what the
/// folder dialog could have given (a folder that exists) and then do what they do with a picked one.
#[gpui::test]
fn without_a_folder_dialog_the_path_is_typed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("folder_path");
    let folder = sandbox.path(&["fresh"]);
    std::fs::create_dir_all(&folder).unwrap();
    let header = Header::new(cx);
    header.files.unavailable.set(true);

    for (command, title, opened) in [
        (ids::INITIALIZE, "Initialize a repository", "Repository initialized"),
        (ids::ADD_EXISTING, "Add existing repository", ""),
    ] {
        assert!(header.execute(cx, command));
        let dialog = header.dialog::<FolderPathDialog>(cx);
        assert_eq!(dialog.read_with(cx, |dialog, _| dialog.dialog().title.to_string()), title);
        let field = dialog.read_with(cx, |dialog, _| dialog.path);
        let any = header.current_dialog(cx).unwrap();
        for (path, refused) in [
            ("fresh", "Enter the folder's full path."),
            (&text_of(&sandbox.path(&["missing"])), "There is no folder at this path."),
        ] {
            dialog.update(cx, |dialog, cx| {
                dialog.form_mut().set_text(field, path);
                cx.notify();
            });
            cx.update(|cx| any.accept(cx));
            let said =
                pump(cx, |cx| dialog.read_with(cx, |dialog, _| dialog.dialog().error.as_deref() == Some(refused)));
            assert!(said, "{path}: {refused}");
        }
        dialog.update(cx, |dialog, _| {
            dialog.form_mut().set_text(field, text_of(&folder));
        });
        cx.update(|cx| any.accept(cx));
        header.wait_for_checkout(cx, &folder);
        header.settle(cx);
        if !opened.is_empty() {
            assert_eq!(header.notice(cx).as_deref(), Some(opened));
        }
        assert!(folder.join(".git").is_dir());
    }
}

#[gpui::test]
fn removing_the_open_repository_closes_it_and_forgets_what_was_saved_for_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("remove");
    let (_, clone) = published(&sandbox, "remove");
    let header = Header::opened(cx, &clone);
    let common = header
        .controller
        .read_with(cx, |c, _| c.session().unwrap().location.common_directory.to_string_lossy().into_owned());
    assert!(pump(cx, |cx| header.settings.read_with(cx, |s, _| s.current().recent.len() == 1)));
    header.settings.update(cx, |settings, cx| {
        settings.update_in(cx, |settings| {
            settings.remote_authentications.push(SavedRemoteAuthentication {
                common_directory: common.clone(),
                remote: "origin".into(),
                authentication: GitAuthentication {
                    kind: GitAuthenticationKind::HttpsGcm,
                    client_path: None,
                    key_path: None,
                },
            });
        })
    });
    let removed = Rc::new(RefCell::new(None::<String>));
    let _subscription = {
        let removed = removed.clone();
        cx.update(|cx| {
            cx.subscribe(&header.title, move |_, event: &sgd_workspace::shell::TitleBarEvent, _| {
                let sgd_workspace::shell::TitleBarEvent::RepositoryRemoved(directory) = event;
                *removed.borrow_mut() = Some(directory.clone());
            })
        })
    };

    assert!(header.execute(cx, ids::REMOVE_REPOSITORY));
    let confirm = header.dialog::<ConfirmationDialog>(cx);
    assert!(confirm.read_with(cx, |d, _| d.dialog().destructive));
    assert_eq!(name_of(Path::new(confirm.read_with(cx, |d, _| d.target.clone()).unwrap().as_ref())), "remove");
    header.accept(cx, &confirm);
    header.settle(cx);
    assert!(!header.controller.read_with(cx, |c, _| c.has_session()));
    assert!(header.shell.read_with(cx, |shell, cx| shell.show_welcome(cx)));
    assert!(header.settings.read_with(cx, |s, _| s.current().recent.is_empty()));
    assert!(header.settings.read_with(cx, |s, _| s.current().remote_authentications.is_empty()));
    assert!(PathKeys::same(removed.borrow().as_deref(), Some(&common)));
    assert!(header.notice(cx).unwrap_or_default().starts_with("Removed remove"));
    assert!(clone.is_dir());
}

#[gpui::test]
fn a_new_repository_shows_pending_never_add_remote_and_worktree_switches_keep_the_verb(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("flicker");
    let (_, clone) = published(&sandbox, "flicker");
    let linked = sibling(&clone, "flicker-linked");
    cli(&clone, &["worktree", "add", "--quiet", "-b", "side", &text_of(&linked)]);
    commit(&sandbox, &clone, "x.txt", "x", "Ahead");
    let header = Header::new(cx);
    let verbs = Rc::new(RefCell::new(Vec::<SyncVerb>::new()));
    let _subscription = {
        let verbs = verbs.clone();
        cx.update(|cx| {
            cx.observe(&header.title, move |title, cx| {
                let verb = title.read(cx).sync().verb();
                if verbs.borrow().last() != Some(&verb) {
                    verbs.borrow_mut().push(verb);
                }
            })
        })
    };
    header.open(cx, &clone);
    assert!(!verbs.borrow().contains(&SyncVerb::Configure), "{:?}", verbs.borrow());
    assert_eq!(verbs.borrow().last(), Some(&SyncVerb::Push));
    let mark = verbs.borrow().len();
    header.open(cx, &linked);
    // side has no upstream: Publish at once, from the cached remotes.
    assert_eq!(verbs.borrow()[mark..], [SyncVerb::Publish]);
}

// ---------------------------------------------------------------------------------------------- FetchRemoteTests

fn status_with(upstream: Option<&str>) -> sgd_core::RepositoryStatus {
    sgd_core::RepositoryStatus {
        head: Some("0123456789012345678901234567890123456789".into()),
        branch: Some("main".into()),
        upstream: upstream.map(String::from),
        ..sgd_core::RepositoryStatus::default()
    }
}

/// "Fetch" runs one plain `git fetch`, which contacts the branch's remote, not every remote (QA D13): the command's
/// description and the sync tooltip name the remote Git actually contacts, checked against `git fetch --dry-run -v`.
#[test]
fn the_fetch_text_names_the_remote_git_contacts() {
    let sandbox = Sandbox::new("fetch-remote");
    let main = init(&sandbox, "fetch-remote");
    let bare = |name: &str| {
        let path = sandbox.path(&[&format!("{name}.git")]);
        run(&sandbox.root, &["clone", "--quiet", "--bare", &text_of(&main), &text_of(&path)]);
        path
    };
    let origin = bare("origin");
    let slow = bare("slow");
    run(&main, &["remote", "add", "origin", &text_of(&origin)]);
    run(&main, &["remote", "add", "slow", &text_of(&slow)]);
    run(&main, &["fetch", "--quiet", "--all"]);
    let both = vec!["origin".to_string(), "slow".to_string()];

    let check = |status: &sgd_core::RepositoryStatus, remotes: &[String], expected: &str, url: &Path| {
        // `git fetch --dry-run -v` reports on stderr; the helper returns stdout only, so run it directly.
        let output = std::process::Command::new(common::git_executable())
            .current_dir(&main)
            .args(["fetch", "--dry-run", "-v"])
            .env("LC_ALL", "C")
            .output()
            .expect("start git");
        assert!(output.status.success());
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        let contacted: Vec<String> =
            error.lines().filter_map(|line| line.strip_prefix("From ")).map(|rest| rest.trim().to_string()).collect();
        assert_eq!(contacted.len(), 1, "{error}");
        // Git shows the URL without its ".git" suffix.
        let key =
            |path: &str| path.trim_end_matches(['\\', '/']).trim_end_matches(".git").replace('\\', "/").to_lowercase();
        assert_eq!(name_of(Path::new(&key(&contacted[0]))), name_of(Path::new(&key(&text_of(url)))));
        assert_eq!(SyncRules::fetch_remote(status, remotes).as_deref(), Some(expected));
        assert_eq!(
            SyncRules::compute(Some(status), true, Some(remotes)).fetch_description,
            format!("Fetch from {expected}")
        );
    };

    // Tracking origin/main, as in QA's repository: "Fetch from origin", and Git contacts origin only.
    run(&main, &["branch", "--quiet", "--set-upstream-to=origin/main"]);
    check(&status_with(Some("origin/main")), &both, "origin", &origin);
    // Tracking slow/main: the branch's remote.
    run(&main, &["branch", "--quiet", "--set-upstream-to=slow/main"]);
    check(&status_with(Some("slow/main")), &both, "slow", &slow);
    // No upstream: origin.
    run(&main, &["branch", "--quiet", "--unset-upstream"]);
    check(&status_with(None), &both, "origin", &origin);
    // No upstream and a single remote that is not origin: that remote.
    run(&main, &["remote", "remove", "origin"]);
    check(&status_with(None), &["slow".to_string()], "slow", &slow);
}

#[test]
fn the_description_before_the_remotes_are_known_promises_no_more_than_one_fetch() {
    let pending = SyncRules::compute(Some(&status_with(Some("origin/main"))), true, None);
    assert_eq!(pending.fetch_description, SyncRules::FETCH_DEFAULT);
    assert!(!SyncRules::FETCH_DEFAULT.contains("every"));
    let remotes = vec!["upstream".to_string(), "upstream/team".to_string()];
    assert_eq!(
        SyncRules::fetch_remote(&status_with(Some("upstream/team/feature")), &remotes).as_deref(),
        Some("upstream/team")
    );
    let two = vec!["one".to_string(), "two".to_string()];
    assert_eq!(SyncRules::fetch_remote(&status_with(None), &two), None);
    let bare_status = sgd_core::RepositoryStatus {
        head: Some("0123456789012345678901234567890123456789".into()),
        ..sgd_core::RepositoryStatus::default()
    };
    let bare = SyncRules::compute(Some(&bare_status), false, Some(&["origin".to_string(), "slow".to_string()]));
    assert_eq!(bare.verb, SyncVerb::Fetch);
    assert!(bare.tooltip.starts_with("Fetch from origin"));
}

// ---------------------------------------------------------------------------------------------- InstantDialogTests

#[gpui::test]
fn new_branch_opens_before_the_branches_are_read_and_validation_follows_the_fresh_list(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-branch");
    let main = init(&sandbox, "instant-branch");
    let header = Header::opened(cx, &main);
    // A branch made outside the app after the cached list was read.
    cli(&main, &["branch", "made-outside"]);

    assert!(header.execute(cx, ids::NEW_BRANCH));
    let dialog = header.shown_at_once::<NewBranchDialog>(cx);
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_loading()));
    assert!(dialog.read_with(cx, |d, _| d.dialog().loading_text().is_none()));

    // While the read runs, validation uses the cached names: "main" is taken, "made-outside" is not known yet.
    let name = dialog.read_with(cx, |d, _| d.name);
    header.set_text(cx, &dialog, name, "main");
    assert!(!dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    header.set_text(cx, &dialog, name, "made-outside");
    assert!(dialog.read_with(cx, |d, cx| d.can_accept(cx)));

    // The fresh list arrives behind the dialog and the field is checked again.
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| !d.dialog().is_loading())));
    assert!(!dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    assert_eq!(
        dialog.read_with(cx, |d, _| d.form().field(name).shown_error()).as_deref(),
        Some("A branch named made-outside already exists.")
    );
    assert!(dialog.read_with(cx, |d, _| d.dialog().loading_text().is_none()));

    header.set_text(cx, &dialog, name, "topic");
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "topic");
}

#[gpui::test]
fn confirming_a_new_branch_before_the_read_ends_goes_ahead_and_git_rejects_a_real_conflict(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-early");
    let main = init(&sandbox, "instant-early");
    let header = Header::opened(cx, &main);
    cli(&main, &["branch", "made-outside"]);

    assert!(header.execute(cx, ids::NEW_BRANCH));
    let dialog = header.shown_at_once::<NewBranchDialog>(cx);
    let name = dialog.read_with(cx, |d, _| d.name);
    header.set_text(cx, &dialog, name, "made-outside");
    // Accepted at once: the dialog does not wait for the read.
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_closed()));
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    assert!(header.error_details(cx).contains("already exists"), "{}", header.error_details(cx));
}

#[gpui::test]
fn new_worktree_opens_at_once_and_branches_and_remote_start_points_arrive_behind_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-wt");
    let (_, clone) = published(&sandbox, "instant-wt");
    let header = Header::opened(cx, &clone);
    cli(&clone, &["branch", "made-outside"]);

    assert!(header.execute(cx, ids::NEW_WORKTREE));
    let dialog = header.shown_at_once::<NewWorktreeDialog>(cx);
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_loading()));
    let branch = dialog.read_with(cx, |d, _| d.branch);
    header.set_text(cx, &dialog, branch, "made-outside");
    assert!(dialog.read_with(cx, |d, _| d.existing()).is_none());
    assert_eq!(dialog.read_with(cx, |d, _| d.dialog().primary_text.to_string()), "Create worktree");

    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| !d.dialog().is_loading())));
    assert_eq!(dialog.read_with(cx, |d, _| d.existing()).map(|b| b.name), Some("made-outside".to_string()));
    let start_point = dialog.read_with(cx, |d, _| d.start_point);
    assert!(!dialog.read_with(cx, |d, _| d.form().field(start_point).enabled));
    let items: Vec<String> = dialog.read_with(cx, |d, _| match d.form().field(start_point).kind() {
        sgd_workspace::dialogs::FieldKind::Choice(choice) => choice.items().iter().map(|i| i.key.to_string()).collect(),
        _ => Vec::new(),
    });
    assert!(items.iter().any(|item| item == "origin/main"), "{items:?}");
    assert_eq!(dialog.read_with(cx, |d, _| d.start_point_text()).as_deref(), Some("main"));

    header.cancel(cx, &dialog);
    header.settle(cx);
}

#[gpui::test]
fn delete_worktree_confirms_at_once_and_its_check_refuses_a_dirty_worktree_inside_the_dialog(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-dirty");
    let main = init(&sandbox, "instant-dirty");
    let linked = sibling(&main, "instant-dirty-linked");
    cli(&main, &["worktree", "add", "--quiet", "-b", "side", &text_of(&linked)]);
    std::fs::write(linked.join("notes.txt"), "work in progress").unwrap();
    let header = Header::opened(cx, &main);
    let row = header.worktree_row(cx, &linked);

    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let dialog = header.shown_at_once::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_loading()));
    assert!(!dialog.read_with(cx, |d, _| d.is_checked()));
    assert_eq!(
        name_of(Path::new(dialog.read_with(cx, |d, _| d.target.clone()).unwrap().as_ref())),
        "instant-dirty-linked"
    );
    assert_eq!(dialog.read_with(cx, |d, _| d.dialog().default_button()), sgd_workspace::dialogs::DialogDefault::Cancel);

    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.is_checked())));
    assert_eq!(
        dialog.read_with(cx, |d, _| d.dialog().error.clone()).as_deref(),
        Some(
            "instant-dirty-linked has uncommitted changes. Only a clean worktree is deleted: commit, stash or discard \
             the 1 changed file first."
        )
    );
    assert!(!dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    assert!(!dialog.read_with(cx, |d, _| d.dialog().is_closed()));
    header.cancel(cx, &dialog);
    header.settle(cx);
    assert!(linked.is_dir());
}

/// A removal of the built-in engine that stopped after it deleted committed files leaves a worktree that shows those
/// files as changes. The dialog must not take them for the person's: it passes, and "Delete" finishes the removal.
#[gpui::test]
fn deleting_a_worktree_whose_removal_stopped_halfway_is_offered_and_finishes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("halfway");
    let main = init(&sandbox, "halfway");
    let linked = sibling(&main, "halfway-linked");
    cli(&main, &["worktree", "add", "--quiet", "-b", "side", &text_of(&linked)]);
    let git = sgd_core::Git::native(Vec::new());
    let location = git.open(&main).unwrap();
    let tree = git
        .worktrees(&location)
        .unwrap()
        .into_iter()
        .find(|tree| name_of(&tree.path) == "halfway-linked")
        .expect("the worktree");
    // the first removal stops right after the committed files went
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:files-gone").then_some(false))));
    let stopped = git.remove_worktree_with(&location, &tree, 0);
    sgd_core::native_write::set_failpoint(None);
    let error = stopped.expect_err("the removal stops");
    assert!(format!("{error:#}").contains("Delete the worktree again to finish"), "{error:#}");
    assert!(linked.is_dir() && !linked.join("README.md").exists(), "the committed files are gone");

    let header = Header::with_git(cx, git.clone());
    header.open(cx, &main);
    let row = header.worktree_row(cx, &linked);
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let dialog = header.shown_at_once::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.is_checked())));
    assert_eq!(dialog.read_with(cx, |d, _| d.dialog().error.clone()), None);
    assert!(dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    header.settle(cx);
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_closed()));
    assert!(!linked.exists(), "the removal was finished");
}

/// F3: a removal that stopped after the folder was gone leaves the registration (the worktree reads as prunable). The
/// Delete dialog, asked from the row it was opened on, does not call it "no longer a worktree Git can delete": it
/// passes, and "Delete" finishes the removal.
#[gpui::test]
fn deleting_a_worktree_whose_removal_stopped_after_its_folder_went_is_offered_and_finishes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("folder_gone");
    let main = init(&sandbox, "folder_gone");
    let linked = sibling(&main, "folder_gone-linked");
    cli(&main, &["worktree", "add", "--quiet", "-b", "side", &text_of(&linked)]);
    let git = sgd_core::Git::native(Vec::new());
    let location = git.open(&main).unwrap();
    let tree = git
        .worktrees(&location)
        .unwrap()
        .into_iter()
        .find(|tree| name_of(&tree.path) == "folder_gone-linked")
        .expect("the worktree");
    // the window is open on the worktree list as it was; the stop happens behind its back
    let header = Header::with_git(cx, git.clone());
    header.open(cx, &main);
    let row = header.worktree_row(cx, &linked);
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:folder-gone").then_some(false))));
    let stopped = git.remove_worktree_with(&location, &tree, 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(stopped.is_err());
    assert!(!linked.exists(), "the folder is gone");

    // the dialog is opened from the row read before the stop: the worktree is not prunable there
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let dialog = header.shown_at_once::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.is_checked())));
    assert_eq!(dialog.read_with(cx, |d, _| d.dialog().error.clone()), None);
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    header.settle(cx);
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_closed()));
    let remaining = git.worktrees(&git.open(&main).unwrap()).unwrap();
    assert!(remaining.iter().all(|tree| name_of(&tree.path) != "folder_gone-linked"), "{remaining:?}");
}

/// F3, the fresh row: the rows are read after a stop at `folder-gone`. The Missing row has Delete (its tooltip says why),
/// and Delete finishes the removal. A Missing row that no removal of ours left has none.
#[gpui::test]
fn a_missing_row_left_by_a_stopped_removal_has_delete_and_another_missing_row_does_not(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("missing_rows");
    let main = init(&sandbox, "missing_rows");
    let stopped = sibling(&main, "missing_rows-stopped");
    let lost = sibling(&main, "missing_rows-lost");
    cli(&main, &["worktree", "add", "--quiet", "-b", "one", &text_of(&stopped)]);
    cli(&main, &["worktree", "add", "--quiet", "-b", "two", &text_of(&lost)]);
    let git = sgd_core::Git::native(Vec::new());
    let location = git.open(&main).unwrap();
    let tree = git
        .worktrees(&location)
        .unwrap()
        .into_iter()
        .find(|tree| name_of(&tree.path) == "missing_rows-stopped")
        .expect("the worktree");
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:folder-gone").then_some(false))));
    let result = git.remove_worktree_with(&location, &tree, 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(result.is_err());
    // the other one was deleted by hand
    std::fs::remove_dir_all(&lost).unwrap();

    let header = Header::with_git(cx, git.clone());
    header.open(cx, &main);
    let rows = git.worktrees(&git.open(&main).unwrap()).unwrap();
    let stopped_tree = rows.iter().find(|tree| name_of(&tree.path) == "missing_rows-stopped").unwrap();
    let lost_tree = rows.iter().find(|tree| name_of(&tree.path) == "missing_rows-lost").unwrap();
    assert!(stopped_tree.is_prunable && stopped_tree.removal_pending, "{stopped_tree:?}");
    assert!(lost_tree.is_prunable && !lost_tree.removal_pending, "{lost_tree:?}");
    assert!(sgd_workspace::header::WorktreeRules::can_delete(stopped_tree));
    assert!(!sgd_workspace::header::WorktreeRules::can_delete(lost_tree));
    let item = sgd_workspace::selectors::WorktreeItem::new(stopped_tree.clone(), false);
    assert_eq!(item.item.tooltip.as_deref(), Some("A removal of this worktree stopped partway; Delete finishes it."));

    let row = header.worktree_row(cx, &stopped);
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let dialog = header.shown_at_once::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.is_checked())));
    assert_eq!(dialog.read_with(cx, |d, _| d.dialog().error.clone()), None);
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    header.settle(cx);
    let remaining = git.worktrees(&git.open(&main).unwrap()).unwrap();
    assert!(remaining.iter().all(|tree| name_of(&tree.path) != "missing_rows-stopped"), "{remaining:?}");
    assert!(remaining.iter().any(|tree| name_of(&tree.path) == "missing_rows-lost"));
}

/// The folder of a worktree was moved behind the app's back, or by a move that was stopped halfway: its row is Missing, and
/// "Move…" there asks where it is now, takes no other folder, and puts the row right with what was staged in it.
#[gpui::test]
fn a_missing_worktree_is_found_again_with_move(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("missing_moved");
    let main = init(&sandbox, "missing_moved");
    let (old, other) = (sibling(&main, "missing_moved-one"), sibling(&main, "missing_moved-other"));
    cli(&main, &["worktree", "add", "--quiet", "-b", "one", &text_of(&old)]);
    cli(&main, &["worktree", "add", "--quiet", "-b", "two", &text_of(&other)]);
    std::fs::write(old.join("staged.txt"), "x\n").unwrap();
    cli(&old, &["add", "staged.txt"]);
    let now = sibling(&main, "missing_moved-now");
    std::fs::rename(&old, &now).unwrap();

    let git = sgd_core::Git::native(Vec::new());
    let header = Header::with_git(cx, git.clone());
    header.open(cx, &main);
    let row = header.worktree_row(cx, &old);
    assert!(row.tree.is_prunable && row.item.has_actions(), "{row:?}");
    assert!(header.row_action(cx, ids::MOVE_WORKTREE, RowTarget::Worktree(row)));
    let dialog = header.dialog::<MoveWorktreeDialog>(cx);
    let (target, shown) = dialog.read_with(cx, |d, _| (d.target, d.dialog().subtitle.clone().unwrap_or_default()));
    assert!(shown.starts_with("Not found: ") && shown.contains("missing_moved-one"), "{shown}");
    for wrong in [&other, &sibling(&main, "missing_moved-new"), &main] {
        header.set_text(cx, &dialog, target, &text_of(wrong));
        header.accept(cx, &dialog);
        let error = dialog.read_with(cx, |d, _| d.dialog().error.clone()).expect("another folder was taken");
        assert!(error.contains("Choose the folder where it is now"), "{error}");
    }
    header.set_text(cx, &dialog, target, &text_of(&now));
    header.accept(cx, &dialog);
    header.settle(cx);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    let notice = header.notice(cx).unwrap_or_default();
    assert!(notice.starts_with("Worktree missing_moved-one is now at "), "{notice}");
    let row = header.worktree_row(cx, &now);
    assert!(!row.tree.is_prunable, "{row:?}");
    assert!(cli(&main, &["worktree", "list", "--porcelain"]).contains("missing_moved-now"));
    assert!(!cli(&main, &["worktree", "list", "--porcelain"]).contains("prunable"));
    assert!(cli(&now, &["status", "--porcelain"]).contains("A  staged.txt"));
}

/// Records the folders it is asked to open.
#[derive(Default)]
struct OpenedFolders(std::sync::Mutex<Vec<String>>);

impl ShellLauncher for OpenedFolders {
    fn open_folder(&self, path: &str) -> Result<(), ShellLaunchError> {
        self.0.lock().unwrap().push(path.to_string());
        Ok(())
    }
    fn reveal_file(&self, _: &str) -> Result<(), ShellLaunchError> {
        unreachable!("only folders are opened here")
    }
    fn open_terminal(&self, _: &str) -> Result<(), ShellLaunchError> {
        unreachable!("only folders are opened here")
    }
    fn open_file(&self, _: &str) -> Result<(), ShellLaunchError> {
        unreachable!("only folders are opened here")
    }
    fn open_uri(&self, _: &str) -> Result<(), ShellLaunchError> {
        unreachable!("only folders are opened here")
    }
}

/// What removals left in the Git folder: the finished one gets no row, the other one a row that only opens its folder.
#[gpui::test]
fn a_folder_that_a_removal_did_not_finish_is_named_and_only_opened(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("leftovers");
    let main = init(&sandbox, "leftovers");
    let unproven = main.join(".git").join("sgd-half-made-0123456789abcdef");
    let finished = main.join(".git").join("sgd-gone-worktree-0123456789abcdef");
    std::fs::create_dir_all(&unproven).unwrap();
    std::fs::create_dir_all(&finished).unwrap();
    std::fs::write(unproven.join("work.txt"), "mine\n").unwrap();

    let header = Header::opened(cx, &main);
    let opened = Arc::new(OpenedFolders::default());
    let actions = header.title.read_with(cx, |title, _| title.actions().cloned()).expect("attached");
    actions.update(cx, |actions, cx| actions.set_launcher(opened.clone(), cx));
    let rows = header.worktree_rows(cx);
    assert_eq!(rows.len(), 2, "the checkout and the folder that may hold work");
    let row = header.worktree_row(cx, &unproven);
    assert_eq!(row.item.tags, ["Left behind"]);
    assert!(!row.item.is_enabled);
    let tooltip = row.item.tooltip.clone().unwrap();
    assert!(tooltip.ends_with("Look into it, then delete it yourself."), "{tooltip}");
    let commands: Vec<&str> = row.item.actions.iter().map(|action| action.command.as_ref()).collect();
    assert_eq!(commands, [ids::OPEN_LEFT_FOLDER]);
    assert!(!header.row_action(cx, ids::REMOVE_LEFT_WORKTREE, RowTarget::Worktree(row.clone())));
    assert!(header.row_action(cx, ids::OPEN_LEFT_FOLDER, RowTarget::Worktree(row)));
    header.settle(cx);
    let opened = opened.0.lock().unwrap().clone();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(name_of(Path::new(&opened[0])), "sgd-half-made-0123456789abcdef");
    assert!(unproven.join("work.txt").exists());
}

/// The engine refuses to delete what an earlier removal may not have finished, and the dialog's answer keeps its words.
/// (No row offers it: the item is made as if the registration had become such a folder while the list was open.)
#[gpui::test]
fn removing_what_may_hold_work_is_refused_in_the_engines_words(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("unproven-refused");
    let main = init(&sandbox, "unproven-refused");
    let name = "sgd-half-made-0123456789abcdef";
    let folder = main.join(".git").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("work.txt"), "mine\n").unwrap();
    let (header, git) = Header::opened_with(cx, &main);
    let common = git.open(&main).unwrap().common_directory;
    let half = HalfMadeWorktree {
        kind: HalfMadeKind::Worktree,
        id: name.to_string(),
        folder: Some(folder.clone()),
        branch: None,
        is_abandoned: true,
    };
    let item = Arc::new(WorktreeItem::unfinished(half, None, &common));
    assert!(header.row_action(cx, ids::REMOVE_LEFT_WORKTREE, RowTarget::Worktree(item)));
    let dialog = header.shown_at_once::<RemoveLeftDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.files().is_some())), "the files were not read");
    header.accept(cx, &dialog);
    header.settle(cx);
    let said = header.error_details(cx);
    assert!(said.ends_with("Look into it, then delete it yourself. Nothing was changed."), "{said}");
    assert!(folder.join("work.txt").exists());
}

// ---------------------------------------------------------------------------------------------- a busy repository

/// What a status says when a program changes the index while it is read.
const RACE: &str = "the index changed while it was read";

/// Refreshes and waits.
fn refreshed(cx: &mut TestAppContext, header: &Header) {
    header.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    header.settle(cx);
}

/// The changed paths and the branches that are shown.
fn shown(cx: &mut TestAppContext, header: &Header) -> (Vec<String>, Vec<String>) {
    let changed = header.controller.read_with(cx, |controller, _| {
        let session = controller.session().expect("open");
        session.status.changes.iter().map(|change| change.path.to_string()).collect()
    });
    let branches = header.title.read_with(cx, |title, _| title.branches().iter().map(|b| b.name.clone()).collect());
    (changed, branches)
}

#[gpui::test]
fn a_busy_refresh_keeps_the_lists_until_one_succeeds(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("busy-refresh");
    let main = init(&sandbox, "busy-refresh");
    cli(&main, &["branch", "gone"]);
    std::fs::write(main.join("first.txt"), "1\n").unwrap();
    let header = Header::opened(cx, &main);
    let before = shown(cx, &header);
    assert_eq!(before, (vec!["first.txt".to_string()], vec!["gone".to_string(), "main".to_string()]));

    cli(&main, &["branch", "--quiet", "-D", "gone"]);
    std::fs::write(main.join("later.txt"), "2\n").unwrap();
    // two refreshes in a row find the repository busy: each reads once
    header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[RACE, RACE]));
    for left in [1, 0] {
        refreshed(cx, &header);
        assert_eq!(header.controller.read_with(cx, |controller, _| controller.busy_reads_left()), left);
        assert_eq!(shown(cx, &header), before);
        assert!(header.error_details(cx).contains(RACE), "{}", header.error_details(cx));
        let said = header.operations.read_with(cx, |o, _| (o.error().map(|e| e.summary.clone()), o.error_is_quiet()));
        assert_eq!(said, (Some("Another program is using this repository. Reading again shortly.".to_string()), true));
    }

    refreshed(cx, &header);
    let (changed, branches) = shown(cx, &header);
    assert_eq!(changed, ["first.txt", "later.txt"]);
    assert_eq!(branches, ["main"], "the removed branch goes");
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
}

/// Advances the clock and lets what it started finish.
fn later(cx: &mut TestAppContext, header: &Header, seconds: u64) {
    header.clock.advance(Duration::from_secs(seconds));
    header.settle(cx);
}

/// `HEAD` says `topic` for the packed branch `Topic`: the core refuses a commit until HEAD has the stored name, so the
/// current entry of the branch list keeps its switch, and only that one.
#[gpui::test]
fn a_current_branch_that_head_spells_otherwise_can_be_switched_to(cx: &mut TestAppContext) {
    if !common::on_a_disk_that_ignores_capitals("a_current_branch_that_head_spells_otherwise_can_be_switched_to") {
        return;
    }
    let sandbox = Sandbox::new("spelled");
    let main = init(&sandbox, "spelled");
    cli(&main, &["switch", "--quiet", "-c", "Topic"]);
    commit(&sandbox, &main, "topic.txt", "topic\n", "On Topic");
    cli(&main, &["pack-refs", "--all", "--prune"]);
    std::fs::write(main.join(".git").join("HEAD"), "ref: refs/heads/topic\n").unwrap();
    std::fs::write(main.join("staged.txt"), "staged\n").unwrap();
    cli(&main, &["add", "staged.txt"]);
    let header = Header::opened(cx, &main);
    // (Git itself cannot resolve the HEAD written above: the branch is named by its stored name)
    let at = || cli(&main, &["rev-parse", "refs/heads/Topic"]);
    let tip = at();
    let composer = header.shell.read_with(cx, |shell, _| shell.composer().clone());
    composer.update(cx, |composer, cx| composer.set_message("Under the stored name", cx));
    header.settle(cx);

    assert!(header.execute(cx, changes_commands::COMMIT));
    header.settle(cx);
    assert!(header.error_details(cx).contains("switch to 'Topic' first"), "{}", header.error_details(cx));
    assert_eq!(at(), tip);
    cx.update_entity(&header.operations, |operations, cx| operations.dismiss_error(cx));

    let row = header.branch_row(cx, "Topic");
    assert!(row.item.is_current && row.head_spells_it_otherwise);
    assert_eq!(row.item.tags, ["Current"]);
    assert!(row.item.actions.is_empty());
    assert_eq!(header.branch_rows(cx).len(), 2);
    let selector = header.title.read_with(cx, |title, _| title.branch_selector().clone());
    cx.update(|cx| SelectorViewModel::accept(&selector, Some(row), cx));
    header.settle(cx);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_eq!(std::fs::read_to_string(main.join(".git").join("HEAD")).unwrap(), "ref: refs/heads/Topic\n");
    let row = header.branch_row(cx, "Topic");
    assert!(row.item.is_current && !row.head_spells_it_otherwise);

    assert!(header.execute(cx, changes_commands::COMMIT));
    header.settle(cx);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_ne!(at(), tip);
}

/// Only a read that the person asks for waits anew for a held file: not the readings that the app plans itself.
#[gpui::test]
fn only_f5_waits_anew_for_a_held_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("asked-anew");
    let main = init(&sandbox, "asked-anew");
    let header = Header::opened(cx, &main);
    let asked = |cx: &mut TestAppContext| header.controller.read_with(cx, |c, _| c.asked_anew());
    let before = asked(cx);
    header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[RACE]));
    header.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    header.settle(cx);
    assert_eq!(asked(cx), before + 1);
    later(cx, &header, 2);
    assert_eq!(header.controller.read_with(cx, |c, _| c.busy_reads_left()), 0);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_eq!(asked(cx), before + 1);
}

/// A program that only reads a file changes nothing, so no watcher says that it is free again.
#[gpui::test]
fn a_busy_checkout_is_read_again_without_a_change_or_a_click(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("busy-again");
    let main = init(&sandbox, "busy-again");
    let header = Header::opened(cx, &main);
    let left = |cx: &mut TestAppContext| header.controller.read_with(cx, |c, _| c.busy_reads_left());
    std::fs::write(main.join("later.txt"), "2\n").unwrap();
    header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[RACE; 6]));
    refreshed(cx, &header);
    assert_eq!(left(cx), 5);
    // after 2, 5, 15, then every 30 seconds, and not before
    for (early, rest, remaining) in [(1, 1, 4), (4, 1, 3), (14, 1, 2), (29, 1, 1), (29, 1, 0)] {
        later(cx, &header, early);
        assert_eq!(left(cx), remaining + 1);
        later(cx, &header, rest);
        assert_eq!(left(cx), remaining);
        assert!(shown(cx, &header).0.is_empty());
        assert!(header.error_details(cx).contains(RACE), "{}", header.error_details(cx));
    }
    later(cx, &header, 30);
    assert_eq!(shown(cx, &header).0, ["later.txt"]);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));

    // and the next time the waits begin again
    header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[RACE]));
    std::fs::write(main.join("third.txt"), "3\n").unwrap();
    refreshed(cx, &header);
    later(cx, &header, 2);
    assert_eq!(shown(cx, &header).0, ["later.txt", "third.txt"]);
}

#[gpui::test]
fn busy_lists_of_branches_are_read_again_and_an_inactive_window_waits(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("busy-lists");
    let main = init(&sandbox, "busy-lists");
    let header = Header::opened(cx, &main);
    cli(&main, &["branch", "new"]);
    header.controller.read_with(cx, |controller, _| controller.find_lists_busy_next(1));
    refreshed(cx, &header);
    assert_eq!(shown(cx, &header).1, ["main"]);
    header.shell.update(cx, |shell, cx| shell.window_deactivated(cx));
    later(cx, &header, 60);
    assert_eq!(shown(cx, &header).1, ["main"]);
    header.shell.update(cx, |shell, cx| shell.window_activated(cx));
    // (the activation reads half a second later)
    cx.executor().advance_clock(Duration::from_millis(600));
    header.settle(cx);
    assert_eq!(shown(cx, &header).1, ["main", "new"]);
}

#[gpui::test]
fn closing_or_opening_another_repository_forgets_the_planned_reading(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("busy-left");
    let first = init(&sandbox, "busy-left");
    let second = init(&sandbox, "busy-left-other");
    let header = Header::opened(cx, &first);
    // (one reason is taken by the refresh; the other shows whether anything reads again)
    for closes in [true, false] {
        header.open(cx, &first);
        header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[RACE, RACE]));
        refreshed(cx, &header);
        let left = |cx: &mut TestAppContext| header.controller.read_with(cx, |c, _| c.busy_reads_left());
        assert_eq!(left(cx), 1);
        if closes {
            header.controller.update(cx, |controller, cx| controller.close(cx));
            later(cx, &header, 60);
        } else {
            // (the open takes the second reason itself, and reads once more)
            header.open(cx, &second);
            header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[RACE]));
            later(cx, &header, 60);
        }
        assert_eq!(left(cx), 1, "closes: {closes}");
        // the rest must not meet the next round
        header.controller.update(cx, |controller, cx| controller.open(&second, cx));
        header.settle(cx);
        assert_eq!(left(cx), 0);
    }
}

#[gpui::test]
fn a_busy_branch_list_keeps_its_rows_and_is_read_again(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("busy-rows");
    let main = init(&sandbox, "busy-rows");
    let header = Header::opened(cx, &main);
    let selector = header.title.read_with(cx, |title, _| title.branch_selector().clone());
    let titles = |cx: &mut TestAppContext| {
        selector.read_with(cx, |s, _| s.items().iter().map(|row| row.item.title.clone()).collect::<Vec<_>>())
    };
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    header.settle(cx);
    assert_eq!(titles(cx), ["main"]);
    selector.update(cx, |s, cx| s.closed(cx));

    cli(&main, &["branch", "new"]);
    header.controller.read_with(cx, |controller, _| controller.find_lists_busy_next(1));
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    header.settle(cx);
    assert_eq!(titles(cx), ["main"]);
    later(cx, &header, 2);
    assert!(pump(cx, |cx| titles(cx) == ["main", "new"]), "{:?}", titles(cx));
}

#[gpui::test]
fn busy_remotes_leave_the_sync_button_pending_until_they_are_read(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("busy-remotes");
    let (_origin, main) = published(&sandbox, "busy-remotes");
    let header = Header::new(cx);
    header.controller.read_with(cx, |controller, _| controller.find_remotes_busy_next(1));
    header.controller.update(cx, |controller, cx| controller.open(&main, cx));
    assert!(pump(cx, |cx| header.controller.read_with(cx, |c, _| c.has_session())));
    drain(cx, 150);
    assert!(header.title.read_with(cx, |title, cx| title.remotes(cx).is_none()), "not \"no remotes\"");
    later(cx, &header, 2);
    assert_eq!(header.verb(cx), SyncVerb::Fetch);
}

#[gpui::test]
fn a_first_open_that_stays_busy_says_why(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("busy-open");
    let main = init(&sandbox, "busy-open");
    std::fs::write(main.join("first.txt"), "1\n").unwrap();
    let header = Header::new(cx);
    header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[RACE, RACE]));
    header.controller.update(cx, |controller, cx| controller.open(&main, cx));
    header.settle(cx);
    assert_eq!(header.controller.read_with(cx, |controller, _| controller.busy_reads_left()), 0);
    assert!(header.controller.read_with(cx, |controller, _| controller.session().is_none()));
    assert!(header.error_details(cx).contains(RACE), "{}", header.error_details(cx));
}

/// (The reason is the one for an index that Windows lets another program hold: the engine then tells the branch.)
#[gpui::test]
fn a_first_open_beside_a_held_index_shows_the_branch_and_why(cx: &mut TestAppContext) {
    const HELD: &str = "it holds index in the repository's folder open";
    let sandbox = Sandbox::new("held-open");
    let main = init(&sandbox, "held-open");
    std::fs::write(main.join("first.txt"), "1\n").unwrap();
    let header = Header::new(cx);
    header.controller.read_with(cx, |controller, _| controller.find_busy_next(&[HELD, HELD]));
    header.controller.update(cx, |controller, cx| controller.open(&main, cx));
    header.settle(cx);
    let (branch, changes, refused) = header.controller.read_with(cx, |controller, _| {
        let session = controller.session().expect("open");
        (session.branch_name.clone(), session.status.changes.len(), session.status.refused.clone())
    });
    assert_eq!((branch.as_str(), changes), ("main", 0));
    assert!(refused.as_deref().is_some_and(|reason| reason.contains(HELD)), "{refused:?}");

    later(cx, &header, 2);
    assert_eq!(shown(cx, &header).0, ["first.txt"]);
}

// ---------------------------------------------------------------------------------------------- large files of a push

/// A checkout one commit ahead of its remote, a folder, with a large file in that commit; the large files' server is
/// at `port`.
fn a_push_of_a_large_file(sandbox: &Sandbox, port: u16) -> (PathBuf, PathBuf) {
    let (origin, main) = published(sandbox, "largepush");
    sandbox.write(&main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    cli(&main, &["add", ".gitattributes"]);
    // (no filter is set up, so the pointer is stored as it is written)
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
    commit(sandbox, &main, "big.bin", &pointer, "Big");
    cli(&main, &["config", "lfs.url", &format!("http://127.0.0.1:{port}/r.git/info/lfs")]);
    (origin, main)
}

#[gpui::test]
fn a_push_without_a_large_files_content_says_so(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfs-push-without");
    let (port, _asked) = large_file_server(LargeServer::Lacks);
    let (origin, main) = a_push_of_a_large_file(&sandbox, port);
    cli(&main, &["config", "lfs.allowincompletepush", "true"]);
    let header = Header::opened(cx, &main);
    assert!(header.execute(cx, ids::PUSH));
    header.settle(cx);
    assert_eq!(
        cli(&origin, &["rev-parse", "main"]),
        cli(&main, &["rev-parse", "main"]),
        "{}",
        header.error_details(cx)
    );
    let notice = header.notice(cx).expect("a notice");
    assert!(notice.starts_with("Push completed. "), "{notice}");
    assert!(notice.contains("big.bin") && notice.contains("lfs.allowincompletepush"), "{notice}");
    assert!(notice.ends_with('.'), "{notice}");
}

#[gpui::test]
fn a_rewrite_without_a_large_files_content_says_so(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfs-rewrite-without");
    let (port, _asked) = large_file_server(LargeServer::Lacks);
    let (origin, main) = a_push_of_a_large_file(&sandbox, port);
    cli(&main, &["config", "lfs.allowincompletepush", "true"]);
    // the remote has a commit that the checkout does not: the branch can only be rewritten
    let other = clone_of(&sandbox, &origin, "lfs-rewrite-other");
    commit(&sandbox, &other, "r.txt", "r", "Remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    cli(&main, &["fetch", "--quiet"]);
    let header = Header::opened(cx, &main);
    assert!(header.execute(cx, ids::REWRITE_REMOTE));
    let dialog = header.dialog::<RewriteRemoteDialog>(cx);
    let confirmation = dialog.read_with(cx, |d, _| d.confirmation);
    header.set_text(cx, &dialog, confirmation, "main");
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.rewrite().is_some())));
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(
        cli(&origin, &["rev-parse", "main"]),
        cli(&main, &["rev-parse", "main"]),
        "{}",
        header.error_details(cx)
    );
    let notice = header.notice(cx).expect("a notice");
    assert!(notice.starts_with("Remote branch rewritten. "), "{notice}");
    assert!(notice.contains("big.bin") && notice.contains("lfs.allowincompletepush"), "{notice}");
}

#[gpui::test]
fn an_upload_before_a_push_can_be_cancelled_and_nothing_is_pushed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfs-push-cancel");
    let (port, asked) = large_file_server(LargeServer::UploadStalls);
    let (origin, main) = a_push_of_a_large_file(&sandbox, port);
    let store = main.join(".git").join("lfs").join("objects").join(&LARGE_ID[..2]).join(&LARGE_ID[2..4]);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join(LARGE_ID), LARGE).unwrap();
    let before = cli(&origin, &["rev-parse", "main"]);
    let header = Header::opened(cx, &main);
    let _cancel = large::cancel_once_asked(&header.operations, cx, asked, "Upload");
    assert!(header.execute(cx, ids::PUSH));
    header.settle(cx);
    assert_eq!(cli(&origin, &["rev-parse", "main"]), before);
}

// ---------------------------------------------------------------------------------------------- half-made worktrees

/// The id of a process that has ended.
fn ended_process() -> u32 {
    let mut child = std::process::Command::new(common::git_executable())
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("git starts");
    child.wait().expect("git ends");
    child.id()
}

/// A worktree of `branch` in `folder` as a killed making leaves it: whole but for the index, and marked. `dead`: with
/// the record of a process that has ended, which proves that nobody makes it.
fn half_made(main: &Path, folder: &Path, branch: &str, dead: bool) -> PathBuf {
    cli(main, &["worktree", "add", "--quiet", "-b", branch, &text_of(folder)]);
    let admin = main.join(".git").join("worktrees").join(name_of(folder));
    std::fs::remove_file(admin.join("index")).unwrap();
    std::fs::write(admin.join("locked"), "initializing\n").unwrap();
    if dead {
        use sgd_core::native_write::lock_owner;
        let pid = ended_process();
        let record = format!(
            "sgd-owner 1\nhost {}\npid {pid}\nstart {}\nnonce {}\nfolder {}\nbranch refs/heads/{branch}\n",
            lock_owner::host_name().unwrap(),
            lock_owner::process_start(pid).map_or("-".to_string(), |start| start.to_string()),
            "0123456789abcdef".repeat(2),
            text_of(folder).replace('\\', "/")
        );
        std::fs::write(admin.join("sgd-making"), record).unwrap();
    } else {
        make_old(&admin);
    }
    admin
}

/// Long quiet, `at` and everything in it: what the engine asks where nothing else tells whether a making still runs.
fn make_old(at: &Path) {
    let is_folder = at.symlink_metadata().unwrap().is_dir();
    if is_folder {
        for entry in std::fs::read_dir(at).unwrap().map(Result::unwrap) {
            make_old(&entry.path());
        }
    }
    let mut options = std::fs::File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // FILE_FLAG_BACKUP_SEMANTICS, which opens a folder
        options.write(true).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    options.read(true).write(!is_folder);
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    options.open(at).unwrap().set_modified(long_ago).unwrap();
}

fn open_remove_left(header: &Header, cx: &mut TestAppContext, folder: &Path) -> Entity<RemoveLeftDialog> {
    let row = header.worktree_row(cx, folder);
    assert!(header.row_action(cx, ids::REMOVE_LEFT_WORKTREE, RowTarget::Worktree(row)));
    let dialog = header.shown_at_once::<RemoveLeftDialog>(cx);
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.files().is_some())), "the files were not read");
    dialog
}

#[gpui::test]
fn a_half_made_worktree_offers_only_the_removal_of_what_is_left(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("half");
    let main = init(&sandbox, "half");
    let folder = sibling(&main, "half-made");
    half_made(&main, &folder, "half", true);
    std::fs::write(folder.join("notes.txt"), "mine\n").unwrap();

    let header = Header::opened(cx, &main);
    let row = header.worktree_row(cx, &folder);
    assert_eq!(row.item.tags, ["Unfinished"]);
    assert!(!row.item.is_enabled);
    let actions: Vec<&str> = row.item.actions.iter().map(|action| action.command.as_ref()).collect();
    assert_eq!(actions, [ids::REMOVE_LEFT_WORKTREE]);
    assert_eq!(row.item.actions[0].item_title, "of half-made");

    let dialog = open_remove_left(&header, cx, &folder);
    dialog.read_with(cx, |d, cx| {
        assert!(d.files().unwrap().names().eq(["notes.txt"]));
        assert_eq!(d.lost_text().as_deref(), Some("Lost with it, not complete or changed:\nnotes.txt"));
        assert!(d.nobody.is_none(), "the process that made it is gone: nothing to ask");
        assert!(d.can_accept(cx));
    });
    // a file that the person was not asked about appears before the answer
    std::fs::write(folder.join("later.txt"), "later\n").unwrap();
    header.accept(cx, &dialog);
    let again = header.dialog::<RemoveLeftDialog>(cx);
    assert!(pump(cx, |cx| again.read_with(cx, |d, _| d.files().is_some())));
    assert_eq!(
        again.read_with(cx, |d, _| d.lost_text()).as_deref(),
        Some("Lost with it, not complete or changed:\nlater.txt\nnotes.txt")
    );
    assert!(folder.join("later.txt").exists(), "nothing was removed");
    // one that they were asked about is written again: asked once more
    std::fs::write(folder.join("notes.txt"), "mine, and more\n").unwrap();
    header.accept(cx, &again);
    let again = header.dialog::<RemoveLeftDialog>(cx);
    assert!(pump(cx, |cx| again.read_with(cx, |d, _| d.files().is_some())));
    assert_eq!(std::fs::read_to_string(folder.join("notes.txt")).unwrap(), "mine, and more\n");
    header.accept(cx, &again);
    header.settle(cx);
    assert!(!folder.exists(), "{}", header.error_details(cx));
    assert!(!cli(&main, &["worktree", "list", "--porcelain"]).contains("half-made"));
    assert!(cli(&main, &["branch", "--list", "half"]).contains("half"), "the branch stays");
    assert_eq!(header.notice(cx).as_deref(), Some("Removed what was left of half-made. The branch 'half' was kept."));
}

/// No way that opens a branch's worktree opens a half-made one.
#[gpui::test]
fn the_branch_of_a_half_made_worktree_is_not_opened(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("half-branch");
    let main = init(&sandbox, "half-branch");
    let folder = sibling(&main, "half-branch-made");
    half_made(&main, &folder, "half", true);
    let header = Header::opened(cx, &main);
    let refused = |header: &Header, cx: &mut TestAppContext, way: &str| {
        header.settle(cx);
        let open = header.controller.read_with(cx, |c, _| c.session().map(|session| session.checkout_path()));
        assert_eq!(name_of(Path::new(&open.expect("open"))), name_of(&main), "{way}: the folder was opened");
        let notice = header.notice(cx).unwrap_or_default();
        assert!(notice.starts_with("half is checked out in "), "{way}: {notice}");
        assert!(notice.ends_with("remove what is left of it in the list of worktrees."), "{way}: {notice}");
        header.operations.update(cx, |o, cx| o.show_notice(None, Vec::new(), cx));
    };
    // the button of the row
    let row = header.branch_row(cx, "half");
    assert!(header.row_action(cx, ids::SWITCH_BRANCH, RowTarget::Branch(row)));
    refused(&header, cx, "the row's Switch");
    // the row itself: a click, or Enter
    let selector = header.title.read_with(cx, |title, _| title.branch_selector().clone());
    let row = header.branch_row(cx, "half");
    cx.update(|cx| SelectorViewModel::accept(&selector, Some(row), cx));
    refused(&header, cx, "the row");
    // New worktree with that branch
    assert!(header.execute(cx, ids::NEW_WORKTREE));
    let create = header.dialog::<NewWorktreeDialog>(cx);
    let branch = create.read_with(cx, |d, _| d.branch);
    header.set_text(cx, &create, branch, "half");
    header.accept(cx, &create);
    refused(&header, cx, "New worktree");
}

#[gpui::test]
fn where_nothing_proves_it_abandoned_the_person_says_that_no_program_is_making_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("unproven");
    let main = init(&sandbox, "unproven");
    let folder = sibling(&main, "unproven-made");
    half_made(&main, &folder, "unproven", false);

    let header = Header::opened(cx, &main);
    let answer = |header: &Header, cx: &mut TestAppContext| {
        let dialog = open_remove_left(header, cx, &folder);
        let nobody = dialog.read_with(cx, |d, cx| {
            assert_eq!(d.lost_text().as_deref(), Some("No file is lost with it."));
            assert!(!d.can_accept(cx), "the check mark has to be set");
            d.nobody.expect("it is asked")
        });
        dialog.update(cx, |d, cx| edit(d, cx, |form| form.set_checked(nobody, true)));
        header.accept(cx, &dialog);
        header.settle(cx);
    };
    // its files are new, so it may still be at work
    answer(&header, cx);
    assert!(folder.exists());
    assert_eq!(
        header.error_details(cx),
        "Something in this worktree changed in the last ten minutes, so another program may still be creating it. \
         Try again later. Nothing was changed."
    );
    make_old(&folder);
    answer(&header, cx);
    assert!(!folder.exists(), "{}", header.error_details(cx));
}

#[gpui::test]
fn a_refusal_says_the_engines_words_and_a_finished_worktree_offers_unlock(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("finished");
    let main = init(&sandbox, "finished");
    let folder = sibling(&main, "finished-made");
    let admin = half_made(&main, &folder, "finished", true);

    let header = Header::opened(cx, &main);
    let dialog = open_remove_left(&header, cx, &folder);
    // another program finishes it before the answer
    cli(&folder, &["reset", "--quiet"]);
    assert!(admin.join("index").exists());
    header.accept(cx, &dialog);
    header.settle(cx);
    assert!(folder.exists());
    assert_eq!(
        header.error_details(cx),
        "This worktree is complete. Unlock it: then it can be used, or removed like any other. Nothing was changed."
    );
    let label = header.operations.read_with(cx, |o, _| o.error_action().map(|action| action.label.to_string()));
    assert_eq!(label.as_deref(), Some("Unlock"));
    let window = cx.add_empty_window();
    window.update(|window, cx| header.operations.update(cx, |o, cx| o.run_error_action(window, cx)));
    header.settle(cx);
    assert!(!cli(&main, &["worktree", "list", "--porcelain"]).contains("locked"));
}

#[gpui::test]
fn confirming_a_delete_before_its_check_ends_waits_for_the_check(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-clean");
    let main = init(&sandbox, "instant-clean");
    let clean = sibling(&main, "instant-clean-a");
    let dirty = sibling(&main, "instant-clean-b");
    cli(&main, &["worktree", "add", "--quiet", "-b", "a", &text_of(&clean)]);
    cli(&main, &["worktree", "add", "--quiet", "-b", "b", &text_of(&dirty)]);
    std::fs::write(dirty.join("notes.txt"), "x").unwrap();
    let header = Header::opened(cx, &main);

    // A dirty worktree confirmed at once: the accept waits for the check, which refuses; nothing is deleted.
    let row = header.worktree_row(cx, &dirty);
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let refused = header.shown_at_once::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    assert!(refused.read_with(cx, |d, _| d.dialog().is_busy()));
    assert_eq!(
        refused.read_with(cx, |d, _| d.dialog().busy_text().map(|t| t.to_string())).as_deref(),
        Some("Checking instant-clean-b…")
    );
    assert!(pump(cx, |cx| refused.read_with(cx, |d, _| d.is_checked() && !d.dialog().is_busy())));
    assert!(!refused.read_with(cx, |d, _| d.dialog().is_closed()));
    assert!(refused.read_with(cx, |d, _| d.dialog().error.clone()).unwrap().contains("uncommitted changes"));
    header.cancel(cx, &refused);
    header.settle(cx);
    assert!(dirty.is_dir());

    // A clean one confirmed at once is deleted once the check passes.
    let row = header.worktree_row(cx, &clean);
    assert!(header.row_action(cx, ids::DELETE_WORKTREE, RowTarget::Worktree(row)));
    let dialog = header.shown_at_once::<sgd_workspace::header::DeleteWorktreeDialog>(cx);
    let any = header.current_dialog(cx).unwrap();
    cx.update(|cx| any.accept(cx));
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_busy()));
    header.settle(cx);
    assert!(dialog.read_with(cx, |d, _| d.dialog().is_closed()));
    assert!(!clean.exists());
    assert_eq!(header.notice(cx).as_deref(), Some("Deleted worktree instant-clean-a"));
}

#[gpui::test]
fn lock_and_move_open_at_once_from_a_row(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-lock");
    let main = init(&sandbox, "instant-lock");
    let linked = sibling(&main, "instant-lock-linked");
    cli(&main, &["worktree", "add", "--quiet", "-b", "side", &text_of(&linked)]);
    let header = Header::opened(cx, &main);
    let row = header.worktree_row(cx, &linked);

    assert!(header.row_action(cx, ids::LOCK_WORKTREE, RowTarget::Worktree(row.clone())));
    let lock = header.shown_at_once::<LockWorktreeDialog>(cx);
    header.cancel(cx, &lock);
    header.settle(cx);
    assert!(header.row_action(cx, ids::MOVE_WORKTREE, RowTarget::Worktree(row)));
    let moving = header.shown_at_once::<MoveWorktreeDialog>(cx);
    header.cancel(cx, &moving);
    header.settle(cx);
}

#[gpui::test]
fn rewrite_remote_opens_at_once_and_names_the_remote_commit_once_prepared(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-rewrite");
    let (origin, clone) = published(&sandbox, "instant-rewrite");
    let other = clone_of(&sandbox, &origin, "instant-rewrite-other");
    commit(&sandbox, &other, "r.txt", "r", "Remote work");
    cli(&other, &["push", "--quiet", "origin", "main"]);
    cli(&clone, &["fetch", "--quiet"]);
    let local_tip = commit(&sandbox, &clone, "l.txt", "l", "Local replacement");
    let remote_tip = cli(&clone, &["rev-parse", "origin/main"]);
    let header = Header::opened(cx, &clone);

    assert!(header.execute(cx, ids::REWRITE_REMOTE));
    let dialog = header.shown_at_once::<RewriteRemoteDialog>(cx);
    assert!(dialog.read_with(cx, |d, _| d.rewrite().is_none()));
    assert_eq!(dialog.read_with(cx, |d, _| d.remote_branch()), "main");
    assert_eq!(
        dialog.read_with(cx, |d, _| d.dialog().subtitle.clone()).as_deref(),
        Some(format!("Replace origin/main with {}.", &local_tip[..8]).as_str())
    );

    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| d.rewrite().is_some())));
    assert_eq!(
        dialog.read_with(cx, |d, _| d.dialog().subtitle.clone()).as_deref(),
        Some(format!("Replace origin/main at {} with {}.", &remote_tip[..8], &local_tip[..8]).as_str())
    );
    header.cancel(cx, &dialog);
    header.settle(cx);
}

#[gpui::test]
fn publish_opens_at_once_with_the_cached_remotes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("instant-publish");
    let (_, clone) = published(&sandbox, "instant-publish");
    cli(&clone, &["switch", "--quiet", "-c", "feature"]);
    let header = Header::opened(cx, &clone);

    assert!(header.execute(cx, ids::PUSH));
    let dialog = header.shown_at_once::<PublishDialog>(cx);
    assert_eq!(dialog.read_with(cx, |d, _| d.selected_remote()).as_deref(), Some("origin"));
    assert!(pump(cx, |cx| dialog.read_with(cx, |d, _| !d.dialog().is_loading())));
    assert_eq!(dialog.read_with(cx, |d, _| d.remotes()), ["origin"]);
    header.cancel(cx, &dialog);
    header.settle(cx);
}

// ---------------------------------------------------------------------------------------------- OperationErrorTests

/// A worktree that cannot be created is summarised by Git's `fatal:` line (QA D6).
#[test]
fn a_worktree_that_cannot_be_created_is_summarised_by_gits_fatal_line() {
    use sgd_core::Cancel;
    use sgd_workspace::operations::OperationError;
    let sandbox = Sandbox::new("bad-worktree");
    let main = init(&sandbox, "bad-worktree");
    let blocker = sibling(&main, "blocker");
    std::fs::write(&blocker, "a file, not a folder").unwrap();
    // Git's own lines, as a person sees them; the built-in engine's follow below.
    let destination = blocker.join("wt");
    let mut by_git = common::command();
    by_git.current_dir(&main).args(["worktree", "add", "-b", "qa-wt2", destination.to_str().unwrap(), "HEAD"]);
    let by_git = by_git.output().expect("start Git");
    assert!(!by_git.status.success(), "the worktree cannot be created");
    let said = String::from_utf8_lossy(&by_git.stderr);
    let error = OperationError::from_text(&said, None);
    let first_fatal = said.lines().map(str::trim).find_map(|line| line.strip_prefix("fatal: ")).map(String::from);
    assert_eq!(Some(error.summary.clone()), first_fatal);
    assert!(error.details.contains("Preparing worktree"), "{}", error.details);

    // A known difference (docs/ARCHITECTURE.md): Git leaves the branch it made for the worktree; the app does not.
    assert_eq!(run(&main, &["branch", "--list", "qa-wt2"]).trim(), "qa-wt2");
    run(&main, &["branch", "--quiet", "-D", "qa-wt2"]);
    let git = common::git();
    let location = git.open(&main).expect("open the repository");
    let failure = git
        .add_worktree(&location, &blocker.join("wt"), "qa-wt2", Some("HEAD"), None, &Cancel::new())
        .expect_err("the worktree cannot be created");
    let error = OperationError::from_error(&failure, None);
    assert!(error.summary.starts_with("could not create"), "{}", error.summary);
    assert!(error.details.contains("fatal: "), "{}", error.details);
    assert_eq!(run(&main, &["branch", "--list", "qa-wt2"]), "");
}

// ---------------------------------------------------------------------------------------------- StashGitTests (switching)

/// Accepts the dialog's secondary button ("Bring changes") and waits until the dialog is gone.
fn accept_secondary<D: DialogModel>(header: &Header, cx: &mut TestAppContext, dialog: &Entity<D>) {
    let any = header.current_dialog(cx).expect("a dialog is open");
    assert_eq!(any.entity_id(), dialog.entity_id(), "another dialog is on top");
    cx.update(|cx| any.accept_secondary(cx));
    pump(cx, |cx| dialog.read_with(cx, |d, _| d.dialog().is_closed()));
}

/// Cancel while a switch writes a large file (Git LFS): before the first file is changed it is "Cancelled"; later the
/// person reads that it stopped halfway and what to do.
#[gpui::test]
fn a_switch_cancelled_in_a_large_file_says_whether_files_were_changed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("largecancel");
    let repo = sandbox.init("repo");
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("filter.lfs.required", "true"),
    ] {
        run(&repo, &["config", key, value]);
    }
    sandbox.write(&repo, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    sandbox.write(&repo, "0.txt", "main\n");
    sandbox.commit(&repo, "base");
    for branch in ["only-large", "both"] {
        run(&repo, &["switch", "--quiet", "-c", branch, "main"]);
        sandbox.write(&repo, "0.txt", if branch == "both" { "both\n" } else { "main\n" });
        sandbox.write(&repo, "large.bin", &format!("{branch}\n").repeat(100_000));
        sandbox.commit(&repo, branch);
    }
    run(&repo, &["switch", "--quiet", "main"]);

    let header = Header::opened(cx, &repo);
    for (branch, halfway) in [("only-large", false), ("both", true)] {
        let writes = header.operations.clone();
        let token = Rc::new(RefCell::new(None));
        let seen = token.clone();
        let _watch = cx.update(|cx| {
            cx.subscribe(&writes, move |tracker, _: &sgd_workspace::operations::OperationEvent, cx| {
                let tracker = tracker.read(cx);
                if let Some(write) = tracker.running().iter().find(|op| op.text().starts_with("Switching")) {
                    *seen.borrow_mut() = Some(write.cancel_token().clone());
                }
            })
        });
        sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
            if at == "lfs:part" {
                token.borrow().as_ref().expect("the switch runs").cancel();
            }
            None
        })));
        switch_to(&header, cx, branch);
        header.settle(cx);
        sgd_core::native_write::set_failpoint(None);
        assert_eq!(cli(&repo, &["branch", "--show-current"]), "main");
        assert!(!repo.join("large.bin").exists());
        let details = header.error_details(cx);
        if halfway {
            assert!(details.contains("stopped halfway") && details.contains("switch again"), "{details}");
        } else {
            assert_eq!((header.notice(cx).as_deref(), details.as_str()), (Some("Cancelled"), ""));
            assert_eq!(cli(&repo, &["status", "--porcelain"]), "");
        }
    }
}

fn switch_to(header: &Header, cx: &mut TestAppContext, branch: &str) {
    let row = header.branch_row(cx, branch);
    assert!(header.row_action(cx, ids::SWITCH_BRANCH, RowTarget::Branch(row)));
}

#[gpui::test]
fn switching_with_changes_asks_and_stash_and_switch_starts_the_branch_clean(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("switchstash");
    let main = init(&sandbox, "switchstash");
    cli(&main, &["branch", "feature/y"]);
    sandbox.write(&main, "README.md", "# work on main\n");
    sandbox.write(&main, "scratch.txt", "scratch\n");
    let header = Header::opened(cx, &main);

    switch_to(&header, cx, "feature/y");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    dialog.read_with(cx, |d, _| {
        let state = d.dialog();
        assert_eq!(state.title.as_ref(), "Switch to feature/y with uncommitted changes?");
        assert_eq!(
            d.message.as_ref(),
            "2 changed files on main. Stash them so feature/y starts clean, or bring them along if they don't conflict."
        );
        assert_eq!(state.primary_text.as_ref(), "Stash and switch");
        assert_eq!(state.secondary_text.as_deref(), Some("Bring changes"));
        assert_eq!(state.cancel_text.as_deref(), Some("Cancel"));
        assert_eq!(state.default_button(), sgd_workspace::dialogs::DialogDefault::Primary);
    });
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "feature/y");
    assert_eq!(cli(&main, &["status", "--porcelain"]), "");
    assert_eq!(cli(&main, &["stash", "list"]), "stash@{0}: On main: Before switching to feature/y");
    assert_eq!(header.notice(cx).as_deref(), Some("Switched to feature/y · changes stashed"));
    let stashes = header.controller.read_with(cx, |controller, _| controller.stashes().clone());
    assert!(pump(cx, |cx| stashes.read_with(cx, |s, _| s.count() == 1)), "the stash list was not read");
    assert_eq!(stashes.read_with(cx, |s, _| (s.count(), s.from_current_branch())), (1, 0));

    // Switching back (a clean checkout: no prompt) shows the reminder; nothing is applied.
    switch_to(&header, cx, "main");
    header.settle(cx);
    let asked = header.current_dialog(cx).map(|dialog| {
        dialog
            .downcast::<ConfirmationDialog>()
            .map(|dialog| dialog.read_with(cx, |dialog, _| dialog.message.to_string()))
    });
    assert_eq!(asked, None, "{}", header.error_details(cx));
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    assert!(pump(cx, |cx| stashes.read_with(cx, |s, _| s.from_current_branch() == 1)), "the reminder did not appear");
    assert_eq!(stashes.read_with(cx, |s, _| s.row_caption()), "1 from this branch");
    assert_eq!(cli(&main, &["status", "--porcelain"]), "");
}

#[gpui::test]
fn bring_changes_switches_with_them_and_cancel_changes_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("bring");
    let main = init(&sandbox, "bring");
    cli(&main, &["branch", "feature/z"]);
    sandbox.write(&main, "notes.txt", "notes\n");
    let header = Header::opened(cx, &main);

    switch_to(&header, cx, "feature/z");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    header.cancel(cx, &dialog);
    header.settle(cx);
    assert_eq!(
        (
            cli(&main, &["branch", "--show-current"]),
            cli(&main, &["status", "--porcelain"]),
            cli(&main, &["stash", "list"])
        ),
        ("main".to_string(), "?? notes.txt".to_string(), String::new())
    );

    switch_to(&header, cx, "feature/z");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    accept_secondary(&header, cx, &dialog);
    assert!(dialog.read_with(cx, |d, _| d.bring_changes()));
    header.settle(cx);
    assert_eq!(
        (
            cli(&main, &["branch", "--show-current"]),
            cli(&main, &["status", "--porcelain"]),
            cli(&main, &["stash", "list"])
        ),
        ("feature/z".to_string(), "?? notes.txt".to_string(), String::new())
    );
    assert_eq!(header.notice(cx).as_deref(), Some("Switched to feature/z"));
}

#[gpui::test]
fn bring_changes_that_would_be_overwritten_shows_gits_files_and_offers_to_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("overwrite");
    let main = init(&sandbox, "overwrite");
    cli(&main, &["switch", "--quiet", "-c", "other"]);
    commit(&sandbox, &main, "README.md", "# other\n", "Other readme");
    cli(&main, &["switch", "--quiet", "main"]);
    sandbox.write(&main, "README.md", "# local edit\n");
    let header = Header::opened(cx, &main);

    switch_to(&header, cx, "other");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    accept_secondary(&header, cx, &dialog);
    let offer = header.dialog::<ConfirmationDialog>(cx);
    offer.read_with(cx, |d, _| {
        assert_eq!(d.dialog().title.as_ref(), "Could not switch to other");
        assert_eq!(d.target.as_deref(), Some("README.md"));
        assert_eq!(d.dialog().primary_text.as_ref(), "Stash and switch");
        assert!(!d.dialog().destructive);
        assert!(d.message.contains("other would overwrite"), "{}", d.message);
    });
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    header.accept(cx, &offer);
    header.settle(cx);
    assert_eq!(
        (cli(&main, &["branch", "--show-current"]), cli(&main, &["status", "--porcelain"])),
        ("other".into(), String::new())
    );
    assert_eq!(cli(&main, &["stash", "list"]), "stash@{0}: On main: Before switching to other");
}

#[gpui::test]
fn a_failed_switch_after_stashing_brings_the_changes_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("failswitch");
    let main = init(&sandbox, "failswitch");
    cli(&main, &["branch", "target"]);
    sandbox.write(&main, "README.md", "# local edit\n");
    let header = Header::opened(cx, &main);
    switch_to(&header, cx, "target");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    // The branch disappears after the dialog opened: the stash is made, the switch fails, the stash comes back.
    cli(&main, &["branch", "-D", "target"]);
    header.accept(cx, &dialog);
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    assert_eq!(header.error_summary(cx), "invalid reference: target");
    assert_eq!(std::fs::read_to_string(main.join("README.md")).unwrap(), "# local edit\n");
    assert_eq!(cli(&main, &["stash", "list"]), "");
}

#[gpui::test]
fn a_new_branch_keeps_the_changes_without_asking(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("newbranch");
    let main = init(&sandbox, "newbranch");
    sandbox.write(&main, "README.md", "# local edit\n");
    sandbox.write(&main, "new.txt", "untracked\n");
    let header = Header::opened(cx, &main);
    assert!(header.execute(cx, ids::NEW_BRANCH));
    let create = header.dialog::<NewBranchDialog>(cx);
    let name = create.read_with(cx, |d, _| d.name);
    header.set_text(cx, &create, name, "topic");
    header.accept(cx, &create);
    header.settle(cx);
    // (The `cli` helper trims its output: " M README.md" reads "M README.md".)
    assert_eq!(
        (
            cli(&main, &["branch", "--show-current"]),
            cli(&main, &["status", "--porcelain"]),
            cli(&main, &["stash", "list"])
        ),
        ("topic".to_string(), "M README.md\n?? new.txt".to_string(), String::new())
    );
    assert_eq!(header.notice(cx).as_deref(), Some("Switched to topic"));
    assert_eq!(cli(&main, &["reflog", "-1", "--format=%gs"]), "checkout: moving from main to topic");
}

// ------------------------------------------------------------------------------------ the built-in engine (T5a)

/// New branch and Delete run in process with Git's outcomes (the name already taken is refused in the dialog, an
/// unmerged branch by Git's own sentence and it stays). Switching runs in process too (native_switch tests).
#[gpui::test]
fn new_and_delete_branches_run_in_process(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("branches_native");
    let main = init(&sandbox, "branches");
    cli(&main, &["branch", "merged"]);
    cli(&main, &["switch", "--quiet", "-c", "unmerged"]);
    commit(&sandbox, &main, "u.txt", "u", "Unmerged work");
    cli(&main, &["switch", "--quiet", "main"]);
    let header = Header::opened(cx, &main);

    assert!(header.execute(cx, ids::NEW_BRANCH));
    let create = header.dialog::<NewBranchDialog>(cx);
    let name = create.read_with(cx, |d, _| d.name);
    header.set_text(cx, &create, name, "main");
    assert!(!create.read_with(cx, |d, cx| d.can_accept(cx)));
    header.set_text(cx, &create, name, "topic");
    header.accept(cx, &create);
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "topic");
    assert_eq!(header.notice(cx).as_deref(), Some("Switched to topic"));
    assert_eq!(cli(&main, &["rev-parse", "topic"]), cli(&main, &["rev-parse", "main"]));

    // Delete: a merged branch goes; an unmerged one is refused with Git's words and stays.
    let row = header.branch_row(cx, "merged");
    assert!(header.row_action(cx, ids::DELETE_BRANCH, RowTarget::Branch(row)));
    let confirm = header.dialog::<ConfirmationDialog>(cx);
    header.accept(cx, &confirm);
    header.settle(cx);
    let branches = cli(&main, &["branch", "--format=%(refname:short)"]);
    assert!(!branches.lines().any(|line| line == "merged"), "{branches}");
    assert_eq!(header.notice(cx).as_deref(), Some("Deleted merged"));
    let row = header.branch_row(cx, "unmerged");
    assert!(header.row_action(cx, ids::DELETE_BRANCH, RowTarget::Branch(row)));
    let confirm = header.dialog::<ConfirmationDialog>(cx);
    header.accept(cx, &confirm);
    header.settle(cx);
    let branches = cli(&main, &["branch", "--format=%(refname:short)"]);
    assert!(branches.lines().any(|line| line == "unmerged"), "{branches}");
    assert!(header.error_details(cx).contains("not fully merged"), "{}", header.error_details(cx));
}

/// A file a merge removes and cannot (its folder may not be written) stays, as Git leaves it with a warning, and is
/// named beside the result, as a switch names it.
#[cfg(unix)]
#[gpui::test]
fn a_merge_names_the_files_it_left_as_they_are(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("merge_kept");
    let main = init(&sandbox, "merge_kept");
    let held = main.join("held");
    std::fs::create_dir(&held).unwrap();
    commit(&sandbox, &main, "held/x.txt", "x", "Held file");
    cli(&main, &["switch", "--quiet", "-c", "side"]);
    cli(&main, &["rm", "--quiet", "held/x.txt"]);
    commit(&sandbox, &main, "u.txt", "u", "Side work");
    cli(&main, &["switch", "--quiet", "main"]);
    let rights = |mode: u32| std::fs::set_permissions(&held, std::fs::Permissions::from_mode(mode)).unwrap();
    let header = Header::opened(cx, &main);
    let row = header.branch_row(cx, "side");
    rights(0o555);
    if std::fs::write(held.join("probe"), "").is_ok() {
        println!("not run: a folder's rights stop nothing here");
        return;
    }
    assert!(header.row_action(cx, ids::MERGE_BRANCH, RowTarget::Branch(row)));
    let merge = header.dialog::<ConfirmationDialog>(cx);
    header.accept(cx, &merge);
    header.settle(cx);
    rights(0o755);
    assert_eq!(cli(&main, &["rev-parse", "side"]), cli(&main, &["rev-parse", "HEAD"]));
    assert!(held.join("x.txt").exists());
    let notice = header.notice(cx).unwrap_or_default();
    assert!(notice.starts_with("Merged side into main. held/x.txt could not be removed ("), "{notice}");
}

/// Before the first commit "New branch" only points HEAD at the new name, as Git does.
#[gpui::test]
fn a_new_branch_in_an_empty_repository_moves_only_head(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("newbranch_unborn");
    let empty = sandbox.repository("empty", &[]);
    let header = Header::opened(cx, &empty);
    assert!(header.execute(cx, ids::NEW_BRANCH));
    let create = header.dialog::<NewBranchDialog>(cx);
    let name = create.read_with(cx, |d, _| d.name);
    header.set_text(cx, &create, name, "topic");
    header.accept(cx, &create);
    header.settle(cx);
    assert_eq!(cli(&empty, &["symbolic-ref", "HEAD"]), "refs/heads/topic");
    assert_eq!(cli(&empty, &["for-each-ref"]), "");
}

// The registry's rules (names from URLs, branch names) are in header_rules.rs.
#[allow(dead_code)]
fn _uses(_: Option<&Worktree>, _: Option<&RepositoryItem>, _: Option<&RepositoryRegistry>) {}

// ---------------------------------------------------------------------------------------------- the built-in engine

/// The title bar's branch switch over `Git::native`: no Git program is asked for, the files move, the status row says
/// "Switched to ..." and a refusal reads as Git's.
#[gpui::test]
fn the_built_in_engine_switches_branches_without_a_git_program(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("native_switch");
    let main = init(&sandbox, "native_switch");
    cli(&main, &["switch", "--quiet", "-c", "feature/n"]);
    commit(&sandbox, &main, "extra.txt", "extra\n", "Extra");
    cli(&main, &["switch", "--quiet", "main"]);
    let git = sgd_core::Git::native(Vec::new());
    let header = Header::with_git(cx, git.clone());
    header.open(cx, &main);

    switch_to(&header, cx, "feature/n");
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "feature/n");
    assert!(main.join("extra.txt").exists());
    assert_eq!(cli(&main, &["status", "--porcelain"]), "");
    assert_eq!(header.notice(cx).as_deref(), Some("Switched to feature/n"));
    assert_eq!(header.error_summary(cx), "");

    switch_to(&header, cx, "main");
    header.settle(cx);
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    assert!(!main.join("extra.txt").exists());
}

/// Bringing changes along over a file the target changes: the engine refuses as Git does, names the file, and the
/// dialog offers to stash and switch.
#[gpui::test]
fn the_built_in_engine_refuses_an_overwrite_like_git_and_offers_to_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("native_overwrite");
    let main = init(&sandbox, "native_overwrite");
    cli(&main, &["switch", "--quiet", "-c", "other"]);
    commit(&sandbox, &main, "README.md", "# other\n", "Other readme");
    cli(&main, &["switch", "--quiet", "main"]);
    sandbox.write(&main, "README.md", "# local edit\n");
    let git = sgd_core::Git::native(Vec::new());
    let header = Header::with_git(cx, git.clone());
    header.open(cx, &main);

    switch_to(&header, cx, "other");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    accept_secondary(&header, cx, &dialog);
    let offer = header.dialog::<ConfirmationDialog>(cx);
    offer.read_with(cx, |d, _| {
        assert_eq!(d.dialog().title.as_ref(), "Could not switch to other");
        assert_eq!(d.target.as_deref(), Some("README.md"));
        assert_eq!(d.dialog().primary_text.as_ref(), "Stash and switch");
    });
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    assert_eq!(std::fs::read_to_string(main.join("README.md")).unwrap(), "# local edit\n");
}

// ---- A switch with changes: what a person is told, and what "Stash and switch" stashes. The cases marked "waits for"
// show behaviour that is still to be changed.

/// `main` with a change of the person's own in README.md, and `side` with another `kept/file.txt`, whose folder is
/// read-only, so that the switch leaves that file as it was.
#[cfg(unix)]
fn a_file_that_cannot_be_written(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let main = init(sandbox, "unwritable");
    commit(sandbox, &main, "kept/file.txt", "main\n", "Main's file");
    cli(&main, &["switch", "--quiet", "-c", "side"]);
    commit(sandbox, &main, "kept/file.txt", "side\n", "Side's file");
    cli(&main, &["switch", "--quiet", "main"]);
    sandbox.write(&main, "README.md", "# mine\n");
    let folder = main.join("kept");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    (main, folder)
}

#[cfg(unix)]
fn a_file_the_switch_left_is_named(cx: &mut TestAppContext, bring: bool) {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new(if bring { "unwritable_bring" } else { "unwritable_stash" });
    let (main, folder) = a_file_that_cannot_be_written(&sandbox);
    let header = Header::opened(cx, &main);
    switch_to(&header, cx, "side");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    if bring {
        accept_secondary(&header, cx, &dialog);
    } else {
        header.accept(cx, &dialog);
    }
    header.settle(cx);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(cli(&main, &["branch", "--show-current"]), "side");
    assert_eq!(cli(&main, &["diff", "--name-only", "--", "kept"]), "kept/file.txt", "the switch wrote the file");
    let notice = header.notice(cx).unwrap_or_default();
    assert!(notice.contains("kept/file.txt was not written"), "the person is only told: {notice}");
}

#[cfg(unix)]
#[gpui::test]
fn stash_and_switch_names_a_file_it_could_not_write(cx: &mut TestAppContext) {
    a_file_the_switch_left_is_named(cx, false);
}

#[cfg(unix)]
#[gpui::test]
fn bring_changes_names_a_file_it_could_not_write(cx: &mut TestAppContext) {
    a_file_the_switch_left_is_named(cx, true);
}

/// A switch that can never go: the ignored file is refused by the engine whatever is stashed.
#[gpui::test]
fn stash_and_switch_stashes_nothing_when_the_switch_cannot_go(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("refused_switch");
    let main = init(&sandbox, "refused_switch");
    commit(&sandbox, &main, ".gitignore", "*.local\n", "Ignore");
    cli(&main, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(&main, "my.local", "side\n");
    cli(&main, &["add", "--force", "my.local"]);
    cli(&main, &["commit", "--quiet", "-m", "Side"]);
    cli(&main, &["switch", "--quiet", "main"]);
    sandbox.write(&main, "my.local", "mine\n");
    sandbox.write(&main, "README.md", "# mine\n");
    let header = Header::opened(cx, &main);
    switch_to(&header, cx, "side");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    header.accept(cx, &dialog);
    header.settle(cx);
    assert!(header.has_error(cx));
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    assert_eq!(std::fs::read_to_string(main.join("my.local")).unwrap(), "mine\n");
    assert_eq!(
        (cli(&main, &["status", "--porcelain"]), cli(&main, &["stash", "list"])),
        ("M README.md".to_string(), String::new()),
        "the changes were taken out of the folder for a switch that could not go"
    );
}

/// `side` changes `file.txt`; the switch to it stops after that file was written. The person's README.md is changed.
fn stopped_halfway(cx: &mut TestAppContext, sandbox: &Sandbox, name: &str) -> (PathBuf, Header) {
    let main = init(sandbox, name);
    commit(sandbox, &main, "file.txt", "main\n", "Main's file");
    cli(&main, &["branch", "other"]);
    cli(&main, &["switch", "--quiet", "-c", "side"]);
    commit(sandbox, &main, "file.txt", "side\n", "Side's file");
    commit(sandbox, &main, "second.txt", "side\n", "Another one");
    cli(&main, &["switch", "--quiet", "main"]);
    sandbox.write(&main, "README.md", "# mine\n");
    let header = Header::opened(cx, &main);
    switch_to(&header, cx, "side");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    fail_at("index:install", || {
        accept_secondary(&header, cx, &dialog);
        header.settle(cx);
    });
    assert!(header.error_details(cx).contains("stopped halfway"), "{}", header.error_details(cx));
    assert_eq!(cli(&main, &["diff", "--name-only"]), "README.md\nfile.txt");
    header.refresh(cx);
    (main, header)
}

fn fail_at<T>(step: &'static str, work: impl FnOnce() -> T) -> T {
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name: &str| (name == step).then_some(false))));
    let done = work();
    sgd_core::native_write::set_failpoint(None);
    done
}

/// Whatever branch is chosen after a switch that stopped, the only offer is to finish that one: nothing is stashed.
#[gpui::test]
fn after_a_switch_that_stopped_only_finishing_it_is_offered(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("halfway");
    let (main, header) = stopped_halfway(cx, &sandbox, "halfway");
    for chosen in ["other", "side"] {
        switch_to(&header, cx, chosen);
        let dialog = header.dialog::<ConfirmationDialog>(cx);
        dialog.read_with(cx, |dialog, _| {
            assert_eq!(dialog.dialog().title.as_ref(), "Finish switching to side?");
            assert_eq!(dialog.dialog().primary_text.as_ref(), "Finish switching to side");
            assert!(dialog.message.contains("The switch to side stopped halfway"), "{}", dialog.message);
        });
        if chosen == "other" {
            header.cancel(cx, &dialog);
            header.settle(cx);
            assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
        } else {
            header.accept(cx, &dialog);
            header.settle(cx);
        }
        assert_eq!(cli(&main, &["stash", "list"]), "", "{chosen}");
    }
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    assert_eq!(cli(&main, &["branch", "--show-current"]), "side");
    assert_eq!(cli(&main, &["status", "--porcelain"]), "M README.md");
    // and the next switch asks about the person's changes again
    header.refresh(cx);
    switch_to(&header, cx, "other");
    header.dialog::<SwitchWithChangesDialog>(cx);
}

/// After a kill nobody knows whose an edited file is. "Finish" says so; it doesn't offer a stash, which is refused then.
#[gpui::test]
fn a_switch_that_cannot_be_finished_does_not_offer_a_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("halfway_edited");
    let (main, header) = stopped_halfway(cx, &sandbox, "halfway_edited");
    let record = main.join(".git").join("sgd-written");
    let before = std::fs::read_to_string(&record).unwrap();
    let killed: String = before.lines().filter(|l| !l.starts_with("wrote ")).map(|l| format!("{l}\n")).collect();
    assert_ne!(killed, before, "the premise");
    std::fs::write(&record, killed).unwrap();
    sandbox.write(&main, "file.txt", "edited\n");
    header.refresh(cx);
    let title = header.title.read_with(cx, |title, _| title.actions().cloned()).unwrap();
    title.update(cx, |actions, cx| actions.finish_switch("side".to_string(), cx));
    header.settle(cx);
    let asked = header.current_dialog(cx).map(|dialog| {
        dialog
            .downcast::<ConfirmationDialog>()
            .map(|dialog| dialog.read_with(cx, |dialog, _| dialog.message.to_string()))
    });
    assert_eq!(asked, None, "{}", header.error_details(cx));
    assert!(
        header.error_details(cx).contains("Move your versions out of the repository's folder"),
        "{}",
        header.error_details(cx)
    );
    assert_eq!(std::fs::read_to_string(main.join("file.txt")).unwrap(), "edited\n");
    assert_eq!(cli(&main, &["stash", "list"]), "");
}

/// The stash is made and stops while it takes the changes out of the folder: a second one is refused with the name of the
/// first, which holds everything.
#[gpui::test]
fn stashing_again_after_a_stop_keeps_all_changes_in_one_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("half_stash");
    let main = init(&sandbox, "half_stash");
    cli(&main, &["branch", "side"]);
    sandbox.write(&main, "README.md", "# mine\n");
    sandbox.write(&main, "new.txt", "mine\n");
    let header = Header::opened(cx, &main);
    for (step, said) in [("worktree:writes", "nothing has to be stashed again"), ("", "already holds everything")] {
        switch_to(&header, cx, "side");
        let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
        fail_at(step, || {
            header.accept(cx, &dialog);
            header.settle(cx);
        });
        assert!(header.error_details(cx).contains(said), "{}", header.error_details(cx));
        header.refresh(cx);
    }
    assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
    assert_eq!(cli(&main, &["stash", "list"]).lines().count(), 1);
    cli(&main, &["reset", "--quiet", "--hard"]);
    cli(&main, &["clean", "--quiet", "-fd"]);
    cli(&main, &["stash", "pop", "--quiet"]);
    assert_eq!(cli(&main, &["status", "--porcelain"]), "M README.md\n?? new.txt");
}

/// Cancel after the stash was made and before the switch changed a file: no error, and the changes come back. When they can't,
/// the notice says where they are.
#[gpui::test]
fn a_cancel_after_the_stash_brings_the_changes_back_or_names_the_stash(cx: &mut TestAppContext) {
    for comes_back in [true, false] {
        let sandbox = Sandbox::new("cancel_stashed");
        let main = init(&sandbox, "cancel_stashed");
        cli(&main, &["branch", "side"]);
        sandbox.write(&main, "README.md", "# mine\n");
        let header = Header::opened(cx, &main);
        switch_to(&header, cx, "side");
        let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
        let token = std::rc::Rc::new(std::cell::RefCell::new(None));
        let seen = token.clone();
        let _watch = cx.update(|cx| {
            cx.observe(&header.operations, move |tracker, cx| {
                let running = tracker.read(cx).running().iter().find(|operation| operation.options().exclusive);
                if let Some(operation) = running {
                    *seen.borrow_mut() = Some(operation.cancel_token().clone());
                }
            })
        });
        let stash = main.join(".git/refs/stash");
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name: &str| {
            if name == "index:install" && stash.exists() {
                token.borrow().as_ref().unwrap().cancel();
            }
            // (the changes can't come back: it fails before anything of the stash is applied)
            (name == "stash-apply:checked" && !comes_back).then_some(false)
        })));
        header.accept(cx, &dialog);
        header.settle(cx);
        sgd_core::native_write::set_failpoint(None);
        assert!(!header.has_error(cx), "{}", header.error_details(cx));
        let notice = header.notice(cx).unwrap_or_default();
        let said = if comes_back {
            "Switch cancelled. Your changes are back."
        } else {
            "Cancelled. Your changes are in the stash “"
        };
        assert!(notice.starts_with(said), "{notice}");
        assert_eq!(cli(&main, &["branch", "--show-current"]), "main");
        let left = (cli(&main, &["status", "--porcelain"]), cli(&main, &["stash", "list"]).lines().count());
        assert_eq!(left, if comes_back { ("M README.md".to_string(), 0) } else { (String::new(), 1) });
        let offered: Vec<_> =
            header.operations.read_with(cx, |o, _| o.notice_actions().iter().map(|a| a.label.to_string()).collect());
        assert_eq!(offered, if comes_back { vec![] } else { vec!["Bring them back"] });
        if !comes_back {
            let window = cx.add_empty_window();
            window.update(|window, cx| {
                header.operations.update(cx, |o, cx| o.run_notice_action("Bring them back", window, cx))
            });
            the_changes_are_back(&header, cx, &main);
        }
    }
}

fn the_changes_are_back(header: &Header, cx: &mut TestAppContext, main: &Path) {
    header.settle(cx);
    assert!(!header.has_error(cx), "{}", header.error_details(cx));
    let notice = header.notice(cx).unwrap_or_default();
    let list = cli(main, &["stash", "list"]);
    assert_eq!(notice, "Applied and deleted “Before switching to side”", "the stashes: {list}");
    let left = (cli(main, &["status", "--porcelain"]), cli(main, &["stash", "list"]));
    assert_eq!(left, ("M README.md".to_string(), String::new()));
}

/// A switch that fails after the stash, with changes that can't come back at once: a button beside the error brings them.
#[gpui::test]
fn a_failed_switch_offers_to_bring_the_changes_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("offer_back");
    let main = init(&sandbox, "offer_back");
    cli(&main, &["branch", "side"]);
    sandbox.write(&main, "README.md", "# mine\n");
    let header = Header::opened(cx, &main);
    switch_to(&header, cx, "side");
    let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
    let (stash, lock) = (main.join(".git/refs/stash"), main.join(".git/HEAD.lock"));
    let made = lock.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name: &str| {
        if name == "index:install" && stash.exists() {
            std::fs::write(&made, "").unwrap();
        }
        (name == "stash-apply:checked").then_some(false)
    })));
    header.accept(cx, &dialog);
    header.settle(cx);
    sgd_core::native_write::set_failpoint(None);
    std::fs::remove_file(&lock).expect("the premise: HEAD was locked");
    assert!(header.error_details(cx).contains("safe in the stash “Before switching to side”"));
    let label = header.operations.read_with(cx, |o, _| o.error_action().map(|action| action.label.to_string()));
    assert_eq!(label.as_deref(), Some("Bring them back"), "{}", header.error_details(cx));
    let window = cx.add_empty_window();
    window.update(|window, cx| header.operations.update(cx, |o, cx| o.run_error_action(window, cx)));
    the_changes_are_back(&header, cx, &main);
    assert!(header.operations.read_with(cx, |o, _| o.error_action().is_none()));
}

// ---- A switch that needs large files (Git LFS) from a server: whatever ends the download, the person's changes are where
// they were.

/// The large file of `side`, and its id.
/// `ann:not-a-real-password`, as Basic has them.
/// `main` and `side`; `side` has a large file, which only the server at `port` can give, and a file of its own that is
/// ignored on `main`. With `changes`, the person has a staged, an unstaged and a new file on `main`.
fn a_branch_with_a_large_file(sandbox: &Sandbox, port: u16, changes: bool) -> PathBuf {
    let main = init(sandbox, "large");
    sandbox.write(&main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    commit(sandbox, &main, ".gitignore", "*.local\n", "Large files");
    cli(&main, &["switch", "--quiet", "-c", "side"]);
    // (no filter is set up yet, so the pointer is stored as it is written)
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
    commit(sandbox, &main, "big.bin", &pointer, "Side");
    cli(&main, &["switch", "--quiet", "main"]);
    cli(&main, &["remote", "add", "origin", &format!("http://127.0.0.1:{port}/r.git")]);
    if changes {
        sandbox.write(&main, "staged.txt", "staged\n");
        cli(&main, &["add", "staged.txt"]);
        sandbox.write(&main, "README.md", "# unstaged\n");
        sandbox.write(&main, "new.txt", "new\n");
    }
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        cli(&main, &["config", key, value]);
    }
    main
}

/// HEAD, what is changed and how, what the changed files hold, and the stashes.
fn as_left(main: &Path) -> (String, String, Vec<Option<String>>, String) {
    let held = ["README.md", "staged.txt", "new.txt"].map(|name| std::fs::read_to_string(main.join(name)).ok());
    (
        cli(main, &["branch", "--show-current"]),
        cli(main, &["status", "--porcelain"]),
        held.to_vec(),
        cli(main, &["stash", "list"]),
    )
}

/// Switches to `side`: a switch without changes, "Stash and switch" or "Bring changes".
fn switch_needing_large(header: &Header, cx: &mut TestAppContext, changes: bool, bring: bool) {
    switch_to(header, cx, "side");
    if changes {
        let dialog = header.dialog::<SwitchWithChangesDialog>(cx);
        if bring {
            accept_secondary(header, cx, &dialog);
        } else {
            header.accept(cx, &dialog);
        }
    }
}

const WAYS: [(&str, bool, bool); 3] = [("clean", false, false), ("stash", true, false), ("bring", true, true)];

#[gpui::test]
fn a_large_file_that_cannot_be_downloaded_leaves_the_changes_in_place(cx: &mut TestAppContext) {
    for (way, changes, bring) in WAYS {
        let sandbox = Sandbox::new(&format!("largegone{way}"));
        let main = a_branch_with_a_large_file(&sandbox, large_file_server(LargeServer::Gone).0, changes);
        let before = as_left(&main);
        let header = Header::opened(cx, &main);
        switch_needing_large(&header, cx, changes, bring);
        header.settle(cx);
        let kind = if changes && !bring { Download::Stashed } else { Download::Checkout };
        assert_eq!(header.ended_downloads_for(cx), Some(kind), "{way}");
        assert!(header.has_error(cx), "{way}");
        let said = header.error_details(cx);
        assert!(said.contains("big.bin") && said.contains("Nothing was changed"), "{way}: {said}");
        assert_eq!(as_left(&main), before, "{way}");
    }
}

#[gpui::test]
fn a_cancelled_download_of_a_large_file_leaves_the_changes_in_place(cx: &mut TestAppContext) {
    for (way, changes, bring) in WAYS {
        let sandbox = Sandbox::new(&format!("largestop{way}"));
        let (port, asked) = large_file_server(LargeServer::Stalls);
        let main = a_branch_with_a_large_file(&sandbox, port, changes);
        let before = as_left(&main);
        let header = Header::opened(cx, &main);
        // The download runs on the test thread: the token the Cancel button cancels is cancelled from another one.
        let done = Rc::new(std::cell::Cell::new(false));
        let _cancel = cx.update(|cx| {
            cx.subscribe(&header.operations, move |tracker, _: &sgd_workspace::operations::OperationEvent, cx| {
                let running = tracker.read(cx).running().iter().find(|op| op.text().contains("witch"));
                if let Some(operation) = running.filter(|_| !done.replace(true)) {
                    let (token, asked) = (operation.cancel_token().clone(), asked.clone());
                    std::thread::spawn(move || {
                        while !asked.load(std::sync::atomic::Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        token.cancel();
                    });
                }
            })
        });
        switch_needing_large(&header, cx, changes, bring);
        header.settle(cx);
        assert!(!header.has_error(cx), "{way}: {}", header.error_details(cx));
        assert_eq!(header.notice(cx).as_deref(), Some("Switch cancelled. Nothing was changed."), "{way}");
        assert_eq!(as_left(&main), before, "{way}");
    }
}

#[gpui::test]
fn a_sign_in_for_a_large_file_is_asked_before_anything_is_stashed(cx: &mut TestAppContext) {
    for (way, changes, bring) in WAYS {
        for sign_in in [false, true] {
            let what = format!("{way}, signing in: {sign_in}");
            let sandbox = Sandbox::new(&format!("largesign{way}{sign_in}"));
            let main = a_branch_with_a_large_file(&sandbox, large_file_server(LargeServer::SignIn).0, changes);
            let before = as_left(&main);
            let header = Header::opened(cx, &main);
            switch_needing_large(&header, cx, changes, bring);
            let dialog = header.dialog::<sgd_workspace::signin::CredentialsDialog>(cx);
            assert_eq!(as_left(&main), before, "{what}: while the question is open");
            if !sign_in {
                header.cancel(cx, &dialog);
                header.settle(cx);
                assert!(!header.has_error(cx), "{what}: {}", header.error_details(cx));
                assert_eq!(header.notice(cx).as_deref(), Some("Switch cancelled. Nothing was changed."), "{what}");
                assert_eq!(as_left(&main), before, "{what}");
                continue;
            }
            dialog.update(cx, |dialog, _| {
                dialog.set_username("ann");
                dialog.set_secret(sgd_workspace::secret::Secret::from_text("not-a-real-password"));
                dialog.set_save(false);
            });
            header.accept(cx, &dialog);
            header.settle(cx);
            assert!(!header.has_error(cx), "{what}: {}", header.error_details(cx));
            assert_eq!(cli(&main, &["branch", "--show-current"]), "side", "{what}");
            assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE, "{what}");
            assert_eq!(cli(&main, &["stash", "list"]).lines().count(), usize::from(changes && !bring), "{what}");
        }
    }
}

/// A pull whose new commit has a large file, which only the server can give. The download comes after the fetch, before
/// anything here is written.
#[gpui::test]
fn a_pull_downloads_large_files_and_leaves_everything_when_it_cannot(cx: &mut TestAppContext) {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Case {
        Gone,
        Cancelled,
        SignInRefused,
        SignInGiven,
    }
    for case in [Case::Gone, Case::Cancelled, Case::SignInRefused, Case::SignInGiven] {
        let what = format!("{case:?}");
        let sandbox = Sandbox::new(&format!("largepull{what}"));
        let (port, asked) = large_file_server(match case {
            Case::Gone => LargeServer::Gone,
            Case::Cancelled => LargeServer::Stalls,
            _ => LargeServer::SignIn,
        });
        let (origin, main) = published(&sandbox, &format!("largepull{what}"));
        let other = clone_of(&sandbox, &origin, &format!("largepull{what}-other"));
        // (no filter is set up there, so the pointer is stored as it is written)
        let pointer =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
        sandbox.write(&other, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
        cli(&other, &["add", ".gitattributes"]);
        commit(&sandbox, &other, "big.bin", &pointer, "Big");
        cli(&other, &["push", "--quiet", "origin", "main"]);
        cli(&main, &["config", "lfs.url", &format!("http://127.0.0.1:{port}/r.git/info/lfs")]);
        sandbox.write(&main, "staged.txt", "staged\n");
        cli(&main, &["add", "staged.txt"]);
        sandbox.write(&main, "new.txt", "new\n");
        for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
            cli(&main, &["config", key, value]);
        }
        let before = (cli(&main, &["rev-parse", "HEAD"]), as_left(&main));
        let left = || (cli(&main, &["rev-parse", "HEAD"]), as_left(&main));
        let header = Header::opened(cx, &main);
        let done = Rc::new(std::cell::Cell::new(false));
        let _cancel = (case == Case::Cancelled).then(|| {
            cx.update(|cx| {
                cx.subscribe(&header.operations, move |tracker, _: &sgd_workspace::operations::OperationEvent, cx| {
                    let running = tracker.read(cx).running().iter().find(|op| op.text().contains("ull"));
                    if let Some(operation) = running.filter(|_| !done.replace(true)) {
                        let (token, asked) = (operation.cancel_token().clone(), asked.clone());
                        std::thread::spawn(move || {
                            while !asked.load(std::sync::atomic::Ordering::SeqCst) {
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                            token.cancel();
                        });
                    }
                })
            })
        });
        assert!(header.execute(cx, ids::PULL), "{what}");
        if matches!(case, Case::SignInRefused | Case::SignInGiven) {
            let dialog = header.dialog::<sgd_workspace::signin::CredentialsDialog>(cx);
            assert_eq!(left(), before, "{what}: while the question is open");
            if case == Case::SignInRefused {
                header.cancel(cx, &dialog);
            } else {
                dialog.update(cx, |dialog, _| {
                    dialog.set_username("ann");
                    dialog.set_secret(sgd_workspace::secret::Secret::from_text("not-a-real-password"));
                    dialog.set_save(false);
                });
                header.accept(cx, &dialog);
            }
        }
        header.settle(cx);
        assert_eq!(header.ended_downloads_for(cx), Some(Download::Pull), "{what}");
        match case {
            Case::SignInGiven => {
                assert!(!header.has_error(cx), "{what}: {}", header.error_details(cx));
                assert_eq!(header.notice(cx).as_deref(), Some("Pull completed"), "{what}");
                assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE, "{what}");
                assert_eq!(std::fs::read_to_string(main.join("new.txt")).unwrap(), "new\n", "{what}");
                continue;
            }
            Case::Gone => {
                assert!(header.has_error(cx), "{what}");
                let said = header.error_details(cx);
                assert!(said.contains("big.bin"), "{what}: {said}");
            }
            Case::Cancelled | Case::SignInRefused => {
                assert!(!header.has_error(cx), "{what}: {}", header.error_details(cx));
                assert_eq!(header.notice(cx).as_deref(), Some("Cancelled"), "{what}");
            }
        }
        assert_eq!(left(), before, "{what}");
        assert!(!main.join("big.bin").exists(), "{what}");
    }
}

/// The download goes, the changes are stashed, and then the switch is refused (an ignored file is in the way): the changes
/// come back, staged as they were.
#[gpui::test]
fn a_switch_that_fails_after_the_stash_brings_the_changes_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("largeback");
    let (port, _) = large_file_server(LargeServer::SignIn);
    let main = a_branch_with_a_large_file(&sandbox, port, false);
    for (key, value) in [("filter.lfs.process", ""), ("filter.lfs.required", "false")] {
        cli(&main, &["config", key, value]);
    }
    cli(&main, &["switch", "--quiet", "side"]);
    sandbox.write(&main, "my.local", "side\n");
    cli(&main, &["add", "--force", "my.local"]);
    cli(&main, &["commit", "--quiet", "-m", "A file that main ignores"]);
    cli(&main, &["switch", "--quiet", "main"]);
    cli(&main, &["config", "--unset", "remote.origin.url"]);
    // the large file is here already, so the switch asks nobody
    let store = main.join(".git/lfs/objects").join(&LARGE_ID[..2]).join(&LARGE_ID[2..4]);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join(LARGE_ID), LARGE).unwrap();
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        cli(&main, &["config", key, value]);
    }
    sandbox.write(&main, "my.local", "mine\n");
    sandbox.write(&main, "staged.txt", "staged\n");
    cli(&main, &["add", "staged.txt"]);
    sandbox.write(&main, "README.md", "# unstaged\n");
    sandbox.write(&main, "new.txt", "new\n");
    let before = as_left(&main);
    let header = Header::opened(cx, &main);
    switch_needing_large(&header, cx, true, false);
    header.settle(cx);
    assert!(header.has_error(cx));
    let said = header.error_details(cx);
    assert!(said.contains("my.local") && !said.contains("stash"), "{said}");
    assert_eq!(as_left(&main), before);
    assert_eq!(std::fs::read_to_string(main.join("my.local")).unwrap(), "mine\n");
}

// ---------------------------------------------------------------------------------------------- Download LFS files

/// A checkout whose `big.bin` holds only its pointer, as after a clone without the contents.
fn a_checkout_with_a_pointer(sandbox: &Sandbox, port: u16) -> PathBuf {
    let main = init(sandbox, "pointer");
    sandbox.write(&main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    cli(&main, &["add", ".gitattributes"]);
    // (no filter is set up yet, so the pointer is stored as it is written)
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
    commit(sandbox, &main, "big.bin", &pointer, "Big");
    cli(&main, &["remote", "add", "origin", &format!("http://127.0.0.1:{port}/r.git")]);
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        cli(&main, &["config", key, value]);
    }
    main
}

fn buttons(header: &Header, cx: &mut TestAppContext) -> Vec<String> {
    header.operations.read_with(cx, |o, _| o.notice_actions().iter().map(|action| action.label.to_string()).collect())
}

/// The button is there while a file holds only its pointer; it and the command download, can be cancelled and ask to sign
/// in: this is what a person uses after "asks for a sign-in".
#[gpui::test]
fn download_lfs_files_has_a_button_while_there_is_something_to_get(cx: &mut TestAppContext) {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Case {
        Gives,
        Gone,
        Cancelled,
        SignInRefused,
        SignInGiven,
    }
    for case in [Case::Gives, Case::Gone, Case::Cancelled, Case::SignInRefused, Case::SignInGiven] {
        let what = format!("{case:?}");
        let sandbox = Sandbox::new(&format!("lfsdownload{what}"));
        let (port, asked) = large_file_server(match case {
            Case::Gives => LargeServer::Gives,
            Case::Gone => LargeServer::Gone,
            Case::Cancelled => LargeServer::Stalls,
            _ => LargeServer::SignIn,
        });
        let main = a_checkout_with_a_pointer(&sandbox, port);
        let held = || std::fs::read_to_string(main.join("big.bin")).unwrap();
        let pointer = held();
        let header = Header::opened(cx, &main);
        assert!(pump(cx, |cx| buttons(&header, cx) == ["Download LFS files"]), "{what}: no button");
        assert_eq!(header.notice(cx), None, "{what}: the path stays");
        let _cancel =
            (case == Case::Cancelled).then(|| large::cancel_once_asked(&header.operations, cx, asked, "Download"));
        if case == Case::Gives {
            let operations = header.operations.clone();
            let window = cx.add_empty_window();
            window.update(|window, cx| {
                operations.update(cx, |tracker, cx| tracker.run_notice_action("Download LFS files", window, cx))
            });
        } else {
            assert!(header.execute(cx, ids::DOWNLOAD_LFS), "{what}");
        }
        if matches!(case, Case::SignInRefused | Case::SignInGiven) {
            let dialog = header.dialog::<sgd_workspace::signin::CredentialsDialog>(cx);
            assert_eq!(held(), pointer, "{what}: while the question is open");
            if case == Case::SignInRefused {
                header.cancel(cx, &dialog);
            } else {
                dialog.update(cx, |dialog, _| {
                    dialog.set_username("ann");
                    dialog.set_secret(sgd_workspace::secret::Secret::from_text("not-a-real-password"));
                    dialog.set_save(false);
                });
                header.accept(cx, &dialog);
            }
        }
        header.settle(cx);
        assert_eq!(header.ended_downloads_for(cx), Some(Download::Checkout), "{what}");
        drain(cx, 20);
        let got = matches!(case, Case::Gives | Case::SignInGiven);
        assert_eq!(held(), if got { LARGE.to_string() } else { pointer.clone() }, "{what}");
        assert_eq!(header.has_error(cx), case == Case::Gone, "{what}: {}", header.error_details(cx));
        match case {
            Case::Gives | Case::SignInGiven => {
                assert_eq!(header.notice(cx).as_deref(), Some("Downloaded 1 LFS file"), "{what}")
            }
            Case::Cancelled => {
                assert_eq!(header.notice(cx).as_deref(), Some("Cancelled. The files that arrived stay."), "{what}");
                let short = header.operations.read_with(cx, |o, _| o.notice_short().cloned());
                assert_eq!(short.as_deref(), Some("Download cancelled"), "{what}")
            }
            _ => {}
        }
        let left: &[&str] = if got { &[] } else { &["Download LFS files"] };
        assert!(pump(cx, |cx| buttons(&header, cx) == left), "{what}: {:?}", buttons(&header, cx));
    }
}

/// Without large files there is no button, and the command says that there is nothing to get.
#[gpui::test]
fn download_lfs_files_with_nothing_to_get_says_so(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfsnothing");
    let checkout = sandbox.repository("plain", &[("a.txt", "one\n")]);
    let header = Header::opened(cx, &checkout);
    drain(cx, 20);
    assert_eq!(buttons(&header, cx), Vec::<String>::new());
    assert!(header.execute(cx, ids::DOWNLOAD_LFS));
    header.settle(cx);
    assert_eq!(header.notice(cx).as_deref(), Some("No LFS files to download"));
}

/// Closing the repository takes the button away.
#[gpui::test]
fn closing_the_repository_takes_the_download_button_away(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfsclose");
    let main = a_checkout_with_a_pointer(&sandbox, 9);
    let header = Header::opened(cx, &main);
    assert!(pump(cx, |cx| buttons(&header, cx) == ["Download LFS files"]), "no button");
    header.controller.update(cx, |controller, cx| controller.close(cx));
    drain(cx, 20);
    assert_eq!(buttons(&header, cx), Vec::<String>::new());
}

/// A look for pointer files that a test holds back: what each was asked to look at, its Cancel and the answer it waits
/// for.
#[derive(Default, Clone)]
struct HeldLooks(Arc<std::sync::Mutex<Vec<HeldLook>>>);

struct HeldLook {
    folder: String,
    cancel: Cancel,
    answer: Option<futures::channel::oneshot::Sender<anyhow::Result<Vec<String>>>>,
}

impl HeldLooks {
    fn set_on(&self, header: &Header, cx: &mut TestAppContext) {
        let held = self.0.clone();
        let look: sgd_workspace::header::LargeFilesLook = Arc::new(move |_, location, cancel| {
            let (answer, waits) = futures::channel::oneshot::channel();
            let folder = name_of(location.worktree_path.as_deref().expect("a checkout"));
            held.lock().unwrap().push(HeldLook { folder, cancel, answer: Some(answer) });
            Box::pin(async move { waits.await.unwrap_or_else(|_| Ok(Vec::new())) })
        });
        header.actions.update(cx, |actions, _| actions.set_large_files_look(look));
    }

    fn folders(&self) -> Vec<String> {
        self.0.lock().unwrap().iter().map(|look| look.folder.clone()).collect()
    }

    fn cancelled(&self, index: usize) -> bool {
        self.0.lock().unwrap()[index].cancel.is_cancelled()
    }

    /// The look finds that many files. (It may be gone by now.)
    fn found(&self, index: usize, count: usize) {
        let answer = self.0.lock().unwrap()[index].answer.take().expect("not answered yet");
        let _ = answer.send(Ok(vec!["big.bin".to_string(); count]));
    }
}

fn write_begins(header: &Header, cx: &mut TestAppContext) -> OperationHandle {
    let write = header.operations.update(cx, |o, cx| o.start("Writing…", OperationOptions::WRITE, cx));
    drain(cx, 20);
    write.expect("no other write runs")
}

fn write_ends(header: &Header, cx: &mut TestAppContext, write: OperationHandle) {
    header.operations.update(cx, |o, cx| o.complete(write.id(), None, Vec::new(), cx));
    drain(cx, 20);
}

/// A look that runs is cancelled when a write begins, so that it takes nothing from the write; the write's end looks
/// again.
#[gpui::test]
fn a_look_for_large_files_is_cancelled_when_a_write_begins(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfslookwrite");
    let main = a_checkout_with_a_pointer(&sandbox, 9);
    let header = Header::opened(cx, &main);
    let looks = HeldLooks::default();
    looks.set_on(&header, cx);
    let write = write_begins(&header, cx);
    write_ends(&header, cx, write);
    assert_eq!(looks.folders(), ["pointer"]);
    assert!(!looks.cancelled(0));
    let write = write_begins(&header, cx);
    assert!(looks.cancelled(0), "the look runs beside the write");
    assert_eq!(looks.folders().len(), 1, "no look while the write runs");
    write_ends(&header, cx, write);
    assert_eq!(looks.folders().len(), 2);
    assert!(!looks.cancelled(1));
}

/// Opening another checkout cancels the look of the first, and what it found never shows there.
#[gpui::test]
fn what_a_look_found_never_shows_in_another_checkout(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfslookother");
    let first = a_checkout_with_a_pointer(&sandbox, 9);
    let second = sandbox.repository("second", &[("a.txt", "one\n")]);
    let header = Header::opened(cx, &first);
    let looks = HeldLooks::default();
    looks.set_on(&header, cx);
    let write = write_begins(&header, cx);
    write_ends(&header, cx, write);
    header.open(cx, &second);
    drain(cx, 20);
    assert_eq!(looks.folders(), ["pointer", "second"]);
    assert!(looks.cancelled(0), "the first look goes on");
    looks.found(0, 3);
    drain(cx, 20);
    assert_eq!(buttons(&header, cx), Vec::<String>::new(), "the first checkout's count");
    looks.found(1, 1);
    drain(cx, 20);
    assert_eq!(buttons(&header, cx), ["Download LFS files"]);
}

/// A repository that is only read has the files, but no button for what cannot be done there.
#[gpui::test]
fn no_download_button_where_the_repository_is_only_read(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lfsreadonly");
    let main = a_checkout_with_a_pointer(&sandbox, 9);
    cli(&main, &["refs", "migrate", "--ref-format=reftable"]);
    let (header, git) = Header::opened_with(cx, &main);
    let location = git.open(&main).unwrap();
    assert_eq!(git.large_files_not_here(&location, &Cancel::new()).unwrap(), ["big.bin"]);
    header.settle(cx);
    drain(cx, 100);
    assert_eq!(buttons(&header, cx), Vec::<String>::new());
    assert!(!header.execute(cx, ids::DOWNLOAD_LFS));
    let reason = header
        .commands
        .read_with(cx, |commands, _| commands.get(ids::DOWNLOAD_LFS).map(|command| command.tooltip().to_string()));
    assert_eq!(reason.as_deref(), git.write_blocked(&location, sgd_core::WriteKind::DownloadLargeFiles));
}

// ---- The app's controls while large files come for a running write. (The download itself runs on the test's thread, so
// an operation stands in for it that says what the engine says.)

#[gpui::test]
fn while_large_files_come_the_controls_that_cannot_stop_the_operation_work(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("besidedownload");
    let (_origin, main) = published(&sandbox, "besidedownload");
    cli(&main, &["branch", "other"]);
    let header = Header::opened(cx, &main);
    let composer = header.shell.read_with(cx, |shell, _| shell.composer().clone());
    composer.update(cx, |composer, cx| composer.set_message("Meanwhile", cx));
    let watched = [
        changes_commands::STAGE_ALL,
        changes_commands::COMMIT,
        ids::NEW_BRANCH,
        ids::FETCH,
        ids::SWITCH_BRANCH,
        ids::MERGE_BRANCH,
        ids::PULL,
        ids::PUSH,
        ids::NEW_WORKTREE,
        ids::DOWNLOAD_LFS,
    ];
    let tooltip = |cx: &mut TestAppContext, id: &str| {
        header.commands.read_with(cx, |registry, _| registry.get(id).map(|c| c.tooltip().to_string()).unwrap())
    };
    let kinds = [
        (Download::Checkout, &[changes_commands::STAGE_ALL, changes_commands::COMMIT, ids::NEW_BRANCH, ids::FETCH][..]),
        (Download::Stash, &[ids::NEW_BRANCH, ids::FETCH][..]),
        (Download::Merge, &[ids::FETCH][..]),
        (Download::Pull, &[][..]),
    ];
    for (round, (kind, free)) in kinds.into_iter().enumerate() {
        sandbox.write(&main, &format!("own{round}.txt"), "own\n");
        header.controller.update(cx, |controller, cx| controller.refresh(true, cx));
        header.settle(cx);
        let download = header.operations.update(cx, |tracker, cx| {
            tracker.start("Switching to other…", OperationOptions::UNCANCELLABLE_WRITE, cx).unwrap()
        });
        download.downloads_for(Some(kind));
        let clock = sgd_workspace::threading::ManualClock::new();
        let progress =
            GitOperationProgress::new(clock.as_ref(), download.clone(), "Switching to other", false, false, None);
        progress.report(sgd_core::Progress::phase(sgd_core::Progress::LARGE_FILES, true));
        drain(cx, 30);
        for id in watched {
            // (something staged for Commit; the rest is as the repository is)
            if id == changes_commands::COMMIT {
                continue;
            }
            if free.contains(&id) {
                assert!(header.can_execute(cx, id), "{kind:?}: {id}: {}", tooltip(cx, id));
            } else {
                assert!(!header.can_execute(cx, id), "{kind:?}: {id}");
            }
        }
        for id in [ids::SWITCH_BRANCH, ids::PULL] {
            assert!(
                tooltip(cx, id).starts_with("Large files are still being downloaded."),
                "{kind:?}: {}",
                tooltip(cx, id)
            );
        }
        assert_eq!(
            header.title.read_with(cx, |title, cx| title.can_switch_branch(cx)),
            free.contains(&ids::NEW_BRANCH)
        );
        assert!(!header.title.read_with(cx, |title, cx| title.can_switch(cx)), "{kind:?}");
        if kind == Download::Checkout {
            // stage and commit, as a person does
            let commits = cli(&main, &["rev-list", "--count", "HEAD"]);
            assert!(header.execute(cx, changes_commands::STAGE_ALL));
            assert!(
                pump(cx, |cx| header.can_execute(cx, changes_commands::COMMIT)),
                "{}",
                tooltip(cx, changes_commands::COMMIT)
            );
            assert!(header.execute(cx, changes_commands::COMMIT));
            assert!(pump(cx, |_| cli(&main, &["rev-list", "--count", "HEAD"]) != commits), "no commit");
            assert!(pump(cx, |cx| header.operations.read_with(cx, |o, _| o.running().len() == 1)));
            // a new branch, and a fetch
            assert!(header.execute(cx, ids::NEW_BRANCH));
            let dialog = header.dialog::<NewBranchDialog>(cx);
            let name = dialog.read_with(cx, |dialog, _| dialog.name);
            header.set_text(cx, &dialog, name, "beside");
            header.accept(cx, &dialog);
            assert!(pump(cx, |_| cli(&main, &["branch", "--show-current"]) == "beside"));
            assert!(pump(cx, |cx| header.operations.read_with(cx, |o, _| o.running().len() == 1)));
            assert!(header.execute(cx, ids::FETCH));
            assert!(pump(cx, |cx| header.operations.read_with(cx, |o, _| o.running().len() == 1)));
            assert!(!header.has_error(cx), "{}", header.error_details(cx));
            // an error beside the download is shown, not kept back
            let status = header.shell.read_with(cx, |shell, _| shell.status().clone());
            header.operations.update(cx, |tracker, cx| {
                tracker.report_error(sgd_workspace::operations::OperationError::from_text("no", None), cx);
            });
            drain(cx, 30);
            assert!(status.read_with(cx, |status, _| status.is_error()));
            header.operations.update(cx, |tracker, cx| tracker.dismiss_error(cx));
        }
        // the writing begins: as with any write
        progress.report(sgd_core::Progress::phase("Updating files", true));
        drain(cx, 30);
        for id in watched {
            assert!(!header.can_execute(cx, id), "{kind:?} writing: {id}");
        }
        assert_eq!(tooltip(cx, ids::SWITCH_BRANCH), WAIT_FOR_WRITE, "{kind:?}");
        header.operations.update(cx, |tracker, cx| tracker.complete(download.id(), None, Vec::new(), cx));
        header.settle(cx);
    }
}

// ---------------------------------------------------------------------------- a new worktree and a merge that ask

/// A repository on main with a branch "big" whose one file is large and is not here; its server is at `port`.
fn a_large_file_on_another_branch(sandbox: &Sandbox, port: u16) -> PathBuf {
    let main = init(sandbox, "asks");
    cli(&main, &["switch", "--quiet", "-c", "big"]);
    sandbox.write(&main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    cli(&main, &["add", ".gitattributes"]);
    // (no filter is set up yet, so the pointer is stored as it is written)
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
    commit(sandbox, &main, "big.bin", &pointer, "Big");
    cli(&main, &["switch", "--quiet", "main"]);
    cli(&main, &["config", "lfs.url", &format!("http://127.0.0.1:{port}/r.git/info/lfs")]);
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        cli(&main, &["config", key, value]);
    }
    main
}

/// A new worktree and a merge download large files: what the server asks is asked, and then they are done; a dialog
/// that is cancelled leaves everything as it was.
#[gpui::test]
fn a_new_worktree_and_a_merge_ask_what_the_server_of_large_files_asks(cx: &mut TestAppContext) {
    #[derive(Debug, PartialEq)]
    enum Question {
        SignIn,
        HostKey,
        Cancelled,
    }
    for merge in [false, true] {
        for question in [Question::SignIn, Question::HostKey, Question::Cancelled] {
            if merge && question != Question::SignIn {
                continue;
            }
            let what = format!("merge {merge}, {question:?}");
            let sandbox = Sandbox::new(&format!("asks{merge}{question:?}"));
            let server = if question == Question::HostKey { LargeServer::AsksOnce } else { LargeServer::SignIn };
            let (port, _asked) = large_file_server(server);
            let main = a_large_file_on_another_branch(&sandbox, port);
            let before = (cli(&main, &["rev-parse", "HEAD"]), cli(&main, &["worktree", "list", "--porcelain"]));
            let header = Header::opened(cx, &main);
            if question == Question::HostKey {
                large::ask_about_the_host_key(&header.title, cx);
            }
            let folder;
            if merge {
                let actions = header.title.read_with(cx, |title, _| title.actions().cloned()).expect("actions");
                actions.update(cx, |actions, cx| actions.merge_named("big".into(), cx));
                let confirm = header.dialog::<ConfirmationDialog>(cx);
                header.accept(cx, &confirm);
                folder = main.clone();
            } else {
                assert!(header.execute(cx, ids::NEW_WORKTREE));
                let create = header.dialog::<NewWorktreeDialog>(cx);
                let branch = create.read_with(cx, |d, _| d.branch);
                assert!(pump(cx, |cx| create.read_with(cx, |d, _| !d.dialog().is_loading())));
                header.set_text(cx, &create, branch, "big");
                folder = PathBuf::from(create.read_with(cx, |d, _| d.folder_text()));
                header.accept(cx, &create);
            }
            match question {
                Question::HostKey => {
                    let dialog = header.dialog::<sgd_workspace::signin::UnknownHostDialog>(cx);
                    header.accept(cx, &dialog);
                }
                _ => {
                    let dialog = header.dialog::<sgd_workspace::signin::CredentialsDialog>(cx);
                    if question == Question::Cancelled {
                        header.cancel(cx, &dialog);
                    } else {
                        large::type_the_sign_in(&dialog, cx);
                        header.accept(cx, &dialog);
                    }
                }
            }
            header.settle(cx);
            assert!(!header.has_error(cx), "{what}: {}", header.error_details(cx));
            if question == Question::Cancelled {
                assert!(!folder.exists(), "{what}");
                let after = (cli(&main, &["rev-parse", "HEAD"]), cli(&main, &["worktree", "list", "--porcelain"]));
                assert_eq!(after, before, "{what}");
            } else {
                assert_eq!(std::fs::read_to_string(folder.join("big.bin")).unwrap(), LARGE, "{what}");
            }
        }
    }
}
