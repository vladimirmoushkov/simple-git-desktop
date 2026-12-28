//! Port of `OperationTrackerTests` (tests/SimpleGit.Workspace.Tests/ShellTests.cs) and `OperationErrorTests`'
//! headline test. GPUI's test executor plays the C# `ManualTime`: `advance_clock` then `run_until_parked`.

use super::*;
use futures::FutureExt as _;
use gpui::TestAppContext;

fn new_tracker(cx: &mut TestAppContext) -> Entity<OperationTracker> {
    cx.new(OperationTracker::new)
}

fn start(
    tracker: &Entity<OperationTracker>,
    text: &str,
    options: OperationOptions,
    cx: &mut TestAppContext,
) -> OperationHandle {
    let text = text.to_string();
    tracker.update(cx, |t, cx| t.start(text, options, cx)).expect("start")
}

fn advance(cx: &mut TestAppContext, milliseconds: u64) {
    cx.executor().advance_clock(Duration::from_millis(milliseconds));
    cx.run_until_parked();
}

fn read<R>(tracker: &Entity<OperationTracker>, cx: &mut TestAppContext, f: impl FnOnce(&OperationTracker) -> R) -> R {
    tracker.read_with(cx, |t, _| f(t))
}

fn complete(
    tracker: &Entity<OperationTracker>,
    handle: &OperationHandle,
    notice: Option<&str>,
    cx: &mut TestAppContext,
) {
    let notice = notice.map(|n| SharedString::from(n.to_string()));
    tracker.update(cx, |t, cx| t.complete(handle.id(), notice, Vec::new(), cx));
}

fn current(tracker: &Entity<OperationTracker>, cx: &mut TestAppContext) -> Option<OperationId> {
    read(tracker, cx, |t| t.current().map(Operation::id))
}

#[gpui::test]
fn progress_becomes_visible_only_after_150_ms(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let operation = start(&tracker, "Fetching origin…", OperationOptions::READ, cx);
    assert!(read(&tracker, cx, |t| t.is_busy()));
    assert_eq!(current(&tracker, cx), Some(operation.id()));
    assert!(!read(&tracker, cx, |t| t.is_progress_visible()));
    advance(cx, 149);
    assert!(!read(&tracker, cx, |t| t.is_progress_visible()));
    advance(cx, 1);
    assert!(read(&tracker, cx, |t| t.is_progress_visible()));
    complete(&tracker, &operation, None, cx);
    assert!(!read(&tracker, cx, |t| t.is_busy()));
    assert!(!read(&tracker, cx, |t| t.is_progress_visible()));
}

#[gpui::test]
fn a_short_operation_never_shows_progress(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let operation = start(&tracker, "Reading status…", OperationOptions::READ, cx);
    advance(cx, 100);
    complete(&tracker, &operation, None, cx);
    advance(cx, 200);
    assert!(!read(&tracker, cx, |t| t.is_progress_visible()));
    assert_eq!(current(&tracker, cx), None);
}

#[gpui::test]
fn cancel_is_acknowledged_at_once_and_withdrawn_in_the_finishing_phase(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let commit = start(&tracker, "Committing…", OperationOptions::WRITE, cx);
    assert!(read(&tracker, cx, |t| t.get(commit.id()).unwrap().can_cancel()));
    commit.enter_finishing(Some("Finishing commit…"));
    cx.run_until_parked();
    assert!(!read(&tracker, cx, |t| t.get(commit.id()).unwrap().can_cancel()));
    assert!(!tracker.update(cx, |t, cx| t.cancel(cx)));
    assert!(!commit.is_cancelled());
    assert_eq!(read(&tracker, cx, |t| t.get(commit.id()).unwrap().text().to_string()), "Finishing commit…");
    complete(&tracker, &commit, Some("Committed"), cx);
    assert_eq!(read(&tracker, cx, |t| t.notice().map(|n| n.to_string())), Some("Committed".into()));

    let fetch = start(&tracker, "Fetching…", OperationOptions::WRITE, cx);
    assert!(tracker.update(cx, |t, cx| t.cancel(cx)));
    // Acknowledged synchronously: the token is cancelled, the text changes and Cancel is gone.
    assert!(fetch.is_cancelled());
    read(&tracker, cx, |t| {
        let operation = t.get(fetch.id()).unwrap();
        assert_eq!(operation.state(), OperationState::Cancelling);
        assert_eq!(operation.text().as_ref(), "Cancelling…");
        assert!(!operation.can_cancel());
    });
    // A report from the worker after Cancel does not replace "Cancelling…".
    fetch.report(Some("Receiving objects"), Some(0.5));
    cx.run_until_parked();
    assert_eq!(read(&tracker, cx, |t| t.get(fetch.id()).unwrap().text().to_string()), "Cancelling…");
    tracker.update(cx, |t, cx| t.cancelled(fetch.id(), cx));
    assert_eq!(read(&tracker, cx, |t| t.notice().map(|n| n.to_string())), Some("Cancelled".into()));
    assert!(!read(&tracker, cx, |t| t.is_writing()));
}

#[gpui::test]
fn an_operation_without_cancel_never_offers_it(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let pull = start(&tracker, "Pulling…", OperationOptions::UNCANCELLABLE_WRITE, cx);
    assert!(!read(&tracker, cx, |t| t.get(pull.id()).unwrap().can_cancel()));
    assert!(!tracker.update(cx, |t, cx| t.cancel(cx)));
}

#[gpui::test]
fn errors_stay_until_dismissed_or_a_user_operation_starts(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let push = start(&tracker, "Pushing…", OperationOptions::WRITE, cx);
    let error = anyhow::anyhow!("Push was rejected.\nhint: Updates were rejected because the remote contains work.");
    tracker.update(cx, |t, cx| t.fail_with(push.id(), &error, cx));
    read(&tracker, cx, |t| {
        assert_eq!(t.error().unwrap().summary, "Push was rejected.");
        assert!(t.error().unwrap().details.contains("hint:"));
    });

    // Automatic work (a refresh, a history read) does not clear it.
    let refresh = start(&tracker, "Refreshing changes…", OperationOptions::BACKGROUND_READ, cx);
    advance(cx, 1000);
    complete(&tracker, &refresh, None, cx);
    assert!(read(&tracker, cx, |t| t.has_error()));

    tracker.update(cx, |t, cx| t.dismiss_error(cx));
    assert!(!read(&tracker, cx, |t| t.has_error()));

    let fetch = start(&tracker, "Fetching…", OperationOptions::WRITE, cx);
    tracker.update(cx, |t, cx| t.fail_with(fetch.id(), &anyhow::anyhow!("Disk full"), cx));
    assert!(read(&tracker, cx, |t| t.has_error()));
    start(&tracker, "Fetching again…", OperationOptions::WRITE, cx);
    assert!(!read(&tracker, cx, |t| t.has_error()));
}

#[gpui::test]
fn only_one_write_runs_at_a_time(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let write = start(&tracker, "Staging…", OperationOptions::WRITE, cx);
    assert!(read(&tracker, cx, |t| t.is_writing()));
    let second = tracker.update(cx, |t, cx| t.start("Committing…", OperationOptions::WRITE, cx));
    assert_eq!(second.err().map(|e| e.to_string()), Some(ANOTHER_WRITE_RUNS.to_string()));
    let read_op = start(&tracker, "Reading commits…", OperationOptions::BACKGROUND_READ, cx);
    complete(&tracker, &read_op, None, cx);
    complete(&tracker, &write, None, cx);
    assert!(!read(&tracker, cx, |t| t.is_writing()));
}

#[gpui::test]
fn the_operation_underneath_keeps_its_own_clock(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let outer = start(&tracker, "Opening…", OperationOptions::READ, cx);
    advance(cx, 200);
    assert!(read(&tracker, cx, |t| t.is_progress_visible()));
    let inner = start(&tracker, "Reading commits…", OperationOptions::READ, cx);
    assert!(!read(&tracker, cx, |t| t.is_progress_visible()));
    complete(&tracker, &inner, None, cx);
    assert_eq!(current(&tracker, cx), Some(outer.id()));
    assert!(read(&tracker, cx, |t| t.is_progress_visible()));
}

#[gpui::test]
fn a_write_keeps_the_status_row_and_cancel_while_reads_start(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let fetch = start(&tracker, "Fetching origin…", OperationOptions::WRITE, cx);
    advance(cx, 200);
    let refresh = start(&tracker, "Refreshing…", OperationOptions::BACKGROUND_READ, cx);
    let read_op = start(&tracker, "Reading the comparison…", OperationOptions::READ, cx);
    // The row still names the fetch and its progress stays visible: Cancel cancels the fetch, not a read.
    assert_eq!(current(&tracker, cx), Some(fetch.id()));
    assert!(read(&tracker, cx, |t| t.is_progress_visible()));
    assert!(tracker.update(cx, |t, cx| t.cancel(cx)));
    assert!(fetch.is_cancelled());
    assert!(!read_op.is_cancelled());
    assert!(!refresh.is_cancelled());
    tracker.update(cx, |t, cx| t.cancelled(fetch.id(), cx));
    // Then the newest operation the user started, before an automatic one.
    assert_eq!(current(&tracker, cx), Some(read_op.id()));
    complete(&tracker, &read_op, None, cx);
    assert_eq!(current(&tracker, cx), Some(refresh.id()));
}

#[gpui::test]
fn an_automatic_read_does_not_take_the_status_row_from_the_users_operation(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let search = start(&tracker, "Searching commit messages…", OperationOptions::READ, cx);
    let refresh = start(&tracker, "Refreshing…", OperationOptions::BACKGROUND_READ, cx);
    assert_eq!(current(&tracker, cx), Some(search.id()));
    complete(&tracker, &refresh, None, cx);
    assert_eq!(current(&tracker, cx), Some(search.id()));
}

#[gpui::test]
async fn run_reports_failures_and_cancellations(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let failed = cx.update(|cx| {
        OperationTracker::run(&tracker, "Fetching…", OperationOptions::READ, None, cx, |_| async {
            Err::<(), _>(anyhow::anyhow!("fatal: could not read from remote"))
        })
    });
    cx.run_until_parked();
    assert_eq!(failed.await, None);
    read(&tracker, cx, |t| {
        assert_eq!(t.error().unwrap().summary, "could not read from remote");
        assert_eq!(t.error().unwrap().operation.as_deref(), Some("Fetching…"));
    });

    let cloning = cx.update(|cx| {
        OperationTracker::run(&tracker, "Cloning…", OperationOptions::READ, None, cx, |operation| {
            let (sender, receiver) = futures::channel::oneshot::channel::<()>();
            let registration = operation.cancel().on_cancel(move || {
                let _ = sender.send(());
            });
            async move {
                let _ = receiver.await;
                drop(registration);
                Err::<(), _>(sgd_core::Cancelled.into())
            }
        })
    });
    cx.run_until_parked();
    assert!(tracker.update(cx, |t, cx| t.cancel(cx)));
    cx.run_until_parked();
    assert_eq!(cloning.await, None);
    assert_eq!(read(&tracker, cx, |t| t.notice().map(|n| n.to_string())), Some("Cancelled".into()));
}

#[gpui::test]
fn reports_from_a_worker_thread_are_applied_on_the_ui_thread(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let fetch = start(&tracker, "Fetching origin…", OperationOptions::WRITE, cx);
    let worker = fetch.clone();
    std::thread::spawn(move || {
        worker.report(Some("Receiving objects"), Some(0.25));
        worker.report(None, Some(1.7));
    })
    .join()
    .unwrap();
    cx.run_until_parked();
    read(&tracker, cx, |t| {
        let operation = t.get(fetch.id()).unwrap();
        assert_eq!(operation.text().as_ref(), "Receiving objects");
        assert_eq!(operation.progress(), Some(1.0));
        assert_eq!(operation.progress_percent(), "100%");
    });
    fetch.clear_progress();
    cx.run_until_parked();
    assert_eq!(read(&tracker, cx, |t| t.get(fetch.id()).unwrap().progress()), None);
}

#[gpui::test]
fn a_notice_button_clears_the_notice_then_runs(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let ran = Rc::new(std::cell::Cell::new(0));
    let counter = ran.clone();
    let action = NoticeAction::new("Undo", move |_, _| counter.set(counter.get() + 1)).with_tooltip("Undo the commit");
    tracker.update(cx, |t, cx| t.show_notice(Some("Committed".into()), vec![action], cx));
    assert_eq!(read(&tracker, cx, |t| t.notice_actions().len()), 1);
    let window = cx.add_empty_window();
    window.update(|window, cx| tracker.update(cx, |t, cx| t.run_notice_action("Undo", window, cx)));
    assert_eq!(ran.get(), 1);
    assert!(tracker.read_with(window, |t, _| t.notice().is_none() && t.notice_actions().is_empty()));
    // Once the notice is gone, its button does nothing.
    window.update(|window, cx| tracker.update(cx, |t, cx| t.run_notice_action("Undo", window, cx)));
    assert_eq!(ran.get(), 1);
}

// C#: SpeedUpGitTests.Notice_buttons_go_with_their_notice_and_run_once.
#[gpui::test]
fn notice_buttons_go_with_their_notice_and_run_once(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let runs = Rc::new(std::cell::Cell::new(0));
    let undo = || {
        let counter = runs.clone();
        NoticeAction::new("Undo", move |_, _| counter.set(counter.get() + 1))
    };
    let labels = |cx: &mut TestAppContext| {
        read(&tracker, cx, |t| t.notice_actions().iter().map(|a| a.label.to_string()).collect::<Vec<_>>())
    };
    let run = |cx: &mut TestAppContext| {
        let window = cx.add_empty_window();
        window.update(|window, cx| tracker.update(cx, |t, cx| t.run_notice_action("Undo", window, cx)))
    };

    tracker.update(cx, |t, cx| t.show_notice(Some("Git speed-ups turned on for orchard".into()), vec![undo()], cx));
    assert_eq!(labels(cx), ["Undo"]);

    run(cx);
    run(cx);
    assert_eq!(runs.get(), 1);
    assert_eq!(read(&tracker, cx, |t| t.notice().cloned()), None);
    assert!(labels(cx).is_empty());

    // A background read ends without a notice of its own: the notice and its button stay.
    tracker.update(cx, |t, cx| t.show_notice(Some("Git speed-ups turned on for orchard".into()), vec![undo()], cx));
    let refresh = start(&tracker, "Refreshing changes…", OperationOptions::BACKGROUND_READ, cx);
    complete(&tracker, &refresh, None, cx);
    assert_eq!(labels(cx), ["Undo"]);
    // A write that ends with a notice replaces both.
    let commit = start(&tracker, "Committing…", OperationOptions::WRITE, cx);
    complete(&tracker, &commit, Some("Committed"), cx);
    assert_eq!(read(&tracker, cx, |t| t.notice().map(|n| n.to_string())), Some("Committed".into()));
    assert!(labels(cx).is_empty());

    tracker.update(cx, |t, cx| t.show_notice(Some("Plain".into()), Vec::new(), cx));
    assert!(labels(cx).is_empty());
}

// C#: the last line of the same test (`ShowNotice` with three actions throws `ArgumentException`).
#[gpui::test]
#[should_panic(expected = "at most two buttons")]
fn a_notice_with_three_buttons_is_refused(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let button = || NoticeAction::new("Undo", |_, _| {});
    tracker.update(cx, |t, cx| t.show_notice(Some("Three".into()), vec![button(), button(), button()], cx));
}

#[test]
fn an_error_is_headed_without_gits_prefix_and_its_details_keep_it() {
    for (text, summary) in [
        ("fatal: could not write the index", "could not write the index"),
        ("error: pathspec 'x' did not match", "pathspec 'x' did not match"),
        ("fatal: error: said twice", "said twice"),
        ("The push said fatal: no.", "The push said fatal: no."),
        ("fatal:", "fatal:"),
    ] {
        let error = OperationError::from_text(text, None);
        assert_eq!((error.summary.as_str(), error.details.as_str()), (summary, text));
        assert_eq!(OperationError::headline(text), summary);
    }
}

#[test]
fn the_headline_is_the_first_fatal_line_else_the_first_error_line_else_the_first_line() {
    let worktree = OperationError::from_text(
        "Preparing worktree (new branch 'qa-wt2')\nfatal: could not create leading directories of 'x': Invalid argument\n",
        None,
    );
    assert_eq!(worktree.summary, "could not create leading directories of 'x': Invalid argument");
    assert!(worktree.details.starts_with("Preparing worktree"));

    assert_eq!(
        OperationError::from_text(
            "To origin\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to 'origin'\nhint: Updates were rejected",
            None
        )
        .summary,
        "failed to push some refs to 'origin'"
    );
    assert_eq!(
        OperationError::from_text("Cloning into 'x'...\r\nerror: first\r\nfatal: second\r\n", None).summary,
        "second"
    );
    assert_eq!(
        OperationError::from_text("Choose a remote to publish this branch.", None).summary,
        "Choose a remote to publish this branch."
    );
    assert_eq!(OperationError::from_text("  \n ", None).summary, "The operation failed.");
    let conflict = OperationError::from_text(
        "Auto-merging shared.txt\nCONFLICT (content): Merge conflict in shared.txt\nAutomatic merge failed; fix conflicts and then commit the result.",
        None,
    );
    assert!(conflict.summary.starts_with("The merge stopped at conflicts."), "{}", conflict.summary);
    assert!(conflict.summary.contains("abort the merge"), "{}", conflict.summary);
    assert!(conflict.details.starts_with("Auto-merging shared.txt"), "Git's words stay in the details");
    // what the engine adds under Git's words does not become the headline
    let noted = OperationError::from_text(&format!("{}\nGit would have looked for more.", conflict.details), None);
    assert_eq!(noted.summary, conflict.summary);
    assert!(noted.details.ends_with("Git would have looked for more."), "{}", noted.details);
    assert_eq!(
        OperationError::from_text(
            "error: Entry 'a.txt' not uptodate. Cannot merge.\nfatal: Could not reset index file to revision 'HEAD'.",
            None
        )
        .summary,
        "Entry 'a.txt' not uptodate. Cannot merge."
    );
    // A refused Abort or Skip that says what to do, after Git's words: that is the headline, Git's words the details.
    let refused = OperationError::from_text(
        "error: Entry 'a.txt' not uptodate. Cannot merge.\nfatal: Could not reset index file to revision 'HEAD'.\n\
         a.txt was changed after it was merged or staged, and going back would lose that change. Copy what you want to \
         keep to another place, stage a.txt, and try again.",
        None,
    );
    assert!(refused.summary.starts_with("a.txt was changed"), "{}", refused.summary);
    assert!(refused.details.starts_with("error: Entry 'a.txt' not uptodate."), "{}", refused.details);
    // The app's own explanation comes first, Git's output after a blank line: the explanation is the headline.
    assert_eq!(
        OperationError::from_text(
            "origin/main moved after your last fetch. Fetch and try again.\n\nTo origin\nerror: failed to push some refs",
            None
        )
        .summary,
        "origin/main moved after your last fetch. Fetch and try again."
    );
}

// ---------------------------------------------------------------------------- GitOperationProgressTests

mod git_operation_progress {
    use super::*;
    use crate::operations::GitOperationProgress;
    use crate::settings::SignInWatch;
    use crate::threading::ManualClock;
    use sgd_core::Progress;

    fn phase(phase: &str, percent: Option<i32>, can_cancel: bool, is_remote: bool) -> Progress {
        Progress { percent, is_remote, ..Progress::phase(phase, can_cancel) }
    }

    fn settle(cx: &mut TestAppContext) {
        cx.run_until_parked();
    }

    fn text(tracker: &Entity<OperationTracker>, handle: &OperationHandle, cx: &mut TestAppContext) -> String {
        read(tracker, cx, |t| t.get(handle.id()).expect("running").text().to_string())
    }

    #[gpui::test]
    fn a_transfer_shows_git_phases_then_finishing_without_cancel(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Fetching…", OperationOptions::WRITE, cx);
        let progress = GitOperationProgress::new(clock.as_ref(), operation.clone(), "Fetching", true, true, None);
        let state = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().state());
        let percent = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().progress());
        let can_cancel = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel());

        progress.report(phase(Progress::CONNECTING, None, true, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Fetching…"); // Connecting keeps the operation's text
        progress.report(phase("remote: Counting objects", None, true, true)); // as Core reports it
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Fetching · Remote: counting objects");
        progress.report(phase("Receiving objects", Some(45), true, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Fetching · Receiving objects");
        assert_eq!(percent(cx), Some(0.45));
        assert!(can_cancel(cx));

        clock.advance(SignInWatch::DELAY); // data moves: no sign-in hint
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Fetching · Receiving objects");

        progress.report(phase("Resolving deltas", Some(10), false, false));
        settle(cx);
        assert_eq!(state(cx), OperationState::Finishing);
        assert!(!can_cancel(cx));
        assert_eq!(text(&tracker, &operation, cx), "Finishing · Resolving deltas");
        progress.report(phase(Progress::FINISHING, None, false, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), GitOperationProgress::FINISHING_TEXT);
        assert_eq!(percent(cx), None);
    }

    /// A cherry-pick can be cancelled all the time; while the signing program is waited for the row says so.
    #[gpui::test]
    fn the_signing_program_is_named_while_it_is_waited_for(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Cherry-picking 2 commits…", OperationOptions::WRITE, cx);
        let subject = "Cherry-picking 2 commits";
        let progress = GitOperationProgress::new(clock.as_ref(), operation.clone(), subject, true, false, None);
        for _ in 0..2 {
            progress.report(phase(Progress::SIGNING, None, true, false));
            settle(cx);
            assert_eq!(text(&tracker, &operation, cx), "Waiting for your signing program…");
            assert!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel()));
            progress.report(phase(Progress::FINISHING, None, true, false));
            settle(cx);
            assert_eq!(text(&tracker, &operation, cx), "Cherry-picking 2 commits…");
            assert!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel()));
        }
    }

    /// A merge has no Cancel but while the signing program is waited for.
    #[gpui::test]
    fn a_merge_offers_cancel_only_while_it_is_signed(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Merging side…", OperationOptions::UNCANCELLABLE_WRITE, cx);
        let progress = GitOperationProgress::new(clock.as_ref(), operation.clone(), "Merging side", false, false, None);
        let can_cancel = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel());
        progress.report(phase("Updating files", Some(100), false, false));
        settle(cx);
        assert!(!can_cancel(cx));
        progress.report(phase(Progress::SIGNING, None, true, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Waiting for your signing program…");
        assert_eq!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().progress()), None, "no bar beside the wait");
        assert!(can_cancel(cx));
        progress.report(phase(Progress::FINISHING, None, false, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Merging side…");
        assert!(!can_cancel(cx));
    }

    /// Cancel is there while the large files of a switch download, with what has arrived; it goes with the writing.
    #[gpui::test]
    fn cancel_is_offered_while_large_files_download(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Switching to side…", OperationOptions::UNCANCELLABLE_WRITE, cx);
        let progress =
            GitOperationProgress::new(clock.as_ref(), operation.clone(), "Switching to side", false, false, None);
        let can_cancel = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel());
        let mut download = phase(Progress::LARGE_FILES, Some(15), true, false);
        download.detail = Some("12 of 80 MB".into());
        progress.report(download);
        settle(cx);
        assert!(can_cancel(cx));
        assert_eq!(text(&tracker, &operation, cx), "Switching to side · Downloading large files, 12 of 80 MB");
        progress.report(phase("Updating files", Some(100), false, false));
        settle(cx);
        assert!(!can_cancel(cx));
    }

    /// The upload before a push, also where the phase names the server: Cancel stays and the amount follows.
    #[gpui::test]
    fn an_upload_of_large_files_says_how_much_and_keeps_cancel(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Pushing main…", OperationOptions::WRITE, cx);
        let progress = GitOperationProgress::new(clock.as_ref(), operation.clone(), "Pushing main", true, false, None);
        for name in [Progress::UPLOADING_LARGE_FILES.to_string(), "Uploading large files to lfs.example".to_string()] {
            let mut upload = phase(&name, Some(15), true, false);
            upload.detail = Some("12 of 80 MB".into());
            progress.report(upload);
            settle(cx);
            assert_eq!(text(&tracker, &operation, cx), format!("Pushing main · {name}, 12 of 80 MB"));
            assert!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel()));
            assert!(!read(&tracker, cx, |t| t.is_downloading()), "an upload frees nothing");
        }
    }

    /// "Download LFS files" says what it does itself: only the amount follows, behind the last " · ".
    #[gpui::test]
    fn the_download_of_large_files_says_it_once(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Downloading LFS files…", OperationOptions::WRITE, cx);
        let progress =
            GitOperationProgress::new(clock.as_ref(), operation.clone(), "Downloading LFS files", false, false, None)
                .of_large_files();
        progress.report(phase(Progress::LARGE_FILES, None, true, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Downloading LFS files");
        let mut download = phase(Progress::LARGE_FILES, Some(53), true, false);
        download.detail = Some("8 of 15 MB".into());
        progress.report(download);
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Downloading LFS files · 8 of 15 MB");
        progress.report(phase("Updating files", Some(100), true, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Downloading LFS files · Updating files");
    }

    /// When the downloads are over the engine says so: no Cancel and no bar from then on, also for a stash, which has no
    /// transfer of its own.
    #[gpui::test]
    fn after_the_downloads_the_row_is_finishing_without_cancel(cx: &mut TestAppContext) {
        for (text, transfer) in [("Applying “x”…", false), ("Pulling main…", true)] {
            let clock = ManualClock::new();
            let tracker = new_tracker(cx);
            let operation = start(&tracker, text, OperationOptions::UNCANCELLABLE_WRITE, cx);
            let subject = text.trim_end_matches('…');
            let progress = GitOperationProgress::new(clock.as_ref(), operation.clone(), subject, transfer, false, None);
            operation.enter_finishing(None);
            let mut download = phase(Progress::LARGE_FILES, Some(100), true, false);
            download.detail = Some("80 of 80 MB".into());
            progress.report(download);
            settle(cx);
            progress.report(phase(Progress::FINISHING, None, false, false));
            settle(cx);
            read(&tracker, cx, |t| {
                let shown = t.get(operation.id()).unwrap();
                assert!(!shown.can_cancel(), "{text}");
                assert_eq!(shown.text().as_ref(), "Finishing…", "{text}");
                assert_eq!(shown.progress(), None, "{text}");
            });
        }
    }

    /// The same while a stash stores them. What follows has the operation's own text, no bar and no Cancel.
    #[gpui::test]
    fn cancel_is_offered_while_large_files_are_stored(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Stashing changes…", OperationOptions::UNCANCELLABLE_WRITE, cx);
        let progress =
            GitOperationProgress::new(clock.as_ref(), operation.clone(), "Stashing changes", false, false, None);
        let can_cancel = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel());
        operation.enter_finishing(None);
        settle(cx);
        assert!(!can_cancel(cx));
        let mut storing = phase(Progress::STORING_LARGE_FILES, Some(15), true, false);
        storing.detail = Some("12 of 80 MB".into());
        progress.report(storing);
        settle(cx);
        assert!(can_cancel(cx));
        assert_eq!(text(&tracker, &operation, cx), "Stashing changes · Storing large files, 12 of 80 MB");
        progress.report(phase(Progress::FINISHING, None, false, false));
        settle(cx);
        assert!(!can_cancel(cx));
        assert_eq!(text(&tracker, &operation, cx), "Stashing changes…");
        assert_eq!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().progress()), None);
    }

    /// The engine can stop while it writes large files, and says so: the button comes, also after a phase without it, and
    /// a report that arrives after the press does not bring it back.
    #[gpui::test]
    fn cancel_is_offered_while_large_files_are_written(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let can_cancel = |operation: &OperationHandle, cx: &mut TestAppContext| {
            read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel())
        };
        for (options, transfer) in [(OperationOptions::UNCANCELLABLE_WRITE, false), (OperationOptions::WRITE, true)] {
            let operation = start(&tracker, "Moving…", options, cx);
            let progress =
                GitOperationProgress::new(clock.as_ref(), operation.clone(), "Moving", transfer, false, None);
            progress.report(phase("Resolving deltas", Some(50), false, false));
            settle(cx);
            assert!(!can_cancel(&operation, cx));
            progress.report(phase("Updating files", Some(10), true, false));
            settle(cx);
            assert_eq!(text(&tracker, &operation, cx), "Moving · Updating files");
            assert!(can_cancel(&operation, cx));
            assert!(tracker.update(cx, |t, cx| t.cancel(cx)) && operation.is_cancelled());
            progress.report(phase("Updating files", Some(20), true, false));
            settle(cx);
            assert_eq!(text(&tracker, &operation, cx), "Cancelling…");
            assert!(!can_cancel(&operation, cx));
            tracker.update(cx, |t, cx| t.cancelled(operation.id(), cx));
        }
    }

    /// A push can be cancelled to its end. What may have arrived is a failure to read, not "Cancelled", and the row's one line
    /// says it without its second half contradicting the first.
    #[gpui::test]
    fn a_push_keeps_cancel_and_says_when_it_may_have_arrived(cx: &mut TestAppContext) {
        use sgd_core::{PushEnd, PushUnsure};
        for (end, line) in [
            (PushEnd::Cancelled, "Push stopped; it may have reached the remote. Fetch to check."),
            (
                PushEnd::TimedOut("github.com".into(), 443),
                "github.com:443 stopped answering; the push may have arrived. Fetch to check.",
            ),
            (
                PushEnd::Status(502, "fatal: unexpected http status code: 502".into()),
                "The server answered the push with HTTP 502; it may have arrived. Fetch to check.",
            ),
            (
                PushEnd::Interrupted("\nfatal: the connection was lost.\nerror: more".into()),
                "Push interrupted; it may have arrived. Fetch to check. (fatal: the connection was lost)",
            ),
        ] {
            let clock = ManualClock::new();
            let tracker = new_tracker(cx);
            let operation = start(&tracker, "Pushing main…", OperationOptions::WRITE, cx);
            let progress =
                GitOperationProgress::new(clock.as_ref(), operation.clone(), "Pushing main", true, true, None);
            progress.report(phase("Writing objects", Some(100), true, false));
            settle(cx);
            assert_eq!(text(&tracker, &operation, cx), "Pushing main · Writing objects");
            tracker.update(cx, |tracker, cx| assert!(tracker.cancel(cx), "Cancel is offered"));
            let unsure =
                PushUnsure { end, url: "https://github.com/a/b".into(), destination: "refs/heads/main".into() };
            let result: anyhow::Result<()> = Err(unsure.into());
            tracker.update(cx, |tracker, cx| tracker.finish(operation.id(), &result, None, cx));
            let error = read(&tracker, cx, |t| t.error().cloned()).expect("shown as a failure");
            assert_eq!(error.summary, line);
            assert!(error.details.contains("may or may not have reached the remote"), "{}", error.details);
            assert!(!error.details.contains("Nothing was changed"), "{}", error.details);
        }
    }

    #[gpui::test]
    fn a_local_write_keeps_its_text_and_adds_the_phase(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Switching to main…", OperationOptions::UNCANCELLABLE_WRITE, cx);
        let progress =
            GitOperationProgress::new(clock.as_ref(), operation.clone(), "Switching to main", false, false, None);

        progress.report(phase(Progress::FINISHING, None, false, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Switching to main…");
        assert_eq!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().state()), OperationState::Finishing);
        progress.report(phase("Updating files", Some(30), false, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), "Switching to main · Updating files");
        assert_eq!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().progress()), Some(0.30));
        clock.advance(SignInWatch::DELAY);
        settle(cx);
        // No sign-in hint for local writes.
        assert_eq!(text(&tracker, &operation, cx), "Switching to main · Updating files");
    }

    #[gpui::test]
    fn waiting_for_another_write_is_said(cx: &mut TestAppContext) {
        let clock = ManualClock::new();
        let tracker = new_tracker(cx);
        let operation = start(&tracker, "Fetching…", OperationOptions::WRITE, cx);
        let progress = GitOperationProgress::new(clock.as_ref(), operation.clone(), "Fetching", true, false, None);

        progress.report(phase(Progress::WAITING, None, true, false));
        settle(cx);
        assert_eq!(text(&tracker, &operation, cx), GitOperationProgress::WAITING_TEXT);
        assert!(read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel()));
    }
}

/// A panic in the work (a mistake in the engine) is shown like a failure, ends the operation and leaves the next write
/// free to start: it must neither end the app nor leave the repository "busy" for good.
#[gpui::test]
fn a_panic_in_a_write_is_a_failure_and_the_next_write_runs(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let run = cx.update(|cx| {
        OperationTracker::run(&tracker, "Pushing…", OperationOptions::WRITE, None, cx, |_| async {
            // what `unwrap` on such a name does
            let bytes = std::hint::black_box(b"caf\xe9".to_vec());
            let name = std::str::from_utf8(&bytes).expect("a branch name that is not UTF-8");
            anyhow::Ok(name.len())
        })
    });
    cx.run_until_parked();
    assert_eq!(run.now_or_never(), Some(None));
    assert!(!read(&tracker, cx, |t| t.is_busy()));
    let error = read(&tracker, cx, |t| t.error().cloned()).expect("the error is shown");
    assert!(error.summary.starts_with("An internal error stopped this action."), "{}", error.summary);
    assert!(error.details.contains("a branch name that is not UTF-8"), "{}", error.details);
    let next = cx.update(|cx| {
        OperationTracker::run(&tracker, "Pushing…", OperationOptions::WRITE, None, cx, |_| async { anyhow::Ok(1) })
    });
    cx.run_until_parked();
    assert_eq!(next.now_or_never(), Some(Some(1)));
}

/// A write that offers no Cancel does so while the person's signing program is waited for, and only then.
#[gpui::test]
fn cancel_is_offered_while_the_signing_program_is_waited_for(cx: &mut TestAppContext) {
    use sgd_core::Progress;
    let tracker = new_tracker(cx);
    let squash = start(&tracker, "Squashing 2 commits…", OperationOptions::UNCANCELLABLE_WRITE, cx);
    squash.enter_finishing(Some("Squashing 2 commits on main…"));
    squash.say_when_cancelled("Squash cancelled. Nothing was changed.");
    let report = squash.signing_progress("Squashing 2 commits on main…");
    let shown = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        read(&tracker, cx, |t| {
            let operation = t.get(squash.id()).unwrap();
            (operation.text().to_string(), operation.can_cancel())
        })
    };
    let working = ("Squashing 2 commits on main…".to_string(), false);
    let waiting = ("Waiting for your signing program…".to_string(), true);
    // what is not about signing changes nothing
    report(Progress::phase(Progress::WAITING, true));
    assert_eq!(shown(cx), working);
    for _ in 0..2 {
        report(Progress::phase(Progress::SIGNING, true));
        assert_eq!(shown(cx), waiting);
        report(Progress::phase(Progress::FINISHING, false));
        assert_eq!(shown(cx), working);
        assert!(!tracker.update(cx, |t, cx| t.cancel(cx)));
    }
    // both before the window is drawn: the later one counts
    report(Progress::phase(Progress::SIGNING, true));
    report(Progress::phase(Progress::FINISHING, false));
    assert_eq!(shown(cx), working);
    report(Progress::phase(Progress::SIGNING, true));
    assert_eq!(shown(cx), waiting);
    assert!(tracker.update(cx, |t, cx| t.cancel(cx)));
    assert!(squash.is_cancelled());
    assert_eq!(shown(cx), ("Cancelling…".to_string(), false));
    tracker.update(cx, |t, cx| t.cancelled(squash.id(), cx));
    let notice = read(&tracker, cx, |t| t.notice().map(|n| n.to_string()));
    assert_eq!(notice.as_deref(), Some("Squash cancelled. Nothing was changed."));

    // a commit offers Cancel all the time
    let commit = start(&tracker, "Committing…", OperationOptions::WRITE, cx);
    let report = commit.signing_progress("Committing…");
    report(Progress::phase(Progress::SIGNING, true));
    cx.run_until_parked();
    assert_eq!(read(&tracker, cx, |t| t.get(commit.id()).unwrap().text().to_string()), waiting.0);
    report(Progress::phase(Progress::FINISHING, true));
    cx.run_until_parked();
    read(&tracker, cx, |t| {
        let operation = t.get(commit.id()).unwrap();
        assert_eq!((operation.text().as_ref(), operation.can_cancel()), ("Committing…", true));
    });
}

/// The way back of a stash after a Cancel: the used token stays used, Cancel is offered again and cancels the new one,
/// and the operation still ends as cancelled.
#[gpui::test]
fn a_later_step_brings_a_cancel_of_its_own(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let operation = start(&tracker, "Switching to side…", OperationOptions::WRITE, cx);
    let can_cancel = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel());
    assert!(tracker.update(cx, |tracker, cx| tracker.cancel(cx)));
    assert!(!can_cancel(cx));
    let own = sgd_core::Cancel::new();
    let _step = operation.offer_cancel_of(own.clone());
    cx.run_until_parked();
    assert!(can_cancel(cx));
    assert!(!own.is_cancelled());
    assert!(tracker.update(cx, |tracker, cx| tracker.cancel(cx)));
    assert!(own.is_cancelled() && operation.is_cancelled());
    let ended: anyhow::Result<()> = Err(sgd_core::Cancelled.into());
    tracker.update(cx, |tracker, cx| tracker.finish(operation.id(), &ended, None, cx));
    assert_eq!(read(&tracker, cx, |t| t.notice().map(|n| n.to_string())).as_deref(), Some("Cancelled"));
}

/// After the step Cancel is the operation's own again.
#[gpui::test]
fn after_a_step_cancel_is_the_operations_own_again(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let operation = start(&tracker, "Cherry-picking…", OperationOptions::WRITE, cx);
    let own = sgd_core::Cancel::new();
    let step = operation.offer_cancel_of(own.clone());
    cx.run_until_parked();
    drop(step);
    cx.run_until_parked();
    assert!(tracker.update(cx, |tracker, cx| tracker.cancel(cx)));
    assert!(operation.is_cancelled() && !own.is_cancelled());
}

/// With the operation's own token used up before the step, none is offered after it.
#[gpui::test]
fn after_a_step_of_a_cancelled_operation_no_cancel_is_offered(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let operation = start(&tracker, "Cherry-picking…", OperationOptions::WRITE, cx);
    let can_cancel = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.get(operation.id()).unwrap().can_cancel());
    assert!(tracker.update(cx, |tracker, cx| tracker.cancel(cx)));
    let step = operation.offer_cancel_of(sgd_core::Cancel::new());
    cx.run_until_parked();
    assert!(can_cancel(cx));
    drop(step);
    cx.run_until_parked();
    assert!(!can_cancel(cx));
}

/// A Cancel that comes as the step ends, before the row has heard of the end, is not lost.
#[gpui::test]
fn a_cancel_pressed_in_a_step_reaches_the_operation_too(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let operation = start(&tracker, "Cherry-picking…", OperationOptions::WRITE, cx);
    let own = sgd_core::Cancel::new();
    let step = operation.offer_cancel_of(own.clone());
    cx.run_until_parked();
    assert!(tracker.update(cx, |tracker, cx| tracker.cancel(cx)));
    assert!(own.is_cancelled() && !operation.is_cancelled());
    drop(step);
    assert!(operation.is_cancelled());
}

/// A step that panics takes its token with it.
#[gpui::test]
fn a_step_that_panics_takes_its_token_with_it(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let operation = start(&tracker, "Cherry-picking…", OperationOptions::WRITE, cx);
    let own = sgd_core::Cancel::new();
    let (handle, token) = (operation.clone(), own.clone());
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _step = handle.offer_cancel_of(token);
        panic!("made for the test");
    }));
    assert!(ended.is_err());
    cx.run_until_parked();
    assert!(tracker.update(cx, |tracker, cx| tracker.cancel(cx)));
    assert!(operation.is_cancelled() && !own.is_cancelled());
}

// ---- What a person may do while large files come for a running write.

/// A write that says it may be left alone, at its download.
fn downloading(
    tracker: &Entity<OperationTracker>,
    kind: Option<Download>,
    cx: &mut TestAppContext,
) -> (OperationHandle, std::sync::Arc<crate::operations::GitOperationProgress>) {
    let clock = crate::threading::ManualClock::new();
    let operation = start(tracker, "Switching to side…", OperationOptions::UNCANCELLABLE_WRITE, cx);
    operation.downloads_for(kind);
    let progress = std::sync::Arc::new(crate::operations::GitOperationProgress::new(
        clock.as_ref(),
        operation.clone(),
        "Switching to side",
        false,
        false,
        None,
    ));
    progress.report(sgd_core::Progress::phase(sgd_core::Progress::LARGE_FILES, true));
    cx.run_until_parked();
    (operation, progress)
}

#[gpui::test]
fn only_what_cannot_stop_a_downloading_write_is_free(cx: &mut TestAppContext) {
    use Beside::{Commit, Fetch, NewBranch, Stage};
    let cases: [(Option<Download>, &[Beside], &str); 7] = [
        (Some(Download::Checkout), &[Stage, Commit, NewBranch, Fetch], "cancel it."),
        (Some(Download::Stash), &[NewBranch, Fetch], "cancel it."),
        (Some(Download::Merge), &[Fetch], "A change now would stop the merge."),
        (Some(Download::Pick), &[Fetch], "A change now would stop the pick."),
        (Some(Download::Pull), &[], "A change now would stop the pull."),
        (Some(Download::Stashed), &[], "cancel it."),
        (None, &[], WAIT_FOR_WRITE),
    ];
    for (kind, free, tip) in cases {
        let tracker = new_tracker(cx);
        let (operation, progress) = downloading(&tracker, kind, cx);
        for what in [Stage, Commit, NewBranch, Fetch] {
            let held = read(&tracker, cx, |t| t.holds_off(what));
            assert_eq!(held.is_none(), free.contains(&what), "{kind:?}: {what:?}: {held:?}");
            assert!(held.is_none_or(|said| said.ends_with(tip)), "{kind:?}: {held:?}");
        }
        let said = read(&tracker, cx, |t| t.writing_reason()).unwrap();
        assert!(said.ends_with(tip), "{kind:?}: {said}");
        assert!(read(&tracker, cx, |t| t.is_writing()), "{kind:?}");
        // a write of another kind never starts beside it
        let plain = tracker.update(cx, |t, cx| t.start("Merging…", OperationOptions::WRITE, cx));
        assert!(plain.is_err(), "{kind:?}");
        // the download is over: nothing is free
        progress.report(sgd_core::Progress::phase("Updating files", true));
        cx.run_until_parked();
        for what in [Stage, Commit, NewBranch, Fetch] {
            assert_eq!(read(&tracker, cx, |t| t.holds_off(what)), Some(WAIT_FOR_WRITE), "{kind:?}: {what:?}");
        }
        complete(&tracker, &operation, None, cx);
        assert_eq!(read(&tracker, cx, |t| t.writing_reason()), None);
    }
}

/// The row shows the newest write. When a short one beside a download is done the download is back, and its Cancel.
#[gpui::test]
fn the_cancel_of_a_download_is_back_when_the_write_beside_it_is_done(cx: &mut TestAppContext) {
    let tracker = new_tracker(cx);
    let (download, progress) = downloading(&tracker, Some(Download::Checkout), cx);
    let can_cancel = |cx: &mut TestAppContext| read(&tracker, cx, |t| t.current().unwrap().can_cancel());
    assert!(can_cancel(cx));

    let options = OperationOptions::UNCANCELLABLE_WRITE.beside(Beside::Commit);
    let commit = start(&tracker, "Committing…", options, cx);
    assert_eq!(current(&tracker, cx), Some(commit.id()));
    assert!(!can_cancel(cx));
    // a second one does not start: the commit holds it off
    assert!(tracker.update(cx, |t, cx| t.start("Staging…", options, cx)).is_err());
    complete(&tracker, &commit, None, cx);
    assert_eq!(current(&tracker, cx), Some(download.id()));
    assert!(can_cancel(cx));

    // a fetch has a Cancel of its own and keeps it: Cancel is what the row shows
    let fetch = start(&tracker, "Fetching…", OperationOptions::WRITE.beside(Beside::Fetch), cx);
    assert!(tracker.update(cx, |t, cx| t.cancel(cx)));
    assert!(fetch.is_cancelled() && !download.is_cancelled());
    complete(&tracker, &fetch, None, cx);

    // a background read never takes the row
    start(&tracker, "Reading the checkout…", OperationOptions::BACKGROUND_READ, cx);
    assert_eq!(current(&tracker, cx), Some(download.id()));

    // the download is over while the lock is held elsewhere: the row says so, and Cancel is still there
    progress.report(sgd_core::Progress::phase(sgd_core::Progress::WAITING, true));
    cx.run_until_parked();
    let text = read(&tracker, cx, |t| t.current().unwrap().text().clone());
    assert_eq!(text.as_ref(), crate::operations::GitOperationProgress::WAITING_TEXT);
    assert!(can_cancel(cx));
    assert!(tracker.update(cx, |t, cx| t.cancel(cx)));
    assert!(download.is_cancelled());
}
