//! View tests of the Changes tab: the equivalents of the C# `changes` self-check (`Shots/ChangesSelfCheck.cs`) that
//! belong to the lists, the composer and the conflict tools (the stash and submodule parts are agent C's). Each test
//! drives the real window with real pointer and key input over a disposable checkout.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Entity, Modifiers, TestAppContext};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::dialogs::{ConfirmationDialog, DialogModel};
use sgd_workspace::operations::OperationOptions;
use sgd_workspace::shell::ComposerViewModel;
use sgd_workspace::workflow::{ChangeSection, ChangeSelection, ChangesWorkflow, ComparisonEvent, FileItem};

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common, primary};

/// A checkout with eight modified files and two staged ones.
fn fixture(sandbox: &Sandbox, name: &str) -> PathBuf {
    let files: Vec<(String, String)> = (0..10).map(|n| (format!("src/file{n}.txt"), format!("one {n}\n"))).collect();
    let borrowed: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let checkout = sandbox.repository(name, &borrowed);
    for n in 0..8 {
        sandbox.write(&checkout, &format!("src/file{n}.txt"), &format!("two {n}\n"));
    }
    sandbox.write(&checkout, "src/file8.txt", "staged 8\n");
    sandbox.write(&checkout, "src/file9.txt", "staged 9\n");
    common::run(&checkout, &["add", "src/file8.txt", "src/file9.txt"]);
    checkout
}

fn changes(view: &mut ViewHarness) -> Entity<ChangesWorkflow> {
    view.shell.read_with(&view.cx, |shell, cx| shell.changes(cx))
}

fn composer(view: &mut ViewHarness) -> Entity<ComposerViewModel> {
    view.shell.read_with(&view.cx, |shell, _| shell.composer().clone())
}

fn selection(view: &mut ViewHarness) -> (ChangeSection, Vec<String>, Option<String>) {
    let changes = changes(view);
    changes.read_with(&view.cx, |changes, _| {
        let selection = changes.selection();
        (
            selection.section(),
            selection.items().iter().map(|item| item.path.clone()).collect(),
            selection.primary().map(|item| item.path.clone()),
        )
    })
}

fn unstaged(view: &mut ViewHarness) -> Vec<Arc<FileItem>> {
    let changes = changes(view);
    changes.read_with(&view.cx, |changes, _| changes.unstaged().to_vec())
}

fn staged(view: &mut ViewHarness) -> Vec<Arc<FileItem>> {
    let changes = changes(view);
    changes.read_with(&view.cx, |changes, _| changes.staged().to_vec())
}

fn click_with(view: &mut ViewHarness, probe: &str, modifiers: Modifiers) {
    let bounds = view.bounds(probe).unwrap_or_else(|| panic!("the probe {probe} is not drawn"));
    view.cx.simulate_click(bounds.center(), modifiers);
    view.cx.run_until_parked();
}

fn right_click(view: &mut ViewHarness, probe: &str) {
    let bounds = view.bounds(probe).unwrap_or_else(|| panic!("the probe {probe} is not drawn"));
    view.cx.simulate_mouse_down(bounds.center(), gpui::MouseButton::Right, Modifiers::none());
    view.cx.simulate_mouse_up(bounds.center(), gpui::MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
}

fn wait_idle(view: &mut ViewHarness) {
    view.settle();
    let shell = view.shell.clone();
    assert!(
        common::pump(&mut view.cx, move |cx| !shell.read_with(cx, |shell, cx| shell.operations().read(cx).is_busy()))
    );
    view.settle();
}

fn menu_items(view: &mut ViewHarness) -> Vec<(String, bool)> {
    view.workspace.read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).menu_items(cx))
}

fn choose(view: &mut ViewHarness, id: &str) {
    let menu = view.workspace.read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).menu().clone());
    let id = id.to_string();
    let chosen = view.cx.update(|window, cx| menu.update(cx, |menu, cx| menu.choose(&id, window, cx)));
    assert!(chosen, "{id} is not an enabled item of the open menu");
    view.settle();
}

fn tree(view: &mut ViewHarness) -> A11yTree {
    A11yTree::of(&mut view.cx)
}

#[sgd_selfcheck_macros::view_test]
fn opening_selects_the_first_unstaged_file_and_both_sections_show(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_open");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    let first = unstaged(&mut view)[0].path.clone();
    assert_eq!(selection(&mut view), (ChangeSection::Unstaged, vec![first.clone()], Some(first)));
    assert_eq!(view.probes("unstaged:").len(), 8);
    assert_eq!(view.probes("staged:").len(), 2);
    // Rows are 26 px.
    let row = view.bounds("unstaged:0").unwrap();
    assert!((f32::from(row.size.height) - 26.).abs() < 0.5, "row height {:?}", row.size.height);
    // The list rows and lists are named as in C#.
    let tree = tree(&mut view);
    tree.expect(gpui::accesskit::Role::ListBox, "Unstaged files");
    tree.expect(gpui::accesskit::Role::ListBox, "Staged files");
    assert_eq!(tree.all(gpui::accesskit::Role::ListBoxOption).len(), 10);
}

#[sgd_selfcheck_macros::view_test]
fn the_row_action_shows_on_the_selected_row_only(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_row_action");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    let paths: Vec<String> = unstaged(&mut view).iter().map(|item| item.name.to_string()).collect();
    let tree = tree(&mut view);
    let buttons: Vec<String> =
        tree.all(gpui::accesskit::Role::Button).iter().map(|node| node.name().to_string()).collect();
    assert!(buttons.contains(&format!("Stage {}", paths[0])), "{buttons:?}");
    assert!(!buttons.contains(&format!("Stage {}", paths[1])), "{buttons:?}");
}

/// "Commit 2 staged files" stood there after the commit, on a button that could not be pressed any more.
#[sgd_selfcheck_macros::view_test]
fn the_commit_buttons_tooltip_changes_with_the_button_under_a_resting_pointer(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_commit_tip");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    composer(&mut view).update(&mut view.cx, |composer, cx| composer.set_message("A message", cx));
    view.settle();
    let says = |view: &mut ViewHarness, when: &str| {
        let text = view.cx.update(|_, cx| crate::views::command::command(changes_commands::COMMIT, cx).tooltip);
        let width = view.cx.update(|window, _| {
            crate::views::title_bar::layout::text_width(window, &text, 12., gpui::FontWeight::NORMAL)
        });
        let open = view.bounds("tooltip:text").unwrap_or_else(|| panic!("no tooltip {when}"));
        let drawn = f32::from(open.size.width);
        assert!((drawn - width - 16.).abs() < 2., "{when}, {text}: {width} in {drawn}");
        text
    };
    let button = view.bounds("commit:prefix").unwrap().center();
    view.cx.simulate_mouse_move(button, None, Modifiers::none());
    view.cx.run_until_parked();
    view.cx.executor().advance_clock(std::time::Duration::from_millis(600));
    view.cx.run_until_parked();
    view.draw();
    let before = says(&mut view, "over the button");
    composer(&mut view).update(&mut view.cx, |composer, cx| composer.set_message("", cx));
    view.settle();
    assert_ne!(says(&mut view, "when the button went off"), before);
}

#[sgd_selfcheck_macros::view_test]
fn home_end_and_the_page_keys_move_in_the_list_and_grow_the_selection_with_shift(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_jump");
    let checkout = fixture(&sandbox, "repo");
    for n in 0..60 {
        sandbox.write(&checkout, &format!("src/new{n:02}.txt"), "new\n");
    }
    let mut view = ViewHarness::open(cx, &checkout);
    let count = unstaged(&mut view).len();
    assert_eq!((count, staged(&mut view).len()), (68, 2));
    // (the section, the primary's place in its list, how many are selected)
    let at = |view: &mut ViewHarness| {
        let (section, selected, primary) = selection(view);
        let list = if section == ChangeSection::Unstaged { unstaged(view) } else { staged(view) };
        let place = list.iter().position(|item| Some(&item.path) == primary.as_ref()).expect("a primary row");
        (section, place, selected.len())
    };
    use ChangeSection::{Staged, Unstaged};
    view.click("unstaged:0");
    view.press("end");
    assert_eq!(at(&mut view), (Unstaged, count - 1, 1));
    view.settle();
    assert!(view.bounds(&format!("unstaged:{}", count - 1)).is_some(), "the list shows the row");
    view.press("home");
    assert_eq!(at(&mut view), (Unstaged, 0, 1));
    view.settle();
    let page = view.probes("unstaged:").len();
    view.press("pagedown");
    let (_, down, _) = at(&mut view);
    assert!(down > 3 && down <= page, "a page is what the list shows: {down} of {page} drawn rows");
    view.press("pagedown");
    assert_eq!(at(&mut view), (Unstaged, 2 * down, 1));
    view.press("pageup pageup pageup");
    assert_eq!(at(&mut view), (Unstaged, 0, 1));

    view.press("shift-pagedown");
    assert_eq!(at(&mut view), (Unstaged, down, down + 1));
    view.press("shift-end");
    assert_eq!(at(&mut view), (Unstaged, count - 1, count));
    view.press("shift-home");
    assert_eq!(at(&mut view), (Unstaged, 0, 1), "the range starts at the row that was clicked");

    // The arrows go on into the other list; these keys stay in the one they are pressed in.
    view.press("end down");
    assert_eq!(at(&mut view), (Staged, 0, 1));
    view.press("end");
    assert_eq!(at(&mut view), (Staged, 1, 1));
    view.press("home");
    assert_eq!(at(&mut view), (Staged, 0, 1));

    // In the message box and in the comparison the keys are theirs.
    composer(&mut view).update(&mut view.cx, |composer, cx| composer.request_message_focus(cx));
    view.settle();
    view.press("end home pagedown");
    assert_eq!(at(&mut view), (Staged, 0, 1));
}

#[sgd_selfcheck_macros::view_test]
fn shift_arrows_extend_the_selection_and_the_comparison_follows(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_extend");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:0");
    view.press("shift-down shift-down");
    let items = unstaged(&mut view);
    let (section, selected, primary) = selection(&mut view);
    assert_eq!(section, ChangeSection::Unstaged);
    assert_eq!(selected.len(), 3);
    assert_eq!(primary.as_deref(), Some(items[2].path.as_str()));
    // The comparison shows the most recently added file.
    let shown = changes(&mut view)
        .read_with(&view.cx, |changes, cx| changes.comparison().read(cx).request().map(|request| request.path.clone()));
    assert_eq!(shown.as_deref(), Some(items[2].path.as_str()));
    // The context menu counts the selection.
    let stage = view.shell.read_with(&view.cx, |shell, cx| {
        let registry = shell.commands().read(cx);
        (
            registry.command(changes_commands::STAGE_SELECTED).label().to_string(),
            registry.command(changes_commands::UNSTAGE_SELECTED).is_visible(),
        )
    });
    assert_eq!(stage, ("Stage 3 files".to_string(), false));
}

#[sgd_selfcheck_macros::view_test]
fn a_right_click_on_a_row_of_the_other_list_offers_that_lists_verb(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_context_other");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    for (other, row, verb) in [("unstaged:0", "staged:0", "Unstage 1 file"), ("staged:0", "unstaged:0", "Stage 1 file")]
    {
        view.click(other);
        right_click(&mut view, row);
        let first = menu_items(&mut view).first().cloned();
        assert_eq!(first, Some((verb.to_string(), true)), "{row} with {other} selected");
        view.press("escape");
    }
}

/// Whether the file is there is looked up after the selection: the open menu takes the answer over.
#[sgd_selfcheck_macros::view_test]
fn the_menu_of_a_row_just_selected_offers_to_open_its_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_context_open");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:0");
    view.settle();
    right_click(&mut view, "staged:0");
    view.settle();
    let off: Vec<(String, bool)> = menu_items(&mut view).into_iter().filter(|(_, enabled)| !enabled).collect();
    assert_eq!(off, []);
}

/// The menu acts on the selection: with another one it closes, so that a line never does its work on another file.
#[sgd_selfcheck_macros::view_test]
fn the_file_menu_closes_when_the_selection_changes_under_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_context_moved");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    right_click(&mut view, "unstaged:0");
    view.settle();
    assert!(!menu_items(&mut view).is_empty(), "the menu is open");
    let workflow = changes(&mut view);
    workflow.update(&mut view.cx, |changes, cx| {
        let other = changes.unstaged()[1].clone();
        let selection = ChangeSelection::new(ChangeSection::Unstaged, vec![other.clone()], Some(other));
        changes.set_selection(selection, cx);
    });
    view.settle();
    assert!(menu_items(&mut view).is_empty(), "the menu of another file is still open");
}

#[sgd_selfcheck_macros::view_test]
fn the_context_menu_keeps_a_multi_selection_and_selects_an_unselected_row(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_context");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:0");
    view.press("shift-down shift-down");
    right_click(&mut view, "unstaged:1");
    assert_eq!(selection(&mut view).1.len(), 3, "right-clicking a selected row keeps the selection");
    let items = menu_items(&mut view);
    assert_eq!(items.first().map(|(label, enabled)| (label.as_str(), *enabled)), Some(("Stage 3 files", true)));
    assert!(items.iter().any(|(label, _)| label == "Copy path"), "{items:?}");
    view.press("escape");
    assert!(menu_items(&mut view).is_empty());
    right_click(&mut view, "unstaged:5");
    let items = unstaged(&mut view);
    let (_, selected, primary) = selection(&mut view);
    assert_eq!(selected, vec![items[5].path.clone()]);
    assert_eq!(primary, Some(items[5].path.clone()));
}

#[sgd_selfcheck_macros::view_test]
fn ctrl_a_ctrl_click_and_the_section_menu_commands(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_menu");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:0");
    view.press(&format!("{}-a", primary()));
    assert_eq!(selection(&mut view).1.len(), 8, "Ctrl+A selects every unstaged file");
    view.click("unstaged:1");
    click_with(
        &mut view,
        "unstaged:3",
        Modifiers { control: !cfg!(target_os = "macos"), platform: cfg!(target_os = "macos"), ..Modifiers::none() },
    );
    assert_eq!(selection(&mut view).1.len(), 2, "Ctrl+click adds to the selection");
    // Selecting in Staged clears Unstaged and the other way round.
    view.click("staged:0");
    assert_eq!(selection(&mut view).0, ChangeSection::Staged);
    view.click("unstaged:1");
    click_with(
        &mut view,
        "unstaged:3",
        Modifiers { control: !cfg!(target_os = "macos"), platform: cfg!(target_os = "macos"), ..Modifiers::none() },
    );
    // The Unstaged section's More menu: Invert selection, then Clear selection.
    view.click("more:unstaged");
    let labels: Vec<String> = menu_items(&mut view).into_iter().map(|(label, _)| label).collect();
    assert_eq!(labels, ["Select all", "Clear selection", "Invert selection", "Stash changes…", "Discard changes…"]);
    view.read(|workspace, cx| {
        let menu = workspace.changes_tab().read(cx).menu().read(cx);
        for id in ["changes.selectAll", "changes.invertSelection", "changes.clearSelection"] {
            assert!(menu.has_icon(id), "missing icon for {id}");
        }
    });
    choose(&mut view, "changes.invertSelection");
    assert_eq!(selection(&mut view).1.len(), 6, "Invert selection");
    view.click("more:unstaged");
    choose(&mut view, "changes.clearSelection");
    assert!(selection(&mut view).1.is_empty(), "Clear selection");
}

#[sgd_selfcheck_macros::view_test]
fn shift_click_selects_a_range_from_the_anchor(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_range");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:1");
    click_with(&mut view, "unstaged:4", Modifiers { shift: true, ..Modifiers::none() });
    let items = unstaged(&mut view);
    let (_, selected, primary) = selection(&mut view);
    assert_eq!(selected, items[1..=4].iter().map(|item| item.path.clone()).collect::<Vec<_>>());
    assert_eq!(primary, Some(items[4].path.clone()));
}

#[sgd_selfcheck_macros::view_test]
fn space_stages_the_selected_file_and_enter_unstages_a_staged_one(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_space");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:0");
    let items = unstaged(&mut view);
    let (first, second) = (items[0].path.clone(), items[1].path.clone());
    view.press("space");
    wait_idle(&mut view);
    assert!(staged(&mut view).iter().any(|item| item.path == first), "Space stages the file");
    let (section, selected, _) = selection(&mut view);
    assert_eq!((section, selected), (ChangeSection::Unstaged, vec![second.clone()]), "the selection moves on");

    view.click("staged:0");
    let target = staged(&mut view)[0].path.clone();
    assert_eq!(selection(&mut view).0, ChangeSection::Staged);
    view.press("enter");
    wait_idle(&mut view);
    assert!(staged(&mut view).iter().all(|item| item.path != target), "Enter unstages the file");
}

#[sgd_selfcheck_macros::view_test]
fn the_row_button_stages_that_row_and_not_the_selection(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_row_button");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:2");
    let items = unstaged(&mut view);
    let name = items[2].name.to_string();
    // The selected row shows its button at the right, before the status letter.
    let row = view.bounds("unstaged:2").unwrap();
    view.click_at(f32::from(row.right()) - 4. - 14. - 6. - 11., f32::from(row.center().y));
    wait_idle(&mut view);
    assert!(staged(&mut view).iter().any(|item| item.name == name.as_str()), "the button stages its own row");
}

#[sgd_selfcheck_macros::view_test]
fn f5_keeps_the_lists_and_the_selection_when_nothing_changed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_f5");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:1");
    let before = view.read(|workspace, cx| (workspace.lists_identity(cx), workspace.selection_key(cx)));
    view.press("f5");
    wait_idle(&mut view);
    let after = view.read(|workspace, cx| (workspace.lists_identity(cx), workspace.selection_key(cx)));
    assert_eq!(before, after);
}

#[sgd_selfcheck_macros::view_test]
fn the_commit_button_names_the_branch_and_says_why_it_is_disabled(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_commit_button");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "two\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let (text, reason, can) = composer(&mut view).read_with(&view.cx, |composer, cx| {
        (composer.commit_text(cx), composer.commit_blocked_reason(cx), composer.can_commit(cx))
    });
    assert!(text.starts_with("Commit to "), "{text}");
    assert_eq!(reason.as_deref(), Some("Stage the files to commit"));
    assert!(!can);
    let tree = tree(&mut view);
    assert!(tree.all(gpui::accesskit::Role::Button).iter().any(|node| node.name().starts_with("Commit")));
}

#[sgd_selfcheck_macros::view_test]
fn primary_enter_commits_from_the_message_box_and_undo_returns_the_message(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_commit");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n"), ("b.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "two\n");
    sandbox.write(&checkout, "b.txt", "two\n");
    common::run(&checkout, &["add", "a.txt"]);
    let mut view = ViewHarness::open(cx, &checkout);
    // Identity: the private Git configuration has one.
    let composer_model = composer(&mut view);
    let ready = composer_model.clone();
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    view.settle();

    // Type into the focused message box.
    composer_model.update(&mut view.cx, |composer, cx| composer.request_message_focus(cx));
    view.settle();
    view.cx.simulate_input("Commit from the view test");
    view.cx.run_until_parked();
    assert_eq!(
        composer_model.read_with(&view.cx, |composer, _| composer.message().to_string()),
        "Commit from the view test"
    );
    assert!(composer_model.read_with(&view.cx, |composer, cx| composer.can_commit(cx)));

    view.press(&format!("{}-enter", primary()));
    wait_idle(&mut view);
    let head = common::run(&checkout, &["log", "-1", "--format=%s"]);
    assert_eq!(head.trim(), "Commit from the view test");
    assert_eq!(composer_model.read_with(&view.cx, |composer, _| composer.message().to_string()), "");
    assert!(composer_model.read_with(&view.cx, |composer, _| composer.has_pending_commit()));

    // Undo asks first.
    assert!(view.command(changes_commands::UNDO_LAST_COMMIT));
    let dialog = view.read(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open());
    assert!(dialog, "undo asks for confirmation");
}

/// The same keyboard commit over the built-in engine: a hook that refuses keeps the message and the staged file and
/// says why; the retry makes the commit, with no Git program asked for.
#[sgd_selfcheck_macros::view_test]
fn primary_enter_commits_in_process_and_a_refusing_hook_keeps_the_message(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_commit_native");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "two\n");
    common::run(&checkout, &["add", "a.txt"]);
    let hook = sandbox.write(
        &checkout,
        ".git/hooks/pre-commit",
        "#!/bin/sh\nif [ -e .git/refuse ]; then echo 'blocked by the hook' >&2; exit 1; fi\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = hook;
    sandbox.write(&checkout, ".git/refuse", "");
    let before = common::run(&checkout, &["rev-parse", "HEAD"]);
    let mut view = ViewHarness::open_native(cx, &checkout);
    let composer_model = composer(&mut view);
    let ready = composer_model.clone();
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    view.settle();
    composer_model.update(&mut view.cx, |composer, cx| composer.request_message_focus(cx));
    view.settle();
    view.cx.simulate_input("Committed in process");
    view.cx.run_until_parked();

    view.press(&format!("{}-enter", primary()));
    wait_idle(&mut view);
    assert_eq!(common::run(&checkout, &["rev-parse", "HEAD"]), before, "the hook refused: no commit");
    assert_eq!(
        composer_model.read_with(&view.cx, |composer, _| composer.message().to_string()),
        "Committed in process"
    );
    let details = view.read(|workspace, cx| {
        workspace.shell().read(cx).operations().read(cx).error().map(|error| error.details.clone()).unwrap_or_default()
    });
    // A hook runs with Git's `sh`. Where there is none (a Windows machine without Git for Windows) the engine does not
    // skip the hook: it refuses by name before it writes anything, so the commit is not made and nothing is lost.
    let shell = sgd_core::native_write::hooks::shell_available(&view.git);
    if shell {
        assert!(details.contains("blocked by the hook"), "{details}");
    } else {
        assert!(
            details.contains("pre-commit") && details.contains("needs `sh`") && details.contains("nothing was changed"),
            "{details}"
        );
    }
    assert_eq!(staged(&mut view).len(), 1, "the file is still staged");

    std::fs::remove_file(checkout.join(".git/refuse")).unwrap();
    view.press(&format!("{}-enter", primary()));
    wait_idle(&mut view);
    if !shell {
        // still refused by name: the hook is active and cannot run, so the message and the staged file stay
        assert_eq!(common::run(&checkout, &["rev-parse", "HEAD"]), before, "no sh: no commit");
        assert_eq!(
            composer_model.read_with(&view.cx, |composer, _| composer.message().to_string()),
            "Committed in process"
        );
        assert_eq!(staged(&mut view).len(), 1, "the file is still staged");
        assert_eq!(view.git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
        return;
    }
    assert_eq!(common::run(&checkout, &["log", "-1", "--format=%s"]).trim(), "Committed in process");
    assert_eq!(composer_model.read_with(&view.cx, |composer, _| composer.message().to_string()), "");
    assert!(staged(&mut view).is_empty());
    assert_eq!(view.git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

#[sgd_selfcheck_macros::view_test]
fn the_identity_picker_opens_with_the_choices_and_chooses_from_the_keyboard(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_identity");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    let composer_model = composer(&mut view);
    let ready = composer_model.clone();
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    view.settle();
    assert!(view.command(changes_commands::CHOOSE_IDENTITY));
    view.settle();
    let items = view.workspace.read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).picker_items(cx));
    assert!(items.iter().any(|(label, _)| label == "Automatic"), "{items:?}");
    assert!(items.iter().any(|(label, _)| label.starts_with("Edit identities")), "{items:?}");
    view.press("escape");
    assert!(
        view.workspace
            .read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).picker_items(cx))
            .is_empty()
    );
}

/// A merge stopped with conflicts in four files (both modified, added by both, deleted on either side).
fn conflict_checkout(sandbox: &Sandbox) -> PathBuf {
    let checkout = checkout_before_a_conflict(sandbox);
    // The merge stops with conflicts: Git exits 1.
    let _ = common::try_run(&checkout, &["merge", "other"]);
    checkout
}

fn checkout_before_a_conflict(sandbox: &Sandbox) -> PathBuf {
    let checkout = sandbox.repository("conflicts", &[("both.txt", "base\n"), ("gone.txt", "base\n")]);
    common::run(&checkout, &["branch", "other"]);
    sandbox.write(&checkout, "both.txt", "ours\n");
    sandbox.write(&checkout, "added.txt", "ours added\n");
    common::run(&checkout, &["rm", "-q", "gone.txt"]);
    common::run(&checkout, &["add", "-A"]);
    sandbox.commit_staged(&checkout, "ours");
    common::run(&checkout, &["checkout", "-q", "other"]);
    sandbox.write(&checkout, "both.txt", "theirs\n");
    sandbox.write(&checkout, "added.txt", "theirs added\n");
    sandbox.write(&checkout, "gone.txt", "changed\n");
    common::run(&checkout, &["add", "-A"]);
    sandbox.commit_staged(&checkout, "theirs");
    common::run(&checkout, &["checkout", "-q", "-"]);
    checkout
}

fn run_conflict(path: &Path) -> bool {
    path.join(".git").exists()
}

#[sgd_selfcheck_macros::view_test]
fn conflicted_files_show_the_tag_and_the_tools_for_the_selected_one(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_conflicts");
    let checkout = conflict_checkout(&sandbox);
    assert!(run_conflict(&checkout));
    let mut view = ViewHarness::open(cx, &checkout);
    let conflicts = unstaged(&mut view).iter().filter(|item| item.is_conflict()).count();
    assert_eq!(conflicts, 3, "the merge's conflicts are listed");
    // Nothing is selected as a conflict until one is: select the both-modified file.
    let index = unstaged(&mut view).iter().position(|item| item.path == "both.txt").unwrap();
    view.click(&format!("unstaged:{index}"));
    view.settle();
    let tree = tree(&mut view);
    let names: Vec<String> =
        tree.all(gpui::accesskit::Role::Button).iter().map(|node| node.name().to_string()).collect();
    for expected in
        ["Use this checkout's version", "Use the other side's version", "Open in editor", "Mark resolved and stage"]
    {
        assert!(names.iter().any(|name| name == expected), "{expected} in {names:?}");
    }
    let row = unstaged(&mut view)[index].clone();
    assert_eq!(row.accessible_name(), "both.txt, Conflict, both modified");
    // The row's option carries the same name.
    tree.expect(gpui::accesskit::Role::ListBoxOption, "both.txt, Conflict, both modified");
    // Mark resolved and stage moves it to Staged.
    view.click("conflict:mark-resolved");
    wait_idle(&mut view);
    assert!(staged(&mut view).iter().any(|item| item.path == "both.txt"));
}

#[sgd_selfcheck_macros::view_test]
fn the_row_action_follows_the_pointer(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_hover");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    let names: Vec<String> = unstaged(&mut view).iter().map(|item| item.name.to_string()).collect();
    let row = view.bounds("unstaged:3").unwrap();
    view.cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    view.cx.run_until_parked();
    let tree = tree(&mut view);
    let buttons: Vec<String> =
        tree.all(gpui::accesskit::Role::Button).iter().map(|node| node.name().to_string()).collect();
    assert!(buttons.contains(&format!("Stage {}", names[3])), "the hovered row shows its action: {buttons:?}");
    assert!(buttons.contains(&format!("Stage {}", names[0])), "the selected row keeps it");
    assert!(!buttons.contains(&format!("Stage {}", names[1])));
}

#[sgd_selfcheck_macros::view_test]
fn dragging_the_splitter_resizes_the_sections(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_split");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    let before = view.bounds("staged:0").unwrap();
    let splitter = view.bounds("changes:splitter").unwrap();
    let start = splitter.center();
    view.cx.simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::none());
    view.cx.simulate_mouse_move(
        gpui::point(start.x, start.y - gpui::px(60.)),
        Some(gpui::MouseButton::Left),
        Modifiers::none(),
    );
    view.cx.simulate_mouse_move(
        gpui::point(start.x, start.y - gpui::px(120.)),
        Some(gpui::MouseButton::Left),
        Modifiers::none(),
    );
    view.cx.simulate_mouse_up(
        gpui::point(start.x, start.y - gpui::px(120.)),
        gpui::MouseButton::Left,
        Modifiers::none(),
    );
    view.settle();
    let after = view.bounds("staged:0").unwrap();
    assert!(after.origin.y < before.origin.y - gpui::px(50.), "{:?} -> {:?}", before.origin, after.origin);
}

#[sgd_selfcheck_macros::view_test]
fn a_draft_survives_a_view_switch_and_belongs_to_its_checkout(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_drafts");
    let checkout = fixture(&sandbox, "repo");
    common::run(&checkout, &["worktree", "add", "-q", "../linked", "-b", "linked"]);
    let linked = checkout.parent().unwrap().join("linked");
    let mut view = ViewHarness::open(cx, &checkout);
    let model = composer(&mut view);
    model.update(&mut view.cx, |composer, cx| composer.set_message("Draft kept across views", cx));
    view.press(&format!("{}-2", primary()));
    view.press(&format!("{}-1", primary()));
    assert_eq!(model.read_with(&view.cx, |composer, _| composer.message().to_string()), "Draft kept across views");
    // The box shows it too.
    let tree = tree(&mut view);
    let area = tree.all(gpui::accesskit::Role::MultilineTextInput);
    assert!(area.iter().any(|node| node.value.as_deref() == Some("Draft kept across views")), "{:?}", tree.outline());

    // Another checkout has its own draft.
    let controller = view.shell.read_with(&view.cx, |shell, _| shell.workspace().clone());
    controller.update(&mut view.cx, |controller, cx| controller.open(&linked, cx));
    assert!(view.wait_until(|workspace, cx| {
        workspace
            .shell()
            .read(cx)
            .workspace()
            .read(cx)
            .session()
            .is_some_and(|session| session.checkout_path().ends_with("linked"))
    }));
    view.settle();
    assert_eq!(model.read_with(&view.cx, |composer, _| composer.message().to_string()), "");
    model.update(&mut view.cx, |composer, cx| composer.set_message("Draft of the linked worktree", cx));
    controller.update(&mut view.cx, |controller, cx| controller.open(&checkout, cx));
    assert!(view.wait_until(|workspace, cx| {
        workspace
            .shell()
            .read(cx)
            .workspace()
            .read(cx)
            .session()
            .is_some_and(|session| session.checkout_path().ends_with("repo"))
    }));
    view.settle();
    assert_eq!(model.read_with(&view.cx, |composer, _| composer.message().to_string()), "Draft kept across views");
}

#[sgd_selfcheck_macros::view_test]
fn the_commit_button_names_a_detached_head(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_detached");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    common::run(&checkout, &["checkout", "-q", "--detach"]);
    sandbox.write(&checkout, "a.txt", "two\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let text = composer(&mut view).read_with(&view.cx, |composer, cx| composer.commit_text(cx));
    assert_eq!(text, "Commit (detached HEAD)");
    let tree = tree(&mut view);
    assert!(tree.all(gpui::accesskit::Role::Button).iter().any(|node| node.name() == "Commit (detached HEAD)"));
}

#[sgd_selfcheck_macros::view_test]
fn the_expanded_editor_edits_the_same_draft_and_primary_enter_commits_from_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_editor");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "two\n");
    common::run(&checkout, &["add", "a.txt"]);
    let mut view = ViewHarness::open(cx, &checkout);
    let model = composer(&mut view);
    let ready = model.clone();
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    model.update(&mut view.cx, |composer, cx| composer.set_message("From the expanded editor", cx));
    view.settle();
    assert!(view.command(changes_commands::EXPAND_EDITOR));
    view.settle();
    assert!(view.read(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open()), "the editor opens");
    // Primary+Enter in the editor commits (closes docs/RUST-GAPS.md's entry).
    view.press(&format!("{}-enter", primary()));
    wait_idle(&mut view);
    assert_eq!(common::run(&checkout, &["log", "-1", "--format=%s"]).trim(), "From the expanded editor");
    assert!(!view.read(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open()));
}

#[sgd_selfcheck_macros::view_test]
fn f5_after_an_edit_rereads_the_shown_file_and_keeps_its_viewport(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_viewport");
    let lines: String = (0..600).map(|n| format!("    var line{n} = {n};\n")).collect();
    let checkout = sandbox.repository("repo", &[("Large.cs", &lines), ("b.txt", "one\n")]);
    let edited: String =
        (0..600).map(|n| format!("    var line{n} = {};\n", if n % 2 == 0 { n + 1 } else { n })).collect();
    sandbox.write(&checkout, "Large.cs", &edited);
    sandbox.write(&checkout, "b.txt", "two\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let index = unstaged(&mut view).iter().position(|item| item.path == "Large.cs").unwrap();
    view.click(&format!("unstaged:{index}"));
    let pane = view.read(|workspace, _| workspace.changes_comparison().unwrap().clone());
    assert!(view.wait_until({
        let pane = pane.clone();
        move |_, cx| pane.read(cx).probe(cx).document != 0 && !pane.read(cx).probe(cx).loading
    }));
    view.settle();
    pane.update(&mut view.cx, |pane, cx| pane.scroll_to(300., None, cx));
    view.settle();
    let (shown, offset) = pane.read_with(&view.cx, |pane, cx| {
        let probe = pane.probe(cx);
        (probe.document, probe.view.offset.1)
    });
    assert!(offset > 0., "the diff scrolled");
    sandbox.write(&checkout, "Large.cs", &(edited.clone() + "    var extra = 1;\n"));
    view.press("f5");
    assert!(view.wait_until({
        let pane = pane.clone();
        move |_, cx| {
            let probe = pane.read(cx).probe(cx);
            probe.document != shown && probe.document != 0 && !probe.loading
        }
    }));
    view.settle();
    let kept = pane.read_with(&view.cx, |pane, cx| pane.probe(cx).view.offset.1);
    assert!((kept - offset).abs() < 1., "the viewport moved from {offset} to {kept}");
    assert_eq!(selection(&mut view).2.as_deref(), Some("Large.cs"));
}

#[sgd_selfcheck_macros::view_test]
fn the_changes_area_is_in_the_accessibility_tree_with_names(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_a11y");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    let ready = composer(&mut view);
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    view.settle();
    let tree = tree(&mut view);
    eprintln!("{}", tree.outline());
    use gpui::accesskit::Role;
    for (role, name) in [
        (Role::Button, "Stage all"),
        (Role::Button, "Unstage all"),
        (Role::Button, "More Unstaged actions"),
        (Role::Button, "Staged selection"),
        (Role::Button, "Expand the commit editor"),
        (Role::Button, "Commit identity"),
        (Role::MultilineTextInput, "Commit message"),
    ] {
        let found = tree.all(role).iter().any(|node| node.name().starts_with(name) || node.name().contains(name));
        assert!(found, "{role:?} {name:?} is not in the tree");
    }
    let unnamed: Vec<_> = tree.unnamed_controls().iter().map(|node| format!("{} {:?}", node.role, node.key)).collect();
    assert!(unnamed.is_empty(), "controls without a name: {unnamed:?}");
}

#[sgd_selfcheck_macros::view_test]
fn a_stopped_cherry_pick_names_the_sides_adds_the_note_and_hides_the_composer(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_cherry");
    let checkout = sandbox.repository("repo", &[("a.txt", "base\n")]);
    common::run(&checkout, &["branch", "other"]);
    sandbox.write(&checkout, "a.txt", "ours\n");
    sandbox.commit(&checkout, "ours");
    common::run(&checkout, &["checkout", "-q", "other"]);
    sandbox.write(&checkout, "a.txt", "theirs\n");
    let picked = sandbox.commit(&checkout, "theirs");
    common::run(&checkout, &["checkout", "-q", "-"]);
    let _ = common::try_run(&checkout, &["cherry-pick", "-x", &picked]);
    let mut view = ViewHarness::open(cx, &checkout);
    let index = unstaged(&mut view).iter().position(|item| item.path == "a.txt").unwrap();
    view.click(&format!("unstaged:{index}"));
    view.settle();
    use gpui::accesskit::Role;
    let tree = tree(&mut view);
    let short = &picked[..8];
    let buttons: Vec<String> = tree.all(Role::Button).iter().map(|node| node.name().to_string()).collect();
    assert!(buttons.contains(&"Use main's version".to_string()), "{buttons:?}");
    assert!(buttons.contains(&format!("Use {short}'s version")), "{buttons:?}");
    let note = tree
        .all(Role::Label)
        .iter()
        .map(|node| node.name().to_string())
        .find(|name| name.starts_with("Commit message: the original's"));
    assert!(note.is_some_and(|note| note.contains("(cherry picked from commit")), "the note is shown");
    assert!(tree.all(Role::MultilineTextInput).is_empty(), "the composer steps aside");
}

#[sgd_selfcheck_macros::view_test]
fn a_submodule_changed_only_inside_has_a_disabled_stage_button_with_its_reason(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_submodule");
    let library = sandbox.repository("library", &[("lib.txt", "one\n")]);
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    common::run(&checkout, &["submodule", "add", "-q", &library.display().to_string(), "libs/library"]);
    common::run(&checkout, &["add", "-A"]);
    sandbox.commit_staged(&checkout, "Add the library");
    // A change inside the submodule only.
    sandbox.write(&checkout.join("libs").join("library"), "lib.txt", "two\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let index = unstaged(&mut view).iter().position(|item| item.is_submodule()).expect("the submodule row");
    view.click(&format!("unstaged:{index}"));
    view.settle();
    let item = unstaged(&mut view)[index].clone();
    assert!(!item.can_stage(), "nothing to stage in the superproject");
    let reason = item.stage_blocked_reason();
    let tree = tree(&mut view);
    let button = tree.find(gpui::accesskit::Role::Button, "Stage library").expect("the row's button");
    assert_eq!(button.description.as_deref(), Some(reason.as_str()));
    // Space says why in the status row instead of staging.
    view.press("space");
    wait_idle(&mut view);
    let notice = view
        .shell
        .read_with(&view.cx, |shell, cx| shell.operations().read(cx).notice().map(|notice| notice.to_string()));
    assert_eq!(notice.as_deref(), Some(reason.as_str()));
}

/// T2.6, built-in engine, no Git program: three rows clicked in quick succession end on the last one's document
/// (the earlier reads never replace it), and F5 after an edit re-reads that file and keeps the scrolled viewport. It runs
/// under 20 scheduler seeds (`SEED` and `ITERATIONS` in the environment change that), because one seed orders the reads
/// one way only.
#[sgd_selfcheck_macros::view_test(iterations = 20)]
fn native_rapid_selection_ends_on_the_latest_document_and_f5_keeps_the_viewport(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_native_rapid");
    let lines: String = (0..600).map(|n| format!("    var line{n} = {n};\n")).collect();
    let checkout = sandbox.repository("repo", &[("Large.cs", &lines), ("b.txt", "one\n"), ("c.txt", "one\n")]);
    let edited: String =
        (0..600).map(|n| format!("    var line{n} = {};\n", if n % 2 == 0 { n + 1 } else { n })).collect();
    sandbox.write(&checkout, "Large.cs", &edited);
    sandbox.write(&checkout, "b.txt", "two\n");
    sandbox.write(&checkout, "c.txt", "three\n");
    let mut view = ViewHarness::open_native(cx, &checkout);
    let at = |view: &mut ViewHarness, path: &str| unstaged(view).iter().position(|item| item.path == path).unwrap();
    let pane = view.read(|workspace, _| workspace.changes_comparison().unwrap().clone());
    // Every document the comparison shows, in order: none of the earlier selections may ever appear.
    let shown_paths = Rc::new(RefCell::new(Vec::<String>::new()));
    let _subscription = {
        let shown_paths = shown_paths.clone();
        let workflow = pane.read_with(&view.cx, |pane, _| pane.workflow().clone());
        view.cx.update(|_window, cx| {
            cx.subscribe(&workflow, move |workflow, event: &ComparisonEvent, cx| {
                if let ComparisonEvent::DocumentChanged { .. } = event
                    && let Some(document) = workflow.read(cx).document()
                {
                    shown_paths.borrow_mut().push(document.request.path.clone());
                }
            })
        })
    };
    // Large, b, c with nothing run between them (a click would let the reads finish first), then F5 in the middle of
    // the last read.
    let changes_entity = changes(&mut view);
    for path in ["Large.cs", "b.txt", "c.txt"] {
        let item = unstaged(&mut view).into_iter().find(|item| item.path == path).unwrap();
        changes_entity.update(&mut view.cx, |changes, cx| changes.select(Some(&item), cx));
    }
    view.press("f5");
    view.settle();
    assert!(view.wait_until({
        let pane = pane.clone();
        move |_, cx| {
            let probe = pane.read(cx).probe(cx);
            probe.document != 0 && !probe.loading
        }
    }));
    view.settle();
    assert_eq!(selection(&mut view).2.as_deref(), Some("c.txt"));
    let paths = shown_paths.borrow().clone();
    assert!(!paths.is_empty() && paths.iter().all(|path| path == "c.txt"), "documents shown: {paths:?}");
    let shown = pane.read_with(&view.cx, |pane, cx| pane.document_rows(cx));
    assert!(shown.is_some(), "the comparison shows rows");
    // Back to the large file: scroll, edit, F5, and the viewport stays.
    let index = at(&mut view, "Large.cs");
    view.click(&format!("unstaged:{index}"));
    assert!(view.wait_until({
        let pane = pane.clone();
        move |_, cx| pane.read(cx).probe(cx).document != 0 && !pane.read(cx).probe(cx).loading
    }));
    view.settle();
    pane.update(&mut view.cx, |pane, cx| pane.scroll_to(300., None, cx));
    view.settle();
    let (shown, offset) = pane.read_with(&view.cx, |pane, cx| {
        let probe = pane.probe(cx);
        (probe.document, probe.view.offset.1)
    });
    assert!(offset > 0., "the diff scrolled");
    sandbox.write(&checkout, "Large.cs", &(edited.clone() + "    var extra = 1;\n"));
    view.press("f5");
    assert!(view.wait_until({
        let pane = pane.clone();
        move |_, cx| {
            let probe = pane.read(cx).probe(cx);
            probe.document != shown && probe.document != 0 && !probe.loading
        }
    }));
    view.settle();
    let kept = pane.read_with(&view.cx, |pane, cx| pane.probe(cx).view.offset.1);
    assert!((kept - offset).abs() < 1., "the viewport moved from {offset} to {kept}");
    assert_eq!(selection(&mut view).2.as_deref(), Some("Large.cs"));
    assert_eq!(view.git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

#[sgd_selfcheck_macros::view_test]
fn the_commit_buttons_prefix_and_branch_sit_on_one_line(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_commit_label");
    let dir = fixture(&sandbox, "label");
    let mut view = ViewHarness::open(cx, &dir);
    let prefix = view.bounds("commit:prefix").expect("the prefix is drawn");
    let branch = view.bounds("commit:branch").expect("the branch is drawn");
    assert_eq!((prefix.top(), prefix.size.height), (branch.top(), branch.size.height), "{prefix:?} {branch:?}");
}

#[sgd_selfcheck_macros::view_test]
fn the_focus_frame_of_a_changes_row_has_the_bounds_of_its_selection(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_row_frame");
    let dir = fixture(&sandbox, "frame");
    let mut view = ViewHarness::open(cx, &dir);
    view.click("unstaged:0");
    view.press("down");
    for (width, height) in [(1270., 810.), (1040., 608.)] {
        view.cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height)));
        view.settle();
        let row = view.bounds("list:selected-row").expect("a row is selected");
        let frame = view.bounds("list:focus-ring").expect("the keyboard frame is drawn");
        assert_eq!(frame, row, "at {width} x {height}");
    }
}

/// Tab reaches Refresh, the headers' + and ..., the message box's Expand and the strip's Undo, in the order in which
/// they stand, and each has the ring.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_the_header_buttons_refresh_expand_and_undo(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_tab_stops");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n"), ("b.txt", "one\n"), ("c.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "two\n");
    sandbox.write(&checkout, "b.txt", "two\n");
    sandbox.write(&checkout, "c.txt", "two\n");
    common::run(&checkout, &["add", "a.txt"]);
    let mut view = ViewHarness::open(cx, &checkout);
    // A commit from the app, so that the Undo strip shows.
    let composer_model = composer(&mut view);
    let ready = composer_model.clone();
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    composer_model.update(&mut view.cx, |composer, cx| composer.request_message_focus(cx));
    view.settle();
    view.cx.simulate_input("One file");
    view.press(&format!("{}-enter", primary()));
    wait_idle(&mut view);
    common::run(&checkout, &["add", "b.txt"]);
    view.press("f5");
    view.settle();

    let probes =
        ["refresh", "all:unstaged", "more:unstaged", "all:staged", "more:staged", "composer:expand", "composer:undo"];
    // Round the window once from Refresh, noting each ring.
    let mut met = Vec::new();
    for _ in 0..60 {
        view.press("tab");
        if view.ringed(&probes) == Some("refresh") {
            break;
        }
    }
    met.extend(view.ringed(&probes));
    for _ in 0..30 {
        view.press("tab");
        match view.ringed(&probes) {
            Some("refresh") => break,
            Some(probe) => met.push(probe),
            None => {}
        }
    }
    assert_eq!(met, probes);
    // Back again, the same stops in the other order.
    let mut back = vec!["refresh"];
    for _ in 0..30 {
        view.press("shift-tab");
        match view.ringed(&probes) {
            Some("refresh") => break,
            Some(probe) => back.push(probe),
            None => {}
        }
    }
    back[1..].reverse();
    assert_eq!(back, probes);

    // A key presses them: + stages all, More opens its menu.
    for _ in 0..60 {
        view.press("tab");
        if view.ringed(&probes) == Some("more:unstaged") {
            break;
        }
    }
    view.press("enter");
    view.settle();
    assert!(!menu_items(&mut view).is_empty(), "More opened no menu");
    view.press("escape");
    view.settle();
    for _ in 0..60 {
        view.press("tab");
        if view.ringed(&probes) == Some("all:unstaged") {
            break;
        }
    }
    view.press("space");
    wait_idle(&mut view);
    assert!(unstaged(&mut view).is_empty(), "+ did not stage all");
}

/// From History, and from the stash pane over the lists: nobody is sent to a terminal for a file in conflict.
#[sgd_selfcheck_macros::view_test]
fn resolve_in_the_header_goes_to_the_first_file_in_conflict(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_resolve");
    let checkout = checkout_before_a_conflict(&sandbox);
    sandbox.write(&checkout, "both.txt", "put aside\n");
    common::run(&checkout, &["stash", "push"]);
    let _ = common::try_run(&checkout, &["merge", "other"]);
    sandbox.write(&checkout, "a-new.txt", "not in conflict, and before them in the list\n");
    common::run(&checkout, &["add", "a-new.txt"]);
    sandbox.write(&checkout, "a-new.txt", "and changed again\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let first = unstaged(&mut view).iter().position(|item| item.is_conflict()).expect("a conflict");
    assert!(first > 0, "another file stands before it");
    for from in ["history", "stash", "another file"] {
        match from {
            "history" => view.click("tab:history"),
            "stash" => {
                let stashes = view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).stashes().clone());
                stashes.update(&mut view.cx, |stashes, cx| stashes.open_list(cx));
            }
            _ => view.click("unstaged:0"),
        }
        view.settle();
        assert!(from == "another file" || view.bounds("unstaged:0").is_none(), "{from} is shown");
        view.click("sync:primary");
        view.settle();
        let paths: Vec<String> = unstaged(&mut view).iter().map(|item| item.path.clone()).collect();
        assert_eq!(selection(&mut view).2.as_ref(), Some(&paths[first]), "from {from}");
        assert!(view.bounds("conflict:use-ours").is_some(), "from {from}: the lists are there, with the tools for it");
        // The keyboard is in the list: Down goes on from there.
        view.press("down");
        view.settle();
        assert_eq!(selection(&mut view).2.as_ref(), Some(&paths[first + 1]), "from {from}");
    }
}

/// While a write runs, the row's own Stage button is off as "Stage all" above it is, and comes back after it. (It has a
/// help text only while it is off: the reason.)
#[sgd_selfcheck_macros::view_test]
fn the_rows_stage_button_is_off_while_a_write_runs(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_row_button");
    let checkout = fixture(&sandbox, "row_button");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:0");
    view.settle();
    let row = unstaged(&mut view)[0].clone();
    let why_off = |view: &mut ViewHarness| {
        A11yTree::of(&mut view.cx).expect(gpui::Role::Button, &row.stage_action_name()).description.clone()
    };
    assert_eq!(why_off(&mut view), None);
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let write = operations.update(&mut view.cx, |tracker, cx| {
        tracker.start("Committing…", OperationOptions::UNCANCELLABLE_WRITE, cx).unwrap()
    });
    view.cx.run_until_parked();
    assert_ne!(why_off(&mut view), None, "the button looks usable and does nothing");
    operations.update(&mut view.cx, |tracker, cx| tracker.complete(write.id(), None, Vec::new(), cx));
    view.cx.run_until_parked();
    assert_eq!(why_off(&mut view), None);
}

/// The lists get another height in the last frame there is: they are shared anew without waiting for an event that draws
/// again (`settle` would draw one more frame, a person's window does not).
#[sgd_selfcheck_macros::view_test]
fn every_row_that_fits_is_shown_at_once_when_the_lists_get_another_height(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_lists_height");
    let checkout = fixture(&sandbox, "height");
    let mut view = ViewHarness::open(cx, &checkout);
    for height in [1000., 720., 1000.] {
        view.cx.simulate_resize(gpui::size(gpui::px(1270.), gpui::px(height)));
        view.cx.run_until_parked();
        for row in ["unstaged:7", "staged:1"] {
            let shown = view.bounds(row).unwrap_or_else(|| panic!("{row} is not drawn at {height}"));
            assert!((f32::from(shown.size.height) - 26.).abs() < 0.5, "{row} is cut at {height}: {shown:?}");
        }
    }
}

/// At the smallest window a long message does not push the lists away: four unstaged rows stay, beside many staged files.
#[sgd_selfcheck_macros::view_test]
fn a_long_message_leaves_four_unstaged_rows_in_the_smallest_window(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_long_message");
    let checkout = fixture(&sandbox, "long");
    for n in 0..12 {
        sandbox.write(&checkout, &format!("staged-{n}.txt"), "x\n");
        common::run(&checkout, &["add", &format!("staged-{n}.txt")]);
    }
    let mut view = ViewHarness::open(cx, &checkout);
    let message = "Subject\n\none\ntwo\nthree\nfour\nfive\nsix\nseven\neight";
    composer(&mut view).update(&mut view.cx, |composer, cx| composer.set_message(message, cx));
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    view.settle();
    view.settle();
    let staged = view.bounds("more:staged").expect("the staged header");
    let fourth = view.bounds("unstaged:3").expect("a fourth unstaged row");
    assert!(fourth.bottom() <= staged.top(), "{fourth:?} is under {staged:?}");
}

/// At the smallest window, under the merge's band: the conflict tools and the lists keep to their own room.
#[sgd_selfcheck_macros::view_test]
fn the_conflict_tools_are_not_drawn_over_the_lists_in_the_smallest_window(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_conflicts_short");
    let checkout = conflict_checkout(&sandbox);
    for n in 0..5 {
        sandbox.write(&checkout, &format!("staged-{n}.txt"), "x\n");
        common::run(&checkout, &["add", &format!("staged-{n}.txt")]);
    }
    let mut view = ViewHarness::open(cx, &checkout);
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    view.settle();
    view.settle();
    let sections = view.bounds("changes:sections").expect("the lists");
    let tools = view.bounds("conflict:use-ours").expect("the tools of the selected conflict");
    assert!(sections.bottom() <= tools.top(), "{sections:?} {tools:?}");
    for header in ["more:unstaged", "more:staged"] {
        let header = view.bounds(header).unwrap_or_else(|| panic!("no {header}"));
        assert!(header.bottom() <= sections.bottom(), "drawn over what is under the lists: {header:?} {sections:?}");
    }
    let open = view.bounds("conflict:open-in-editor").unwrap();
    let resolve = view.bounds("conflict:mark-resolved").unwrap();
    assert_eq!(open.top(), resolve.top(), "two that fit share a row");
}

/// A merge in a sparse checkout stopped on `count` files outside it, which the person then deleted; `in/a.txt` is changed
/// too.
fn conflicts_outside(sandbox: &Sandbox, count: usize) -> PathBuf {
    let outside: Vec<String> = (1..=count).map(|n| format!("out/plot-{n:02}.txt")).collect();
    let mut files: Vec<(&str, &str)> = outside.iter().map(|path| (path.as_str(), "base\n")).collect();
    files.push(("in/a.txt", "one\n"));
    let checkout = sandbox.repository("sparse", &files);
    common::run(&checkout, &["switch", "-c", "side"]);
    for path in &outside {
        sandbox.write(&checkout, path, "side\n");
    }
    sandbox.commit(&checkout, "side");
    common::run(&checkout, &["switch", "main"]);
    for path in &outside {
        sandbox.write(&checkout, path, "main\n");
    }
    sandbox.commit(&checkout, "main");
    assert!(common::try_run(&checkout, &["merge", "side"]).is_err(), "the merge should stop on conflicts");
    common::run(&checkout, &["config", "core.sparseCheckout", "true"]);
    std::fs::create_dir_all(checkout.join(".git/info")).unwrap();
    std::fs::write(checkout.join(".git/info/sparse-checkout"), "/in/\n").unwrap();
    for path in &outside {
        std::fs::remove_file(checkout.join(path)).unwrap();
    }
    sandbox.write(&checkout, "in/a.txt", "two\n");
    checkout
}

/// Marked as resolved, a file in conflict that is not there is recorded as deleted: asked first, with nothing staged.
#[sgd_selfcheck_macros::view_test]
fn resolving_a_conflict_outside_a_sparse_checkout_asks_before_it_records_a_deletion(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_sparse_delete");
    let checkout = conflicts_outside(&sandbox, 7);
    let mut view = ViewHarness::open(cx, &checkout);
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    let held = || common::run(&checkout, &["status", "--porcelain"]);
    let before = held();
    for agree in [false, true] {
        view.cx.update(|window, cx| {
            assert!(sgd_workspace::commands::CommandRegistry::execute(
                &commands,
                changes_commands::STAGE_ALL,
                window,
                cx
            ));
        });
        assert!(view.wait_until(|_, cx| dialogs.read(cx).is_open()), "not asked");
        let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
        let confirmation = dialog.downcast::<sgd_workspace::dialogs::ConfirmationDialog>().expect("a confirmation");
        confirmation.read_with(&view.cx, |dialog, _| {
            use sgd_workspace::dialogs::DialogModel as _;
            assert_eq!(dialog.dialog().title.as_ref(), "Record missing files as deleted?");
            assert_eq!(dialog.dialog().primary_text.as_ref(), "Record as deleted");
            assert!(dialog.dialog().destructive);
            assert!(dialog.message.contains("recorded as deleted.\nNothing was staged yet."), "{}", dialog.message);
            assert_eq!(
                dialog.target.as_deref(),
                Some("out/plot-01.txt\nout/plot-02.txt\nout/plot-03.txt\nout/plot-04.txt\nout/plot-05.txt\nand 2 more")
            );
        });
        assert_eq!(held(), before, "while the question is open");
        if !agree {
            view.cx.update(|_, cx| dialog.cancel(cx));
            wait_idle(&mut view);
            assert_eq!(held(), before);
            continue;
        }
        view.cx.update(|_, cx| dialog.accept(cx));
        assert!(view.wait_until(|_, _| !held().contains("UU")), "not staged: {}", held());
        wait_idle(&mut view);
        let now = held();
        assert_eq!(now.lines().filter(|line| line.starts_with("D  out/")).count(), 7, "{now}");
        assert!(now.lines().any(|line| line == "M  in/a.txt"), "{now}");
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// "Delete file…" and "Discard changes…"

/// The title, the message and the paths of the open question, if one is open.
fn question(view: &mut ViewHarness) -> Option<(String, String, String)> {
    let service = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let dialog = service.read_with(&view.cx, |service, _| service.current().cloned())?;
    let dialog = dialog.downcast::<ConfirmationDialog>().expect("a confirmation");
    Some(dialog.read_with(&view.cx, |dialog, _| {
        (
            dialog.dialog().title.to_string(),
            dialog.message.to_string(),
            dialog.target.as_ref().map(ToString::to_string).unwrap_or_default(),
        )
    }))
}

fn notice(view: &mut ViewHarness) -> Option<String> {
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    operations.read_with(&view.cx, |tracker, _| tracker.notice().map(ToString::to_string))
}

/// Clicks the unstaged row of `path`.
fn select_unstaged(view: &mut ViewHarness, path: &str) {
    let at = unstaged(view).iter().position(|item| item.path == path).unwrap_or_else(|| panic!("{path} is not listed"));
    view.click(&format!("unstaged:{at}"));
}

/// The subjects of the stash list, newest first, as `git stash list --format=%gs` prints them: the messages of the
/// reflog of `refs/stash`, which is gone or empty when nothing is kept.
fn stashes(checkout: &Path) -> String {
    let log = std::fs::read_to_string(checkout.join(".git/logs/refs/stash")).unwrap_or_default();
    log.lines().rev().filter_map(|line| line.split_once('\t')).map(|(_, subject)| format!("{subject}\n")).collect()
}

#[sgd_selfcheck_macros::view_test]
fn the_delete_key_asks_and_the_deleted_file_comes_back_with_undo(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_delete_key");
    let checkout = fixture(&sandbox, "repo");
    sandbox.write(&checkout, "notes.txt", "my notes\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let status = common::run(&checkout, &["status", "--porcelain=v2", "--untracked-files=all"]);
    select_unstaged(&mut view, "notes.txt");
    view.press("delete");
    view.settle();
    let (title, message, target) = question(&mut view).expect("the question");
    assert_eq!((title.as_str(), target.as_str()), ("Delete notes.txt?", "notes.txt"));
    assert_eq!(message, "Git does not track the file. A copy is kept in the stash list, and Undo brings it back.");
    // Cancel has the focus: Enter by mistake changes nothing.
    assert_eq!(view.focused_name().as_deref(), Some("Cancel"));
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(question(&mut view), None);
    assert!(checkout.join("notes.txt").exists());
    assert_eq!(stashes(&checkout), "");

    view.press("delete");
    view.settle();
    assert!(view.tab_to("Delete"), "no Delete button by keyboard");
    view.press("enter");
    wait_idle(&mut view);
    assert!(!checkout.join("notes.txt").exists());
    assert_eq!(stashes(&checkout).trim(), "On main: Discarded: notes.txt");
    assert_eq!(notice(&mut view).as_deref(), Some("Deleted notes.txt"));
    assert!(unstaged(&mut view).iter().all(|item| item.path != "notes.txt"));

    view.click("status:notice:0");
    wait_idle(&mut view);
    assert_eq!(std::fs::read_to_string(checkout.join("notes.txt")).unwrap(), "my notes\n");
    assert_eq!(common::run(&checkout, &["status", "--porcelain=v2", "--untracked-files=all"]), status);
    assert_eq!(stashes(&checkout), "");
    assert_eq!(notice(&mut view).as_deref(), Some("Brought back notes.txt"));
    assert_eq!(selection(&mut view).1, ["notes.txt"]);
}

#[sgd_selfcheck_macros::view_test]
fn the_menu_says_delete_for_new_files_and_discard_for_the_rest(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_menu");
    let checkout = fixture(&sandbox, "repo");
    sandbox.write(&checkout, "notes.txt", "my notes\n");
    sandbox.write(&checkout, "other.txt", "others\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let at = |view: &mut ViewHarness, path: &str| unstaged(view).iter().position(|item| item.path == path).unwrap();
    let last = |view: &mut ViewHarness| menu_items(view).last().cloned();
    let notes = at(&mut view, "notes.txt");
    right_click(&mut view, &format!("unstaged:{notes}"));
    assert_eq!(last(&mut view), Some(("Delete file…".to_string(), true)));
    view.press("escape");
    view.click(&format!("unstaged:{notes}"));
    view.press("shift-down");
    right_click(&mut view, &format!("unstaged:{notes}"));
    assert_eq!(last(&mut view), Some(("Delete 2 files…".to_string(), true)));
    view.press("escape");
    let changed = at(&mut view, "src/file0.txt");
    right_click(&mut view, &format!("unstaged:{changed}"));
    assert_eq!(last(&mut view), Some(("Discard changes…".to_string(), true)));
    view.press("escape");
    // the section's own menu offers it for its selection
    view.click("more:unstaged");
    view.settle();
    assert_eq!(last(&mut view), Some(("Discard changes…".to_string(), true)));
    choose(&mut view, changes_commands::DISCARD_SELECTED);
    let (title, message, _) = question(&mut view).expect("the question");
    assert_eq!(title, "Discard the changes in file0.txt?");
    assert!(message.starts_with("It goes back to the last commit."), "{message}");
    let before = common::run(&checkout, &["status", "--porcelain=v2"]);
    view.press("escape");
    wait_idle(&mut view);
    assert_eq!(question(&mut view), None);
    assert_eq!((common::run(&checkout, &["status", "--porcelain=v2"]), stashes(&checkout)), (before, String::new()));
}

#[sgd_selfcheck_macros::view_test]
fn discarding_a_staged_file_changed_again_takes_both_from_staged_and_one_from_unstaged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_staged");
    let checkout = fixture(&sandbox, "repo");
    sandbox.write(&checkout, "src/file8.txt", "staged 8 and more\n");
    sandbox.write(&checkout, "src/file9.txt", "staged 9 and more\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let read = |name: &str| std::fs::read_to_string(checkout.join(name)).unwrap();

    select_unstaged(&mut view, "src/file8.txt");
    view.press("delete");
    view.settle();
    let (_, message, _) = question(&mut view).expect("the question");
    assert!(message.starts_with("It goes back to what is staged."), "{message}");
    assert!(view.tab_to("Discard"));
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(read("src/file8.txt"), "staged 8\n");
    assert_eq!(notice(&mut view).as_deref(), Some("Discarded the changes in file8.txt"));
    assert!(staged(&mut view).iter().any(|item| item.path == "src/file8.txt"));

    let at = staged(&mut view).iter().position(|item| item.path == "src/file9.txt").unwrap();
    view.click(&format!("staged:{at}"));
    view.press("delete");
    view.settle();
    let (_, message, _) = question(&mut view).expect("the question");
    assert!(message.contains("The staged changes and those that are not staged both go."), "{message}");
    assert!(view.tab_to("Discard"));
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(read("src/file9.txt"), "one 9\n");
    assert!(staged(&mut view).iter().all(|item| item.path != "src/file9.txt"));
}

/// Discards the row of `path` in the staged list and says what the question told.
fn discard_staged(view: &mut ViewHarness, path: &str, button: &str) -> String {
    let at = staged(view).iter().position(|item| item.path == path).unwrap_or_else(|| panic!("{path} is not listed"));
    view.click(&format!("staged:{at}"));
    view.press("delete");
    view.settle();
    let (_, message, _) = question(view).expect("the question");
    assert!(view.tab_to(button), "no {button} button by keyboard");
    view.press("enter");
    wait_idle(view);
    message
}

/// A file taken out of the index whose file is still there: HEAD's comes back in its place, and the question says that
/// the one there goes.
#[sgd_selfcheck_macros::view_test]
fn the_question_tells_of_the_file_that_a_staged_deletion_left_there(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_untracked");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    crate::views::minigit::run(&checkout, &["rm", "--cached", "a.txt"]);
    sandbox.write(&checkout, "a.txt", "my own work\n");
    let mut view = ViewHarness::open(cx, &checkout);
    // the file by itself: it is in the last commit
    select_unstaged(&mut view, "a.txt");
    view.press("delete");
    view.settle();
    let (_, message, _) = question(&mut view).expect("the question");
    assert!(message.starts_with("Git does not track the file. A copy is kept"), "{message}");
    view.press("escape");
    wait_idle(&mut view);

    let message = discard_staged(&mut view, "a.txt", "Discard");
    assert!(message.contains("The staged changes and those that are not staged both go."), "{message}");
    assert_eq!(std::fs::read_to_string(checkout.join("a.txt")).unwrap(), "one\n");
    view.click("status:notice:0");
    wait_idle(&mut view);
    assert_eq!(std::fs::read_to_string(checkout.join("a.txt")).unwrap(), "my own work\n");
}

#[sgd_selfcheck_macros::view_test]
fn the_question_names_the_old_name_of_a_renamed_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_renamed");
    let checkout = sandbox.repository("repo", &[("docs/old.txt", "one\ntwo\nthree\n")]);
    crate::views::minigit::run(&checkout, &["mv", "docs/old.txt", "new.txt"]);
    let mut view = ViewHarness::open(cx, &checkout);
    let message = discard_staged(&mut view, "new.txt", "Discard");
    assert!(message.starts_with("It goes back to the last commit, as docs/old.txt."), "{message}");
    assert_eq!(notice(&mut view).as_deref(), Some("Discarded the changes in new.txt"));
    assert!(checkout.join("docs/old.txt").exists() && !checkout.join("new.txt").exists());
}

/// A new file far down in the choice is what a person must not overlook: it comes first, and is marked.
#[sgd_selfcheck_macros::view_test]
fn the_question_names_the_files_that_are_deleted_first(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_deleted_first");
    let names: Vec<String> = (1..=6).map(|at| format!("chapter-{at}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "one\n")).collect();
    let checkout = sandbox.repository("repo", &files);
    names.iter().for_each(|name| drop(sandbox.write(&checkout, name, "two\n")));
    sandbox.write(&checkout, "notes.txt", "my notes\n");
    let mut view = ViewHarness::open(cx, &checkout);
    select_unstaged(&mut view, "chapter-1.txt");
    view.press(&format!("{}-a", primary()));
    view.press("delete");
    view.settle();
    let (title, message, target) = question(&mut view).expect("the question");
    assert_eq!(title, "Discard the changes in 6 files and delete 1 new file?");
    assert!(message.contains("Git does not track the new file."), "{message}");
    assert_eq!(
        target,
        "notes.txt (will be deleted)\nchapter-1.txt\nchapter-2.txt\nchapter-3.txt\nchapter-4.txt\nand 2 more"
    );
    assert!(tree(&mut view).outline().contains("notes.txt (will be deleted)"), "{}", tree(&mut view).outline());
    view.press("escape");
    wait_idle(&mut view);
    assert_eq!(stashes(&checkout), "");
}

/// The session's checkout is `checkout` now.
fn switch_to(view: &mut ViewHarness, checkout: &Path) {
    let controller = view.shell.read_with(&view.cx, |shell, _| shell.workspace().clone());
    controller.update(&mut view.cx, |controller, cx| controller.open(checkout, cx));
    let (there, name) = (controller.clone(), checkout.file_name().unwrap().to_string_lossy().into_owned());
    let is_there = move |_: &crate::workspace::Workspace, cx: &gpui::App| {
        there.read(cx).session().is_some_and(|session| session.checkout_path().ends_with(&name))
    };
    assert!(view.wait_until(is_there), "{} did not open", checkout.display());
    view.settle();
}

fn two_checkouts_with_notes(sandbox: &Sandbox) -> [std::path::PathBuf; 2] {
    ["first", "second"].map(|name| {
        let checkout = sandbox.repository(name, &[("a.txt", "one\n")]);
        sandbox.write(&checkout, "notes.txt", &format!("notes of the {name}\n"));
        checkout
    })
}

/// The Undo of the discard that the status row tells of, and a press on it that comes when the row says something else already:
/// each thing the person starts takes a notice away.
fn late_undo(view: &mut ViewHarness) -> impl Fn(&mut ViewHarness) + use<> {
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let undo = operations.read_with(&view.cx, |tracker, _| tracker.notice_actions().first().cloned()).expect("Undo");
    assert_eq!(undo.label.as_ref(), "Undo");
    move |view| {
        view.cx.update(|window, cx| (undo.run)(window, cx));
        view.cx.run_until_parked();
    }
}

fn notes(checkout: &Path) -> Option<String> {
    std::fs::read_to_string(checkout.join("notes.txt")).ok()
}

/// The question was asked about one checkout, and another is open when it is answered, or when Undo is pressed.
#[sgd_selfcheck_macros::view_test]
fn an_answer_and_undo_do_nothing_after_the_checkout_changed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_switched");
    let [first, second] = two_checkouts_with_notes(&sandbox);
    let mut view = ViewHarness::open(cx, &first);
    select_unstaged(&mut view, "notes.txt");
    view.press("delete");
    view.settle();
    switch_to(&mut view, &second);
    assert!(question(&mut view).is_some(), "the question is still open");
    assert!(view.tab_to("Delete"), "no Delete button by keyboard");
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(notice(&mut view).as_deref(), Some(sgd_workspace::header::CHECKOUT_CHANGED));
    assert_eq!(notes(&first).as_deref(), Some("notes of the first\n"));
    assert_eq!(notes(&second).as_deref(), Some("notes of the second\n"));
    assert_eq!((stashes(&first), stashes(&second)), (String::new(), String::new()));

    // Undo of a discard in the first, pressed in the second
    switch_to(&mut view, &first);
    select_unstaged(&mut view, "notes.txt");
    view.press("delete");
    view.settle();
    assert!(view.tab_to("Delete"), "no Delete button by keyboard");
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(notes(&first), None);
    let press_late = late_undo(&mut view);
    switch_to(&mut view, &second);
    press_late(&mut view);
    wait_idle(&mut view);
    assert_eq!(notice(&mut view).as_deref(), Some(sgd_workspace::header::CHECKOUT_CHANGED));
    assert_eq!(notes(&first), None);
    assert_eq!(notes(&second).as_deref(), Some("notes of the second\n"));
    assert_eq!(stashes(&first).trim(), "On main: Discarded: notes.txt");
    // back in the first, the same press brings it back
    switch_to(&mut view, &first);
    press_late(&mut view);
    wait_idle(&mut view);
    assert_eq!(notes(&first).as_deref(), Some("notes of the first\n"));
    assert_eq!(stashes(&first), "");
}

/// Another write runs when the question is answered, or when Undo is pressed: the row says so, and Undo stays.
#[sgd_selfcheck_macros::view_test]
fn an_answer_and_undo_wait_for_a_running_write(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_beside_a_write");
    let [checkout, _] = two_checkouts_with_notes(&sandbox);
    let mut view = ViewHarness::open(cx, &checkout);
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let start = |view: &mut ViewHarness| {
        operations.update(&mut view.cx, |tracker, cx| {
            tracker.start("Committing…", OperationOptions::UNCANCELLABLE_WRITE, cx).unwrap()
        })
    };
    let finish = |view: &mut ViewHarness, write: sgd_workspace::operations::OperationHandle| {
        operations.update(&mut view.cx, |tracker, cx| tracker.complete(write.id(), None, Vec::new(), cx));
        view.settle();
    };
    select_unstaged(&mut view, "notes.txt");
    view.press("delete");
    view.settle();
    assert!(view.tab_to("Delete"), "no Delete button by keyboard");
    let write = start(&mut view);
    view.press("enter");
    assert_eq!(notice(&mut view).as_deref(), Some(sgd_workspace::header::BLOCKED_BY_WRITE));
    finish(&mut view, write);
    assert_eq!((notes(&checkout).as_deref(), stashes(&checkout).as_str()), (Some("notes of the first\n"), ""));

    view.press("delete");
    view.settle();
    assert!(view.tab_to("Delete"), "no Delete button by keyboard");
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(notes(&checkout), None);
    let press_late = late_undo(&mut view);
    let write = start(&mut view);
    press_late(&mut view);
    assert_eq!(notice(&mut view).as_deref(), Some(sgd_workspace::header::BLOCKED_BY_WRITE));
    assert_eq!(notes(&checkout), None);
    finish(&mut view, write);
    view.click("status:notice:0");
    wait_idle(&mut view);
    assert_eq!((notes(&checkout).as_deref(), stashes(&checkout).as_str()), (Some("notes of the first\n"), ""));
}

/// The action waits for what the engine sees of the files: until then a click on it and Enter do nothing.
#[sgd_selfcheck_macros::view_test]
fn the_action_is_off_until_the_files_were_read(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_reading");
    let [checkout, _] = two_checkouts_with_notes(&sandbox);
    let mut view = ViewHarness::open(cx, &checkout);
    select_unstaged(&mut view, "notes.txt");
    let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    let service = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    // (the reading runs on the test's executor, and nothing below lets that go on)
    view.cx.update(|window, cx| {
        assert!(sgd_workspace::commands::CommandRegistry::execute(
            &commands,
            changes_commands::DISCARD_SELECTED,
            window,
            cx
        ));
    });
    view.cx.update(|window, cx| drop(window.draw(cx)));
    let dialog = service.read_with(&view.cx, |service, _| service.current().cloned()).expect("the question");
    let button = view.bounds("dialog:buttons").expect("the buttons are drawn");
    let at = gpui::point(button.right() - gpui::px(40.), button.center().y);
    view.cx.update(|window, cx| {
        let modifiers = gpui::Modifiers::none();
        window.dispatch_event(
            gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position: at, pressed_button: None, modifiers }),
            cx,
        );
        drop(window.draw(cx));
        let (button, click_count) = (gpui::MouseButton::Left, 1);
        let down = gpui::MouseDownEvent { button, position: at, modifiers, click_count, first_mouse: false };
        window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
        let up = gpui::MouseUpEvent { button, position: at, modifiers, click_count };
        window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
    });
    let is_open = |view: &mut ViewHarness| {
        view.cx.update(|_, cx| service.read(cx).current().is_some_and(|dialog| !dialog.state(cx).is_closed()))
    };
    assert!(is_open(&mut view), "the click closed the question");
    // what Enter on the action does
    view.cx.update(|_, cx| {
        assert!(!dialog.can_accept(cx));
        dialog.accept(cx);
    });
    assert!(is_open(&mut view), "Enter closed the question");
    view.settle();
    assert_eq!(notes(&checkout).as_deref(), Some("notes of the first\n"));
    // once they were read, the same click discards
    view.click_at(at.x.into(), at.y.into());
    wait_idle(&mut view);
    assert_eq!((notes(&checkout), stashes(&checkout).trim()), (None, "On main: Discarded: notes.txt"));
}

/// Another program saves a file after its copy was kept and before the file goes: it stays, and the row does not say that
/// it was deleted.
#[sgd_selfcheck_macros::view_test]
fn a_file_that_was_left_is_not_called_deleted(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_left");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "notes.txt", "my notes\n");
    sandbox.write(&checkout, "other.txt", "others\n");
    let mut view = ViewHarness::open(cx, &checkout);
    if !sgd_core::native_write::hooks::shell_available(&view.git) {
        return;
    }
    let hook = "#!/bin/sh\ngrep -q refs/stash && [ \"$1\" = committed ] && echo newer > notes.txt\nexit 0\n";
    let hook = sandbox.write(&checkout, ".git/hooks/reference-transaction", hook);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = hook;
    for (chosen, said) in [(1, "Nothing was deleted"), (2, "Deleted other.txt")] {
        select_unstaged(&mut view, "notes.txt");
        if chosen == 2 {
            view.press("shift-down");
        }
        view.press("delete");
        view.settle();
        assert!(view.tab_to("Delete"), "no Delete button by keyboard");
        view.press("enter");
        wait_idle(&mut view);
        assert_eq!(std::fs::read_to_string(checkout.join("notes.txt")).unwrap(), "newer\n");
        let notice = notice(&mut view).expect("what was done");
        assert!(notice.starts_with(&format!("{said} · notes.txt changed while")), "{notice}");
        // Undo is there only when it has something to bring back
        let buttons = tree(&mut view);
        assert_eq!(buttons.find(gpui::Role::Button, "Undo").is_some(), chosen == 2, "{}", buttons.outline());
        sandbox.write(&checkout, "notes.txt", "my notes again\n");
    }
    assert!(!checkout.join("other.txt").exists());
    view.click("status:notice:0");
    wait_idle(&mut view);
    assert_eq!(std::fs::read_to_string(checkout.join("other.txt")).unwrap(), "others\n");
    let notice = notice(&mut view).expect("what was brought back");
    assert!(notice.starts_with("Brought back other.txt · The copy stays in the stash list"), "{notice}");
}

/// A checkout where `d/f.txt` shows as deleted and a file `d` is where its folder was.
fn file_in_the_way(sandbox: &Sandbox) -> std::path::PathBuf {
    let checkout = sandbox.repository("repo", &[("d/f.txt", "in the folder\n")]);
    std::fs::remove_file(checkout.join("d/f.txt")).unwrap();
    std::fs::remove_dir(checkout.join("d")).unwrap();
    sandbox.write(&checkout, "d", "a file now\n");
    checkout
}

/// What the status row has of an error.
fn said_error(view: &mut ViewHarness) -> Option<String> {
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    operations.read_with(&view.cx, |tracker, _| tracker.error().map(|error| error.summary.clone()))
}

#[sgd_selfcheck_macros::view_test]
fn a_file_in_the_way_is_said_in_the_question_which_only_closes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_in_the_way");
    let checkout = file_in_the_way(&sandbox);
    let mut view = ViewHarness::open(cx, &checkout);
    select_unstaged(&mut view, "d/f.txt");
    for key in ["enter", "escape"] {
        view.press("delete");
        wait_idle(&mut view);
        let (title, message, target) = question(&mut view).expect("the question stays");
        assert_eq!((title.as_str(), target.as_str()), ("Discard the changes in f.txt?", "d/f.txt"));
        assert!(message.contains("d is where d/f.txt has to be"), "{message}");
        assert!(!message.contains("goes back"), "{message}");
        assert!(!message.contains("stash list"), "{message}");
        let buttons = tree(&mut view);
        assert!(buttons.find(gpui::Role::Button, "Close").is_some(), "{}", buttons.outline());
        assert!(buttons.find(gpui::Role::Button, "Cancel").is_none(), "{}", buttons.outline());
        assert!(buttons.find(gpui::Role::Button, "Discard").is_none(), "{}", buttons.outline());
        // (the Cancel button that had the focus is gone)
        assert_eq!(view.focused_name().as_deref(), Some("Close"), "before {key}");
        view.press(key);
        wait_idle(&mut view);
        assert_eq!(question(&mut view), None, "after {key}");
    }
    assert_eq!(said_error(&mut view), None);
    assert_eq!(std::fs::read_to_string(checkout.join("d")).unwrap(), "a file now\n");
    assert_eq!(stashes(&checkout), "");
}

#[sgd_selfcheck_macros::view_test]
fn a_refusal_that_comes_after_cancel_changes_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_cancelled_refusal");
    let checkout = file_in_the_way(&sandbox);
    let mut view = ViewHarness::open(cx, &checkout);
    select_unstaged(&mut view, "d/f.txt");
    let status = common::run(&checkout, &["status", "--porcelain=v2", "--untracked-files=all"]);
    let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    let service = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    // the question is closed before anything of its reading has run
    view.cx.update(|window, cx| {
        let execute = sgd_workspace::commands::CommandRegistry::execute;
        assert!(execute(&commands, changes_commands::DISCARD_SELECTED, window, cx));
        let dialog = service.read(cx).current().cloned().expect("the question");
        dialog.cancel(cx);
    });
    wait_idle(&mut view);
    assert_eq!(question(&mut view), None);
    assert_eq!((said_error(&mut view), notice(&mut view)), (None, None));
    assert_eq!(common::run(&checkout, &["status", "--porcelain=v2", "--untracked-files=all"]), status);
    assert_eq!(stashes(&checkout), "");
}

#[sgd_selfcheck_macros::view_test]
fn a_file_in_conflict_cannot_be_discarded(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_conflict");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    let run = |args: &[&str]| crate::views::minigit::run(&checkout, args);
    run(&["switch", "-c", "side"]);
    sandbox.write(&checkout, "a.txt", "theirs\n");
    sandbox.commit(&checkout, "Theirs");
    run(&["switch", "main"]);
    sandbox.write(&checkout, "a.txt", "ours\n");
    sandbox.commit(&checkout, "Ours");
    assert!(crate::views::minigit::try_run(&checkout, &["merge", "side"]).is_err());
    let mut view = ViewHarness::open(cx, &checkout);
    select_unstaged(&mut view, "a.txt");
    let discard = view.cx.update(|_, cx| crate::views::command::command(changes_commands::DISCARD_SELECTED, cx));
    assert!(!discard.enabled);
    view.press("delete");
    view.settle();
    assert_eq!(question(&mut view), None);
}

/// The files of a folder whose `.git` leads nowhere are rows of their own (as Git lists them): each can be deleted by
/// itself, and neither its neighbour nor the `.git` goes with it.
#[sgd_selfcheck_macros::view_test]
fn delete_file_takes_one_file_beside_a_git_that_is_no_repository(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_delete_junk_git");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "copied/.git", "gitdir: nowhere\n");
    sandbox.write(&checkout, "copied/notes.txt", "my notes\n");
    sandbox.write(&checkout, "copied/other.txt", "others\n");
    let mut view = ViewHarness::open(cx, &checkout);
    let at = unstaged(&mut view).iter().position(|item| item.path == "copied/notes.txt").expect("a row of its own");
    right_click(&mut view, &format!("unstaged:{at}"));
    assert_eq!(menu_items(&mut view).last().cloned(), Some(("Delete file…".to_string(), true)));
    view.press("escape");
    view.click(&format!("unstaged:{at}"));
    view.press("delete");
    view.settle();
    let (title, _, target) = question(&mut view).expect("the question");
    assert_eq!((title.as_str(), target.as_str()), ("Delete notes.txt?", "copied/notes.txt"));
    assert!(view.tab_to("Delete"), "no Delete button by keyboard");
    view.press("enter");
    wait_idle(&mut view);
    assert!(!checkout.join("copied/notes.txt").exists());
    assert_eq!(std::fs::read_to_string(checkout.join("copied/.git")).unwrap(), "gitdir: nowhere\n");
    assert_eq!(std::fs::read_to_string(checkout.join("copied/other.txt")).unwrap(), "others\n");
}

/// What is written while the question is open is left alone: the discard is refused by name, and nothing is kept or lost.
#[sgd_selfcheck_macros::view_test]
fn a_file_written_while_the_question_is_open_is_left_alone(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_changed_meanwhile");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "two\n");
    let mut view = ViewHarness::open(cx, &checkout);
    select_unstaged(&mut view, "a.txt");
    view.press("delete");
    view.settle();
    assert!(question(&mut view).is_some(), "the question");
    sandbox.write(&checkout, "a.txt", "three, written meanwhile\n");
    assert!(view.tab_to("Discard"), "no Discard button by keyboard");
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(std::fs::read_to_string(checkout.join("a.txt")).unwrap(), "three, written meanwhile\n");
    assert_eq!(stashes(&checkout), "");
    let said = error_text(&mut view);
    assert!(said.contains("a.txt changed since it was read"), "{said}");
}

/// Undo writes over nothing that came after the discard, and the copy stays in the stash list.
#[sgd_selfcheck_macros::view_test]
fn undo_leaves_a_file_made_after_the_discard(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_discard_undo_newer");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "notes.txt", "my notes\n");
    let mut view = ViewHarness::open(cx, &checkout);
    select_unstaged(&mut view, "notes.txt");
    view.press("delete");
    view.settle();
    assert!(view.tab_to("Delete"), "no Delete button by keyboard");
    view.press("enter");
    wait_idle(&mut view);
    assert!(!checkout.join("notes.txt").exists());
    sandbox.write(&checkout, "notes.txt", "other notes, made meanwhile\n");
    view.click("status:notice:0");
    wait_idle(&mut view);
    assert_eq!(std::fs::read_to_string(checkout.join("notes.txt")).unwrap(), "other notes, made meanwhile\n");
    assert_eq!(stashes(&checkout).trim(), "On main: Discarded: notes.txt");
    let said = error_text(&mut view);
    assert!(said.contains("notes.txt"), "{said}");
    // the new file out of the way, the button beside the error brings the old one back
    std::fs::rename(checkout.join("notes.txt"), checkout.join("other.txt")).unwrap();
    view.click("status:error-action");
    wait_idle(&mut view);
    assert_eq!(notes(&checkout).as_deref(), Some("my notes\n"));
    assert_eq!(stashes(&checkout), "");
}

/// The error in the status row, with its details.
fn error_text(view: &mut ViewHarness) -> String {
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    operations.read_with(&view.cx, |tracker, _| {
        tracker.error().map(|error| format!("{}\n{}", error.summary, error.details)).unwrap_or_default()
    })
}
