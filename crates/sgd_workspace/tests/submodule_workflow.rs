//! Port of `SubmoduleWorkflowTests.cs`: submodules as sub-repositories, against real Git: the Changes rows (what can be
//! staged), the detail shown instead of Git's "Subproject commit" diff, the Submodules list and its on-demand reads,
//! opening a submodule and going back, and the writes (initialize, check out the recorded or the latest commit, stage
//! the new commit, add, remove), each checked with the Git command line.
//!
//! The harness is the part of `HeaderHarness` these tests use (as in `header.rs`). Deviations from the C# tests: a
//! command's handler has no parameter in the Rust port, so the row button's "can execute" is checked through
//! `ChangesActions::file_stage_reason` (the state a view reads for the row's own button), and a command runs
//! detached: the test waits for the operation to end (`settle`) where C# awaited `Finish`.

mod common;
#[path = "common/large.rs"]
mod large;
#[path = "../../sgd_core/tests/common/renaming_server.rs"]
mod renaming;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AppContext as _, Entity, TestAppContext};
use sgd_core::Git;
use sgd_workspace::commands::{CommandRegistry, changes_commands, submodule_commands as ids};
use sgd_workspace::dialogs::form::edit;
use sgd_workspace::dialogs::{
    AnyDialog, ConfirmationDialog, DialogDefault, DialogModel, DialogService, FieldId, FormModel,
};
use sgd_workspace::operations::OperationTracker;
use sgd_workspace::platform::OsInfo;
use sgd_workspace::selectors::{RepositoryItem, SelectorViewModel};
use sgd_workspace::settings::{PathKeys, SettingsLocation, SettingsStore};
use sgd_workspace::shell::{ShellOptions, ShellViewModel, StatusViewModel, TitleBarViewModel};
use sgd_workspace::workflow::{
    AddSubmoduleDialog, ChangesActions, ChangesWorkflow, FileItem, SubmoduleScan, SubmodulesWorkflow,
    WorkspaceController,
};

use common::{Sandbox, drain, pump, run};

// ---------------------------------------------------------------------------------------------- the harness

struct Header {
    /// Owns the actions the commands run: dropping the shell drops their handlers.
    _shell: Entity<ShellViewModel>,
    controller: Entity<WorkspaceController>,
    operations: Entity<OperationTracker>,
    settings: Entity<SettingsStore>,
    commands: Entity<CommandRegistry>,
    dialogs: Entity<DialogService>,
    title: Entity<TitleBarViewModel>,
    status: Entity<StatusViewModel>,
    changes: Entity<ChangesWorkflow>,
    list: Entity<SubmodulesWorkflow>,
    scan: Entity<SubmoduleScan>,
    changes_actions: Entity<ChangesActions>,
    _settings_folder: Sandbox,
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Header {
    fn new(cx: &mut TestAppContext, git: Git) -> Header {
        let folder = Sandbox::new("submodule-settings");
        let mut settings = SettingsStore::new(SettingsLocation::new(folder.path(&["settings.json"])));
        settings.load();
        // Git's speed-ups start file monitor daemons: off.
        settings.update(|settings| {
            settings.speed_up_git = Some(false);
            settings.speed_up_git_offered = true;
        });
        let shell = cx.new(|cx| {
            ShellViewModel::new(
                ShellOptions {
                    git,
                    watcher: None,
                    settings,
                    comparisons: None,
                    clock: sgd_workspace::threading::ManualClock::new(),
                    os: OsInfo::current(),
                },
                cx,
            )
        });
        shell.update(cx, |shell, cx| {
            shell.attach_header_actions(Rc::new(NoPicker), Rc::new(sgd_workspace::header::NoHeaderHooks), cx);
            shell.start(None, cx);
        });
        let (controller, operations, settings, commands, dialogs, title, status, changes_actions) =
            shell.read_with(cx, |shell, _| {
                (
                    shell.workspace().clone(),
                    shell.operations().clone(),
                    shell.settings().clone(),
                    shell.commands().clone(),
                    shell.dialogs().clone(),
                    shell.title().clone(),
                    shell.status().clone(),
                    shell.changes_actions().clone(),
                )
            });
        let (changes, list, scan) = controller.read_with(cx, |controller, _| {
            (controller.changes().clone(), controller.submodule_list().clone(), controller.submodules().clone())
        });
        let header = Header {
            _shell: shell,
            controller,
            operations,
            settings,
            commands,
            dialogs,
            title,
            status,
            changes,
            list,
            scan,
            changes_actions,
            _settings_folder: folder,
        };
        header.settle(cx);
        header
    }

    /// C#: `OpenSettled`: the checkout is open and the submodule scan and every operation are done.
    fn opened(cx: &mut TestAppContext, checkout: &Path) -> Header {
        Header::opened_with(cx, checkout, common::git())
    }

    fn opened_with(cx: &mut TestAppContext, checkout: &Path, git: Git) -> Header {
        let header = Header::new(cx, git);
        header.open(cx, checkout);
        assert!(pump(cx, |cx| header.is_idle(cx)), "the open did not settle");
        header
    }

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
        self.operations.read_with(cx, |o, _| o.running().is_empty() && !o.is_busy())
            && !self.controller.read_with(cx, |c, _| c.is_opening())
            && !self.scan.read_with(cx, |scan, _| scan.is_busy())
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

    /// A command's tooltip (while it is disabled: the reason).
    fn tooltip(&self, cx: &mut TestAppContext, id: &str) -> String {
        self.commands.read_with(cx, |registry, _| registry.get(id).map(|c| c.tooltip().to_string()).unwrap_or_default())
    }

    fn current_dialog(&self, cx: &mut TestAppContext) -> Option<AnyDialog> {
        self.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned())
    }

    fn dialog<D: DialogModel>(&self, cx: &mut TestAppContext) -> Entity<D> {
        let found = pump(cx, |cx| self.current_dialog(cx).and_then(|dialog| dialog.downcast::<D>()).is_some());
        assert!(
            found,
            "expected {}; error: {:?}",
            std::any::type_name::<D>(),
            self.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone()))
        );
        self.current_dialog(cx).and_then(|dialog| dialog.downcast::<D>()).unwrap()
    }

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

    /// The question before a removal knows what is lost.
    fn counted(&self, cx: &mut TestAppContext, dialog: &Entity<ConfirmationDialog>) {
        assert!(pump(cx, |cx| !dialog.read_with(cx, |dialog, _| dialog.waiting)), "the count did not end");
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

    fn error(&self, cx: &mut TestAppContext) -> Option<String> {
        self.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone()))
    }

    fn notice(&self, cx: &mut TestAppContext) -> Option<String> {
        self.operations.read_with(cx, |o, _| o.notice().map(|n| n.to_string()))
    }

    fn unstaged(&self, cx: &mut TestAppContext) -> Vec<Arc<FileItem>> {
        self.changes.read_with(cx, |changes, _| changes.unstaged().to_vec())
    }

    fn row(&self, cx: &mut TestAppContext, path: &str) -> Arc<FileItem> {
        self.unstaged(cx).into_iter().find(|item| item.path == path).unwrap_or_else(|| panic!("no row for {path}"))
    }

    fn select(&self, cx: &mut TestAppContext, item: &Arc<FileItem>) {
        self.changes.update(cx, |changes, cx| changes.select(Some(item), cx));
        drain(cx, 10);
    }

    fn refresh_in_background(&self, cx: &mut TestAppContext) {
        self.controller.update(cx, |controller, cx| controller.refresh(true, cx));
        self.settle(cx);
    }

    fn refresh(&self, cx: &mut TestAppContext) {
        self.controller.update(cx, |controller, cx| controller.refresh(false, cx));
        self.settle(cx);
    }

    fn open_list(&self, cx: &mut TestAppContext) {
        self.list.update(cx, |list, cx| list.open_list(cx));
    }

    fn select_in_list(&self, cx: &mut TestAppContext, path: &str) {
        self.list.update(cx, |list, cx| list.select_in_list(path, cx));
    }

    /// Waits until `done` holds of the submodules workflow.
    fn until_list(&self, cx: &mut TestAppContext, what: &str, done: impl Fn(&SubmodulesWorkflow) -> bool) {
        let reached = pump(cx, |cx| self.list.read_with(cx, |list, _| done(list)));
        assert!(reached, "timed out waiting for: {what}");
    }
}

struct NoPicker;

impl sgd_workspace::platform::FilePicker for NoPicker {
    fn pick_folder(
        &self,
        _title: &str,
        _start_directory: Option<&str>,
        _cx: &mut gpui::App,
    ) -> gpui::Task<anyhow::Result<Option<String>>> {
        gpui::Task::ready(Ok(None))
    }

    fn pick_file(
        &self,
        _title: &str,
        _start_directory: Option<&str>,
        _filters: &[sgd_workspace::platform::FileFilter],
        _cx: &mut gpui::App,
    ) -> gpui::Task<anyhow::Result<Option<String>>> {
        gpui::Task::ready(Ok(None))
    }

    fn pick_save_file(
        &self,
        _title: &str,
        _suggested_name: Option<&str>,
        _start_directory: Option<&str>,
        _filters: &[sgd_workspace::platform::FileFilter],
        _cx: &mut gpui::App,
    ) -> gpui::Task<anyhow::Result<Option<String>>> {
        gpui::Task::ready(Ok(None))
    }
}

use std::rc::Rc;

// ---------------------------------------------------------------------------------------------- the fixture

/// "platform" with four submodules cloned from local upstreams by `git submodule add`: libs/web three commits ahead
/// on main (not pushed), libs/api with a modified and an untracked file, libs/infra at its recorded commit, and
/// tools/lint not initialized. README.md is modified in the superproject.
struct Fixture {
    sandbox: Sandbox,
    root: PathBuf,
    upstreams: PathBuf,
    web: PathBuf,
    api: PathBuf,
    lint: PathBuf,
}

/// C#: `GitSandbox.Commit`: writes a file and commits it; returns the commit.
fn commit(sandbox: &Sandbox, directory: &Path, file: &str, content: &str, message: &str) -> String {
    sandbox.write(directory, file, content);
    sandbox.commit(directory, message);
    common::head(directory)
}

fn cli(directory: &Path, args: &[&str]) -> String {
    run(directory, args).trim().to_string()
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

fn fixture(name: &str) -> Fixture {
    let sandbox = Sandbox::new(name);
    let upstreams = sandbox.path(&["upstreams"]);
    for name in ["web", "api", "infra", "lint"] {
        let upstream = sandbox.init(&format!("upstreams/{name}"));
        commit(&sandbox, &upstream, "README.md", &format!("# {name}\n"), &format!("Start {name}"));
        commit(&sandbox, &upstream, "src/main.txt", &format!("{name}\n"), &format!("Add the {name} source"));
    }
    let root = sandbox.init("platform");
    commit(&sandbox, &root, "README.md", "# Platform\n", "Start the platform");
    for (name, path) in [("web", "libs/web"), ("api", "libs/api"), ("infra", "libs/infra"), ("lint", "tools/lint")] {
        let upstream = upstreams.join(name);
        run(&root, &["submodule", "add", "--quiet", &upstream.display().to_string(), path]);
    }
    run(&root, &["config", "--file", ".gitmodules", "submodule.libs/web.branch", "main"]);
    run(&root, &["add", "-A"]);
    run(&root, &["commit", "--quiet", "-m", "Add the submodules"]);
    run(&root, &["submodule", "deinit", "--quiet", "--", "tools/lint"]);
    let web = root.join("libs").join("web");
    let api = root.join("libs").join("api");
    let lint = root.join("tools").join("lint");
    for index in 1..=3 {
        commit(
            &sandbox,
            &web,
            &format!("src/new{index}.txt"),
            &format!("{index}\n"),
            &format!("New web commit {index}"),
        );
    }
    // infra detached at the recorded commit, as `git submodule update` leaves it (add leaves the clone on main).
    run(&root.join("libs").join("infra"), &["checkout", "--quiet", "--detach"]);
    std::fs::write(api.join("src").join("main.txt"), "edited inside\n").unwrap();
    std::fs::write(api.join("notes.txt"), "untracked inside\n").unwrap();
    std::fs::write(root.join("README.md"), "# Platform\n\nEdited.\n").unwrap();
    Fixture { sandbox, root, upstreams, web, api, lint }
}

fn short(id: &str) -> &str {
    &id[..8]
}

// ---------------------------------------------------------------------------------------------- tests

// C#: SubmoduleWorkflowTests.Rows_say_what_changed_and_only_what_git_can_stage_is_staged.
#[gpui::test]
fn rows_say_what_changed_and_only_what_git_can_stage_is_staged(cx: &mut TestAppContext) {
    let fixture = fixture("sm-rows");
    let harness = Header::opened(cx, &fixture.root);
    assert!(
        pump(cx, |cx| harness.unstaged(cx).iter().any(|item| item.path == "libs/api" && item.inside_count == Some(2))),
        "the changed-inside count did not arrive"
    );

    let web = harness.row(cx, "libs/web");
    let api = harness.row(cx, "libs/api");
    assert!(web.is_submodule() && web.can_stage() && web.submodule_tag.as_deref() == Some(FileItem::MOVED_CAPTION));
    assert!(api.is_submodule() && !api.can_stage() && api.submodule_tag.as_deref() == Some("2 changed inside"));
    assert!(api.accessible_name().contains("submodule, 2 changed inside"), "{}", api.accessible_name());
    assert!(api.tooltip.contains(FileItem::CHANGED_INSIDE_TOOLTIP), "{}", api.tooltip);
    let paths: Vec<String> = harness.unstaged(cx).iter().map(|item| item.path.clone()).collect();
    assert!(!paths.iter().any(|path| path == "libs/infra" || path == "tools/lint"), "{paths:?}");

    // The row button (disabled: its reason), Stage selected and the keyboard's path: nothing to stage, with the reason.
    assert_eq!(ChangesActions::file_stage_reason(&api), Some(api.stage_blocked_reason()));
    assert_eq!(ChangesActions::file_stage_reason(&web), None);
    harness.select(cx, &api);
    assert!(!harness.can_execute(cx, changes_commands::STAGE_SELECTED));
    assert_eq!(harness.tooltip(cx, changes_commands::STAGE_SELECTED), api.stage_blocked_reason());
    assert_eq!(harness.label(cx, changes_commands::STAGE_SELECTED), "Stage selected files");
    harness.changes_actions.update(cx, |actions, cx| actions.explain_nothing_to_stage(&api, cx));
    assert_eq!(harness.notice(cx), Some(api.stage_blocked_reason()));

    // Stage all: the file and the moved submodule, as `git add` would; the one changed only inside stays.
    assert!(harness.execute(cx, changes_commands::STAGE_ALL));
    harness.settle(cx);
    assert_eq!(lines(&run(&fixture.root, &["diff", "--cached", "--name-only"])), ["README.md", "libs/web"]);
    assert_eq!(cli(&fixture.web, &["rev-parse", "HEAD"]), cli(&fixture.root, &["rev-parse", ":libs/web"]));
    assert!(pump(cx, |cx| harness.unstaged(cx).len() == 1));
    assert_eq!(harness.unstaged(cx)[0].path, "libs/api");
    // With only that row left, Stage all is disabled and says why.
    assert!(!harness.can_execute(cx, changes_commands::STAGE_ALL));
    assert_eq!(harness.tooltip(cx, changes_commands::STAGE_ALL), api.stage_blocked_reason());
}

// C#: SubmoduleWorkflowTests.A_selected_submodule_shows_its_commits_instead_of_a_diff.
#[gpui::test]
fn a_selected_submodule_shows_its_commits_instead_of_a_diff(cx: &mut TestAppContext) {
    let fixture = fixture("sm-detail");
    let harness = Header::opened(cx, &fixture.root);

    let readme = harness.row(cx, "README.md");
    harness.select(cx, &readme);
    assert!(!harness.list.read_with(cx, |list, _| list.detail_visible()));

    let web = harness.row(cx, "libs/web");
    harness.select(cx, &web);
    assert!(harness.list.read_with(cx, |list, _| list.detail_visible()));
    harness.until_list(cx, "the commits", |list| list.detail().has_commits());
    let recorded = cli(&fixture.root, &["rev-parse", ":libs/web"]);
    let head = cli(&fixture.web, &["rev-parse", "HEAD"]);
    let expected = lines(&run(&fixture.web, &["log", "--format=%s", &format!("{recorded}..{head}")]));
    harness.list.read_with(cx, |list, _| {
        let detail = list.detail();
        assert_eq!(detail.commits.iter().map(|commit| commit.subject.to_string()).collect::<Vec<_>>(), expected);
        assert_eq!(detail.range_text, format!("{} → {}", short(&recorded), short(&head)));
        let from = detail.from.as_ref().unwrap();
        assert_eq!(
            (from.label.as_str(), from.short_id.as_str(), from.subject.as_str()),
            ("Recorded", short(&recorded), "Add the web source")
        );
        let to = detail.to.as_ref().unwrap();
        assert_eq!(
            (to.label.as_str(), to.short_id.as_str(), to.subject.as_str()),
            ("Checked out", short(&head), "New web commit 3")
        );
        assert!(detail.distance_text.starts_with("3 commits checked out"), "{}", detail.distance_text);
        assert!(detail.summary.contains("on main"), "{}", detail.summary);
        assert_eq!(detail.inside_text, "No changes inside.");
        // Never pushed: others could not check it out.
        assert!(detail.warning.contains("on no remote branch"), "{}", detail.warning);
        assert!(detail.show_stage_pointer && detail.stage_pointer_is_primary);
        assert!(detail.show_open && !detail.open_is_primary);
        assert!(detail.show_check_out_recorded && detail.show_pull_latest);
        assert_eq!(detail.check_out_recorded_text, format!("Check out the recorded {}", short(&recorded)));
    });
    // The branch Pull latest follows comes from .gitmodules, read when a submodule's detail shows.
    harness.until_list(cx, "Pull latest from main", |list| list.detail().pull_latest_text == "Pull latest from main");
    let comparison = harness.changes.read_with(cx, |changes, _| changes.comparison().clone());
    assert!(comparison.read_with(cx, |comparison, _| comparison.request().is_none()));

    // The same pair of commits again reads nothing; an unchanged refresh neither.
    let reads = harness.list.read_with(cx, |list, _| list.detail_reads());
    let readme = harness.row(cx, "README.md");
    harness.select(cx, &readme);
    let web = harness.row(cx, "libs/web");
    harness.select(cx, &web);
    harness.refresh_in_background(cx);
    assert_eq!(harness.list.read_with(cx, |list, _| list.detail_reads()), reads);

    // Staged, the detail compares what the last commit records with what is staged.
    assert!(harness.execute(cx, ids::STAGE_POINTER));
    harness.settle(cx);
    assert_eq!(head, cli(&fixture.root, &["rev-parse", ":libs/web"]));
    let staged = harness.changes.read_with(cx, |changes, _| {
        changes.staged().iter().find(|item| item.path == "libs/web").cloned().expect("a staged row")
    });
    harness.select(cx, &staged);
    harness.until_list(cx, "the staged comparison", |list| {
        list.detail().from.as_ref().is_some_and(|from| from.label == "Last commit records")
            && list.detail().has_commits()
    });
    harness.list.read_with(cx, |list, _| {
        assert_eq!(list.detail().to.as_ref().unwrap().label, "Staged");
        assert!(!list.detail().show_check_out_recorded);
    });

    // A submodule changed only inside: what it holds, Open as the primary action.
    let api = harness.row(cx, "libs/api");
    harness.select(cx, &api);
    harness.until_list(cx, "the api detail", |list| list.detail().has_from());
    harness.list.read_with(cx, |list, _| {
        let detail = list.detail();
        assert!(detail.inside_text.starts_with("2 changes inside"), "{}", detail.inside_text);
        assert!(!detail.show_stage_pointer && detail.open_is_primary && !detail.show_check_out_recorded);
    });
}

/// The url of a declaration can carry a password: the detail shows the address without it.
#[gpui::test]
fn the_subtitle_of_a_submodule_never_shows_a_password(cx: &mut TestAppContext) {
    for address in [
        "https://ann:not-a-real-password@example.invalid/web.git",
        "ssh://ann:not-a-real-password@example.invalid/web.git",
        "file://ann:not-a-real-password@example.invalid/web.git",
    ] {
        let fixture = fixture("sm-password");
        cli(&fixture.root, &["config", "--file", ".gitmodules", "submodule.libs/web.url", address]);
        let harness = Header::opened(cx, &fixture.root);
        harness.open_list(cx);
        harness.select_in_list(cx, "libs/web");
        harness.until_list(cx, "the web detail", |list| !list.detail().subtitle.is_empty());
        let subtitle = harness.list.read_with(cx, |list, _| list.detail().subtitle.clone());
        assert!(subtitle.contains("example.invalid/web.git") && !subtitle.contains("password"), "{subtitle}");
    }
}

// C#: SubmoduleWorkflowTests.The_list_reads_on_demand_and_orders_by_attention.
#[gpui::test]
fn the_list_reads_on_demand_and_orders_by_attention(cx: &mut TestAppContext) {
    let fixture = fixture("sm-list");
    let harness = Header::opened(cx, &fixture.root);
    harness.list.read_with(cx, |list, _| {
        assert_eq!((list.count(), list.row_caption()), (4, "1 not initialized".to_string()));
        // Closed, the list starts no Git process of its own.
        assert_eq!((list.distance_reads(), list.detail_reads()), (0, 0));
    });

    harness.open_list(cx);
    assert!(harness.list.read_with(cx, |list, _| list.is_open()));
    harness.until_list(cx, "the distances", |list| list.items().iter().any(|item| item.state_text == "moved +3"));
    assert!(pump(cx, |cx| !harness.operations.read_with(cx, |o, _| o.is_busy())));
    harness.list.read_with(cx, |list, _| {
        let paths: Vec<&str> = list.items().iter().map(|item| item.path()).collect();
        assert_eq!(paths, ["libs/api", "libs/web", "libs/infra", "tools/lint"]);
        let states: Vec<&str> = list.items().iter().map(|item| item.state_text.as_str()).collect();
        assert_eq!(states, ["2 changed inside", "moved +3", "up to date", "not initialized"]);
        assert_eq!(list.distance_reads(), 1);
        assert!(list.items()[1].detail_text.starts_with("main · "), "{}", list.items()[1].detail_text);
        assert!(list.items()[2].detail_text.starts_with("detached · "), "{}", list.items()[2].detail_text);
        let lint_recorded = cli(&fixture.root, &["rev-parse", ":tools/lint"]);
        assert_eq!(list.items()[3].detail_text, format!("recorded {}", short(&lint_recorded)));
    });

    // The selected row's detail; the URL and branch come from .gitmodules.
    harness.select_in_list(cx, "libs/web");
    harness.until_list(cx, "the web detail", |list| {
        list.detail().has_commits() && list.detail().pull_latest_text == "Pull latest from main"
    });
    harness.list.read_with(cx, |list, _| {
        let detail = list.detail();
        let upstreams = fixture.upstreams.display().to_string().to_lowercase();
        assert!(detail.subtitle.to_lowercase().contains(&upstreams), "{} vs {upstreams}", detail.subtitle);
        assert!(detail.open_is_primary && !detail.stage_pointer_is_primary);
        assert!(
            detail.show_pull_latest && detail.show_stage_pointer && detail.show_check_out_recorded && detail.show_open
        );
    });

    // An unchanged refresh with the list open counts nothing again.
    let distances = harness.list.read_with(cx, |list, _| list.distance_reads());
    harness.refresh_in_background(cx);
    assert_eq!(harness.list.read_with(cx, |list, _| list.distance_reads()), distances);

    harness.list.update(cx, |list, cx| list.close(cx));
    harness.list.read_with(cx, |list, _| {
        assert!(!list.is_open());
        assert!(!list.detail_visible());
    });
}

// C#: SubmoduleWorkflowTests.Initialize_open_and_back.
#[gpui::test]
fn initialize_open_and_back(cx: &mut TestAppContext) {
    let fixture = fixture("sm-open");
    let harness = Header::opened(cx, &fixture.root);
    harness.open_list(cx);
    harness.select_in_list(cx, "tools/lint");
    assert!(harness.list.read_with(cx, |list, _| list.detail().show_initialize));
    assert!(!harness.can_execute(cx, ids::OPEN));

    assert!(harness.execute(cx, ids::INITIALIZE));
    harness.settle(cx);
    assert_eq!(harness.error(cx), None);
    assert_eq!(cli(&fixture.root, &["rev-parse", "HEAD:tools/lint"]), cli(&fixture.lint, &["rev-parse", "HEAD"]));
    harness.until_list(cx, "lint initialized", |list| {
        list.items().iter().find(|item| item.path() == "tools/lint").is_some_and(|item| item.is_initialized())
    });

    let recent = harness.settings.read_with(cx, |settings, _| settings.current().recent.len());
    harness.select_in_list(cx, "libs/web");
    assert!(harness.execute(cx, ids::OPEN));
    harness.wait_for_checkout(cx, &fixture.web);
    let session = harness.controller.read_with(cx, |c, _| c.session().cloned()).expect("a session");
    assert_eq!(session.repository_name(), "web");
    let superproject = session.superproject.as_ref().expect("a superproject");
    assert_eq!((superproject.path.as_str(), superproject.name().as_str()), ("libs/web", "platform"));
    assert!(PathKeys::same(Some(&fixture.web.display().to_string()), Some(&session.main_path)));
    harness.title.read_with(cx, |title, _| {
        assert_eq!((title.repository_parent_text().as_ref(), title.repository_text().as_ref()), ("platform ›", "web"));
    });
    harness.status.read_with(cx, |status, _| {
        assert!(status.show_back());
        assert_eq!(status.back_text().as_ref(), "Back to platform");
    });
    assert_eq!(harness.label(cx, ids::BACK_TO_SUPERPROJECT), "Back to platform");
    // Listed under its superproject, not as a repository of its own.
    assert_eq!(harness.settings.read_with(cx, |settings, _| settings.current().recent.len()), recent);
    let selector = harness.title.read_with(cx, |title, _| title.repository_selector().clone());
    let rows = repository_rows(cx, &selector);
    let current = rows.iter().find(|row| row.item.is_current).expect("a current row");
    assert!(current.is_submodule && current.item.is_nested && current.item.title == "libs/web");
    assert_eq!(rows.iter().filter(|row| row.is_submodule).count(), 4);

    assert!(harness.execute(cx, ids::BACK_TO_SUPERPROJECT));
    harness.wait_for_checkout(cx, &fixture.root);
    harness.settle(cx);
    assert!(harness.controller.read_with(cx, |c, _| c.session().unwrap().superproject.is_none()));
    assert!(!harness.status.read_with(cx, |status, _| status.show_back()));
    // Back where Open was: the list, the submodule selected.
    harness.list.read_with(cx, |list, _| {
        assert!(list.is_open());
        assert_eq!(list.list_selection().map(|item| item.path().to_string()).as_deref(), Some("libs/web"));
    });
}

fn repository_rows(
    cx: &mut TestAppContext,
    selector: &Entity<SelectorViewModel<RepositoryItem>>,
) -> Vec<Arc<RepositoryItem>> {
    cx.update(|cx| SelectorViewModel::opened(selector, cx));
    let loaded = pump(cx, |cx| selector.read_with(cx, |s, _| !s.is_loading() && !s.items().is_empty()));
    assert!(loaded, "the selector did not load");
    let items = selector.read_with(cx, |s, _| s.items().to_vec());
    selector.update(cx, |s, cx| s.closed(cx));
    items
}

// C#: SubmoduleWorkflowTests.Check_out_recorded_asks_first_when_there_are_changes_inside_and_pull_latest_moves_it.
#[gpui::test]
fn check_out_recorded_asks_first_when_there_are_changes_inside_and_pull_latest_moves_it(cx: &mut TestAppContext) {
    let fixture = fixture("sm-checkout");
    let harness = Header::opened(cx, &fixture.root);
    let api_recorded = cli(&fixture.root, &["rev-parse", ":libs/api"]);
    // A local commit (the edit) moves api; the untracked file stays inside.
    run(&fixture.api, &["commit", "--quiet", "-am", "Local api work"]);
    harness.refresh(cx);
    harness.open_list(cx);
    harness.select_in_list(cx, "libs/api");
    harness.until_list(cx, "the api commits", |list| list.detail().has_commits());
    assert!(pump(cx, |cx| !harness.operations.read_with(cx, |o, _| o.is_busy())));
    harness.list.read_with(cx, |list, _| {
        let commits = list.target_commits().expect("the target's commits");
        assert_eq!((commits.ahead, commits.behind), (1, 0));
    });

    assert!(harness.execute(cx, ids::CHECK_OUT_RECORDED));
    let question = harness.dialog::<ConfirmationDialog>(cx);
    question.read_with(cx, |question, _| {
        assert!(question.message.contains("api has 1 change inside"), "{}", question.message);
        assert_eq!(question.target.as_deref(), Some("libs/api"));
    });
    harness.cancel(cx, &question);
    harness.settle(cx);
    assert_ne!(api_recorded, cli(&fixture.api, &["rev-parse", "HEAD"]));

    assert!(harness.execute(cx, ids::CHECK_OUT_RECORDED));
    let question = harness.dialog::<ConfirmationDialog>(cx);
    harness.accept(cx, &question);
    harness.settle(cx);
    assert_eq!(api_recorded, cli(&fixture.api, &["rev-parse", "HEAD"]));
    // The untracked file inside stays, as Git keeps it.
    assert!(fixture.api.join("notes.txt").exists());

    // web is on a branch with nothing inside: Check out recorded runs at once; its commits stay on main.
    let web_head = cli(&fixture.web, &["rev-parse", "HEAD"]);
    harness.select_in_list(cx, "libs/web");
    harness
        .until_list(cx, "the web commits", |list| list.detail().has_commits() && list.target_unreferenced().is_none());
    assert!(harness.execute(cx, ids::CHECK_OUT_RECORDED));
    harness.settle(cx);
    assert!(harness.current_dialog(cx).is_none());
    assert_eq!(cli(&fixture.root, &["rev-parse", ":libs/web"]), cli(&fixture.web, &["rev-parse", "HEAD"]));
    assert_eq!(web_head, cli(&fixture.web, &["rev-parse", "main"]));

    // The upstream moves on: Pull latest checks out its tip, and the submodule shows as moved.
    let latest =
        commit(&fixture.sandbox, &fixture.upstreams.join("web"), "src/upstream.txt", "upstream\n", "Upstream work");
    harness.select_in_list(cx, "libs/web");
    assert!(harness.execute(cx, ids::PULL_LATEST));
    harness.settle(cx);
    assert_eq!(harness.error(cx), None);
    assert_eq!(latest, cli(&fixture.web, &["rev-parse", "HEAD"]));
    assert!(
        pump(cx, |cx| harness.unstaged(cx).iter().any(|item| {
            item.path == "libs/web"
                && item.can_stage()
                && item.change.as_ref().is_some_and(|change| change.commit_moved)
        })),
        "the moved submodule did not show"
    );
}

// C#: SubmoduleWorkflowTests.Add_and_remove_stage_what_git_stages.
#[gpui::test]
fn add_and_remove_stage_what_git_stages(cx: &mut TestAppContext) {
    let fixture = fixture("sm-add");
    let docs = fixture.sandbox.init("upstreams/docs");
    let tip = commit(&fixture.sandbox, &docs, "README.md", "# docs\n", "Start docs");
    let harness = Header::opened(cx, &fixture.root);

    assert!(harness.execute(cx, ids::ADD));
    let dialog = harness.dialog::<AddSubmoduleDialog>(cx);
    let (url, path) = dialog.read_with(cx, |d, _| (d.url, d.path));
    let path_text = |cx: &mut TestAppContext| dialog.read_with(cx, |d, _| d.form().text(path).to_string());
    assert_eq!(
        dialog.read_with(cx, |d, _| d.dialog().subtitle.as_ref().map(|s| s.to_string())).as_deref(),
        Some("Into platform: the submodule and .gitmodules are staged, ready to commit.")
    );
    harness.set_text(cx, &dialog, url, &docs.display().to_string());
    // The folder follows the URL until it is edited.
    assert_eq!(path_text(cx), "docs");
    harness.set_text(cx, &dialog, path, "libs/web");
    assert!(!dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    assert_eq!(
        dialog.read_with(cx, |d, _| d.form().field(path).validation_error()).as_deref(),
        Some("libs/web is already a submodule.")
    );
    harness.set_text(cx, &dialog, path, "../outside");
    assert!(!dialog.read_with(cx, |d, cx| d.can_accept(cx)));
    harness.set_text(cx, &dialog, path, "docs/manual");
    harness.set_text(cx, &dialog, url, &format!("{} ", docs.display()));
    assert_eq!(path_text(cx), "docs/manual");
    harness.accept(cx, &dialog);
    harness.settle(cx);
    assert_eq!(harness.error(cx), None);
    assert_eq!(harness.notice(cx).as_deref(), Some("Added docs/manual · commit to record it"));
    assert_eq!(tip, cli(&fixture.root.join("docs").join("manual"), &["rev-parse", "HEAD"]));
    assert!(lines(&run(&fixture.root, &["diff", "--cached", "--name-only"])).contains(&"docs/manual".to_string()));
    harness.until_list(cx, "the new submodule selected", |list| {
        list.is_open() && list.list_selection().is_some_and(|item| item.path() == "docs/manual")
    });

    // Remove asks first (destructive, Cancel by default, the path named), then stages the removal.
    harness.select_in_list(cx, "libs/web");
    assert_eq!(harness.label(cx, ids::REMOVE), "Remove web…");
    assert!(harness.execute(cx, ids::REMOVE));
    let confirm = harness.dialog::<ConfirmationDialog>(cx);
    harness.counted(cx, &confirm);
    confirm.read_with(cx, |confirm, _| {
        assert_eq!(confirm.dialog().title.as_ref(), "Remove the submodule web?");
        assert_eq!(confirm.target.as_deref(), Some("libs/web"));
        assert!(confirm.dialog().destructive);
        assert_eq!(confirm.dialog().default_button(), DialogDefault::Cancel);
    });
    harness.accept(cx, &confirm);
    harness.settle(cx);
    assert_eq!(harness.error(cx), None);
    assert_eq!(run(&fixture.root, &["ls-files", "--", "libs/web"]), "");
    assert!(!run(&fixture.root, &["show", ":.gitmodules"]).contains("libs/web"));
    harness.until_list(cx, "web gone from the list", |list| list.items().iter().all(|item| item.path() != "libs/web"));
    assert_eq!(AddSubmoduleDialog::default_path("https://example.com/acme/web.git/"), "web");
    assert_eq!(AddSubmoduleDialog::default_path("git@example.com:acme/tool.git"), "tool");
}

/// The question before a removal counts file by file, says that ignored files go too, and waits for the count; another
/// file after it was read stops the built-in engine, also when there are no more of them, and the next question counts anew.
#[gpui::test]
fn remove_says_what_is_lost_and_stops_when_it_is_something_else_by_then(cx: &mut TestAppContext) {
    let fixture = fixture("sm-remove-count");
    std::fs::create_dir(fixture.api.join("notes")).unwrap();
    std::fs::write(fixture.api.join("notes").join("a.txt"), "a\n").unwrap();
    std::fs::write(fixture.api.join("notes").join("b.txt"), "b\n").unwrap();
    let harness = Header::opened_with(cx, &fixture.root, Git::native(Vec::<(String, String)>::new()));
    harness.open_list(cx);
    harness.select_in_list(cx, "libs/api");
    let ask = |cx: &mut TestAppContext, waits: bool| {
        assert!(harness.execute(cx, ids::REMOVE));
        let confirm = harness.current_dialog(cx).and_then(|dialog| dialog.downcast::<ConfirmationDialog>()).unwrap();
        if waits {
            confirm.read_with(cx, |confirm, cx| {
                assert!(!confirm.can_accept(cx), "Remove waits for the count");
                assert!(confirm.message.contains("Counting what changed inside"), "{}", confirm.message);
            });
        }
        harness.counted(cx, &confirm);
        (confirm.read_with(cx, |confirm, _| confirm.message.to_string()), confirm)
    };
    let (message, confirm) = ask(cx, true);
    assert!(message.contains("Its 4 changed files inside are discarded."), "{message}");
    assert!(message.contains("Files in it that Git ignores are deleted too."), "{message}");
    std::fs::remove_file(fixture.api.join("notes").join("b.txt")).unwrap();
    std::fs::write(fixture.api.join("notes").join("c.txt"), "c\n").unwrap();
    harness.accept(cx, &confirm);
    harness.settle(cx);
    let error = harness.error(cx).expect("the removal stops");
    assert!(error.contains("changed since you confirmed") && error.contains("notes/c.txt"), "{error}");
    assert!(!error.contains("a.txt"), "{error}");
    assert!(fixture.api.join("notes").join("c.txt").exists());
    assert_ne!(run(&fixture.root, &["ls-files", "--", "libs/api"]), "");
    cx.update_entity(&harness.operations, |operations, cx| operations.dismiss_error(cx));
    let (message, confirm) = ask(cx, false);
    assert!(message.contains("Its 4 changed files inside are discarded."), "{message}");
    harness.accept(cx, &confirm);
    harness.settle(cx);
    assert_eq!(harness.error(cx), None);
    assert!(!fixture.api.exists());
    assert_eq!(run(&fixture.root, &["ls-files", "--", "libs/api"]), "");
}

/// The question before a removal says where the submodule's repository stays and what in it is on no remote branch.
#[gpui::test]
fn remove_says_where_the_commits_stay(cx: &mut TestAppContext) {
    let fixture = fixture("sm-remove-stays");
    std::fs::write(fixture.api.join("kept.txt"), "kept\n").unwrap();
    run(&fixture.api, &["add", "kept.txt"]);
    run(&fixture.api, &["commit", "--quiet", "-m", "Only here"]);
    std::fs::write(fixture.api.join("kept.txt"), "stashed\n").unwrap();
    run(&fixture.api, &["stash", "push", "--quiet"]);
    let harness = Header::opened_with(cx, &fixture.root, Git::native(Vec::<(String, String)>::new()));
    harness.open_list(cx);
    harness.select_in_list(cx, "libs/api");
    assert!(harness.execute(cx, ids::REMOVE));
    let confirm = harness.current_dialog(cx).and_then(|dialog| dialog.downcast::<ConfirmationDialog>()).unwrap();
    assert!(pump(cx, |cx| confirm.read_with(cx, |confirm, _| confirm.also.is_some())), "nothing about what stays");
    let (head, lines) = confirm.read_with(cx, |confirm, _| confirm.also.clone()).unwrap();
    assert_eq!(head.as_ref(), "The commits stay, in:");
    let lines: Vec<&str> = lines.lines().collect();
    let inside = Path::new(".git").join("modules").join("libs").join("api");
    assert_eq!(Path::new(lines[0]), inside, "{lines:?}");
    assert_eq!(lines[1..], ["  1 commit on no remote branch, 1 stash"]);
    let whole = confirm.read_with(cx, |confirm, _| confirm.also_whole.clone()).expect("the whole paths");
    let first = Path::new(whole.lines().next().unwrap_or_default());
    assert!(first.is_absolute() && first.ends_with(&inside), "{whole}");
    harness.cancel(cx, &confirm);
    harness.settle(cx);
    assert!(fixture.api.join("kept.txt").exists());
}

#[cfg(unix)]
#[gpui::test]
fn a_submodule_behind_a_link_is_offered_neither_initialize_nor_remove(cx: &mut TestAppContext) {
    let fixture = fixture("sm-linked");
    // (the one that is not initialized: its empty folder gives way to a link)
    std::fs::remove_dir(&fixture.lint).unwrap();
    let elsewhere = fixture.sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &fixture.lint).unwrap();
    let harness = Header::opened_with(cx, &fixture.root, Git::native(Vec::<(String, String)>::new()));
    harness.open_list(cx);
    harness.select_in_list(cx, "tools/lint");
    harness.until_list(cx, "the linked entry", |list| list.entries().iter().any(|entry| entry.linked));
    harness.settle(cx);
    let why = "lint's folder is reached through a link and is left alone";
    for id in [ids::INITIALIZE, ids::REMOVE, ids::INITIALIZE_ALL] {
        assert!(!harness.can_execute(cx, id), "{id}");
        assert_eq!(harness.tooltip(cx, id), why, "{id}");
    }
}

// C#: SubmoduleWorkflowTests.A_detached_checkout_with_commits_on_no_branch_names_them_before_it_moves.
#[gpui::test]
fn a_detached_checkout_with_commits_on_no_branch_names_them_before_it_moves(cx: &mut TestAppContext) {
    let fixture = fixture("sm-detached");
    let infra = fixture.root.join("libs").join("infra");
    run(&infra, &["checkout", "--quiet", "--detach"]);
    commit(&fixture.sandbox, &infra, "loose.txt", "loose\n", "Loose work");
    let harness = Header::opened(cx, &fixture.root);
    harness.open_list(cx);
    harness.select_in_list(cx, "libs/infra");
    harness.until_list(cx, "the unreferenced count", |list| list.target_unreferenced() == Some(Some(1)));
    harness.list.read_with(cx, |list, _| {
        assert!(
            list.detail().warning.contains("1 commit checked out in infra is on no branch"),
            "{}",
            list.detail().warning
        );
    });
    assert!(harness.execute(cx, ids::CHECK_OUT_RECORDED));
    let question = harness.dialog::<ConfirmationDialog>(cx);
    question.read_with(cx, |question, _| {
        assert!(question.dialog().destructive);
        assert!(question.message.contains("left behind"), "{}", question.message);
    });
    harness.cancel(cx, &question);
    harness.settle(cx);
}

/// A server that offers a branch no reference can have the name of: the submodule is added, and the notice says what is left out.
#[gpui::test]
fn a_submodule_is_added_with_a_notice_about_a_name_that_was_left_out(cx: &mut TestAppContext) {
    let fixture = fixture("sm-left-out");
    let docs = fixture.sandbox.init("upstreams/docs");
    commit(&fixture.sandbox, &docs, "README.md", "# docs\n", "Start docs");
    run(&docs, &["branch", "bad-name"]);
    let port = renaming::renaming_server(&docs, &[("refs/heads/bad-name", "refs/heads/bad~name")]);
    let harness = Header::opened_with(cx, &fixture.root, Git::native(Vec::<(String, String)>::new()));
    assert!(harness.execute(cx, ids::ADD));
    let dialog = harness.dialog::<AddSubmoduleDialog>(cx);
    let (url, path) = dialog.read_with(cx, |d, _| (d.url, d.path));
    harness.set_text(cx, &dialog, url, &format!("git://127.0.0.1:{port}/docs"));
    harness.set_text(cx, &dialog, path, "docs");
    harness.accept(cx, &dialog);
    harness.settle(cx);
    assert_eq!(harness.error(cx), None);
    let notice = harness.notice(cx).expect("a notice");
    assert!(notice.starts_with("Added docs · commit to record it. ") && notice.contains("bad~name"), "{notice}");
}

// ---------------------------------------------------------------------------- submodule writes that ask

/// A submodule write downloads large files: what their server asks is asked, and then it is done; a dialog that is
/// cancelled leaves nothing of the submodule.
#[gpui::test]
fn a_submodule_write_asks_what_the_server_of_large_files_asks(cx: &mut TestAppContext) {
    #[derive(Debug, PartialEq)]
    enum Question {
        SignIn,
        HostKey,
        Cancelled,
    }
    for adds in [false, true] {
        for question in [Question::SignIn, Question::HostKey, Question::Cancelled] {
            if adds && question == Question::HostKey {
                continue;
            }
            let what = format!("adds {adds}, {question:?}");
            let sandbox = Sandbox::new(&format!("sm-asks{adds}{question:?}"));
            let server = match question {
                Question::HostKey => large::LargeServer::AsksOnce,
                _ => large::LargeServer::SignIn,
            };
            let (port, _asked) = large::large_file_server(server);
            let upstream = sandbox.init("upstreams/big");
            sandbox.write(&upstream, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
            // (no filter is set up there, so the pointer is stored as it is written)
            let pointer = format!(
                "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {}\n",
                large::LARGE_ID,
                large::LARGE.len()
            );
            sandbox.write(&upstream, "big.bin", &pointer);
            let address = format!("[lfs]\n\turl = http://127.0.0.1:{port}/r.git/info/lfs\n");
            commit(&sandbox, &upstream, ".lfsconfig", &address, "Big");
            let root = sandbox.init("super");
            commit(&sandbox, &root, "README.md", "# Super\n", "Start");
            let url = upstream.display().to_string();
            if !adds {
                run(&root, &["submodule", "add", "--quiet", &url, "big"]);
                run(&root, &["commit", "--quiet", "-am", "Add big"]);
                run(&root, &["submodule", "deinit", "--quiet", "--force", "--", "big"]);
                std::fs::remove_dir_all(root.join(".git").join("modules")).unwrap();
            }
            // (the checkout of a clone asks the filter that the person has set up for every repository)
            for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
                run(&root, &["config", key, value]);
            }
            let harness = Header::opened(cx, &root);
            if question == Question::HostKey {
                large::ask_about_the_host_key(&harness.title, cx);
            }
            if adds {
                assert!(harness.execute(cx, ids::ADD));
                let dialog = harness.dialog::<AddSubmoduleDialog>(cx);
                let (url_field, path_field) = dialog.read_with(cx, |d, _| (d.url, d.path));
                harness.set_text(cx, &dialog, url_field, &url);
                harness.set_text(cx, &dialog, path_field, "big");
                harness.accept(cx, &dialog);
            } else {
                harness.open_list(cx);
                harness.select_in_list(cx, "big");
                assert!(harness.execute(cx, ids::INITIALIZE));
            }
            match question {
                Question::HostKey => {
                    let dialog = harness.dialog::<sgd_workspace::signin::UnknownHostDialog>(cx);
                    harness.accept(cx, &dialog);
                }
                _ => {
                    let dialog = harness.dialog::<sgd_workspace::signin::CredentialsDialog>(cx);
                    if question == Question::Cancelled {
                        harness.cancel(cx, &dialog);
                    } else {
                        large::type_the_sign_in(&dialog, cx);
                        harness.accept(cx, &dialog);
                    }
                }
            }
            harness.settle(cx);
            assert_eq!(harness.error(cx), None, "{what}");
            let file = root.join("big").join("big.bin");
            if question == Question::Cancelled {
                assert!(!file.exists(), "{what}");
                if adds {
                    assert_eq!(cli(&root, &["status", "--porcelain"]), "", "{what}");
                    assert!(!root.join("big").exists() && !root.join(".git").join("modules").join("big").exists());
                }
            } else {
                assert_eq!(std::fs::read_to_string(&file).unwrap(), large::LARGE, "{what}");
            }
        }
    }
}

#[test]
fn a_submodule_behind_a_link_says_so_and_not_that_it_is_to_be_cloned() {
    let entry = |linked| sgd_core::SubmoduleEntry {
        path: "libs/web".to_string(),
        recorded: "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0".to_string(),
        directory: std::path::PathBuf::from("libs/web"),
        git_directory: None,
        head: None,
        branch: None,
        stamp: None,
        linked,
    };
    let said = |linked| sgd_workspace::workflow::SubmoduleItem::new(entry(linked), None, false, None).tooltip;
    assert_eq!(
        said(true),
        "libs/web\nIts folder is reached through a link and is left alone. The superproject records a1b2c3d4."
    );
    assert!(said(false).starts_with("libs/web\nNot initialized"), "{}", said(false));
}
