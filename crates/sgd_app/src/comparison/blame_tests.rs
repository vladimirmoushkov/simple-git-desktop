//! View tests of the file view and of blame in it: the column's groups, the header, the keys and the menu, Back, and
//! when "Blame" is offered.

use gpui::{Modifiers, MouseButton, Role, TestAppContext};
use sgd_workspace::commands::repository_commands;
use sgd_workspace::operations::OperationOptions;

use super::ComparisonPane;
use crate::controls::a11y::testing::A11yTree;
use crate::views::history::find_tests as page;
use crate::views::history::tests::{fixture, open_history};
use crate::views::test_support::{Sandbox, ViewHarness, primary};

const BLAME: &str = "comparison.blame";

fn pane(view: &mut ViewHarness, history: bool) -> gpui::Entity<ComparisonPane> {
    view.read(|workspace, _| {
        let pane = if history { workspace.history_comparison() } else { workspace.changes_comparison() };
        pane.expect("a pane").clone()
    })
}

/// Waits until the blame of `pane` is read and its lines are drawn.
fn wait_for_blame(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) {
    let shown = pane.clone();
    assert!(
        view.wait_until(move |_, cx| {
            let pane = shown.read(cx);
            !pane.blame_state().read(cx).is_running() && pane.file_diff.read(cx).has_rows()
        }),
        "the blame did not finish"
    );
    view.draw();
    view.draw();
}

fn summary(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>, line: u32) -> String {
    pane.read_with(&view.cx, |pane, cx| {
        let blame = pane.blame_state().read(cx);
        let (_, commit) = blame.group_at(line).expect("the line has a group");
        if commit.uncommitted { "not committed".to_string() } else { commit.summary.clone() }
    })
}

fn marked(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) -> Option<u32> {
    pane.read_with(&view.cx, |pane, cx| pane.file_diff.read(cx).marked_line())
}

fn menu(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) -> Vec<(String, bool)> {
    pane.read_with(&view.cx, |pane, cx| {
        pane.context_menu.read(cx).items().into_iter().map(|item| (item.label.to_string(), item.enabled)).collect()
    })
}

/// History with `src/service.txt` of the commit "Bump the version" compared.
fn bumped(cx: &mut TestAppContext, name: &str) -> (Sandbox, ViewHarness) {
    let sandbox = Sandbox::new(name);
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    view.click("commit:2");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    (sandbox, view)
}

#[sgd_selfcheck_macros::view_test]
fn a_blame_names_each_groups_commit_and_back_returns_to_the_comparison(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = bumped(cx, "view_blame_commit");
    let pane = pane(&mut view, true);
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    assert_eq!(summary(&mut view, &pane, 1), "Add the service");
    assert_eq!(summary(&mut view, &pane, 3), "Bump the version");
    assert_eq!(summary(&mut view, &pane, 4), "Add the service");
    assert_eq!(summary(&mut view, &pane, 50), "Bump the version");
    assert!(view.bounds("blame:group:1").is_some());
    assert!(view.bounds("blame:group:3").is_some());
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "service.txt");
    tree.expect(Role::Group, "Who changed each line");
    tree.expect(Role::Group, "File");
    let as_of = pane.read_with(&view.cx, |pane, cx| pane.blame_as_of(cx).to_string());
    assert!(as_of.starts_with("as of ") && as_of.ends_with(" · Bump the version"), "{as_of}");
    view.click("file-back");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    assert!(view.bounds("header:name").is_some());
}

#[sgd_selfcheck_macros::view_test]
fn the_keys_move_by_line_and_by_group_and_the_menu_goes_before_a_change(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = bumped(cx, "view_blame_keys");
    let pane = pane(&mut view, true);
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    // the keyboard is on the text: Down points out the top line, then the next
    view.press("down");
    assert_eq!(marked(&mut view, &pane), Some(1));
    view.press("down down");
    assert_eq!(marked(&mut view, &pane), Some(3));
    view.press("alt-down");
    assert_eq!(marked(&mut view, &pane), Some(4));
    view.press("alt-up");
    assert_eq!(marked(&mut view, &pane), Some(3));
    view.press("shift-f10");
    view.draw();
    let entries = menu(&mut view, &pane);
    assert_eq!(
        entries,
        [
            ("Show in History".to_string(), true),
            ("History of this file".to_string(), true),
            ("Blame before this change".to_string(), true),
            ("Copy commit ID".to_string(), true),
            ("Copy".to_string(), false),
            ("Select all".to_string(), true),
        ]
    );
    view.press("escape");
    assert!(pane.read_with(&view.cx, |pane, _| pane.shows_blame()), "Esc closed the menu only");
    pane.update(&mut view.cx, |pane, cx| pane.blame_state().clone().update(cx, |blame, cx| blame.before(3, cx)));
    wait_for_blame(&mut view, &pane);
    assert_eq!(summary(&mut view, &pane, 3), "Add the service");
    let as_of = pane.read_with(&view.cx, |pane, cx| pane.blame_as_of(cx).to_string());
    assert!(!as_of.ends_with("Bump the version"), "{as_of}");
    // Esc goes back to the later version, then to the comparison
    view.press("escape");
    wait_for_blame(&mut view, &pane);
    assert_eq!(summary(&mut view, &pane, 3), "Bump the version");
    view.press("escape");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
}

#[sgd_selfcheck_macros::view_test]
fn find_searches_the_file_and_another_selection_closes_the_blame(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = bumped(cx, "view_blame_find");
    let pane = pane(&mut view, true);
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    view.press(&format!("{}-f", primary()));
    view.cx.simulate_input("line 40");
    view.advance(std::time::Duration::from_millis(200));
    let found = pane.clone();
    assert!(view.wait_until(move |_, cx| !found.read(cx).finding()));
    view.draw();
    A11yTree::of(&mut view.cx).expect(Role::Label, "1 / 1");
    view.click("commit:1");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    // (the same path in another commit is another comparison)
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
}

#[sgd_selfcheck_macros::view_test]
fn the_working_file_shows_what_is_not_committed_and_a_new_file_has_no_blame(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_changes");
    let dir = sandbox.repository("repo", &[("notes.txt", "one\ntwo\n")]);
    sandbox.write(&dir, "notes.txt", "one\n2\n");
    sandbox.write(&dir, "fresh.txt", "new\n");
    let mut view = ViewHarness::open(cx, &dir);
    let pane = pane(&mut view, false);
    let right_click = |view: &mut ViewHarness, id: &str| {
        let bounds = view.bounds(id).unwrap_or_else(|| panic!("the probe {id} is not drawn"));
        view.cx.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        view.cx.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
        view.cx.run_until_parked();
        view.draw();
    };
    // the changed file comes first in the list, then fresh.txt, which Git does not have yet
    right_click(&mut view, "unstaged:1");
    view.settle();
    view.press("escape");
    assert!(!view.command(BLAME), "a new file has no blame");
    right_click(&mut view, "unstaged:0");
    view.settle();
    view.press("escape");
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    assert_eq!(summary(&mut view, &pane, 2), "not committed");
    assert_ne!(summary(&mut view, &pane, 1), "not committed");
    let as_of = pane.read_with(&view.cx, |pane, cx| pane.blame_as_of(cx).to_string());
    assert_eq!(as_of, "with what is not committed");
    view.click("file-back");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
}

#[sgd_selfcheck_macros::view_test]
fn show_in_history_selects_the_lines_commit(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = bumped(cx, "view_blame_show");
    let pane = pane(&mut view, true);
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    view.press("down enter");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    view.settle();
    // the first line's commit is the selected one now
    A11yTree::of(&mut view.cx).expect(Role::Label, "Add the service");
}

fn numbered(lines: std::ops::RangeInclusive<usize>) -> String {
    lines.map(|n| format!("line {n}\n")).collect()
}

/// Reads the checkout again, as F5 does, and waits for the blame that follows it.
fn refresh(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) {
    view.press("f5");
    view.settle();
    wait_for_blame(view, pane);
}

fn shown_text(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) -> String {
    pane.read_with(&view.cx, |pane, cx| match pane.file_view().read(cx).state() {
        sgd_workspace::file_view::FileState::Shown { text, .. } => text.to_string(),
        _ => "no lines".to_string(),
    })
}

fn top_line(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) -> u32 {
    pane.read_with(&view.cx, |pane, cx| pane.file_diff.read(cx).top_line())
}

#[sgd_selfcheck_macros::view_test]
fn show_in_history_from_changes_finds_commit_and_file_and_the_blame_is_still_there(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_show_far");
    let dir = sandbox.repository("repo", &[("a-first.txt", "a\n"), ("old-name.txt", &numbered(1..=40))]);
    crate::views::test_support::common::run(&dir, &["mv", "old-name.txt", "notes.txt"]);
    sandbox.commit(&dir, "Rename the notes");
    sandbox.write(&dir, "notes.txt", &format!("{}new\n", numbered(1..=40)));
    let mut view = ViewHarness::open(cx, &dir);
    let pane = pane(&mut view, false);
    view.click("unstaged:0");
    view.settle();
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    view.press("down down");
    let line = marked(&mut view, &pane).expect("a marked line");
    // History was never opened: its first page is read on the way
    view.press("enter");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["a-first.txt", "old-name.txt"]));
    view.settle();
    let file = view.shell.read_with(&view.cx, |shell, cx| {
        let history = shell.workspace().read(cx).history().read(cx);
        assert_eq!(history.search_text(), "", "the commit is in the list: nothing is searched for");
        history.selected_file().map(|file| file.path.clone())
    });
    assert_eq!(file.as_deref(), Some("old-name.txt"), "the file by the name it had in that commit");
    // the commits have the keyboard: Up is the newer one
    view.press("up");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["notes.txt"]));
    view.settle();
    view.click("tab:changes");
    view.settle();
    assert!(pane.read_with(&view.cx, |pane, _| pane.shows_blame()), "the way back leads to the blame");
    assert_eq!(marked(&mut view, &pane), Some(line));
}

/// History's list: the file it is narrowed to, and the selected commit.
fn listed(view: &mut ViewHarness) -> (Option<String>, Option<String>) {
    view.shell.read_with(&view.cx, |shell, cx| {
        let history = shell.workspace().read(cx).history().read(cx);
        let subject = history.selected_commit().map(|commit| commit.subject.to_string());
        (history.only_file().map(str::to_string), subject)
    })
}

/// Chooses "History of this file" for the marked line of a blame, with the keys.
fn ask_for_the_files_history(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) {
    view.press("shift-f10");
    view.draw();
    let menu = pane.read_with(&view.cx, |pane, _| pane.context_menu.clone());
    assert!(view.cx.update(|window, cx| menu.update(cx, |menu, cx| menu.choose("blame:file-history", window, cx))));
}

fn wait_for_listed(view: &mut ViewHarness, only: Option<&str>, subject: &str) {
    let (file, commit) = (only.map(str::to_string), subject.to_string());
    let history = view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).history().clone());
    let reached = view.wait_until(move |_, cx| {
        let history = history.read(cx);
        history.only_file() == file.as_deref()
            && !history.is_loading_commits()
            && history.selected_commit().is_some_and(|row| row.subject.as_ref() == commit)
            && history.selected_file().is_some()
    });
    assert!(reached, "{only:?} with {subject}: {:?}", listed(view));
    view.settle();
}

/// From a line to the history of its file, from there to a blame as of one of its commits, and from that to the commit in
/// the whole history: each step shows what it names, and the keyboard goes along.
#[sgd_selfcheck_macros::view_test]
fn a_line_leads_to_the_history_of_its_file_and_that_to_a_blame(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_file_history");
    let dir = sandbox.repository("repo", &[("old-name.txt", &numbered(1..=40))]);
    sandbox.write(&dir, "other.txt", "1\n");
    sandbox.commit(&dir, "Elsewhere");
    crate::views::test_support::common::run(&dir, &["mv", "old-name.txt", "notes.txt"]);
    sandbox.write(&dir, "notes.txt", &format!("{}two\n", numbered(1..=40)));
    sandbox.commit(&dir, "Rename and grow");
    sandbox.write(&dir, "notes.txt", &format!("first\n{}two\n", numbered(1..=40)));
    let mut view = ViewHarness::open(cx, &dir);
    let changes = pane(&mut view, false);
    view.click("unstaged:0");
    view.settle();
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &changes);
    // the last line: from the commit that renamed the file
    changes.update(&mut view.cx, |pane, cx| pane.file_diff.update(cx, |diff, cx| diff.move_mark_to(42, cx)));
    view.draw();
    assert_eq!(summary(&mut view, &changes, 42), "Rename and grow");
    ask_for_the_files_history(&mut view, &changes);
    wait_for_listed(&mut view, Some("notes.txt"), "Rename and grow");
    assert!(changes.read_with(&view.cx, |pane, _| pane.shows_blame()), "the blame of Changes stays for the way back");
    // the commits have the keyboard, and the older one has the file by its older name
    view.press("down");
    let first = view.shell.read_with(&view.cx, |shell, cx| {
        let history = shell.workspace().read(cx).history().read(cx);
        history.commits().last().expect("the first commit").subject.to_string()
    });
    wait_for_listed(&mut view, Some("notes.txt"), &first);
    let pane = pane(&mut view, true);
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    let target = pane.read_with(&view.cx, |pane, cx| {
        let target = pane.blame_state().read(cx).target().expect("a target").clone();
        (target.path, target.commit.is_some())
    });
    assert_eq!(target, ("old-name.txt".to_string(), true));
    assert_eq!(summary(&mut view, &pane, 1), first);
    // Esc closes the blame alone
    view.press("escape");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    assert_eq!(listed(&mut view), (Some("notes.txt".to_string()), Some(first.clone())));
    // the same commit again: a blame that is open does not cover the list's comparison
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    view.press("down");
    ask_for_the_files_history(&mut view, &pane);
    wait_for_listed(&mut view, Some("old-name.txt"), &first);
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    // "Show in History" shows the whole history again
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    view.press("down enter");
    wait_for_listed(&mut view, None, &first);
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    let count =
        view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).history().read(cx).commits().len());
    assert_eq!(count, 3);
}

/// "Blame" in the menu of the selected row of "Find in files".
fn blame_what_is_selected(view: &mut ViewHarness, pane: &gpui::Entity<ComparisonPane>) {
    view.press("shift-f10");
    view.settle();
    view.click("menu:find:blame");
    wait_for_blame(view, pane);
}

/// From a found line to who changed it, and from there to the commit and to the file's history: the page closes for
/// both, and opens again with what it found.
#[sgd_selfcheck_macros::view_test]
fn a_found_line_leads_to_its_blame_and_that_to_history(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_found");
    let dir = sandbox.repository("repo", &[("old-name.txt", &numbered(1..=40)), ("other.txt", "1\n")]);
    crate::views::test_support::common::run(&dir, &["mv", "old-name.txt", "notes.txt"]);
    sandbox.write(&dir, "notes.txt", &format!("{}needle\n", numbered(1..=40)));
    sandbox.commit(&dir, "Rename and grow");
    sandbox.write(&dir, "notes.txt", &format!("needle, not committed\n{}needle\n", numbered(1..=40)));
    sandbox.write(&dir, "new.txt", "a needle\n");
    let mut view = ViewHarness::open(cx, &dir);
    page::open(&mut view);
    let pane = pane(&mut view, true);
    page::type_(&mut view, "needle");
    assert_eq!(page::found(&mut view), ["new.txt:1", "notes.txt:1", "notes.txt:42"]);

    // A new file has none: its entry can't be chosen.
    view.press("down down");
    view.press("shift-f10");
    view.settle();
    view.click("menu:find:blame");
    page::settle(&mut view);
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()), "a new file has no blame");
    view.press("escape");
    view.settle();
    assert!(page::is_open(&mut view), "Esc closes the menu alone");

    // The last found line: its blame is beside the list, at that line, and has the keyboard.
    view.press("down down down");
    blame_what_is_selected(&mut view, &pane);
    assert_eq!(marked(&mut view, &pane), Some(42));
    assert_eq!(summary(&mut view, &pane, 42), "Rename and grow");
    assert_eq!(summary(&mut view, &pane, 1), "not committed");
    view.press("up");
    assert_eq!(marked(&mut view, &pane), Some(41), "the keys go to the blame");
    assert!(page::is_open(&mut view));

    // F5 asks the same question again, and what is beside the list is the blame of that line again.
    view.press("f5");
    page::settle(&mut view);
    wait_for_blame(&mut view, &pane);
    assert!(pane.read_with(&view.cx, |pane, _| pane.shows_blame()));
    assert_eq!(marked(&mut view, &pane), Some(42));

    // Enter in the list shows the line in its file, as before.
    view.press("enter");
    page::settle(&mut view);
    assert!(pane.read_with(&view.cx, |pane, _| pane.shows_file() && !pane.shows_blame()));

    // Esc in the file and in a blame closes that alone, and the list has the keyboard again.
    for blamed in [false, true] {
        if blamed {
            blame_what_is_selected(&mut view, &pane);
        } else {
            let file = pane.clone();
            view.cx.update(|window, cx| file.update(cx, |pane, cx| pane.focus(window, cx)));
            view.settle();
        }
        view.press("escape");
        page::settle(&mut view);
        assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
        assert!(page::is_open(&mut view), "Esc closed the page too, blamed: {blamed}");
        assert_eq!(view.focused_name().as_deref(), Some("Line 42: needle"), "blamed: {blamed}");
        view.press("enter");
        page::settle(&mut view);
        assert!(pane.read_with(&view.cx, |pane, _| pane.shows_file() && !pane.shows_blame()));
    }

    // The line's commit, in the file's own history.
    view.click("find-row:4");
    page::settle(&mut view);
    blame_what_is_selected(&mut view, &pane);
    ask_for_the_files_history(&mut view, &pane);
    wait_for_listed(&mut view, Some("notes.txt"), "Rename and grow");
    assert!(!page::is_open(&mut view), "the page still covers History");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));

    // The page again, with what it found; and "Show in History" from there.
    page::open(&mut view);
    assert_eq!(page::found(&mut view).len(), 3);
    view.click("find-row:4");
    page::settle(&mut view);
    blame_what_is_selected(&mut view, &pane);
    view.press("enter");
    wait_for_listed(&mut view, None, "Rename and grow");
    assert!(!page::is_open(&mut view));
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
}

/// A file's own row leads to its first found line, also after F5; in a bare repository the commit is blamed that is
/// searched.
#[sgd_selfcheck_macros::view_test]
fn a_found_file_is_blamed_as_it_was_searched(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_found_bare");
    let dir = sandbox.repository("repo", &[("a.txt", "1\n2\nneedle\n")]);
    sandbox.write(&dir, "a.txt", "1\n2\nneedle\nneedle too\n");
    sandbox.commit(&dir, "Grow");
    let bare = sandbox.path(&["bare.git"]);
    let address = bare.display().to_string();
    let run = crate::views::test_support::common::run;
    run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &address]);
    run(&dir, &["remote", "add", "origin", &address]);
    run(&dir, &["push", "--quiet", "origin", "main"]);
    for (place, committed) in [(&dir, false), (&bare, true)] {
        let mut view = ViewHarness::open(cx, place);
        page::open(&mut view);
        let pane = pane(&mut view, true);
        page::type_(&mut view, "needle");
        view.press("down");
        blame_what_is_selected(&mut view, &pane);
        for _ in 0..2 {
            assert_eq!(marked(&mut view, &pane), Some(3));
            assert_eq!(summary(&mut view, &pane, 4), "Grow");
            let commit = pane.read_with(&view.cx, |pane, cx| {
                pane.blame_state().read(cx).target().expect("a target").commit.is_some()
            });
            assert_eq!(commit, committed);
            view.press("f5");
            page::settle(&mut view);
            wait_for_blame(&mut view, &pane);
        }
    }
}

/// From the page "Compare branches" both ways lead to History's list, and the page and its blame are gone.
#[sgd_selfcheck_macros::view_test]
fn a_blame_of_compare_branches_leads_to_the_list_of_history(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_compare");
    let dir = sandbox.repository("repo", &[("a.txt", "a\nb\n")]);
    crate::views::test_support::common::run(&dir, &["checkout", "-q", "-b", "feature"]);
    sandbox.write(&dir, "a.txt", "a\nchanged\n");
    sandbox.commit(&dir, "Change on the branch");
    let mut view = ViewHarness::open(cx, &dir);
    let compare = view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).compare().clone());
    let pane = view.read(|workspace, _| workspace.compare_comparison().expect("a pane").clone());
    let blame_there = |view: &mut ViewHarness| {
        assert!(view.command(repository_commands::COMPARE_BRANCHES));
        let page = compare.clone();
        assert!(view.wait_until(move |_, cx| {
            let page = page.read(cx);
            page.is_open() && page.is_idle() && page.selected_file().is_some() && page.comparison().read(cx).is_idle()
        }));
        view.settle();
        assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()), "the page opens with its comparison");
        assert!(view.command(BLAME));
        wait_for_blame(view, &pane);
    };
    blame_there(&mut view);
    view.press("down down");
    assert_eq!(summary(&mut view, &pane, 2), "Change on the branch");
    ask_for_the_files_history(&mut view, &pane);
    wait_for_listed(&mut view, Some("a.txt"), "Change on the branch");
    assert!(!compare.read_with(&view.cx, |page, _| page.is_open()));
    blame_there(&mut view);
    let first = summary(&mut view, &pane, 1);
    view.press("down enter");
    wait_for_listed(&mut view, None, &first);
    assert!(!compare.read_with(&view.cx, |page, _| page.is_open()));
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
}

/// A line that is not committed has no commit to select: the file's history starts at its newest one.
#[sgd_selfcheck_macros::view_test]
fn a_line_that_is_not_committed_leads_to_the_newest_commit_of_its_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_file_history_new");
    let dir = sandbox.repository("repo", &[("notes.txt", "1\n2\n")]);
    sandbox.write(&dir, "notes.txt", "1\n2\n3\n");
    sandbox.commit(&dir, "Grow");
    sandbox.write(&dir, "notes.txt", "1\n2\n3\n4\n");
    let mut view = ViewHarness::open(cx, &dir);
    let pane = pane(&mut view, false);
    view.click("unstaged:0");
    view.settle();
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    pane.update(&mut view.cx, |pane, cx| pane.file_diff.update(cx, |diff, cx| diff.move_mark_to(4, cx)));
    view.draw();
    assert_eq!(summary(&mut view, &pane, 4), "not committed");
    ask_for_the_files_history(&mut view, &pane);
    wait_for_listed(&mut view, Some("notes.txt"), "Grow");
}

#[sgd_selfcheck_macros::view_test]
fn a_file_behind_a_filter_shows_the_last_commit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_filter");
    let dir = sandbox.repository("repo", &[("notes.txt", "one\ntwo\n")]);
    crate::views::test_support::common::run(&dir, &["config", "filter.loud.clean", "tr a-z A-Z"]);
    crate::views::test_support::common::run(&dir, &["config", "filter.loud.required", "true"]);
    sandbox.write(&dir, ".gitattributes", "notes.txt filter=loud\n");
    sandbox.write(&dir, "notes.txt", "one\n2\n");
    let mut view = ViewHarness::open(cx, &dir);
    let pane = pane(&mut view, false);
    let row = view.read(|workspace, cx| workspace.unstaged_paths(cx).iter().position(|path| path == "notes.txt"));
    view.click(&format!("unstaged:{}", row.expect("the file is listed")));
    view.settle();
    assert!(view.command(BLAME), "a comparison that cannot be made has nothing against a blame");
    wait_for_blame(&mut view, &pane);
    let notice = pane.read_with(&view.cx, |pane, cx| pane.blame_state().read(cx).notice().cloned());
    assert!(notice.as_ref().is_some_and(|notice| notice.ends_with("This is the last commit.")), "{notice:?}");
    assert_eq!(shown_text(&mut view, &pane), "one\ntwo\n");
}

#[sgd_selfcheck_macros::view_test]
fn a_blame_follows_the_file_and_the_checked_out_commit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_follows");
    let dir = sandbox.repository("repo", &[("notes.txt", &numbered(1..=300))]);
    let edited = numbered(1..=300).replace("line 150\n", "staged\n");
    sandbox.write(&dir, "notes.txt", &edited);
    crate::views::test_support::common::run(&dir, &["add", "notes.txt"]);
    sandbox.write(&dir, "notes.txt", &edited.replace("line 200\n", "not staged\n"));
    let mut view = ViewHarness::open(cx, &dir);
    let pane = pane(&mut view, false);
    view.click("unstaged:0");
    view.settle();
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    pane.update(&mut view.cx, |pane, cx| pane.file_diff.update(cx, |diff, cx| diff.move_mark_to(200, cx)));
    view.draw();
    assert_eq!(summary(&mut view, &pane, 200), "not committed");
    let top = top_line(&mut view, &pane);
    assert!(top > 100, "{top}");
    // the file is written again
    sandbox.write(&dir, "notes.txt", &edited.replace("line 200\n", "not staged\n").replace("line 210\n", "more\n"));
    refresh(&mut view, &pane);
    assert!(view.wait_until({
        let pane = pane.clone();
        move |_, cx| match pane.read(cx).file_view().read(cx).state() {
            sgd_workspace::file_view::FileState::Shown { text, .. } => text.contains("\nmore\n"),
            _ => panic!("the lines stay until the new ones are there"),
        }
    }));
    view.draw();
    assert_eq!(summary(&mut view, &pane, 210), "not committed");
    assert_eq!((top_line(&mut view, &pane), marked(&mut view, &pane)), (top, Some(200)), "the place in the file stays");
    // what is staged is committed outside: the comparison beneath is the same, the names are not
    assert_eq!(summary(&mut view, &pane, 150), "not committed");
    crate::views::test_support::common::run(&dir, &["commit", "-q", "-m", "Commit the staged part"]);
    refresh(&mut view, &pane);
    let state = pane.clone();
    assert!(view.wait_until(move |_, cx| {
        let blame = state.read(cx).blame_state().read(cx);
        !blame.is_running() && blame.group_at(150).is_some_and(|(_, commit)| !commit.uncommitted)
    }));
    assert_eq!(summary(&mut view, &pane, 150), "Commit the staged part");
    assert_eq!(summary(&mut view, &pane, 200), "not committed");
}

#[sgd_selfcheck_macros::view_test]
fn a_blame_opens_where_the_comparison_was_and_white_space_keeps_the_place(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_place");
    let dir = sandbox.repository("repo", &[("notes.txt", &numbered(1..=900))]);
    sandbox.write(&dir, "notes.txt", &numbered(1..=900).replace("line 700\n", "seven hundred\n"));
    let mut view = ViewHarness::open(cx, &dir);
    let pane = pane(&mut view, false);
    view.click("unstaged:0");
    view.settle();
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    // (the comparison starts three lines above the change)
    let top = top_line(&mut view, &pane);
    assert!((690..=700).contains(&top), "{top}");
    assert_eq!(marked(&mut view, &pane), None);
    view.click("blame:whitespace");
    wait_for_blame(&mut view, &pane);
    assert_eq!(top_line(&mut view, &pane), top);
}

#[sgd_selfcheck_macros::view_test]
fn a_file_with_too_many_lines_ends_the_reading(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_blame_too_long");
    let long = "\n".repeat(sgd_model::MAX_SOURCE_ROWS + 1);
    let dir = sandbox.repository("repo", &[("long.txt", &long)]);
    sandbox.write(&dir, "long.txt", &format!("{long}more\n"));
    let mut view = ViewHarness::open(cx, &dir);
    let pane = pane(&mut view, false);
    view.click("unstaged:0");
    view.settle();
    assert!(view.command(BLAME));
    let state = pane.clone();
    assert!(view.wait_until(move |_, cx| {
        let pane = state.read(cx);
        matches!(pane.file_view().read(cx).state(), sgd_workspace::file_view::FileState::Message(_))
            && !pane.blame_state().read(cx).is_running()
    }));
    view.draw();
    A11yTree::of(&mut view.cx).expect(Role::Label, "This file is too large to show here.");
}

#[sgd_selfcheck_macros::view_test]
fn lines_that_were_not_looked_up_are_set_apart(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = bumped(cx, "view_blame_gaps");
    let pane = pane(&mut view, true);
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    assert!(view.bounds("blame:gap:1").is_none());
    let state = pane.read_with(&view.cx, |pane, _| pane.blame_state().clone());
    state.update(&mut view.cx, |state, cx| state.stop_short(4, cx));
    view.draw();
    view.draw();
    let group = view.bounds("blame:group:3").expect("the last group that is known");
    let gap = view.bounds("blame:gap:4").expect("what follows it");
    // (the hairline between them)
    assert_eq!(gap.origin.y, group.origin.y + group.size.height + gpui::px(1.0));
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Stopped: the lines without a name were not looked up.");
    assert!(tree.nodes().iter().any(|node| {
        node.name().starts_with("Lines 4 to ") && node.name().ends_with(": not looked up") && node.is(Role::Label)
    }));
}

/// The status row's Cancel goes away when it is pressed, and the keyboard with it.
#[sgd_selfcheck_macros::view_test]
fn a_keyboard_that_nothing_holds_goes_to_the_open_file(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = bumped(cx, "view_blame_focus");
    let pane = pane(&mut view, true);
    assert!(view.command(BLAME));
    wait_for_blame(&mut view, &pane);
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let reading = operations
        .update(&mut view.cx, |operations, cx| operations.start("Reading…", OperationOptions::READ, cx))
        .expect("a read starts");
    // (it is named when it takes longer than a moment)
    view.cx.executor().advance_clock(std::time::Duration::from_millis(160));
    view.settle();
    view.click("status:cancel");
    operations.update(&mut view.cx, |operations, cx| operations.cancelled(reading.id(), cx));
    view.draw();
    view.draw();
    view.press("down");
    assert!(pane.read_with(&view.cx, |pane, _| pane.shows_blame()), "the lists have the keyboard");
    assert!(marked(&mut view, &pane).is_some());
}
