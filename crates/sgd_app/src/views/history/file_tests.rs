//! View tests of "History of this file": the entry in the menus of a file row, the line "Only …" with its cross and Esc,
//! the earlier name in the rows, and what a new file and a narrow window show. The workflow itself is covered in
//! `sgd_workspace`'s `history` tests.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Entity, Modifiers, MouseButton, Role, TestAppContext};
use sgd_workspace::commands::history_commands;
use sgd_workspace::workflow::{CommitItem, FileHistoryOf, HistoryWorkflow};

use super::find_tests as page;
use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common};

const MENU_ENTRY: &str = "History of this file";

fn lines(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

/// `a.txt` is added, grown, renamed to `b.txt` and grown again; `other.txt` changes in between.
fn fixture(sandbox: &Sandbox) -> PathBuf {
    let dir = sandbox.repository("repo", &[("other.txt", "1\n")]);
    sandbox.write(&dir, "a.txt", &lines(20));
    sandbox.commit(&dir, "Add the file");
    sandbox.write(&dir, "a.txt", &lines(21));
    sandbox.commit(&dir, "Grow the file");
    common::run(&dir, &["mv", "a.txt", "b.txt"]);
    sandbox.commit(&dir, "Rename it");
    sandbox.write(&dir, "other.txt", "2\n");
    sandbox.commit(&dir, "Elsewhere");
    sandbox.write(&dir, "b.txt", &lines(22));
    sandbox.commit(&dir, "Grow it again");
    dir
}

fn history(view: &mut ViewHarness) -> Entity<HistoryWorkflow> {
    view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).history().clone())
}

fn right_click(view: &mut ViewHarness, probe: &str) {
    let bounds = view.bounds(probe).unwrap_or_else(|| panic!("the probe {probe} is not drawn"));
    view.cx.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
    view.cx.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    view.draw();
}

/// Waits for the history of `path` with `count` rows and its comparison.
fn wait_only(view: &mut ViewHarness, path: &str, count: usize) {
    let history = history(view);
    let path = path.to_string();
    assert!(
        view.wait_until(|_, cx| {
            let history = history.read(cx);
            history.only_file() == Some(&path)
                && !history.is_loading_commits()
                && history.commits().len() == count
                && history.selected_file().is_some()
        }),
        "the history of the file did not show"
    );
    view.settle();
}

#[sgd_selfcheck_macros::view_test]
fn a_file_of_a_commit_has_its_history_and_esc_gives_the_whole_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history");
    let dir = fixture(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["b.txt"]));
    view.settle();

    right_click(&mut view, "file:0");
    let tab = view.read(|workspace, _| workspace.history_tab().clone());
    let first = tab.read_with(&view.cx, |tab, cx| tab.file_menu.read(cx).items()[0].label.to_string());
    assert_eq!(first, MENU_ENTRY);
    // The first entry has the keyboard at once.
    view.press("enter");
    wait_only(&mut view, "b.txt", 4);
    let history = history(&mut view);
    history.read_with(&view.cx, |history, _| {
        assert_eq!(history.summary().as_ref(), "1–4 of 4");
        assert_eq!(history.commits()[3].was.as_deref(), Some("was a.txt"));
    });
    assert!(view.bounds("history:only").is_some(), "the line is not drawn");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Only b.txt");
    tree.expect(Role::Button, "Show all commits");
    assert!(
        history.read_with(&view.cx, |history, _| history.commits()[1]
            .accessible_name(chrono::Utc::now())
            .ends_with(", was a.txt")),
        "a screen reader does not get the earlier name"
    );

    // Up and Down move through the file's commits, each with the file's comparison: the list of commits has the keyboard.
    view.press("down");
    wait_only(&mut view, "b.txt", 4);
    history.read_with(&view.cx, |history, _| {
        assert_eq!(history.selected_commit().unwrap().subject.as_ref(), "Rename it");
        assert_eq!(history.selected_file().unwrap().path, "b.txt");
    });

    // A narrow window keeps the line and its cross.
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    view.settle();
    let cross = view.bounds("history:only-clear").expect("the cross is not drawn");
    assert!(cross.size.width > gpui::px(0.) && cross.right() < gpui::px(1040.));

    view.press("escape");
    assert!(view.wait_until(|workspace, cx| workspace.history_commits(cx).len() == 6), "Esc did not show all");
    view.settle();
    assert!(view.bounds("history:only").is_none());
    // the commit that was shown is the selected row of the whole history
    history.read_with(&view.cx, |history, _| {
        assert_eq!(history.selected_commit().unwrap().subject.as_ref(), "Rename it");
        let marked = |row: &&Arc<CommitItem>| history.selected_commits().iter().any(|kept| Arc::ptr_eq(kept, row));
        let marked: Vec<_> = history.commits().iter().filter(marked).map(|row| row.subject.clone()).collect();
        assert_eq!(marked, ["Rename it"]);
    });
    assert!(!view.command(history_commands::SHOW_ALL_COMMITS), "there is nothing to take back");
}

/// From the comparison's menu, too, the list of commits has the keyboard, and keeps it.
#[sgd_selfcheck_macros::view_test]
fn the_commits_have_the_keyboard_after_the_menu_of_the_comparison(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_keyboard");
    let dir = fixture(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["b.txt"]));
    view.settle();
    assert!(view.tab_to("More comparison actions"));
    view.press("enter");
    view.press("enter");
    wait_only(&mut view, "b.txt", 4);
    assert!(view.bounds("list:focus-ring").is_some(), "the commit has no frame");
    assert!(view.bounds("button:focus-ring").is_none(), "the menu's button still has its ring");
    view.press("down");
    wait_only(&mut view, "b.txt", 4);
    let history = history(&mut view);
    let subject = history.read_with(&view.cx, |history, _| history.selected_commit().unwrap().subject.to_string());
    assert_eq!(subject, "Rename it");
    assert!(view.bounds("list:focus-ring").is_some(), "the next commit has no frame");
}

/// The search that History had before one file's history is in its box again afterwards, whatever was typed there since.
#[sgd_selfcheck_macros::view_test]
fn the_search_box_has_the_search_again_after_one_files_history(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_search");
    let dir = fixture(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["b.txt"]));
    let history = history(&mut view);
    let box_says = |view: &mut ViewHarness| {
        view.read(|workspace, cx| workspace.history_tab().read(cx).search.read(cx).text().to_string())
    };
    let searched = |view: &mut ViewHarness| {
        assert!(view.wait_until(|_, cx| {
            let history = history.read(cx);
            history.active_query() == Some("grow") && !history.is_loading_commits() && history.commits().len() == 2
        }));
        view.settle();
    };
    assert!(view.command(history_commands::SEARCH));
    view.press("g r o w enter");
    searched(&mut view);
    view.click("commit:0");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["b.txt"]));
    view.settle();
    right_click(&mut view, "file:0");
    view.press("enter");
    wait_only(&mut view, "b.txt", 4);
    assert_eq!(box_says(&mut view), "");
    // typed and not searched for: the cross takes it back with the file
    assert!(view.command(history_commands::SEARCH));
    view.press("x y");
    view.click("history:only-clear");
    searched(&mut view);
    assert_eq!(box_says(&mut view), "grow");
    assert!(view.bounds("history:only").is_none());

    // Esc in the empty box does the same
    right_click(&mut view, "file:0");
    view.press("enter");
    wait_only(&mut view, "b.txt", 4);
    assert!(view.command(history_commands::SEARCH));
    view.press("escape");
    searched(&mut view);
    assert_eq!(box_says(&mut view), "grow");
    assert!(view.bounds("history:only").is_none());
}

#[sgd_selfcheck_macros::view_test]
fn the_commit_that_renamed_the_file_leads_to_the_new_name(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_renamed");
    let dir = fixture(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["b.txt"]));
    let history = history(&mut view);
    let old_name = |view: &mut ViewHarness| {
        history.update(&mut view.cx, |history, cx| history.show_file_history("a.txt", FileHistoryOf::Shown, cx));
        wait_only(view, "a.txt", 3);
        view.draw();
    };
    old_name(&mut view);
    history.read_with(&view.cx, |history, _| {
        assert_eq!(history.commits()[0].was.as_deref(), Some("renamed to b.txt"));
    });
    A11yTree::of(&mut view.cx).expect(Role::Button, "Show the history of b.txt");
    view.click("history:new-name:0");
    wait_only(&mut view, "b.txt", 4);

    // The keyboard does the same with Enter on the row.
    old_name(&mut view);
    view.click("commit:0");
    view.press("enter");
    wait_only(&mut view, "b.txt", 4);
}

#[sgd_selfcheck_macros::view_test]
fn a_changes_row_has_the_history_by_the_name_head_knows(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_changes");
    let dir = fixture(&sandbox);
    common::run(&dir, &["mv", "b.txt", "c.txt"]);
    sandbox.write(&dir, "new.txt", "new\n");
    let mut view = ViewHarness::open(cx, &dir);
    let menu_of = |view: &mut ViewHarness, row: &str| {
        right_click(view, row);
        view.settle();
        let items = view.workspace.read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).menu_items(cx));
        items.into_iter().find(|(label, _)| label == MENU_ENTRY).expect("the menu has the entry")
    };
    // A file that is new has no history yet.
    assert!(!menu_of(&mut view, "unstaged:0").1);
    view.press("escape");
    assert!(menu_of(&mut view, "staged:0").1);
    let menu = view.workspace.read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).menu().clone());
    let chosen = view
        .cx
        .update(|window, cx| menu.update(cx, |menu, cx| menu.choose(history_commands::FILE_HISTORY, window, cx)));
    assert!(chosen);
    // The staged rename is not committed: the history is that of the name in HEAD.
    wait_only(&mut view, "b.txt", 4);
    assert_eq!(history(&mut view).read_with(&view.cx, |history, _| history.commits().len()), 4);
}

#[sgd_selfcheck_macros::view_test]
fn a_branch_without_the_file_says_so_with_a_way_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_branch");
    let dir = fixture(&sandbox);
    common::run(&dir, &["branch", "early", "HEAD~5"]);
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["b.txt"]));
    let history = history(&mut view);
    let branch = history
        .read_with(&view.cx, |history, _| history.branches().iter().find(|branch| branch.name == "early").cloned());
    let branch = branch.expect("the branch is listed");
    history.update(&mut view.cx, |history, cx| history.show_file_history("b.txt", FileHistoryOf::Branch(&branch), cx));
    assert!(view.wait_until(|_, cx| !history.read(cx).is_loading_commits() && history.read(cx).page().is_some()));
    view.settle();
    let said = history.read_with(&view.cx, |history, cx| history.commits_state().read(cx).message().to_string());
    assert_eq!(said, "early has no b.txt");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Only b.txt");
    assert!(tree.find(Role::Button, "Show all commits").is_some());
}

/// "Find in files" with `text`, its first file's row selected and that row's menu open.
fn menu_of_what_is_found(view: &mut ViewHarness, text: &str) {
    page::open(view);
    page::type_(view, text);
    view.press("down");
    view.draw();
    view.press("shift-f10");
    view.settle();
}

/// From a row of "Find in files" to the file's history and back, all by the keyboard.
#[sgd_selfcheck_macros::view_test]
fn what_was_found_has_the_history_of_its_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_found");
    let dir = fixture(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    // (from Changes: History has not been shown yet)
    menu_of_what_is_found(&mut view, "line 22");
    assert_eq!(page::found(&mut view), ["b.txt:22"]);
    A11yTree::of(&mut view.cx).expect(Role::MenuItem, MENU_ENTRY);
    // The first entry has the keyboard at once.
    view.press("enter");
    wait_only(&mut view, "b.txt", 4);
    assert!(!page::is_open(&mut view), "the page still covers History");
    assert!(view.bounds("history:only").is_some(), "the line is not drawn");

    // The list of commits has the keyboard.
    let history = history(&mut view);
    let selected = |view: &mut ViewHarness| {
        history.read_with(&view.cx, |history, _| history.selected_commit().map(|row| row.subject.to_string()))
    };
    let first = selected(&mut view);
    view.press("down");
    view.settle();
    assert_ne!(selected(&mut view), first);

    // The page comes back with its question and what it found, and Esc there leaves the file's history as it was.
    page::open(&mut view);
    assert_eq!(page::found(&mut view), ["b.txt:22"]);
    view.press("escape");
    page::settle(&mut view);
    wait_only(&mut view, "b.txt", 4);
    view.press("escape");
    assert!(view.wait_until(|workspace, cx| workspace.history_commits(cx).len() == 6), "Esc did not show all");
}

#[sgd_selfcheck_macros::view_test]
fn a_found_file_has_the_history_of_the_name_head_knows(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_found_names");
    let dir = fixture(&sandbox);
    common::run(&dir, &["mv", "b.txt", "c.txt"]);
    sandbox.write(&dir, "new.txt", "only here\n");
    let mut view = ViewHarness::open(cx, &dir);
    // A file that is new has no history yet: its entry can't be chosen.
    menu_of_what_is_found(&mut view, "only here");
    assert_eq!(page::found(&mut view), ["new.txt:1"]);
    view.click("menu:find:history");
    view.settle();
    assert!(page::is_open(&mut view));
    assert_eq!(history(&mut view).read_with(&view.cx, |history, _| history.only_file().map(str::to_string)), None);
    view.press("escape escape");
    view.settle();

    // The staged rename is not committed: the history is that of the name in HEAD.
    menu_of_what_is_found(&mut view, "line 22");
    assert_eq!(page::found(&mut view), ["c.txt:22"]);
    view.click("menu:find:history");
    wait_only(&mut view, "b.txt", 4);
}

#[sgd_selfcheck_macros::view_test]
fn what_was_found_in_a_bare_repository_has_a_history_too(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_file_history_found_bare");
    let dir = fixture(&sandbox);
    let bare = sandbox.path(&["bare.git"]);
    let address = bare.display().to_string();
    common::run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &address]);
    common::run(&dir, &["remote", "add", "origin", &address]);
    common::run(&dir, &["push", "--quiet", "origin", "main"]);
    let mut view = ViewHarness::open(cx, &bare);
    menu_of_what_is_found(&mut view, "line 22");
    assert_eq!(page::found(&mut view), ["b.txt:22"]);
    view.press("enter");
    wait_only(&mut view, "b.txt", 4);
}
