//! View tests of the band of an interrupted merge: each state, its buttons, and that a question and the write both look
//! at the merge as it is then.

use std::path::{Path, PathBuf};

use gpui::TestAppContext;
use sgd_workspace::dialogs::{AnyDialog, ConfirmationDialog, DialogDefault, DialogModel as _};
use sgd_workspace::workflow::interrupted_merge_text;

use crate::controls::a11y::testing::A11yTree;
use crate::views::probe::UiBounds;
use crate::views::test_support::{Sandbox, ViewHarness, common, primary};
use common::run;

/// main and `side` went apart; merging `side` died at the step `step`, as a killed process does.
fn interrupted(name: &str, side: &str, step: &'static str) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(name);
    let checkout = sandbox.repository("found", &[("base.txt", "base\n")]);
    run(&checkout, &["switch", "--quiet", "-c", side]);
    sandbox.write(&checkout, "added.txt", "side\n");
    sandbox.write(&checkout, "extra.txt", "side\n");
    sandbox.commit(&checkout, "Side");
    run(&checkout, &["switch", "--quiet", "main"]);
    sandbox.write(&checkout, "mine.txt", "main\n");
    sandbox.commit(&checkout, "Main");
    let git = sgd_core::Git::native(Vec::new());
    let location = git.open(&checkout).unwrap();
    let head = run(&checkout, &["rev-parse", "HEAD"]).trim().to_string();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| (at == step).then_some(true))));
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.merge_branch(&location, "main", &head, side, None, &sgd_core::Cancel::new())
    }));
    sgd_core::native_write::set_failpoint(None);
    assert!(died.is_err(), "the merge did not reach {step}");
    let _ = std::fs::remove_file(checkout.join(".git/index.lock"));
    (sandbox, checkout)
}

/// The index is the merge's, `MERGE_HEAD` is not there.
fn restorable(name: &str) -> (Sandbox, PathBuf) {
    interrupted(name, "side", "merge:index-saved")
}

fn note(checkout: &Path) -> PathBuf {
    checkout.join(".git/sgd-merging")
}

fn merging(checkout: &Path) -> bool {
    checkout.join(".git/MERGE_HEAD").exists()
}

fn drawn(view: &mut ViewHarness, probe: &'static str) -> bool {
    view.wait_until(move |_, cx| cx.try_global::<UiBounds>().is_some_and(|probes| probes.get(probe).is_some()))
}

fn open(cx: &mut TestAppContext, checkout: &Path) -> ViewHarness {
    let mut view = ViewHarness::open(cx, checkout);
    assert!(drawn(&mut view, "interrupted-merge:text"), "the band did not appear");
    view.settle();
    view
}

fn said(view: &mut ViewHarness) -> String {
    let banner = view.shell.read_with(&view.cx, |shell, _| shell.interrupted_merge().clone());
    banner.read_with(&view.cx, |banner, _| banner.merge().map(interrupted_merge_text).unwrap_or_default())
}

fn buttons(view: &mut ViewHarness) -> Vec<&'static str> {
    ["continue", "forget", "merge-again", "dismiss"]
        .into_iter()
        .filter(|name| view.bounds(&format!("interrupted-merge:{name}")).is_some())
        .collect()
}

fn gone(view: &mut ViewHarness) -> bool {
    let banner = view.shell.read_with(&view.cx, |shell, _| shell.interrupted_merge().clone());
    let done = view.wait_until(move |_, cx| banner.read(cx).merge().is_none());
    view.settle();
    done && view.bounds("interrupted-merge:text").is_none()
}

/// The question that is open, once it has read the merge: its words and whether its action can be taken.
fn question(view: &mut ViewHarness, after: Option<gpui::EntityId>) -> (AnyDialog, gpui::EntityId, String, bool) {
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let current = dialogs.clone();
    assert!(
        view.wait_until(move |_, cx| {
            let dialog = current.read(cx).current().and_then(|dialog| dialog.downcast::<ConfirmationDialog>());
            dialog
                .is_some_and(|model| Some(model.entity_id()) != after && !model.read(cx).message.starts_with("Reading"))
        }),
        "no question"
    );
    view.settle();
    let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    let model = dialog.downcast::<ConfirmationDialog>().unwrap();
    let (message, ready) = model.read_with(&view.cx, |model, cx| (model.message.to_string(), model.can_accept(cx)));
    (dialog, model.entity_id(), message, ready)
}

fn accept(view: &mut ViewHarness, dialog: &AnyDialog) {
    view.cx.update(|_, cx| dialog.accept(cx));
}

#[sgd_selfcheck_macros::view_test]
fn a_restorable_merge_is_continued_with_the_keyboard(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = restorable("interrupted_continue");
    let mut view = open(cx, &checkout);
    assert_eq!(said(&mut view), "The merge of side was interrupted. If you commit now, side won't count as merged.");
    assert_eq!(buttons(&mut view), ["continue", "forget"]);
    assert!(!merging(&checkout), "a look changed something");
    assert!(view.tab_to("Forget…"));
    view.press("shift-tab");
    assert_eq!(view.focused_name().as_deref(), Some("Continue merge"));
    view.press("enter");
    assert!(view.wait_until(|_, _| merging(&checkout) && !note(&checkout).exists()), "not continued");
    assert!(gone(&mut view));
    assert!(drawn(&mut view, "merge:abort"), "the merge in progress is not shown");
}

#[sgd_selfcheck_macros::view_test]
fn forgetting_asks_first_and_changes_no_file(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = restorable("interrupted_forget");
    let mut view = open(cx, &checkout);
    let index = std::fs::read(checkout.join(".git/index")).unwrap();
    view.click("interrupted-merge:forget");
    let (dialog, _, message, ready) = question(&mut view, None);
    assert_eq!(message, "Forget the merge of side? No file changes. If you commit then, side won't count as merged.");
    assert!(ready);
    dialog.downcast::<ConfirmationDialog>().unwrap().read_with(&view.cx, |dialog, _| {
        assert_eq!(dialog.dialog().primary_text.as_ref(), "Forget merge");
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
    });
    // Enter, on Cancel, keeps it.
    view.press("enter");
    assert!(view.wait_until(|workspace, cx| !workspace.shell().read(cx).dialogs().read(cx).is_open()));
    assert!(note(&checkout).exists());
    view.click("interrupted-merge:forget");
    let (dialog, ..) = question(&mut view, None);
    accept(&mut view, &dialog);
    assert!(view.wait_until(|_, _| !note(&checkout).exists()), "not forgotten");
    assert!(gone(&mut view));
    assert!(!merging(&checkout));
    assert_eq!(std::fs::read(checkout.join(".git/index")).unwrap(), index);
}

#[sgd_selfcheck_macros::view_test]
fn continue_asks_when_the_staged_changes_are_different(cx: &mut TestAppContext) {
    let (sandbox, checkout) = restorable("interrupted_index_changed");
    sandbox.write(&checkout, "added.txt", "changed by hand\n");
    run(&checkout, &["add", "added.txt"]);
    let mut view = open(cx, &checkout);
    assert_eq!(said(&mut view), "The merge of side was interrupted, and the staged changes are different since then.");
    assert_eq!(buttons(&mut view), ["continue", "forget"]);
    view.click("interrupted-merge:continue");
    let (dialog, _, message, ready) = question(&mut view, None);
    assert_eq!(
        message,
        "Continue the merge of side? Your staged changes stay as they are now and become part of the merge. Check \
         them before you commit."
    );
    assert!(ready && !merging(&checkout));
    accept(&mut view, &dialog);
    assert!(view.wait_until(|_, _| merging(&checkout)), "not continued");
    assert!(gone(&mut view));
    assert_eq!(std::fs::read_to_string(checkout.join("added.txt")).unwrap(), "changed by hand\n");
}

#[sgd_selfcheck_macros::view_test]
fn a_merge_committed_alone_is_merged_again_by_the_merge_command(cx: &mut TestAppContext) {
    let (sandbox, checkout) = restorable("interrupted_committed_alone");
    sandbox.commit(&checkout, "The files of side");
    let id = run(&checkout, &["rev-parse", "HEAD"]).trim()[..8].to_string();
    let mut view = open(cx, &checkout);
    assert_eq!(
        said(&mut view),
        format!("The changes of side were committed as {id}, but side doesn't count as merged.")
    );
    assert_eq!(buttons(&mut view), ["merge-again", "dismiss"]);
    view.click("interrupted-merge:merge-again");
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let asked = dialogs.clone();
    assert!(view.wait_until(move |_, cx| asked.read(cx).is_open()), "Merge again did not ask");
    let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    dialog.downcast::<ConfirmationDialog>().unwrap().read_with(&view.cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Merge side into main?");
    });
    assert!(note(&checkout).exists(), "nothing runs before the merge is confirmed");
    accept(&mut view, &dialog);
    let merged = checkout.clone();
    assert!(view.wait_until(move |_, _| !note(&merged).exists()), "not merged");
    assert!(gone(&mut view));
    run(&checkout, &["rev-parse", "HEAD^2"]);
}

#[sgd_selfcheck_macros::view_test]
fn a_merge_committed_alone_can_be_dismissed(cx: &mut TestAppContext) {
    let (sandbox, checkout) = restorable("interrupted_dismiss");
    sandbox.commit(&checkout, "The files of side");
    let head = run(&checkout, &["rev-parse", "HEAD"]);
    let mut view = open(cx, &checkout);
    view.click("interrupted-merge:dismiss");
    assert!(view.wait_until(|_, _| !note(&checkout).exists()), "not dismissed");
    assert!(gone(&mut view));
    assert_eq!(run(&checkout, &["rev-parse", "HEAD"]), head);
}

#[sgd_selfcheck_macros::view_test]
fn a_merge_that_changed_nothing_in_the_index_names_its_files(cx: &mut TestAppContext) {
    // The files are written, the index is the old one.
    let (_sandbox, checkout) = interrupted("interrupted_files", "side", "index:install");
    let mut view = open(cx, &checkout);
    assert_eq!(said(&mut view), "The merge of side was interrupted. Check these files: added.txt and 1 more.");
    assert_eq!(buttons(&mut view), ["dismiss"]);
    view.click("interrupted-merge:dismiss");
    assert!(view.wait_until(|_, _| !note(&checkout).exists()));
    assert!(gone(&mut view));
    assert!(checkout.join("added.txt").exists(), "Dismiss took a file away");
}

#[sgd_selfcheck_macros::view_test]
fn a_merge_that_left_nothing_says_so(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = interrupted("interrupted_nothing", "side", "index:install");
    for file in ["added.txt", "extra.txt"] {
        std::fs::remove_file(checkout.join(file)).unwrap();
    }
    let mut view = open(cx, &checkout);
    assert_eq!(said(&mut view), "The merge of side was interrupted. None of its changes are left in the files.");
    assert_eq!(buttons(&mut view), ["dismiss"]);
}

#[sgd_selfcheck_macros::view_test]
fn a_note_that_cannot_be_read_can_be_dismissed(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = restorable("interrupted_unreadable");
    std::fs::write(note(&checkout), "sgd-merging 1\nhost").unwrap();
    let mut view = open(cx, &checkout);
    assert_eq!(
        said(&mut view),
        "A note about an interrupted merge can't be read. Check your changes before you commit."
    );
    assert_eq!(buttons(&mut view), ["dismiss"]);
    view.click("interrupted-merge:dismiss");
    assert!(view.wait_until(|_, _| !note(&checkout).exists()));
    assert!(gone(&mut view));
}

#[sgd_selfcheck_macros::view_test]
fn a_merge_of_another_computer_is_named_and_cancel_is_the_default(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = restorable("interrupted_elsewhere");
    let text = std::fs::read_to_string(note(&checkout)).unwrap();
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| if line.starts_with("host ") { "host buildbox".to_string() } else { line.to_string() })
        .collect();
    std::fs::write(note(&checkout), lines.join("\n")).unwrap();
    let mut view = open(cx, &checkout);
    let first = "This merge was started on buildbox and may still be running there.";
    assert!(said(&mut view).starts_with(first), "{}", said(&mut view));
    for button in ["continue", "forget"] {
        view.click(&format!("interrupted-merge:{button}"));
        let (dialog, _, message, ready) = question(&mut view, None);
        assert!(ready && message.starts_with(first), "{message}");
        dialog.downcast::<ConfirmationDialog>().unwrap().read_with(&view.cx, |dialog, _| {
            assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
        });
        view.press("enter");
        assert!(view.wait_until(|workspace, cx| !workspace.shell().read(cx).dialogs().read(cx).is_open()));
        assert!(note(&checkout).exists() && !merging(&checkout), "Enter did {button}");
    }
}

/// The note went between the band's read and the click: the question finds that, and offers nothing.
#[sgd_selfcheck_macros::view_test]
fn a_question_reads_the_merge_again_as_it_opens(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = restorable("interrupted_reread_open");
    let mut view = open(cx, &checkout);
    std::fs::remove_file(note(&checkout)).unwrap();
    view.click("interrupted-merge:forget");
    let (_, _, message, ready) = question(&mut view, None);
    assert_eq!(message, "The interrupted merge changed since it was shown. Nothing was changed.");
    assert!(!ready);
    // What was read behind the question is what it shows, not the words it opened with.
    let shown = A11yTree::of(&mut view.cx).outline();
    assert!(shown.contains(&message), "{shown}");
    view.press("escape");
    assert!(gone(&mut view), "the band still shows what is not there");
}

/// Staged changes while the question was open: nothing is forgotten, and it asks again and says why.
#[sgd_selfcheck_macros::view_test]
fn the_write_refuses_a_merge_that_changed_under_the_question(cx: &mut TestAppContext) {
    let (sandbox, checkout) = restorable("interrupted_reread_write");
    let mut view = open(cx, &checkout);
    view.click("interrupted-merge:forget");
    let (dialog, first, ..) = question(&mut view, None);
    sandbox.write(&checkout, "added.txt", "changed by hand\n");
    run(&checkout, &["add", "added.txt"]);
    accept(&mut view, &dialog);
    let (dialog, _, _, ready) = question(&mut view, Some(first));
    assert!(ready);
    assert!(note(&checkout).exists(), "a merge that had changed was forgotten");
    dialog.downcast::<ConfirmationDialog>().unwrap().read_with(&view.cx, |dialog, _| {
        assert!(dialog.dialog().has_error());
    });
    accept(&mut view, &dialog);
    assert!(view.wait_until(|_, _| !note(&checkout).exists()));
}

/// Commit while the band offers Continue: the engine puts the merge back in progress and commits nothing; both are seen.
#[sgd_selfcheck_macros::view_test]
fn a_commit_over_a_restorable_merge_shows_the_merge_and_says_so(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = restorable("interrupted_commit");
    let head = run(&checkout, &["rev-parse", "HEAD"]);
    let mut view = open(cx, &checkout);
    let composer = view.shell.read_with(&view.cx, |shell, _| shell.composer().clone());
    let ready = composer.clone();
    assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
    composer.update(&mut view.cx, |composer, cx| composer.request_message_focus(cx));
    view.settle();
    view.cx.simulate_input("An ordinary commit");
    view.press(&format!("{}-enter", primary()));
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let failed = operations.clone();
    assert!(view.wait_until(move |_, cx| failed.read(cx).has_error()), "nothing is said");
    let said = operations.read_with(&view.cx, |tracker, _| {
        tracker.error().map(|error| format!("{} {}", error.summary, error.details)).unwrap_or_default()
    });
    assert!(said.contains("A merge of 'side' was interrupted. It is in progress again"), "{said}");
    assert!(drawn(&mut view, "merge:abort"), "the merge in progress is not shown");
    assert!(gone(&mut view));
    assert_eq!(run(&checkout, &["rev-parse", "HEAD"]), head);
}
