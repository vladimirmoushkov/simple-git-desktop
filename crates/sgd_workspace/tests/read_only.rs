//! A repository with SHA-256 object names, and one with its references in a reftable, in the app over the built-in engine: it opens and shows everything, files
//! are staged and committed, and each other command that would write to it is disabled with one sentence
//! (`sgd_core::NOT_YET_WITH_SHA256`), before a dialog can be filled in. With a reftable nothing is written yet
//! (`sgd_core::READ_ONLY_REFTABLE`).
//!
//! The same repository is made with SHA-1 names, and the command registry of both is compared in each state of the app: what
//! only the SHA-1 repository offers has to be the writes that are not proven yet, and each write has to be offered there at least once.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{Entity, TestAppContext};
use sgd_core::{Git, NOT_YET_WITH_SHA256, READ_ONLY_REFTABLE};
use sgd_workspace::commands::{
    CommandRegistry, changes_commands as changes, cherry_pick_commands as pick, history_commands as history,
    merge_commands as merge, repository_commands as repository, stash_commands as stash,
    submodule_commands as submodule,
};
use sgd_workspace::dialogs::DialogModel;
use sgd_workspace::dialogs::form::edit;
use sgd_workspace::header::{CloneDialog, HeaderActions, NoHeaderHooks, RowTarget};
use sgd_workspace::selectors::{SelectorRow, SelectorViewModel};
use sgd_workspace::workflow::{ChangesActions, WorkspaceView};

use common::{Harness, Sandbox, drain, pump, run, status};

const LINES: &str = "a\nb\nc\nd\ne\n";

/// Every command that writes to the open repository.
const WRITES: &[&str] = &[
    changes::STAGE_ALL,
    changes::UNSTAGE_ALL,
    changes::STAGE_SELECTED,
    changes::UNSTAGE_SELECTED,
    changes::DISCARD_SELECTED,
    changes::STAGE_FILE,
    changes::UNSTAGE_FILE,
    changes::STAGE_LINE,
    changes::UNSTAGE_LINE,
    changes::STAGE_LINES,
    changes::UNSTAGE_LINES,
    changes::STAGE_HUNK,
    changes::UNSTAGE_HUNK,
    changes::COMMIT,
    changes::UNDO_LAST_COMMIT,
    history::UNDO_COMMIT,
    history::SQUASH_COMMITS,
    pick::START,
    pick::CONTINUE,
    pick::SKIP,
    pick::ABORT,
    pick::USE_OURS,
    pick::USE_THEIRS,
    pick::MARK_RESOLVED,
    merge::ABORT,
    stash::STASH,
    stash::APPLY,
    stash::APPLY_AND_DELETE,
    stash::DELETE,
    repository::NEW_WORKTREE,
    repository::LOCK_WORKTREE,
    repository::UNLOCK_WORKTREE,
    repository::MOVE_WORKTREE,
    repository::DELETE_WORKTREE,
    repository::REMOVE_LEFT_WORKTREE,
    repository::SWITCH_BRANCH,
    repository::NEW_BRANCH,
    repository::MERGE_BRANCH,
    repository::RESOLVE_DIVERGED,
    repository::DELETE_BRANCH,
    repository::SYNC_PRIMARY,
    repository::FETCH,
    repository::PULL,
    repository::PUSH,
    repository::REWRITE_REMOTE,
    repository::DOWNLOAD_LFS,
    submodule::INITIALIZE,
    submodule::INITIALIZE_ALL,
    submodule::UPDATE_ALL,
    submodule::CHECK_OUT_RECORDED,
    submodule::PULL_LATEST,
    submodule::STAGE_POINTER,
    submodule::SYNC_URL,
    submodule::ADD,
    submodule::REMOVE,
];

/// The writes that are offered with SHA-256 names too: staging and unstaging files and lines, committing, undoing and
/// squashing commits, creating, switching and deleting branches, making, applying and deleting stashes, taking a side of a
/// conflict, merging, cherry-picking, fetching, pulling and pushing, and downloading LFS files.
const PROVEN: &[&str] = &[
    changes::STAGE_ALL,
    changes::UNSTAGE_ALL,
    changes::STAGE_SELECTED,
    changes::UNSTAGE_SELECTED,
    changes::DISCARD_SELECTED,
    changes::STAGE_FILE,
    changes::UNSTAGE_FILE,
    changes::STAGE_LINE,
    changes::UNSTAGE_LINE,
    changes::STAGE_LINES,
    changes::UNSTAGE_LINES,
    changes::STAGE_HUNK,
    changes::UNSTAGE_HUNK,
    changes::COMMIT,
    changes::UNDO_LAST_COMMIT,
    history::UNDO_COMMIT,
    history::SQUASH_COMMITS,
    pick::MARK_RESOLVED,
    submodule::STAGE_POINTER,
    repository::SYNC_PRIMARY,
    repository::FETCH,
    repository::PULL,
    repository::PUSH,
    repository::REWRITE_REMOTE,
    repository::SWITCH_BRANCH,
    repository::NEW_BRANCH,
    repository::DELETE_BRANCH,
    stash::STASH,
    stash::APPLY,
    stash::APPLY_AND_DELETE,
    stash::DELETE,
    pick::USE_OURS,
    pick::USE_THEIRS,
    repository::MERGE_BRANCH,
    repository::RESOLVE_DIVERGED,
    pick::START,
    pick::CONTINUE,
    pick::SKIP,
    pick::ABORT,
    merge::ABORT,
    repository::DOWNLOAD_LFS,
];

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

/// The shell with its title bar's actions, over the built-in engine.
struct App {
    harness: Harness,
    git: Git,
    header: Entity<HeaderActions>,
    commands: Entity<CommandRegistry>,
}

/// Of each command: whether it can run, and its tooltip (while it is disabled, the reason).
type States = BTreeMap<String, (bool, String)>;

impl App {
    fn new(cx: &mut TestAppContext) -> App {
        let git = Git::native(Vec::<(String, String)>::new());
        let folder = Rc::new(Sandbox::new("settings"));
        let harness = Harness::start(cx, git.clone(), None, None, folder, |_| {});
        let header = harness
            .shell
            .update(cx, |shell, cx| shell.attach_header_actions(Rc::new(NoPicker), Rc::new(NoHeaderHooks), cx));
        let commands = harness.shell.read_with(cx, |shell, _| shell.commands().clone());
        App { harness, git, header, commands }
    }

    fn opened(cx: &mut TestAppContext, checkout: &Path) -> App {
        let app = App::new(cx);
        app.open(cx, checkout);
        app
    }

    /// Opens the checkout and waits for the reads after it. None of them may fail, and none may ask for a Git program.
    fn open(&self, cx: &mut TestAppContext, checkout: &Path) {
        self.harness.controller.update(cx, |controller, cx| controller.open(checkout, cx));
        let opened = pump(cx, |cx| {
            self.harness.controller.read_with(cx, |c, _| {
                !c.is_opening() && c.session().is_some_and(|session| Path::new(&session.checkout_path()) == checkout)
            }) || self.harness.operations.read_with(cx, |o, _| o.has_error())
        });
        assert!(opened, "{} did not open", checkout.display());
        self.settle(cx);
    }

    fn settle(&self, cx: &mut TestAppContext) {
        self.harness.when_idle(cx);
        let error = self.harness.operations.read_with(cx, |o, _| o.error().map(|error| error.details.clone()));
        assert_eq!(error, None, "an error is shown");
        assert_eq!(self.git.cli_attempts(), Vec::<String>::new(), "asked for a Git program");
    }

    fn states(&self, cx: &mut TestAppContext) -> States {
        self.commands.update(cx, |registry, cx| registry.refresh_all(cx));
        self.commands.read_with(cx, |registry, cx| {
            let ids: Vec<String> = registry.all().iter().map(|command| command.id().to_string()).collect();
            ids.into_iter()
                .map(|id| {
                    let state = (registry.can_execute(&id, cx), registry.get(&id).unwrap().tooltip().to_string());
                    (id, state)
                })
                .collect()
        })
    }

    /// As a key or a menu runs it.
    fn execute(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let registry = self.commands.clone();
        let window = cx.add_empty_window();
        window.update(|window, cx| CommandRegistry::execute(&registry, id, window, cx))
    }

    fn select_change(&self, cx: &mut TestAppContext, path: &str, staged: bool) {
        self.harness.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
        let item = if staged { self.harness.staged(cx, path) } else { self.harness.unstaged(cx, path) };
        self.harness.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
        let shown = pump(cx, |cx| {
            self.harness.changes.read_with(cx, |changes, cx| {
                changes.comparison().read(cx).document().is_some_and(|shown| shown.request.path == path)
            })
        });
        assert!(shown, "the comparison of {path} did not open");
        self.settle(cx);
        // the pointer is over the first hunk and its first changed line, and that line is picked
        let lines = self.harness.actions.read_with(cx, |actions, _| actions.lines().clone());
        lines.update(cx, |lines, cx| {
            let doc = lines.shown().unwrap().document.clone();
            let changed = (0..doc.source_count() as u32)
                .find(|id| !doc.row(*id).is_note() && ["loose", "staged"].contains(&doc.row(*id).text()));
            lines.set_target_hunk(Some(0), cx);
            lines.set_target_line(changed, cx);
            for pane in 0..2 {
                let rows = doc.pane_rows(sgd_model::Layout::Split, pane).len();
                lines.set_rows(sgd_model::Layout::Split, pane, 0..rows, true, cx);
            }
        });
        self.settle(cx);
    }

    fn select_commits(&self, cx: &mut TestAppContext, count: usize) {
        self.harness.enter_history(cx);
        self.harness.history.update(cx, |history, cx| {
            let rows: Vec<_> = history.commits().iter().take(count).cloned().collect();
            assert_eq!(rows.len(), count);
            history.set_selection(rows.clone(), rows.first().cloned(), cx);
        });
        self.harness.wait_commits(cx);
        self.settle(cx);
    }

    fn show_branch(&self, cx: &mut TestAppContext, name: &str) {
        self.harness.enter_history(cx);
        let listed = pump(cx, |cx| {
            self.harness.history.read_with(cx, |history, _| history.branches().iter().any(|branch| branch.name == name))
        });
        assert!(listed, "no branch {name}");
        self.harness.history.update(cx, |history, cx| {
            let branch = history.branches().iter().find(|branch| branch.name == name).unwrap().clone();
            history.select_branch(&branch, cx);
        });
        let shown = pump(cx, |cx| {
            self.harness.history.read_with(cx, |history, _| {
                !history.is_loading_commits()
                    && history.is_other_branch()
                    && !history.commits().is_empty()
                    && history.commits().iter().all(|row| row.is_missing() || row.is_present())
            })
        });
        assert!(shown, "the history of {name} was not read");
        self.harness.history.update(cx, |history, cx| {
            let first = history.commits().first().cloned();
            history.select_commit(first, cx);
        });
        self.settle(cx);
    }

    fn open_stash(&self, cx: &mut TestAppContext) {
        self.harness.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
        assert!(pump(cx, |cx| self.harness.stashes.read_with(cx, |stashes, _| stashes.count() == 1)), "no stash");
        self.harness.stashes.update(cx, |stashes, cx| {
            let item = stashes.items()[0].clone();
            stashes.open_stash(&item, cx);
        });
        assert!(pump(cx, |cx| self.harness.stashes.read_with(cx, |stashes, _| !stashes.files().is_empty())));
        self.settle(cx);
    }

    fn rows<T: SelectorRow>(
        &self,
        cx: &mut TestAppContext,
        selector: Entity<SelectorViewModel<T>>,
    ) -> Vec<std::sync::Arc<T>> {
        cx.update(|cx| SelectorViewModel::opened(&selector, cx));
        assert!(pump(cx, |cx| selector.read_with(cx, |s, _| !s.is_loading() && !s.items().is_empty())), "no rows");
        let items = selector.read_with(cx, |s, _| s.items().to_vec());
        selector.update(cx, |s, cx| s.closed(cx));
        items
    }

    /// The menu of a row in the branch and the worktree list: the commands that can run on it.
    fn row_menus(&self, cx: &mut TestAppContext) -> BTreeMap<String, BTreeSet<&'static str>> {
        let title = self.harness.shell.read_with(cx, |shell, _| shell.title().clone());
        let (branches, trees) =
            title.read_with(cx, |title, _| (title.branch_selector().clone(), title.worktree_selector().clone()));
        let mut menus = BTreeMap::new();
        let targets = self
            .rows(cx, branches)
            .into_iter()
            .map(|row| (format!("branch {}", row.branch.name), RowTarget::Branch(row)))
            .collect::<Vec<_>>()
            .into_iter()
            .chain(self.rows(cx, trees).into_iter().map(|row| {
                (format!("worktree {}", row.tree.branch.clone().unwrap_or_default()), RowTarget::Worktree(row))
            }))
            .collect::<Vec<_>>();
        for (name, target) in targets {
            let ids: &[&'static str] = match &target {
                RowTarget::Branch(_) => {
                    &[repository::SWITCH_BRANCH, repository::MERGE_BRANCH, repository::DELETE_BRANCH]
                }
                _ => &[
                    repository::LOCK_WORKTREE,
                    repository::UNLOCK_WORKTREE,
                    repository::MOVE_WORKTREE,
                    repository::DELETE_WORKTREE,
                    repository::REMOVE_LEFT_WORKTREE,
                ],
            };
            let can = self.header.read_with(cx, |header, cx| {
                ids.iter().copied().filter(|id| header.gates().can_run(id, Some(&target), cx)).collect()
            });
            menus.insert(name, can);
        }
        menus
    }
}

fn init(path: &Path, format: &str, bare: bool) {
    std::fs::create_dir_all(path).unwrap();
    let object_format = match format {
        "reftable" => "--ref-format=reftable".to_string(),
        _ => format!("--object-format={format}"),
    };
    let mut args = vec!["init", "--quiet", "--initial-branch=main", &object_format];
    args.extend(bare.then_some("--bare"));
    run(path, &args);
}

fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A checkout on main, one commit ahead of its remote, with a staged, a changed and a new file, a stash, the branches
/// `other` (free) and `side` (in a worktree), a worktree whose making was stopped, and a submodule at a newer commit.
fn repository(sandbox: &Sandbox, format: &str) -> PathBuf {
    let library = sandbox.path(&["library"]);
    init(&library, format, false);
    sandbox.write(&library, "library.txt", "one\n");
    sandbox.commit(&library, "Library");
    let origin = sandbox.path(&["origin.git"]);
    init(&origin, format, true);
    let path = sandbox.path(&["repo"]);
    init(&path, format, false);
    for file in ["loose.txt", "staged.txt", "stashed.txt"] {
        sandbox.write(&path, file, LINES);
    }
    sandbox.commit(&path, "Start");
    run(&path, &["branch", "other"]);
    run(&path, &["submodule", "add", "--quiet", &text_of(&library), "library"]);
    sandbox.commit(&path, "Add the library");
    run(&path, &["remote", "add", "origin", &text_of(&origin)]);
    run(&path, &["push", "--quiet", "-u", "origin", "main"]);
    run(&path, &["switch", "--quiet", "other"]);
    sandbox.write(&path, "other.txt", "other\n");
    run(&path, &["add", "other.txt"]);
    sandbox.commit_staged(&path, "On the other branch");
    run(&path, &["switch", "--quiet", "main"]);
    sandbox.write(&path, "second.txt", "second\n");
    run(&path, &["add", "second.txt"]);
    sandbox.commit_staged(&path, "Second");
    run(&path, &["worktree", "add", "--quiet", "-b", "side", &text_of(&sandbox.path(&["side"]))]);
    // as a killed making leaves it, with the record of a process that has ended
    let half = sandbox.path(&["half"]);
    run(&path, &["worktree", "add", "--quiet", "-b", "half", &text_of(&half)]);
    let admin = path.join(".git").join("worktrees").join("half");
    std::fs::remove_file(admin.join("index")).unwrap();
    std::fs::write(admin.join("locked"), "initializing\n").unwrap();
    let mut ended = std::process::Command::new(common::git_executable())
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    ended.wait().unwrap();
    let host = sgd_core::native_write::lock_owner::host_name().unwrap();
    let record =
        format!("sgd-owner 1\nhost {host}\npid {}\nstart -\nnonce {}\n", ended.id(), "0123456789abcdef".repeat(2));
    std::fs::write(admin.join("sgd-making"), record).unwrap();
    sandbox.write(&path, "stashed.txt", "stashed\n");
    run(&path, &["stash", "push", "--quiet", "-m", "a stash"]);
    sandbox.commit(&path.join("library"), "Newer");
    sandbox.write(&path, "staged.txt", "a\nstaged\nc\nd\ne\n");
    run(&path, &["add", "staged.txt"]);
    sandbox.write(&path, "loose.txt", "a\nloose\nc\nd\ne\n");
    sandbox.write(&path, "new.txt", "new\n");
    path
}

/// The files below `folder` with their bytes.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                open.push(entry.path());
            } else {
                found.insert(entry.path(), std::fs::read(entry.path()).unwrap_or_default());
            }
        }
    }
    found
}

/// Another format than SHA-1 with files, for [`init`]: the writes that are offered with it, and what is said at the others.
type Format = (&'static str, &'static [&'static str], &'static str);

const SHA256: Format = ("sha256", PROVEN, NOT_YET_WITH_SHA256);
const REFTABLE: Format = ("reftable", &[], READ_ONLY_REFTABLE);

/// Compares the commands of the same state in the SHA-1 repository and one of the format; returns the writes SHA-1 offers.
fn compare(state: &str, format: Format, sha1: &States, other: &States, wrong: &mut Vec<String>) -> BTreeSet<String> {
    let (name, proven, said) = format;
    let mut offered = BTreeSet::new();
    for (id, (enabled, _)) in sha1 {
        let (enabled_there, reason) = &other[id];
        if WRITES.contains(&id.as_str()) {
            if *enabled {
                offered.insert(id.clone());
            }
            if proven.contains(&id.as_str()) {
                if enabled != enabled_there {
                    wrong.push(format!(
                        "{state}: {id} is {enabled} with SHA-1 and {enabled_there} with {name}: {reason}"
                    ));
                }
            } else if *enabled_there {
                wrong.push(format!("{state}: {id} is offered with {name}"));
            } else if *enabled && reason != said {
                wrong.push(format!("{state}: {id} is disabled with {reason:?}"));
            }
        } else if enabled != enabled_there && id != changes::CLEAR_LINES {
            // (no line can be picked where none can be staged, so there is none to clear)
            wrong.push(format!("{state}: {id} is {enabled} with SHA-1 and {enabled_there} with {name}, and no write"));
        }
    }
    offered
}

/// Brings the app into a state.
type Step = fn(&App, &mut TestAppContext);

#[gpui::test]
fn every_other_write_is_disabled_with_the_reason_in_a_sha256_repository(cx: &mut TestAppContext) {
    every_other_write_is_disabled_with_the_reason(cx, SHA256);
}

#[gpui::test]
fn every_write_is_disabled_with_the_reason_in_a_repository_with_a_reftable(cx: &mut TestAppContext) {
    every_other_write_is_disabled_with_the_reason(cx, REFTABLE);
}

fn every_other_write_is_disabled_with_the_reason(cx: &mut TestAppContext, other: Format) {
    let steps: [(&str, Step); 8] = [
        ("just opened", |_, _| {}),
        ("a changed file", |app, cx| app.select_change(cx, "loose.txt", false)),
        ("a staged file and a message", |app, cx| {
            app.select_change(cx, "staged.txt", true);
            app.harness.type_message(cx, "A message");
        }),
        ("the latest commit", |app, cx| app.select_commits(cx, 1)),
        ("two commits", |app, cx| app.select_commits(cx, 2)),
        ("another branch's history", |app, cx| app.show_branch(cx, "other")),
        ("a stash", |app, cx| app.open_stash(cx)),
        ("a submodule", |app, cx| {
            app.harness.stashes.update(cx, |stashes, cx| stashes.close(cx));
            let list = app.harness.controller.read_with(cx, |c, _| c.submodule_list().clone());
            list.update(cx, |list, cx| {
                list.open_list(cx);
                list.select_in_list("library", cx);
            });
            assert!(pump(cx, |cx| list.read_with(cx, |list, _| list.target().is_some())));
            app.settle(cx);
        }),
    ];
    let mut sides = Vec::new();
    for format in ["sha1", other.0] {
        let sandbox = Sandbox::new("read_only");
        let path = repository(&sandbox, format);
        let before = files(&sandbox.root);
        let app = App::opened(cx, &path);
        let mut states = Vec::new();
        for (_, step) in steps {
            step(&app, cx);
            states.push(app.states(cx));
            if format != "sha1" {
                // the keyboard and the menus go through the same registry
                for id in WRITES.iter().filter(|id| !other.1.contains(id)) {
                    assert!(!app.execute(cx, id), "{id} ran");
                }
            }
        }
        let menus = app.row_menus(cx);
        if format != "sha1" {
            app.settle(cx);
            assert!(!app.harness.is_dialog_open(cx));
            let after = files(&sandbox.root);
            let changed: Vec<_> = after
                .keys()
                .chain(before.keys())
                .filter(|file| after.get(*file) != before.get(*file))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            assert!(changed.is_empty(), "{changed:?}");
            // the rows' own buttons, and Commit
            let said = other.1.is_empty().then_some(other.2);
            let (loose, staged) = (app.harness.unstaged(cx, "loose.txt"), app.harness.staged(cx, "staged.txt"));
            assert_eq!(ChangesActions::file_stage_reason(&loose).as_deref(), said);
            assert_eq!(ChangesActions::file_stage_reason(&staged).as_deref(), said);
            let reason = app.harness.composer.read_with(cx, |composer, cx| composer.commit_blocked_reason(cx));
            assert_eq!(reason.as_deref(), said);
            assert_eq!(app.harness.message(cx), "A message");
        }
        sides.push((states, menus));
    }
    let mut wrong = Vec::new();
    let mut offered = BTreeSet::new();
    for (index, (name, _)) in steps.iter().enumerate() {
        offered.extend(compare(name, other, &sides[0].0[index], &sides[1].0[index], &mut wrong));
    }
    for id in WRITES {
        let elsewhere = [
            // a stopped cherry-pick and a stopped merge have their own test
            merge::ABORT,
            pick::CONTINUE,
            pick::SKIP,
            pick::ABORT,
            pick::USE_OURS,
            pick::USE_THEIRS,
            pick::MARK_RESOLVED,
            // a branch behind its upstream, and one that differs from it
            repository::RESOLVE_DIVERGED,
            repository::PULL,
            repository::REWRITE_REMOTE,
            // only on the row of a half-made worktree: the rows' menus below
            repository::REMOVE_LEFT_WORKTREE,
            // a submodule that is not initialized
            submodule::INITIALIZE,
            submodule::INITIALIZE_ALL,
        ];
        if !offered.contains(*id) && !elsewhere.contains(id) {
            wrong.push(format!("{id} was never offered with SHA-1, so nothing was compared"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // comparing branches only reads, so it stays offered where writes are not
    for (states, _) in &sides {
        assert!(states[0][repository::COMPARE_BRANCHES].0);
    }

    let sha1: BTreeSet<&str> = sides[0].1.values().flatten().copied().collect();
    assert!(sha1.contains(repository::DELETE_BRANCH) && sha1.contains(repository::MOVE_WORKTREE), "{sha1:?}");
    assert!(sha1.contains(repository::REMOVE_LEFT_WORKTREE), "{sha1:?}");
    let offered: Vec<_> = sides[1].1.iter().filter(|(_, can)| !can.is_empty()).collect();
    // what is proven of what SHA-1 has there; a branch that is checked out in another worktree is opened there: no write
    let proven = |(row, can): (&String, &BTreeSet<&'static str>)| {
        let kept: BTreeSet<&str> = can
            .iter()
            .copied()
            .filter(|id| {
                let elsewhere = row == "branch side" || row == "branch half";
                other.1.contains(id) || (elsewhere && *id == repository::SWITCH_BRANCH)
            })
            .collect();
        (!kept.is_empty()).then(|| (row.clone(), kept))
    };
    let expected: Vec<_> = sides[0].1.iter().filter_map(proven).collect();
    assert!(expected.iter().any(|(row, _)| row == "branch side"), "{expected:?}");
    assert_eq!(offered.into_iter().map(|(row, can)| (row.clone(), can.clone())).collect::<Vec<_>>(), expected);
}

#[gpui::test]
fn a_stopped_operation_and_a_branch_behind_offer_the_same_or_nothing_with_sha256(cx: &mut TestAppContext) {
    a_stopped_operation_and_a_branch_behind_offer_the_same_or_nothing(cx, SHA256);
}

#[gpui::test]
fn a_stopped_operation_and_a_branch_behind_offer_nothing_with_a_reftable(cx: &mut TestAppContext) {
    a_stopped_operation_and_a_branch_behind_offer_the_same_or_nothing(cx, REFTABLE);
}

fn a_stopped_operation_and_a_branch_behind_offer_the_same_or_nothing(cx: &mut TestAppContext, other: Format) {
    let mut sides = Vec::new();
    for format in ["sha1", other.0] {
        let sandbox = Sandbox::new("read_only_stopped");
        let origin = sandbox.path(&["origin.git"]);
        init(&origin, format, true);
        let path = sandbox.path(&["repo"]);
        init(&path, format, false);
        sandbox.write(&path, "f.txt", LINES);
        sandbox.commit(&path, "Start");
        run(&path, &["remote", "add", "origin", &text_of(&origin)]);
        sandbox.write(&path, "f.txt", "ours\n");
        sandbox.commit(&path, "Ours");
        run(&path, &["push", "--quiet", "-u", "origin", "main"]);
        run(&path, &["switch", "--quiet", "-c", "picked", "HEAD~1"]);
        sandbox.write(&path, "f.txt", "theirs\n");
        sandbox.commit(&path, "Theirs");
        run(&path, &["switch", "--quiet", "main"]);
        // behind its upstream
        run(&path, &["reset", "--quiet", "--hard", "HEAD~1"]);
        let mut states = Vec::new();
        let app = App::opened(cx, &path);
        states.push(app.states(cx));
        // different from its upstream
        sandbox.write(&path, "f.txt", "again\n");
        sandbox.commit(&path, "Again");
        app.harness.refresh(cx);
        app.settle(cx);
        states.push(app.states(cx));
        run(&path, &["-c", "alias.stop=!git cherry-pick picked || true", "stop"]);
        app.harness.refresh(cx);
        app.select_conflict(cx);
        states.push(app.states(cx));
        run(&path, &["add", "f.txt"]);
        app.harness.refresh(cx);
        app.settle(cx);
        states.push(app.states(cx));
        run(&path, &["cherry-pick", "--abort"]);
        run(&path, &["-c", "alias.stop=!git merge picked || true", "stop"]);
        app.harness.refresh(cx);
        app.select_conflict(cx);
        states.push(app.states(cx));
        sides.push(states);
    }
    let (mut wrong, mut offered) = (Vec::new(), BTreeSet::new());
    for (index, name) in ["behind", "different", "conflict", "resolved", "a stopped merge"].iter().enumerate() {
        offered.extend(compare(name, other, &sides[0][index], &sides[1][index], &mut wrong));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for id in [
        pick::CONTINUE,
        pick::SKIP,
        pick::ABORT,
        pick::USE_OURS,
        pick::USE_THEIRS,
        pick::MARK_RESOLVED,
        merge::ABORT,
        repository::PULL,
        repository::REWRITE_REMOTE,
    ] {
        assert!(offered.contains(id), "{id} was never offered with SHA-1");
    }
}

impl App {
    fn select_conflict(&self, cx: &mut TestAppContext) {
        let item = self.harness.unstaged(cx, "f.txt");
        assert!(item.is_conflict());
        self.harness.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
        drain(cx, 30);
        self.settle(cx);
    }
}

/// Stage a part of a file and take it back, stage all, unstage all, stage again, commit, undo and commit again, by the commands: the same in both formats.
#[gpui::test]
fn files_are_staged_and_committed_in_a_sha256_repository(cx: &mut TestAppContext) {
    let mut sides = Vec::new();
    for format in ["sha1", "sha256"] {
        let sandbox = Sandbox::new("read_only_commit");
        let path = repository(&sandbox, format);
        let app = App::opened(cx, &path);
        let mut seen = Vec::new();
        let staged = || run(&path, &["diff", "--cached", "--no-color", "--", "loose.txt"]);
        assert_eq!(staged(), "", "{format}");
        app.select_change(cx, "loose.txt", false);
        assert!(app.execute(cx, changes::STAGE_HUNK), "{format}: no part was staged");
        app.settle(cx);
        // (the first line has the ids)
        let part: Vec<String> = staged().lines().filter(|line| !line.starts_with("index ")).map(String::from).collect();
        assert!(part.len() > 4, "{format}: {part:?}");
        seen.push((part, Vec::new()));
        app.select_change(cx, "loose.txt", true);
        assert!(app.execute(cx, changes::UNSTAGE_HUNK), "{format}: no part was unstaged");
        app.settle(cx);
        assert_eq!(staged(), "", "{format}");
        for id in [changes::STAGE_ALL, changes::UNSTAGE_ALL, changes::STAGE_ALL] {
            assert!(app.execute(cx, id), "{format}: {id} did not run");
            app.settle(cx);
            seen.push((app.harness.staged_paths(cx), app.harness.unstaged_paths(cx)));
            seen.push((status(&path).into_iter().map(|(code, path)| format!("{code} {path}")).collect(), Vec::new()));
        }
        assert_eq!(seen[1].0.len(), 4, "{format}: {seen:?}");
        assert!(seen[1].1.is_empty() && seen[3].0.is_empty(), "{format}: {seen:?}");
        app.harness.type_message(cx, "From the app");
        assert!(app.execute(cx, changes::COMMIT), "{format}: no commit");
        app.settle(cx);
        assert_eq!(status(&path), [], "{format}");
        assert_eq!(app.harness.message(cx), "");
        // the commit just made is undone from the button beside it, and made again
        let (enabled, reason) = app.states(cx)[changes::UNDO_LAST_COMMIT].clone();
        assert!(enabled, "{format}: {reason}");
        let shown = app.harness.composer.read_with(cx, |composer, cx| {
            assert!(composer.has_pending_commit());
            composer.undo_tooltip(cx)
        });
        assert!(shown.starts_with("Undo “From the app”."), "{shown}");
        assert!(app.execute(cx, changes::UNDO_LAST_COMMIT), "{format}: no undo");
        assert!(pump(cx, |cx| app.harness.is_dialog_open(cx)), "{format}: it is asked first");
        app.harness.accept(cx);
        assert!(pump(cx, |cx| !app.harness.message(cx).is_empty()), "{format}: the message is back");
        app.settle(cx);
        assert_eq!(app.harness.message(cx), "From the app", "{format}");
        assert_eq!(run(&path, &["log", "-1", "--format=%s"]).trim(), "Second", "{format}");
        seen.push((app.harness.staged_paths(cx), app.harness.unstaged_paths(cx)));
        assert_eq!(seen.last().unwrap().1.len(), 4, "{format}: {seen:?}");
        assert!(app.execute(cx, changes::STAGE_ALL), "{format}: nothing to stage");
        app.settle(cx);
        assert!(app.execute(cx, changes::COMMIT), "{format}: no second commit");
        app.settle(cx);
        assert_eq!(status(&path), [], "{format}");
        run(&path, &["fsck", "--strict"]);
        assert_eq!(run(&path, &["log", "-1", "--format=%s"]).trim(), "From the app");
        assert_eq!(run(&path, &["rev-parse", "HEAD"]).trim().len(), if format == "sha1" { 40 } else { 64 });
        seen.push((
            run(&path, &["show", "--format=", "--name-status", "HEAD"]).lines().map(String::from).collect(),
            vec![],
        ));
        app.select_commits(cx, 1);
        app.harness.history.read_with(cx, |history, _| assert_eq!(history.commits()[0].subject, "From the app"));
        sides.push(seen);
    }
    assert_eq!(sides[0], sides[1]);
}

/// Opened from the submodule list, a SHA-256 submodule of a SHA-1 repository offers what is proven,
/// and the superproject keeps its commands; the other way round the superproject offers less.
#[gpui::test]
fn a_superproject_and_its_submodule_follow_their_own_formats(cx: &mut TestAppContext) {
    for (outside, inside) in [("sha1", "sha256"), ("sha256", "sha1")] {
        let sandbox = Sandbox::new("read_only_mixed");
        let library = sandbox.path(&["library"]);
        init(&library, inside, false);
        sandbox.write(&library, "library.txt", LINES);
        sandbox.commit(&library, "Library");
        let path = sandbox.path(&["repo"]);
        init(&path, outside, false);
        sandbox.write(&path, "a.txt", LINES);
        // Git records no commit of another format (`git add` refuses it), so the submodule is only declared
        sandbox.write(&path, ".gitmodules", "[submodule \"library\"]\n\tpath = library\n\turl = ../library\n");
        sandbox.commit(&path, "Start");
        run(&sandbox.root, &["clone", "--quiet", &text_of(&library), &text_of(&path.join("library"))]);
        sandbox.write(&path, "a.txt", "changed\n");
        sandbox.write(&path.join("library"), "library.txt", "changed\n");

        let app = App::opened(cx, &path);
        let blocked = |app: &App, cx: &mut TestAppContext| {
            let (enabled, reason) = app.states(cx)[repository::NEW_WORKTREE].clone();
            assert_eq!(enabled, reason != NOT_YET_WITH_SHA256, "{reason}");
            !enabled
        };
        assert_eq!(blocked(&app, cx), outside == "sha256", "the superproject, {outside}");
        app.open(cx, &path.join("library"));
        assert_eq!(blocked(&app, cx), inside == "sha256", "the submodule, {inside}");
        // and back: what one repository said does not stay for the other
        app.open(cx, &path);
        assert_eq!(blocked(&app, cx), outside == "sha256", "the superproject again, {outside}");
    }
}

/// Added to the list like any other; the clone dialog makes a copy with SHA-256 names and opens it.
#[gpui::test]
fn a_sha256_repository_is_listed_and_cloned(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("read_only_clone");
    let source = sandbox.path(&["source"]);
    init(&source, "sha256", false);
    sandbox.write(&source, "a.txt", LINES);
    sandbox.commit(&source, "Start");
    let app = App::opened(cx, &source);
    let recent = app.harness.settings.read_with(cx, |settings, _| settings.current().recent.clone());
    assert!(recent.iter().any(|entry| Path::new(&entry.main_path) == source), "{recent:?}");

    assert!(app.execute(cx, repository::CLONE));
    let dialog = app.harness.wait_dialog::<CloneDialog>(cx);
    let copy = sandbox.path(&["copy"]);
    dialog.update(cx, |dialog, cx| {
        let (url, destination) = (dialog.url, dialog.destination);
        // the address suggests a folder, so the folder is typed after it
        edit(dialog, cx, |form| form.set_text(url, text_of(&source).as_str()));
        edit(dialog, cx, |form| form.set_text(destination, text_of(&copy).as_str()));
    });
    app.harness.accept(cx);
    let is_listed = |cx: &mut TestAppContext| {
        let recent = app.harness.settings.read_with(cx, |settings, _| settings.current().recent.clone());
        recent.iter().any(|entry| Path::new(&entry.main_path) == copy)
    };
    assert!(pump(cx, is_listed), "{:?}", dialog.read_with(cx, |d, _| d.dialog().error.clone()));
    assert_eq!(run(&copy, &["rev-parse", "--show-object-format"]).trim(), "sha256");
    assert_eq!(run(&copy, &["rev-parse", "HEAD"]), run(&source, &["rev-parse", "HEAD"]));
    assert_eq!(std::fs::read_dir(&sandbox.root).unwrap().count(), 2, "something was left beside the two");
}
