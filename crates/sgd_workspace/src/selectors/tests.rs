//! Port of `SelectorTests` (tests/SimpleGit.Workspace.Tests/ShellTests.cs): the filter, the keyboard highlight and the
//! worktree rows. `HeaderSelectorTests` (branch rows, the flyout's current item) are in `tests/header_rules.rs`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, TestAppContext};
use sgd_core::Worktree;

use super::*;

/// C#: the test's `Row : SelectorItem`.
struct Row(SelectorItem);

impl Row {
    fn new(title: &str, detail: &str, subtitle: &str) -> Arc<Row> {
        Arc::new(Row(SelectorItem::new(title, title, Some(detail.into()), Some(subtitle.into()))))
    }
}

impl AsRef<SelectorItem> for Row {
    fn as_ref(&self) -> &SelectorItem {
        &self.0
    }
}

/// The paths are only text the filter searches; they need not exist.
fn rows() -> Vec<Arc<Row>> {
    vec![
        Row::new("orchard", "feature/redirect-table", r"C:\dev\orchard"),
        Row::new("orchard-hotfix", "hotfix/redirects", r"C:\dev\worktrees\orchard-hotfix"),
        Row::new("review", "b72f0c15 (detached)", r"C:\dev\worktrees\orchard-review"),
        Row::new("docs-orchard", "main", r"C:\dev\docs"),
    ]
}

fn titles(rows: &[Arc<Row>]) -> Vec<String> {
    rows.iter().map(|row| row.0.title.clone()).collect()
}

fn filtered(rows: &[Arc<Row>], filter: &str) -> Vec<String> {
    titles(&SelectorFilter::apply(rows, Some(filter), |row| &row.0))
}

#[test]
fn empty_filter_keeps_order() {
    let rows = rows();
    assert_eq!(filtered(&rows, "  "), titles(&rows));
    assert_eq!(titles(&SelectorFilter::apply(&rows, None, |row| &row.0)), titles(&rows));
}

#[test]
fn every_word_must_match_case_insensitively() {
    let rows = rows();
    assert_eq!(filtered(&rows, "ORCH hotfix"), ["orchard-hotfix"]);
    assert_eq!(filtered(&rows, "detached"), ["review"]);
    assert!(filtered(&rows, "orchard nope").is_empty());
}

#[test]
fn title_prefix_ranks_before_word_start_before_other_fields() {
    // "orchard" (prefix) and "orchard-hotfix" (prefix) keep their order, then "docs-orchard" (word start), then
    // "review" (matches only in its path).
    assert_eq!(filtered(&rows(), "orchard"), ["orchard", "orchard-hotfix", "docs-orchard", "review"]);
}

#[test]
fn a_word_after_a_slash_or_dash_ranks_before_a_match_elsewhere_at_any_occurrence() {
    // Branch names: typing "cleanup" finds the branch that starts with it, then docs/cleanup (a word of its title),
    // then precleanup/cleanup (its second occurrence starts a word), then a branch that only mentions it in its detail.
    let rows = vec![
        Row::new("spike/old-idea", "cleanup notes", ""),
        Row::new("docs/cleanup", "", ""),
        Row::new("precleanup/cleanup", "", ""),
        Row::new("cleanup-old-tests", "", ""),
    ];
    assert_eq!(
        filtered(&rows, "cleanup"),
        ["cleanup-old-tests", "docs/cleanup", "precleanup/cleanup", "spike/old-idea"]
    );
    // Any rows can use the same rules through their title and searched text.
    let pairs =
        vec![("origin/main", "origin/main remote"), ("main", "main"), ("feature/main-menu", "feature/main-menu")];
    let found = SelectorFilter::apply_by(&pairs, Some("main"), |(title, search)| (*title, *search));
    assert_eq!(found.iter().map(|(title, _)| *title).collect::<Vec<_>>(), ["main", "origin/main", "feature/main-menu"]);
    assert!(SelectorFilter::apply_by(&pairs, Some("main zzz"), |(title, search)| (*title, *search)).is_empty());
}

#[gpui::test]
fn keyboard_highlight_moves_within_the_filtered_rows_and_enter_accepts(cx: &mut TestAppContext) {
    let accepted: Rc<RefCell<Option<String>>> = Rc::default();
    let sink = accepted.clone();
    let selector = cx.new(|_| {
        SelectorViewModel::new(
            "Worktrees",
            "Find a worktree",
            "None",
            &[],
            SelectorSource {
                prepare_stamp: None,
                prepare_read: None,
                accept: Rc::new(move |row: Arc<Row>, _| *sink.borrow_mut() = Some(row.0.title.clone())),
                before_open: None,
            },
        )
    });
    let closed = Rc::new(Cell::new(0));
    let counter = closed.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&selector, move |_, event: &SelectorEvent, _| {
            if matches!(event, SelectorEvent::CloseRequested) {
                counter.set(counter.get() + 1);
            }
        })
    });
    let highlighted = |selector: &gpui::Entity<SelectorViewModel<Row>>, cx: &mut TestAppContext| {
        selector.read_with(cx, |s, _| s.highlighted().map(|row| row.0.title.clone()))
    };

    selector.update(cx, |s, cx| s.set_items(rows(), None, cx));
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("orchard"));
    selector.update(cx, |s, cx| s.move_by(1, cx));
    selector.update(cx, |s, cx| s.move_by(1, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("review"));
    selector.update(cx, |s, cx| s.move_by(10, cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("docs-orchard"));
    selector.update(cx, |s, cx| s.set_filter("hot", cx));
    assert_eq!(highlighted(&selector, cx).as_deref(), Some("orchard-hotfix"));
    assert_eq!(selector.read_with(cx, |s, _| s.message()), None);
    cx.update(|cx| SelectorViewModel::accept(&selector, None, cx));
    assert_eq!(accepted.borrow().as_deref(), Some("orchard-hotfix"));
    assert_eq!(closed.get(), 1);
    selector.update(cx, |s, cx| s.set_filter("zzz", cx));
    assert_eq!(selector.read_with(cx, |s, _| s.message()).as_deref(), Some("Nothing matches “zzz”"));
}

#[gpui::test]
fn a_row_the_pointer_entered_stays_highlighted_when_the_rows_are_read_again(cx: &mut TestAppContext) {
    let selector = cx.new(|_| {
        SelectorViewModel::new(
            "Worktrees",
            "Find a worktree",
            "None",
            &[],
            SelectorSource {
                prepare_stamp: None,
                prepare_read: None,
                accept: Rc::new(|_: Arc<Row>, _| {}),
                before_open: None,
            },
        )
    });
    let highlighted =
        |cx: &mut TestAppContext| selector.read_with(cx, |s, _| s.highlighted().map(|row| row.0.title.clone()));
    selector.update(cx, |s, cx| s.set_items(rows(), None, cx));
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    // The pointer enters "review": it is the highlighted row, and entering it again changes nothing.
    let review = selector.read_with(cx, |s, _| s.visible()[2].clone());
    selector.update(cx, |s, cx| s.set_highlighted(Some(&review), cx));
    assert_eq!(highlighted(cx).as_deref(), Some("review"));
    let notified = Rc::new(Cell::new(0));
    let counter = notified.clone();
    let _observer = cx.update(|cx| cx.observe(&selector, move |_, _| counter.set(counter.get() + 1)));
    selector.update(cx, |s, cx| s.set_highlighted(Some(&review), cx));
    assert_eq!(notified.get(), 0, "entering the highlighted row again does not redraw");
    // The read behind the cached rows brings new rows in another order: the highlight stays on review's row (its
    // key), not on its old position.
    let mut again = rows();
    again.reverse();
    selector.update(cx, |s, cx| s.set_items(again, None, cx));
    assert_eq!(highlighted(cx).as_deref(), Some("review"));
    // A new filter starts from its first match again.
    selector.update(cx, |s, cx| s.set_filter("hot", cx));
    assert_eq!(highlighted(cx).as_deref(), Some("orchard-hotfix"));
}

#[gpui::test]
fn a_read_that_panics_shows_an_error_not_an_empty_list_and_the_next_read_works(cx: &mut TestAppContext) {
    // A panic on the worker would end the app on Windows. Here it is the read's error, shown in place of the rows.
    let fails = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let flag = fails.clone();
    let selector = cx.new(|_| {
        SelectorViewModel::new(
            "Worktrees",
            "Find a worktree",
            "None",
            &[],
            SelectorSource {
                prepare_stamp: None,
                prepare_read: Some(Rc::new(move |_| {
                    let flag = flag.clone();
                    let job: Job<Vec<Arc<Row>>> = Box::new(move |_| {
                        if flag.swap(false, std::sync::atomic::Ordering::SeqCst) {
                            panic!("the worktrees could not be read");
                        }
                        Ok(rows())
                    });
                    Ok(job)
                })),
                accept: Rc::new(|_, _| {}),
                before_open: None,
            },
        )
    });
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    cx.run_until_parked();
    let message = selector.read_with(cx, |s, _| s.message()).expect("the error is shown");
    assert!(message.starts_with("An internal error stopped this read."), "{message}");
    assert!(selector.read_with(cx, |s, _| s.items().is_empty()));
    assert!(!fails.load(std::sync::atomic::Ordering::SeqCst));

    selector.update(cx, |s, cx| s.closed(cx));
    cx.update(|cx| SelectorViewModel::opened(&selector, cx));
    cx.run_until_parked();
    assert_eq!(selector.read_with(cx, |s, _| s.items().len()), 4);
    assert_eq!(selector.read_with(cx, |s, _| s.message()), None);
}

fn worktree(path: &str, head: &str, branch: Option<&str>) -> Worktree {
    Worktree {
        path: PathBuf::from(path),
        head: Some(head.into()),
        branch: branch.map(str::to_string),
        is_main: false,
        is_bare: false,
        is_detached: false,
        is_locked: false,
        lock_reason: None,
        is_prunable: false,
        prune_reason: None,
        removal_pending: false,
    }
}

#[test]
fn worktree_rows_show_tags_and_missing_ones_cannot_be_chosen() {
    let missing = WorktreeItem::new(
        Worktree {
            is_prunable: true,
            prune_reason: Some("gone".into()),
            removal_pending: false,
            ..worktree("/dev/gone", "0123456789", Some("old"))
        },
        false,
    );
    assert!(!missing.item.is_enabled);
    assert!(missing.item.tags.iter().any(|tag| tag == "Missing"));
    let main =
        WorktreeItem::new(Worktree { is_main: true, ..worktree("/dev/orchard", "0123456789", Some("main")) }, true);
    assert_eq!(main.item.tags, ["Main"]);
    assert!(!main.is_linked());
    let detached = WorktreeItem::new(
        Worktree {
            is_detached: true,
            is_locked: true,
            lock_reason: Some("review".into()),
            ..worktree("/dev/review", "b72f0c15aa", None)
        },
        false,
    );
    assert_eq!(detached.item.detail.as_deref(), Some("b72f0c15 (detached)"));
    assert_eq!(detached.item.tags, ["Locked"]);
}

#[test]
fn a_repository_row_shows_its_path_with_the_platform_separator() {
    use crate::settings::RecentRepository;

    let entry =
        RecentRepository::new("C:/Users/ada/orchard/.git", "C:/Users/ada/orchard", "C:/Users/ada/orchard", None);
    let item = RepositoryItem::new(entry, false, None, false, None);
    let shown = "C:/Users/ada/orchard".replace('/', std::path::MAIN_SEPARATOR_STR);
    assert_eq!(item.item.subtitle.as_deref(), Some(shown.as_str()));
    assert_eq!(item.item.tooltip.as_deref(), Some(shown.as_str()));
}
