//! Diagnostics for the renders: dialogs with fictional data, opened at start.
//!
//! `SGD_SHOW_DIALOG=<name>[,<name>...]` opens the named dialogs once the window exists (the second shows over the
//! first). `SGD_RUN_COMMAND=<id>` runs a command by its id (`settings.open`, `stash.push`, ...). Both exist so that
//! `tools/gpui/capture.cs` can photograph dialogs whose buttons are not reachable yet; they never run unless the
//! variable is set, and only open dialogs (nothing is written without a click). Like `SGD_EVENT_LOG`, they are for
//! development.
//!
//! Names: `clone`, `new-worktree`, `move-worktree`, `lock-worktree`, `delete-worktree`, `new-branch`, `publish`,
//! `rewrite-remote`, `switch`, `stash`, `confirm`, `confirm-destructive`, `message`, `error`, `commit-editor`,
//! `squash`, `undo`, `cherry-pick`, `cherry-pick-merge`, `cherry-pick-long`, `long-branch`.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::{App, AppContext as _, Entity, Window};
use sgd_core::{BranchReference, Commit, Worktree};
use sgd_workspace::commands::CommandRegistry;
use sgd_workspace::dialogs::{ConfirmationDialog, DialogService, MessageDialog};
use sgd_workspace::header::{
    CloneDialog, DeleteWorktreeDialog, LockWorktreeDialog, MoveWorktreeDialog, NewBranchDialog, NewWorktreeDialog,
    PublishDialog, RewriteRemoteDialog, SwitchWithChangesDialog,
};
use sgd_workspace::platform::OsInfo;
use sgd_workspace::shell::ShellViewModel;
use sgd_workspace::workflow::{
    CherryPickDialog, CherryPickPlan, CommitEditorDialog, SquashDialog, SquashPlan, StashDialog, UndoCommitDialog,
};

/// Runs what `SGD_SHOW_DIALOG` and `SGD_RUN_COMMAND` ask for, a moment after the window exists (the checkout is open
/// by then, as it is for a user who opens a dialog).
pub fn run_from_environment(shell: &Entity<ShellViewModel>, window: &mut Window, cx: &mut App) {
    let dialogs = std::env::var("SGD_SHOW_DIALOG").ok();
    let commands = std::env::var("SGD_RUN_COMMAND").ok();
    if dialogs.is_none() && commands.is_none() {
        return;
    }
    let shell = shell.clone();
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
        cx.update(|cx| {
            for name in dialogs.iter().flat_map(|names| names.split(',')).map(str::trim).filter(|name| !name.is_empty())
            {
                if !show(name, &shell, cx) {
                    log::warn!("SGD_SHOW_DIALOG: no sample dialog named {name}");
                }
            }
            let registry = shell.read(cx).commands().clone();
            for id in commands.iter().flat_map(|ids| ids.split(',')).map(str::trim).filter(|id| !id.is_empty()) {
                let ran = handle
                    .update(cx, |_, window, cx| CommandRegistry::execute(&registry, id, window, cx))
                    .unwrap_or(false);
                if !ran {
                    log::warn!("SGD_RUN_COMMAND: the command {id} did not run");
                }
            }
        });
    })
    .detach();
}

fn commit(id: &str, subject: &str, author: &str, parents: &[&str]) -> Commit {
    Commit {
        id: id.to_string(),
        parents: parents.iter().map(|parent| parent.to_string()).collect(),
        author: author.to_string(),
        date: "2026-12-08T10:15:00+00:00".to_string(),
        subject: subject.to_string(),
    }
}

fn worktree(path: &str, branch: &str) -> Worktree {
    Worktree {
        path: PathBuf::from(path),
        head: Some("2b6e0c95d1f4a37b8c9e0123456789abcdef0123".into()),
        branch: Some(branch.to_string()),
        is_main: false,
        is_bare: false,
        is_detached: false,
        is_locked: false,
        lock_reason: None,
        is_prunable: false,
        prune_reason: None,
    }
}

fn sample_commits() -> Vec<Commit> {
    vec![
        commit(
            "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
            "Log the sensor that timed out",
            "Sam Lee",
            &["0000000000000000000000000000000000000001"],
        ),
        commit(
            "b2c3d4e5f60718293a4b5c6d7e8f901234567890",
            "Retry the valve schedule with backoff",
            "Mira Okafor",
            &["a1b2c3d4e5f60718293a4b5c6d7e8f9012345678"],
        ),
        commit(
            "c3d4e5f60718293a4b5c6d7e8f90123456789012",
            "Report the moisture forecast per orchard zone in the evening summary",
            "Alex Morgan",
            &["b2c3d4e5f60718293a4b5c6d7e8f901234567890"],
        ),
    ]
}

/// Opens the sample `name` over whatever is open; false for an unknown name.
pub fn show(name: &str, shell: &Entity<ShellViewModel>, cx: &mut App) -> bool {
    let service: Entity<DialogService> = shell.read(cx).dialogs().clone();
    macro_rules! over {
        ($dialog:expr) => {{
            let dialog = cx.new(|_| $dialog);
            service.update(cx, |service, cx| {
                service.show_over(dialog, cx);
            });
        }};
    }
    let long_branch = "feature/orchard-irrigation-schedule-retry-with-exponential-backoff-and-jitter-for-sensors";
    match name {
        "clone" => over!(CloneDialog::new(Some("C:/projects".into()), None, true, OsInfo::current())),
        "new-worktree" => over!(NewWorktreeDialog::new(
            "orchard-planner",
            "C:/projects/orchard-planner",
            vec![BranchReference { name: "main".into(), worktree_path: Some("C:/projects/orchard-planner".into()) }],
            &["main".to_string(), "release/1.4".to_string()],
            None,
        )),
        "move-worktree" => {
            over!(MoveWorktreeDialog::new(worktree("C:/projects/orchard-planner-wt/feature-valves", "feature/valves")))
        }
        "lock-worktree" => {
            over!(LockWorktreeDialog::new(&worktree("C:/projects/orchard-planner-wt/feature-valves", "feature/valves")))
        }
        "delete-worktree" => over!(DeleteWorktreeDialog::new(worktree(
            "C:/projects/orchard-planner-wt/feature-valves",
            "feature/valves"
        ))),
        "new-branch" => over!(NewBranchDialog::new("orchard-planner", Some("2b6e0c95d1f4a37b8c9e"), HashSet::new())),
        "publish" => over!(PublishDialog::new("feature/valves", &["origin".to_string(), "backup".to_string()])),
        "rewrite-remote" => {
            over!(RewriteRemoteDialog::new("origin", "feature/valves", "2b6e0c95d1f4a37b8c9e0123", 2, 3))
        }
        "switch" => over!(SwitchWithChangesDialog::new("release/1.4", "main", 7)),
        "stash" => over!(StashDialog::new(7, Some("main"))),
        "confirm" => {
            let dialog = cx.new(|_| {
                ConfirmationDialog::new(
                    "Discard changes?",
                    "The changes in this file are removed from the working tree.",
                    Some("src/orchard/Schedule.cs".into()),
                    "Discard",
                    false,
                )
            });
            service.update(cx, |service, cx| service.show_over(dialog, cx));
        }
        "confirm-destructive" => {
            let dialog = cx.new(|_| {
                ConfirmationDialog::new(
                    "Discard all changes?",
                    "Every change in the working tree is removed. This cannot be undone.",
                    Some(long_branch.into()),
                    "Discard all",
                    true,
                )
            });
            service.update(cx, |service, cx| service.show_over(dialog, cx));
        }
        "message" => {
            over!(MessageDialog::new("Simple Git Desktop", "The repository was cloned and opened.", None, false))
        }
        "error" => over!(MessageDialog::new(
            "Fetch failed",
            "Git could not reach origin.",
            Some(
                "fatal: unable to access 'https://example.com/team/orchard-planner.git/': Could not resolve host: example.com\nfatal: the remote end hung up unexpectedly"
            ),
            true,
        )),
        "commit-editor" => {
            let composer = shell.read(cx).composer().clone();
            composer.update(cx, |composer, cx| {
                composer.set_message("Retry the valve schedule with backoff\n\nThe schedule gave up after the first timeout. It now retries three times with a growing delay, and logs the sensor that did not answer.\n\n- retry: 1 s, 4 s, 16 s\n- log the sensor id", cx);
            });
            let dialog = cx.new(|cx| CommitEditorDialog::new(composer, cx));
            service.update(cx, |service, cx| service.show_over(dialog, cx));
        }
        "squash" => {
            let plan = SquashPlan {
                oldest_first: sample_commits(),
                expected_head: "c3d4e5f60718293a4b5c6d7e8f90123456789012".into(),
                branch: "main".into(),
            };
            over!(SquashDialog::new(plan));
        }
        "undo" => over!(UndoCommitDialog::new(sample_commits().remove(2), "main", None, false)),
        "cherry-pick" => over!(CherryPickDialog::new(plan(sample_commits(), "release/1.4"), 0, false)),
        "cherry-pick-long" => {
            let commits = sample_commits();
            over!(CherryPickDialog::new(plan(commits, long_branch), 3, false))
        }
        "cherry-pick-merge" => {
            let mut commits = sample_commits();
            commits[1].parents.push("9999999999999999999999999999999999999999".into());
            over!(CherryPickDialog::new(plan(commits, "release/1.4"), 2, true))
        }
        "long-branch" => over!(NewBranchDialog::new(long_branch, Some("2b6e0c95d1f4a37b8c9e"), HashSet::new())),
        _ => return false,
    }
    true
}

fn plan(commits: Vec<Commit>, target: &str) -> CherryPickPlan {
    CherryPickPlan {
        oldest_first: commits,
        already_there: Vec::new(),
        source: "main".into(),
        target: target.into(),
        expected_head: "d4e5f60718293a4b5c6d7e8f9012345678901234".into(),
    }
}
