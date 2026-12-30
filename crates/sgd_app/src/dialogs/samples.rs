//! Sample dialogs with fictional data, for the renders (`selfcheck::shots`): `show` opens the named dialog over the
//! window as the app would, without a click and without writing anything. (They replace the `SGD_SHOW_DIALOG`
//! environment variable, which shipped in every build.)
//!
//! Names: see `NAMES`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Entity};
use sgd_core::{BranchReference, Change, Commit, Worktree};
use sgd_workspace::dialogs::{ConfirmationDialog, DialogModel, DialogService, MessageDialog};
use sgd_workspace::header::{
    CloneDialog, DeleteWorktreeDialog, LockWorktreeDialog, MoveWorktreeDialog, NewBranchDialog, NewWorktreeDialog,
    PublishDialog, RemoveLeftDialog, RewriteRemoteDialog, SwitchWithChangesDialog,
};
use sgd_workspace::platform::{OsInfo, ToolDiscovery};
use sgd_workspace::settings::AuthenticationFields;
use sgd_workspace::shell::ShellViewModel;
use sgd_workspace::signin::{
    CertificateDialog, CertificatePrompt, CredentialsDialog, CredentialsExtras, CredentialsPlace, CredentialsPrompt,
    CredentialsReason, EngineToken, HostKeyChangedDialog, HostKeyChangedPrompt, LargeFilesServer, PassphraseDialog,
    PassphrasePrompt, RedirectPrompt, RedirectRefusedDialog, SshQuestionDialog, SshQuestionPrompt, UnknownHostDialog,
    UnknownHostPrompt, WindowsAccountDialog, WindowsAccountPrompt,
};
use sgd_workspace::workflow::{
    ChangeSection, CherryPickDialog, CherryPickPlan, CommitEditorDialog, SquashDialog, SquashPlan, StashDialog,
    UndoCommitDialog, discard_question_sample,
};

/// The names `show` knows.
pub const NAMES: &[&str] = &[
    "clone",
    "new-worktree",
    "move-worktree",
    "lock-worktree",
    "delete-worktree",
    "remove-left-worktree",
    "new-branch",
    "long-branch",
    "publish",
    "rewrite-remote",
    "switch",
    "stash",
    "confirm",
    "confirm-destructive",
    "discard",
    "discard-long",
    "discard-many",
    "discard-refused",
    "push-elsewhere",
    "message",
    "error",
    "commit-editor",
    "squash",
    "undo",
    "cherry-pick",
    "cherry-pick-merge",
    "cherry-pick-long",
    "signin-credentials",
    "signin-credentials-rejected",
    "signin-credentials-only-here",
    "signin-credentials-not-saved",
    "signin-credentials-404",
    "signin-credentials-other-account",
    "signin-credentials-long",
    "signin-passphrase",
    "signin-passphrase-signing",
    "signin-ssh-password-jump",
    "signin-ssh-question",
    "signin-unknown-host",
    "signin-host-key-changed",
    "signin-windows-account",
    "signin-certificate",
    "github-accounts-two",
    "github-accounts-empty",
    "github-accounts-error",
];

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
        removal_pending: false,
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

/// Rows of a list of changes, each with its index and worktree codes.
fn rows(files: &[(&str, char, char)]) -> Vec<Change> {
    files
        .iter()
        .map(|(path, index, worktree)| Change {
            path: (*path).into(),
            old_path: None,
            index_code: *index,
            worktree_code: *worktree,
            is_untracked: *index == '?',
            is_unmerged: false,
            is_submodule: false,
            changed_inside: false,
            commit_moved: false,
            head_object: None,
            index_object: None,
        })
        .collect()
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
        "clone" => {
            let discovery = Arc::new(ToolDiscovery::current());
            let fields = cx.new(|_| AuthenticationFields::new(discovery, None).for_clone());
            let parent = Some("C:/projects".into());
            let dialog = cx.new(|cx| CloneDialog::new(parent, Some(fields), true, OsInfo::current(), cx));
            service.update(cx, |service, cx| {
                service.show_over(dialog, cx);
            });
        }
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
        "remove-left-worktree" => {
            let dialog = cx.new(|_| {
                RemoveLeftDialog::new(&sgd_core::HalfMadeWorktree {
                    kind: sgd_core::HalfMadeKind::Worktree,
                    id: "feature-valve-scheduling-across-all-orchard-blocks".into(),
                    folder: Some(PathBuf::from(
                        "C:/projects/orchard-planner-wt/feature-valve-scheduling-across-all-orchard-blocks",
                    )),
                    branch: Some("feature/valve-scheduling-across-all-orchard-blocks".into()),
                    is_abandoned: false,
                })
            });
            dialog.update(cx, |dialog, cx| {
                let file = |n: u32| format!("src/orchard/irrigation/schedules/valve_schedule_for_block_{n}.rs");
                dialog.loaded((1..=12).map(file).collect(), cx)
            });
            service.update(cx, |service, cx| {
                service.show_over(dialog, cx);
            });
        }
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
        "discard" => {
            over!(discard_question_sample(
                ChangeSection::Unstaged,
                rows(&[("src/orchard/Schedule.cs", '.', 'M')]),
                None
            ))
        }
        "discard-long" => over!(discard_question_sample(
            ChangeSection::Unstaged,
            rows(&[(
                "src/orchard/irrigation/schedules/adaptive/soil_moisture_driven_valve_schedule_with_backoff.rs",
                '?',
                '?'
            )]),
            None,
        )),
        "discard-many" => {
            let paths: Vec<String> = (1..=16).map(|n| format!("src/orchard/blocks/valve_schedule_{n}.rs")).collect();
            let mut files: Vec<(&str, char, char)> = paths.iter().map(|path| (path.as_str(), '.', 'M')).collect();
            files.push(("docs/notes.txt", '?', '?'));
            over!(discard_question_sample(ChangeSection::Unstaged, rows(&files), None))
        }
        "discard-refused" => over!(discard_question_sample(
            ChangeSection::Unstaged,
            rows(&[("docs/notes.txt", '.', 'A')]),
            Some(
                "docs/notes.txt was added with intent to add, and its content is in no commit and no index; nothing was \
                 changed"
            ),
        )),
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
        "push-elsewhere" => {
            let dialog = cx.new(|_| {
                let mut dialog = ConfirmationDialog::new(
                    format!("Push \"{long_branch}\" to origin/main?"),
                    format!(
                        "This branch follows origin/main, which has another name. Your 2 commits go to origin/main. \
                         Publishing makes origin/{long_branch} and follows it."
                    ),
                    None,
                    "Push to the upstream",
                    false,
                );
                let state = DialogModel::dialog_mut(&mut dialog);
                state.width = 560.0;
                state.secondary_text = Some("Publish under its own name".into());
                state.initial_focus_cancel = true;
                dialog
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
        "signin-credentials-only-here" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://git.example.com/team/orchard-planner.git".into(),
                host: "git.example.com".into(),
                username: None,
                reason: CredentialsReason::NothingStored,
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: CredentialsExtras {
                    place: CredentialsPlace::Choice {
                        repository: "https://git.example.com/team/orchard-planner.git".into(),
                        fixed: false,
                        offered: true,
                    },
                    other_accounts: vec!["ann".into()],
                    in_a_clone: true,
                    ..Default::default()
                },
            },
            true,
            OsInfo::current(),
        )),
        "signin-credentials-not-saved" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://git.example.com/team/orchard-planner.git".into(),
                host: "git.example.com".into(),
                username: None,
                reason: CredentialsReason::NothingStored,
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: CredentialsExtras {
                    place: CredentialsPlace::NotSaved {
                        repository: "https://git.example.com/team/orchard-planner.git".into(),
                    },
                    ..Default::default()
                },
            },
            true,
            OsInfo::current(),
        )),
        "signin-credentials-404" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://git.example.com/team/orchard-planner.git".into(),
                host: "git.example.com".into(),
                username: Some("ann".into()),
                reason: CredentialsReason::NotShown,
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: CredentialsExtras {
                    place: CredentialsPlace::Choice {
                        repository: "https://git.example.com/team/orchard-planner.git".into(),
                        fixed: false,
                        offered: true,
                    },
                    other_accounts: vec!["bob".into()],
                    in_a_clone: true,
                    ..Default::default()
                },
            },
            true,
            OsInfo::current(),
        )),
        "signin-credentials-other-account" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://git.example.com/team/orchard-planner.git".into(),
                host: "git.example.com".into(),
                username: Some("bob".into()),
                reason: CredentialsReason::NothingStored,
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: CredentialsExtras {
                    place: CredentialsPlace::Choice {
                        repository: "https://git.example.com/team/orchard-planner.git".into(),
                        fixed: false,
                        offered: true,
                    },
                    other_accounts: vec!["ann".into()],
                    in_a_clone: true,
                    ..Default::default()
                },
            },
            true,
            OsInfo::current(),
        )),
        "signin-credentials" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://git.example.com/team/orchard-planner.git".into(),
                host: "git.example.com".into(),
                username: None,
                reason: CredentialsReason::NothingStored,
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: Default::default(),
            },
            true,
            OsInfo::current(),
        )),
        "signin-credentials-rejected" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://github.com/example/orchard-planner.git".into(),
                host: "github.com".into(),
                username: Some("alex-example".into()),
                reason: CredentialsReason::Rejected,
                saved_refused: true,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: Default::default(),
            },
            true,
            OsInfo::current(),
        )),
        "signin-credentials-http" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "http://git.internal.example.com:8080/team/orchard-planner.git".into(),
                host: "git.internal.example.com".into(),
                username: Some("alex-example".into()),
                reason: CredentialsReason::NothingStored,
                saved_refused: false,
                username_locked: true,
                large_files: None,
                header_kept_back: None,
                extras: Default::default(),
            },
            true,
            OsInfo::current(),
        )),
        "signin-credentials-long" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://git.internal.engineering.orchard-planner.example.com/team/orchard-planner.git".into(),
                host: "git.internal.engineering.orchard-planner.example.com".into(),
                username: Some("alexandra.example-with-a-long-account-name".into()),
                reason: CredentialsReason::Rejected,
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: Default::default(),
            },
            false,
            OsInfo::current(),
        )),
        "signin-credentials-large-files" => over!(CredentialsDialog::new(
            CredentialsPrompt {
                url: "https://media.assets.example.net".into(),
                host: "media.assets.example.net".into(),
                username: None,
                reason: CredentialsReason::NothingStored,
                saved_refused: false,
                username_locked: false,
                large_files: Some(LargeFilesServer::NamedByRepository),
                header_kept_back: Some(
                    "The header in http.extraHeader was not sent to this server. To send it there, set \
                     http.https://media.assets.example.net.extraHeader."
                        .into(),
                ),
                extras: Default::default(),
            },
            true,
            OsInfo::current(),
        )),
        "signin-passphrase" => over!(PassphraseDialog::new(PassphrasePrompt {
            key_path: PathBuf::from("C:/Users/example/.ssh/id_ed25519_orchard_planner_deploy_key"),
            rejected: false,
            signing: false,
        })),
        "signin-passphrase-signing" => over!(PassphraseDialog::new(PassphrasePrompt {
            key_path: PathBuf::from("C:/Users/example/.ssh/id_ed25519_signing"),
            rejected: true,
            signing: true,
        })),
        "signin-ssh-password-jump" => over!(SshQuestionDialog::new(SshQuestionPrompt {
            host: "git.example.com".into(),
            port: 2222,
            password: Some(("alexandra".into(), "jump.engineering.example.com".into())),
            text: String::new(),
            rejected: false,
            token: EngineToken::none(),
        })),
        "signin-ssh-question" => over!(SshQuestionDialog::new(SshQuestionPrompt {
            host: "git.internal.engineering.orchard-planner.example.com".into(),
            port: 22,
            password: None,
            text:
                "(git@git.internal.engineering.orchard-planner.example.com) Enter the six digits your phone shows, or \
                   press 1 for a call:\nVerification code:"
                    .into(),
            rejected: true,
            token: EngineToken::none(),
        })),
        "signin-unknown-host" => over!(UnknownHostDialog::new(UnknownHostPrompt {
            host: "git.example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:uNiVeRsAlLySuRpRiSiNgLyLoNgFiNgErPrInTbAsE64TeXtHeRe".into(),
            known_key_types: vec!["ssh-rsa".into()],
            known_hosts_file: PathBuf::from("C:/Users/example/.ssh/known_hosts"),
            alias: None,
            strict: false,
            token: EngineToken::none(),
        })),
        "signin-unknown-host-strict" => over!(UnknownHostDialog::new(UnknownHostPrompt {
            host: "git.example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:uNiVeRsAlLySuRpRiSiNgLyLoNgFiNgErPrInTbAsE64TeXtHeRe".into(),
            known_key_types: Vec::new(),
            known_hosts_file: PathBuf::from("C:/Users/example/.ssh/known_hosts"),
            alias: Some("orchard-git".into()),
            strict: true,
            token: EngineToken::none(),
        })),
        "signin-host-key-revoked" => over!(HostKeyChangedDialog::new(HostKeyChangedPrompt {
            host: "git.example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:uNiVeRsAlLySuRpRiSiNgLyLoNgFiNgErPrInTbAsE64TeXtHeRe".into(),
            known_fingerprints: Vec::new(),
            revoked: true,
            known_hosts_file: Some(PathBuf::from("C:/Users/example/.ssh/known_hosts")),
        })),
        "signin-redirect" => over!(RedirectRefusedDialog::new(RedirectPrompt {
            from: "https://git.example.com".into(),
            to: "https://git-new.example.net/team/orchard-planner.git".into(),
        })),
        "signin-host-key-changed" => over!(HostKeyChangedDialog::new(HostKeyChangedPrompt {
            host: "git.example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:uNiVeRsAlLySuRpRiSiNgLyLoNgFiNgErPrInTbAsE64TeXtHeRe".into(),
            known_fingerprints: vec!["SHA256:oLdKeYfInGeRpRiNtThAtWaSsAvEdBeFoReAnDiSnOwGoNe00".into()],
            revoked: false,
            known_hosts_file: Some(PathBuf::from("C:/Users/example/.ssh/known_hosts")),
        })),
        "signin-windows-account" => {
            over!(WindowsAccountDialog::new(WindowsAccountPrompt {
                host: "tfs.internal.example.com".into(),
                origin: "https://tfs.internal.example.com".into(),
                // an NTLM server: a third button for a name and password
                password: Some(CredentialsPrompt {
                    url: "https://tfs.internal.example.com/team/repo.git".into(),
                    host: "tfs.internal.example.com".into(),
                    username: None,
                    reason: CredentialsReason::NothingStored,
                    saved_refused: false,
                    username_locked: false,
                    large_files: None,
                    header_kept_back: None,
                    extras: Default::default(),
                }),
            }))
        }
        "signin-certificate" => over!(CertificateDialog::new(CertificatePrompt {
            host: "git.internal.example.com".into(),
            port: Some(8443),
            fingerprint:
                "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89".into(),
            replaces: None,
            token: EngineToken::none(),
        })),
        "signin-certificate-replaces" => over!(CertificateDialog::new(CertificatePrompt {
            host: "git.internal.example.com".into(),
            port: Some(8443),
            fingerprint:
                "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89".into(),
            replaces: Some("SHA256:oLdCeRtIfIcAtEfInGeRpRiNtThAtWaSsAvEdBeFoRe0000000".into()),
            token: EngineToken::none(),
        })),
        "github-accounts-two" => show_accounts(shell, SampleAccounts::Listed(&["alex-example", "alex-work"]), cx),
        "github-accounts-empty" => show_accounts(shell, SampleAccounts::Listed(&[]), cx),
        "github-accounts-error" => show_accounts(shell, SampleAccounts::Broken, cx),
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

/// What the GitHub accounts samples read: a fixed list, or a store that cannot be read. Never a real store.
enum SampleAccounts {
    Listed(&'static [&'static str]),
    Broken,
}

struct SampleStore(SampleAccounts);

impl sgd_workspace::settings::GitHubAccounts for SampleStore {
    fn list(&self, _: &sgd_core::Cancel) -> anyhow::Result<Vec<String>> {
        match &self.0 {
            SampleAccounts::Listed(names) => Ok(names.iter().map(ToString::to_string).collect()),
            SampleAccounts::Broken => anyhow::bail!("The credential store could not be read. Try again later."),
        }
    }

    fn forget(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }

    fn can_save(&self) -> bool {
        false
    }

    fn sign_in(&self, _: &str, _: &sgd_workspace::secret::Secret) -> anyhow::Result<()> {
        Ok(())
    }
}

fn show_accounts(shell: &Entity<ShellViewModel>, store: SampleAccounts, cx: &mut App) {
    if let Some(feature) = shell.read(cx).settings_feature().cloned() {
        let store: std::sync::Arc<dyn sgd_workspace::settings::GitHubAccounts> =
            std::sync::Arc::new(SampleStore(store));
        let _shown = feature.show_github_accounts(Some(store), cx);
    }
}
