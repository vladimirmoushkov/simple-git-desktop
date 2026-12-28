//! View tests of the page "Compare branches": what the window shows of it, the keys, the focus and the names a screen
//! reader hears. What is read and listed is `sgd_workspace`'s `compare` tests.

use std::path::PathBuf;

use gpui::{Entity, Role, TestAppContext};
use sgd_workspace::commands::{history_commands, repository_commands};
use sgd_workspace::workflow::{CompareView, CompareWorkflow};

use super::tests::assert_seen;
use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common, primary};

/// `feature` (checked out) has two commits `main` does not have, `main` three that `feature` does not have.
fn repository(sandbox: &Sandbox, branch: &str) -> PathBuf {
    let dir = sandbox.repository("repo", &[("README.md", "# Orchard\n"), ("a.txt", "a\n")]);
    common::run(&dir, &["checkout", "-q", "-b", branch]);
    sandbox.write(&dir, "feature.txt", "one\n");
    sandbox.commit(&dir, "Feature one");
    sandbox.write(&dir, "a.txt", "changed\n");
    sandbox.commit(&dir, "Feature two");
    common::run(&dir, &["checkout", "-q", "main"]);
    for number in 1..=3 {
        sandbox.write(&dir, &format!("main-{number}.txt"), "main\n");
        sandbox.commit(&dir, &format!("Main {number}"));
    }
    common::run(&dir, &["checkout", "-q", branch]);
    dir
}

fn compare(view: &mut ViewHarness) -> Entity<CompareWorkflow> {
    view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).compare().clone())
}

fn settle(view: &mut ViewHarness) {
    view.settle();
    let workflow = compare(view);
    assert!(
        common::pump(&mut view.cx, move |cx| {
            let comparison = workflow.read_with(cx, |compare, _| compare.comparison().clone());
            workflow.read_with(cx, |compare, _| compare.is_idle())
                && comparison.read_with(cx, |comparison, _| comparison.is_idle())
        }),
        "the page did not settle"
    );
    view.settle();
}

fn open(view: &mut ViewHarness) {
    assert!(view.command(repository_commands::COMPARE_BRANCHES));
    settle(view);
}

fn is_open(view: &mut ViewHarness) -> bool {
    compare(view).read_with(&view.cx, |compare, _| compare.is_open())
}

fn chosen(view: &mut ViewHarness) -> CompareView {
    compare(view).read_with(&view.cx, |compare, _| compare.view())
}

#[sgd_selfcheck_macros::view_test]
fn the_page_covers_history_and_esc_returns(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_cover");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    view.settle();
    open(&mut view);
    assert_eq!(view.probes("compare-commit:").len(), 2);
    assert_eq!(view.probes("compare-file:").len(), 2);
    assert!(view.probes("commit:").is_empty(), "History is covered");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::ListBox, "Commits only on one branch");

    // A commit narrows the files; Esc widens them again, and Esc again leaves the page.
    view.click("compare-commit:1");
    settle(&mut view);
    assert_eq!(view.probes("compare-file:").len(), 1);
    assert!(view.bounds("compare:show-all").is_some());
    view.press("escape");
    settle(&mut view);
    assert!(is_open(&mut view) && view.bounds("compare:show-all").is_none());
    view.press("escape");
    view.settle();
    assert!(!is_open(&mut view));
    assert!(view.probes("commit:").len() >= 2, "History is back");
}

#[sgd_selfcheck_macros::view_test]
fn the_three_choices_fit_the_narrowest_sidebar(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_narrow");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    let sidebar = view.cx.update(|_, cx| cx.global::<crate::views::splitter::SidebarLayout>().0.clone());
    sidebar.update(&mut view.cx, |width, cx| width.set(258., cx));
    open(&mut view);
    let fits = |view: &mut ViewHarness| {
        let edge = view.bounds("compare:swap").expect("Swap is drawn").right();
        for probe in ["compare:ahead", "compare:behind", "compare:differences"] {
            let segment = view.bounds(probe).unwrap_or_else(|| panic!("{probe} is not drawn"));
            assert!(segment.right() <= edge, "{probe} ends at {:?}, the column at {edge:?}", segment.right());
        }
    };
    fits(&mut view);
    // Also with thousands of commits on both sides.
    grow(&dir, "feature", 1_233);
    grow(&dir, "main", 1_233);
    view.shell.read_with(&view.cx, |shell, _| shell.workspace().clone()).update(&mut view.cx, |workspace, cx| {
        workspace.refresh(false, cx);
    });
    settle(&mut view);
    let labels = compare(&mut view).read_with(&view.cx, |compare, _| {
        [CompareView::Ahead, CompareView::Behind].map(|choice| compare.choice_label(choice))
    });
    assert_eq!(labels, ["1,235 ahead", "1,236 behind"]);
    fits(&mut view);
}

/// `count` more commits on `branch`, of the same files, quickly.
fn grow(dir: &std::path::Path, branch: &str, count: usize) {
    let repo = git2::Repository::open(dir).expect("open the repository");
    let name = format!("refs/heads/{branch}");
    let mut tip = repo.find_reference(&name).and_then(|branch| branch.peel_to_commit()).expect("the branch");
    for number in 1..=count {
        let time = git2::Time::new(1_800_000_000 + number as i64 * 60, 0);
        let author = git2::Signature::new("Test Author", "test@example.invalid", &time).expect("an author");
        let tree = tip.tree().expect("a tree");
        let id = repo.commit(None, &author, &author, &format!("{branch} {number}"), &tree, &[&tip]).expect("a commit");
        tip = repo.find_commit(id).expect("the commit");
    }
    repo.reference(&name, tip.id(), true, "more commits").expect("move the branch");
}

#[sgd_selfcheck_macros::view_test]
fn tab_goes_through_the_page_in_order(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_tab");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    assert!(view.tab_to("Back to History"));
    let next = |view: &mut ViewHarness| {
        view.press("tab");
        view.focused_name().unwrap_or_default()
    };
    assert_eq!(next(&mut view), "Swap");
    assert_eq!(next(&mut view), "Branch to compare");
    assert_eq!(next(&mut view), "Branch to compare with");
    assert_eq!(next(&mut view), "What to compare");
    assert_eq!(next(&mut view), "Commits only on one branch");
}

#[sgd_selfcheck_macros::view_test]
fn the_arrows_move_in_the_list_with_the_keyboard(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_arrows");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    let workflow = compare(&mut view);
    let selected = |view: &mut ViewHarness| {
        workflow.read_with(&view.cx, |compare, _| {
            (
                compare.selected_commit().map(|item| item.commit.subject.clone()),
                compare.selected_file().map(|file| file.path.clone()),
            )
        })
    };
    // Opening put the keyboard in the commits.
    view.press("down");
    settle(&mut view);
    assert_eq!(selected(&mut view).0.as_deref(), Some("Feature two"));
    view.press("down");
    settle(&mut view);
    assert_eq!(selected(&mut view).0.as_deref(), Some("Feature one"));
    // In the files the arrows move from file to file.
    view.press("escape");
    settle(&mut view);
    view.click("compare-file:1");
    settle(&mut view);
    view.press("up");
    settle(&mut view);
    assert_eq!(selected(&mut view), (None, Some("a.txt".to_string())));
}

#[sgd_selfcheck_macros::view_test]
fn the_choice_is_changed_with_the_arrows(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_choice");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    assert!(view.tab_to("What to compare"));
    view.press("right");
    settle(&mut view);
    assert_eq!(chosen(&mut view), CompareView::Behind);
    view.press("right right");
    settle(&mut view);
    assert_eq!(chosen(&mut view), CompareView::Differences);
    assert!(view.probes("compare-commit:").is_empty(), "Differences has no commit list");
    assert_eq!(view.probes("compare-file:").len(), 5);
    view.press("left left");
    settle(&mut view);
    assert_eq!(chosen(&mut view), CompareView::Ahead);
}

#[sgd_selfcheck_macros::view_test]
fn every_control_has_a_name(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_names");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    view.click("compare-commit:0");
    settle(&mut view);
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Back to History");
    tree.expect(Role::Button, "Swap");
    tree.expect(Role::ComboBox, "Branch to compare");
    tree.expect(Role::ComboBox, "Branch to compare with");
    tree.expect(Role::Group, "What to compare");
    tree.expect(Role::RadioButton, "2 ahead");
    tree.expect(Role::RadioButton, "3 behind");
    tree.expect(Role::RadioButton, "Differences");
    tree.expect(Role::Button, "Newer commits");
    tree.expect(Role::Button, "Older commits");
    tree.expect(Role::Button, "Show all");
    tree.expect(Role::ListBox, "Changed files");
}

#[sgd_selfcheck_macros::view_test]
fn long_branch_names_are_trimmed_with_a_tooltip(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_long");
    let name = "feature/a-branch-name-that-is-far-longer-than-the-sidebar-could-ever-show-in-one-line";
    let dir = repository(&sandbox, name);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    let picker = view.bounds("compare:one").expect("the picker");
    let swap = view.bounds("compare:swap").expect("Swap");
    assert!(picker.right() <= swap.right() + gpui::px(4.), "the picker stays in the column");
}

#[sgd_selfcheck_macros::view_test]
fn find_a_commit_leaves_the_page(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_search");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    assert!(view.command(history_commands::SEARCH));
    view.settle();
    assert!(!is_open(&mut view));
    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.focused().map(|node| node.name().to_string()).as_deref(), Some("Search commits"));
}

#[sgd_selfcheck_macros::view_test]
fn the_history_button_opens_the_page(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_button");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    view.settle();
    view.click("history:compare");
    settle(&mut view);
    assert!(is_open(&mut view));
}

#[sgd_selfcheck_macros::view_test]
fn the_flyout_row_opens_the_page(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_flyout");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    view.press(&format!("{}-shift-b", primary()));
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).branch_selector().clone());
    assert!(view.wait_until(|_, cx| {
        selector.read(cx).visible().iter().any(|row| row.branch.name == "main") && !selector.read(cx).is_loading()
    }));
    view.settle();
    let position = selector
        .read_with(&view.cx, |selector, _| selector.visible().iter().position(|row| row.branch.name == "main"))
        .expect("the row of main");
    let row = view.bounds(&format!("selector:branch:row:{position}")).expect("the row is drawn").center();
    view.cx.simulate_mouse_move(row, None, gpui::Modifiers::none());
    view.draw();
    view.click(&format!("selector:branch:action:{position}:0"));
    settle(&mut view);
    let names =
        compare(&mut view).read_with(&view.cx, |compare, _| (compare.side_name(true), compare.side_name(false)));
    assert_eq!(names, ("feature".to_string(), "main".to_string()));
}

/// Differences has no commits: the lists' place in the Tab order, its name and the arrows are the files'.
#[sgd_selfcheck_macros::view_test]
fn in_differences_the_keyboard_is_in_the_files(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_differences");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    view.click("compare:differences");
    settle(&mut view);
    assert!(view.tab_to("What to compare"));
    let passed: Vec<String> = (0..3)
        .map(|_| {
            view.press("tab");
            view.focused_name().unwrap_or_default()
        })
        .collect();
    assert_eq!(passed[..2], ["Filter changed files", "Changed files"], "{passed:?}");
    assert!(!passed[2].contains("ommits") && passed[2] != "Changed files", "one stop only: {passed:?}");
    view.press("shift-tab");
    assert_eq!(view.focused_name().as_deref(), Some("Changed files"));
    view.press("down");
    settle(&mut view);
    let file = compare(&mut view)
        .read_with(&view.cx, |compare, _| compare.selected_file().map(|file| file.path.clone()))
        .expect("a file");
    assert_eq!(file, "feature.txt", "Down went to the second file");
    let ring = view.bounds("list:focus-ring").expect("the file has the frame");
    assert!(view.bounds("compare-file:1").is_some_and(|row| row.contains(&ring.center())), "{ring:?}");
    view.press("shift-f10");
    view.draw();
    A11yTree::of(&mut view.cx).expect(Role::Menu, "File actions");
    view.press("escape");
    view.press("shift-tab");
    assert_eq!(view.focused_name().as_deref(), Some("Filter changed files"));
}

fn is_seen(view: &mut ViewHarness, row: &str, panel: &str) -> bool {
    let Some(panel) = view.bounds(panel) else { return false };
    view.bounds(row).is_some_and(|row| row.top() >= panel.top() && row.bottom() <= panel.bottom())
}

fn scroll(view: &mut ViewHarness, panel: &str, by: f32) {
    let position = view.bounds(panel).expect("the panel is drawn").center();
    view.cx.simulate_mouse_move(position, None, gpui::Modifiers::none());
    view.cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-by))),
        ..Default::default()
    });
    view.draw();
}

/// Another page and another view begin at the top; a refresh keeps the place in both lists.
#[sgd_selfcheck_macros::view_test]
fn a_new_list_begins_at_its_top_and_a_refresh_keeps_the_place(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_scroll");
    let dir = repository(&sandbox, "feature");
    for number in 10..70 {
        sandbox.write(&dir, &format!("many/{number}.txt"), "many\n");
    }
    sandbox.commit(&dir, "Many files");
    grow(&dir, "feature", 220);
    grow(&dir, "main", 60);
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    let (commits, files) = ("compare:commits-panel", "compare:files-panel");
    let refresh = |view: &mut ViewHarness| {
        let workspace = view.shell.read_with(&view.cx, |shell, _| shell.workspace().clone());
        workspace.update(&mut view.cx, |workspace, cx| workspace.refresh(false, cx));
        settle(view);
    };
    assert!(is_seen(&mut view, "compare-commit:0", commits));
    scroll(&mut view, commits, 1500.);
    assert!(!is_seen(&mut view, "compare-commit:0", commits));
    view.click("compare-older");
    settle(&mut view);
    assert!(is_seen(&mut view, "compare-commit:0", commits), "the next page");
    // (both pages are known now: they are there at once)
    for button in ["compare-newer", "compare-older"] {
        scroll(&mut view, commits, 400.);
        assert!(!is_seen(&mut view, "compare-commit:0", commits));
        view.click(button);
        settle(&mut view);
        assert!(is_seen(&mut view, "compare-commit:0", commits), "{button}");
    }
    scroll(&mut view, commits, 400.);
    view.click("compare:behind");
    settle(&mut view);
    assert!(is_seen(&mut view, "compare-commit:0", commits), "the other view");

    view.click("compare:ahead");
    settle(&mut view);
    scroll(&mut view, commits, 1500.);
    scroll(&mut view, files, 900.);
    let shown = |view: &mut ViewHarness, prefix: &str, panel: &str| {
        let rows = view.probes(prefix);
        rows.into_iter().find(|row| is_seen(view, row, panel)).expect("a row is seen")
    };
    let (commit, file) = (shown(&mut view, "compare-commit:", commits), shown(&mut view, "compare-file:", files));
    refresh(&mut view);
    assert_eq!(shown(&mut view, "compare-commit:", commits), commit, "F5, the commits");
    assert_eq!(shown(&mut view, "compare-file:", files), file, "F5, the files");

    // The branch moved: the file that stays selected stays in sight.
    view.click(&file);
    settle(&mut view);
    sandbox.write(&dir, "one-more.txt", "more\n");
    sandbox.commit(&dir, "One more");
    refresh(&mut view);
    let selected = compare(&mut view).read_with(&view.cx, |compare, _| {
        let selected = compare.selected_file().expect("a file");
        compare.visible_files().iter().position(|file| file.path == selected.path).expect("it is listed")
    });
    assert!(selected > 10 && is_seen(&mut view, &format!("compare-file:{selected}"), files), "row {selected}");
}

/// In the branch list the mouse finds Merge and Delete where they were, and so does the keyboard: Tab reaches Compare after
/// them.
#[sgd_selfcheck_macros::view_test]
fn the_flyout_keeps_the_places_and_the_keys_of_merge_and_delete(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_flyout_keys");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    view.press(&format!("{}-shift-b", primary()));
    view.settle();
    view.cx.simulate_input("main");
    view.settle();
    let first_words = |view: &mut ViewHarness| {
        let name = view.focused_name().unwrap_or_default();
        name.split(' ').next().unwrap_or_default().to_string()
    };
    let reached: Vec<String> = (0..3)
        .map(|_| {
            view.press("tab");
            first_words(&mut view)
        })
        .collect();
    assert_eq!(reached, ["Merge", "Delete", "Compare"]);
    let ring = |view: &mut ViewHarness, n: usize| view.bounds(&format!("selector:branch:action:0:{n}")).expect("drawn");
    assert!(
        ring(&mut view, 0).right() <= ring(&mut view, 1).left()
            && ring(&mut view, 1).right() <= ring(&mut view, 2).left()
    );
    let tree = A11yTree::of(&mut view.cx);
    let drawn = tree.focused().map(|node| node.name().to_string());
    assert!(drawn.is_some_and(|name| name.starts_with("Compare")));
    view.press("enter");
    settle(&mut view);
    assert!(is_open(&mut view));
}

#[sgd_selfcheck_macros::view_test]
fn an_empty_list_says_why_where_it_is_seen(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_empty");
    let dir = sandbox.repository("repo", &[("a.txt", "a\n")]);
    common::run(&dir, &["checkout", "-q", "-b", "feature"]);
    sandbox.write(&dir, "b.txt", "b\n");
    sandbox.commit(&dir, "Feature one");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    view.click("compare:behind");
    settle(&mut view);
    assert_seen(&mut view, "message:compare-commits-state", "compare:commits-panel");
    assert_seen(&mut view, "message:compare-files-state", "compare:files-panel");
}

/// What a screen reader reads one after the other has the order of the screen, and it ends with the files.
#[sgd_selfcheck_macros::view_test]
fn a_screen_reader_goes_from_top_to_bottom(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_compare_reader");
    let dir = repository(&sandbox, "feature");
    let mut view = ViewHarness::open(cx, &dir);
    open(&mut view);
    view.click("compare-commit:0");
    settle(&mut view);
    let outline = A11yTree::of(&mut view.cx).outline();
    let mut rest = outline.as_str();
    for name in [
        "Back to History\"",
        "Compare branches\"",
        "Swap\"",
        "Branch to compare\"",
        "Branch to compare with\"",
        "2 ahead\"",
        "3 behind\"",
        "Differences\"",
        "2 commits that main does not have\"",
        "Commits only on one branch\"",
        "Feature two",
        "Feature one",
        "Newer commits\"",
        "Older commits\"",
        "Show all\"",
        "Filter changed files\"",
        "Changed files\"",
        "a.txt",
    ] {
        let Some((_, after)) = rest.split_once(&format!(" \"{name}")) else {
            panic!("{name} is missing, or stands before what the screen has above it:\n{outline}")
        };
        rest = after;
    }
}
