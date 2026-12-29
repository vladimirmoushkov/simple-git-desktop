//! "Download LFS files": the contents of the Git LFS files that hold only their pointer. The command is in the sync menu;
//! while such files are in the checkout the status row also has it as a button, after opening and after every operation.

use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::BoxFuture;
use gpui::Context;
use sgd_core::{Cancel, Git, LargeFilesDownloaded, RepositoryLocation, WriteKind};

use super::header_actions::{HeaderActions, parts};
use super::header_actions_branches::noted;
use crate::commands::repository_commands as ids;
use crate::operations::{Download, GitOperationProgress, NoticeAction, OperationOptions};
use crate::settings::PathKeys;

/// The command's name, as the engine's notices write it.
const LABEL: &str = "Download LFS files";

/// What a stopped download says: files that arrived stay.
const CANCELLED: &str = "Cancelled. The files that arrived stay.";
const CANCELLED_SHORT: &str = "Download cancelled";

/// How the files that hold only their pointer are looked for: the engine, or a test's look that it can hold back.
pub type LargeFilesLook =
    Arc<dyn Fn(Git, RepositoryLocation, Cancel) -> BoxFuture<'static, anyhow::Result<Vec<String>>> + Send + Sync>;

pub(super) fn engine_look() -> LargeFilesLook {
    Arc::new(|git, location, cancel| async move { git.large_files_not_here(&location, &cancel) }.boxed())
}

impl HeaderActions {
    /// Replaces the look for pointer files (tests).
    pub fn set_large_files_look(&mut self, look: LargeFilesLook) {
        self.large_files_engine = look;
    }

    /// Looks, in the background, whether the checkout has files that hold only their pointer, and shows or takes away
    /// the button. One look runs at a time.
    pub(crate) fn look_for_large_files(&mut self, cx: &mut Context<Self>) {
        self.leave_other_checkout(cx);
        self.stop_large_files_look();
        let Some(session) = self.session(cx) else { return };
        self.large_files_of = Some(session.checkout_path());
        // No button where the download cannot be done (a repository that is only read).
        if session.write_blocked(WriteKind::DownloadLargeFiles).is_some() {
            return self.offer_large_files(0, cx);
        }
        let (git, location) = parts(&session);
        let cancel = self.large_files_cancel.clone();
        let look = (self.large_files_engine)(git, location, cancel);
        let look = cx.background_executor().spawn(crate::threading::guarded(look));
        self.large_files_look = cx.spawn(async move |this, cx| {
            // A look that was cancelled or failed (also one that panicked) says nothing about the files: the button stays as it is. One of
            // another checkout is gone before this, and pressing a button that is out of date says what there is.
            let Ok(files) = look.await else { return };
            this.update(cx, |this, cx| this.offer_large_files(files.len(), cx)).ok();
        });
    }

    /// Stops the look that runs, also the work it has begun.
    pub(crate) fn stop_large_files_look(&mut self) {
        std::mem::take(&mut self.large_files_cancel).cancel();
    }

    /// The repository was closed or another checkout is there: its look and its button go.
    pub(crate) fn leave_other_checkout(&mut self, cx: &mut Context<Self>) {
        let path = self.session(cx).map(|session| session.checkout_path());
        if self.large_files_of.is_none() || PathKeys::same(path.as_deref(), self.large_files_of.as_deref()) {
            return;
        }
        self.stop_large_files_look();
        self.large_files_look = gpui::Task::ready(());
        self.large_files_of = None;
        self.operations.update(cx, |tracker, cx| tracker.set_standing_action(None, cx));
    }

    fn offer_large_files(&mut self, count: usize, cx: &mut Context<Self>) {
        let action = (count > 0).then(|| {
            let this = cx.weak_entity();
            let held = if count == 1 { "1 file holds".to_string() } else { format!("{count} files hold") };
            NoticeAction::new(LABEL, move |_, cx| {
                let this = this.clone();
                // (the button is run by the tracker, which the write needs itself)
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| this.download_large_files(cx)).ok();
                });
            })
            .with_tooltip(format!("{held} only the Git LFS pointer. Download the contents"))
        });
        self.operations.update(cx, |tracker, cx| tracker.set_standing_action(action, cx));
    }

    /// Gets the contents of the Git LFS files that only have their pointer: with progress and Cancel, and the sign-in
    /// dialogs when the server asks.
    pub fn download_large_files(&mut self, cx: &mut Context<Self>) {
        if !self.gates.can_run(ids::DOWNLOAD_LFS, None, cx) {
            return;
        }
        let Some(session) = self.session(cx) else { return };
        let answer: Arc<Mutex<Option<LargeFilesDownloaded>>> = Arc::default();
        let sink = answer.clone();
        let (git, location) = parts(&session);
        let clock = self.clock(cx);
        let engine_git = git.clone();
        let task = self.run_write_with_sign_in(
            "Downloading LFS files…",
            None,
            OperationOptions::TRANSFER,
            &engine_git,
            Arc::new(move |handle| {
                let said = handle.clone();
                let cancel = handle.cancel().clone();
                handle.downloads_for(Some(Download::Checkout));
                let shown = GitOperationProgress::new(&*clock, handle, "Downloading LFS files", false, false, None)
                    .of_large_files();
                let done = git.download_large_files(&location, Some(&|value| shown.report(value)), &cancel);
                if done.as_ref().is_err_and(sgd_core::is_cancelled) {
                    said.say_when_cancelled(CANCELLED);
                }
                *sink.lock().expect("the answer is not poisoned") = Some(done?);
                Ok(())
            }),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !task.await {
                this.update(cx, |this, cx| {
                    this.operations.update(cx, |tracker, cx| tracker.shorten_notice(CANCELLED, CANCELLED_SHORT, cx));
                })
                .ok();
                return;
            }
            let answer = answer.lock().expect("the answer is not poisoned").take();
            if let Some(answer) = answer {
                let (notice, short) = downloaded_notice(&answer);
                this.update(cx, |this, cx| {
                    this.show_notice(&notice, cx);
                    if let Some(short) = short {
                        this.operations.update(cx, |tracker, cx| tracker.shorten_notice(&notice, short, cx));
                    }
                })
                .ok();
            }
        })
        .detach();
    }
}

/// What the status row says after a download, and what it says instead where that has no room: first that files are
/// missing, else how many arrived. While files are missing the button "Download LFS files" stands beside it, which
/// leaves room for about 17 characters and says which files are meant.
fn downloaded_notice(answer: &LargeFilesDownloaded) -> (String, Option<String>) {
    let files = |count: usize| if count == 1 { "1 LFS file".to_string() } else { format!("{count} LFS files") };
    let (written, missing) = (answer.written.len(), answer.not_downloaded.len());
    let (mut said, short) = match (written, missing) {
        (0, 0) if answer.notices.is_empty() => return ("No LFS files to download".to_string(), None),
        (0, 0) => ("No LFS file was downloaded".to_string(), "None downloaded".to_string()),
        (0, _) => (format!("{} not downloaded", files(missing)), format!("{missing} not downloaded")),
        (_, 0) => (format!("Downloaded {}", files(written)), format!("{} downloaded", files(written))),
        (_, _) => {
            (format!("Downloaded {}, {missing} not downloaded", files(written)), format!("{missing} not downloaded"))
        }
    };
    // (a count alone fits, or says as little cut as whole)
    let short = (missing > 0 || !answer.notices.is_empty()).then_some(short);
    if !answer.notices.is_empty() {
        said = noted(&said, &answer.notices);
    }
    (said, short)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_counts_what_arrived_and_what_did_not() {
        let answer = |written: usize, missing: usize, notices: &[&str]| LargeFilesDownloaded {
            written: vec!["a.bin".into(); written],
            not_downloaded: vec!["b.bin".into(); missing],
            notices: notices.iter().map(ToString::to_string).collect(),
        };
        for (answer, said, short) in [
            (answer(0, 0, &[]), "No LFS files to download", None),
            (answer(0, 0, &["x was left."]), "No LFS file was downloaded. x was left.", Some("None downloaded")),
            (answer(1, 0, &[]), "Downloaded 1 LFS file", None),
            (answer(8, 0, &["x was left"]), "Downloaded 8 LFS files. x was left.", Some("8 LFS files downloaded")),
            (answer(0, 1, &["gone"]), "1 LFS file not downloaded. gone.", Some("1 not downloaded")),
            (answer(0, 3, &[]), "3 LFS files not downloaded", Some("3 not downloaded")),
            (
                answer(1, 2, &["gone.", "kept"]),
                "Downloaded 1 LFS file, 2 not downloaded. gone. kept.",
                Some("2 not downloaded"),
            ),
        ] {
            assert_eq!(downloaded_notice(&answer), (said.to_string(), short.map(str::to_string)));
        }
    }
}
