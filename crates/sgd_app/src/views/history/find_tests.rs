//! View tests of the page "Find in files": the ways to it, what the window shows of it, the keys, the focus, a row's
//! menu and the names a screen reader hears. What is searched and listed is `sgd_workspace`'s `find` tests.

use std::path::PathBuf;

use gpui::{Entity, Role, TestAppContext};
use sgd_workspace::commands::{history_commands, repository_commands};
use sgd_workspace::workflow::FindWorkflow;

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common, primary};

fn repository(sandbox: &Sandbox) -> PathBuf {
    sandbox.repository(
        "repo",
        &[("README.md", "# Orchard\n"), ("a.txt", "one needle\ntwo\nneedle three\n"), ("src/b.txt", "needle\n")],
    )
}

pub(crate) fn find(view: &mut ViewHarness) -> Entity<FindWorkflow> {
    view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).find().clone())
}

/// Until the pause after typing has passed and the search has ended.
pub(crate) fn settle(view: &mut ViewHarness) {
    view.settle();
    common::drain(&mut view.cx, 300);
    let workflow = find(view);
    assert!(
        common::pump(&mut view.cx, move |cx| workflow.read_with(cx, |find, _| find.is_idle())),
        "the page did not settle"
    );
    view.settle();
}

pub(crate) fn open(view: &mut ViewHarness) {
    assert!(view.command(repository_commands::FIND_IN_FILES));
    settle(view);
}

pub(crate) fn type_(view: &mut ViewHarness, text: &str) {
    view.cx.simulate_input(text);
    settle(view);
}

pub(crate) fn is_open(view: &mut ViewHarness) -> bool {
    find(view).read_with(&view.cx, |find, _| find.is_open())
}

pub(crate) fn found(view: &mut ViewHarness) -> Vec<String> {
    find(view).read_with(&view.cx, |find, _| {
        find.files()
            .iter()
            .flat_map(|file| file.lines.iter().map(|line| format!("{}:{}", file.path, line.number)))
            .collect()
    })
}

fn shown(view: &mut ViewHarness) -> Option<String> {
    find(view).read_with(&view.cx, |find, _| find.shown().map(|(file, line)| format!("{}:{}", file.path, line.number)))
}

fn rows(view: &mut ViewHarness) -> usize {
    view.probes("find-row:").len()
}

fn clipboard(view: &mut ViewHarness) -> String {
    view.cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default()
}

#[sgd_selfcheck_macros::view_test]
fn the_key_opens_the_page_and_the_keys_go_through_what_is_found(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_keys");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    view.press(&format!("{}-shift-g", primary()));
    settle(&mut view);
    assert!(is_open(&mut view));
    assert_eq!(view.focused_name().as_deref(), Some("Search in files"));
    assert!(view.probes("commit:").is_empty(), "History is covered");

    type_(&mut view, "needle");
    assert_eq!(found(&mut view), ["a.txt:1", "a.txt:3", "src/b.txt:1"]);
    assert_eq!(rows(&mut view), 5);

    // Down leaves the field for the list; Enter shows the line; Left folds the file, Right opens it.
    view.press("down");
    view.press("down");
    view.press("enter");
    settle(&mut view);
    assert_eq!(shown(&mut view).as_deref(), Some("a.txt:1"));
    assert!(view.bounds("file:name").is_some(), "the file is beside the list");
    assert_eq!(view.focused_name().as_deref(), Some("Line 1: one needle"), "the keyboard stays in the list");
    view.press("left");
    view.draw();
    assert_eq!(rows(&mut view), 3);
    view.press("right");
    view.draw();
    assert_eq!(rows(&mut view), 5);

    view.press("escape");
    settle(&mut view);
    assert!(!is_open(&mut view));
    assert!(!view.probes("commit:").is_empty(), "History is back");
    assert!(view.bounds("file:name").is_none(), "and its comparison");

    // Opened again, the question stands selected: typing replaces it.
    view.press(&format!("{}-shift-g", primary()));
    settle(&mut view);
    assert_eq!(rows(&mut view), 5, "what was found still stands");
    type_(&mut view, "two");
    assert_eq!(found(&mut view), ["a.txt:2"]);
    // Esc in the field leaves too.
    view.press("escape");
    settle(&mut view);
    assert!(!is_open(&mut view));
}

#[sgd_selfcheck_macros::view_test]
fn the_button_beside_refresh_opens_the_page_from_both_tabs(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_button");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    for tab in ["tab:changes", "tab:history"] {
        view.click(tab);
        view.settle();
        view.click("find-in-files");
        settle(&mut view);
        assert!(is_open(&mut view) && view.bounds("find:field").is_some(), "from {tab}");
        view.press("escape");
        settle(&mut view);
    }
}

#[sgd_selfcheck_macros::view_test]
fn the_tab_strip_holds_both_tabs_and_both_buttons_in_the_narrowest_window(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_strip");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    // Many changes, for the widest count beside "Changes".
    for number in 0..1200 {
        sandbox.write(&dir, &format!("many/{number}.txt"), "x\n");
    }
    view.shell.read_with(&view.cx, |shell, _| shell.workspace().clone()).update(&mut view.cx, |workspace, cx| {
        workspace.refresh(false, cx);
    });
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    let sidebar = view.cx.update(|_, cx| cx.global::<crate::views::splitter::SidebarLayout>().0.clone());
    sidebar.update(&mut view.cx, |width, cx| width.set(258., cx));
    for scale in [1.0, 2.0] {
        view.cx.simulate_scale_factor_change(scale);
        view.settle();
        let strip = ["tab:changes", "tab:history", "find-in-files", "refresh"]
            .map(|probe| view.bounds(probe).unwrap_or_else(|| panic!("{probe} is not drawn at {scale}")));
        for pair in strip.windows(2) {
            assert!(pair[0].right() <= pair[1].left(), "{pair:?} overlap at {scale}");
        }
        assert!(strip[3].right() <= gpui::px(258.), "Refresh ends at {:?} at {scale}", strip[3].right());
    }
}

#[sgd_selfcheck_macros::view_test]
fn tab_goes_through_the_page_in_order(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_tab");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    type_(&mut view, "needle");
    let next = |view: &mut ViewHarness| {
        view.press("tab");
        view.focused_name().unwrap_or_default()
    };
    assert_eq!(view.focused_name().as_deref(), Some("Search in files"));
    assert_eq!(next(&mut view), "Match case");
    assert_eq!(next(&mut view), "Whole words");
    assert_eq!(next(&mut view), "Regular expression");
    assert_eq!(next(&mut view), "In folder (optional)");
    assert_eq!(next(&mut view), "With new files");
    assert_eq!(next(&mut view), "Matching lines");

    // The keyboard does what the mouse does: Space on a choice.
    view.press("shift-tab shift-tab shift-tab shift-tab shift-tab");
    assert_eq!(view.focused_name().as_deref(), Some("Match case"));
    view.press("space");
    settle(&mut view);
    assert!(find(&mut view).read_with(&view.cx, |find, _| find.question().match_case));
    view.press("shift-tab shift-tab");
    assert_eq!(view.focused_name().as_deref(), Some("Back to History"));
    view.press("enter");
    settle(&mut view);
    assert!(!is_open(&mut view));
}

#[sgd_selfcheck_macros::view_test]
fn every_control_and_row_has_a_name(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_names");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    type_(&mut view, "needle");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Back to History");
    tree.expect(Role::TextInput, "Search in files");
    tree.expect(Role::Button, "Match case");
    tree.expect(Role::Button, "Whole words");
    tree.expect(Role::Button, "Regular expression");
    tree.expect(Role::TextInput, "In folder (optional)");
    tree.expect(Role::CheckBox, "With new files");
    tree.expect(Role::ListBox, "Matching lines");
    tree.expect(Role::ListBoxOption, "a.txt, 2 lines");
    tree.expect(Role::ListBoxOption, "Line 1: one needle");
    tree.expect(Role::ListBoxOption, "src/b.txt, 1 line");
}

#[sgd_selfcheck_macros::view_test]
fn a_row_has_a_menu_with_open_and_copy(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_menu");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    type_(&mut view, "needle");
    view.press("down down");
    view.draw();
    view.press("shift-f10");
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::MenuItem, "History of this file");
    tree.expect(Role::MenuItem, "Blame");
    tree.expect(Role::MenuItem, "Open in editor");
    tree.expect(Role::MenuItem, "Copy path");
    tree.expect(Role::MenuItem, "Copy line");
    view.click("menu:find:copy-line");
    view.settle();
    assert_eq!(clipboard(&mut view), "one needle");
    view.press("shift-f10");
    view.settle();
    view.click("menu:find:copy-path");
    view.settle();
    let path = PathBuf::from(clipboard(&mut view));
    assert!(path.is_absolute() && path.ends_with("a.txt"), "{path:?}");

    // A file's row has no line to copy.
    view.press("up");
    view.press("shift-f10");
    view.settle();
    assert!(view.bounds("menu:find:copy-path").is_some());
    assert!(view.bounds("menu:find:copy-line").is_none());
    view.press("escape");
    view.settle();
    assert!(is_open(&mut view), "Esc closed the menu, not the page");
}

#[sgd_selfcheck_macros::view_test]
fn a_hint_and_what_is_no_pattern_are_said(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_pattern");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    view.click("find:regex");
    settle(&mut view);
    view.click("find:field");
    view.settle();
    type_(&mut view, "a(");
    assert_eq!(rows(&mut view), 0);
    let state = find(&mut view).read_with(&view.cx, |find, _| find.state().clone());
    let message = state.read_with(&view.cx, |state, _| state.message().to_string());
    assert!(message.starts_with("At character "), "{message}");
    assert!(view.bounds("find:hint").is_none());
    view.press(&format!("{}-a", primary()));
    type_(&mut view, "\\d+");
    assert!(view.bounds("find:hint").is_some());
}

#[sgd_selfcheck_macros::view_test]
fn long_names_and_lines_stay_in_the_column(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_long");
    let folder = "a-folder-whose-name-is-far-longer-than-the-sidebar-could-ever-show";
    let name = format!("{folder}/a-file-whose-name-is-far-longer-than-the-sidebar-could-ever-show.txt");
    let line = format!("{} needle {}\n", "word ".repeat(40), "word ".repeat(400));
    let dir = sandbox.repository("repo", &[(name.as_str(), line.as_str())]);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    type_(&mut view, "needle");
    let list = view.bounds("find:list").expect("the list");
    assert_eq!(rows(&mut view), 2);
    for row in view.probes("find-row:") {
        let bounds = view.bounds(&row).expect("a row");
        assert!(bounds.right() <= list.right() + gpui::px(1.), "{row} is wider than the list");
        assert_eq!(bounds.size.height, gpui::px(24.), "{row} is one line high");
    }
}

/// More of the answer comes in while a person has scrolled the list: it stays where it is. A new question begins at the top.
#[sgd_selfcheck_macros::view_test]
fn what_is_found_later_does_not_scroll_the_list_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_scroll");
    let dir = sandbox
        .repository("repo", &[("a.txt", "needle\n".repeat(200).as_str()), ("b.txt", "pin\n".repeat(200).as_str())]);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    type_(&mut view, "needle");
    let first_is_seen = |view: &mut ViewHarness| {
        let list = view.bounds("find:list").expect("the list");
        view.bounds("find-row:0").is_some_and(|row| row.top() >= list.top())
    };
    assert!(first_is_seen(&mut view));
    let position = view.bounds("find:list").expect("the list").center();
    view.cx.simulate_mouse_move(position, None, gpui::Modifiers::none());
    view.cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-900.))),
        ..Default::default()
    });
    view.draw();
    assert!(!first_is_seen(&mut view), "the list was scrolled");
    // (as each piece of an answer says it)
    find(&mut view).update(&mut view.cx, |_, cx| cx.emit(sgd_workspace::workflow::FindEvent::RowsChanged));
    view.settle();
    assert!(!first_is_seen(&mut view), "and stays so");
    view.press(&format!("{}-a", primary()));
    type_(&mut view, "pin");
    assert_eq!(found(&mut view).len(), 200);
    assert!(first_is_seen(&mut view), "another answer begins at the top");
}

/// The keyboard goes on in History once the page is left, from its field and from its list.
#[sgd_selfcheck_macros::view_test]
fn history_has_the_keyboard_after_the_page(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_leave");
    let dir = repository(&sandbox);
    sandbox.write(&dir, "a.txt", "needle again\n");
    sandbox.commit(&dir, "Second");
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    view.settle();
    view.click("commit:0");
    view.settle();
    let selected = |view: &mut ViewHarness| {
        view.shell.read_with(&view.cx, |shell, cx| {
            let history = shell.workspace().read(cx).history().read(cx);
            history.selected_commit().map(|item| item.subject.to_string())
        })
    };
    assert_eq!(selected(&mut view).as_deref(), Some("Second"));
    for from_the_list in [false, true] {
        open(&mut view);
        view.press(&format!("{}-a", primary()));
        type_(&mut view, "needle");
        if from_the_list {
            view.press("down");
        }
        view.press("escape");
        settle(&mut view);
        assert!(!is_open(&mut view));
        assert_eq!(selected(&mut view).as_deref(), Some("Second"), "the selection is still there");
        view.press("down");
        view.settle();
        assert_ne!(
            selected(&mut view).as_deref(),
            Some("Second"),
            "Down moves in History, from the list: {from_the_list}"
        );
        view.press("up");
        view.settle();
    }
}

#[sgd_selfcheck_macros::view_test]
fn find_a_commit_leaves_the_page(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_find_search");
    let dir = repository(&sandbox);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    assert!(view.command(history_commands::SEARCH));
    view.settle();
    assert!(!is_open(&mut view));
    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.focused().map(|node| node.name().to_string()).as_deref(), Some("Search commits"));
}
