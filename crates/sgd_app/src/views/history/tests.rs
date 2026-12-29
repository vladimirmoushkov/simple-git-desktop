//! View tests of the History tab: the equivalents of the C# self-check area `history` (`Shots/HistoryCheck.cs`,
//! `CherryPickCheck.cs`) that are about what the window shows and does with the mouse and keys: the rows and their marks,
//! selection with Ctrl and Shift, the squash bar, the context menu, search, merge parents, another branch's History, the
//! Undo row action and the accessibility tree. The comparison's toolbar has its tests in `comparison/tests.rs`. The
//! writes themselves (undo, squash, cherry-pick) are covered by `sgd_workspace`'s `history_actions` and
//! `cherry_pick_actions` tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Entity, Modifiers, MouseButton, Role, TestAppContext};
use sgd_workspace::workflow::HistoryWorkflow;

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common};

/// Eight commits on `main`, a merged branch in the middle, the three newest linear (squashable). `service.txt` has
/// 60 lines and "Bump the version" changes two places of it.
pub(crate) fn fixture(sandbox: &Sandbox) -> PathBuf {
    let dir = sandbox.repository("repo", &[("README.md", "# Orchard\n")]);
    let service: String = (1..=60).map(|n| format!("line {n}\n")).collect();
    sandbox.write(&dir, "src/service.txt", &service);
    sandbox.commit(&dir, "Add the service");
    common::run(&dir, &["checkout", "-q", "-b", "feature/heat-wave"]);
    sandbox.write(&dir, "heat.txt", "warm\n");
    sandbox.commit(&dir, "Add the heat wave");
    common::run(&dir, &["checkout", "-q", "-"]);
    sandbox.write(&dir, "docs/guide.md", "guide\n");
    sandbox.commit(&dir, "Write the guide");
    common::run(&dir, &["merge", "-q", "--no-ff", "-m", "Merge the heat wave", "feature/heat-wave"]);
    let bumped = service.replace("line 3\n", "line three\n").replace("line 50\n", "line fifty\n");
    sandbox.write(&dir, "src/service.txt", &bumped);
    sandbox.commit(&dir, "Bump the version");
    sandbox.write(&dir, "src/service.txt", &format!("{bumped}line 61\n"));
    sandbox.commit(&dir, "Tidy the logging");
    sandbox.write(&dir, "README.md", "# Orchard\n\nPolished.\n");
    sandbox.commit(&dir, "Polish the wording");
    // Another branch with two commits `main` does not have, for the cherry-pick checks.
    common::run(&dir, &["branch", "side/work", "HEAD~6"]);
    common::run(&dir, &["checkout", "-q", "side/work"]);
    sandbox.write(&dir, "side-one.txt", "one\n");
    sandbox.commit(&dir, "Side work one");
    sandbox.write(&dir, "side-two.txt", "two\n");
    sandbox.commit(&dir, "Side work two");
    common::run(&dir, &["checkout", "-q", "main"]);
    dir
}

pub(crate) fn open_history(cx: &mut TestAppContext, dir: &Path) -> ViewHarness {
    open_history_of(cx, dir, 8)
}

fn open_history_of(cx: &mut TestAppContext, dir: &Path, commits: usize) -> ViewHarness {
    let mut view = ViewHarness::open(cx, dir);
    view.click("tab:history");
    assert!(
        view.wait_until(|workspace, cx| workspace.history_commits(cx).len() == commits),
        "History did not show the commits"
    );
    assert!(
        view.wait_until(|workspace, cx| !workspace.commit_file_paths(cx).is_empty()),
        "the newest commit's files were not shown"
    );
    view.settle();
    view
}

/// A repository without a commit: the picker still names the branch, and no legend stands over the empty list.
#[sgd_selfcheck_macros::view_test]
fn an_empty_repositorys_picker_names_the_branch(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_unborn");
    let dir = sandbox.repository("repo", &[]);
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    view.settle();
    assert!(view.wait_until(|_, _| true));
    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.expect(Role::ComboBox, "History of").value.as_deref(), Some("main, no commits yet"));
}

fn history(view: &mut ViewHarness) -> Entity<HistoryWorkflow> {
    view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).history().clone())
}

fn selected_subjects(view: &mut ViewHarness) -> Vec<String> {
    let history = history(view);
    history.read_with(&view.cx, |history, _| {
        history.selected_in_list_order().iter().map(|item| item.subject.to_string()).collect()
    })
}

fn click_with(view: &mut ViewHarness, id: &str, modifiers: Modifiers) {
    let bounds = view.bounds(id).unwrap_or_else(|| panic!("the probe {id} is not drawn"));
    view.cx.simulate_click(bounds.center(), modifiers);
    view.cx.run_until_parked();
}

fn right_click(view: &mut ViewHarness, id: &str) {
    let bounds = view.bounds(id).unwrap_or_else(|| panic!("the probe {id} is not drawn"));
    view.cx.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
    view.cx.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    view.draw();
}

fn menu_labels(view: &mut ViewHarness) -> Vec<String> {
    let tab = view.read(|workspace, _| workspace.history_tab().clone());
    tab.read_with(&view.cx, |tab, cx| {
        tab.commit_menu.read(cx).items().into_iter().map(|item| item.label.to_string()).collect()
    })
}

fn primary() -> Modifiers {
    if cfg!(target_os = "macos") { Modifiers::command() } else { Modifiers::control() }
}

fn wait_history_idle(view: &mut ViewHarness) {
    let history = history(view);
    assert!(
        common::pump(&mut view.cx, move |cx| history.read_with(cx, |history, _| history.is_idle())),
        "History did not settle"
    );
    view.settle();
}

#[sgd_selfcheck_macros::view_test]
fn history_shows_the_commits_selects_the_newest_and_its_first_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_rows");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    assert!(view.probes("commit:").len() >= 6, "the commits have rows");
    let history = history(&mut view);
    history.read_with(&view.cx, |history, _| {
        assert_eq!(history.summary().as_ref(), "1–8 of 8");
        assert_eq!(history.selected_commit().unwrap().subject.as_ref(), "Polish the wording");
        assert!(history.selected_file().is_some(), "its first file is shown");
        assert!(history.commits()[0].can_undo(), "the tip row offers Undo");
        assert!(!history.commits()[1].can_undo());
    });
    let (first, second) = (view.bounds("commit:0").unwrap(), view.bounds("commit:1").unwrap());
    assert!(second.origin.y > first.origin.y, "newest first");
    assert!(view.bounds("file:0").is_some());
    assert!(view.bounds("undo:0").is_some(), "the tip row shows its Undo action");
    assert!(view.bounds("undo:1").is_none());
}

#[sgd_selfcheck_macros::view_test]
fn home_and_end_go_to_the_ends_of_the_commits_and_of_the_files(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_jump");
    let dir = fixture(&sandbox);
    sandbox.write(&dir, "a.txt", "a\n");
    sandbox.write(&dir, "b.txt", "b\n");
    sandbox.write(&dir, "c.txt", "c\n");
    sandbox.commit(&dir, "Three files");
    let mut view = open_history_of(cx, &dir, 9);
    let subjects = |view: &mut ViewHarness| {
        history(view).read_with(&view.cx, |history, _| {
            history.commits().iter().map(|item| item.subject.to_string()).collect::<Vec<_>>()
        })
    };
    let all = subjects(&mut view);
    view.click("commit:0");
    view.press("end");
    assert_eq!(selected_subjects(&mut view), all[8..]);
    view.press("home");
    assert_eq!(selected_subjects(&mut view), all[..1]);
    view.press("shift-end");
    assert_eq!(selected_subjects(&mut view), all);
    view.press("shift-home");
    assert_eq!(selected_subjects(&mut view), all[..1]);
    wait_history_idle(&mut view);

    // The files have keys of their own once they have the keyboard; the commit stays.
    let file = |view: &mut ViewHarness| {
        history(view).read_with(&view.cx, |history, _| history.selected_file().map(|file| file.path.clone()))
    };
    let files = view.read(|workspace, cx| workspace.commit_file_paths(cx));
    assert!(files.len() >= 3, "{files:?}");
    view.click("file:0");
    view.press("end");
    assert_eq!(file(&mut view).as_ref(), files.last());
    view.press("home");
    assert_eq!(file(&mut view).as_ref(), files.first());
    assert_eq!(selected_subjects(&mut view), all[..1]);
}

/// Nobody touches the window: the ages in it go on by themselves, and only while someone can see them.
#[sgd_selfcheck_macros::view_test]
fn an_age_goes_on_while_the_window_stands_open(cx: &mut TestAppContext) {
    use sgd_workspace::threading::Clock as _;
    let sandbox = Sandbox::new("view_history_ages");
    let dir = fixture(&sandbox);
    sandbox.write(&dir, "now.txt", "now\n");
    common::run(&dir, &["add", "now.txt"]);
    common::run(&dir, &["commit", "-m", "Made just now"]);
    let mut view = open_history_of(cx, &dir, 9);
    let age = |view: &mut ViewHarness| {
        let row = A11yTree::of(&mut view.cx).all(Role::ListBoxOption)[0].name().to_string();
        assert!(row.starts_with("Made just now, "), "{row}");
        row.rsplit(", ").find(|part| part.ends_with("ago") || *part == "just now").unwrap_or_default().to_string()
    };
    age(&mut view);
    let pass = |view: &mut ViewHarness, seconds: u64| {
        view.clock.advance(Duration::from_secs(seconds));
        view.cx.executor().advance_clock(Duration::from_secs(seconds));
        view.cx.run_until_parked();
    };
    // The test's clock stands before the commit: up to the commit, and two minutes on.
    let made = chrono::Utc::now();
    view.clock.advance((made - view.clock.now()).to_std().unwrap() + Duration::from_secs(125));
    pass(&mut view, 30);
    assert_eq!(age(&mut view), "2 minutes ago");
    pass(&mut view, 30);
    assert_eq!(age(&mut view), "3 minutes ago");
    pass(&mut view, 20);
    assert_eq!(age(&mut view), "3 minutes ago");

    // Behind other windows or minimized nothing is drawn; back in sight the ages are right at once.
    view.cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    view.cx.run_until_parked();
    pass(&mut view, 300);
    assert_eq!(age(&mut view), "3 minutes ago");
    view.cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    view.cx.run_until_parked();
    assert_eq!(age(&mut view), "8 minutes ago");
    pass(&mut view, 60);
    assert_eq!(age(&mut view), "9 minutes ago");
}

#[sgd_selfcheck_macros::view_test]
fn a_click_on_a_commit_shows_its_files_and_a_click_on_a_file_shows_that_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_click");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    // Newest first: polish, tidy, bump, merge, guide, heat wave, service.
    view.click("commit:4");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["docs/guide.md"]));
    assert_eq!(selected_subjects(&mut view), ["Write the guide"]);
    view.settle();
    view.click("commit:2");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    let history = history(&mut view);
    let shown = history.read_with(&view.cx, |history, _| history.selected_file().map(|file| file.path.clone()));
    assert_eq!(shown.as_deref(), Some("src/service.txt"));
    // A click on the one file row keeps it shown.
    view.click("file:0");
    assert_eq!(selected_subjects(&mut view), ["Bump the version"]);
}

#[sgd_selfcheck_macros::view_test]
fn shift_and_ctrl_clicks_select_several_commits_and_the_squash_bar_follows(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_multi");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    // One commit selected: no bar.
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.find(Role::Group, "Selection").is_none());

    // Shift+click the third row: the three newest, which can be squashed.
    click_with(&mut view, "commit:2", Modifiers::shift());
    assert_eq!(selected_subjects(&mut view), ["Polish the wording", "Tidy the logging", "Bump the version"]);
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Group, "Selection");
    tree.expect(Role::Button, "Squash 3 commits…");
    tree.expect(Role::Button, "Clear the selection");
    assert_eq!(tree.expect(Role::Label, "3 commits selected").name(), "3 commits selected");
    let history = history(&mut view);
    history.read_with(&view.cx, |history, _| {
        assert!(history.show_squash_bar());
        assert!(history.squash().allowed, "three consecutive commits at the tip can be squashed");
    });

    // Ctrl+click the middle one off: the gap is not squashable and the command says why.
    click_with(&mut view, "commit:1", primary());
    assert_eq!(selected_subjects(&mut view), ["Polish the wording", "Bump the version"]);
    let reason = history.read_with(&view.cx, |history, _| history.squash().reason.clone());
    assert!(reason.contains("consecutive"), "{reason}");
    // The squash button is there, with the reason in its help (the command's tooltip).
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Squash 2 commits…");

    // Clear the selection keeps the shown commit only, and the bar goes.
    view.click("selection:clear");
    assert_eq!(selected_subjects(&mut view).len(), 1);
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.find(Role::Group, "Selection").is_none());
}

#[sgd_selfcheck_macros::view_test]
fn the_context_menu_counts_the_selection_and_leaves_out_what_does_not_apply(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_menu");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    // A right-click on a row outside the selection selects it; the menu has the single-commit entries.
    right_click(&mut view, "commit:1");
    assert_eq!(selected_subjects(&mut view), ["Tidy the logging"]);
    assert_eq!(
        menu_labels(&mut view),
        ["Copy commit ID", "Copy commit message", "Copy commit details", "Undo commit…"],
        "no cherry-pick on this branch's own history, no squash for one commit"
    );
    view.press("escape");
    assert!(menu_labels(&mut view).is_empty(), "Escape closes the menu");

    // With three commits selected: counted labels, Squash instead of Undo, no terminal.
    click_with(&mut view, "commit:0", Modifiers::none());
    click_with(&mut view, "commit:2", Modifiers::shift());
    right_click(&mut view, "commit:1");
    assert_eq!(selected_subjects(&mut view).len(), 3, "a right-click inside the selection keeps it");
    assert_eq!(menu_labels(&mut view), ["Copy 3 commit IDs", "Copy 3 commit messages", "Squash 3 commits…"]);
    // The first enabled item has the keyboard at once: Enter chooses it and the menu closes.
    view.press("enter");
    assert!(menu_labels(&mut view).is_empty(), "choosing closes the menu");
}

#[sgd_selfcheck_macros::view_test]
fn search_with_enter_and_esc(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_search");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    // Primary+F focuses the search box.
    assert!(view.command(sgd_workspace::commands::history_commands::SEARCH));
    view.press("b u m p enter");
    let history = history(&mut view);
    assert!(
        view.wait_until({
            let history = history.clone();
            move |_, cx| history.read(cx).active_query() == Some("bump") && !history.read(cx).is_loading_commits()
        }),
        "Enter did not search"
    );
    view.settle();
    history.read_with(&view.cx, |history, _| {
        assert_eq!(history.commits().len(), 1);
        assert_eq!(history.summary().as_ref(), "1 match");
    });
    assert_eq!(view.probes("commit:"), ["commit:0"]);
    // The clear button is there while there is text; Esc clears the search and the text.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Clear search");
    view.press("escape");
    assert!(view.wait_until(|workspace, cx| workspace.history_commits(cx).len() == 8), "Esc did not clear the search");
    view.settle();
    history.read_with(&view.cx, |history, _| {
        assert!(history.active_query().is_none());
        assert_eq!(history.search_text(), "");
    });
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.find(Role::Button, "Clear search").is_none());
}

#[sgd_selfcheck_macros::view_test]
fn a_merge_commit_offers_its_parents_and_other_commits_do_not(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_parents");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.find(Role::ComboBox, "Compare with parent").is_none(), "the tip is not a merge");
    // The merge is the fourth row.
    view.click("commit:3");
    assert!(view.wait_until(|workspace, cx| workspace.selected_commit_id(cx).is_some()));
    let history = history(&mut view);
    assert!(common::pump(&mut view.cx, {
        let history = history.clone();
        move |cx| history.read_with(cx, |history, _| history.is_merge() && !history.is_loading_files())
    }));
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::ComboBox, "Compare with parent");
    history.read_with(&view.cx, |history, _| {
        assert_eq!(history.parent_choices().len(), 2);
        assert!(history.selected_parent().unwrap().label.starts_with("Parent 1 · "));
    });
    let first_parent_files = view.read(|workspace, cx| workspace.commit_file_paths(cx));
    history.update(&mut view.cx, |history, cx| {
        let second = history.parent_choices()[1].clone();
        history.set_selected_parent(Some(second), cx);
    });
    assert!(common::pump(&mut view.cx, {
        let history = history.clone();
        move |cx| history.read_with(cx, |history, _| !history.is_loading_files())
    }));
    let second_parent_files = view.read(|workspace, cx| workspace.commit_file_paths(cx));
    assert_ne!(first_parent_files, second_parent_files, "another parent compares with other files");
}

#[sgd_selfcheck_macros::view_test]
fn another_branchs_history_marks_its_commits_and_offers_the_cherry_pick(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_other_branch");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    let history = history(&mut view);

    // The checked-out branch is first; the picker names it with its caption.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::ComboBox, "History of");
    assert!(tree.find(Role::Label, "marks commits that main does not have").is_none());
    assert!(common::pump(&mut view.cx, {
        let history = history.clone();
        move |cx| history.read_with(cx, |history, _| history.branches().iter().any(|branch| branch.name == "side/work"))
    }));

    // Choose the other branch.
    history.update(&mut view.cx, |history, cx| {
        let branch = history.branches().iter().find(|branch| branch.name == "side/work").cloned().unwrap();
        history.select_branch(&branch, cx);
    });
    assert!(common::pump(&mut view.cx, {
        let history = history.clone();
        move |cx| {
            history.read_with(cx, |history, _| {
                history.is_other_branch() && history.commits().first().is_some_and(|row| row.subject == "Side work two")
            })
        }
    }));
    wait_history_idle(&mut view);
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "not checked out here");
    tree.expect(Role::Label, "marks commits that main does not have");
    history.read_with(&view.cx, |history, _| {
        assert!(history.commits()[0].is_missing(), "a commit the checked-out branch lacks has the mark");
    });

    // Two commits selected: the bar offers the cherry-pick, not the squash; the menu leads with it.
    view.click("commit:0");
    click_with(&mut view, "commit:1", Modifiers::shift());
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Cherry-pick 2 commits…");
    assert!(tree.find(Role::Button, "Squash 2 commits…").is_none());
    right_click(&mut view, "commit:0");
    let labels = menu_labels(&mut view);
    assert!(labels[0].starts_with("Cherry-pick 2 commits to main"), "{labels:?}");
    assert!(labels.contains(&"Copy 2 commit IDs".to_string()));
    assert!(!labels.iter().any(|label| label.starts_with("Undo") || label.starts_with("Squash")), "{labels:?}");

    // Choosing the first entry (it is highlighted at once: Enter) closes the menu and opens the cherry-pick dialog.
    view.press("enter");
    assert!(menu_labels(&mut view).is_empty());
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open()),
        "the cherry-pick dialog did not open"
    );
}

#[sgd_selfcheck_macros::view_test]
fn the_undo_row_action_selects_its_row_and_asks_for_confirmation(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_undo");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    // Another commit first, so the action has to select its own row.
    view.click("commit:3");
    view.settle();
    click_with(&mut view, "commit:0", Modifiers::none());
    view.settle();
    view.click("undo:0");
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open()),
        "the undo confirmation did not open"
    );
    assert_eq!(selected_subjects(&mut view), ["Polish the wording"]);
}

#[sgd_selfcheck_macros::view_test]
fn every_control_of_history_has_a_name_and_the_rows_say_where_they_are(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_a11y");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    let tree = A11yTree::of(&mut view.cx);
    let unnamed: Vec<String> =
        tree.unnamed_controls().iter().map(|node| format!("{} {}", node.role, node.key)).collect();
    assert!(unnamed.is_empty(), "controls without a name: {unnamed:?}\n{}", tree.outline());
    tree.expect(Role::ListBox, "Commits");
    tree.expect(Role::ListBox, "Changed files");
    tree.expect(Role::TextInput, "Search commits");
    tree.expect(Role::TextInput, "Filter changed files");
    tree.expect(Role::Button, "Copy commit ID");
    tree.expect(Role::Button, "Older commits");
    // The first row: subject, short ID, author, age; selected, 1 of 8.
    let rows = tree.all(Role::ListBoxOption);
    let row =
        rows.iter().find(|node| node.name().starts_with("Polish the wording, ")).expect("the newest commit's row");
    assert_eq!(row.selected, Some(true));
    assert_eq!(row.size, Some(8));
}

#[sgd_selfcheck_macros::view_test]
fn the_menu_highlights_its_first_item_and_keys_move_and_choose(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_menu_keys");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    let highlighted = |view: &mut ViewHarness| -> String {
        let tree = A11yTree::of(&mut view.cx);
        tree.expect(Role::Menu, "Commit actions").value.clone().unwrap_or_default()
    };

    // Opened: the first enabled item is highlighted, and the menu holds the focus.
    right_click(&mut view, "commit:0");
    assert_eq!(highlighted(&mut view), "Copy commit ID");
    view.press("down");
    assert_eq!(highlighted(&mut view), "Copy commit message");
    view.press("end");
    assert_eq!(highlighted(&mut view), "Undo commit…", "the tip can be undone");
    view.press("up");
    assert_eq!(highlighted(&mut view), "Copy commit details");
    view.press("home");
    assert_eq!(highlighted(&mut view), "Copy commit ID");
    // A click outside closes it without choosing; focus returns, so the list keys work again.
    view.click_at(900., 600.);
    assert!(menu_labels(&mut view).is_empty());
    // A disabled item is skipped by the keys: on a row that is not the tip, Undo is disabled.
    right_click(&mut view, "commit:2");
    view.press("end");
    assert_eq!(highlighted(&mut view), "Copy commit details");
    view.press("escape");
    assert!(menu_labels(&mut view).is_empty());
}

fn focus_in_lists(view: &mut ViewHarness) -> bool {
    let workspace = view.workspace.clone();
    view.cx.update(|window, cx| workspace.read(cx).focus_in(crate::workspace::FocusPlace::Sidebar, window, cx))
}

fn focused_name(view: &mut ViewHarness) -> Option<(String, String)> {
    let tree = A11yTree::of(&mut view.cx);
    tree.focused().map(|node| (node.role.clone(), node.name().to_string()))
}

// C#: a right press opens the `ContextFlyout` at once, and the menu key and Shift+F10 open the focused list's.
#[sgd_selfcheck_macros::view_test]
fn the_commit_menu_opens_on_the_press_and_with_the_menu_key_and_shift_f10(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_menu_open");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    // On the press, not the release.
    let bounds = view.bounds("commit:1").expect("a row");
    view.cx.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    view.draw();
    assert!(!menu_labels(&mut view).is_empty(), "the menu is open while the button is still down");
    view.cx.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    assert!(!menu_labels(&mut view).is_empty(), "the release leaves it open");
    view.press("escape");
    assert!(menu_labels(&mut view).is_empty());
    assert!(focus_in_lists(&mut view), "focus returned to the list");

    // The keys open it by the shown commit; Escape returns to the list.
    for key in ["menu", "shift-f10"] {
        assert!(menu_labels(&mut view).is_empty());
        view.press(key);
        assert!(!menu_labels(&mut view).is_empty(), "{key} opens the commit menu");
        assert_eq!(selected_subjects(&mut view), ["Tidy the logging"], "by the commit that is shown");
        view.press("escape");
        assert!(focus_in_lists(&mut view));
    }
}

// C#: Down in the search box moves into the results; the list's selected row is the active descendant.
#[sgd_selfcheck_macros::view_test]
fn down_from_the_search_box_enters_the_list_and_the_selected_commit_is_the_active_descendant(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_search_down");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    assert!(view.command(sgd_workspace::commands::history_commands::SEARCH));
    assert!(!focus_in_lists(&mut view) || focused_name(&mut view).is_some_and(|(_, name)| name.contains("Search")));
    let before = selected_subjects(&mut view);
    view.press("down");
    assert!(focus_in_lists(&mut view), "Down left the search box for the list");
    assert_eq!(selected_subjects(&mut view), before, "and did not change the selection");
    let (role, name) = focused_name(&mut view).expect("a focused node");
    assert_eq!(role, "ListBoxOption", "the selected commit is what a screen reader reads: {name}");
    assert!(name.contains(&before[0]), "{name}");
    view.press("down");
    assert_ne!(selected_subjects(&mut view), before, "the next Down moves the selection");
}

// C#: the commit menu's items have access keys too ("_Undo commit…"): the letter chooses the item.
#[sgd_selfcheck_macros::view_test]
fn the_commit_menu_chooses_an_item_by_its_access_key(cx: &mut TestAppContext) {
    // Access keys are not on macOS (as Avalonia: no mnemonics there), so there is nothing to press.
    if cfg!(target_os = "macos") {
        return;
    }
    let sandbox = Sandbox::new("view_history_menu_access");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    right_click(&mut view, "commit:0");
    let tree = A11yTree::of(&mut view.cx);
    let help = tree.expect(Role::MenuItem, "Undo commit…").description.clone().unwrap_or_default();
    assert!(help.ends_with("(Alt+U)"), "{help}");
    // The commands without a key are not chosen by a letter (Copy commit ID has none): nothing happens on "c".
    view.press("c");
    assert!(!menu_labels(&mut view).is_empty());
    view.press("u");
    assert!(menu_labels(&mut view).is_empty(), "U chose Undo commit… and closed the menu");
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open()),
        "Undo asks for confirmation"
    );
}

// The picker lists local and remote branches; from 9 on it has a filter field, so a branch is found by typing.
#[sgd_selfcheck_macros::view_test]
fn the_branch_picker_finds_a_remote_branch_by_typing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_find_branch");
    let dir = fixture(&sandbox);
    let origin = sandbox.path(&["remotes", "orchard.git"]);
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    let origin = origin.display().to_string();
    common::run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &origin]);
    common::run(&dir, &["remote", "add", "origin", &origin]);
    common::run(&dir, &["push", "--quiet", "origin", "main", "side/work"]);
    for name in ["docs/cleanup", "release/1.0", "spike/old-idea", "chore/deps", "fix/typo", "feature/search"] {
        common::run(&dir, &["branch", name, "HEAD~6"]);
    }
    let mut view = open_history(cx, &dir);
    let history = history(&mut view);
    assert!(common::pump(&mut view.cx, {
        let history = history.clone();
        move |cx| history.read_with(cx, |history, _| history.branches().iter().any(|b| b.name == "origin/side/work"))
    }));
    view.settle();

    view.click("history:branch-picker");
    view.draw();
    A11yTree::of(&mut view.cx).expect(Role::TextInput, "Find a branch");
    view.cx.simulate_input("origin side");
    view.draw();
    let tree = A11yTree::of(&mut view.cx);
    let list = tree.expect(Role::ListBox, "History of");
    let options: Vec<String> = tree
        .descendants(list)
        .into_iter()
        .filter(|node| node.is(Role::ListBoxOption))
        .map(|node| node.name().to_string())
        .collect();
    assert_eq!(options.len(), 1, "{options:?}");
    assert!(options[0].starts_with("origin/side/work"), "{options:?}");
    view.press("enter");
    assert!(common::pump(&mut view.cx, {
        let history = history.clone();
        move |cx| {
            history.read_with(cx, |history, _| {
                history.is_other_branch() && history.shown_branch().is_some_and(|b| b.name == "origin/side/work")
            })
        }
    }));
    wait_history_idle(&mut view);
}

// C#: the picker is as wide as its chosen item (auto width), so "not checked out here" has the rest of the row.
// (The test window's fallback font is wider than Inter, so the widths are compared with the measured name.)
#[sgd_selfcheck_macros::view_test]
fn the_branch_chip_hugs_its_content_and_the_note_beside_it_is_whole(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_chip");
    let dir = fixture(&sandbox);
    let long = "feature/a-really-long-branch-name-for-the-sensor-retry-rewrite-2026";
    common::run(&dir, &["branch", long, "HEAD~6"]);
    let mut view = open_history(cx, &dir);
    let history = history(&mut view);
    for (name, whole_note) in [("feature/heat-wave", true), (long, false)] {
        assert!(common::pump(&mut view.cx, {
            let history = history.clone();
            move |cx| history.read_with(cx, |history, _| history.branches().iter().any(|branch| branch.name == name))
        }));
        history.update(&mut view.cx, |history, cx| {
            let branch = history.branches().iter().find(|branch| branch.name == name).cloned().unwrap();
            history.select_branch(&branch, cx);
        });
        assert!(common::pump(&mut view.cx, {
            let history = history.clone();
            move |cx| history.read_with(cx, |history, _| history.is_other_branch())
        }));
        wait_history_idle(&mut view);
        view.settle();
        let chip = view.bounds("history:branch-picker").expect("the chip is drawn");
        let note = view.bounds("history:other-branch-note").expect("the note is drawn");
        let name_px = view.cx.update(|window, _| {
            crate::views::title_bar::layout::text_width(window, name, 13., gpui::FontWeight::NORMAL)
        });
        assert!(chip.size.width.as_f32() <= 230.5, "{name}: {chip:?}");
        // The note is never cut: beside the chip (8 px after it), or under it where the row has no room.
        let said = view.cx.update(|window, _| {
            let note = "not checked out here";
            crate::views::title_bar::layout::text_width(window, note, 12., gpui::FontWeight::NORMAL)
        });
        assert!(note.size.width.as_f32() >= said - 0.5, "{name}: the note is cut: {note:?} for {said}");
        let beside = (note.origin.x.as_f32() - chip.right().as_f32() - 8.).abs() <= 0.5;
        assert!(beside || note.top() >= chip.bottom(), "{name}: {note:?} {chip:?}");
        if whole_note {
            // The chip is the name and what its padding, icon and chevron need (about 70 px), nothing more.
            assert!(chip.size.width.as_f32() <= name_px + 75., "{name}: {chip:?} for a name {name_px} wide");
        } else {
            assert!(chip.size.width.as_f32() >= 229.5, "{name}: a long name takes the whole 230: {chip:?}");
        }
    }
}

#[sgd_selfcheck_macros::view_test]
fn the_branch_list_is_wide_enough_for_its_names(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_list_width");
    let dir = fixture(&sandbox);
    common::run(&dir, &["branch", "feature/a-name-well-wider-than-the-chip-of-main", "HEAD~6"]);
    let mut view = open_history(cx, &dir);
    let chip = view.bounds("history:branch-picker").expect("the chip is drawn");
    view.click("history:branch-picker");
    view.settle();
    let list = view.bounds("dropdown:popup").expect("the list is open");
    assert!(list.size.width > chip.size.width + gpui::px(40.), "the list {list:?} keeps to the chip {chip:?}");
    assert!(list.size.width <= gpui::px(420.5), "{list:?}");
}

#[sgd_selfcheck_macros::view_test]
fn the_current_commit_has_a_frame_for_the_keyboard_only(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_frame");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    view.click("commit:0");
    assert!(view.bounds("list:selected-row").is_some());
    assert_eq!(view.bounds("list:focus-ring"), None, "no frame after a click");
    view.press("down");
    let row = view.bounds("list:selected-row").expect("a commit is shown");
    assert_eq!(view.bounds("list:focus-ring"), Some(row));
    assert!(view.bounds("commit:1").is_some_and(|outer| outer.contains(&row.center())), "{row:?}");
}

/// Tab reaches the search box, the commits and the changed files in the order in which they stand; Up and Down move in
/// whichever list has the keyboard, which shows the frame.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_the_search_box_the_commits_and_the_changed_files(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_tab_order");
    let dir = fixture(&sandbox);
    // A commit with two files, to move between them.
    sandbox.write(&dir, "a.txt", "a\n");
    sandbox.write(&dir, "b.txt", "b\n");
    sandbox.commit(&dir, "Two files");
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["a.txt", "b.txt"]));
    view.settle();
    view.click("commit:0");
    view.press("down up");
    let commit = selected_subjects(&mut view);
    let in_search = |view: &mut ViewHarness| {
        let tab = view.read(|workspace, _| workspace.history_tab().clone());
        view.cx.update(|window, cx| tab.read(cx).search_focused(window, cx))
    };
    let in_files = |view: &mut ViewHarness| {
        let tab = view.read(|workspace, _| workspace.history_tab().clone());
        view.cx.update(|window, cx| tab.read(cx).files_focused(window, cx))
    };
    // Back from the commits is the search box, and forward from it the commits again.
    view.press("shift-tab");
    assert!(in_search(&mut view), "Shift+Tab from the commits: {:?}", focused_name(&mut view));
    view.press("tab");
    assert!(focus_in_lists(&mut view), "Tab from the search box: {:?}", focused_name(&mut view));
    assert!(view.bounds("list:focus-ring").is_some());
    // Forward from the commits: the pager and the header's button, the filter, then the files.
    let mut passed = Vec::new();
    while !in_files(&mut view) && passed.len() < 6 {
        view.press("tab");
        passed.push(focused_name(&mut view).map(|(_, name)| name).unwrap_or_default());
    }
    assert!(in_files(&mut view), "Tab from the commits passed {passed:?}");
    assert_eq!(passed.iter().rev().nth(1).map(String::as_str), Some("Filter changed files"), "{passed:?}");
    let first = view.bounds("list:focus-ring").expect("the file has the frame");
    assert!(view.bounds("file:0").is_some_and(|row| row.contains(&first.center())), "{first:?}");
    view.press("down");
    view.settle();
    assert_eq!(selected_subjects(&mut view), commit, "Down moved in the files, not in the commits");
    let second = view.bounds("list:focus-ring").expect("the next file has the frame");
    assert!(view.bounds("file:1").is_some_and(|row| row.contains(&second.center())), "{second:?}");
    view.press("up");
    view.settle();
    assert_eq!(view.bounds("list:focus-ring"), Some(first));
    // And back the same way.
    for _ in &passed {
        view.press("shift-tab");
    }
    assert!(focus_in_lists(&mut view), "Shift+Tab from the files: {:?}", focused_name(&mut view));
    assert!(view.bounds("list:focus-ring").is_some());
}

/// "Copy commit ID" is a tab stop: Enter copies.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_copy_commit_id(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_copy_tab");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    let reached = (0..30).any(|_| {
        view.press("tab");
        view.ringed(&["copy-id"]).is_some()
    });
    assert!(reached, "Tab did not reach Copy commit ID");
    view.press("enter");
    let copied = view.cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert_eq!(copied.len(), 40, "{copied:?}");
}

/// Everything the mouse reaches Tab reaches: the selection bar's button and its ×.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_the_selection_bar_and_clearing_returns_to_the_commits(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_selection_tab");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    view.click("commit:0");
    click_with(&mut view, "commit:1", Modifiers { shift: true, ..Modifiers::default() });
    view.settle();
    let tab_to = |view: &mut ViewHarness, name: &str| {
        (0..30).any(|_| {
            view.press("tab");
            focused_name(view).is_some_and(|(_, focused)| focused.starts_with(name))
        })
    };
    assert!(tab_to(&mut view, "Squash"), "Tab did not reach the bar's button");
    view.press("tab");
    assert_eq!(focused_name(&mut view).map(|(_, name)| name).as_deref(), Some("Clear the selection"));
    view.press("enter");
    view.settle();
    assert_eq!(selected_subjects(&mut view).len(), 1);
    assert!(view.bounds("selection:clear").is_none(), "the bar is gone");
    assert!(focus_in_lists(&mut view), "{:?}", focused_name(&mut view));
}

/// Enter opens the "History of" list, as it opens the header's selectors.
#[sgd_selfcheck_macros::view_test]
fn enter_opens_the_branch_picker(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_picker_enter");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    let reached = (0..30).any(|_| {
        view.press("tab");
        focused_name(&mut view).is_some_and(|(_, name)| name == "History of")
    });
    assert!(reached, "Tab did not reach History of: {:?}", focused_name(&mut view));
    let expanded = |view: &mut ViewHarness| A11yTree::of(&mut view.cx).focused().and_then(|node| node.expanded);
    assert_eq!(expanded(&mut view), Some(false));
    view.press("enter");
    view.settle();
    assert_eq!(expanded(&mut view), Some(true), "Enter did not open it");
    view.press("enter");
    view.settle();
    assert_eq!(expanded(&mut view), Some(false), "Enter did not choose and close it");
}

/// A name too long for the list is cut, and resting the pointer on its row shows the whole of it.
#[sgd_selfcheck_macros::view_test]
fn a_long_branch_name_in_history_of_has_a_tooltip(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_long_branch");
    let dir = fixture(&sandbox);
    common::run(&dir, &["branch", &format!("zz/{}", "long-name-".repeat(11))]);
    let mut view = open_history(cx, &dir);
    let reached = (0..30).any(|_| {
        view.press("tab");
        focused_name(&mut view).is_some_and(|(_, name)| name == "History of")
    });
    assert!(reached);
    view.press("enter");
    view.settle();
    let popup = view.bounds("dropdown:popup").expect("the list is open");
    // The rows are 32 px high; the long name sorts last.
    let row = gpui::point(popup.left() + gpui::px(60.), popup.bottom() - gpui::px(20.));
    view.cx.simulate_mouse_move(row, None, gpui::Modifiers::none());
    view.cx.executor().advance_clock(std::time::Duration::from_millis(700));
    view.cx.run_until_parked();
    view.settle();
    assert!(view.bounds("tooltip:text").is_some(), "no tooltip on the long name");
}

/// The message of a list without rows stands inside that list, where it is seen.
pub(super) fn assert_seen(view: &mut ViewHarness, message: &str, panel: &str) {
    let text = view.bounds(message).unwrap_or_else(|| panic!("{message} is not drawn"));
    let list = view.bounds(panel).unwrap_or_else(|| panic!("{panel} is not drawn"));
    assert!(text.top() >= list.top() && text.bottom() <= list.bottom(), "{message} at {text:?}, its list {list:?}");
}

#[sgd_selfcheck_macros::view_test]
fn a_search_of_history_without_a_match_says_so_where_it_is_seen(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_history_nomatch");
    let dir = sandbox.repository("repo", &[("a.txt", "a\n")]);
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    view.settle();
    assert!(view.command(sgd_workspace::commands::history_commands::SEARCH));
    view.settle();
    view.cx.simulate_input("zzzzqqq");
    view.press("enter");
    let history = view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).history().clone());
    assert!(view.wait_until(|_, cx| !history.read(cx).is_loading_commits() && history.read(cx).commits().is_empty()));
    view.settle();
    assert_seen(&mut view, "message:commits-state", "history:commits-panel");
    // Nothing asks for a commit where there is none to select.
    let shown = A11yTree::of(&mut view.cx).outline();
    assert!(shown.contains("No commit matches"), "{shown}");
    assert!(!shown.contains("Select a commit"), "{shown}");
}
