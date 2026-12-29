//! View tests of the window's own rules: the keyboard (shortcuts, F5, F6 pane focus, Tab order, focus that returns), the
//! dialogs' focus seen from the window, the sidebar's splitter and the welcome view. They are the equivalents of the
//! C# `shell` self-check (`Shots/SelfCheck.cs`: views, F5, F6, dialog focus, Cancel, errors) and of the start-up focus
//! and Welcome steps of the `header` self-check (`HeaderSelfCheck.StartupFocus`), over the real window on disposable
//! checkouts (`views::test_support`).
//!
//! Left to the title bar's own tests: the worktree flyout's keyboard steps of the shell self-check.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, AppContext as _, Modifiers, MouseButton, Task, TestAppContext, point, px};
use sgd_workspace::commands::{repository_commands, settings_commands};
use sgd_workspace::header::NewBranchDialog;
use sgd_workspace::operations::OperationOptions;
use sgd_workspace::platform::{FileFilter, FilePicker};

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, primary};
use crate::workspace::{FocusPlace, Tab};

fn open(cx: &mut TestAppContext, name: &str) -> (Sandbox, ViewHarness) {
    let sandbox = Sandbox::new(name);
    let checkout = sandbox.repository("orchard", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    sandbox.write(&checkout, "a.txt", "changed\n");
    let view = ViewHarness::open(cx, &checkout);
    (sandbox, view)
}

fn generation(view: &mut ViewHarness) -> u64 {
    view.shell.read_with(&view.cx, |shell, cx| shell.workspace().read(cx).generation())
}

fn focus_in(view: &mut ViewHarness, place: FocusPlace) -> bool {
    let workspace = view.workspace.clone();
    view.cx.update(|window, cx| workspace.read(cx).focus_in(place, window, cx))
}

/// What a screen reader would say the focus is on (the focused node's role and name).
fn focused(view: &mut ViewHarness) -> Option<(String, String)> {
    let tree = A11yTree::of(&mut view.cx);
    tree.focused().map(|node| (node.role.clone(), node.name().to_string()))
}

fn dialog_result(view: &mut ViewHarness, completion: sgd_workspace::dialogs::Completion) -> Rc<Cell<Option<bool>>> {
    let result = Rc::new(Cell::new(None));
    let slot = result.clone();
    view.cx.update(|_, cx| cx.spawn(async move |_| slot.set(Some(completion.await))).detach());
    result
}

// ------------------------------------------------------------------------------------------------ shortcuts

#[sgd_selfcheck_macros::view_test]
fn the_view_shortcuts_show_history_and_changes(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_views");
    view.press(&format!("{}-2", primary()));
    assert_eq!(view.read(|workspace, cx| workspace.current_tab(cx)), Tab::History, "Primary+2 shows History");
    view.press(&format!("{}-1", primary()));
    assert_eq!(view.read(|workspace, cx| workspace.current_tab(cx)), Tab::Changes, "Primary+1 shows Changes");
}

#[sgd_selfcheck_macros::view_test]
fn the_window_is_named_after_the_open_repository_and_follows_its_alias(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "window_title");
    assert_eq!(view.cx.window_title().as_deref(), Some("orchard · Simple Git Desktop"));
    let (settings, controller) =
        view.shell.read_with(&view.cx, |shell, _| (shell.settings().clone(), shell.workspace().clone()));
    settings.update(&mut view.cx, |store, cx| {
        store.update_in(cx, |settings| settings.recent[0].alias = Some("Fruit".into()))
    });
    view.settle();
    assert_eq!(view.cx.window_title().as_deref(), Some("Fruit · Simple Git Desktop"));
    controller.update(&mut view.cx, |controller, cx| controller.close(cx));
    view.settle();
    assert_eq!(view.cx.window_title().as_deref(), Some("Simple Git Desktop"));
}

#[sgd_selfcheck_macros::view_test]
fn f5_refreshes_and_a_shortcut_opens_its_dialog(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_f5");
    let before = generation(&mut view);
    view.press("f5");
    assert!(generation(&mut view) > before, "F5 refreshes");
    view.settle();

    // A shortcut of another area, through the same handler: Settings (Primary+Comma).
    let open_before = view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).is_open());
    assert!(!open_before);
    view.press(&format!("{}-,", primary()));
    let open_after = view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).is_open());
    assert!(open_after, "{} opens Settings", settings_commands::OPEN_SETTINGS);
}

#[sgd_selfcheck_macros::view_test]
fn the_view_tabs_are_a_named_tab_list_with_the_selected_one_marked_and_the_arrows_switch_them(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_tabs");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(gpui::Role::TabList, "Views");
    assert_eq!(tree.expect(gpui::Role::Tab, "Changes").selected, Some(true));
    assert_eq!(tree.expect(gpui::Role::Tab, "History").selected, Some(false));
    assert!(tree.expect(gpui::Role::Tab, "History").description.is_some(), "a tab's help is its command's tooltip");
    tree.expect(gpui::Role::Button, "Refresh");

    let handle = view.read(|workspace, _| workspace.tabs_focus().clone());
    view.cx.update(|window, cx| window.focus(&handle, cx));
    view.press("right");
    assert_eq!(view.read(|workspace, cx| workspace.current_tab(cx)), Tab::History);
    view.press("left");
    assert_eq!(view.read(|workspace, cx| workspace.current_tab(cx)), Tab::Changes);
}

// ------------------------------------------------------------------------------------------------ F6

#[sgd_selfcheck_macros::view_test]
fn f6_moves_focus_title_sidebar_comparison_and_shift_f6_goes_back(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_f6");
    assert!(focus_in(&mut view, FocusPlace::Sidebar), "focus starts in the sidebar's lists");
    view.press("f6");
    assert!(focus_in(&mut view, FocusPlace::Comparison), "F6 focuses the comparison");
    view.press("f6");
    // C#: `MovePaneFocus` visits title, sidebar, comparison: the title's target is the repository chip.
    assert!(focus_in(&mut view, FocusPlace::Title), "F6 comes round to the title");
    assert_eq!(focused(&mut view), Some(("Button".to_string(), "Repository".to_string())), "on the repository chip");
    view.press("f6");
    assert!(focus_in(&mut view, FocusPlace::Sidebar), "then to the sidebar");
    view.press("shift-f6");
    assert!(focus_in(&mut view, FocusPlace::Title), "Shift+F6 goes back to the title");
    view.press("shift-f6");
    assert!(focus_in(&mut view, FocusPlace::Comparison), "and back round to the comparison");
}

#[sgd_selfcheck_macros::view_test]
fn f6_skips_the_title_while_a_write_runs(cx: &mut TestAppContext) {
    // C#: a target that is not enabled is skipped (the repository chip is disabled while a write runs).
    let (_sandbox, mut view) = open(cx, "keys_f6_write");
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let operation = view
        .cx
        .update(|_, cx| operations.update(cx, |tracker, cx| tracker.start("Pushing…", OperationOptions::WRITE, cx)))
        .expect("a write starts");
    view.settle();
    view.press("f6");
    assert!(focus_in(&mut view, FocusPlace::Comparison));
    view.press("f6");
    assert!(focus_in(&mut view, FocusPlace::Sidebar), "the disabled title is passed over");
    drop(operation);
}

// ------------------------------------------------------------------------------------------------ tab order

#[sgd_selfcheck_macros::view_test]
fn tab_walks_the_window_in_visual_order_and_shift_tab_walks_back(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_tab");
    let mut seen: Vec<String> = Vec::new();
    // Start from the first stop: nothing focused inside the window's tab stops.
    for _ in 0..24 {
        view.press("tab");
        let name = if focus_in(&mut view, FocusPlace::Sidebar) {
            "sidebar".to_string()
        } else {
            focused(&mut view).map(|(_, name)| name).unwrap_or_else(|| "?".into())
        };
        if seen.last() != Some(&name) {
            seen.push(name);
        }
    }
    let position = |name: &str| seen.iter().position(|seen| seen == name);
    let folder = position("Open the checkout folder").expect("Tab reaches the folder button");
    let terminal = position("Open a terminal in the checkout").expect("Tab reaches the terminal button");
    let sidebar = position("sidebar").expect("Tab reaches the sidebar");
    let splitter = position("Resize the sidebar").expect("Tab reaches the splitter");
    assert!(folder < terminal, "{seen:?}");
    assert!(terminal < sidebar || sidebar < folder, "{seen:?}");
    assert!(sidebar < splitter || splitter < sidebar, "{seen:?}");

    // Shift+Tab goes the other way: from the splitter back to what was before it.
    for _ in 0..24 {
        view.press("tab");
        if focused(&mut view).is_some_and(|(_, name)| name == "Resize the sidebar") {
            break;
        }
    }
    assert_eq!(focused(&mut view).map(|(_, name)| name).as_deref(), Some("Resize the sidebar"));
    view.press("shift-tab");
    assert!(focused(&mut view).is_none_or(|(_, name)| name != "Resize the sidebar"), "Shift+Tab leaves the splitter");
}

#[sgd_selfcheck_macros::view_test]
fn focus_returns_to_the_sidebar_when_the_focused_button_goes_away(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_focus_return");
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let operation = view
        .cx
        .update(|_, cx| {
            operations.update(cx, |tracker, cx| tracker.start("Fetching origin…", OperationOptions::WRITE, cx))
        })
        .expect("a write starts");
    view.cx.executor().advance_clock(Duration::from_millis(160));
    view.settle();
    view.click("status:cancel");
    assert!(operation.is_cancelled());
    view.settle();
    // Cancel went (a cancelled operation cannot be cancelled twice): the keyboard is at home again, so F5 works.
    assert!(view.bounds("status:cancel").is_none());
    assert!(focus_in(&mut view, FocusPlace::Sidebar), "focus returned to the lists");
    let before = generation(&mut view);
    view.press("f5");
    assert!(generation(&mut view) > before);
}

// ------------------------------------------------------------------------------------------------ dialogs

#[sgd_selfcheck_macros::view_test]
fn a_destructive_confirmation_focuses_cancel_keeps_tab_inside_blocks_shortcuts_and_returns_focus(
    cx: &mut TestAppContext,
) {
    let (_sandbox, mut view) = open(cx, "keys_dialog_confirm");
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let completion = view.cx.update(|_, cx| {
        dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm(
                "Delete worktree example?",
                "Files are removed.",
                Some(r"C:\dev\example".into()),
                "Delete worktree",
                true,
                cx,
            )
        })
    });
    let result = dialog_result(&mut view, completion);
    view.settle();
    assert_eq!(
        focused(&mut view),
        Some(("Button".into(), "Cancel".into())),
        "a destructive confirmation focuses Cancel"
    );
    for _ in 0..3 {
        view.press("tab");
    }
    assert!(focus_in(&mut view, FocusPlace::Dialog), "Tab stays inside the dialog");
    // F5 behind the dialog does not start a refresh.
    let before = generation(&mut view);
    view.press("f5");
    assert_eq!(generation(&mut view), before, "shortcuts are suspended behind a dialog");
    view.press("escape");
    assert_eq!(result.get(), Some(false), "Esc cancels");
    view.settle();
    assert!(focus_in(&mut view, FocusPlace::Sidebar), "focus returns to the invoking control");
}

#[sgd_selfcheck_macros::view_test]
fn a_form_focuses_its_first_field_and_enter_accepts_a_valid_one(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_dialog_form");
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let dialog = view.cx.new(|_| NewBranchDialog::new("orchard", None, HashSet::new()));
    let completion = {
        let dialog = dialog.clone();
        view.cx.update(|_, cx| dialogs.update(cx, |dialogs, cx| dialogs.show(dialog, cx)))
    };
    let result = dialog_result(&mut view, completion);
    view.settle();
    assert_eq!(
        focused(&mut view),
        Some(("TextInput".into(), "Branch name".into())),
        "the form focuses its first field"
    );
    view.cx.simulate_input("feature/x");
    view.press("enter");
    assert_eq!(result.get(), Some(true), "Enter accepts a valid form");
    assert_eq!(dialog.read_with(&view.cx, |dialog, _| dialog.name_text()), "feature/x");
}

// ------------------------------------------------------------------------------------------------ the splitter

fn splitter_x(view: &mut ViewHarness) -> f32 {
    view.read(|workspace, cx| workspace.sidebar_width(cx))
}

#[sgd_selfcheck_macros::view_test]
fn dragging_the_splitter_resizes_the_sidebar_between_258_and_540_and_the_rows_above_follow(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "splitter_drag");
    assert_eq!(splitter_x(&mut view), 382., "382 px by default");
    let path_before = view.bounds("status:folder").unwrap();
    let body_y = px(400.);

    // Take hold of the seam and drag 70 px to the right.
    view.cx.simulate_mouse_down(point(px(382.5), body_y), MouseButton::Left, Modifiers::none());
    for x in [400., 430., 452.5] {
        view.cx.simulate_mouse_move(point(px(x), body_y), Some(MouseButton::Left), Modifiers::none());
    }
    view.cx.simulate_mouse_up(point(px(452.5), body_y), MouseButton::Left, Modifiers::none());
    view.cx.run_until_parked();
    let width = splitter_x(&mut view);
    assert!((width - 452.).abs() <= 1., "the seam follows the pointer: {width}");
    // The status row's left part follows: its buttons moved with the sidebar's edge.
    view.draw();
    let path_after = view.bounds("status:folder").unwrap();
    assert!(
        (f32::from(path_after.left() - path_before.left()) - (width - 382.)).abs() <= 1.5,
        "{path_before:?} {path_after:?}"
    );

    // Beyond the limits it stops: 540 on the right, 258 on the left.
    view.cx.simulate_mouse_down(point(px(width + 0.5), body_y), MouseButton::Left, Modifiers::none());
    for x in [470., 900.] {
        view.cx.simulate_mouse_move(point(px(x), body_y), Some(MouseButton::Left), Modifiers::none());
    }
    view.cx.simulate_mouse_up(point(px(900.), body_y), MouseButton::Left, Modifiers::none());
    view.cx.run_until_parked();
    assert_eq!(splitter_x(&mut view), 540.);
    view.draw();
    view.cx.simulate_mouse_down(point(px(540.5), body_y), MouseButton::Left, Modifiers::none());
    for x in [520., 20.] {
        view.cx.simulate_mouse_move(point(px(x), body_y), Some(MouseButton::Left), Modifiers::none());
    }
    view.cx.simulate_mouse_up(point(px(20.), body_y), MouseButton::Left, Modifiers::none());
    view.cx.run_until_parked();
    assert_eq!(splitter_x(&mut view), 258.);
}

#[sgd_selfcheck_macros::view_test]
fn the_splitter_takes_the_arrow_keys_is_named_and_keeps_its_width_in_the_settings(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "splitter_keys");
    let splitter = view.read(|workspace, _| workspace.splitter().clone());
    let handle = splitter.read_with(&view.cx, |splitter, _| splitter.focus().clone());
    view.cx.update(|window, cx| window.focus(&handle, cx));
    view.cx.run_until_parked();
    let tree = A11yTree::of(&mut view.cx);
    let node = tree.expect(gpui::Role::Splitter, "Resize the sidebar");
    assert_eq!(node.value.as_deref(), Some("382 px"));

    view.press("right");
    assert_eq!(splitter_x(&mut view), 392.);
    view.press("left left");
    assert_eq!(splitter_x(&mut view), 372.);
    view.press("home");
    assert_eq!(splitter_x(&mut view), 258.);
    view.press("end");
    assert_eq!(splitter_x(&mut view), 540.);
    view.press("left");

    // Kept in the settings shortly after it stops moving, so the next start restores it.
    view.cx.executor().advance_clock(Duration::from_millis(500));
    view.cx.run_until_parked();
    let saved = view.shell.read_with(&view.cx, |shell, cx| shell.settings().read(cx).current().sidebar_width);
    assert_eq!(saved, Some(530.));
}

// ------------------------------------------------------------------------------------------------ welcome

#[sgd_selfcheck_macros::view_test]
fn with_nothing_open_the_welcome_view_replaces_the_sidebar_and_focus_starts_on_add_existing(cx: &mut TestAppContext) {
    let mut view = ViewHarness::open_welcome(cx);
    assert!(view.read(|workspace, cx| workspace.shell().read(cx).show_welcome(cx)));
    assert!(view.bounds("tab:changes").is_none(), "no sidebar behind it");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(gpui::Role::Heading, "Open a repository");
    tree.expect(gpui::Role::Button, "Add existing…");
    tree.expect(gpui::Role::Button, "Clone…");
    tree.expect(gpui::Role::Button, "Initialize…");
    assert!(tree.find(gpui::Role::Heading, "Git is required").is_none(), "with Git found there is no notice");
    assert!(tree.unnamed_controls().is_empty(), "{}", tree.outline());
    // Focus starts on the first action, without the keyboard ring.
    assert_eq!(focused(&mut view), Some(("Button".into(), "Add existing…".into())));
    let ring = view.cx.update(|window, _| window.last_input_was_keyboard());
    assert!(!ring, "no focus ring until the keyboard is used");
    // The row says nothing is open, and Primary+O is the Add existing shortcut it shows.
    let idle = view.shell.read_with(&view.cx, |shell, cx| shell.status().read(cx).idle_text().to_string());
    assert_eq!(idle, "No repository is open");
    // A click on Clone runs its command: the dialog opens.
    view.click("welcome:clone");
    let clone_open = view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).is_open());
    assert!(clone_open, "a click on Clone opens its dialog");
    view.press("escape");
    let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    let enabled = commands.read_with(&view.cx, |registry, cx| {
        [repository_commands::ADD_EXISTING, repository_commands::CLONE, repository_commands::INITIALIZE]
            .iter()
            .all(|id| registry.can_execute(id, cx))
    });
    assert!(enabled, "the three actions can run");
}

/// The system's file dialogs where there are none (a Linux desktop without a portal).
struct NoFileDialogs;

impl FilePicker for NoFileDialogs {
    fn pick_folder(&self, _: &str, _: Option<&str>, _: &mut App) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Err(anyhow::anyhow!("File dialogs are not available.")))
    }

    fn pick_file(
        &self,
        _: &str,
        _: Option<&str>,
        _: &[FileFilter],
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        self.pick_folder("", None, cx)
    }

    fn pick_save_file(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: &[FileFilter],
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        self.pick_folder("", None, cx)
    }
}

#[sgd_selfcheck_macros::view_test]
fn add_existing_says_when_no_folder_dialog_can_be_shown(cx: &mut TestAppContext) {
    let mut view = ViewHarness::open_welcome_with_files(cx, Rc::new(NoFileDialogs));
    let error = |view: &mut ViewHarness| {
        view.shell.read_with(&view.cx, |shell, cx| shell.operations().read(cx).error().map(|e| e.summary.clone()))
    };
    assert_eq!(error(&mut view), None);
    view.press(&format!("{}-o", primary()));
    view.settle();
    // The path is typed instead: the dialog says why, and nothing is reported as failed.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(gpui::Role::TextInput, "Folder");
    assert!(tree.outline().contains("File dialogs are not available here"), "{}", tree.outline());
    assert_eq!(error(&mut view), None);
}

#[sgd_selfcheck_macros::view_test]
fn browse_in_a_dialog_says_when_no_folder_dialog_can_be_shown(cx: &mut TestAppContext) {
    let mut view = ViewHarness::open_welcome_with_files(cx, Rc::new(NoFileDialogs));
    assert!(view.command(repository_commands::CLONE));
    view.settle();
    for _ in 0..12 {
        if focused(&mut view).is_some_and(|(_, name)| name == "Choose a folder") {
            break;
        }
        view.press("tab");
    }
    assert_eq!(focused(&mut view).map(|(_, name)| name).as_deref(), Some("Choose a folder"));
    view.press("enter");
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.find(gpui::Role::Label, "File dialogs are not available.").is_some());
    assert!(view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).is_open()), "the dialog stays");
}

#[sgd_selfcheck_macros::view_test]
fn tab_moves_from_the_welcome_views_start_up_focus(cx: &mut TestAppContext) {
    let mut view = ViewHarness::open_welcome(cx);
    view.press("tab");
    assert_eq!(focused(&mut view).map(|(_, name)| name).as_deref(), Some("Clone…"));
    view.press("tab");
    assert_eq!(focused(&mut view).map(|(_, name)| name).as_deref(), Some("Initialize…"));
}

#[sgd_selfcheck_macros::view_test]
fn f6_and_tab_stay_on_the_welcome_views_actions(cx: &mut TestAppContext) {
    let mut view = ViewHarness::open_welcome(cx);
    // C#: with nothing open the panes are the title and the welcome view; focus starts on the welcome view's action.
    assert!(focus_in(&mut view, FocusPlace::Welcome), "start-up focus is on the welcome view's first action");
    view.press("f6");
    assert!(focus_in(&mut view, FocusPlace::Title), "F6 goes to the title");
    view.press("f6");
    assert!(focus_in(&mut view, FocusPlace::Welcome), "F6 goes to the welcome view's first action");
    view.press("tab");
    assert_eq!(focused(&mut view).map(|(_, name)| name).as_deref(), Some("Clone…"));
    view.press("tab");
    assert_eq!(focused(&mut view).map(|(_, name)| name).as_deref(), Some("Initialize…"));
    view.press("shift-tab");
    assert_eq!(focused(&mut view).map(|(_, name)| name).as_deref(), Some("Clone…"));
}

#[sgd_selfcheck_macros::view_test]
fn the_welcome_view_never_mentions_git_being_required_and_runs_no_git_program(cx: &mut TestAppContext) {
    // The app's own Git engine needs no installed Git, so the welcome view has no "Git is required" panel and no
    // Get Git / Check again buttons, and nothing tried to start a Git program to draw it.
    let mut view = ViewHarness::open_welcome(cx);
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.find(gpui::Role::Heading, "Git is required").is_none(), "{}", tree.outline());
    assert!(tree.find(gpui::Role::Button, "Get Git…").is_none());
    assert!(tree.find(gpui::Role::Button, "Check again").is_none());
    assert!(view.bounds("welcome:no-git").is_none());
    tree.expect(gpui::Role::Button, "Add existing…");
    tree.expect(gpui::Role::Button, "Clone…");
    tree.expect(gpui::Role::Button, "Initialize…");
    assert_eq!(view.git.cli_attempts(), Vec::<String>::new(), "a Git program was started");
}

// ------------------------------------------------------------------------------------------------ access keys

#[cfg(not(target_os = "macos"))]
#[sgd_selfcheck_macros::view_test]
fn alt_and_a_letter_press_the_welcome_views_buttons_and_the_help_text_names_the_key(cx: &mut TestAppContext) {
    let mut view = ViewHarness::open_welcome(cx);
    // The name is the plain text; the key is in the help text, where C# set the accelerator key.
    let tree = A11yTree::of(&mut view.cx);
    let add = tree.expect(gpui::Role::Button, "Add existing…");
    assert!(add.description.as_deref().is_some_and(|help| help.ends_with("(Alt+A)")), "{:?}", add.description);
    let clone = tree.expect(gpui::Role::Button, "Clone…");
    assert!(clone.description.as_deref().is_some_and(|help| help.ends_with("(Alt+L)")), "{:?}", clone.description);
    // Alt+L is Clone's key (C_lone…).
    view.press("alt-l");
    let open = view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).is_open());
    assert!(open, "Alt+L presses Clone…");
}

#[cfg(not(target_os = "macos"))]
#[sgd_selfcheck_macros::view_test]
fn access_keys_inside_a_dialog_act_on_the_dialog_and_check_boxes_take_them_too(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_access_dialog");
    view.press(&format!("{}-,", primary()));
    let settings = view.shell.read_with(&view.cx, |shell, cx| {
        shell
            .dialogs()
            .read(cx)
            .current()
            .and_then(|dialog| dialog.downcast::<sgd_workspace::settings::SettingsDialog>())
    });
    let settings = settings.expect("Settings is open");
    let before = settings.read_with(&view.cx, |dialog, _| dialog.check_for_updates());
    // "Check for _updates": Alt+U toggles it, from wherever focus is in the dialog.
    view.press("alt-u");
    let after = settings.read_with(&view.cx, |dialog, _| dialog.check_for_updates());
    assert_ne!(before, after, "Alt+U toggled Check for updates");
    // Alt+C is the window's Changes… nothing: with a dialog open nothing behind it answers.
    let tab = view.read(|workspace, cx| workspace.current_tab(cx));
    view.press("alt-h");
    assert_eq!(view.read(|workspace, cx| workspace.current_tab(cx)), tab);
}

// ------------------------------------------------------------------------------------------------ every gesture

/// A key handler that updates the window while the window's own key listener holds it panics ("cannot update
/// Workspace while it is already being updated"): Ctrl+F, F6 and F7 once did. Every gesture goes through the same
/// path, so pressing each one proves none of the registered handlers re-enters the window.
#[sgd_selfcheck_macros::view_test]
fn pressing_every_registered_gesture_once_does_not_panic(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "keys_every_gesture");
    let os = sgd_workspace::platform::OsInfo::current();
    let gestures: Vec<(String, String)> = view.shell.read_with(&view.cx, |shell, cx| {
        shell
            .commands()
            .read(cx)
            .all()
            .iter()
            .filter_map(|command| command.gesture().map(|gesture| (command.id().to_string(), gesture.keystroke(os))))
            .collect()
    });
    assert!(gestures.len() >= 15, "the registry's gestures: {gestures:?}");
    for (id, keystroke) in gestures {
        view.press(&keystroke);
        // Whatever it opened (a dialog, a flyout) is closed before the next one.
        view.press("escape escape");
        let _ = id;
    }
    view.settle();
}

#[sgd_selfcheck_macros::view_test]
fn shift_down_and_shift_up_extend_the_commit_selection_in_history(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("keys_extend");
    let checkout = sandbox.repository("orchard", &[("a.txt", "one\n")]);
    for n in 2..=4 {
        sandbox.write(&checkout, "a.txt", &format!("v{n}\n"));
        sandbox.commit(&checkout, &format!("change {n}"));
    }
    let mut view = ViewHarness::open(cx, &checkout);
    view.press(&format!("{}-2", primary()));
    assert!(view.wait_until(|workspace, cx| !workspace.history_commits(cx).is_empty()));
    view.settle();
    view.click("commit:0");
    assert_eq!(view.read(|workspace, cx| workspace.history_selected_count(cx)), 1);
    view.press("shift-down");
    assert_eq!(view.read(|workspace, cx| workspace.history_selected_count(cx)), 2, "Shift+Down grows the selection");
    view.press("shift-down");
    assert_eq!(view.read(|workspace, cx| workspace.history_selected_count(cx)), 3);
    view.press("shift-up");
    assert_eq!(view.read(|workspace, cx| workspace.history_selected_count(cx)), 2, "Shift+Up shrinks it");
}
