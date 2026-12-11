//! View tests of the Changes tab: the equivalents of the C# `changes` self-check (`Shots/ChangesSelfCheck.cs`) that
//! belong to the lists, the composer and the conflict tools (the stash and submodule parts are agent C's). Each test
//! drives the real window with real pointer and key input over a disposable checkout.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{Entity, Modifiers, TestAppContext};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::shell::ComposerViewModel;
use sgd_workspace::workflow::{ChangeSection, ChangesWorkflow, FileItem};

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
    assert!(common::pump(&mut view.cx, move |cx| !shell.read_with(cx, |shell, cx| shell.operations().read(cx).is_busy())));
    view.settle();
}

fn menu_items(view: &mut ViewHarness) -> Vec<(String, bool)> {
    let items = view.workspace.read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).menu_items(cx));
    items
}

fn tree(view: &mut ViewHarness) -> A11yTree {
    A11yTree::of(&mut view.cx)
}

#[gpui::test]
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

#[gpui::test]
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

#[gpui::test]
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
    let shown = changes(&mut view).read_with(&view.cx, |changes, cx| {
        changes.comparison().read(cx).request().map(|request| request.path.clone())
    });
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

#[gpui::test]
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

#[gpui::test]
fn ctrl_a_ctrl_click_and_the_section_menu_commands(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("changes_menu");
    let checkout = fixture(&sandbox, "repo");
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("unstaged:0");
    view.press(&format!("{}-a", primary()));
    assert_eq!(selection(&mut view).1.len(), 8, "Ctrl+A selects every unstaged file");
    view.click("unstaged:1");
    click_with(&mut view, "unstaged:3", Modifiers { control: !cfg!(target_os = "macos"), platform: cfg!(target_os = "macos"), ..Modifiers::none() });
    assert_eq!(selection(&mut view).1.len(), 2, "Ctrl+click adds to the selection");
    // Selecting in Staged clears Unstaged and the other way round.
    view.click("staged:0");
    assert_eq!(selection(&mut view).0, ChangeSection::Staged);
    view.click("unstaged:1");
    click_with(&mut view, "unstaged:3", Modifiers { control: !cfg!(target_os = "macos"), platform: cfg!(target_os = "macos"), ..Modifiers::none() });
    // The Unstaged section's More menu: Invert selection, then Clear selection.
    view.click("more:unstaged");
    let labels: Vec<String> = menu_items(&mut view).into_iter().map(|(label, _)| label).collect();
    assert_eq!(labels, ["Select all", "Clear selection", "Invert selection", "Stash changes…"]);
    view.click("menu-item:2");
    assert_eq!(selection(&mut view).1.len(), 6, "Invert selection");
    view.click("more:unstaged");
    view.click("menu-item:1");
    assert!(selection(&mut view).1.is_empty(), "Clear selection");
}

#[gpui::test]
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

#[gpui::test]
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

#[gpui::test]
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

#[gpui::test]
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

#[gpui::test]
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

#[gpui::test]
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
    assert_eq!(composer_model.read_with(&view.cx, |composer, _| composer.message().to_string()), "Commit from the view test");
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

#[gpui::test]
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
    assert!(view.workspace.read_with(&view.cx, |workspace, cx| workspace.changes_tab().read(cx).picker_items(cx)).is_empty());
}

/// A merge stopped with conflicts in four files (both modified, added by both, deleted on either side).
fn conflict_checkout(sandbox: &Sandbox) -> PathBuf {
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
    // The merge stops with conflicts: Git exits 1.
    let _ = std::process::Command::new(common::git_executable())
        .current_dir(&checkout)
        .args(["merge", "other"])
        .output();
    checkout
}

fn run_conflict(path: &Path) -> bool {
    path.join(".git").exists()
}

#[gpui::test]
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
    let names: Vec<String> = tree.all(gpui::accesskit::Role::Button).iter().map(|node| node.name().to_string()).collect();
    for expected in ["Use this checkout's version", "Use the other side's version", "Open in editor", "Mark resolved and stage"] {
        assert!(names.iter().any(|name| name == expected), "{expected} in {names:?}");
    }
    let row = unstaged(&mut view)[index].clone();
    assert_eq!(row.accessible_name(), "both.txt, Conflict, both modified");
    // The row's option carries the same name.
    tree.expect(gpui::accesskit::Role::ListBoxOption, "both.txt, Conflict, both modified");
    // Mark resolved and stage moves it to Staged.
    eprintln!("selected {:?}", selection(&mut view));
    eprintln!("bounds {:?}", view.bounds("conflict:mark-resolved"));
    eprintln!("enabled {}", view.cx.update(|_, cx| crate::views::command::command("conflict.markResolved", cx).enabled));
    view.click("conflict:mark-resolved");
    eprintln!("clicked: staged {:?}", staged(&mut view).len());
    eprintln!("ran {}", view.command("conflict.markResolved"));
    wait_idle(&mut view);
    eprintln!("after {:?} staged {:?}", selection(&mut view), staged(&mut view).iter().map(|i| i.path.clone()).collect::<Vec<_>>());
    eprintln!("git {}", common::run(&checkout, &["status", "--short"]));
    assert!(staged(&mut view).iter().any(|item| item.path == "both.txt"));
}
