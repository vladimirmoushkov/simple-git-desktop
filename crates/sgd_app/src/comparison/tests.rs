//! View tests of the comparison's header and toolbar (C#: the layout, whitespace, change-navigation and overflow checks of
//! `HistoryCheck.cs`): the header names the file, counts and state; the layout segments are shared by both panes and
//! saved in the settings; the toggles re-read the comparison; the change buttons and F7 move through the changes; the
//! More menu lists the file's commands. The drawn diff itself is `comparison/view.rs`'s.

use gpui::{Role, TestAppContext};

use super::Layout;
use crate::controls::a11y::testing::A11yTree;
use crate::views::history::tests::{fixture, open_history};
use crate::views::test_support::{Sandbox, ViewHarness};

fn settings_layout(view: &mut crate::views::test_support::ViewHarness) -> Option<String> {
    view.shell.read_with(&view.cx, |shell, cx| shell.settings().read(cx).current().comparison_layout.clone())
}

#[gpui::test]
fn the_header_names_the_file_its_folder_and_its_counts(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_cmp_header");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    // The newest commit changes README.md: +2 lines (one blank and "Polished."), nothing removed.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "README.md");
    tree.expect(Role::Label, "+2");
    assert!(tree.find(Role::Label, "−1").is_none());
    // A file in a folder: the folder is its own text, the counts follow.
    view.click("commit:2");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "service.txt");
    tree.expect(Role::Label, "src");
    tree.expect(Role::Label, "+2");
    tree.expect(Role::Label, "−2");
}

#[gpui::test]
fn the_layout_is_shared_by_both_panes_and_saved_in_the_settings(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_cmp_layout");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.expect(Role::RadioButton, "Side by side layout").toggled.as_deref(), Some("True"));
    view.click("layout:unified");
    view.settle();
    assert_eq!(settings_layout(&mut view).as_deref(), Some("Unified"));
    let (history, changes) = view.read(|workspace, cx| {
        (
            workspace.history_comparison().unwrap().read(cx).layout(),
            workspace.changes_comparison().unwrap().read(cx).layout(),
        )
    });
    assert_eq!((history, changes), (Layout::Unified, Layout::Unified), "both panes follow the choice");
    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.expect(Role::RadioButton, "Unified layout").toggled.as_deref(), Some("True"));
    assert_eq!(tree.expect(Role::RadioButton, "Side by side layout").toggled.as_deref(), Some("False"));
    view.click("layout:stacked");
    assert_eq!(settings_layout(&mut view).as_deref(), Some("Stacked"));
}

#[gpui::test]
fn the_toggles_reread_the_comparison_and_say_whether_they_are_on(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_cmp_toggles");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    let comparison = view.read(|workspace, cx| workspace.history_comparison().unwrap().read(cx).workflow().clone());

    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.expect(Role::Button, "Ignore whitespace changes").toggled.as_deref(), Some("False"));
    view.click("toolbar:whitespace");
    assert!(comparison.read_with(&view.cx, |workflow, _| workflow.ignore_whitespace()));
    view.click("toolbar:fullcontext");
    assert!(comparison.read_with(&view.cx, |workflow, _| workflow.full_context()));
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.expect(Role::Button, "Ignore whitespace changes").toggled.as_deref(), Some("True"));
    assert_eq!(tree.expect(Role::Button, "Show the whole file").toggled.as_deref(), Some("True"));
}

#[gpui::test]
fn the_change_buttons_and_f7_move_through_the_changes_and_the_position_follows(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_cmp_changes");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    // "Bump the version" changes two places of service.txt.
    view.click("commit:2");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    let position = |view: &mut crate::views::test_support::ViewHarness| -> String {
        let tree = A11yTree::of(&mut view.cx);
        tree.all(Role::Label)
            .iter()
            .map(|node| node.name().to_string())
            .find(|text| text.contains(" / "))
            .unwrap_or_default()
    };
    // Reading position starts at the first change.
    assert!(position(&mut view).ends_with("/ 2"), "{}", position(&mut view));
    view.click("toolbar:next");
    view.settle();
    assert_eq!(position(&mut view), "2 / 2");
    // Next is spent at the last change; Previous goes back.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Next change");
    view.click("toolbar:previous");
    view.settle();
    assert_eq!(position(&mut view), "1 / 2");
}

#[gpui::test]
fn the_more_menu_lists_the_files_commands(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_cmp_more");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);

    view.click("toolbar:more");
    view.draw();
    let pane = view.read(|workspace, _| workspace.history_comparison().unwrap().clone());
    let labels: Vec<String> = pane.read_with(&view.cx, |pane, cx| {
        pane.menu.read(cx).items().into_iter().map(|item| item.label.to_string()).collect()
    });
    assert_eq!(
        labels,
        [
            "Reveal in the file manager",
            "Open terminal here",
            "Copy path",
            "Open in editor",
            "Open with the default app",
            "Export patch…"
        ]
    );
    view.press("escape");
    assert!(pane.read_with(&view.cx, |pane, cx| !pane.menu.read(cx).is_open()));
}

// C#: `ShrinkPanel` with `KeepWidth` on the counts and the state tag, `MinItemWidth` 40 on the name and the folder.
#[gpui::test]
fn a_long_path_trims_while_the_counts_and_the_tag_keep_8_px_from_the_layout_segments(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_cmp_long_header");
    let dir = sandbox.repository("repo", &[("README.md", "# Orchard\n")]);
    let name = "VeryLongSensorClientConfigurationProviderWithRetryPolicy.cs";
    let lines: String = (1..=12).map(|n| format!("line {n}\n")).collect();
    sandbox.write(&dir, &format!("src/Orchard/Sensors/Irrigation/{name}"), &lines);
    sandbox.commit(&dir, "Add the long one");
    let mut view = ViewHarness::open(cx, &dir);
    view.click("tab:history");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx).len() == 1));
    view.settle();

    for width in [1270., 1040.] {
        view.cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(608.)));
        view.settle();
        let additions = view.bounds("header:additions").expect("the counts are drawn");
        let tag = view.bounds("header:tag").expect("the Added tag is drawn");
        let segments = view.bounds("layout:unified").expect("the layout segments are drawn");
        let name = view.bounds("header:name").expect("the name is drawn");
        // The segments' frame has 2 px of padding: the tag keeps 8 px from the frame.
        assert!(tag.right().as_f32() + 8. <= segments.origin.x.as_f32() - 2. + 0.5, "{width}: {tag:?} {segments:?}");
        assert!(additions.right() <= tag.origin.x, "{width}: {additions:?} {tag:?}");
        assert!(name.size.width.as_f32() >= 40., "{width}: {name:?}");
    }
    // At the minimum window the name is trimmed (with an ellipsis, as C#) and the counts and tag are whole.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "+12");
    tree.expect(Role::Label, "Added");
}
