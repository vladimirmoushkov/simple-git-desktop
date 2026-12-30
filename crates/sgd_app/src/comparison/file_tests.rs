//! View tests of a whole file shown in place of the comparison: a commit's file and the working file, the line it goes
//! to, Find, what has no lines, and how it closes.

use gpui::{Entity, Role, TestAppContext};
use sgd_workspace::file_view::{FileRequest, FileState};

use super::{ComparisonPane, FileHead};
use crate::controls::a11y::testing::A11yTree;
use crate::views::history::tests::{fixture, open_history};
use crate::views::test_support::{Sandbox, ViewHarness, common, primary};

fn history_pane(view: &mut ViewHarness) -> Entity<ComparisonPane> {
    view.read(|workspace, _| workspace.history_comparison().expect("a pane").clone())
}

/// History with `src/service.txt` of the commit "Bump the version" compared, in the repository `dir`.
fn bumped(cx: &mut TestAppContext, name: &str) -> (Sandbox, std::path::PathBuf, ViewHarness) {
    let sandbox = Sandbox::new(name);
    let dir = fixture(&sandbox);
    let mut view = open_history(cx, &dir);
    view.click("commit:2");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    (sandbox, dir, view)
}

/// Shows a file in the pane and waits until it is read and drawn.
fn show(view: &mut ViewHarness, pane: &Entity<ComparisonPane>, path: &str, commit: Option<&str>, line: Option<u32>) {
    let (git, location, _) =
        pane.read_with(&view.cx, |pane, cx| pane.workflow().read(cx).source()).expect("a comparison was shown");
    let request = FileRequest { path: path.to_string(), commit: commit.map(str::to_string), line };
    let head = FileHead { back: "Back to History", as_of: "as of then".into(), keyboard: None };
    view.cx.update(|window, cx| {
        pane.update(cx, |pane, cx| pane.show_file(git, location, request, head, window, cx));
    });
    let read = pane.clone();
    assert!(view.wait_until(move |_, cx| !read.read(cx).file_view().read(cx).is_loading()), "the file was not read");
    view.draw();
    view.draw();
}

fn message(view: &mut ViewHarness, pane: &Entity<ComparisonPane>) -> Option<String> {
    pane.read_with(&view.cx, |pane, cx| match pane.file_view().read(cx).state() {
        FileState::Message(message) => Some(message.to_string()),
        _ => None,
    })
}

#[sgd_selfcheck_macros::view_test]
fn a_file_of_a_commit_is_shown_at_its_line_and_find_searches_it(cx: &mut TestAppContext) {
    let (_sandbox, dir, mut view) = bumped(cx, "view_file_commit");
    let pane = history_pane(&mut view);
    let head = common::run(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    show(&mut view, &pane, "src/service.txt", Some(&head), Some(50));
    assert!(pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    let (lines, marked, offset) = pane.read_with(&view.cx, |pane, cx| {
        let diff = pane.file_diff.read(cx);
        (diff.probe().extent_y, diff.marked_line(), diff.probe().offset.1)
    });
    assert_eq!(lines, 61.0 * 20.0);
    assert_eq!(marked, Some(50));
    assert!(offset > 0.0, "line 50 is brought into view");
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, "service.txt");
    tree.expect(Role::Label, "src");
    tree.expect(Role::Label, "as of then");
    tree.expect(Role::Group, "File");
    view.press(&format!("{}-f", primary()));
    view.cx.simulate_input("line 40");
    view.advance(std::time::Duration::from_millis(200));
    let found = pane.clone();
    assert!(view.wait_until(move |_, cx| !found.read(cx).finding()));
    view.draw();
    let tree = A11yTree::of(&mut view.cx);
    assert_eq!(tree.focused().map(|node| node.name()), Some("Find in file"));
    tree.expect(Role::Label, "1 / 1");
    // Esc closes the find bar, then the file.
    view.press("escape");
    assert!(pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    view.press("escape");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    assert!(view.bounds("header:name").is_some());
}

#[sgd_selfcheck_macros::view_test]
fn what_the_caller_marks_is_marked_and_the_line_s_first_mark_comes_into_sight(cx: &mut TestAppContext) {
    let (sandbox, dir, mut view) = bumped(cx, "view_file_marks");
    let pane = history_pane(&mut view);
    let long = format!("\tneedle\nshort\n{}needle\n", "x".repeat(600));
    sandbox.write(&dir, "long.txt", &long);
    show(&mut view, &pane, "long.txt", None, Some(3));
    // (before the file is there, and again for what is already drawn)
    let marks = vec![(1, 1..7), (3, 600..606)];
    pane.update(&mut view.cx, |pane, cx| pane.mark_in_file(marks, cx));
    view.draw();
    view.draw();
    pane.read_with(&view.cx, |pane, cx| {
        let diff = pane.file_diff.read(cx);
        assert_eq!(diff.highlights(), [(0, 4, 10), (2, 600, 606)]);
        assert!(diff.probe().offset.0 > 0.0, "the mark at column 600 is brought into sight");
    });
    // another file has no marks of this one
    show(&mut view, &pane, "src/service.txt", None, None);
    assert!(pane.read_with(&view.cx, |pane, cx| pane.file_diff.read(cx).highlights().is_empty()));
}

#[sgd_selfcheck_macros::view_test]
fn the_working_file_what_has_no_lines_and_another_selection(cx: &mut TestAppContext) {
    let (sandbox, dir, mut view) = bumped(cx, "view_file_working");
    let pane = history_pane(&mut view);
    sandbox.write(&dir, "heat.txt", "warm\nwarmer\n");
    show(&mut view, &pane, "heat.txt", None, None);
    assert_eq!(pane.read_with(&view.cx, |pane, cx| pane.file_diff.read(cx).probe().extent_y), 2.0 * 20.0);
    show(&mut view, &pane, "no/such.txt", None, None);
    assert_eq!(message(&mut view, &pane).as_deref(), Some("The file is not there any more."));
    sandbox.write(&dir, "data.bin", "a\0b");
    show(&mut view, &pane, "data.bin", None, None);
    assert_eq!(message(&mut view, &pane).as_deref(), Some("This is a binary file: it has no lines to show."));
    assert!(view.bounds("file:message").is_some());
    view.click("file-back");
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
    // another commit's file of the same name is another comparison
    show(&mut view, &pane, "heat.txt", None, None);
    view.click("commit:1");
    assert!(view.wait_until(|workspace, cx| workspace.commit_file_paths(cx) == ["src/service.txt"]));
    view.settle();
    assert!(!pane.read_with(&view.cx, |pane, _| pane.shows_file()));
}
