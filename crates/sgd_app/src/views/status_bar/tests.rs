//! View tests of the status row: the equivalents of the `shell` self-check's status steps (the progress after 150 ms,
//! Cancel acknowledged at once, "Cancelled", an error that survives an automatic refresh and Dismiss) and of the
//! notice checks of the updates area (the buttons' names, tooltips, place, trimming and
//! pressing), and the row's accessibility (one polite live region, named buttons).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::TestAppContext;
use sgd_workspace::commands::{CommandHandler, workspace_commands};
use sgd_workspace::operations::{NoticeAction, OperationError, OperationOptions};

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness};

fn open(cx: &mut TestAppContext, name: &str) -> (Sandbox, ViewHarness) {
    let sandbox = Sandbox::new(name);
    let checkout = sandbox.repository("orchard", &[("a.txt", "one\n")]);
    let view = ViewHarness::open(cx, &checkout);
    (sandbox, view)
}

fn operations(view: &mut ViewHarness) -> gpui::Entity<sgd_workspace::operations::OperationTracker> {
    view.shell.read_with(&view.cx, |shell, _| shell.operations().clone())
}

#[sgd_selfcheck_macros::view_test]
fn the_row_shows_the_checkout_path_with_the_folder_and_terminal_buttons_at_the_sidebars_edge(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_path");
    let path = view.bounds("status:path").expect("the path is drawn");
    let folder = view.bounds("status:folder").expect("the folder button is drawn");
    let terminal = view.bounds("status:terminal").expect("the terminal button is drawn");
    // The buttons sit at the end of the sidebar's column (382 px wide), under the repository chip, the path before them.
    assert!(path.right() <= folder.left());
    assert!(folder.right() <= terminal.left());
    assert!(terminal.right() <= gpui::px(382.), "the terminal button is inside the sidebar column: {terminal:?}");
    assert!(terminal.right() > gpui::px(360.));
    view.cx.simulate_mouse_move(folder.center(), None, gpui::Modifiers::none());
    view.draw();
    assert_eq!(view.bounds("status:folder"), Some(folder));
    // 24 px under the title.
    assert_eq!(folder.size.height, gpui::px(20.));
    assert!(path.top() >= gpui::px(44.) && path.bottom() <= gpui::px(68.));
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(gpui::Role::Button, "Open the checkout folder");
    tree.expect(gpui::Role::Button, "Open a terminal in the checkout");
    assert!(tree.unnamed_controls().is_empty(), "{}", tree.outline());
}

#[sgd_selfcheck_macros::view_test]
fn a_write_shows_busy_after_150_ms_and_cancel_is_acknowledged_at_once(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_busy");
    let operations = operations(&mut view);
    let operation = view
        .cx
        .update(|_, cx| {
            operations.update(cx, |tracker, cx| tracker.start("Fetching origin…", OperationOptions::WRITE, cx))
        })
        .expect("a write starts");
    view.draw();
    // Progress shows only after 150 ms, so short reads do not flash.
    assert!(view.bounds("status:busy").is_none());
    view.cx.executor().advance_clock(Duration::from_millis(160));
    view.settle();
    let busy = view.bounds("status:busy").expect("busy shows after 150 ms");
    let cancel = view.bounds("status:cancel").expect("a write can be cancelled");
    // Over the comparison, right of the sidebar's column; the path stays where it is.
    assert!(busy.left() > gpui::px(382.));
    assert!(cancel.left() > busy.right());
    assert!(view.bounds("status:path").is_some());
    // The row is a live region: assistive technology hears the operation.
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.outline().contains("Fetching origin…"), "{}", tree.outline());
    tree.expect(gpui::Role::Button, "Cancel");
    // Writes disable the commands that conflict with them.
    let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    let can_create = commands.read_with(&view.cx, |registry, cx| {
        registry.can_execute(sgd_workspace::commands::repository_commands::NEW_WORKTREE, cx)
    });
    assert!(!can_create, "a write disables the commands that would conflict with it");

    // Cancel is acknowledged synchronously: the token is cancelled and the row says so at once.
    view.click("status:cancel");
    assert!(operation.is_cancelled());
    view.draw();
    let text = view.shell.read_with(&view.cx, |shell, cx| shell.status().read(cx).busy_text().to_string());
    assert_eq!(text, "Cancelling…");
    assert!(view.bounds("status:cancel").is_none(), "Cancel goes once it was pressed");
    // Then the operation ends and the row reads Cancelled.
    view.cx.update(|_, cx| operations.update(cx, |tracker, cx| tracker.cancelled(operation.id(), cx)));
    view.settle();
    assert!(view.bounds("status:busy").is_none());
    let idle = view.shell.read_with(&view.cx, |shell, cx| shell.status().read(cx).idle_text().to_string());
    assert_eq!(idle, "Cancelled");
}

#[sgd_selfcheck_macros::view_test]
fn determinate_progress_shows_a_bar_and_its_percent(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_progress");
    let operations = operations(&mut view);
    let operation = view
        .cx
        .update(|_, cx| {
            operations.update(cx, |tracker, cx| tracker.start("Receiving objects…", OperationOptions::WRITE, cx))
        })
        .expect("a write starts");
    view.cx.executor().advance_clock(Duration::from_millis(160));
    view.settle();
    assert!(view.bounds("status:progress").is_none(), "no bar until Git reports progress");
    operation.report(None, Some(0.42));
    view.settle();
    let bar = view.bounds("status:progress").expect("the bar shows with progress");
    assert_eq!((f32::from(bar.size.width), f32::from(bar.size.height)), (120., 3.));
    let percent = view.shell.read_with(&view.cx, |shell, cx| shell.status().read(cx).progress_percent());
    assert_eq!(percent, "42%");
    let tree = A11yTree::of(&mut view.cx);
    let bar = tree.expect(gpui::Role::ProgressIndicator, "Progress");
    assert_eq!(bar.value.as_deref(), Some("42%"), "{}", tree.outline());
}

#[sgd_selfcheck_macros::view_test]
fn an_error_stays_until_dismissed_through_automatic_refreshes_and_details_shows_it_in_full(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_error");
    let operations = operations(&mut view);
    view.cx.update(|_, cx| {
        operations.update(cx, |tracker, cx| {
            tracker
                .report_error(OperationError::from_text("Push was rejected.\nhint: fetch first", Some("Pushing…")), cx)
        })
    });
    view.settle();
    let error = view.bounds("status:error").expect("the error shows over the comparison");
    assert!(error.left() > gpui::px(382.));
    assert!(view.bounds("status:details").is_some() && view.bounds("status:dismiss").is_some());
    // An automatic (background) refresh never clears it.
    let controller = view.shell.read_with(&view.cx, |shell, _| shell.workspace().clone());
    view.cx.update(|_, cx| controller.update(cx, |controller, cx| controller.refresh(true, cx)));
    view.settle();
    assert!(view.bounds("status:error").is_some(), "an error survives an automatic refresh");
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.outline().contains("Error: Push was rejected."), "{}", tree.outline());
    tree.expect(gpui::Role::Button, "Dismiss the error");
    tree.expect(gpui::Role::Button, "Details");

    // Details opens the full text in a dialog; the error stays behind it.
    view.click("status:details");
    let open = view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).is_open());
    assert!(open, "Details opens the message");
    view.press("escape");
    assert!(view.bounds("status:error").is_some());

    // Dismiss clears it.
    view.click("status:dismiss");
    view.settle();
    assert!(view.bounds("status:error").is_none());
    let has_error = operations.read_with(&view.cx, |tracker, _| tracker.has_error());
    assert!(!has_error);
}

#[sgd_selfcheck_macros::view_test]
fn a_notice_ends_with_quiet_buttons_that_have_names_and_tooltips_and_pressing_one_clears_the_notice_then_acts(
    cx: &mut TestAppContext,
) {
    let (_sandbox, mut view) = open(cx, "status_notice");
    let operations = operations(&mut view);
    let runs = Rc::new(Cell::new(0));
    let show = {
        let runs = runs.clone();
        NoticeAction::new("Show", move |_, _| runs.set(runs.get() + 1))
            .with_tooltip("Select the 2 new commits in History")
    };
    view.cx.update(|_, cx| {
        operations.update(cx, |tracker, cx| {
            tracker.show_notice(Some("Cherry-picked 2 commits to feature/x".into()), vec![show], cx)
        })
    });
    view.settle();
    let text = view.bounds("status:path").expect("the notice is drawn where the path was");
    let button = view.bounds("status:notice:0").expect("Show is drawn");
    // Right after the text, 6 px away, before the folder button.
    assert!((f32::from(button.left() - text.right()) - 6.).abs() <= 1.5, "{text:?} {button:?}");
    assert!(button.right() <= view.bounds("status:folder").unwrap().left());
    let tree = A11yTree::of(&mut view.cx);
    let node = tree.expect(gpui::Role::Button, "Show");
    assert_eq!(node.description.as_deref(), Some("Select the 2 new commits in History"), "{}", tree.outline());
    // The row's live region says what a screen reader should hear: the notice and its buttons.
    assert!(tree.outline().contains("Cherry-picked 2 commits to feature/x (Show)"), "{}", tree.outline());

    view.click("status:notice:0");
    view.settle();
    assert_eq!(runs.get(), 1, "pressing it runs it once");
    assert!(view.bounds("status:notice:0").is_none(), "and the notice goes");
    let notice = operations.read_with(&view.cx, |tracker, _| tracker.notice().cloned());
    assert_eq!(notice, None);
}

#[sgd_selfcheck_macros::view_test]
fn a_long_notice_trims_and_its_button_stays_whole_beside_it_at_the_minimum_window(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_long_notice");
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    let operations = operations(&mut view);
    let long = format!(
        "Cherry-picked 2 commits to {}-orchard-with-a-very-long-branch-name-{}",
        "x".repeat(40),
        "y".repeat(60)
    );
    view.cx.update(|_, cx| {
        operations.update(cx, |tracker, cx| {
            tracker.show_notice(Some(long.into()), vec![NoticeAction::new("Show", |_, _| {})], cx)
        })
    });
    view.settle();
    let text = view.bounds("status:path").unwrap();
    let show = view.bounds("status:notice:0").unwrap();
    let folder = view.bounds("status:folder").unwrap();
    assert!(show.right() <= folder.left() + gpui::px(0.5), "Show ends before the folder button");
    assert!(
        show.left() >= text.right() - gpui::px(0.5) && show.left() - text.right() <= gpui::px(10.),
        "{text:?} {show:?}"
    );
    assert!(show.size.width >= gpui::px(30.), "the button stays whole: {show:?}");
}

/// A notice with a short form says that where it has no room, and itself where it has; the tooltip and a screen reader
/// get the notice.
#[sgd_selfcheck_macros::view_test]
fn a_notice_without_room_gives_way_to_its_short_form(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_short_notice");
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    let operations = operations(&mut view);
    let long = "Downloaded 1 LFS file, 1 not downloaded. The server does not have the content of plan-2.bin";
    for (notice, button, short_shown) in [("Downloaded 1 LFS file", false, false), (long, true, true)] {
        let actions = if button { vec![NoticeAction::new("Download LFS files", |_, _| {})] } else { Vec::new() };
        view.cx.update(|_, cx| {
            operations.update(cx, |tracker, cx| {
                tracker.show_notice(Some(notice.into()), actions, cx);
                tracker.shorten_notice(notice, "1 not downloaded", cx);
            })
        });
        view.settle();
        assert_eq!(view.bounds("status:short").is_some(), short_shown, "{notice}");
        let tree = A11yTree::of(&mut view.cx);
        assert!(tree.outline().contains(notice), "{}", tree.outline());
    }
}

#[sgd_selfcheck_macros::view_test]
fn two_notice_buttons_stay_whole_beside_a_trimmed_text_at_the_minimum_window(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_two_buttons");
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    let operations = operations(&mut view);
    let actions = vec![NoticeAction::new("Download", |_, _| {}), NoticeAction::new("Skip this version", |_, _| {})];
    view.cx.update(|_, cx| {
        operations.update(cx, |tracker, cx| {
            tracker.show_notice(
                Some("Simple Git Desktop 0.35.0 is available, in more words than the row has room for".into()),
                actions,
                cx,
            )
        })
    });
    view.settle();
    let text = view.bounds("status:path").unwrap();
    let (first, second) = (view.bounds("status:notice:0").unwrap(), view.bounds("status:notice:1").unwrap());
    let folder = view.bounds("status:folder").unwrap();
    // The text gives way; each button keeps its label's width plus 6 px of padding each side, 2 px apart.
    assert!(first.size.width >= gpui::px(50.) && second.size.width >= gpui::px(50.), "{first:?} {second:?}");
    assert_eq!(f32::from(second.left() - first.right()), 2.);
    assert!(first.left() >= text.right() - gpui::px(0.5), "{text:?} {first:?}");
    assert!(second.right() <= folder.left() + gpui::px(0.5), "{second:?} {folder:?}");
    let sidebar = f32::from(text.left()) + f32::from(text.size.width) + f32::from(first.size.width);
    assert!(sidebar < 382., "the whole left part stays in the sidebar's column");
}

#[sgd_selfcheck_macros::view_test]
fn the_folder_and_terminal_buttons_run_their_commands(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_launch");
    // Never launch a real file manager or terminal from a test: the handlers are replaced by recorders.
    let launched = Rc::new(Cell::new(0));
    let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    for id in [workspace_commands::OPEN_FOLDER, workspace_commands::OPEN_TERMINAL] {
        let launched = launched.clone();
        view.cx.update(|_, cx| {
            commands.update(cx, |commands, cx| {
                commands.set_handler(id, CommandHandler::new(move |_, _| launched.set(launched.get() + 1)), cx)
            })
        });
    }
    view.click("status:folder");
    view.click("status:terminal");
    assert_eq!(launched.get(), 2);
}

#[sgd_selfcheck_macros::view_test]
fn an_error_can_have_a_button_that_does_something_about_it(cx: &mut TestAppContext) {
    let (_sandbox, mut view) = open(cx, "status_error_action");
    let operations = operations(&mut view);
    let pressed = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = pressed.clone();
    view.cx.update(|_, cx| {
        operations.update(cx, |tracker, cx| {
            tracker.report_error(OperationError::from_text("Git did not switch to side.", None), cx);
            let action = sgd_workspace::operations::NoticeAction::new("Bring them back", move |_, _| {
                counter.set(counter.get() + 1)
            });
            tracker.offer(action.with_tooltip("Apply the stash"), cx);
        })
    });
    view.settle();
    A11yTree::of(&mut view.cx).expect(gpui::Role::Button, "Bring them back");
    view.click("status:error-action");
    view.settle();
    assert_eq!(pressed.get(), 1);
    assert!(view.bounds("status:error").is_none() && view.bounds("status:error-action").is_none());
}
