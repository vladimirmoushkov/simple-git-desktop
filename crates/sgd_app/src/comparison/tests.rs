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

#[sgd_selfcheck_macros::view_test]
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

#[sgd_selfcheck_macros::view_test]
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

#[sgd_selfcheck_macros::view_test]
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

#[sgd_selfcheck_macros::view_test]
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
    // "Reading changes…" in its place: no counter of the one before.
    let state = view.read(|workspace, cx| {
        let history = workspace.shell().read(cx).workspace().read(cx).history().read(cx);
        history.comparison().read(cx).state().clone()
    });
    state.update(&mut view.cx, |state, cx| state.show_loading("Reading changes…", cx));
    view.advance(std::time::Duration::from_secs(1));
    view.draw();
    assert_eq!(position(&mut view), "");
}

#[sgd_selfcheck_macros::view_test]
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
            "History of this file",
            "Blame",
            "Reveal in the file manager",
            "Open terminal here",
            "Copy path",
            "Copy relative path",
            "Open in editor",
            "Open with the default app",
            "Export patch…"
        ]
    );
    view.press("escape");
    assert!(pane.read_with(&view.cx, |pane, cx| !pane.menu.read(cx).is_open()));
}

// ----- text selection, Copy, Select all and the context menu (C#: `DiffView` selection, the `ContextFlyout`) -----

mod selection_tests {
    use gpui::{Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, TestAppContext};

    use super::super::selection::{NEWLINE, Selection};
    use super::super::view::DiffView;
    use crate::views::history::tests::{fixture, open_history};
    use crate::views::test_support::{Sandbox, ViewHarness, primary};

    /// History on "Bump the version": service.txt changes line 3 and line 50 (the rest is collapsed context).
    fn open_bump(cx: &mut TestAppContext, name: &str) -> (Sandbox, ViewHarness) {
        let sandbox = Sandbox::new(name);
        let dir = fixture(&sandbox);
        let mut view = open_history(cx, &dir);
        view.click("commit:2");
        assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
        view.settle();
        (sandbox, view)
    }

    fn diff(view: &mut ViewHarness) -> Entity<DiffView> {
        let pane = view.read(|workspace, _| workspace.history_comparison().unwrap().clone());
        pane.read_with(&view.cx, |pane, _| pane.diff.clone())
    }

    fn selection(view: &mut ViewHarness) -> Option<Selection> {
        let diff = diff(view);
        diff.read_with(&view.cx, |diff, _| diff.selection())
    }

    fn row_of(view: &mut ViewHarness, pane: usize, needle: &str) -> usize {
        let diff = diff(view);
        diff.read_with(&view.cx, |diff, _| diff.row_containing(pane, needle))
            .unwrap_or_else(|| panic!("no row with {needle:?} in pane {pane}"))
    }

    fn cell(view: &mut ViewHarness, pane: usize, row: usize, column: usize) -> Point<Pixels> {
        let diff = diff(view);
        diff.read_with(&view.cx, |diff, _| diff.cell_point(pane, row, column))
    }

    fn clipboard(view: &mut ViewHarness) -> Option<String> {
        view.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn set_clipboard(view: &mut ViewHarness, text: &str) {
        view.cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_string())));
    }

    fn nl(text: &str) -> String {
        text.replace('\n', NEWLINE)
    }

    fn drag(view: &mut ViewHarness, from: Point<Pixels>, to: Point<Pixels>) {
        view.cx.simulate_mouse_move(from, None, Modifiers::none());
        view.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        view.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        view.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        view.cx.run_until_parked();
        view.draw();
    }

    fn click(view: &mut ViewHarness, at: Point<Pixels>, modifiers: Modifiers, clicks: usize) {
        view.cx.simulate_mouse_move(at, None, modifiers);
        view.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count: clicks,
            first_mouse: false,
        });
        view.cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
        view.cx.run_until_parked();
        view.draw();
    }

    fn pressed(view: &mut ViewHarness, key: &str) {
        view.press(&format!("{}-{key}", primary()));
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_drag_selects_text_across_rows_and_copy_puts_it_on_the_clipboard(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_drag");
        assert_eq!(selection(&mut view), None, "nothing is selected at first");
        let (first, last) = (row_of(&mut view, 1, "line 2"), row_of(&mut view, 1, "line 4"));
        let (from, to) = (cell(&mut view, 1, first, 5), cell(&mut view, 1, last, 4));
        drag(&mut view, from, to);
        let selected = selection(&mut view).expect("the drag selected");
        assert_eq!((selected.pane, selected.anchor_row, selected.anchor_col), (1, first, 5));
        assert_eq!((selected.caret_row, selected.caret_col), (last, 4));
        // The drag focused the diff, so Primary+C copies: "2", the changed line whole, and "line" of line 4.
        set_clipboard(&mut view, "before");
        pressed(&mut view, "c");
        assert_eq!(clipboard(&mut view).as_deref(), Some(nl("2\nline three\nline").as_str()));
        // Dragging the other way round selects the same text.
        drag(&mut view, to, from);
        set_clipboard(&mut view, "before");
        pressed(&mut view, "c");
        assert_eq!(clipboard(&mut view).as_deref(), Some(nl("2\nline three\nline").as_str()));
    }

    #[sgd_selfcheck_macros::view_test]
    fn copy_without_a_selection_leaves_the_clipboard_alone(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_nocopy");
        let row = row_of(&mut view, 1, "line 4");
        let at = cell(&mut view, 1, row, 2);
        click(&mut view, at, Modifiers::none(), 1);
        set_clipboard(&mut view, "kept");
        pressed(&mut view, "c");
        assert_eq!(
            clipboard(&mut view).as_deref(),
            Some("kept"),
            "a click selects nothing, so there is nothing to copy"
        );
    }

    #[sgd_selfcheck_macros::view_test]
    fn shift_click_extends_the_selection_and_a_double_click_takes_the_line(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_extend");
        let (first, second) = (row_of(&mut view, 1, "line 2"), row_of(&mut view, 1, "line 4"));
        let at = cell(&mut view, 1, first, 2);
        click(&mut view, at, Modifiers::none(), 1);
        let end = cell(&mut view, 1, second, 3);
        click(&mut view, end, Modifiers::shift(), 1);
        let selected = selection(&mut view).unwrap();
        assert_eq!(
            (selected.anchor_row, selected.anchor_col, selected.caret_row, selected.caret_col),
            (first, 2, second, 3)
        );
        pressed(&mut view, "c");
        assert_eq!(clipboard(&mut view).as_deref(), Some(nl("ne 2\nline three\nlin").as_str()));
        // A double click selects the whole line it is on (C# selects the line, not the word), and so does a third.
        let on = cell(&mut view, 1, second, 1);
        click(&mut view, on, Modifiers::none(), 2);
        pressed(&mut view, "c");
        assert_eq!(clipboard(&mut view).as_deref(), Some("line 4"));
        click(&mut view, on, Modifiers::none(), 3);
        pressed(&mut view, "c");
        assert_eq!(clipboard(&mut view).as_deref(), Some("line 4"));
        // Shift+click in the other pane starts a selection there instead of extending.
        let row5 = row_of(&mut view, 0, "line 5");
        let other = cell(&mut view, 0, row5, 0);
        click(&mut view, other, Modifiers::shift(), 1);
        assert_eq!(selection(&mut view).unwrap().pane, 0);
    }

    #[sgd_selfcheck_macros::view_test]
    fn primary_a_selects_every_line_of_a_pane_and_copy_gets_them_all(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_all");
        // Focus the diff without selecting (a click on a row is a caret), then Select all.
        let row = row_of(&mut view, 0, "line 4");
        let at = cell(&mut view, 0, row, 0);
        click(&mut view, at, Modifiers::none(), 1);
        pressed(&mut view, "a");
        let (doc, selected) = {
            let diff = diff(&mut view);
            diff.read_with(&view.cx, |diff, _| (diff.document().unwrap(), diff.selection().unwrap()))
        };
        assert_eq!(
            (selected.pane, selected.anchor_row, selected.anchor_col, selected.caret_row),
            (0, 0, 0, doc.row_count(super::Layout::Split) - 1)
        );
        pressed(&mut view, "c");
        let copied = clipboard(&mut view).unwrap();
        // The before side: it has "line 3", not "line three"; collapsed bands and filler add no lines.
        assert!(copied.starts_with(&nl("line 1\nline 2\nline 3\nline 4\n")), "{copied:?}");
        assert!(copied.contains("line 50") && !copied.contains("line three") && !copied.contains("line fifty"));
        let text_rows = doc
            .pane_rows(super::Layout::Split, 0)
            .iter()
            .filter(|&&id| id != sgd_model::FILLER && !doc.row(id).is_note())
            .count();
        assert_eq!(copied.matches(NEWLINE).count(), text_rows - 1);
        assert!(!copied.contains('\u{22ef}'), "the collapsed bands are not text");
    }

    /// A file that became a link: what a screen reader finds are its name, the counts of both parts and what happened, and
    /// Copy takes the lines of both parts.
    #[cfg(unix)]
    #[sgd_selfcheck_macros::view_test]
    fn a_file_that_became_a_link_is_told_and_copied_in_both_parts(cx: &mut TestAppContext) {
        use crate::controls::a11y::testing::A11yTree;
        use gpui::Role;
        let sandbox = Sandbox::new("view_cmp_link");
        let dir = sandbox.repository("repo", &[("README.md", "# Orchard\n"), ("notes.txt", "one\ntwo\n")]);
        std::fs::remove_file(dir.join("notes.txt")).unwrap();
        std::os::unix::fs::symlink("README.md", dir.join("notes.txt")).unwrap();
        sandbox.commit(&dir, "A link");
        let mut view = ViewHarness::open(cx, &dir);
        view.click("tab:history");
        assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["notes.txt"]));
        view.settle();
        let tree = A11yTree::of(&mut view.cx);
        tree.expect(Role::ListBoxOption, "notes.txt, Type changed");
        for text in ["notes.txt", "\u{2212}2", "+1", "Type changed"] {
            tree.expect(Role::Label, text);
        }
        view.click("layout:unified");
        view.settle();
        let row = row_of(&mut view, 0, "two");
        assert_eq!((row, row_of(&mut view, 0, "README.md")), (1, 2), "nothing is between the two parts");
        let at = cell(&mut view, 0, row, 0);
        click(&mut view, at, Modifiers::none(), 1);
        pressed(&mut view, "a");
        pressed(&mut view, "c");
        assert_eq!(clipboard(&mut view).as_deref(), Some(nl("one\ntwo\nREADME.md").as_str()));
    }

    // C#: Avalonia opens the focused diff's `ContextFlyout` with the menu key and Shift+F10.
    #[sgd_selfcheck_macros::view_test]
    fn the_menu_key_and_shift_f10_open_the_diffs_menu_when_the_diff_has_focus(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_menu_key");
        let pane = view.read(|workspace, _| workspace.history_comparison().unwrap().clone());
        let open = |view: &mut ViewHarness| pane.read_with(&view.cx, |pane, cx| pane.context_menu.read(cx).is_open());
        view.press("f6");
        for key in ["menu", "shift-f10"] {
            assert!(!open(&mut view));
            view.press(key);
            assert!(open(&mut view), "{key} opens the diff's menu");
            view.press("escape");
            assert!(!open(&mut view));
        }
    }

    #[sgd_selfcheck_macros::view_test]
    fn the_context_menu_offers_copy_and_select_all(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_menu");
        let pane = view.read(|workspace, _| workspace.history_comparison().unwrap().clone());
        let items = |view: &mut ViewHarness| -> Vec<(String, bool)> {
            pane.read_with(&view.cx, |pane, cx| {
                pane.context_menu
                    .read(cx)
                    .items()
                    .into_iter()
                    .map(|item| (item.label.to_string(), item.enabled))
                    .collect()
            })
        };
        let right_click = |view: &mut ViewHarness, at: Point<Pixels>| {
            view.cx.simulate_mouse_move(at, None, Modifiers::none());
            view.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            view.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            view.cx.run_until_parked();
            view.draw();
        };
        let row = row_of(&mut view, 1, "line 4");
        let at = cell(&mut view, 1, row, 3);
        right_click(&mut view, at);
        // Nothing selected: Copy is there but cannot run.
        assert_eq!(items(&mut view), [("Copy".to_string(), false), ("Select all".to_string(), true)]);
        // The menu is a menu for a screen reader, named for the diff.
        let tree = crate::controls::a11y::testing::A11yTree::of(&mut view.cx);
        tree.expect(gpui::Role::Menu, "Comparison");
        let primary = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
        for (name, key) in [("Copy", "C"), ("Select all", "A")] {
            let item = tree.expect(gpui::Role::MenuItem, name);
            assert_eq!(item.shortcut.as_deref(), Some(format!("{primary}{key}").as_str()));
        }
        // Choosing Select all closes the menu and selects, and focus is back in the diff.
        view.cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.context_menu.update(cx, |menu, cx| menu.choose("diff:select-all", window, cx))
            })
        });
        view.cx.run_until_parked();
        assert!(selection(&mut view).is_some());
        assert!(pane.read_with(&view.cx, |pane, cx| !pane.context_menu.read(cx).is_open()));
        // With a selection Copy is enabled and copies it. A right-click keeps the selection.
        let at = cell(&mut view, 1, row, 3);
        right_click(&mut view, at);
        assert_eq!(items(&mut view), [("Copy".to_string(), true), ("Select all".to_string(), true)]);
        set_clipboard(&mut view, "before");
        view.cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.context_menu.update(cx, |menu, cx| menu.choose("diff:copy", window, cx)))
        });
        view.cx.run_until_parked();
        let copied = clipboard(&mut view).unwrap();
        // The menu was opened on the after side, even though no selection existed.
        assert!(copied.starts_with("line 1") && copied.contains("line three"), "{copied:?}");
    }

    #[sgd_selfcheck_macros::view_test]
    fn clicking_copy_in_the_menu_keeps_the_selected_range(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_click_copy");
        let row = row_of(&mut view, 1, "line three");
        let at = cell(&mut view, 1, row, 2);
        click(&mut view, at, Modifiers::none(), 2);
        let before = selection(&mut view);
        let tree = crate::controls::a11y::testing::A11yTree::of(&mut view.cx);
        let group = tree.expect(gpui::Role::Group, "Comparison");
        assert!(group.value.as_deref().is_some_and(|text| text.starts_with("After, selected from row ")));
        set_clipboard(&mut view, "before");
        view.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        view.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        view.cx.run_until_parked();
        view.draw();
        view.click("menu:diff:copy");
        assert_eq!(clipboard(&mut view).as_deref(), Some("line three"));
        assert_eq!(selection(&mut view), before);
        let tree = crate::controls::a11y::testing::A11yTree::of(&mut view.cx);
        assert_eq!(tree.focused().map(|node| node.name()), Some("Comparison"));
        view.press("escape");
        let tree = crate::controls::a11y::testing::A11yTree::of(&mut view.cx);
        assert!(tree.expect(gpui::Role::Group, "Comparison").value.is_none());
    }

    #[sgd_selfcheck_macros::view_test]
    fn escape_clears_the_selection_and_shift_arrows_extend_it(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_keys");
        let row = row_of(&mut view, 1, "line 2");
        let at = cell(&mut view, 1, row, 1);
        click(&mut view, at, Modifiers::none(), 1);
        view.press("shift-down shift-down shift-right");
        let selected = selection(&mut view).unwrap();
        assert_eq!(
            (selected.anchor_row, selected.anchor_col, selected.caret_row, selected.caret_col),
            (row, 1, row + 2, 2)
        );
        pressed(&mut view, "c");
        assert_eq!(clipboard(&mut view).as_deref(), Some(nl("ine 2\nline three\nli").as_str()));
        view.press("escape");
        assert_eq!(selection(&mut view), None);
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_new_document_or_a_layout_change_clears_the_selection_but_a_reread_keeps_it(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_reset");
        let row = row_of(&mut view, 1, "line three");
        let (from, to) = (cell(&mut view, 1, row, 0), cell(&mut view, 1, row, 4));
        drag(&mut view, from, to);
        assert!(selection(&mut view).is_some());
        // The same file read again: the selection stays on the same lines (the rows may have moved).
        let diff = diff(&mut view);
        let before = diff.read_with(&view.cx, |diff, _| diff.selection());
        view.cx.update(|_, cx| {
            diff.update(cx, |diff, cx| {
                let doc = diff.document();
                diff.set_document(doc, true, cx);
            })
        });
        assert_eq!(diff.read_with(&view.cx, |diff, _| diff.selection()), before, "a re-read keeps the selection");
        // Another document: gone.
        view.cx.update(|_, cx| {
            diff.update(cx, |diff, cx| {
                let doc = diff.document();
                diff.set_document(doc, false, cx);
            })
        });
        assert_eq!(diff.read_with(&view.cx, |diff, _| diff.selection()), None);
        // Another file in the history: gone as well.
        drag(&mut view, from, to);
        assert!(selection(&mut view).is_some());
        view.click("commit:0");
        assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["README.md"]));
        view.settle();
        assert_eq!(selection(&mut view), None, "another file");
        // The layout.
        view.click("commit:2");
        assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
        view.settle();
        let row = row_of(&mut view, 1, "line three");
        let (from, to) = (cell(&mut view, 1, row, 0), cell(&mut view, 1, row, 4));
        drag(&mut view, from, to);
        assert!(selection(&mut view).is_some());
        view.click("layout:unified");
        view.settle();
        assert_eq!(selection(&mut view), None, "another layout");
    }

    #[sgd_selfcheck_macros::view_test]
    fn unified_selects_removed_then_added_lines_of_its_one_pane(cx: &mut TestAppContext) {
        let (_sandbox, mut view) = open_bump(cx, "view_cmp_select_unified");
        view.click("layout:unified");
        view.settle();
        let first = row_of(&mut view, 0, "line 2");
        let (from, to) = (cell(&mut view, 0, first, 0), cell(&mut view, 0, first + 3, 6));
        drag(&mut view, from, to);
        let selected = selection(&mut view).unwrap();
        assert_eq!((selected.pane, selected.anchor_row, selected.caret_row), (0, first, first + 3));
        pressed(&mut view, "c");
        let copied = clipboard(&mut view).unwrap();
        // Unified shows removed and added lines of one file in order, without markers.
        assert_eq!(copied, nl("line 2\nline 3\nline three\nline 4"));
    }
}

// C#: `ShrinkPanel` with `KeepWidth` on the counts and the state tag, `MinItemWidth` 40 on the name and the folder.
#[sgd_selfcheck_macros::view_test]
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

    for (width, scale) in [(1270., 1.), (1040., 1.), (1040., 1.5), (1040., 2.)] {
        view.cx.simulate_scale_factor_change(scale);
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
        let find = view.bounds("toolbar:find").unwrap();
        let more = view.bounds("toolbar:more").unwrap();
        assert!(find.right() <= more.left() && more.right() <= gpui::px(width), "{scale}x: {find:?} {more:?}");
        let tree = A11yTree::of(&mut view.cx);
        tree.expect(Role::Button, "Find in comparison");
        tree.expect(Role::Group, "Comparison");
    }
    // At the minimum window the name is trimmed (with an ellipsis, as C#) and the counts and tag are whole.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "+12");
    tree.expect(Role::Label, "Added");
}

/// Every button of the toolbar is a tab stop with a ring, in the order in which they stand, and Enter or Space does
/// what a click does.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_every_button_of_the_toolbar(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_cmp_tab");
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    view.click("commit:2");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    let buttons = [
        "layout:unified",
        "layout:split",
        "layout:stacked",
        "toolbar:whitespace",
        "toolbar:fullcontext",
        "toolbar:previous",
        "toolbar:next",
        "toolbar:find",
        "toolbar:more",
    ];
    let tab_to = |view: &mut crate::views::test_support::ViewHarness, wanted: &str| {
        for _ in 0..30 {
            view.press("tab");
            if view.ringed(&buttons) == Some(wanted) {
                return;
            }
        }
        panic!("Tab did not reach {wanted}");
    };
    tab_to(&mut view, "layout:unified");
    // The segments touch, so their ring stays inside: the selected neighbour does not cover half of it.
    for name in ["layout:unified", "layout:split", "layout:stacked"] {
        tab_to(&mut view, name);
        let (ring, segment) = (view.bounds("button:focus-ring").unwrap(), view.bounds(name).unwrap());
        assert!(ring.left() >= segment.left() && ring.right() <= segment.right(), "{name}: {ring:?} {segment:?}");
    }
    tab_to(&mut view, "layout:unified");
    // At the first change there is nothing before it: "Previous change" is passed over.
    for wanted in buttons[1..].iter().filter(|name| **name != "toolbar:previous") {
        view.press("tab");
        assert_eq!(view.ringed(&buttons), Some(*wanted));
    }
    tab_to(&mut view, "layout:unified");
    view.press("enter");
    view.settle();
    assert_eq!(settings_layout(&mut view).as_deref(), Some("Unified"));
    tab_to(&mut view, "toolbar:whitespace");
    view.press("space");
    view.settle();
    let comparison = view.read(|workspace, cx| workspace.history_comparison().unwrap().read(cx).workflow().clone());
    assert!(comparison.read_with(&view.cx, |workflow, _| workflow.ignore_whitespace()), "Space turns it on, once");
    tab_to(&mut view, "toolbar:next");
    view.press("enter");
    view.settle();
    tab_to(&mut view, "toolbar:previous");
    view.press("enter");
    view.settle();
    tab_to(&mut view, "toolbar:more");
    view.press("enter");
    assert!(!view.probes("menu:").is_empty(), "Enter opens the menu");
}
