//! View tests of the stash row and pane: the equivalents of C#'s `StashSelfCheck.Changes` (the `changes` area), on a
//! disposable repository with three stashes, and of its keyboard focus (Tab reaches the row, Enter or Space opens the
//! list, focus on the highlighted stash, Back returns to the row; C#'s `Sidebar.OnStashPageChanged`).

use std::path::PathBuf;

use gpui::{Entity, MouseButton, Role, TestAppContext};
use sgd_workspace::dialogs::{AnyDialog, ConfirmationDialog, DialogDefault, DialogModel as _};
use sgd_workspace::workflow::{StashItem, StashPage, StashWorkflow};

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common::run};

/// main with src/app/Login.cs and src/settings/Parser.cs. Stashes, oldest first: "Try a faster parser for the settings
/// file" and Git's automatic one, both on main; "Fix the login form validation" on feature/login, with an untracked
/// file. Newest first: Fix the login form validation, Work in progress, Try a faster parser (2 from this branch).
fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let main = sandbox.repository(
        name,
        &[
            ("README.md", "# Orchard\n"),
            ("src/app/Login.cs", "class Login\n{\n    bool Check() => true;\n}\n"),
            ("src/settings/Parser.cs", "class Parser\n{\n    string[] Lines(string t) => t.Split('\\n');\n}\n"),
        ],
    );
    // The change also changes the file's size: the fixture's stash is libgit2's, which took a same-size change made in
    // the second of the commit for no change at all and left a stash without files (about one run in four).
    sandbox.write(
        &main,
        "src/settings/Parser.cs",
        "class Parser\n{\n    string[] Lines(string t) => t.Split(\"\\r\\n\");\n}\n",
    );
    run(&main, &["stash", "push", "--quiet", "-m", "Try a faster parser for the settings file"]);
    sandbox.write(&main, "README.md", "# Orchard\n\nWork in progress.\n");
    run(&main, &["stash", "push", "--quiet"]);
    run(&main, &["switch", "--quiet", "-c", "feature/login"]);
    sandbox.write(
        &main,
        "src/app/Login.cs",
        "class Login\n{\n    bool Check() => Valid();\n    bool Valid() => true;\n}\n",
    );
    sandbox.write(&main, "src/app/LoginRules.md", "# Rules\n");
    run(&main, &["stash", "push", "--quiet", "--include-untracked", "-m", "Fix the login form validation"]);
    run(&main, &["switch", "--quiet", "main"]);
    main
}

fn stashes(view: &mut ViewHarness) -> Entity<StashWorkflow> {
    view.read(|workspace, cx| workspace.shell().read(cx).workspace().read(cx).stashes().clone())
}

fn page(view: &mut ViewHarness) -> StashPage {
    let stashes = stashes(view);
    stashes.read_with(&view.cx, |stashes, _| stashes.page())
}

fn open_with_stashes(cx: &mut TestAppContext, name: &str) -> (Sandbox, PathBuf, ViewHarness) {
    let sandbox = Sandbox::new(name);
    let main = repository(&sandbox, "orchard");
    let mut view = ViewHarness::open(cx, &main);
    // A clean checkout opens in History: show Changes, where the stash row is.
    view.click("tab:changes");
    let list = stashes(&mut view);
    assert!(view.wait_until(|_, cx| list.read(cx).count() == 3), "the stashes were not read");
    view.settle();
    (sandbox, main, view)
}

fn wait_page(view: &mut ViewHarness, wanted: StashPage) {
    let list = stashes(view);
    let reached = view.wait_until(|_, cx| list.read(cx).page() == wanted);
    if !reached {
        let error = view.read(|workspace, cx| {
            workspace.shell().read(cx).operations().read(cx).error().map(|error| error.details.clone())
        });
        panic!("the stash pane did not reach {wanted:?} (the status row says: {error:?})");
    }
    view.settle();
}

fn wait_files(view: &mut ViewHarness, count: usize) {
    let list = stashes(view);
    assert!(
        view.wait_until(|_, cx| {
            let list = list.read(cx);
            list.files().len() == count
                && list.selected_file().is_some()
                && list.comparison().read(cx).request().is_some()
        }),
        "the stash's files were not read: {}",
        list.read_with(&view.cx, |list, cx| format!(
            "{} files, selected {:?}, request {:?}, loading {}, state {:?}",
            list.files().len(),
            list.selected_file().map(|f| f.path.clone()),
            list.comparison().read(cx).request().map(|r| r.path.clone()),
            list.is_loading_files(),
            list.files_state().read(cx).message()
        ))
    );
    view.settle();
}

fn notice(view: &mut ViewHarness) -> Option<String> {
    view.shell.read_with(&view.cx, |shell, cx| shell.operations().read(cx).notice().map(|notice| notice.to_string()))
}

fn wait_idle(view: &mut ViewHarness) {
    view.settle();
}

fn open_dialog(view: &mut ViewHarness) -> Option<AnyDialog> {
    view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).current().cloned())
}

fn wait_dialog(view: &mut ViewHarness) {
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).current().is_some()),
        "no dialog opened"
    );
    view.settle();
}

fn selected_path(view: &mut ViewHarness) -> Option<String> {
    let list = stashes(view);
    list.read_with(&view.cx, |list, _| list.selected_file().map(|file| file.path.clone()))
}

fn request_path(view: &mut ViewHarness) -> Option<String> {
    let list = stashes(view);
    list.read_with(&view.cx, |list, cx| list.comparison().read(cx).request().map(|request| request.path.clone()))
}

// C#: StashSelfCheck.Changes, "the row under the lists".
#[sgd_selfcheck_macros::view_test]
fn the_stash_row_counts_the_stashes_and_names_those_from_this_branch(cx: &mut TestAppContext) {
    let (_sandbox, _main, mut view) = open_with_stashes(cx, "stash_row_view");
    let row = view.bounds("stash-row").expect("the stash row is drawn");
    // A 32 px full-width row (the sidebar is 382 px wide).
    assert!((row.size.height.as_f32() - 32.).abs() < 1.5, "{row:?}");
    assert!((row.size.width.as_f32() - 382.).abs() < 1., "{row:?}");
    let list = stashes(&mut view);
    list.read_with(&view.cx, |list, _| assert_eq!(list.row_caption(), "2 from this branch"));
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Stashes, 3, 2 from this branch");
    // The composer is right below it: the row sits above the composer's top.
    assert!(view.bounds("stash-row").unwrap().origin.y.as_f32() > 100.);
}

// C#: "Enter on the stash row opens the list in the Changes tab", the list's rows, names and keys.
#[sgd_selfcheck_macros::view_test]
fn a_press_on_the_row_opens_the_list_and_the_keys_move_and_go_back(cx: &mut TestAppContext) {
    let (_sandbox, _main, mut view) = open_with_stashes(cx, "stash_list_view");
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);

    // The Changes lists are replaced; three rows of the commit-row height, newest first.
    assert!(view.probes("unstaged:").is_empty() && view.probes("staged:").is_empty());
    assert_eq!(view.probes("stash:"), ["stash:0", "stash:1", "stash:2"]);
    let titles = stashes(&mut view)
        .read_with(&view.cx, |list, _| list.items().iter().map(|item| item.title.clone()).collect::<Vec<_>>());
    assert_eq!(
        titles,
        ["Fix the login form validation", StashItem::WORK_IN_PROGRESS, "Try a faster parser for the settings file"]
    );
    let first = view.bounds("stash:0").unwrap();
    assert!((first.size.height.as_f32() - 46.).abs() < 0.5, "{first:?}");
    // The stash comparison takes the Changes comparison's place (the placeholder of the list).
    assert!(view.read(|workspace, cx| workspace.stash_comparison().is_some()
        && workspace.shell().read(cx).workspace().read(cx).stashes().read(cx).is_open()));

    // Names a screen reader reads: the back and add buttons, the rows with their help text.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Back to Changes");
    tree.expect(Role::Button, "Stash changes…");
    tree.expect(Role::ListBox, "Stashes");
    let row = tree
        .all(Role::ListBoxOption)
        .into_iter()
        .find(|node| node.name().starts_with("Work in progress, main, this branch, "))
        .expect("the automatic stash's row is named by its text");
    assert!(row.description.as_deref().is_some_and(|help| !help.is_empty()), "the absolute date is the help text");
    assert_eq!(row.size, Some(3));
    assert!(tree.unnamed_controls().iter().all(|node| node.role != "ListBoxOption"));

    // Down moves to the next stash without opening it.
    let list = stashes(&mut view);
    let selected = |view: &mut ViewHarness| {
        list.read_with(&view.cx, |list, _| {
            list.list_selection().and_then(|s| list.items().iter().position(|i| std::sync::Arc::ptr_eq(i, s)))
        })
    };
    assert_eq!(selected(&mut view), Some(0));
    view.press("down");
    assert_eq!((selected(&mut view), page(&mut view)), (Some(1), StashPage::List));
    let row = view.bounds("list:selected-row").expect("a stash is highlighted");
    assert_eq!(view.bounds("list:focus-ring"), Some(row), "the keyboard frame of the stash list");
    view.press("end");
    assert_eq!((selected(&mut view), page(&mut view)), (Some(2), StashPage::List));
    view.press("pageup");
    assert_eq!(selected(&mut view), Some(0));
    // Esc goes back to Changes: the lists and the Changes comparison are back.
    view.press("escape");
    wait_page(&mut view, StashPage::None);
    assert!(view.bounds("stash-row").is_some());

    // The list again; Up and Enter open the first stash with its files, the first one selected and compared.
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);
    view.press("up up");
    view.press("enter");
    wait_page(&mut view, StashPage::Detail);
    wait_files(&mut view, 2);
    assert_eq!(selected_path(&mut view).as_deref(), Some("src/app/Login.cs"));
    assert_eq!(request_path(&mut view).as_deref(), Some("src/app/Login.cs"));
    let files = list.read_with(&view.cx, |list, _| {
        list.files().iter().map(|file| (file.path.clone(), file.letter.to_string())).collect::<Vec<_>>()
    });
    assert_eq!(
        files,
        [("src/app/Login.cs".to_string(), "M".to_string()), ("src/app/LoginRules.md".to_string(), "A".to_string())]
    );
    // 26 px file rows like the Changes rows; the detail's header names its stash.
    assert_eq!(view.probes("stash-file:"), ["stash-file:0", "stash-file:1"]);
    assert!((view.bounds("stash-file:0").unwrap().size.height.as_f32() - 26.).abs() < 0.5);
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Back to stashes");
    tree.expect(Role::Button, "More stash actions");
    tree.expect(Role::Button, "Apply");
    tree.expect(Role::Button, "Delete");
    tree.expect(Role::ListBox, "Files in this stash");
    assert!(tree.find(Role::Label, "2 changed files").is_some(), "{}", tree.outline());
    assert!(tree.all(Role::ListBoxOption).iter().any(|node| node.name().contains("Login.cs")), "{}", tree.outline());

    // Down shows the next file's comparison; a press on a file selects it.
    view.press("down");
    assert_eq!(selected_path(&mut view).as_deref(), Some("src/app/LoginRules.md"));
    let row = view.bounds("list:selected-row").expect("a file is highlighted");
    assert_eq!(view.bounds("list:focus-ring"), Some(row), "the keyboard frame of the stash's files");
    assert!(view.wait_until(|_, cx| {
        list.read(cx).comparison().read(cx).request().is_some_and(|r| r.path == "src/app/LoginRules.md")
    }));
    view.click("stash-file:0");
    assert_eq!(selected_path(&mut view).as_deref(), Some("src/app/Login.cs"));

    // Backspace goes back to the list, then Alt+Left back to Changes.
    view.press("backspace");
    wait_page(&mut view, StashPage::List);
    assert_eq!(
        list.read_with(&view.cx, |list, _| list.list_selection().map(|item| item.title.clone())).as_deref(),
        Some("Fix the login form validation")
    );
    view.press("alt-left");
    wait_page(&mut view, StashPage::None);
}

// C#: "Apply (the button)", "Apply and delete (the … menu)" and "Delete asks first".
#[sgd_selfcheck_macros::view_test]
fn apply_apply_and_delete_and_delete_work_from_the_stash_pane(cx: &mut TestAppContext) {
    let (_sandbox, main, mut view) = open_with_stashes(cx, "stash_actions_view");
    let list = stashes(&mut view);
    let open = |view: &mut ViewHarness, title: &str| {
        view.click("stash-row");
        wait_page(view, StashPage::List);
        let index = list
            .read_with(&view.cx, |list, _| list.items().iter().position(|item| item.title == title))
            .expect("the stash is listed");
        view.click(&format!("stash:{index}"));
        wait_page(view, StashPage::Detail);
        wait_files(view, if title == "Fix the login form validation" { 2 } else { 1 });
    };

    // Apply keeps the stash and goes back to Changes with the applied files.
    open(&mut view, "Fix the login form validation");
    view.click("stash:apply");
    wait_page(&mut view, StashPage::None);
    wait_idle(&mut view);
    assert_eq!(notice(&mut view).as_deref(), Some("Applied “Fix the login form validation”"));
    assert_eq!(list.read_with(&view.cx, |list, _| list.count()), 3);
    assert!(view.read(|workspace, cx| workspace.unstaged_paths(cx)).iter().any(|path| path == "src/app/Login.cs"));
    run(&main, &["checkout", "--quiet", "--", "."]);
    run(&main, &["clean", "--quiet", "-f"]);

    // The "More stash actions" menu holds Apply and delete; Esc closes it; a press runs it.
    open(&mut view, "Work in progress");
    view.click("stash:more");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Menu, "More stash actions");
    tree.expect(Role::MenuItem, "Apply and delete");
    view.press("escape");
    assert!(A11yTree::of(&mut view.cx).find(Role::Menu, "More stash actions").is_none());
    assert_eq!(page(&mut view), StashPage::Detail, "Esc closed the menu first");
    // A press on the button right after a menu closed on its own press is the same press; wait a moment.
    std::thread::sleep(std::time::Duration::from_millis(200));
    // The menu has the keyboard: Down highlights the item, Enter chooses it.
    view.click("stash:more");
    view.press("down");
    view.press("enter");
    wait_idle(&mut view);
    assert_eq!(notice(&mut view).as_deref(), Some("Applied and deleted “Work in progress”"));
    assert_eq!(list.read_with(&view.cx, |list, _| list.count()), 2);
    run(&main, &["checkout", "--quiet", "--", "."]);

    // Delete asks first, naming the stash; Cancel is the default and keeps it.
    open(&mut view, "Try a faster parser for the settings file");
    view.click("stash:delete");
    wait_dialog(&mut view);
    let dialog = open_dialog(&mut view).and_then(|dialog| dialog.downcast::<ConfirmationDialog>()).unwrap();
    dialog.read_with(&view.cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Delete this stash?");
        assert!(dialog.dialog().destructive);
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
    });
    let current = open_dialog(&mut view).unwrap();
    view.cx.update(|_, cx| current.cancel(cx));
    view.settle();
    assert_eq!(list.read_with(&view.cx, |list, _| list.count()), 2);
    assert_eq!(page(&mut view), StashPage::Detail);
    view.click("stash:delete");
    wait_dialog(&mut view);
    let current = open_dialog(&mut view).unwrap();
    view.cx.update(|_, cx| current.accept(cx));
    wait_idle(&mut view);
    assert_eq!(notice(&mut view).as_deref(), Some("Stash deleted"));
    assert_eq!(list.read_with(&view.cx, |list, _| (list.count(), list.page())), (1, StashPage::List));
}

// C#: the file list's context menu (Reveal in the file manager, Open terminal here, Copy path).
#[sgd_selfcheck_macros::view_test]
fn a_right_click_on_a_stash_file_selects_it_and_opens_its_menu(cx: &mut TestAppContext) {
    let (_sandbox, _main, mut view) = open_with_stashes(cx, "stash_menu_view");
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);
    view.press("enter");
    wait_page(&mut view, StashPage::Detail);
    wait_files(&mut view, 2);
    let second = view.bounds("stash-file:1").unwrap().center();
    view.cx.simulate_mouse_move(second, None, gpui::Modifiers::none());
    view.cx.simulate_mouse_down(second, MouseButton::Right, gpui::Modifiers::none());
    view.cx.simulate_mouse_up(second, MouseButton::Right, gpui::Modifiers::none());
    view.cx.run_until_parked();
    assert_eq!(selected_path(&mut view).as_deref(), Some("src/app/LoginRules.md"));
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::MenuItem, "Reveal in the file manager");
    tree.expect(Role::MenuItem, "Open terminal here");
    tree.expect(Role::MenuItem, "Copy path");
    view.press("escape");
    assert!(A11yTree::of(&mut view.cx).find(Role::Menu, "File actions").is_none());
    assert_eq!(page(&mut view), StashPage::Detail);
}

/// What a screen reader reports as focused: its role and name (the active descendant when a list claims one).
fn focused(view: &mut ViewHarness) -> Option<(String, String)> {
    let tree = A11yTree::of(&mut view.cx);
    tree.focused().map(|node| (node.role.clone(), node.name().to_string()))
}

/// Tab until the focused node's name starts with `name`; false after a few presses (C#: the row is a button).
fn tab_to(view: &mut ViewHarness, name: &str) -> bool {
    for _ in 0..8 {
        view.press("tab");
        if focused(view).is_some_and(|(_, focused)| focused.starts_with(name)) {
            return true;
        }
    }
    false
}

// C#: the stash row is a `Button` (a tab stop; Enter and Space press it), and `Sidebar.OnStashPageChanged` moves focus
// into the list when it opens and back to the row after Back.
#[sgd_selfcheck_macros::view_test]
fn the_stash_row_is_a_tab_stop_that_enter_and_space_press_and_focus_follows_the_pane(cx: &mut TestAppContext) {
    let (_sandbox, _main, mut view) = open_with_stashes(cx, "stash_row_keys");
    assert!(tab_to(&mut view, "Stashes, 3"), "Tab reaches the stash row: {:?}", focused(&mut view));
    view.press("enter");
    wait_page(&mut view, StashPage::List);
    // Focus is in the list: its highlighted stash is the active descendant, and Down moves it.
    let name = focused(&mut view).map(|(_, name)| name).unwrap_or_default();
    assert!(name.starts_with("Fix the login form validation"), "the first stash is focused: {name}");
    view.press("down");
    let name = focused(&mut view).map(|(_, name)| name).unwrap_or_default();
    assert!(name.starts_with("Work in progress"), "Down moves the active descendant: {name}");
    // Esc goes back: focus returns to the row, and Space opens the list again.
    view.press("escape");
    wait_page(&mut view, StashPage::None);
    assert!(
        focused(&mut view).is_some_and(|(_, name)| name.starts_with("Stashes, 3")),
        "focus returned to the stash row: {:?}",
        focused(&mut view)
    );
    view.press("space");
    wait_page(&mut view, StashPage::List);
    // The list kept its highlight ("Work in progress", one file).
    view.press("enter");
    wait_page(&mut view, StashPage::Detail);
    wait_files(&mut view, 1);
    // In a stash the open file is the active descendant; Back, Back returns to the row.
    let name = focused(&mut view).map(|(_, name)| name).unwrap_or_default();
    assert!(name.contains("README.md"), "the stash's first file is focused: {name}");
    view.press("escape");
    wait_page(&mut view, StashPage::List);
    assert!(
        focused(&mut view).is_some_and(|(_, name)| name.starts_with("Work in progress") || name.starts_with("Fix"))
    );
    view.press("escape");
    wait_page(&mut view, StashPage::None);
    assert!(focused(&mut view).is_some_and(|(_, name)| name.starts_with("Stashes, 3")), "{:?}", focused(&mut view));
}

/// Toolbar options must re-read the stash revision, even if the working file is different.
#[sgd_selfcheck_macros::view_test]
fn the_comparison_options_reread_the_open_stash(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_comparison_options");
    let base = "start\n1\n2\n3\n4\n5\n6\n7\nend\n";
    let main = sandbox.repository("orchard", &[("src/notes.txt", base)]);
    sandbox.write(&main, "src/notes.txt", &base.replace("end", "  end"));
    run(&main, &["stash", "push", "--quiet", "-m", "Indent the last line"]);
    sandbox.write(&main, "src/notes.txt", "working copy\n");
    let mut view = ViewHarness::open(cx, &main);
    let list = stashes(&mut view);
    assert!(view.wait_until(|_, cx| list.read(cx).count() == 1));
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);
    view.press("enter");
    wait_page(&mut view, StashPage::Detail);
    wait_files(&mut view, 1);
    let comparison = list.read_with(&view.cx, |list, _| list.comparison().clone());
    let shown = |view: &ViewHarness| comparison.read_with(&view.cx, |workflow, _| workflow.document().unwrap().clone());
    let original = shown(&view);
    assert_eq!(original.document.additions, 1);
    view.click("toolbar:fullcontext");
    view.settle();
    let full = shown(&view);
    assert!(full.request.full_context);
    assert_eq!(full.request.commit, original.request.commit);
    assert!(full.document.source_count() > original.document.source_count());
    view.click("toolbar:whitespace");
    view.settle();
    let ignored = shown(&view);
    assert!(ignored.request.ignore_whitespace && ignored.request.full_context);
    assert_eq!(ignored.request.commit, original.request.commit);
    assert_eq!((ignored.document.additions, ignored.document.removals), (0, 0));
    assert_eq!(selected_path(&mut view).as_deref(), Some("src/notes.txt"));
}

// C#: `MovePaneFocus` visits the title, the sidebar and `ActiveComparison.Diff`, which is the stash's while a stash is open.
#[sgd_selfcheck_macros::view_test]
fn f6_reaches_the_stash_comparison_while_the_stash_pane_is_open(cx: &mut TestAppContext) {
    use crate::workspace::FocusPlace;
    let (_sandbox, _main, mut view) = open_with_stashes(cx, "stash_f6");
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);
    view.press("enter");
    wait_page(&mut view, StashPage::Detail);
    wait_files(&mut view, 2);
    let in_place = |view: &mut ViewHarness, place| {
        let workspace = view.workspace.clone();
        view.cx.update(|window, cx| workspace.read(cx).focus_in(place, window, cx))
    };
    assert!(in_place(&mut view, FocusPlace::Sidebar));
    view.press("f6");
    assert!(in_place(&mut view, FocusPlace::Comparison), "F6 reaches the stash's comparison");
    view.press("f6");
    assert!(in_place(&mut view, FocusPlace::Title));
    view.press("f6");
    assert!(in_place(&mut view, FocusPlace::Sidebar), "and round to the stash pane");
    view.press("shift-f6");
    view.press("shift-f6");
    assert!(in_place(&mut view, FocusPlace::Comparison), "Shift+F6 goes back the same way");
}

/// The header's buttons of the list and of an open stash, and its Apply, Delete and More, are tab stops in the order in
/// which they stand, before the list, each with a ring; Enter and Space press them.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_the_buttons_of_the_stash_pane(cx: &mut TestAppContext) {
    let (_sandbox, path, mut view) = open_with_stashes(cx, "stash_tab_buttons");
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);
    view.settle();
    // With nothing to stash "+" is disabled: Tab passes over it, and the list still follows the header.
    view.press("down shift-tab");
    assert_eq!(view.ringed(&["stash-back", "stash-changes"]), Some("stash-back"));
    view.press("tab");
    assert!(view.bounds("list:focus-ring").is_some(), "back in the list");
    view.click("stash-back");
    wait_page(&mut view, StashPage::None);
    std::fs::write(path.join("unsaved.txt"), "unsaved\n").expect("write a file");
    view.click("refresh");
    view.settle();
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);
    view.settle();
    let buttons = ["stash-back", "stash-changes"];
    // From the list, back: "+", then Back; and forward again to the list.
    view.press("shift-tab");
    assert_eq!(view.ringed(&buttons), Some("stash-changes"));
    view.press("shift-tab");
    assert_eq!(view.ringed(&buttons), Some("stash-back"));
    view.press("tab");
    assert_eq!(view.ringed(&buttons), Some("stash-changes"));
    view.press("tab");
    assert_eq!(view.ringed(&buttons), None);
    assert!(view.bounds("list:focus-ring").is_some(), "the list follows the header");

    view.press("up up");
    view.press("enter");
    wait_page(&mut view, StashPage::Detail);
    wait_files(&mut view, 2);
    view.settle();
    let buttons = ["stash-detail-back", "stash:apply", "stash:delete", "stash:more"];
    for wanted in buttons.iter().rev() {
        view.press("shift-tab");
        assert_eq!(view.ringed(&buttons), Some(*wanted), "backwards");
    }
    for wanted in &buttons[1..] {
        view.press("tab");
        assert_eq!(view.ringed(&buttons), Some(*wanted), "forwards");
    }
    // Enter on More opens its menu; Escape gives the focus back to the button.
    view.press("enter");
    assert!(!view.probes("menu:").is_empty(), "Enter opens the menu");
    view.press("escape");
    assert_eq!(view.ringed(&buttons), Some("stash:more"));
    view.press("tab");
    assert!(view.bounds("list:focus-ring").is_some(), "the files follow More");
    // Space on Back goes back to the list.
    view.press("shift-tab shift-tab shift-tab shift-tab");
    assert_eq!(view.ringed(&buttons), Some("stash-detail-back"));
    view.press("space");
    wait_page(&mut view, StashPage::List);
}

/// A copy that a discard from Staged made has a staged part. While something else is staged, Apply is refused, and the
/// status row says why and what to do; nothing changes.
#[sgd_selfcheck_macros::view_test]
fn apply_of_a_discarded_copy_beside_other_staged_changes_says_what_to_do(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stash_apply_beside_staged");
    let main = sandbox.repository("orchard", &[("a.txt", "one\n"), ("b.txt", "one\n")]);
    sandbox.write(&main, "a.txt", "two\n");
    sandbox.write(&main, "b.txt", "two\n");
    run(&main, &["add", "a.txt", "b.txt"]);
    let mut view = ViewHarness::open(cx, &main);
    view.click("staged:0");
    view.press("delete");
    view.settle();
    assert!(view.tab_to("Discard"), "no Discard button by keyboard");
    view.press("enter");
    view.settle();
    let after = run(&main, &["status", "--porcelain=v2"]);
    assert!(!after.contains("a.txt"), "{after}");

    let list = stashes(&mut view);
    assert!(view.wait_until(|_, cx| list.read(cx).count() == 1), "the copy was not listed");
    view.settle();
    view.click("stash-row");
    wait_page(&mut view, StashPage::List);
    view.click("stash:0");
    wait_page(&mut view, StashPage::Detail);
    wait_files(&mut view, 1);
    view.click("stash:apply");
    view.settle();
    let said = view.read(|workspace, cx| {
        workspace.shell().read(cx).operations().read(cx).error().map(|error| error.summary.clone())
    });
    assert_eq!(
        said.as_deref(),
        Some(
            "b.txt is staged, and the stash has staged changes of its own. Nothing was changed. Unstage or commit \
             b.txt, and try again."
        )
    );
    assert_eq!(run(&main, &["status", "--porcelain=v2"]), after);
    assert_eq!(list.read_with(&view.cx, |list, _| list.count()), 1);
}
