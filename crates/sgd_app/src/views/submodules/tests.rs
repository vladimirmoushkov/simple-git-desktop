//! View tests of the Submodules row, list and detail: the equivalents of C#'s `SubmoduleShots.Check` for what the views
//! draw and press (the Changes rows' stage buttons belong to the Changes lists, "changed inside" timing to the changes
//! area; the writes are tested against Git in `sgd_workspace`'s `submodule_workflow`). The fixture is that test's:
//! "platform" with four submodules cloned from local upstreams by `git submodule add`.

use std::path::{Path, PathBuf};

use gpui::{Entity, Role, TestAppContext};
use sgd_workspace::dialogs::{AnyDialog, ConfirmationDialog};
use sgd_workspace::workflow::SubmodulesWorkflow;

use sgd_workspace::commands::{CommandRegistry, submodule_commands};

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common::run};

struct Fixture {
    _sandbox: Sandbox,
    root: PathBuf,
}

fn commit(sandbox: &Sandbox, directory: &Path, file: &str, content: &str, message: &str) {
    sandbox.write(directory, file, content);
    sandbox.commit(directory, message);
}

/// libs/web three commits ahead on main (not pushed), libs/api with a modified and an untracked file, libs/infra at its
/// recorded commit, tools/lint not initialized. README.md is modified in the superproject.
fn fixture(name: &str) -> Fixture {
    let sandbox = Sandbox::new(name);
    let upstreams = sandbox.path(&["upstreams"]);
    for name in ["web", "api", "infra", "lint"] {
        let upstream = sandbox.init(&format!("upstreams/{name}"));
        commit(&sandbox, &upstream, "README.md", &format!("# {name}\n"), &format!("Start {name}"));
        commit(&sandbox, &upstream, "src/main.txt", &format!("{name}\n"), &format!("Add the {name} source"));
    }
    let root = sandbox.init("platform");
    commit(&sandbox, &root, "README.md", "# Platform\n", "Start the platform");
    for (name, path) in [("web", "libs/web"), ("api", "libs/api"), ("infra", "libs/infra"), ("lint", "tools/lint")] {
        let upstream = upstreams.join(name);
        run(&root, &["submodule", "add", "--quiet", &upstream.display().to_string(), path]);
    }
    run(&root, &["config", "--file", ".gitmodules", "submodule.libs/web.branch", "main"]);
    run(&root, &["add", "-A"]);
    run(&root, &["commit", "--quiet", "-m", "Add the submodules"]);
    run(&root, &["submodule", "deinit", "--quiet", "--", "tools/lint"]);
    let web = root.join("libs").join("web");
    let api = root.join("libs").join("api");
    for index in 1..=3 {
        commit(
            &sandbox,
            &web,
            &format!("src/new{index}.txt"),
            &format!("{index}\n"),
            &format!("New web commit {index}"),
        );
    }
    run(&root.join("libs").join("infra"), &["checkout", "--quiet", "--detach"]);
    std::fs::write(api.join("src").join("main.txt"), "edited inside\n").unwrap();
    std::fs::write(api.join("notes.txt"), "untracked inside\n").unwrap();
    std::fs::write(root.join("README.md"), "# Platform\n\nEdited.\n").unwrap();
    Fixture { _sandbox: sandbox, root }
}

fn list_of(view: &mut ViewHarness) -> Entity<SubmodulesWorkflow> {
    view.read(|workspace, cx| workspace.shell().read(cx).workspace().read(cx).submodule_list().clone())
}

fn open(cx: &mut TestAppContext, name: &str) -> (Fixture, ViewHarness, Entity<SubmodulesWorkflow>) {
    let fixture = fixture(name);
    let mut view = ViewHarness::open(cx, &fixture.root);
    let list = list_of(&mut view);
    assert!(view.wait_until(|_, cx| list.read(cx).count() == 4), "the submodules were not listed");
    // The changed-inside count arrives with the scan.
    assert!(
        view.wait_until(|workspace, cx| workspace.unstaged_paths(cx).iter().any(|path| path == "libs/api")),
        "the Changes rows did not arrive"
    );
    view.settle();
    (fixture, view, list)
}

fn open_list(view: &mut ViewHarness, list: &Entity<SubmodulesWorkflow>) {
    view.click("submodules-row");
    assert!(view.wait_until(|_, cx| list.read(cx).is_open()), "the list did not open");
    let counted = view.wait_until(|_, cx| list.read(cx).items().iter().any(|item| item.state_text == "moved +3"));
    if !counted {
        let rows = list.read_with(&view.cx, |list, _| {
            list.items().iter().map(|item| format!("{}: {:?}", item.path(), item.state_text)).collect::<Vec<_>>()
        });
        panic!("the distances were not counted: {rows:?}");
    }
    view.settle();
}

fn selected(view: &mut ViewHarness, list: &Entity<SubmodulesWorkflow>) -> Option<String> {
    list.read_with(&view.cx, |list, _| list.list_selection().map(|item| item.path().to_string()))
}

fn wait_detail(
    view: &mut ViewHarness,
    list: &Entity<SubmodulesWorkflow>,
    what: &str,
    ready: fn(&SubmodulesWorkflow) -> bool,
) {
    assert!(view.wait_until(|_, cx| ready(list.read(cx))), "{what} did not arrive");
    view.settle();
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names
}

fn paths(view: &mut ViewHarness, list: &Entity<SubmodulesWorkflow>) -> Vec<String> {
    list.read_with(&view.cx, |list, _| list.items().iter().map(|item| item.path().to_string()).collect())
}

// C#: the Submodules row of the Changes tab ("Submodules 4 · 1 not initialized").
#[sgd_selfcheck_macros::view_test]
fn the_submodules_row_counts_them_and_names_those_not_initialized(cx: &mut TestAppContext) {
    let (_fixture, mut view, list) = open(cx, "sm_row_view");
    list.read_with(&view.cx, |list, _| {
        assert_eq!(list.row_caption(), "1 not initialized");
        assert_eq!(list.row_tooltip(), "Show the 4 submodules of this checkout");
    });
    let row = view.bounds("submodules-row").expect("the Submodules row is drawn");
    assert!((row.size.height.as_f32() - 32.).abs() < 1.5, "{row:?}");
    assert!((row.size.width.as_f32() - 382.).abs() < 1., "{row:?}");
    // No stashes here: no stash row.
    assert!(view.bounds("stash-row").is_none());
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Submodules, 4, 1 not initialized");
}

// The list, its rows and their tags, the detail that follows the selection, and the keys.
#[sgd_selfcheck_macros::view_test]
fn the_list_shows_rows_by_attention_and_the_detail_follows_the_selection(cx: &mut TestAppContext) {
    let (fixture, mut view, list) = open(cx, "sm_list_view");
    open_list(&mut view, &list);

    // The Changes lists are replaced; four 46 px rows, those that need attention first.
    assert!(view.probes("unstaged:").is_empty());
    assert_eq!(paths(&mut view, &list), ["libs/api", "libs/web", "libs/infra", "tools/lint"]);
    assert_eq!(view.probes("submodule:"), ["submodule:0", "submodule:1", "submodule:2", "submodule:3"]);
    let row = view.bounds("submodule:0").unwrap();
    assert!((row.size.height.as_f32() - 46.).abs() < 0.5, "{row:?}");
    // Initialize is only on the row that is not initialized.
    assert_eq!(view.probes("submodule-initialize:"), ["submodule-initialize:3"]);
    // The first row is selected, and its detail replaces the comparison.
    assert_eq!(selected(&mut view, &list).as_deref(), Some("libs/api"));
    assert!(view.read(|workspace, cx| workspace.shows_submodule_detail(cx)));

    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Back to Changes");
    tree.expect(Role::Button, "Update all");
    tree.expect(Role::Button, "More submodule actions");
    tree.expect(Role::ListBox, "Submodules");
    let names: Vec<String> = tree.all(Role::ListBoxOption).iter().map(|node| node.name().to_string()).collect();
    assert!(names.contains(&"api in libs, 2 changed inside, on main".to_string()), "{names:?}");
    assert!(names.contains(&"web in libs, moved +3, on main".to_string()), "{names:?}");
    assert!(names.contains(&"infra in libs, up to date, detached".to_string()), "{names:?}");
    assert!(names.contains(&"lint in tools, not initialized".to_string()), "{names:?}");
    tree.expect(Role::Button, "Initialize");

    // api: changed only inside, so Open leads and nothing can be staged.
    wait_detail(&mut view, &list, "the api detail", |list| list.detail().has_from());
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Open api");
    assert!(tree.find(Role::Button, "Stage the new pointer").is_none());
    assert!(view.bounds("detail:open").is_some());

    // Down shows the next row's detail without opening anything: web, with its three commits.
    view.press("down");
    assert_eq!(selected(&mut view, &list).as_deref(), Some("libs/web"));
    let row = view.bounds("list:selected-row").expect("a submodule is highlighted");
    assert_eq!(view.bounds("list:focus-ring"), Some(row), "the keyboard frame of the submodule list");
    wait_detail(&mut view, &list, "the web commits", |list| {
        list.detail().has_commits() && list.detail().pull_latest_text == "Pull latest from main"
    });
    let recorded = run(&fixture.root, &["rev-parse", ":libs/web"]).trim().to_string();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Open web");
    tree.expect(Role::Button, "Pull latest from main");
    tree.expect(Role::Button, &format!("Check out the recorded {}", &recorded[..8]));
    tree.expect(Role::Button, "Stage the new pointer");
    tree.expect(Role::List, "Commits");
    assert_eq!(tree.all(Role::ListItem).len(), 3, "{}", tree.outline());
    assert_eq!(
        sorted(view.probes("detail:")),
        ["detail:check-out-recorded", "detail:open", "detail:pull-latest", "detail:stage-pointer"]
    );
    // The warning says the commits are on no remote branch.
    let warning = list.read_with(&view.cx, |list, _| list.detail().warning.clone());
    assert!(warning.contains("on no remote branch"), "{warning}");
    assert!(tree.find(Role::Label, &warning).is_some(), "{}", tree.outline());

    // Up and Esc: back to Changes.
    view.press("up");
    assert_eq!(selected(&mut view, &list).as_deref(), Some("libs/api"));
    view.press("escape");
    assert!(view.wait_until(|_, cx| !list.read(cx).is_open()));
    view.settle();
    assert!(view.bounds("submodules-row").is_some());
    assert!(!view.probes("unstaged:").is_empty());
}

// An uninitialized submodule: Initialize in its detail, in its row and with Enter.
#[sgd_selfcheck_macros::view_test]
fn initialize_works_from_the_detail_the_row_and_the_keyboard(cx: &mut TestAppContext) {
    let (fixture, mut view, list) = open(cx, "sm_initialize_view");
    open_list(&mut view, &list);
    let lint = fixture.root.join("tools").join("lint");

    // The row's link selects nothing else and initializes.
    view.click("submodule-initialize:3");
    assert!(
        view.wait_until(|_, cx| list.read(cx).items().iter().all(|item| item.is_initialized())),
        "Initialize did not clone the submodule"
    );
    view.settle();
    assert!(lint.join(".git").exists());
    assert!(view.probes("submodule-initialize:").is_empty(), "the link is gone once it is initialized");
    assert_eq!(list.read_with(&view.cx, |list, _| list.row_caption()), "");

    // Deinitialize it again and use the detail's button.
    run(&fixture.root, &["submodule", "deinit", "--quiet", "--force", "--", "tools/lint"]);
    view.press("f5");
    assert!(view.wait_until(|_, cx| list.read(cx).items().iter().any(|item| !item.is_initialized())));
    view.settle();
    let last = paths(&mut view, &list).len() - 1;
    // At the row's left, not on its Initialize link.
    let row = view.bounds(&format!("submodule:{last}")).unwrap();
    view.click_at(row.origin.x.as_f32() + 40., row.origin.y.as_f32() + 10.);
    assert_eq!(selected(&mut view, &list).as_deref(), Some("tools/lint"));
    wait_detail(&mut view, &list, "the Initialize button", |list| list.detail().show_initialize);
    view.click("detail:initialize");
    assert!(view.wait_until(|_, cx| list.read(cx).items().iter().all(|item| item.is_initialized())));
    view.settle();
    assert!(lint.join(".git").exists());

    // Enter on an uninitialized row initializes it too.
    run(&fixture.root, &["submodule", "deinit", "--quiet", "--force", "--", "tools/lint"]);
    view.press("f5");
    assert!(view.wait_until(|_, cx| list.read(cx).items().iter().any(|item| !item.is_initialized())));
    view.settle();
    assert_eq!(selected(&mut view, &list).as_deref(), Some("tools/lint"));
    view.press("enter");
    assert!(view.wait_until(|_, cx| list.read(cx).items().iter().all(|item| item.is_initialized())));
}

// "Update all" asks first (web would move); the menu holds Add, Initialize all, Sync URL and Remove.
#[sgd_selfcheck_macros::view_test]
fn update_all_asks_first_and_the_menu_lists_the_submodule_commands(cx: &mut TestAppContext) {
    let (_fixture, mut view, list) = open(cx, "sm_menu_view");
    open_list(&mut view, &list);
    view.click("submodules:update-all");
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).current().is_some()),
        "Update all did not ask"
    );
    let dialog: AnyDialog =
        view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).current().cloned()).unwrap();
    assert!(dialog.downcast::<ConfirmationDialog>().is_some());
    view.cx.update(|_, cx| dialog.cancel(cx));
    view.settle();

    view.click("submodules:more");
    // Add, Initialize all, a separator, Sync URL, Remove.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Menu, "More submodule actions");
    tree.expect(Role::MenuItem, "Add submodule…");
    tree.expect(Role::MenuItem, "Initialize all");
    assert!(
        tree.all(Role::MenuItem).iter().any(|item| item.name().starts_with("Sync the URL of ")),
        "{}",
        tree.outline()
    );
    assert!(tree.all(Role::MenuItem).iter().any(|item| item.name().starts_with("Remove ")), "{}", tree.outline());
    // Esc closes the menu, not the list.
    view.press("escape");
    assert!(A11yTree::of(&mut view.cx).find(Role::Menu, "More submodule actions").is_none());
    assert!(list.read_with(&view.cx, |list, _| list.is_open()));

    // Initialize all, from the menu (a moment after it closed: see the stash test).
    std::thread::sleep(std::time::Duration::from_millis(200));
    view.click("submodules:more");
    // The menu opens with its first enabled item (Add submodule…) highlighted, as C#'s MenuFlyout does: one Down
    // reaches Initialize all.
    view.press("down");
    view.press("enter");
    assert!(view.wait_until(|_, cx| list.read(cx).items().iter().all(|item| item.is_initialized())));
}

// A submodule's row in Changes: its detail replaces the comparison and Stage the new pointer is the primary action.
#[sgd_selfcheck_macros::view_test]
fn a_moved_submodule_in_changes_shows_its_commits_and_stages_the_new_pointer(cx: &mut TestAppContext) {
    let (fixture, mut view, list) = open(cx, "sm_changes_view");
    let index = view
        .read(|workspace, cx| workspace.unstaged_paths(cx))
        .iter()
        .position(|path| path == "libs/web")
        .expect("the moved submodule is a Changes row");
    view.click(&format!("unstaged:{index}"));
    wait_detail(&mut view, &list, "the web commits", |list| list.detail().has_commits());
    assert!(view.read(|workspace, cx| workspace.shows_submodule_detail(cx)));
    assert_eq!(
        sorted(view.probes("detail:")),
        ["detail:check-out-recorded", "detail:open", "detail:pull-latest", "detail:stage-pointer"]
    );
    // The primary action comes first, left to right.
    let stage = view.bounds("detail:stage-pointer").unwrap();
    let open = view.bounds("detail:open").unwrap();
    assert!(stage.origin.x < open.origin.x);

    view.click("detail:stage-pointer");
    view.settle();
    let staged = run(&fixture.root, &["diff", "--cached", "--name-only"]);
    assert!(staged.lines().any(|line| line == "libs/web"), "{staged}");
}

/// What a screen reader reports as focused: its role and name (the active descendant when a list claims one).
fn focused(view: &mut ViewHarness) -> Option<(String, String)> {
    let tree = A11yTree::of(&mut view.cx);
    tree.focused().map(|node| (node.role.clone(), node.name().to_string()))
}

// C#: the Submodules row is a `Button`; `Sidebar.OnSubmodulesPageChanged` puts focus on the list when it opens and
// back on the row when it closes.
#[sgd_selfcheck_macros::view_test]
fn the_submodules_row_is_a_tab_stop_that_enter_presses_and_focus_follows_the_list(cx: &mut TestAppContext) {
    let (_fixture, mut view, list) = open(cx, "sm_row_keys");
    let mut reached = false;
    for _ in 0..8 {
        view.press("tab");
        if focused(&mut view).is_some_and(|(_, name)| name.starts_with("Submodules, 4")) {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab reaches the Submodules row: {:?}", focused(&mut view));
    view.press("enter");
    assert!(view.wait_until(|_, cx| list.read(cx).is_open()), "Enter opened the list");
    view.settle();
    let name = focused(&mut view).map(|(_, name)| name).unwrap_or_default();
    assert!(name.contains("libs/api") || name.contains("api"), "the highlighted submodule is focused: {name}");
    view.press("down");
    let moved = focused(&mut view).map(|(_, name)| name).unwrap_or_default();
    assert_ne!(moved, name, "Down moves the active descendant");
    view.press("escape");
    assert!(view.wait_until(|_, cx| !list.read(cx).is_open()), "Esc closed the list");
    view.settle();
    assert!(
        focused(&mut view).is_some_and(|(_, name)| name.starts_with("Submodules, 4")),
        "focus returned to the row: {:?}",
        focused(&mut view)
    );
}

// C#: `MovePaneFocus` takes `SubmoduleDetail.FocusTarget` (its first action, the primary one first) in the comparison's place.
#[sgd_selfcheck_macros::view_test]
fn f6_reaches_a_submodules_detail_on_its_primary_action(cx: &mut TestAppContext) {
    use crate::workspace::FocusPlace;
    let (_fixture, mut view, list) = open(cx, "sm_f6");
    open_list(&mut view, &list);
    // libs/api is first and highlighted: its detail shows in the comparison column.
    assert!(view.read(|workspace, cx| workspace.shows_submodule_detail(cx)));
    view.press("f6");
    let workspace = view.workspace.clone();
    assert!(view.cx.update(|window, cx| workspace.read(cx).focus_in(FocusPlace::Comparison, window, cx)));
    let (role, name) = focused(&mut view).expect("something in the detail has focus");
    assert_eq!(role, "Button", "F6 lands on an action of the detail ({name})");
    view.press("f6");
    assert!(view.cx.update(|window, cx| workspace.read(cx).focus_in(FocusPlace::Title, window, cx)));
}

#[sgd_selfcheck_macros::view_test]
fn the_detail_body_shows_a_ring_when_tab_reaches_it(cx: &mut TestAppContext) {
    let (_fixture, mut view, list) = open(cx, "sm_body_ring");
    open_list(&mut view, &list);
    assert_eq!(view.bounds("submodule-body-ring"), None);
    let seen = (0..8).any(|_| {
        view.press("tab");
        view.bounds("submodule-body-ring").is_some()
    });
    assert!(seen, "Tab reached the body without a ring");
}

/// Back, Update all and More of the Submodules list are tab stops before the list, each with a ring.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_the_header_buttons_of_the_submodules_list(cx: &mut TestAppContext) {
    let (_fixture, mut view, list) = open(cx, "submodules_tab_buttons");
    open_list(&mut view, &list);
    let buttons = ["submodules-back", "submodules:update-all", "submodules:more"];
    for wanted in buttons.iter().rev() {
        view.press("shift-tab");
        assert_eq!(view.ringed(&buttons), Some(*wanted), "backwards");
    }
    for wanted in &buttons[1..] {
        view.press("tab");
        assert_eq!(view.ringed(&buttons), Some(*wanted), "forwards");
    }
    view.press("enter");
    assert!(!view.probes("menu:").is_empty(), "Enter opens the menu");
    view.press("escape");
    view.press("tab");
    assert_eq!(view.ringed(&buttons), None);
    assert!(view.bounds("list:focus-ring").is_some(), "the list follows the header");
    view.press("shift-tab shift-tab shift-tab");
    assert_eq!(view.ringed(&buttons), Some("submodules-back"));
    view.press("enter");
    assert!(view.wait_until(|_, cx| !list.read(cx).is_open()), "Enter on Back closes the list");
}

// The count of what is lost is read behind the question: the question shows it.
#[sgd_selfcheck_macros::view_test]
fn remove_shows_how_many_changed_files_go_with_the_submodule(cx: &mut TestAppContext) {
    let (_fixture, mut view, list) = open(cx, "sm_remove_drawn");
    open_list(&mut view, &list);
    let api = paths(&mut view, &list).iter().position(|path| path == "libs/api").unwrap();
    let row = view.bounds(&format!("submodule:{api}")).unwrap();
    view.click_at(row.origin.x.as_f32() + 40., row.origin.y.as_f32() + 10.);
    assert_eq!(selected(&mut view, &list).as_deref(), Some("libs/api"));
    let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    view.cx.update(|window, cx| assert!(CommandRegistry::execute(&commands, submodule_commands::REMOVE, window, cx)));
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    assert!(view.wait_until(|_, cx| dialogs.read(cx).is_open()), "Remove did not ask");
    let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    let ready = dialog.clone();
    assert!(view.wait_until(|_, cx| ready.can_accept(cx)), "nothing was counted");
    view.settle();
    let message =
        dialog.downcast::<ConfirmationDialog>().unwrap().read_with(&view.cx, |dialog, _| dialog.message.to_string());
    assert!(message.contains("2 changed files inside"), "{message}");
    let shown = A11yTree::of(&mut view.cx).outline();
    assert!(shown.contains(&message), "{shown}");
}
