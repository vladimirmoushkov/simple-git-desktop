//! Line staging in the shell: the lines picked in the Changes comparison (`LineStaging`), the commands that stage and
//! unstage them (availability, the reasons in their tooltips, which of them shows) and the write through the operation
//! tracker, its refresh and the selection after it, against real Git on disposable repositories.

mod common;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Entity, TestAppContext};
use sgd_core::{DiffKind, DiffRequest};
use sgd_model::{Document, FILLER, Layout};
use sgd_workspace::commands::{CommandRegistry, changes_commands};
use sgd_workspace::comparison::ComparisonService;
use sgd_workspace::workflow::{ChangeSection, ComparisonEvent, ComparisonWorkflow, LineAction, LineStaging};

use common::{Harness, Sandbox, Slot, pump, run, status};

const FIVE: &str = "one\ntwo\nthree\nfour\nfive\n";
const FIVE_CHANGED: &str = "one\nTWO\nthree\nfour-a\nfour-b\nfive\n";

fn comparison(app: &Harness, cx: &mut TestAppContext) -> Entity<ComparisonWorkflow> {
    app.changes.read_with(cx, |changes, _| changes.comparison().clone())
}

fn lines(app: &Harness, cx: &mut TestAppContext) -> Entity<LineStaging> {
    app.actions.read_with(cx, |actions, _| actions.lines().clone())
}

fn commands(app: &Harness, cx: &mut TestAppContext) -> Entity<CommandRegistry> {
    app.shell.read_with(cx, |shell, _| shell.commands().clone())
}

/// Waits until the Changes comparison shows `path` (`kind`) and the line staging follows it.
fn wait_shown(app: &Harness, cx: &mut TestAppContext, path: &str, kind: DiffKind) -> Arc<Document> {
    let comparison = comparison(app, cx);
    let lines = lines(app, cx);
    let shown = pump(cx, |cx| {
        let current = comparison.read_with(cx, |workflow, _| {
            workflow.is_current()
                && workflow.document().is_some_and(|shown| shown.request.path == path && shown.request.kind == kind)
        });
        current
            && lines.read_with(cx, |lines, _| {
                lines.shown().is_some_and(|s| s.request.path == path && s.request.kind == kind)
            })
    });
    assert!(shown, "the comparison never showed {path} ({kind:?})");
    comparison.read_with(cx, |workflow, _| workflow.document().unwrap().document.clone())
}

/// The row of `layout` whose side `pane` shows `text`.
fn row_with(doc: &Document, layout: Layout, pane: usize, text: &str) -> usize {
    doc.pane_rows(layout, pane)
        .iter()
        .position(|&id| id != FILLER && !doc.row(id).is_note() && doc.row(id).text() == text)
        .unwrap_or_else(|| panic!("no row shows {text:?} in pane {pane}"))
}

fn toggle(app: &Harness, cx: &mut TestAppContext, layout: Layout, pane: usize, row: usize) -> Option<bool> {
    let lines = lines(app, cx);
    lines.update(cx, |lines, cx| lines.toggle_line(layout, pane, row, cx))
}

/// (enabled, visible, tooltip) of a command.
fn command(app: &Harness, cx: &mut TestAppContext, id: &str) -> (bool, bool, String) {
    let commands = commands(app, cx);
    commands.read_with(cx, |commands, cx| {
        let command = commands.command(id);
        (commands.can_execute(id, cx), command.is_visible(), command.tooltip().to_string())
    })
}

fn apply(app: &Harness, cx: &mut TestAppContext, hunk: Option<usize>) -> bool {
    let task = app.actions.update(cx, |actions, cx| actions.apply_lines(hunk, cx));
    let result = Slot::of(task, cx).wait(cx);
    app.when_idle(cx);
    result
}

fn selection(app: &Harness, cx: &mut TestAppContext) -> (ChangeSection, Option<String>) {
    app.changes
        .read_with(cx, |changes, _| (changes.selection().section(), changes.selected().map(|item| item.path.clone())))
}

fn index_text(directory: &Path, path: &str) -> String {
    run(directory, &["show", &format!(":{path}")])
}

#[gpui::test]
fn a_partially_staged_line_is_matched_by_index_position_even_after_another_edit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("staged_again");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", "one\nTWO\nthree\nfour\nfive\n");
    run(&repo, &["add", "--", "f.txt"]);
    sandbox.write(&repo, "f.txt", "one\nnewer\nthree\nfour\nfive\n");
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let lines = lines(&app, cx);
    assert!(pump(cx, |cx| lines.read_with(cx, |lines, _| !lines.reading_staged_lines())));
    let marked = lines.read_with(cx, |lines, _| lines.staged_lines().clone());
    for layout in [Layout::Split, Layout::Stacked, Layout::Unified] {
        let after = usize::from(layout != Layout::Unified);
        let id = |pane, text| doc.pane_rows(layout, pane)[row_with(&doc, layout, pane, text)];
        assert!(marked.contains(id(0, "TWO"), true));
        assert!(!marked.contains(id(after, "newer"), true));
        assert!(!marked.contains(id(0, "one"), false));
    }
}

#[gpui::test]
fn picked_lines_are_staged_through_the_tracker_and_the_file_stays_selected(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_stage");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let lines = lines(&app, cx);
    assert_eq!(lines.read_with(cx, |lines, _| lines.action().map_err(str::to_string)), Ok(LineAction::Stage));

    // Nothing picked: Stage selected lines is there, disabled, and says what to do; the Unstage commands are hidden.
    let (enabled, visible, tooltip) = command(&app, cx, changes_commands::STAGE_LINES);
    assert!(!enabled && visible);
    assert_eq!(tooltip, "Select lines first using the checkboxes beside their numbers");
    assert!(!command(&app, cx, changes_commands::UNSTAGE_LINES).1);
    assert!(!command(&app, cx, changes_commands::CLEAR_LINES).0);

    // Both sides of the replacement are needed to replace "two". The added "four-b" stands alone.
    let replaced = row_with(&doc, Layout::Split, 1, "TWO");
    assert_eq!(toggle(&app, cx, Layout::Split, 0, replaced), Some(true));
    assert_eq!(lines.read_with(cx, |lines, _| lines.line_picked(Layout::Stacked, 1, replaced)), Some(false));
    assert_eq!(toggle(&app, cx, Layout::Split, 1, replaced), Some(true));
    let alone = row_with(&doc, Layout::Split, 1, "four-b");
    assert_eq!(toggle(&app, cx, Layout::Split, 1, alone), Some(true));
    assert_eq!(toggle(&app, cx, Layout::Split, 0, row_with(&doc, Layout::Split, 0, "one")), None, "context");
    assert_eq!(lines.read_with(cx, |lines, _| (lines.count(), lines.summary())), (3, "3 lines selected".to_string()));
    let announcement = lines.read_with(cx, |lines, _| lines.announcement().to_string());
    assert_eq!(announcement, "Added line 5 selected. 3 lines selected in all.");
    let (enabled, _, tooltip) = command(&app, cx, changes_commands::STAGE_LINES);
    assert!(enabled, "{tooltip}");
    assert_eq!(tooltip, "Stage the lines selected in the comparison (Enter)");
    assert!(command(&app, cx, changes_commands::CLEAR_LINES).0);

    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), "one\nTWO\nthree\nfour\nfour-b\nfive\n");
    assert_eq!(status(&repo), [("MM".to_string(), "f.txt".to_string())]);
    // The file is in both lists now and stays selected in Unstaged; its comparison was read again, without the lines.
    assert_eq!(selection(&app, cx), (ChangeSection::Unstaged, Some("f.txt".to_string())));
    assert_eq!(app.staged_paths(cx), ["f.txt"]);
    let after = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    assert!(!Arc::ptr_eq(&doc, &after));
    assert_eq!((after.additions, after.removals), (1, 1), "four → four-a is what is left");
    assert_eq!(lines.read_with(cx, |lines, _| lines.count()), 0, "the selection is cleared");
}

#[gpui::test]
fn picked_lines_of_a_staged_file_are_unstaged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_unstage");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    run(&repo, &["add", "f.txt"]);
    let app = Harness::open(cx, &repo);
    let staged = app.staged(cx, "f.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&staged), cx));
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Index);
    let lines = lines(&app, cx);
    assert_eq!(lines.read_with(cx, |lines, _| lines.action().map_err(str::to_string)), Ok(LineAction::Unstage));
    assert!(!command(&app, cx, changes_commands::STAGE_LINES).1, "Stage is hidden for a staged file");
    assert!(command(&app, cx, changes_commands::UNSTAGE_LINES).1);

    // Unified: one line per row; only the added "four-b" goes back.
    let row = row_with(&doc, Layout::Unified, 0, "four-b");
    assert_eq!(toggle(&app, cx, Layout::Unified, 0, row), Some(true));
    assert!(command(&app, cx, changes_commands::UNSTAGE_LINES).0);
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), "one\nTWO\nthree\nfour-a\nfive\n");
    assert_eq!(selection(&app, cx), (ChangeSection::Staged, Some("f.txt".to_string())));

    // Every change left: the file has nothing staged any more, and the selection follows it to Unstaged.
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Index);
    let rows = doc.row_count(Layout::Unified);
    lines.update(cx, |lines, cx| lines.set_rows(Layout::Unified, 0, 0..rows, true, cx));
    assert_eq!(lines.read_with(cx, |lines, _| lines.count()), 4);
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), FIVE);
    assert_eq!(selection(&app, cx), (ChangeSection::Unstaged, Some("f.txt".to_string())));
    assert!(app.staged_paths(cx).is_empty());
}

#[gpui::test]
fn a_direct_line_target_expires_when_the_file_changes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_direct_target");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE), ("g.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    sandbox.write(&repo, "g.txt", FIVE_CHANGED);
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let lines = lines(&app, cx);
    let row = row_with(&doc, Layout::Split, 1, "TWO");
    let id = doc.pane_rows(Layout::Split, 1)[row];
    assert!(!command(&app, cx, changes_commands::STAGE_LINE).0);
    lines.update(cx, |lines, cx| lines.set_target_line(Some(id), cx));
    assert!(command(&app, cx, changes_commands::STAGE_LINE).0);
    assert_eq!(lines.read_with(cx, |lines, _| lines.target_pick().len()), 1);
    let other = app.unstaged(cx, "g.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&other), cx));
    wait_shown(&app, cx, "g.txt", DiffKind::Worktree);
    assert!(!command(&app, cx, changes_commands::STAGE_LINE).0);
    assert!(lines.read_with(cx, |lines, _| lines.target_pick().is_empty()));
}

#[gpui::test]
fn stage_hunk_stages_every_change_of_the_hunk_it_points_at(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_hunk");
    let base: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    let repo = sandbox.repository("repo", &[("f.txt", base.as_str())]);
    sandbox.write(&repo, "f.txt", &base.replace("line 3\n", "THREE\n").replace("line 25\n", "TWENTY-FIVE\nmore\n"));
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let lines = lines(&app, cx);
    let (enabled, _, tooltip) = command(&app, cx, changes_commands::STAGE_HUNK);
    assert!(!enabled);
    assert_eq!(tooltip, "Point at a hunk in the comparison");
    // The second hunk, as the view sets it from a row under the pointer.
    let row = row_with(&doc, Layout::Split, 1, "more");
    let hunk = lines.read_with(cx, |lines, _| lines.hunk_of(Layout::Split, row));
    assert_eq!(hunk, Some(1));
    lines.update(cx, |lines, cx| lines.set_target_hunk(hunk, cx));
    assert!(command(&app, cx, changes_commands::STAGE_HUNK).0);
    assert!(apply(&app, cx, hunk));
    assert_eq!(index_text(&repo, "f.txt"), base.replace("line 25\n", "TWENTY-FIVE\nmore\n"));
}

#[gpui::test]
fn a_large_hunk_snapshots_the_request_and_stages_only_its_lines(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_large_hunk");
    let base = "start\nunchanged\n".to_string() + &"context\n".repeat(12) + "last\n";
    let repo = sandbox.repository("repo", &[("f.txt", base.as_str())]);
    let extra: String = (0..4096).map(|i| format!("item {i} αβ\n")).collect();
    let first = base.replacen("start\n", &format!("start\n{extra}"), 1);
    sandbox.write(&repo, "f.txt", &first.replace("last\n", "other change\n"));
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let lines = lines(&app, cx);
    let row = row_with(&doc, Layout::Split, 1, "item 2048 αβ");
    let hunk = lines.read_with(cx, |lines, _| lines.hunk_of(Layout::Split, row));
    assert_eq!(hunk, Some(0));
    // Include a high word in the selection bitmap, then test the separate whole-hunk action.
    let picked = std::time::Instant::now();
    assert_eq!(toggle(&app, cx, Layout::Split, 1, row), Some(true));
    let pick_us = picked.elapsed().as_micros();
    let started = std::time::Instant::now();
    let task = app.actions.update(cx, |actions, cx| actions.apply_lines(hunk, cx));
    let dispatch_us = started.elapsed().as_micros();
    assert!(Slot::of(task, cx).wait(cx));
    app.when_idle(cx);
    let total_ms = started.elapsed().as_secs_f64() * 1000.;
    println!("4096 lines: pick={pick_us}us dispatch={dispatch_us}us write_and_refresh={total_ms:.2}ms");
    assert_eq!(index_text(&repo, "f.txt"), first);
    assert_eq!(std::fs::read_to_string(repo.join("f.txt")).unwrap(), first.replace("last\n", "other change\n"));
}

#[gpui::test]
fn lines_of_a_new_file_are_staged_and_the_file_shows_in_both_lists(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_new");
    let repo = sandbox.repository("repo", &[("a.txt", "a\n")]);
    sandbox.write(&repo, "n.txt", "x\ny\nz\n");
    let app = Harness::open(cx, &repo);
    let new = app.unstaged(cx, "n.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&new), cx));
    let doc = wait_shown(&app, cx, "n.txt", DiffKind::Untracked);
    toggle(&app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "y"));
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "n.txt"), "y\n");
    assert_eq!(status(&repo), [("AM".to_string(), "n.txt".to_string())]);
    assert_eq!(selection(&app, cx), (ChangeSection::Unstaged, Some("n.txt".to_string())));
}

#[gpui::test]
fn the_commands_say_why_lines_cannot_be_picked(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_reasons");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE), ("b.bin", "a\0b\n")]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    sandbox.write(&repo, "b.bin", "a\0c\n");
    let app = Harness::open(cx, &repo);
    wait_shown(&app, cx, "b.bin", DiffKind::Worktree);
    let lines = lines(&app, cx);
    assert_eq!(command(&app, cx, changes_commands::STAGE_LINES).2, "A binary file is staged whole");
    assert!(!lines.read_with(cx, |lines, _| lines.enabled()));

    let text = app.unstaged(cx, "f.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&text), cx));
    wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    assert!(lines.read_with(cx, |lines, _| lines.enabled()));
    // Whitespace ignored: the comparison is not the patch Git would apply.
    let comparison = comparison(&app, cx);
    comparison.update(cx, |workflow, cx| workflow.set_ignore_whitespace(true, cx));
    assert!(pump(cx, |cx| lines.read_with(cx, |lines, _| lines.shown().is_some_and(|s| s.request.ignore_whitespace))));
    assert_eq!(
        command(&app, cx, changes_commands::STAGE_LINES).2,
        "Turn off Ignore whitespace changes to stage single lines"
    );
}

/// A link's text is one thing, and so is a change from one kind of thing to another. (Without links on this disk, as on most
/// Windows computers: a link is a plain file then, so the test runs everywhere.)
#[gpui::test]
fn the_lines_of_a_link_cannot_be_picked(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_links");
    let repo = sandbox.repository("repo", &[("file.txt", FIVE)]);
    run(&repo, &["config", "core.symlinks", "false"]);
    let goal = repo.join(".git").join("goal");
    std::fs::write(&goal, "f.txt").unwrap();
    let blob = run(&repo, &["hash-object", "-w", "--no-filters", "--", &goal.to_string_lossy()]).trim().to_string();
    run(&repo, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},link")]);
    run(&repo, &["commit", "-q", "-m", "a link"]);
    run(&repo, &["update-index", "--cacheinfo", &format!("120000,{blob},file.txt")]);
    sandbox.write(&repo, "file.txt", "f.txt");
    sandbox.write(&repo, "link", "other.txt");
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "link", DiffKind::Worktree);
    assert_eq!((doc.removals, doc.additions, doc.state_label()), (1, 1, None));
    let lines = lines(&app, cx);
    assert_eq!(command(&app, cx, changes_commands::STAGE_LINES).2, "A symbolic link is staged whole");
    assert!(!lines.read_with(cx, |lines, _| lines.enabled()));

    let file = app.staged(cx, "file.txt");
    assert_eq!(file.status_word, "Type changed");
    app.changes.update(cx, |changes, cx| changes.select(Some(&file), cx));
    let doc = wait_shown(&app, cx, "file.txt", DiffKind::Index);
    assert_eq!((doc.removals, doc.additions, doc.state_label().as_deref()), (5, 1, Some("Type changed")));
    assert_eq!(command(&app, cx, changes_commands::UNSTAGE_LINES).2, "A symbolic link is staged whole");
    assert!(!lines.read_with(cx, |lines, _| lines.enabled()));
}

#[gpui::test]
fn a_converted_file_clears_its_picked_lines_and_says_why(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_converted");
    let repo = sandbox.repository("repo", &[(".gitattributes", "*.dat diff=demo\n"), ("a.dat", "one\n")]);
    run(&repo, &["config", "diff.demo.textconv", "cat"]);
    sandbox.write(&repo, "a.dat", "one\ntwo\n");
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "a.dat", DiffKind::Worktree);
    let lines = lines(&app, cx);
    toggle(&app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "two"));
    // The check runs on a worker after the first pick; its answer clears the pick and disables the commands.
    assert!(pump(cx, |cx| lines.read_with(cx, |lines, _| !lines.enabled())), "the diff driver was not found");
    assert_eq!(lines.read_with(cx, |lines, _| lines.count()), 0);
    let reason = command(&app, cx, changes_commands::STAGE_LINES).2;
    assert!(reason.contains("“demo” diff driver"), "{reason}");
    assert_eq!(app.notice(cx).as_deref(), Some(reason.as_str()));
}

#[gpui::test]
fn a_refresh_that_reads_the_same_file_keeps_the_picked_lines(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_refresh");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let app = Harness::open(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let lines = lines(&app, cx);
    toggle(&app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "four-b"));
    app.refresh(cx);
    assert_eq!(lines.read_with(cx, |lines, _| lines.count()), 1, "F5 on an unchanged file keeps the selection");
    // The file changes above the picked line: the line moved, so it is no longer the line that was picked.
    sandbox.write(&repo, "f.txt", &format!("zero\n{FIVE_CHANGED}"));
    app.refresh(cx);
    assert!(pump(cx, |cx| lines.read_with(cx, |lines, _| !lines.is_for(&doc))));
    assert_eq!(lines.read_with(cx, |lines, _| lines.count()), 0);
    // Changed text elsewhere keeps a picked line whose number and text stay.
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    toggle(&app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "four-b"));
    sandbox.write(&repo, "f.txt", &format!("zero\n{}", FIVE_CHANGED.replace("TWO", "TWO!")));
    app.refresh(cx);
    assert!(pump(cx, |cx| lines.read_with(cx, |lines, _| !lines.is_for(&doc))));
    assert_eq!(lines.read_with(cx, |lines, _| lines.count()), 1);
}

// ---------------------------------------------------------------------------------- the built-in engine (T2.6)

/// The same gutter over the built-in Git engine: lines are picked in the comparison, staged and unstaged in process,
/// with the file's own bytes, and no Git program is started.
#[gpui::test]
fn lines_are_staged_and_unstaged_by_the_built_in_engine(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_native");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let (app, git) = Harness::open_native(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let lines = lines(&app, cx);
    assert_eq!(lines.read_with(cx, |lines, _| lines.action().map_err(str::to_string)), Ok(LineAction::Stage));
    let replaced = row_with(&doc, Layout::Split, 1, "TWO");
    assert_eq!(toggle(&app, cx, Layout::Split, 0, replaced), Some(true));
    assert_eq!(toggle(&app, cx, Layout::Split, 1, replaced), Some(true));
    let alone = row_with(&doc, Layout::Split, 1, "four-b");
    assert_eq!(toggle(&app, cx, Layout::Split, 1, alone), Some(true));
    assert!(command(&app, cx, changes_commands::STAGE_LINES).0);
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), "one\nTWO\nthree\nfour\nfour-b\nfive\n");
    assert_eq!(status(&repo), [("MM".to_string(), "f.txt".to_string())]);
    assert_eq!(selection(&app, cx), (ChangeSection::Unstaged, Some("f.txt".to_string())));
    assert_eq!(std::fs::read_to_string(repo.join("f.txt")).unwrap(), FIVE_CHANGED, "the file itself is untouched");

    // The gutter marks the staged lines of the file's comparison, and unstaging takes them back.
    let after = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    assert_eq!((after.additions, after.removals), (1, 1));
    let staged = app.staged(cx, "f.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&staged), cx));
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Index);
    assert_eq!(lines.read_with(cx, |lines, _| lines.action().map_err(str::to_string)), Ok(LineAction::Unstage));
    toggle(&app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "four-b"));
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), "one\nTWO\nthree\nfour\nfive\n");
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

/// A request is what the person saw: when the file changed since, the write is refused with Git's sentence and
/// neither the index nor the file changes.
#[gpui::test]
fn a_stale_request_is_refused_by_the_built_in_engine_and_changes_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_native_stale");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let (app, git) = Harness::open_native(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    toggle(&app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "four-b"));
    let before = index_text(&repo, "f.txt");
    // The file changes on disk after the comparison was read and before the write runs.
    let edited = FIVE_CHANGED.replace("four-b", "four-c");
    sandbox.write(&repo, "f.txt", &edited);
    assert!(!apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), before, "the index is as it was");
    assert_eq!(std::fs::read_to_string(repo.join("f.txt")).unwrap(), edited, "the file is as it was");
    let error = app.operations.read_with(cx, |o, _| o.error().map(|e| format!("{} {}", e.summary, e.details)));
    let error = error.expect("the refusal is shown");
    assert!(error.contains("changed since it was shown"), "{error}");
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}

// ------------------------------------------------------- T2.6: staging and the comparison, built-in engine, no Git CLI

/// The five-line file with the replacement `TWO` and the added `four-b` staged by the engine, `four` -> `four-a` left.
fn stage_two_changes(app: &Harness, cx: &mut TestAppContext, repo: &Path) -> Arc<Document> {
    let doc = wait_shown(app, cx, "f.txt", DiffKind::Worktree);
    let replaced = row_with(&doc, Layout::Split, 1, "TWO");
    toggle(app, cx, Layout::Split, 0, replaced);
    toggle(app, cx, Layout::Split, 1, replaced);
    toggle(app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "four-b"));
    assert!(apply(app, cx, None));
    assert_eq!(index_text(repo, "f.txt"), "one\nTWO\nthree\nfour\nfour-b\nfive\n");
    doc
}

/// A file with staged and unstaged edits is in both lists, and each list's comparison shows only its own part: the
/// staged one what is in the index against HEAD, the unstaged one what is left of the file against the index.
#[gpui::test]
fn a_file_with_staged_and_unstaged_edits_shows_each_part_in_its_own_list(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_native_both");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let (app, git) = Harness::open_native(cx, &repo);
    stage_two_changes(&app, cx, &repo);
    assert_eq!(status(&repo), [("MM".to_string(), "f.txt".to_string())]);
    assert_eq!(app.staged_paths(cx), ["f.txt"]);
    assert_eq!(app.unstaged_paths(cx), ["f.txt"]);

    let unstaged = app.unstaged(cx, "f.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&unstaged), cx));
    let rest = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    assert_eq!((rest.additions, rest.removals), (1, 1), "only `four` -> `four-a` is left to stage");
    assert!(doc_has_text(&rest, "four-a"));

    let staged = app.staged(cx, "f.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&staged), cx));
    let done = wait_shown(&app, cx, "f.txt", DiffKind::Index);
    assert_eq!((done.additions, done.removals), (2, 1), "TWO and four-b come in, two goes out");
    assert!(doc_has_text(&done, "TWO") && doc_has_text(&done, "four-b") && !doc_has_text(&done, "four-a"));
    assert_eq!(selection(&app, cx), (ChangeSection::Staged, Some("f.txt".to_string())));

    // Staging what is left empties the unstaged list, and the staged comparison is the whole change.
    let unstaged = app.unstaged(cx, "f.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&unstaged), cx));
    let rest = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    toggle(&app, cx, Layout::Split, 0, row_with(&rest, Layout::Split, 0, "four"));
    toggle(&app, cx, Layout::Split, 1, row_with(&rest, Layout::Split, 1, "four-a"));
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), FIVE_CHANGED);
    assert_eq!(status(&repo), [("M ".to_string(), "f.txt".to_string())]);
    assert!(app.unstaged_paths(cx).is_empty());
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

fn doc_has_text(doc: &Document, text: &str) -> bool {
    doc.pane_rows(Layout::Split, 0)
        .iter()
        .chain(doc.pane_rows(Layout::Split, 1).iter())
        .any(|&id| id != FILLER && !doc.row(id).is_note() && doc.row(id).text() == text)
}

/// A comparison read before an index write is not shown or reused after it: the key carries the index's own stamp, so
/// the engine's write (which changes no working file) makes a new key, and the old document stays under the old one.
#[gpui::test]
fn a_comparison_read_before_an_index_write_is_not_reused_after_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_native_cache");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let (app, git) = Harness::open_native(cx, &repo);
    let location = git.open(&repo).unwrap();
    let service = ComparisonService::default();
    let request = DiffRequest {
        directory: repo.clone(),
        path: "f.txt".into(),
        old_path: None,
        kind: DiffKind::Worktree,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    };
    let before = service.read(&git, &location, &request, None).unwrap();
    let old_key = ComparisonService::create_key(&location, &request, None);
    assert!(service.try_get_cached(&old_key).is_some_and(|cached| Arc::ptr_eq(&cached, &before.document)));

    stage_two_changes(&app, cx, &repo);
    let new_key = ComparisonService::create_key(&location, &request, None);
    assert_ne!(old_key, new_key, "the index changed and the key did not");
    assert!(service.try_get_cached(&new_key).is_none(), "the document of before the write was served after it");
    let after = service.read(&git, &location, &request, None).unwrap();
    assert!(!after.from_cache);
    assert_ne!(
        (before.document.additions, before.document.removals),
        (after.document.additions, after.document.removals)
    );
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}

/// A line request is what was on screen: when another program changed the index after the preview was read so that
/// the picked line is no longer a change, the write is refused in the engine's words, and neither the index nor the
/// file changes. (When the same terminal stages the whole file the request fails as well: "no changes to stage".)
#[gpui::test]
fn a_line_request_made_before_an_index_write_by_another_program_is_refused(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_native_stale_index");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let (app, git) = Harness::open_native(cx, &repo);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    let replaced = row_with(&doc, Layout::Split, 1, "TWO");
    toggle(&app, cx, Layout::Split, 0, replaced);
    toggle(&app, cx, Layout::Split, 1, replaced);
    // A terminal stages exactly that change after the preview was read (the file is not touched).
    let staged_elsewhere = "one\nTWO\nthree\nfour\nfive\n";
    let blob = common::run_input(&repo, staged_elsewhere, &["hash-object", "-w", "--stdin"]);
    run(&repo, &["update-index", "--cacheinfo", &format!("100644,{},f.txt", blob.trim())]);
    assert_eq!(index_text(&repo, "f.txt"), staged_elsewhere);
    let before = std::fs::read(repo.join("f.txt")).unwrap();
    assert!(!apply(&app, cx, None), "a request from before the write was applied");
    assert_eq!(index_text(&repo, "f.txt"), staged_elsewhere, "the index is as the terminal left it");
    assert_eq!(std::fs::read(repo.join("f.txt")).unwrap(), before);
    let error = app.operations.read_with(cx, |o, _| o.error().map(|e| format!("{} {}", e.summary, e.details)));
    let error = error.expect("the refusal is shown");
    assert!(error.contains("changed since it was shown"), "{error}");
    assert_eq!(git.cli_attempts(), Vec::<String>::new());

    // After F5 the preview is read again and the remaining change can be staged as usual.
    app.refresh(cx);
    let doc = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    toggle(&app, cx, Layout::Split, 1, row_with(&doc, Layout::Split, 1, "four-b"));
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "f.txt"), "one\nTWO\nthree\nfour\nfour-b\nfive\n");
}

/// Commit after line staging takes exactly the staged lines and leaves the rest as the unstaged change; Undo, built in
/// now, does what `git reset --mixed HEAD~1` does (nothing was staged besides the commit) on a copy of the repository made with Git.
#[gpui::test]
fn a_commit_after_line_staging_takes_the_staged_lines_and_undo_works_like_git(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_native_commit");
    let repo = sandbox.repository("repo", &[("f.txt", FIVE)]);
    sandbox.write(&repo, "f.txt", FIVE_CHANGED);
    let (app, git) = Harness::open_native(cx, &repo);
    stage_two_changes(&app, cx, &repo);
    assert!(pump(cx, |cx| app.composer.read_with(cx, |composer, _| composer.has_identity())), "no commit identity");
    app.type_message(cx, "Two of the three changes");
    let task = app.actions.update(cx, |actions, cx| actions.commit(cx));
    assert!(Slot::of(task, cx).wait(cx));
    app.when_idle(cx);
    assert_eq!(run(&repo, &["show", "HEAD:f.txt"]), "one\nTWO\nthree\nfour\nfour-b\nfive\n");
    assert_eq!(status(&repo), [(" M".to_string(), "f.txt".to_string())]);
    assert_eq!(std::fs::read_to_string(repo.join("f.txt")).unwrap(), FIVE_CHANGED);
    assert_eq!(app.unstaged_paths(cx), ["f.txt"]);
    assert!(app.staged_paths(cx).is_empty());
    // What is left is shown against the new index, and can be staged as well.
    let rest = wait_shown(&app, cx, "f.txt", DiffKind::Worktree);
    assert_eq!((rest.additions, rest.removals), (1, 1));
    let before = common::head(&repo);

    // The twin: the same file history made with Git, then `reset --mixed HEAD~1` (Undo returns the changes to Unstaged when nothing else is staged).
    let twin = sandbox.repository("twin", &[("f.txt", FIVE)]);
    sandbox.write(&twin, "f.txt", "one\nTWO\nthree\nfour\nfour-b\nfive\n");
    run(&twin, &["add", "f.txt"]);
    run(&twin, &["commit", "--quiet", "-m", "Two of the three changes"]);
    sandbox.write(&twin, "f.txt", FIVE_CHANGED);
    run(&twin, &["reset", "--quiet", "--mixed", "HEAD~1"]);

    let task = app.actions.update(cx, |actions, cx| actions.undo(cx));
    let undone = Slot::of(task, cx);
    if app.is_dialog_open(cx) || pump(cx, |cx| app.is_dialog_open(cx)) {
        app.accept(cx);
    }
    assert!(undone.wait(cx), "Undo works without a Git program");
    app.when_idle(cx);
    assert_ne!(common::head(&repo), before, "the commit is undone");
    assert_eq!(
        run(&repo, &["rev-parse", "HEAD^{tree}"]),
        run(&twin, &["rev-parse", "HEAD^{tree}"]),
        "HEAD's tree as Git's"
    );
    assert_eq!(status(&repo), status(&twin), "the status as after `git reset --mixed`");
    assert_eq!(index_text(&repo, "f.txt"), index_text(&twin, "f.txt"), "the index as Git's");
    assert_eq!(std::fs::read_to_string(repo.join("f.txt")).unwrap(), FIVE_CHANGED);
    assert!(git.cli_attempts().is_empty(), "no Git program: {:?}", git.cli_attempts());
}

/// Rapid selection of three files ends on the third one's document, and F5 pressed in the middle of it and after it
/// changes neither the file shown nor the line staging that follows it. It runs under 20 scheduler seeds (`SEED` and
/// `ITERATIONS` in the environment change that), because one seed orders the reads one way only.
#[gpui::test(iterations = 20)]
fn rapid_selection_and_f5_end_on_the_latest_document(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("lines_native_rapid");
    let big: String = (0..3000).map(|n| format!("row {n}\n")).collect();
    let repo = sandbox.repository("repo", &[("a.txt", FIVE), ("b.txt", big.as_str()), ("c.txt", FIVE)]);
    sandbox.write(&repo, "a.txt", FIVE_CHANGED);
    sandbox.write(&repo, "b.txt", &big.replace("row 7\n", "row seven\n"));
    sandbox.write(&repo, "c.txt", FIVE_CHANGED);
    let (app, git) = Harness::open_native(cx, &repo);
    // Every document the comparison shows, in order: the earlier selections' reads are still running when the last
    // one is made, so none of them may ever appear (a result that arrives later is dropped, not shown and replaced).
    let shown_paths = Rc::new(RefCell::new(Vec::<String>::new()));
    let _subscription = {
        let (shown_paths, workflow) = (shown_paths.clone(), comparison(&app, cx));
        cx.update(|cx| {
            cx.subscribe(&workflow, move |workflow, event: &ComparisonEvent, cx| {
                if let ComparisonEvent::DocumentChanged { .. } = event
                    && let Some(document) = workflow.read(cx).document()
                {
                    shown_paths.borrow_mut().push(document.request.path.clone());
                }
            })
        })
    };
    for path in ["a.txt", "b.txt"] {
        let item = app.unstaged(cx, path);
        app.changes.update(cx, |changes, cx| changes.select(Some(&item), cx));
    }
    app.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    let last = app.unstaged(cx, "c.txt");
    app.changes.update(cx, |changes, cx| changes.select(Some(&last), cx));
    let shown = wait_shown(&app, cx, "c.txt", DiffKind::Worktree);
    app.when_idle(cx);
    app.refresh(cx);
    let after = wait_shown(&app, cx, "c.txt", DiffKind::Worktree);
    assert_eq!((shown.additions, shown.removals), (after.additions, after.removals));
    assert_eq!(selection(&app, cx), (ChangeSection::Unstaged, Some("c.txt".to_string())));
    let comparison = comparison(&app, cx);
    assert!(comparison.read_with(cx, |workflow, _| workflow.document().unwrap().request.path == "c.txt"));
    // Nothing of the earlier files shows up late: give any stale read time to arrive, then look again.
    common::drain(cx, 300);
    assert!(comparison.read_with(cx, |workflow, _| workflow.document().unwrap().request.path == "c.txt"));
    let paths = shown_paths.borrow().clone();
    assert!(!paths.is_empty() && paths.iter().all(|path| path == "c.txt"), "documents shown: {paths:?}");
    // The lines follow the document that is shown: a pick in it is for c.txt.
    toggle(&app, cx, Layout::Split, 1, row_with(&after, Layout::Split, 1, "four-b"));
    assert!(apply(&app, cx, None));
    assert_eq!(index_text(&repo, "c.txt"), "one\ntwo\nthree\nfour\nfour-b\nfive\n");
    assert_eq!(index_text(&repo, "a.txt"), FIVE);
    assert_eq!(git.cli_attempts(), Vec::<String>::new());
}
