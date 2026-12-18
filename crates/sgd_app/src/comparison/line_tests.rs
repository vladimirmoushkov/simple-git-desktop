//! View tests of line staging in the Changes comparison (new; the C# app has none). A number writes a single line.
//! Checkboxes, dragging and Shift+click make a selection that the header counts and applies. Space, Down, Enter
//! and Esc do the same from the keyboard; the hunk under the pointer offers Stage hunk; the context menu has the line
//! commands; and a screen reader hears each change. Every write is checked against the index Git keeps.

use std::path::{Path, PathBuf};

use gpui::{Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, Role, TestAppContext};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::workflow::{ChangeSection, LineStaging};

use super::ComparisonPane;
use super::view::DiffView;
use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common};

const FILE: &str = "src/service.txt";

/// A checkout where `src/service.txt` (60 lines) has two hunks: line 3 replaced, and line 50 replaced by two lines.
fn fixture(sandbox: &Sandbox) -> (PathBuf, String) {
    let base: String = (1..=60).map(|n| format!("line {n}\n")).collect();
    let checkout = sandbox.repository("repo", &[(FILE, base.as_str()), ("README.md", "Readme\n")]);
    let changed = base.replace("line 3\n", "line three\n").replace("line 50\n", "line fifty\nline fifty-one\n");
    sandbox.write(&checkout, FILE, &changed);
    (checkout, base)
}

fn open(cx: &mut TestAppContext, name: &str) -> (Sandbox, PathBuf, String, ViewHarness) {
    let sandbox = Sandbox::new(name);
    let (checkout, base) = fixture(&sandbox);
    let mut view = ViewHarness::open(cx, &checkout);
    wait_rows(&mut view);
    (sandbox, checkout, base, view)
}

fn wait_rows(view: &mut ViewHarness) {
    assert!(
        view.wait_until(|workspace, cx| workspace.changes_comparison().unwrap().read(cx).document_rows(cx).is_some()),
        "the comparison never showed rows"
    );
    view.settle();
}

fn pane(view: &mut ViewHarness) -> Entity<ComparisonPane> {
    view.read(|workspace, _| workspace.changes_comparison().unwrap().clone())
}

fn diff(view: &mut ViewHarness) -> Entity<DiffView> {
    let pane = pane(view);
    pane.read_with(&view.cx, |pane, _| pane.diff.clone())
}

fn lines(view: &mut ViewHarness) -> Entity<LineStaging> {
    view.shell.read_with(&view.cx, |shell, cx| shell.changes_actions().read(cx).lines().clone())
}

fn count(view: &mut ViewHarness) -> usize {
    let lines = lines(view);
    lines.read_with(&view.cx, |lines, _| lines.count())
}

fn picked(view: &mut ViewHarness, pane: usize, row: usize) -> Option<bool> {
    let (lines, diff) = (lines(view), diff(view));
    let layout = diff.read_with(&view.cx, |diff, _| diff.layout());
    lines.read_with(&view.cx, |lines, _| lines.line_picked(layout, pane, row))
}

fn row_of(view: &mut ViewHarness, pane: usize, needle: &str) -> usize {
    let diff = diff(view);
    diff.read_with(&view.cx, |diff, _| diff.row_containing(pane, needle))
        .unwrap_or_else(|| panic!("no row with {needle:?} in pane {pane}"))
}

fn gutter(view: &mut ViewHarness, pane: usize, row: usize) -> Point<Pixels> {
    let diff = diff(view);
    diff.read_with(&view.cx, |diff, _| diff.gutter_point(pane, row))
}

fn cell(view: &mut ViewHarness, pane: usize, row: usize, column: usize) -> Point<Pixels> {
    let diff = diff(view);
    diff.read_with(&view.cx, |diff, _| diff.cell_point(pane, row, column))
}

fn click(view: &mut ViewHarness, at: Point<Pixels>, modifiers: Modifiers) {
    view.cx.simulate_mouse_move(at, None, modifiers);
    view.cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers,
        click_count: 1,
        first_mouse: false,
    });
    view.cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
    view.cx.run_until_parked();
    view.draw();
}

fn drag(view: &mut ViewHarness, from: Point<Pixels>, to: Point<Pixels>) {
    view.cx.simulate_mouse_move(from, None, Modifiers::none());
    view.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    view.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    view.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    view.cx.run_until_parked();
    view.draw();
}

/// The write and the refresh after it are done and drawn.
fn wait_written(view: &mut ViewHarness) {
    view.settle();
    let shell = view.shell.clone();
    assert!(
        common::pump(&mut view.cx, move |cx| !shell.read_with(cx, |shell, cx| shell.operations().read(cx).is_busy()))
    );
    view.settle();
}

fn index(checkout: &Path) -> String {
    common::run(checkout, &["show", &format!(":{FILE}")])
}

fn lists(view: &mut ViewHarness) -> (Vec<String>, Vec<String>) {
    view.shell.read_with(&view.cx, |shell, cx| {
        let changes = shell.changes(cx).read(cx);
        let paths = |items: &[std::sync::Arc<sgd_workspace::workflow::FileItem>]| {
            items.iter().map(|item| item.path.clone()).collect::<Vec<_>>()
        };
        (paths(changes.unstaged()), paths(changes.staged()))
    })
}

/// The live region's text: what a screen reader hears after a change.
fn announcement(view: &mut ViewHarness) -> String {
    let tree = A11yTree::of(&mut view.cx);
    tree.all(Role::Label)
        .iter()
        .map(|node| node.name().to_string())
        .find(|text| text.contains("selected") && text.ends_with('.'))
        .unwrap_or_default()
}

fn number(view: &mut ViewHarness, pane: usize, row: usize) -> Point<Pixels> {
    let diff = diff(view);
    diff.read_with(&view.cx, |diff, _| diff.number_point(pane, row))
}

#[sgd_selfcheck_macros::view_test]
fn clicking_a_number_stages_only_that_line_without_the_pending_picks(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_line_number");
    let other = row_of(&mut view, 1, "line fifty");
    let check = gutter(&mut view, 1, other);
    click(&mut view, check, Modifiers::none());
    assert_eq!(count(&mut view), 1);
    let row = row_of(&mut view, 1, "line three");
    let at = number(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line 3\nline three\n"));
    let other = row_of(&mut view, 1, "line fifty");
    assert_eq!(picked(&mut view, 1, other), Some(true));
    assert_eq!(count(&mut view), 1);
}

#[sgd_selfcheck_macros::view_test]
fn clicking_a_staged_line_number_unstages_just_that_removal(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_number_unstage");
    let (checkout, base) = fixture(&sandbox);
    common::run(&checkout, &["add", FILE]);
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("staged:0");
    wait_rows(&mut view);
    view.click("layout:stacked");
    view.settle();
    let row = row_of(&mut view, 0, "line 3");
    let at = number(&mut view, 0, row);
    click(&mut view, at, Modifiers::none());
    wait_written(&mut view);
    let expected =
        base.replace("line 3\n", "line 3\nline three\n").replace("line 50\n", "line fifty\nline fifty-one\n");
    assert_eq!(index(&checkout), expected);
    assert_eq!(count(&mut view), 0);
}

#[sgd_selfcheck_macros::view_test]
fn unified_uses_only_the_number_column_with_a_line(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_number_unified");
    view.click("layout:unified");
    view.settle();
    let removed = row_of(&mut view, 0, "line 3");
    let added = row_of(&mut view, 0, "line three");
    let old = number(&mut view, 0, removed);
    let new = number(&mut view, 0, added);
    assert!(old.x < new.x);
    click(&mut view, Point { x: old.x, y: new.y }, Modifiers::none());
    wait_written(&mut view);
    assert_eq!(count(&mut view), 0);
    assert_eq!(index(&checkout), base);
    click(&mut view, new, Modifiers::none());
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line 3\nline three\n"));
}

#[sgd_selfcheck_macros::view_test]
fn dragging_or_shift_clicking_numbers_only_selects_lines(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_number_drag");
    let first = row_of(&mut view, 1, "line three");
    let last = row_of(&mut view, 1, "line fifty");
    let start = number(&mut view, 1, first);
    let end = number(&mut view, 1, last);
    drag(&mut view, start, end);
    wait_written(&mut view);
    assert_eq!(count(&mut view), 2);
    assert_eq!(index(&checkout), base);
    view.click("lines:clear");
    let at = gutter(&mut view, 1, first);
    click(&mut view, at, Modifiers::none());
    click(&mut view, end, Modifiers::shift());
    wait_written(&mut view);
    assert_eq!(count(&mut view), 2);
    assert_eq!(index(&checkout), base);
}

#[sgd_selfcheck_macros::view_test]
fn releasing_a_number_elsewhere_or_after_escape_never_writes(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_number_cancel");
    let row = row_of(&mut view, 1, "line three");
    let at = number(&mut view, 1, row);
    let text = cell(&mut view, 1, row, 0);
    for release in [text, at] {
        view.cx.simulate_mouse_move(at, None, Modifiers::none());
        view.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        if release == at {
            view.press("escape");
        }
        view.cx.simulate_mouse_up(release, MouseButton::Left, Modifiers::none());
        wait_written(&mut view);
        assert_eq!(count(&mut view), 0);
        assert_eq!(index(&checkout), base);
    }
}

#[sgd_selfcheck_macros::view_test]
fn the_line_menu_command_targets_the_change_where_it_opened(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_number_menu");
    let row = row_of(&mut view, 0, "line 3");
    let at = cell(&mut view, 0, row, 2);
    view.cx.simulate_mouse_move(at, None, Modifiers::none());
    view.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    view.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    view.draw();
    assert_eq!(index(&checkout), base);
    view.click(&format!("menu:{}", changes_commands::STAGE_LINE));
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", ""));
}

#[sgd_selfcheck_macros::view_test]
fn the_after_gutter_stages_only_the_new_line_of_a_replacement(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_lines_after");
    let row = row_of(&mut view, 1, "line three");
    let at = gutter(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    assert_eq!(count(&mut view), 1, "the removal on the other side stays unpicked");
    view.click("lines:apply");
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line 3\nline three\n"));
}

#[sgd_selfcheck_macros::view_test]
fn checking_a_line_picks_it_and_unchecking_it_clears_only_that_line(cx: &mut TestAppContext) {
    let (_sandbox, _checkout, _base, mut view) = open(cx, "view_lines_click");
    let row = row_of(&mut view, 1, "line three");
    let (left, right) = (gutter(&mut view, 0, row), gutter(&mut view, 1, row));
    click(&mut view, right, Modifiers::none());
    assert_eq!((picked(&mut view, 0, row), picked(&mut view, 1, row)), (Some(false), Some(true)));
    assert_eq!(announcement(&mut view), "Added line 3 selected. 1 line selected in all.");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Stage line 3, added");
    tree.expect(Role::Button, "Stage line 3, removed");
    assert_eq!(tree.expect(Role::CheckBox, "Added line 3").toggled.as_deref(), Some("True"));
    assert_eq!(tree.expect(Role::CheckBox, "Removed line 3").toggled.as_deref(), Some("False"));
    click(&mut view, left, Modifiers::none());
    assert_eq!(count(&mut view), 2);
    assert_eq!(announcement(&mut view), "Removed line 3 selected. 2 lines selected in all.");
    click(&mut view, right, Modifiers::none());
    assert_eq!((picked(&mut view, 0, row), picked(&mut view, 1, row)), (Some(true), Some(false)));
    click(&mut view, left, Modifiers::none());
    assert_eq!(announcement(&mut view), "Removed line 3 deselected. No lines selected.");
    // Context has nothing to pick; a press in the text is a text caret, as before.
    let context = row_of(&mut view, 0, "line 1");
    let at = gutter(&mut view, 0, context);
    click(&mut view, at, Modifiers::none());
    let at = cell(&mut view, 1, row, 2);
    click(&mut view, at, Modifiers::none());
    assert_eq!(count(&mut view), 0);
    let diff = diff(&mut view);
    assert!(diff.read_with(&view.cx, |diff, _| diff.selection().is_some_and(|s| s.is_empty())));
}

#[sgd_selfcheck_macros::view_test]
fn a_range_stays_in_the_starting_gutter_and_keeps_its_side_across_layouts(cx: &mut TestAppContext) {
    let (_sandbox, _checkout, _base, mut view) = open(cx, "view_lines_ranges");
    let first = row_of(&mut view, 1, "line three");
    let last = row_of(&mut view, 1, "line fifty");
    let left = gutter(&mut view, 0, first);
    let right = gutter(&mut view, 1, last);
    drag(&mut view, left, right);
    assert_eq!(count(&mut view), 2);
    for row in [first, last] {
        assert_eq!((picked(&mut view, 0, row), picked(&mut view, 1, row)), (Some(true), Some(false)));
    }
    view.click("layout:stacked");
    view.settle();
    assert_eq!(picked(&mut view, 0, first), Some(true));
    let after = gutter(&mut view, 1, first);
    let before = gutter(&mut view, 0, first);
    let diff = diff(&mut view);
    for (point, pane) in [(after, 1), (before, 0)] {
        view.cx.simulate_mouse_move(point, None, Modifiers::none());
        view.draw();
        assert_eq!(diff.read_with(&view.cx, |diff, _| diff.hovered_line()), Some((pane, first)));
    }
    view.click("lines:clear");
    click(&mut view, after, Modifiers::none());
    let last_before = gutter(&mut view, 0, last);
    click(&mut view, last_before, Modifiers::shift());
    assert_eq!(count(&mut view), 2);
    for row in [first, last] {
        assert_eq!((picked(&mut view, 0, row), picked(&mut view, 1, row)), (Some(false), Some(true)));
    }
    view.click("layout:unified");
    view.settle();
    let removed = row_of(&mut view, 0, "line 3");
    let added = row_of(&mut view, 0, "line three");
    assert_eq!(picked(&mut view, 0, removed), Some(false));
    assert_eq!(picked(&mut view, 0, added), Some(true));
}

#[sgd_selfcheck_macros::view_test]
fn filler_and_space_below_the_last_line_are_not_targets(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_lines_empty_gutter");
    let checkout = sandbox.repository("repo", &[(FILE, "one\n")]);
    sandbox.write(&checkout, FILE, "one\ntwo\n");
    let mut view = ViewHarness::open(cx, &checkout);
    wait_rows(&mut view);
    let row = row_of(&mut view, 1, "two");
    let left = gutter(&mut view, 0, row);
    let right = gutter(&mut view, 1, row);
    let below = Point { x: right.x, y: right.y + gpui::px(24.0) };
    for at in [left, below] {
        click(&mut view, at, Modifiers::none());
        assert_eq!(count(&mut view), 0);
        assert!(diff(&mut view).read_with(&view.cx, |diff, _| diff.hovered_line().is_none()));
    }
    click(&mut view, right, Modifiers::none());
    assert_eq!(count(&mut view), 1);
}

#[sgd_selfcheck_macros::view_test]
fn a_drag_along_the_gutter_picks_the_rows_it_passes_and_shift_click_picks_a_range(cx: &mut TestAppContext) {
    let (_sandbox, _checkout, _base, mut view) = open(cx, "view_lines_drag");
    // Unified: one line per row, so the drag covers the removed line and both added ones.
    view.click("layout:unified");
    view.settle();
    let (from, to) = (row_of(&mut view, 0, "line 50"), row_of(&mut view, 0, "line fifty-one"));
    assert_eq!(to, from + 2);
    let (start, end) = (gutter(&mut view, 0, from), gutter(&mut view, 0, to));
    drag(&mut view, start, end);
    assert_eq!(count(&mut view), 3);
    assert!(diff(&mut view).read_with(&view.cx, |diff, _| diff.selection().is_none()), "no text is selected");
    // Dragging back over them unpicks them (the press decided the state).
    drag(&mut view, end, start);
    assert_eq!(count(&mut view), 0);
    // A click, then Shift+click two rows further: the range between them is picked.
    let first = row_of(&mut view, 0, "line 3");
    let at = gutter(&mut view, 0, first);
    click(&mut view, at, Modifiers::none());
    assert_eq!(count(&mut view), 1);
    let last = row_of(&mut view, 0, "line three");
    let at = gutter(&mut view, 0, last);
    click(&mut view, at, Modifiers::shift());
    assert_eq!(count(&mut view), 2);
}

#[sgd_selfcheck_macros::view_test]
fn the_bar_counts_the_picked_lines_and_stage_stages_them(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_lines_bar");
    assert!(view.bounds("lines:apply").is_none(), "no bar while nothing is picked");
    let row = row_of(&mut view, 1, "line three");
    let at = gutter(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    assert!(view.bounds("lines:apply").is_some(), "the bar shows");
    let at = gutter(&mut view, 0, row);
    click(&mut view, at, Modifiers::none());
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Group, "Selected lines");
    tree.expect(Role::Label, "2 lines selected");
    let stage = tree.expect(Role::Button, "Stage selected lines");
    assert_eq!(stage.description.as_deref(), Some("Stage the lines selected in the comparison (Enter)"));
    tree.expect(Role::Button, "Clear line selection");

    view.click("lines:apply");
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line three\n"));
    // The file splits between the lists and stays selected where it was; its comparison shows what is left.
    assert_eq!(lists(&mut view), (vec![FILE.to_string()], vec![FILE.to_string()]));
    let selected = view.shell.read_with(&view.cx, |shell, cx| {
        let changes = shell.changes(cx).read(cx);
        (changes.selection().section(), changes.selected().map(|item| item.path.clone()))
    });
    assert_eq!(selected, (ChangeSection::Unstaged, Some(FILE.to_string())));
    wait_rows(&mut view);
    let diff = diff(&mut view);
    assert!(diff.read_with(&view.cx, |diff, _| diff.row_containing(1, "line three").is_none()));
    assert!(diff.read_with(&view.cx, |diff, _| diff.row_containing(1, "line fifty").is_some()));
    assert_eq!(count(&mut view), 0);
    assert!(view.bounds("lines:apply").is_none(), "the bar is gone");
}

#[sgd_selfcheck_macros::view_test]
fn space_picks_arrows_move_escape_clears_and_enter_stages(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_lines_keys");
    view.press("f6");
    let diff = diff(&mut view);
    // Space starts in the first gutter. Left and Right move the ring without changing the picks.
    view.press("space");
    let first = row_of(&mut view, 1, "line three");
    let cursor = |view: &ViewHarness| diff.read_with(&view.cx, |diff, _| diff.line_cursor());
    assert_eq!(cursor(&view), Some((0, first)));
    assert_eq!(count(&mut view), 1);
    view.press("right");
    assert_eq!(cursor(&view), Some((1, first)));
    assert_eq!(announcement(&mut view), "Added line 3, not selected.");
    view.press("space down");
    let second = row_of(&mut view, 1, "line fifty");
    assert_eq!(cursor(&view), Some((1, second)));
    view.press("space");
    assert_eq!(count(&mut view), 3);
    view.press("up left space");
    assert_eq!(cursor(&view), Some((0, first)));
    assert_eq!(count(&mut view), 2, "Space on a picked line unpicks only it");
    // Esc clears the lines and the keyboard's line.
    view.press("escape");
    assert_eq!(count(&mut view), 0);
    assert_eq!(diff.read_with(&view.cx, |diff, _| diff.line_cursor()), None);
    // Enter stages just the removed line.
    view.press("space enter");
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", ""));
}

#[sgd_selfcheck_macros::view_test]
fn the_hunk_under_the_pointer_offers_stage_hunk(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_lines_hunk");
    assert!(view.bounds("diff:hunk-action").is_none());
    let row = row_of(&mut view, 1, "line fifty-one");
    let at = cell(&mut view, 1, row, 3);
    view.cx.simulate_mouse_move(at, None, Modifiers::none());
    view.draw();
    let button = view.bounds("diff:hunk-action").expect("the hunk action shows");
    // At the top right of the hunk: on its first row, three rows above the change.
    let top_row = row_of(&mut view, 1, "line 47");
    let first = gutter(&mut view, 1, top_row);
    assert!((f32::from(button.center().y) - f32::from(first.y)).abs() < 2.0, "{button:?} vs {first:?}");
    let (end, track) = diff(&mut view).read_with(&view.cx, |diff, _| diff.code_and_scrollbar_edges());
    assert!(button.left() >= end && button.right() <= track, "the action is outside the code: {button:?}");
    let tree = A11yTree::of(&mut view.cx);
    let action = tree.expect(Role::Button, "Stage hunk");
    assert_eq!(action.description.as_deref(), Some("Stage every change of this hunk"));
    view.click("diff:hunk-action");
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 50\n", "line fifty\nline fifty-one\n"));
    // Moving away hides it.
    let away = gutter(&mut view, 0, 0);
    view.cx.simulate_mouse_move(Point { x: away.x, y: away.y - gpui::px(200.) }, None, Modifiers::none());
    view.draw();
    assert!(view.bounds("diff:hunk-action").is_none());
}

#[sgd_selfcheck_macros::view_test]
fn the_context_menu_offers_the_line_commands_for_the_hunk_it_was_opened_on(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open(cx, "view_lines_menu");
    let pane = pane(&mut view);
    let row = row_of(&mut view, 1, "line three");
    let at = cell(&mut view, 1, row, 2);
    view.cx.simulate_mouse_move(at, None, Modifiers::none());
    view.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    view.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    view.draw();
    let items: Vec<(String, bool)> = pane.read_with(&view.cx, |pane, cx| {
        pane.context_menu.read(cx).items().into_iter().map(|item| (item.label.to_string(), item.enabled)).collect()
    });
    assert_eq!(
        items,
        [
            ("Copy".to_string(), false),
            ("Select all".to_string(), true),
            ("Stage line".to_string(), true),
            ("Stage selected lines".to_string(), false),
            ("Stage hunk".to_string(), true),
            ("Clear line selection".to_string(), false),
        ]
    );
    // Move down the menu to the actual button. The row behind it belongs to a different hunk.
    view.click(&format!("menu:{}", changes_commands::STAGE_HUNK));
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line three\n"));
}

#[sgd_selfcheck_macros::view_test]
fn picked_lines_of_a_staged_file_are_unstaged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_lines_unstage");
    let (checkout, base) = fixture(&sandbox);
    common::run(&checkout, &["add", FILE]);
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("staged:0");
    wait_rows(&mut view);
    let row = row_of(&mut view, 1, "line fifty-one");
    let at = gutter(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Button, "Unstage selected lines");
    assert!(tree.find(Role::Button, "Stage selected lines").is_none());
    view.click("lines:apply");
    wait_written(&mut view);
    let expected = base.replace("line 3\n", "line three\n").replace("line 50\n", "line fifty\n");
    assert_eq!(index(&checkout), expected);
}

#[sgd_selfcheck_macros::view_test]
fn unstaging_a_removal_in_stacked_keeps_the_addition(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_lines_unstage_before");
    let (checkout, base) = fixture(&sandbox);
    common::run(&checkout, &["add", FILE]);
    let mut view = ViewHarness::open(cx, &checkout);
    view.click("staged:0");
    wait_rows(&mut view);
    view.click("layout:stacked");
    view.settle();
    let row = row_of(&mut view, 0, "line 3");
    let at = gutter(&mut view, 0, row);
    click(&mut view, at, Modifiers::none());
    assert_eq!(count(&mut view), 1);
    view.click("lines:apply");
    wait_written(&mut view);
    let expected =
        base.replace("line 3\n", "line 3\nline three\n").replace("line 50\n", "line fifty\nline fifty-one\n");
    assert_eq!(index(&checkout), expected);
}

#[sgd_selfcheck_macros::view_test]
fn staged_ticks_are_visible_in_both_lists_and_independent_of_pending_picks(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_staged_ticks");
    let checkout = sandbox.repository("orchard", &[(FILE, "first\nold\nlast\n")]);
    sandbox.write(&checkout, FILE, "first\nstaged\nlast\n");
    common::run(&checkout, &["add", "--", FILE]);
    sandbox.write(&checkout, FILE, "first\nstaged\nchanged\n");
    let mut view = ViewHarness::open(cx, &checkout);
    wait_rows(&mut view);
    let lines = lines(&mut view);
    view.advance(std::time::Duration::from_millis(150));
    assert!(view.wait_until(|_, cx| !lines.read(cx).reading_staged_lines()));
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Staged line 2");
    assert!(tree.find(Role::Label, "Staged line 3").is_none());
    view.click("staged:0");
    wait_rows(&mut view);
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Staged removal, line 2");
    tree.expect(Role::Label, "Staged addition, line 2");
    let row = row_of(&mut view, 1, "staged");
    let check = gutter(&mut view, 1, row);
    click(&mut view, check, Modifiers::none());
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Staged addition, line 2");
    assert_eq!(tree.expect(Role::CheckBox, "Added line 2").toggled.as_deref(), Some("True"));
    assert_eq!(index(&checkout), "first\nstaged\nlast\n");
}

#[sgd_selfcheck_macros::view_test]
fn with_whitespace_ignored_the_gutter_picks_nothing_and_the_menu_says_why(cx: &mut TestAppContext) {
    let (_sandbox, _checkout, _base, mut view) = open(cx, "view_lines_whitespace");
    view.click("toolbar:whitespace");
    wait_rows(&mut view);
    let row = row_of(&mut view, 1, "line three");
    let at = gutter(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    assert_eq!(count(&mut view), 0);
    let reason = view
        .shell
        .read_with(&view.cx, |shell, _| shell.commands().clone())
        .read_with(&view.cx, |commands, _| commands.command(changes_commands::STAGE_LINES).tooltip().to_string());
    assert_eq!(reason, "Turn off Ignore whitespace changes to stage single lines");
}

// ------------------------------------------------- T2.6: the same surfaces over the built-in engine, no Git program

fn open_native(cx: &mut TestAppContext, name: &str) -> (Sandbox, PathBuf, String, ViewHarness) {
    let sandbox = Sandbox::new(name);
    let (checkout, base) = fixture(&sandbox);
    let mut view = ViewHarness::open_native(cx, &checkout);
    wait_rows(&mut view);
    (sandbox, checkout, base, view)
}

fn no_program_was_asked(view: &ViewHarness) {
    assert_eq!(view.git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

#[sgd_selfcheck_macros::view_test]
fn native_both_gutters_the_staged_marks_and_the_menu_write_the_lines_they_name(cx: &mut TestAppContext) {
    let (_sandbox, checkout, base, mut view) = open_native(cx, "view_native_lines");
    // The before gutter picks the removal, the after gutter the addition; together they are the replacement.
    let row = row_of(&mut view, 1, "line three");
    let (before, after) = (gutter(&mut view, 0, row), gutter(&mut view, 1, row));
    click(&mut view, after, Modifiers::none());
    assert_eq!((picked(&mut view, 0, row), picked(&mut view, 1, row)), (Some(false), Some(true)));
    click(&mut view, before, Modifiers::none());
    assert_eq!((picked(&mut view, 0, row), picked(&mut view, 1, row)), (Some(true), Some(true)));
    assert_eq!(index(&checkout), base, "picking writes nothing");
    view.click("lines:apply");
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line three\n"));
    assert_eq!(lists(&mut view), (vec![FILE.to_string()], vec![FILE.to_string()]));
    // What was staged is no longer a change of the unstaged comparison: it shows only the other hunk.
    let lines = lines(&mut view);
    assert!(view.wait_until(|_, cx| !lines.read(cx).reading_staged_lines()));
    wait_rows(&mut view);
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.find(Role::Label, "Staged line 3").is_none());
    assert!(tree.find(Role::CheckBox, "Added line 3").is_none());
    tree.expect(Role::CheckBox, "Added line 51");

    // The context menu, opened on the added line of the second hunk, stages just that line.
    let row = row_of(&mut view, 1, "line fifty-one");
    let at = cell(&mut view, 1, row, 2);
    view.cx.simulate_mouse_move(at, None, Modifiers::none());
    view.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    view.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    view.draw();
    view.click(&format!("menu:{}", changes_commands::STAGE_LINE));
    wait_written(&mut view);
    let expected = base.replace("line 3\n", "line three\n").replace("line 50\n", "line 50\nline fifty-one\n");
    assert_eq!(index(&checkout), expected);
    // The staged list's comparison names the staged changes, and a click on a staged number takes one back.
    view.click("staged:0");
    wait_rows(&mut view);
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Staged removal, line 3");
    tree.expect(Role::Label, "Staged addition, line 3");
    let row = row_of(&mut view, 1, "line fifty-one");
    let at = number(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line three\n"));
    // The oracle: the file itself was never touched, and Git agrees with what the lists say.
    let changed = base.replace("line 3\n", "line three\n").replace("line 50\n", "line fifty\nline fifty-one\n");
    assert_eq!(std::fs::read_to_string(checkout.join(FILE)).unwrap(), changed);
    assert_eq!(common::run(&checkout, &["status", "--porcelain=v1"]).trim(), format!("MM {FILE}"));
    no_program_was_asked(&view);
}

#[sgd_selfcheck_macros::view_test]
fn native_a_file_with_staged_and_unstaged_edits_marks_each_part_and_a_pick_is_independent(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("view_native_staged_marks");
    let checkout = sandbox.repository("orchard", &[(FILE, "first\nold\nlast\n")]);
    sandbox.write(&checkout, FILE, "first\nstaged\nlast\n");
    common::run(&checkout, &["add", "--", FILE]);
    sandbox.write(&checkout, FILE, "first\nstaged\nchanged\n");
    let mut view = ViewHarness::open_native(cx, &checkout);
    wait_rows(&mut view);
    let lines = lines(&mut view);
    view.advance(std::time::Duration::from_millis(150));
    assert!(view.wait_until(|_, cx| !lines.read(cx).reading_staged_lines()));
    assert_eq!(lists(&mut view), (vec![FILE.to_string()], vec![FILE.to_string()]));
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Staged line 2");
    assert!(tree.find(Role::Label, "Staged line 3").is_none());
    view.click("staged:0");
    wait_rows(&mut view);
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "Staged removal, line 2");
    tree.expect(Role::Label, "Staged addition, line 2");
    // A pick in the staged comparison writes nothing and does not touch the other list.
    let row = row_of(&mut view, 1, "staged");
    let check = gutter(&mut view, 1, row);
    click(&mut view, check, Modifiers::none());
    assert_eq!(count(&mut view), 1);
    assert_eq!(index(&checkout), "first\nstaged\nlast\n");
    assert_eq!(lists(&mut view), (vec![FILE.to_string()], vec![FILE.to_string()]));
    // Back in the unstaged list the pick is gone with the comparison; staging its change stages only that change.
    view.click("unstaged:0");
    wait_rows(&mut view);
    assert_eq!(count(&mut view), 0);
    let row = row_of(&mut view, 1, "changed");
    let at = number(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    wait_written(&mut view);
    assert_eq!(index(&checkout), "first\nstaged\nlast\nchanged\n");
    no_program_was_asked(&view);
}
