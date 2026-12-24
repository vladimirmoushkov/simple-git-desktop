//! View tests of the band of a merge in progress and of its "Abort merge" dialog.

use std::path::{Path, PathBuf};

use gpui::{Entity, TestAppContext};
use sgd_workspace::commands::{CommandRegistry, merge_commands as ids};
use sgd_workspace::dialogs::{AnyDialog, DialogDefault, DialogModel as _};
use sgd_workspace::workflow::{AbortMergeDialog, MergeLoss};

use crate::controls::a11y::testing::A11yTree;
use crate::views::probe::UiBounds;
use crate::views::test_support::{Sandbox, ViewHarness, common, primary};
use common::run;

/// main and side both changed f.txt, so merging side stops; the merge added `extra` new files cleanly.
fn stopped(name: &str, extra: usize) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(name);
    let checkout = sandbox.init("found");
    sandbox.write(&checkout, "f.txt", "base\n");
    sandbox.write(&checkout, "kept.txt", "kept\n");
    sandbox.commit(&checkout, "Base");
    run(&checkout, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(&checkout, "f.txt", "side\n");
    for n in 0..extra {
        sandbox.write(&checkout, &format!("generated/file-{n:02}.txt"), "side\n");
    }
    sandbox.commit(&checkout, "Side");
    run(&checkout, &["switch", "--quiet", "main"]);
    sandbox.write(&checkout, "f.txt", "main\n");
    sandbox.commit(&checkout, "Main");
    // The app's own engine merges: the checks' `run` leaves no `AUTO_MERGE`, without which every file counts.
    let git = sgd_core::Git::native(Vec::new());
    let location = git.open(&checkout).unwrap();
    let head = run(&checkout, &["rev-parse", "HEAD"]).trim().to_string();
    let merge = git.merge_branch(&location, "main", &head, "side", None, &sgd_core::Cancel::new());
    assert!(merge.is_err() && checkout.join(".git/MERGE_HEAD").exists(), "the merge should stop: {merge:?}");
    (sandbox, checkout)
}

/// A resolution of f.txt, and new content staged into the first `extra` files: what Abort would lose.
fn resolve(checkout: &Path, extra: usize) {
    std::fs::write(checkout.join("f.txt"), "resolved by hand\n").unwrap();
    run(checkout, &["add", "f.txt"]);
    for n in 0..extra {
        std::fs::write(checkout.join(format!("generated/file-{n:02}.txt")), "changed by hand\n").unwrap();
    }
    run(checkout, &["add", "-A"]);
}

fn open(cx: &mut TestAppContext, checkout: &Path) -> ViewHarness {
    let mut view = ViewHarness::open(cx, checkout);
    assert!(
        view.wait_until(|_, cx| cx.try_global::<UiBounds>().is_some_and(|probes| probes.get("merge:abort").is_some())),
        "the band did not appear"
    );
    view.settle();
    view
}

/// The open dialog, once its count has ended.
fn counted(view: &mut ViewHarness) -> (Entity<AbortMergeDialog>, AnyDialog) {
    let open =
        |view: &ViewHarness| view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).current().cloned());
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open()),
        "Abort did not ask"
    );
    let dialog = open(view).unwrap();
    let model = dialog.downcast::<AbortMergeDialog>().expect("Abort merge");
    assert!(view.wait_until(|_, cx| *model.read(cx).loss() != MergeLoss::Counting), "the count did not end");
    view.settle();
    (model, dialog)
}

fn merging(checkout: &Path) -> bool {
    checkout.join(".git/MERGE_HEAD").exists()
}

#[sgd_selfcheck_macros::view_test]
fn abort_of_a_merge_that_loses_nothing_says_so_and_puts_the_files_back(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("merge_abort_clean", 2);
    std::fs::write(checkout.join("kept.txt"), "not staged\n").unwrap();
    let mut view = open(cx, &checkout);
    view.click("merge:abort");
    let (model, dialog) = counted(&mut view);
    model.read_with(&view.cx, |dialog, cx| {
        assert_eq!(dialog.dialog().title.as_ref(), "Abort merge");
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Abort merge", "{:?}", dialog.paths());
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
        assert_eq!(
            dialog.message(),
            "The files go back to how they were before the merge. Changes you had not staged stay."
        );
        assert!(dialog.can_accept(cx));
    });
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, _| !merging(&checkout)), "the merge was not aborted");
    view.settle();
    assert!(view.bounds("merge:abort").is_none(), "the band is gone");
    assert_eq!(std::fs::read_to_string(checkout.join("f.txt")).unwrap(), "main\n");
    assert_eq!(std::fs::read_to_string(checkout.join("kept.txt")).unwrap(), "not staged\n");
}

#[sgd_selfcheck_macros::view_test]
fn abort_names_what_would_be_lost_and_the_keyboard_scrolls_the_list(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("merge_abort_lost", 14);
    resolve(&checkout, 14);
    let mut view = open(cx, &checkout);
    // Tab reaches the band's button; Enter asks; Escape keeps the merge.
    assert!(view.tab_to("Abort…"));
    assert_eq!(view.ringed(&["merge:abort"]), Some("merge:abort"));
    view.press("enter");
    let (model, _) = counted(&mut view);
    model.read_with(&view.cx, |dialog, _| {
        assert_eq!(dialog.paths().len(), 15, "{:?}", dialog.paths());
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Abort and lose these changes");
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
        assert_eq!(dialog.message(), "These files have changes that would be lost for good:");
    });
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(gpui::Role::Label, "and 5 more");
    // Shift+Tab from Cancel reaches the list, and End brings the last file into view.
    let last = "generated/file-13.txt";
    let drawn = |view: &mut ViewHarness| {
        A11yTree::of(&mut view.cx).all(gpui::Role::ListItem).iter().any(|node| node.name() == last)
    };
    assert!(!drawn(&mut view), "the fifteenth file should be out of view");
    view.press("shift-tab");
    assert!(view.bounds("abort-merge:list").is_some());
    view.press("end");
    view.settle();
    assert!(drawn(&mut view), "End did not scroll the list");
    view.press("tab");
    // Enter on Cancel, which has the focus, changes nothing.
    view.press("enter");
    assert!(view.wait_until(|workspace, cx| !workspace.shell().read(cx).dialogs().read(cx).is_open()));
    assert!(merging(&checkout));
    view.click("merge:abort");
    counted(&mut view);
    view.press("escape");
    view.settle();
    assert!(merging(&checkout));
    // All fifteen are agreed to, also the five behind "and 5 more".
    view.click("merge:abort");
    let (_, dialog) = counted(&mut view);
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, _| !merging(&checkout)), "the merge was not aborted");
    view.settle();
    assert!(run(&checkout, &["status", "--porcelain"]).trim().is_empty());
}

#[sgd_selfcheck_macros::view_test]
fn abort_shows_the_new_list_when_there_is_more_to_lose_by_then(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("merge_abort_more", 1);
    let mut view = open(cx, &checkout);
    view.click("merge:abort");
    let (model, dialog) = counted(&mut view);
    assert!(model.read_with(&view.cx, |dialog, _| dialog.paths().is_empty()));
    resolve(&checkout, 1);
    view.cx.update(|_, cx| dialog.accept(cx));
    // Refused with nothing changed; a second dialog shows the list, and nothing is retried.
    let first = model.entity_id();
    assert!(view.wait_until(|workspace, cx| {
        let current = workspace.shell().read(cx).dialogs().read(cx).current().cloned();
        current.and_then(|dialog| dialog.downcast::<AbortMergeDialog>()).is_some_and(|now| now.entity_id() != first)
    }));
    let (model, _) = counted(&mut view);
    model.read_with(&view.cx, |dialog, _| {
        assert_eq!(dialog.paths().len(), 2, "{:?}", dialog.paths());
        assert!(dialog.dialog().has_error());
    });
    assert!(merging(&checkout));
    view.settle();
    let (said, buttons) = (view.bounds("dialog:status").unwrap(), view.bounds("dialog:buttons").unwrap());
    assert!(said.right() <= buttons.left(), "the sentence runs under the buttons: {said:?} {buttons:?}");
    let status = view.shell.read_with(&view.cx, |shell, _| shell.status().clone());
    assert_ne!(status.read_with(&view.cx, |status, _| status.idle_text().to_string()), "Merge aborted");
}

#[sgd_selfcheck_macros::view_test]
fn abort_is_not_offered_to_confirm_when_the_count_fails(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("merge_abort_uncounted", 0);
    let mut view = open(cx, &checkout);
    // The merge ends behind the app's back: there is nothing to count.
    std::fs::remove_file(checkout.join(".git/MERGE_HEAD")).unwrap();
    let registry: Entity<CommandRegistry> = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
    assert!(registry.read_with(&view.cx, |commands, cx| commands.can_execute(ids::ABORT, cx)));
    view.click("merge:abort");
    let (model, _) = counted(&mut view);
    model.read_with(&view.cx, |dialog, cx| {
        assert!(matches!(dialog.loss(), MergeLoss::Failed(_)), "{:?}", dialog.loss());
        assert!(dialog.message().starts_with("What would be lost could not be counted"), "{}", dialog.message());
        assert!(!dialog.can_accept(cx));
    });
}

/// The row and the band say "resolve, then commit": that works, and the commit has both parents.
#[sgd_selfcheck_macros::view_test]
fn a_resolved_merge_is_finished_with_commit(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("merge_commit", 1);
    std::fs::write(checkout.join("f.txt"), "both\n").unwrap();
    run(&checkout, &["add", "f.txt"]);
    let mut view = open(cx, &checkout);
    let composer = view.shell.read_with(&view.cx, |shell, _| shell.composer().clone());
    let ready = composer.clone();
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    composer.update(&mut view.cx, |composer, cx| composer.request_message_focus(cx));
    view.settle();
    // Git's prepared message is in the box; the person's own replaces it.
    let offered = composer.clone();
    assert!(common::pump(&mut view.cx, move |cx| {
        offered.read_with(cx, |composer, _| composer.message().starts_with("Merge branch "))
    }));
    view.settle();
    view.press(&format!("{}-a", primary()));
    view.cx.simulate_input("Merge side");
    view.press(&format!("{}-enter", primary()));
    assert!(view.wait_until(|_, _| !merging(&checkout)), "Commit did not finish the merge");
    view.settle();
    assert!(view.bounds("merge:abort").is_none(), "the band is gone");
    run(&checkout, &["rev-parse", "HEAD^2"]);
    assert_eq!(run(&checkout, &["log", "-1", "--format=%s"]).trim(), "Merge side");
}

/// A dialog opens over whatever tooltip is up or about to be: the tooltip goes.
#[sgd_selfcheck_macros::view_test]
fn a_dialog_takes_the_tooltip_of_what_is_behind_it(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("merge_tooltip", 0);
    let mut view = open(cx, &checkout);
    let button = view.bounds("merge:abort").unwrap().center();
    let shown = |view: &mut ViewHarness| {
        view.cx.executor().advance_clock(std::time::Duration::from_millis(700));
        view.cx.run_until_parked();
        view.settle();
        view.bounds("tooltip:text").is_some()
    };
    view.cx.simulate_mouse_move(button, None, gpui::Modifiers::none());
    assert!(shown(&mut view), "the button has no tooltip to begin with");
    // Clicked before the tooltip came: the pointer rests where the button is, now behind the dialog.
    view.cx.simulate_mouse_move(gpui::point(gpui::px(1.), gpui::px(1.)), None, gpui::Modifiers::none());
    assert!(!shown(&mut view));
    view.click("merge:abort");
    counted(&mut view);
    assert!(!shown(&mut view), "a tooltip stands over the dialog");
    // The dialog's own tooltips still come.
    view.press("escape");
    view.settle();
    view.cx.simulate_mouse_move(gpui::point(button.x - gpui::px(1.), button.y), None, gpui::Modifiers::none());
    assert!(shown(&mut view), "no tooltip after the dialog");
}

/// A merge cancelled while its hook runs stays in progress. The band comes without a refresh by hand, Git's message is
/// in the box, and the status row says so in a notice: the person asked for the stop, so it is no error. The status row offers no Cancel for a merge,
/// so the token is cancelled directly: this is how the engine's answer is shown.
#[sgd_selfcheck_macros::view_test]
fn a_merge_cancelled_in_a_hook_shows_the_merge_and_says_what_to_do(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_cancel_hook");
    let checkout = sandbox.repository("found", &[("f.txt", "base\n")]);
    run(&checkout, &["branch", "side"]);
    sandbox.write(&checkout, "mine.txt", "mine\n");
    sandbox.commit(&checkout, "Mine");
    run(&checkout, &["switch", "--quiet", "side"]);
    sandbox.write(&checkout, "theirs.txt", "theirs\n");
    sandbox.commit(&checkout, "Theirs");
    run(&checkout, &["switch", "--quiet", "main"]);
    let hook = sandbox.write(&checkout, ".git/hooks/pre-merge-commit", "#!/bin/sh\n: > .git/started\nsleep 20\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = hook;

    let mut view = ViewHarness::open(cx, &checkout);
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let (found, _cancel) = view.cancel_write_when(checkout.join(".git/started"));
    // The branch flyout with the keyboard: find the branch, Tab to its Merge button.
    view.press(&format!("{}-shift-b", primary()));
    view.settle();
    view.cx.simulate_input("side");
    view.settle();
    view.press("tab");
    view.press("enter");
    assert!(view.wait_until(|_, cx| dialogs.read(cx).is_open()), "Merge did not ask");
    let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, cx| operations.read(cx).notice().is_some()), "nothing is said");
    assert!(found.get() && checkout.join(".git/started").exists(), "the hook did not run");
    assert!(
        view.wait_until(|_, cx| cx.try_global::<UiBounds>().is_some_and(|probes| probes.get("merge:abort").is_some())),
        "the band did not appear"
    );
    assert!(merging(&checkout));
    let composer = view.shell.read_with(&view.cx, |shell, _| shell.composer().clone());
    assert!(
        common::pump(&mut view.cx, move |cx| {
            composer.read_with(cx, |composer, _| composer.message().starts_with("Merge branch "))
        }),
        "Git's message is not offered"
    );
    view.settle();
    let said = operations.read_with(&view.cx, |tracker, _| tracker.notice().cloned());
    let said = said.expect("the sentence did not stay");
    assert_eq!(said.as_ref(), "Merge cancelled before the commit.");
    assert!(operations.read_with(&view.cx, |tracker, _| !tracker.has_error()), "a Cancel is no failure");
}

/// Another resolution staged while the question was open: nothing is aborted, the question is asked again and says why.
#[sgd_selfcheck_macros::view_test]
fn abort_of_a_merge_resolved_otherwise_meanwhile_asks_again(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("merge_abort_changed", 0);
    resolve(&checkout, 0);
    let mut view = open(cx, &checkout);
    view.click("merge:abort");
    let (model, dialog) = counted(&mut view);
    std::fs::write(checkout.join("f.txt"), "resolved otherwise\n").unwrap();
    run(&checkout, &["add", "f.txt"]);
    view.cx.update(|_, cx| dialog.accept(cx));
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let first = model.entity_id();
    assert!(
        view.wait_until(|_, cx| {
            let current = dialogs.read(cx).current().and_then(|dialog| dialog.downcast::<AbortMergeDialog>());
            current.is_some_and(|model| model.entity_id() != first)
        }),
        "it did not ask again"
    );
    assert!(merging(&checkout));
    assert_eq!(std::fs::read_to_string(checkout.join("f.txt")).unwrap(), "resolved otherwise\n");
    let (model, dialog) = counted(&mut view);
    model.read_with(&view.cx, |model, _| {
        assert_eq!(model.dialog().error.as_deref(), Some("The merge changed since it was shown. Nothing was changed."));
    });
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, _| !merging(&checkout)), "the merge was not aborted");
}
