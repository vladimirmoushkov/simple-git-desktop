//! Port of `StashGitTests.cs` (the stash half: the switching-with-changes tests belong to the header port): stashes
//! through the real shell over real Git on disposable repositories, driven through the actions the commands call.

mod common;
#[path = "common/large.rs"]
mod large;

use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use gpui::TestAppContext;
use sgd_core::StashEntry;
use sgd_workspace::commands::{CommandRegistry, stash_commands};
use sgd_workspace::dialogs::{ConfirmationDialog, DialogDefault, DialogModel, form};
use sgd_workspace::secret::Secret;
use sgd_workspace::signin::CredentialsDialog;
use sgd_workspace::workflow::{StashDialog, StashItem, StashNavigation, StashPage, StashWorkflow};

use common::{Harness, Sandbox, Slot, drain, pump, run};
use large::{LARGE, LARGE_ID, LargeServer, attach_header, cancel_once_asked, large_file_server};

fn write(sandbox: &Sandbox, checkout: &Path, path: &str, text: &str) {
    sandbox.write(checkout, path, text);
}

fn read(checkout: &Path, path: &str) -> String {
    std::fs::read_to_string(checkout.join(path)).unwrap().replace("\r\n", "\n")
}

/// main with README.md; a stash made on feature/x and an automatic one made on main (newest first: main's).
fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let main = sandbox.repository(name, &[("README.md", "# test\n")]);
    run(&main, &["switch", "--quiet", "-c", "feature/x"]);
    write(sandbox, &main, "README.md", "# feature work\n");
    run(&main, &["stash", "push", "--quiet", "-m", "Feature work"]);
    run(&main, &["switch", "--quiet", "main"]);
    write(sandbox, &main, "README.md", "# main work\n");
    run(&main, &["stash", "push", "--quiet"]);
    main
}

fn wait_stashes(app: &Harness, cx: &mut TestAppContext, count: usize) {
    assert!(
        pump(cx, |cx| app.stashes.read_with(cx, |stashes, _| stashes.count() == count)),
        "the stash list was not read"
    );
}

fn titles(app: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    app.stashes.read_with(cx, |stashes, _| stashes.items().iter().map(|item| item.title.clone()).collect())
}

fn open_stash(app: &Harness, cx: &mut TestAppContext, index: usize) {
    app.stashes.update(cx, |stashes, cx| {
        stashes.open_list(cx);
        let item = stashes.items()[index].clone();
        stashes.open_stash(&item, cx);
    });
}

fn blocked(app: &Harness, cx: &mut TestAppContext, id: &str) -> Option<String> {
    let commands = app.shell.read_with(cx, |shell, _| shell.commands().clone());
    commands.read_with(cx, |commands, cx| commands.blocked_reason(id, cx))
}

fn tooltip(app: &Harness, cx: &mut TestAppContext, id: &str) -> String {
    let commands = app.shell.read_with(cx, |shell, _| shell.commands().clone());
    commands.read_with(cx, |commands, _| commands.get(id).unwrap().tooltip().to_string())
}

fn enabled(app: &Harness, cx: &mut TestAppContext, id: &str) -> bool {
    let commands = app.shell.read_with(cx, |shell, _| shell.commands().clone());
    commands.read_with(cx, |commands, cx| commands.can_execute(id, cx))
}

fn apply(app: &Harness, cx: &mut TestAppContext, drop: bool) -> bool {
    let task = app.stash_actions.update(cx, |actions, cx| actions.apply(drop, cx));
    let result = Slot::of(task, cx).wait(cx);
    app.when_idle(cx);
    result
}

fn delete(app: &Harness, cx: &mut TestAppContext, accept: bool) -> bool {
    let task = app.stash_actions.update(cx, |actions, cx| actions.delete(cx));
    let result = Slot::of(task, cx);
    let dialog = app.wait_dialog::<ConfirmationDialog>(cx);
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Delete this stash?");
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Delete");
        assert!(dialog.dialog().destructive);
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
    });
    if accept {
        app.accept(cx);
    } else {
        let current = app.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
        cx.update(|cx| current.cancel(cx));
    }
    let result = result.wait(cx);
    app.when_idle(cx);
    result
}

// C#: StashGitTests.The_row_counts_the_stashes_and_names_those_from_this_branch.
#[gpui::test]
fn the_row_counts_the_stashes_and_names_those_from_this_branch(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_row");
    let main = repository(&sandbox, "row");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    app.stashes.read_with(cx, |stashes, _| {
        assert!(stashes.has_stashes());
        assert_eq!(stashes.from_current_branch(), 1);
        assert_eq!(stashes.row_caption(), "1 from this branch");
        assert_eq!(stashes.row_accessible_name(), "Stashes, 2, 1 from this branch");
        let newest = &stashes.items()[0];
        assert_eq!(
            (newest.title.as_str(), newest.branch_text.as_str(), newest.is_current_branch, newest.name()),
            (StashItem::WORK_IN_PROGRESS, "main", true, "stash@{0}".to_string())
        );
        assert!(newest.accessible_name().starts_with("Work in progress, main, this branch, "));
        let older = &stashes.items()[1];
        assert_eq!(
            (older.title.as_str(), older.branch_text.as_str(), older.is_current_branch),
            ("Feature work", "feature/x", false)
        );
    });

    // On a branch with no stashes the row has no caption; switching (in a terminal) and refreshing updates it.
    run(&main, &["switch", "--quiet", "-c", "other"]);
    app.refresh(cx);
    app.stashes.read_with(cx, |stashes, _| {
        assert_eq!(
            (stashes.count(), stashes.from_current_branch(), stashes.has_row_caption(), stashes.row_accessible_name()),
            (2, 0, false, "Stashes, 2".to_string())
        );
    });
    run(&main, &["switch", "--quiet", "feature/x"]);
    app.refresh(cx);
    app.stashes.read_with(cx, |stashes, _| {
        assert_eq!(stashes.row_caption(), "1 from this branch");
        assert!(stashes.items()[1].is_current_branch);
    });
}

// C#: StashGitTests.A_stash_row_shows_the_relative_time_and_its_tooltip_the_absolute_local_date.
#[test]
fn a_stash_row_shows_the_relative_time_and_its_tooltip_the_absolute_local_date() {
    let created = Utc.with_ymd_and_hms(2026, 12, 7, 13, 5, 0).unwrap();
    let entry = StashEntry {
        index: 0,
        id: "a".repeat(40),
        subject: "On feature/login: Fix the login form".into(),
        message: "Fix the login form".into(),
        branch: Some("feature/login".into()),
        is_work_in_progress: false,
        created: created.timestamp(),
        parents: vec!["b".repeat(40)],
    };
    let now = created + chrono::Duration::hours(2);
    let item = StashItem::new(entry.clone(), Some("main"), now);
    let absolute = item.absolute_date.to_string();

    assert_eq!(item.relative_date.as_ref(), "2 hours ago");
    assert!(absolute.contains("2026"), "{absolute}");
    assert_eq!(item.tooltip.as_ref(), format!("Fix the login form\n{absolute}\nOn feature/login · stash@{{0}}"));
    // The screen reader's name keeps the relative time; the absolute date is the row's help text.
    assert_eq!(item.accessible_name(), "Fix the login form, feature/login, 2 hours ago");

    let detached = StashItem::new(StashEntry { branch: None, ..entry }, Some("main"), now);
    assert_eq!(detached.tooltip.as_ref(), format!("Fix the login form\n{absolute}\nOn a detached HEAD · stash@{{0}}"));
}

// C#: StashGitTests.A_stash_made_elsewhere_appears_after_a_refresh_and_a_detached_one_has_no_branch.
#[gpui::test]
fn a_stash_made_elsewhere_appears_after_a_refresh_and_a_detached_one_has_no_branch(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_elsewhere");
    let main = sandbox.repository("elsewhere", &[("README.md", "# test\n")]);
    let linked = sandbox.path(&["elsewhere-linked"]);
    run(&main, &["worktree", "add", "--quiet", "-b", "linked", linked.to_str().unwrap()]);
    let app = Harness::open(cx, &main);
    assert!(!app.stashes.read_with(cx, |stashes, _| stashes.has_stashes()));

    write(&sandbox, &linked, "README.md", "# from the linked worktree\n");
    run(&linked, &["stash", "push", "--quiet", "-m", "Made in the linked worktree"]);
    app.refresh(cx);
    app.stashes.read_with(cx, |stashes, _| {
        let [only] = stashes.items() else { panic!("one stash") };
        assert_eq!(
            (only.title.as_str(), only.branch_text.as_str(), only.is_current_branch),
            ("Made in the linked worktree", "linked", false)
        );
    });

    run(&linked, &["switch", "--quiet", "--detach"]);
    write(&sandbox, &linked, "README.md", "# detached\n");
    run(&linked, &["stash", "push", "--quiet", "-m", "Detached work"]);
    app.refresh(cx);
    app.stashes.read_with(cx, |stashes, _| {
        let first = &stashes.items()[0];
        assert_eq!(
            (first.title.as_str(), first.branch_text.as_str(), first.is_current_branch),
            ("Detached work", "detached HEAD", false)
        );
    });
}

fn comparison_complete(app: &Harness, cx: &mut TestAppContext) -> bool {
    let comparison = app.stashes.read_with(cx, |stashes, _| stashes.comparison().clone());
    comparison.read_with(cx, |comparison, _| {
        comparison.document().is_some_and(|shown| shown.document.status() == sgd_model::Status::Complete)
    })
}

// C#: StashGitTests.The_list_opens_a_stash_with_its_files_and_goes_back.
#[gpui::test]
fn the_list_opens_a_stash_with_its_files_and_goes_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_navigate");
    let main = repository(&sandbox, "navigate");
    write(&sandbox, &main, "notes.txt", "untracked\n");
    write(&sandbox, &main, "README.md", "# with notes\n");
    run(&main, &["stash", "push", "--quiet", "--include-untracked", "-m", "With notes"]);
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 3);

    app.stashes.update(cx, |stashes, cx| stashes.open_list(cx));
    app.stashes.read_with(cx, |stashes, _| {
        assert_eq!(
            (stashes.page(), stashes.is_list_shown(), stashes.is_detail_shown()),
            (StashPage::List, true, false)
        );
        assert!(std::sync::Arc::ptr_eq(stashes.list_selection().unwrap(), &stashes.items()[0]));
    });
    let list_comparison = app.stashes.read_with(cx, |stashes, _| stashes.comparison().clone());
    assert_eq!(
        list_comparison.read_with(cx, |comparison, _| comparison.placeholder().to_string()),
        StashWorkflow::LIST_PLACEHOLDER
    );
    // The stash comparison is the one the user sees while the pane is open.
    let active = app.controller.read_with(cx, |controller, cx| controller.active_comparison(cx));
    assert_eq!(active, list_comparison);

    app.stashes.update(cx, |stashes, cx| {
        let item = stashes.items()[0].clone();
        stashes.open_stash(&item, cx)
    });
    assert!(
        pump(cx, |cx| {
            app.stashes.read_with(cx, |stashes, cx| {
                stashes.files().len() == 2 && stashes.comparison().read(cx).request().is_some()
            })
        }),
        "the stash's files were not read"
    );
    app.stashes.read_with(cx, |stashes, cx| {
        assert_eq!(stashes.page(), StashPage::Detail);
        let files: Vec<(&str, &str)> = stashes.files().iter().map(|f| (f.path.as_str(), f.letter.as_ref())).collect();
        assert_eq!(files, [("README.md", "M"), ("notes.txt", "A")]);
        assert_eq!(stashes.files_summary(), "2 changed files");
        assert!(std::sync::Arc::ptr_eq(stashes.selected_file().unwrap(), &stashes.files()[0]));
        let request = stashes.comparison().read(cx).request().unwrap();
        let shown = stashes.shown().unwrap();
        assert_eq!(
            (request.kind, request.commit.as_deref(), request.parent.as_deref()),
            (sgd_core::DiffKind::Commit, Some(shown.entry.id.as_str()), Some(shown.entry.base_id()))
        );
    });
    app.stashes.update(cx, |stashes, cx| {
        let file = stashes.files()[1].clone();
        stashes.select_file(Some(file), cx)
    });
    app.stashes.read_with(cx, |stashes, cx| {
        let request = stashes.comparison().read(cx).request().unwrap();
        let shown = stashes.shown().unwrap();
        assert_eq!((request.commit.as_deref(), request.parent.as_deref()), (shown.entry.untracked_id(), None));
        let file = stashes.file_of(&stashes.files()[1]).unwrap();
        assert!(file.is_untracked);
    });
    assert!(pump(cx, |cx| comparison_complete(&app, cx)));
    let additions = list_comparison.read_with(cx, |comparison, _| comparison.document().unwrap().document.additions);
    assert_eq!(additions, 1);

    app.stashes.update(cx, |stashes, cx| stashes.back(cx));
    app.stashes.read_with(cx, |stashes, _| {
        assert_eq!((stashes.page(), stashes.last_navigation()), (StashPage::List, Some(StashNavigation::Back)));
        assert!(std::sync::Arc::ptr_eq(stashes.list_selection().unwrap(), &stashes.items()[0]));
        assert!(stashes.shown().is_none());
        assert!(stashes.files().is_empty());
    });
    app.stashes.update(cx, |stashes, cx| stashes.back(cx));
    app.stashes.read_with(cx, |stashes, _| {
        assert_eq!((stashes.page(), stashes.last_navigation()), (StashPage::None, Some(StashNavigation::Back)));
    });
    let changes_comparison = app.changes.read_with(cx, |changes, _| changes.comparison().clone());
    let active = app.controller.read_with(cx, |controller, cx| controller.active_comparison(cx));
    assert_eq!(active, changes_comparison);
}

// The stash's files are cached by commit ID: opening it again shows them without reading, and a newer open wins.
#[gpui::test]
fn a_stash_s_files_are_cached_and_the_latest_open_wins(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_files_cache");
    let main = repository(&sandbox, "cache");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    // Open one stash and, before its read ran, the other: only the second one's files are shown.
    app.stashes.update(cx, |stashes, cx| {
        stashes.open_list(cx);
        let (first, second) = (stashes.items()[0].clone(), stashes.items()[1].clone());
        stashes.open_stash(&first, cx);
        stashes.back(cx);
        stashes.open_stash(&second, cx);
    });
    assert!(pump(cx, |cx| app.stashes.read_with(cx, |stashes, _| !stashes.is_loading_files())));
    app.stashes.read_with(cx, |stashes, _| {
        assert_eq!(stashes.shown().unwrap().title, "Feature work");
        assert_eq!(stashes.files().len(), 1);
    });
    // Back and open the first again: the cached list is applied at once (no loading state).
    app.stashes.update(cx, |stashes, cx| {
        stashes.back(cx);
        let first = stashes.items()[0].clone();
        stashes.open_stash(&first, cx);
    });
    assert!(pump(cx, |cx| app
        .stashes
        .read_with(cx, |stashes, _| !stashes.is_loading_files() && stashes.files().len() == 1)));
    app.stashes.update(cx, |stashes, cx| {
        stashes.back(cx);
        let first = stashes.items()[0].clone();
        stashes.open_stash(&first, cx);
    });
    app.stashes.read_with(cx, |stashes, _| {
        assert!(!stashes.is_loading_files(), "the cached files are applied without reading");
        assert_eq!(stashes.files().len(), 1);
    });
}

/// A stash whose only change is a submodule that a setting hides from `git stash show` isn't empty here: the submodule is
/// listed, with a note, and the note goes with the setting.
#[gpui::test]
fn a_submodule_that_git_hides_is_listed_with_a_note(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_hidden_submodule");
    let main = sandbox.repository("hidden", &[("README.md", "# test\n")]);
    let point_to = |commit: &str| {
        run(&main, &["update-index", "--add", "--cacheinfo", &format!("160000,{},lib", commit.repeat(40))]);
    };
    point_to("1");
    sandbox.commit_staged(&main, "A submodule");
    point_to("2");
    let tree = run(&main, &["write-tree"]);
    let index = run(&main, &["commit-tree", "-p", "HEAD", "-m", "index on main", tree.trim()]);
    let both = ["commit-tree", "-p", "HEAD", "-p", index.trim(), "-m", "On main: Moved", tree.trim()];
    let made = run(&main, &both);
    run(&main, &["stash", "store", "-m", "On main: Moved", made.trim()]);
    run(&main, &["read-tree", "HEAD"]);
    let rule = |word: &str| {
        let text = format!("[submodule \"lib\"]\n\tpath = lib\n\tignore = {word}\n");
        write(&sandbox, &main, ".gitmodules", &text);
        run(&main, &["stash", "show", "--name-only"]).trim().to_string()
    };
    assert_eq!(rule("all"), "");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 1);
    let shown = |cx: &mut TestAppContext| {
        open_stash(&app, cx, 0);
        assert!(pump(cx, |cx| app.stashes.read_with(cx, |stashes, _| !stashes.is_loading_files())));
        app.stashes.read_with(cx, |stashes, _| {
            assert_eq!(stashes.files().iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["lib"]);
            (stashes.files_summary(), stashes.files()[0].tooltip.contains(StashWorkflow::HIDDEN_TOOLTIP))
        })
    };
    assert_eq!(shown(cx), ("1 changed file · 1 submodule hidden by Git".to_string(), true));
    assert_eq!(rule("dirty"), "lib");
    assert_eq!(shown(cx), ("1 changed file".to_string(), false));
}

// Cancel in the status row stops the read of a stash's files and offers Try again; a retry reads them.
#[gpui::test]
fn cancelling_the_read_of_a_stash_s_files_offers_try_again(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_files_cancel");
    let main = repository(&sandbox, "cancel");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    app.stashes.update(cx, |stashes, cx| {
        stashes.open_list(cx);
        let item = stashes.items()[0].clone();
        stashes.open_stash(&item, cx);
    });
    // The read is an operation; Cancel is requested before the worker's result arrives.
    app.operations.update(cx, |operations, cx| {
        operations.cancel(cx);
    });
    assert!(pump(cx, |cx| app.stashes.read_with(cx, |stashes, _| !stashes.is_loading_files())));
    let state = app.stashes.read_with(cx, |stashes, _| stashes.files_state().clone());
    let (kind, message) = state.read_with(cx, |state, _| (state.kind(), state.message().to_string()));
    assert_eq!(kind, sgd_workspace::shell::ViewStateKind::Empty);
    assert_eq!(message, "Reading the stash's files was cancelled");
    assert!(app.stashes.read_with(cx, |stashes, _| stashes.files().is_empty()));
}

// C#: StashGitTests.Stash_changes_asks_for_a_message_and_names_the_stash.
#[gpui::test]
fn stash_changes_asks_for_a_message_and_names_the_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_push");
    let main = sandbox.repository("stash", &[("README.md", "# test\n")]);
    write(&sandbox, &main, "README.md", "# edited\n");
    write(&sandbox, &main, "new.txt", "new\n");
    let app = Harness::open(cx, &main);
    assert!(enabled(&app, cx, stash_commands::STASH));
    assert_eq!(
        tooltip(&app, cx, stash_commands::STASH).replace("⇧⌘S", "Ctrl+Shift+S"),
        "Put this checkout's changes aside in a stash (Ctrl+Shift+S)"
    );

    let task = app.stash_actions.update(cx, |actions, cx| actions.stash(cx));
    let result = Slot::of(task, cx);
    let dialog = app.wait_dialog::<StashDialog>(cx);
    dialog.read_with(cx, |dialog, cx| {
        assert_eq!(dialog.dialog().title.as_ref(), "Stash changes");
        assert_eq!(dialog.dialog().subtitle.as_ref().unwrap().as_ref(), "2 changed files on main");
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Stash");
        assert!(dialog.is_untracked_included());
        assert!(dialog.can_accept(cx)); // the message is optional
    });
    dialog.update(cx, |dialog, cx| {
        let message = dialog.message();
        form::edit(dialog, cx, |form| form.set_text(message, "  Rename the readme  "));
    });
    app.accept(cx);
    assert!(result.wait(cx));
    app.when_idle(cx);
    assert_eq!(app.notice(cx).as_deref(), Some("Stashed “Rename the readme”"));
    assert_eq!(run(&main, &["status", "--porcelain"]), "");
    assert_eq!(run(&main, &["stash", "list"]).trim_end(), "stash@{0}: On main: Rename the readme");
    app.stashes.read_with(cx, |stashes, _| {
        let [only] = stashes.items() else { panic!("one stash") };
        assert_eq!((only.title.as_str(), stashes.from_current_branch()), ("Rename the readme", 1));
    });
    assert!(!enabled(&app, cx, stash_commands::STASH));
    assert_eq!(tooltip(&app, cx, stash_commands::STASH), "No changes to stash");

    // Without a message, and keeping the untracked file out.
    write(&sandbox, &main, "README.md", "# edited again\n");
    write(&sandbox, &main, "keep.txt", "keep\n");
    app.refresh(cx);
    let task = app.stash_actions.update(cx, |actions, cx| actions.stash(cx));
    let result = Slot::of(task, cx);
    let dialog = app.wait_dialog::<StashDialog>(cx);
    dialog.update(cx, |dialog, cx| {
        let untracked = dialog.include_untracked();
        form::edit(dialog, cx, |form| form.set_checked(untracked, false));
    });
    app.accept(cx);
    assert!(result.wait(cx));
    app.when_idle(cx);
    assert_eq!(app.notice(cx).as_deref(), Some(format!("Stashed “{}”", StashItem::WORK_IN_PROGRESS).as_str()));
    assert_eq!(run(&main, &["status", "--porcelain"]).trim_end(), "?? keep.txt");
    assert_eq!(titles(&app, cx)[0], StashItem::WORK_IN_PROGRESS);
}

// C#: StashGitTests.Apply_returns_to_Changes_with_the_files_and_keeps_the_stash.
#[gpui::test]
fn apply_returns_to_changes_with_the_files_and_keeps_the_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_apply");
    let main = repository(&sandbox, "apply");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    assert!(!enabled(&app, cx, stash_commands::APPLY));
    assert_eq!(tooltip(&app, cx, stash_commands::APPLY), "Open a stash");

    open_stash(&app, cx, 1);
    drain(cx, 10);
    assert!(enabled(&app, cx, stash_commands::APPLY));
    assert!(apply(&app, cx, false));
    assert_eq!(app.stashes.read_with(cx, |stashes, _| stashes.page()), StashPage::None);
    assert_eq!(app.notice(cx).as_deref(), Some("Applied “Feature work”"));
    assert_eq!(read(&main, "README.md"), "# feature work\n");
    assert!(app.unstaged_paths(cx).contains(&"README.md".to_string()));
    assert_eq!(
        app.changes.read_with(cx, |changes, _| changes.selected().map(|file| file.path.clone())).as_deref(),
        Some("README.md")
    );
    assert_eq!(app.stashes.read_with(cx, |stashes, _| stashes.count()), 2);
}

// C#: StashGitTests.Apply_and_delete_drops_the_stash_after_a_clean_apply.
#[gpui::test]
fn apply_and_delete_drops_the_stash_after_a_clean_apply(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_applydrop");
    let main = repository(&sandbox, "applydrop");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    open_stash(&app, cx, 0);
    assert!(apply(&app, cx, true));
    assert_eq!(app.notice(cx).as_deref(), Some("Applied and deleted “Work in progress”"));
    assert_eq!(read(&main, "README.md"), "# main work\n");
    assert_eq!(titles(&app, cx), ["Feature work"]);
    assert_eq!(app.stashes.read_with(cx, |stashes, _| stashes.page()), StashPage::None);
}

// C#: StashGitTests.A_conflict_keeps_the_stash_and_selects_the_conflicted_file.
#[gpui::test]
fn a_conflict_keeps_the_stash_and_selects_the_conflicted_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_conflict");
    let main = repository(&sandbox, "conflict");
    write(&sandbox, &main, "README.md", "# committed meanwhile\n");
    sandbox.commit(&main, "Edit the readme");
    // The command route: the built-in engine refuses to apply a stash that conflicts (by name, nothing changed).
    let app = Harness::open_with_command_git(cx, &main);
    wait_stashes(&app, cx, 2);
    open_stash(&app, cx, 0);
    assert!(apply(&app, cx, true));
    assert_eq!(app.notice(cx).as_deref(), Some("Applied with conflicts in 1 file · the stash is kept"));
    let short = app.operations.read_with(cx, |operations, _| operations.notice_short().map(ToString::to_string));
    assert_eq!(short.as_deref(), Some("Conflicts in 1 file · stash kept"));
    assert_eq!(app.stashes.read_with(cx, |stashes, _| stashes.count()), 2);
    app.changes.read_with(cx, |changes, _| {
        let selected = changes.selected().expect("a selected file");
        assert_eq!(selected.path, "README.md");
        assert!(selected.is_conflict());
    });

    // Unmerged files block another apply, and stashing, with a reason.
    open_stash(&app, cx, 1);
    drain(cx, 10);
    assert!(!enabled(&app, cx, stash_commands::APPLY));
    assert_eq!(tooltip(&app, cx, stash_commands::APPLY), "Resolve the conflicts in this checkout first");
    assert_eq!(tooltip(&app, cx, stash_commands::STASH), "Resolve the conflicts first");
    assert!(enabled(&app, cx, stash_commands::DELETE));
}

// C#: StashGitTests.Delete_confirms_naming_the_stash_and_returns_to_the_list_then_to_Changes.
#[gpui::test]
fn delete_confirms_naming_the_stash_and_returns_to_the_list_then_to_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_delete");
    let main = repository(&sandbox, "delete");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    open_stash(&app, cx, 1);

    // The confirmation names the stash; Cancel changes nothing.
    let task = app.stash_actions.update(cx, |actions, cx| actions.delete(cx));
    let result = Slot::of(task, cx);
    let confirm = app.wait_dialog::<ConfirmationDialog>(cx);
    confirm.read_with(cx, |confirm, _| {
        assert_eq!(confirm.message.as_ref(), "“Feature work” on feature/x.\nThis can't be undone.");
    });
    let current = app.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    cx.update(|cx| current.cancel(cx));
    assert!(!result.wait(cx));
    app.when_idle(cx);
    assert_eq!(run(&main, &["stash", "list"]).trim_end().lines().count(), 2);

    assert!(delete(&app, cx, true));
    assert_eq!(app.notice(cx).as_deref(), Some("Stash deleted"));
    app.stashes.read_with(cx, |stashes, _| assert_eq!((stashes.page(), stashes.count()), (StashPage::List, 1)));

    app.stashes.update(cx, |stashes, cx| {
        let item = stashes.items()[0].clone();
        stashes.open_stash(&item, cx)
    });
    assert!(delete(&app, cx, true));
    // The last one: back to Changes.
    app.stashes
        .read_with(cx, |stashes, _| assert_eq!((stashes.page(), stashes.has_stashes()), (StashPage::None, false)));
    assert_eq!(run(&main, &["stash", "list"]), "");
}

// C#: StashGitTests.A_stash_list_changed_elsewhere_is_refused_and_the_open_stash_follows_its_commit.
#[gpui::test]
fn a_stash_list_changed_elsewhere_is_refused_and_the_open_stash_follows_its_commit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_changed");
    let main = repository(&sandbox, "changed");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    open_stash(&app, cx, 0);
    let id = app.stashes.read_with(cx, |stashes, _| stashes.shown().unwrap().entry.id.clone());

    // A stash made in a terminal moves the open one to stash@{1}: the write is refused by commit ID.
    write(&sandbox, &main, "other.txt", "other\n");
    run(&main, &["stash", "push", "--quiet", "--include-untracked", "-m", "From a terminal"]);
    assert!(!apply(&app, cx, false));
    let error = app.operations.read_with(cx, |operations, _| operations.error().map(|error| error.summary.clone()));
    assert_eq!(error.as_deref(), Some(sgd_core::STASH_LIST_CHANGED));
    // The refresh after the write re-read the list: the open stash follows its commit and applies now.
    app.stashes.read_with(cx, |stashes, _| {
        let shown = stashes.shown().expect("the stash is still open");
        assert_eq!((stashes.page(), shown.entry.id.clone(), shown.entry.index), (StashPage::Detail, id.clone(), 1));
    });
    assert!(apply(&app, cx, false));
    assert_eq!(app.notice(cx).as_deref(), Some("Applied “Work in progress”"));
}

// C#: StashGitTests.Stash_apply_and_delete_are_disabled_during_a_merge_and_without_changes.
#[gpui::test]
fn stash_apply_and_delete_are_disabled_during_a_merge_and_without_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_blocked");
    let main = repository(&sandbox, "blocked");
    run(&main, &["switch", "--quiet", "-c", "side"]);
    write(&sandbox, &main, "README.md", "# side\n");
    sandbox.commit(&main, "Side edit");
    run(&main, &["switch", "--quiet", "main"]);
    write(&sandbox, &main, "README.md", "# main\n");
    sandbox.commit(&main, "Main edit");
    let _ = std::process::Command::new(common::git_executable())
        .current_dir(&main)
        .args(["merge", "--quiet", "side"])
        .env("LC_ALL", "C")
        .output();
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    open_stash(&app, cx, 0);
    drain(cx, 10);
    for id in [stash_commands::STASH, stash_commands::APPLY, stash_commands::APPLY_AND_DELETE, stash_commands::DELETE] {
        assert!(!enabled(&app, cx, id), "{id}");
        assert_eq!(tooltip(&app, cx, id), "Merge in progress. Finish it first", "{id}");
    }

    run(&main, &["merge", "--abort"]);
    app.refresh(cx);
    assert!(enabled(&app, cx, stash_commands::APPLY));
    assert!(enabled(&app, cx, stash_commands::DELETE));
    assert_eq!(tooltip(&app, cx, stash_commands::STASH), "No changes to stash");

    // A write in progress: the usual reason.
    let started = app
        .operations
        .update(cx, |operations, cx| {
            operations.start("Fetching…", sgd_workspace::operations::OperationOptions::WRITE, cx)
        })
        .unwrap();
    assert_eq!(
        blocked(&app, cx, stash_commands::APPLY).as_deref(),
        Some("Wait for the running Git operation to finish")
    );
    drop(started);
}

// The commands run the same actions (the shell's handlers are attached).
#[gpui::test]
fn the_stash_commands_have_handlers(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_handlers");
    let main = repository(&sandbox, "handlers");
    let app = Harness::open(cx, &main);
    wait_stashes(&app, cx, 2);
    open_stash(&app, cx, 1);
    drain(cx, 10);
    let commands = app.shell.read_with(cx, |shell, _| shell.commands().clone());
    let window = cx.add_empty_window();
    assert!(window.update(|window, cx| CommandRegistry::execute(&commands, stash_commands::APPLY, window, cx)));
    assert!(pump(cx, |cx| app.notice(cx).as_deref() == Some("Applied “Feature work”")));
    assert_eq!(read(&main, "README.md"), "# feature work\n");
}

/// M2 of the review of the guards: a stash-list read that panics at open showed "no stashes" without a word. The error
/// shows (as the remotes' read does), and the list stays as it was.
#[gpui::test]
fn a_stash_list_read_that_panics_is_reported_not_shown_as_no_stashes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_panic");
    let main = repository(&sandbox, "panic");
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "read:stashes").then_some(true))));
    let app = Harness::open(cx, &main);
    app.when_idle(cx);
    sgd_core::native_write::set_failpoint(None);
    let error = app
        .operations
        .read_with(cx, |operations, _| operations.error().map(|error| format!("{} {}", error.summary, error.details)));
    let error = error.expect("the failed read is reported");
    assert!(error.contains("An internal error stopped this read") && error.contains("read:stashes"), "{error}");
    app.stashes.read_with(cx, |stashes, _| assert_eq!(stashes.count(), 0));
    // the next read (F5) asks again and shows the stashes
    app.refresh(cx);
    wait_stashes(&app, cx, 2);
}

// ------------------------------------------------------------------------- a stash that needs large files

/// SHA-256 of "small\n".
const SMALL_ID: &str = "4c47b3e816fbe7d40cef9f665ba8f0be1ae68b5e8e7ed70f5b6bab7f70528e8f";

/// A stash of a large file that only the server at `port` can give. The person has a staged, an unstaged and a new file.
fn large_stash(sandbox: &Sandbox, port: u16) -> PathBuf {
    let main = sandbox.repository("large-stash", &[("README.md", "# test\n"), ("other.txt", "one\n")]);
    write(sandbox, &main, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    // `big.bin` of HEAD is here already: in the store, and in its place once the stash is made
    let small = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{SMALL_ID}\nsize 6\n");
    write(sandbox, &main, "big.bin", &small);
    run(&main, &["add", ".gitattributes", "big.bin"]);
    run(&main, &["commit", "--quiet", "-m", "Large files"]);
    // (no filter is set up yet, so the pointer is stored as it is written)
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{LARGE_ID}\nsize {}\n", LARGE.len());
    write(sandbox, &main, "big.bin", &pointer);
    run(&main, &["stash", "push", "--quiet", "-m", "A large file"]);
    let store = main.join(".git/lfs/objects").join(&SMALL_ID[..2]).join(&SMALL_ID[2..4]);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join(SMALL_ID), "small\n").unwrap();
    write(sandbox, &main, "big.bin", "small\n");
    run(&main, &["remote", "add", "origin", &format!("http://127.0.0.1:{port}/r.git")]);
    write(sandbox, &main, "other.txt", "staged\n");
    run(&main, &["add", "other.txt"]);
    write(sandbox, &main, "README.md", "# unstaged\n");
    write(sandbox, &main, "new.txt", "new\n");
    for (key, value) in [("filter.lfs.process", "git-lfs filter-process"), ("filter.lfs.required", "true")] {
        run(&main, &["config", key, value]);
    }
    main
}

/// HEAD, what is changed and how, what the person's files hold, and the stashes.
fn as_left(main: &Path) -> (String, String, Vec<Option<String>>, String) {
    let held =
        ["README.md", "other.txt", "new.txt", "big.bin"].map(|name| std::fs::read_to_string(main.join(name)).ok());
    (
        run(main, &["rev-parse", "HEAD"]),
        run(main, &["status", "--porcelain"]),
        held.to_vec(),
        run(main, &["stash", "list"]),
    )
}

/// Applies (or, with `drop`, pops) the stash, as far as the operation or its question goes.
fn start_apply(app: &Harness, cx: &mut TestAppContext, drop: bool) -> Slot<bool> {
    wait_stashes(app, cx, 1);
    open_stash(app, cx, 0);
    app.when_idle(cx);
    let task = app.stash_actions.update(cx, |actions, cx| actions.apply(drop, cx));
    Slot::of(task, cx)
}

fn error_details(app: &Harness, cx: &mut TestAppContext) -> String {
    app.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone()).unwrap_or_default())
}

#[gpui::test]
fn an_apply_that_cannot_get_a_large_file_changes_nothing(cx: &mut TestAppContext) {
    for drop in [false, true] {
        let sandbox = Sandbox::new(&format!("stash_large_gone{drop}"));
        let main = large_stash(&sandbox, large_file_server(LargeServer::Gone).0);
        let before = as_left(&main);
        let app = Harness::open(cx, &main);
        assert!(!start_apply(&app, cx, drop).wait(cx));
        app.when_idle(cx);
        let said = error_details(&app, cx);
        assert!(said.contains("big.bin"), "{said}");
        assert_eq!(as_left(&main), before);
    }
}

#[gpui::test]
fn a_cancelled_download_of_an_apply_changes_nothing(cx: &mut TestAppContext) {
    for drop in [false, true] {
        let sandbox = Sandbox::new(&format!("stash_large_stop{drop}"));
        let (port, asked) = large_file_server(LargeServer::Stalls);
        let main = large_stash(&sandbox, port);
        let before = as_left(&main);
        let app = Harness::open(cx, &main);
        let _cancel = cancel_once_asked(&app.operations, cx, asked, "pply");
        assert!(!start_apply(&app, cx, drop).wait(cx));
        app.when_idle(cx);
        assert_eq!(error_details(&app, cx), "");
        assert_eq!(app.notice(cx).as_deref(), Some("Apply cancelled. Nothing was changed."));
        assert_eq!(as_left(&main), before);
    }
}

#[gpui::test]
fn an_apply_asks_for_the_sign_in_of_a_large_file_and_goes_on(cx: &mut TestAppContext) {
    for sign_in in [false, true] {
        let sandbox = Sandbox::new(&format!("stash_large_sign{sign_in}"));
        let main = large_stash(&sandbox, large_file_server(LargeServer::SignIn).0);
        let before = as_left(&main);
        let app = Harness::open(cx, &main);
        attach_header(&app.shell, cx);
        let result = start_apply(&app, cx, true);
        let dialog = app.wait_dialog::<CredentialsDialog>(cx);
        assert_eq!(as_left(&main), before, "while the question is open");
        if !sign_in {
            let current = app.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("the question");
            cx.update(|cx| current.cancel(cx));
            assert!(!result.wait(cx));
            app.when_idle(cx);
            assert_eq!(error_details(&app, cx), "");
            assert_eq!(app.notice(cx).as_deref(), Some("Apply cancelled. Nothing was changed."));
            assert_eq!(as_left(&main), before);
            continue;
        }
        dialog.update(cx, |dialog, _| {
            dialog.set_username("ann");
            dialog.set_secret(Secret::from_text("not-a-real-password"));
            dialog.set_save(false);
        });
        app.accept(cx);
        assert!(result.wait(cx), "{}", error_details(&app, cx));
        app.when_idle(cx);
        assert_eq!(std::fs::read_to_string(main.join("big.bin")).unwrap(), LARGE);
        assert_eq!(run(&main, &["stash", "list"]), "");
        assert_eq!(std::fs::read_to_string(main.join("README.md")).unwrap(), "# unstaged\n");
    }
}
