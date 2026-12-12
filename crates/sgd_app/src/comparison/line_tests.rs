//! View tests of line staging in the Changes comparison (new; the C# app has none): the gutter picks lines with a
//! click, a drag and Shift+click; the bar in the header counts them and stages or unstages them; Space, Down, Enter
//! and Esc do the same from the keyboard; the hunk under the pointer offers Stage hunk; the context menu has the line
//! commands; and a screen reader hears each change. Every write is checked against the index Git keeps.

use std::path::{Path, PathBuf};

use gpui::{Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, Role, TestAppContext};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::workflow::{ChangeSection, LineStaging, RowPick};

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

fn row_pick(view: &mut ViewHarness, row: usize) -> RowPick {
    let (lines, diff) = (lines(view), diff(view));
    let layout = diff.read_with(&view.cx, |diff, _| diff.layout());
    lines.read_with(&view.cx, |lines, _| lines.row_pick(layout, row))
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

#[sgd_selfcheck_macros::view_test]
fn a_click_on_a_changed_lines_number_picks_it_and_another_click_unpicks_it(cx: &mut TestAppContext) {
    let (_sandbox, _checkout, _base, mut view) = open(cx, "view_lines_click");
    let row = row_of(&mut view, 1, "line three");
    assert_eq!(row_pick(&mut view, row), RowPick::Unpicked);
    let at = gutter(&mut view, 1, row);
    click(&mut view, at, Modifiers::none());
    // A Split row is one unit: the removed "line 3" and the added "line three".
    assert_eq!((count(&mut view), row_pick(&mut view, row)), (2, RowPick::Picked));
    assert_eq!(announcement(&mut view), "Removed line 3 and added line 3 selected. 2 lines selected in all.");
    // The other side's gutter is the same row.
    let at = gutter(&mut view, 0, row);
    click(&mut view, at, Modifiers::none());
    assert_eq!(count(&mut view), 0);
    assert_eq!(announcement(&mut view), "Removed line 3 and added line 3 deselected. No lines selected.");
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
    // Space picks the first changed row in view and puts the keyboard's line there.
    view.press("space");
    let first = row_of(&mut view, 1, "line three");
    assert_eq!(diff.read_with(&view.cx, |diff, _| diff.line_cursor()), Some(first));
    assert_eq!(count(&mut view), 2);
    // Down goes to the next changed row (the next hunk), Space picks it too.
    view.press("down");
    let second = row_of(&mut view, 1, "line fifty");
    assert_eq!(diff.read_with(&view.cx, |diff, _| diff.line_cursor()), Some(second));
    view.press("space");
    assert_eq!(count(&mut view), 4);
    view.press("up space");
    assert_eq!(count(&mut view), 2, "Space on a picked row unpicks it");
    // Esc clears the lines and the keyboard's line.
    view.press("escape");
    assert_eq!(count(&mut view), 0);
    assert_eq!(diff.read_with(&view.cx, |diff, _| diff.line_cursor()), None);
    // Enter stages what is picked.
    view.press("space enter");
    wait_written(&mut view);
    assert_eq!(index(&checkout), base.replace("line 3\n", "line three\n"));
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
