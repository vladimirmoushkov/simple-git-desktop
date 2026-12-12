//! Examples of view tests over `test_support::ViewHarness` (the real window on a disposable checkout). Each area's
//! own tests go next to it (`views/<area>/tests.rs`, `#[cfg(test)] mod tests;`), named after what the user sees.

use gpui::TestAppContext;
use sgd_workspace::commands::workspace_commands;

use super::test_support::{Sandbox, ViewHarness};

#[sgd_selfcheck_macros::view_test]
fn the_changes_list_shows_the_checkouts_changed_files_and_a_click_selects_one(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_changes_list");
    let checkout = sandbox.repository("repo", &[("src/app.txt", "one\n"), ("readme.md", "hello\n")]);
    sandbox.write(&checkout, "src/app.txt", "two\n");
    sandbox.write(&checkout, "notes.txt", "new\n");
    let mut view = ViewHarness::open(cx, &checkout);

    let mut paths = view.read(|workspace, cx| workspace.unstaged_paths(cx));
    paths.sort();
    assert_eq!(paths, ["notes.txt", "src/app.txt"]);
    // Both rows are drawn, under the tab strip.
    assert_eq!(view.probes("unstaged:"), ["unstaged:0", "unstaged:1"]);
    let tab = view.bounds("tab:changes").expect("the Changes tab is drawn");
    let row = view.bounds("unstaged:0").unwrap();
    assert!(row.origin.y > tab.origin.y + tab.size.height);
    assert!(view.probes("staged:").is_empty());

    // A click on the second row selects it.
    let second = view.read(|workspace, cx| workspace.unstaged_paths(cx))[1].clone();
    view.click("unstaged:1");
    assert_eq!(view.read(|workspace, cx| workspace.selection_key(cx)), Some(format!("Unstaged:{second}")));
}

#[sgd_selfcheck_macros::view_test]
fn f5_reads_the_checkout_again_and_the_list_shows_the_new_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_refresh");
    let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
    sandbox.write(&checkout, "a.txt", "two\n");
    let mut view = ViewHarness::open(cx, &checkout);
    assert_eq!(view.probes("unstaged:"), ["unstaged:0"]);

    // No watcher in the harness: only F5 sees the new file.
    sandbox.write(&checkout, "b.txt", "new\n");
    view.press("f5");
    assert!(view.wait_until(|workspace, cx| workspace.unstaged_paths(cx).len() == 2), "F5 did not read the new file");
    view.settle();
    assert_eq!(view.probes("unstaged:"), ["unstaged:0", "unstaged:1"]);

    // The refresh button runs the same command.
    sandbox.write(&checkout, "c.txt", "newer\n");
    view.click("refresh");
    assert!(view.wait_until(|workspace, cx| workspace.unstaged_paths(cx).len() == 3), "the button did not refresh");

    // And so does the command itself (what a menu item or a self-check runs).
    sandbox.write(&checkout, "d.txt", "newest\n");
    assert!(view.command(workspace_commands::REFRESH));
    assert!(view.wait_until(|workspace, cx| workspace.unstaged_paths(cx).len() == 4));
}
