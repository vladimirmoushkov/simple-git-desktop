//! Port of the write side of `ChangesGitTests.cs` (the other tests of that file are in `changes.rs`) and of
//! `CommitLabelTests.cs`: stage, unstage, commit and undo against real Git on disposable repositories, each outcome
//! compared with the Git CLI.

mod common;

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui::TestAppContext;
use sgd_workspace::commands::changes_commands;
use sgd_workspace::dialogs::{ConfirmationDialog, DialogDefault, DialogModel as _};
use sgd_workspace::settings::GitIdentity;
use sgd_workspace::workflow::{ChangeSection, FileItem, UndoCommitDialog, WorkspaceEvent};

use common::{Harness, Sandbox, Slot, drain, head, pump, run, status};

fn pairs(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    entries.iter().map(|(code, path)| (code.to_string(), path.to_string())).collect()
}

fn sorted_by_path(mut entries: Vec<(String, String)>) -> Vec<(String, String)> {
    entries.sort_by(|a, b| a.1.cmp(&b.1));
    entries
}

fn stage(app: &Harness, cx: &mut TestAppContext, items: &[Arc<FileItem>]) -> bool {
    let task = app.actions.update(cx, |actions, cx| actions.stage(items, cx));
    let result = Slot::of(task, cx).wait(cx);
    app.when_idle(cx);
    result
}

fn unstage(app: &Harness, cx: &mut TestAppContext, items: &[Arc<FileItem>]) -> bool {
    let task = app.actions.update(cx, |actions, cx| actions.unstage(items, cx));
    let result = Slot::of(task, cx).wait(cx);
    app.when_idle(cx);
    result
}

fn stage_all(app: &Harness, cx: &mut TestAppContext) -> bool {
    let items = app.changes.read_with(cx, |changes, _| changes.unstaged().to_vec());
    stage(app, cx, &items)
}

/// The checkout opened over the Git program or over the built-in engine (`native`): the same cases run on both routes.
fn open_on(
    cx: &mut TestAppContext,
    repo: &Path,
    native: bool,
    configure: impl FnOnce(&mut sgd_workspace::settings::AppSettings),
) -> (Harness, Option<sgd_core::Git>) {
    if native {
        let (app, git) = Harness::open_native_configured(cx, repo, configure);
        (app, Some(git))
    } else {
        (Harness::open_configured(cx, repo, configure), None)
    }
}

fn no_program_was_asked(git: Option<sgd_core::Git>) {
    if let Some(git) = git {
        assert_eq!(git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
    }
}

fn commit(app: &Harness, cx: &mut TestAppContext) -> bool {
    let task = app.actions.update(cx, |actions, cx| actions.commit(cx));
    Slot::of(task, cx).wait(cx)
}

/// The identity read from Git's configuration has arrived (Commit can be enabled).
fn wait_identity(app: &Harness, cx: &mut TestAppContext) {
    assert!(pump(cx, |cx| app.composer.read_with(cx, |composer, _| composer.has_identity())), "no commit identity");
}

fn wait_pending(app: &Harness, cx: &mut TestAppContext, subject: &str) {
    let found = pump(cx, |cx| {
        app.composer.read_with(cx, |composer, _| composer.pending_commit().is_some_and(|c| c.subject == subject))
    });
    assert!(found, "the unpushed strip never showed {subject:?}");
}

fn open_checkout(app: &Harness, cx: &mut TestAppContext, checkout: &Path) {
    app.controller.update(cx, |controller, cx| controller.open(checkout, cx));
    let name = checkout.file_name().unwrap().to_string_lossy().into_owned();
    let opened = pump(cx, |cx| {
        app.controller.read_with(cx, |controller, _| {
            !controller.is_opening()
                && controller.session().is_some_and(|session| {
                    Path::new(&session.checkout_path()).file_name().is_some_and(|n| n.to_string_lossy() == name)
                })
        })
    });
    assert!(opened, "the checkout did not open");
    app.when_idle(cx);
}

/// The undo confirmation of the composer's strip: shared with History's, so destructive with Cancel as the default.
fn undo(app: &Harness, cx: &mut TestAppContext) -> bool {
    undo_inspecting(app, cx, |_| {})
}

fn undo_inspecting(app: &Harness, cx: &mut TestAppContext, inspect: impl FnOnce(String)) -> bool {
    let task = app.actions.update(cx, |actions, cx| actions.undo(cx));
    let result = Slot::of(task, cx);
    let dialog = app.wait_dialog::<UndoCommitDialog>(cx);
    dialog.read_with(cx, |dialog, _| {
        inspect(dialog.explanation());
        assert!(dialog.dialog().destructive);
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
    });
    app.accept(cx);
    let result = result.wait(cx);
    app.when_idle(cx);
    result
}

// C#: ChangesGitTests.Staging_in_one_linked_worktree_leaves_the_other_untouched.
#[gpui::test]
fn staging_in_one_linked_worktree_leaves_the_other_untouched(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stage_linked");
    let main = sandbox.repository("main", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    let linked = sandbox.path(&["linked"]);
    run(&main, &["worktree", "add", "-q", "-b", "feature", linked.to_str().unwrap()]);
    sandbox.write(&main, "a.txt", "one changed in main\n");
    sandbox.write(&linked, "a.txt", "one changed in linked\n");
    sandbox.write(&linked, "b.txt", "two changed in linked\n");
    run(&linked, &["add", "b.txt"]);

    let app = Harness::open(cx, &main);
    let a = app.unstaged(cx, "a.txt");
    assert!(stage(&app, cx, &[a]));
    assert_eq!(status(&main), pairs(&[("M ", "a.txt")]));
    assert_eq!(sorted_by_path(status(&linked)), pairs(&[(" M", "a.txt"), ("M ", "b.txt")]));
    assert_eq!(app.staged_paths(cx), ["a.txt"]);

    // Open the linked worktree and unstage there: main keeps its staging.
    open_checkout(&app, cx, &linked);
    let staged = app.changes.read_with(cx, |changes, _| changes.staged().to_vec());
    assert!(unstage(&app, cx, &staged));
    assert_eq!(sorted_by_path(status(&linked)), pairs(&[(" M", "a.txt"), (" M", "b.txt")]));
    assert_eq!(status(&main), pairs(&[("M ", "a.txt")]));
}

// C#: ChangesGitTests.Renames_stage_and_unstage_as_one_change.
#[gpui::test]
fn renames_stage_and_unstage_as_one_change(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("renames");
    let repo =
        sandbox.repository("renames", &[("old name.txt", "content that stays the same\nline two\nline three\n")]);
    run(&repo, &["mv", "old name.txt", "new name.txt"]);
    let app = Harness::open(cx, &repo);
    let renamed = app.staged(cx, "new name.txt");
    assert_eq!(renamed.old_path.as_deref(), Some("old name.txt"));
    assert_eq!(renamed.status_kind, sgd_workspace::workflow::FileStatusKind::Renamed);

    assert!(unstage(&app, cx, &[renamed]));
    let mut entries = status(&repo);
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(entries, pairs(&[(" D", "old name.txt"), ("??", "new name.txt")]));

    // Stage the deletion and the new file together: Git records the rename again.
    assert!(stage_all(&app, cx));
    assert_eq!(status(&repo), pairs(&[("R ", "new name.txt")]));
    app.changes.read_with(cx, |changes, _| {
        assert_eq!(changes.selection().count(), 1);
        assert_eq!(changes.selection().section(), ChangeSection::Staged);
    });
}

// C#: ChangesGitTests.Paths_with_spaces_Unicode_and_glob_characters_stage_literally.
#[gpui::test]
fn paths_with_spaces_unicode_and_glob_characters_stage_literally(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("paths");
    let repo = sandbox.repository("paths", &[("seed.txt", "seed\n")]);
    sandbox.write(&repo, "dir with spaces/file name.txt", "spaces\n");
    sandbox.write(&repo, "unicode/zażółć gęślą.txt", "unicode\n");
    sandbox.write(&repo, "x[ab].txt", "brackets\n");
    sandbox.write(&repo, "xa.txt", "must stay unstaged\n");
    let app = Harness::open(cx, &repo);
    let targets = [
        app.unstaged(cx, "dir with spaces/file name.txt"),
        app.unstaged(cx, "unicode/zażółć gęślą.txt"),
        app.unstaged(cx, "x[ab].txt"),
    ];
    assert!(stage(&app, cx, &targets));
    let status: std::collections::HashMap<_, _> = common::status(&repo).into_iter().map(|(c, p)| (p, c)).collect();
    assert_eq!(status["dir with spaces/file name.txt"], "A ");
    assert_eq!(status["unicode/zażółć gęślą.txt"], "A ");
    assert_eq!(status["x[ab].txt"], "A ");
    assert_eq!(status["xa.txt"], "??");
}

// C#: ChangesGitTests.Deletions_CRLF_LF_and_binary_files_stage_byte_for_byte.
#[gpui::test]
fn deletions_crlf_lf_and_binary_files_stage_byte_for_byte(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("content");
    let repo = sandbox
        .repository("content", &[("crlf.txt", "one\r\ntwo\r\n"), ("lf.txt", "one\ntwo\n"), ("gone.txt", "bye\n")]);
    let ascending: Vec<u8> = (0..=255).collect();
    let descending: Vec<u8> = (0..=255).rev().collect();
    sandbox.write_bytes(&repo, "logo.bin", &ascending);
    run(&repo, &["add", "logo.bin"]);
    run(&repo, &["commit", "-q", "-m", "binary"]);
    sandbox.write(&repo, "crlf.txt", "one\r\ntwo changed\r\n");
    sandbox.write(&repo, "lf.txt", "one\ntwo changed\n");
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    sandbox.write_bytes(&repo, "logo.bin", &descending);
    let app = Harness::open(cx, &repo);
    assert_eq!(app.unstaged(cx, "gone.txt").status_kind, sgd_workspace::workflow::FileStatusKind::Deleted);
    assert!(stage_all(&app, cx));
    let mut entries = status(&repo);
    entries.sort();
    assert_eq!(entries, {
        let mut expected = pairs(&[("D ", "gone.txt"), ("M ", "crlf.txt"), ("M ", "lf.txt"), ("M ", "logo.bin")]);
        expected.sort();
        expected
    });
    assert_eq!(run(&repo, &["show", ":crlf.txt"]), "one\r\ntwo changed\r\n");
    assert_eq!(run(&repo, &["show", ":lf.txt"]), "one\ntwo changed\n");
    assert_eq!(run(&repo, &["hash-object", "logo.bin"]).trim(), run(&repo, &["rev-parse", ":logo.bin"]).trim());
}

// C#: ChangesGitTests.Conflicts_are_marked_block_the_commit_and_stage_as_resolved.
#[gpui::test]
fn conflicts_are_marked_block_the_commit_and_stage_as_resolved(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("conflict");
    let repo = sandbox.repository("conflict", &[("shared.txt", "base\n")]);
    run(&repo, &["checkout", "-q", "-b", "other"]);
    sandbox.write(&repo, "shared.txt", "other\n");
    run(&repo, &["commit", "-q", "-am", "other"]);
    run(&repo, &["checkout", "-q", "main"]);
    sandbox.write(&repo, "shared.txt", "main\n");
    run(&repo, &["commit", "-q", "-am", "main"]);
    // The merge stops with a conflict (exit code 1).
    let merge = std::process::Command::new(common::git_executable())
        .current_dir(&repo)
        .args(["merge", "other"])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(!merge.status.success());

    let app = Harness::open(cx, &repo);
    let conflict = app.unstaged(cx, "shared.txt");
    assert!(conflict.is_conflict());
    assert_eq!(conflict.letter.as_ref(), "!");
    assert!(app.staged_paths(cx).is_empty());
    wait_identity(&app, cx);
    app.type_message(cx, "Merge other");
    let reason = app.composer.read_with(cx, |composer, cx| composer.commit_blocked_reason(cx));
    assert_eq!(reason.as_deref(), Some("Resolve the conflicts before committing"));
    // The status row says what is in progress, as R32 did (PARITY §5).
    let status_row = app.shell.read_with(cx, |shell, _| shell.status().clone());
    assert!(pump(cx, |cx| {
        status_row.read_with(cx, |status, _| status.idle_text().as_ref() == "Merge in progress. Resolve, then commit.")
    }));

    sandbox.write(&repo, "shared.txt", "resolved\n");
    assert!(stage(&app, cx, &[conflict]));
    assert_eq!(status(&repo), pairs(&[("M ", "shared.txt")]));
    assert_eq!(app.composer.read_with(cx, |composer, cx| composer.commit_blocked_reason(cx)), None);
}

// C#: ChangesGitTests.The_first_commit_of_an_empty_repository_and_its_undo.
#[gpui::test]
fn the_first_commit_of_an_empty_repository_and_its_undo(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("first_commit");
    let repo = sandbox.repository("empty", &[]);
    sandbox.write(&repo, "first.txt", "first\n");
    let app = Harness::open(cx, &repo);
    assert!(stage_all(&app, cx));
    wait_identity(&app, cx);
    app.type_message(cx, "  First commit\n\nBody  ");
    let commands = app.shell.read_with(cx, |shell, _| shell.commands().clone());
    assert!(commands.read_with(cx, |commands, cx| commands.can_execute(changes_commands::COMMIT, cx)));
    assert!(commit(&app, cx));
    app.when_idle(cx);
    assert_eq!(run(&repo, &["log", "-1", "--format=%B"]).trim(), "First commit\n\nBody");
    assert_eq!(run(&repo, &["log", "-1", "--format=%an <%ae>"]).trim(), "Test Author <test@example.invalid>");
    assert_eq!(app.message(cx), "");
    wait_pending(&app, cx, "First commit");
    assert!(app.composer.read_with(cx, |composer, cx| composer.pending_caption(cx)).contains("Not published"));

    // Undo the root commit: the branch is unborn again, the file is untracked, the message is back.
    let task = app.actions.update(cx, |actions, cx| actions.undo(cx));
    let result = Slot::of(task, cx);
    let dialog = app.wait_dialog::<UndoCommitDialog>(cx);
    let asked = dialog.read_with(cx, |dialog, _| dialog.dialog().subtitle.clone().unwrap_or_default());
    assert!(asked.starts_with("It is the first one: main will have no commits."), "{asked}");
    app.accept(cx);
    assert!(result.wait(cx));
    app.when_idle(cx);
    assert_eq!(status(&repo), pairs(&[("??", "first.txt")]));
    assert_eq!(app.message(cx), "First commit\n\nBody");
    assert!(app.composer.read_with(cx, |composer, _| composer.pending_commit().is_none()));
}

// C#: ChangesGitTests.Undo_with_a_clean_index_returns_the_changes_to_Unstaged.
#[gpui::test]
fn undo_with_a_clean_index_returns_the_changes_to_unstaged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo_clean");
    let repo = sandbox.repository("undo-clean", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["commit", "-q", "-am", "Change a"]);
    let app = Harness::open(cx, &repo);
    wait_pending(&app, cx, "Change a");
    assert!(app.composer.read_with(cx, |composer, cx| composer.undo_tooltip(cx)).contains("return to Unstaged"));
    assert!(undo(&app, cx));
    assert_eq!(status(&repo), pairs(&[(" M", "a.txt")]));
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a changed\n");
    assert_eq!(app.message(cx), "Change a");
    assert_eq!(
        app.changes.read_with(cx, |changes, _| changes.selected().map(|item| item.path.clone())).as_deref(),
        Some("a.txt")
    );
    assert_eq!(app.notice(cx).as_deref(), Some("Commit undone · changes unstaged"));
}

// C#: ChangesGitTests.Undo_with_staged_changes_keeps_the_staging_and_adds_the_commit.
#[gpui::test]
fn undo_with_staged_changes_keeps_the_staging_and_adds_the_commit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo_staged");
    let repo = sandbox.repository("undo-staged", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["commit", "-q", "-am", "Change a"]);
    sandbox.write(&repo, "b.txt", "b staged\n");
    run(&repo, &["add", "b.txt"]);
    let app = Harness::open(cx, &repo);
    wait_pending(&app, cx, "Change a");
    app.type_message(cx, "Existing draft");
    assert!(
        app.composer
            .read_with(cx, |composer, cx| composer.undo_tooltip(cx))
            .contains("staged together with the files already staged")
    );
    assert!(undo(&app, cx));
    assert_eq!(sorted_by_path(status(&repo)), pairs(&[("M ", "a.txt"), ("M ", "b.txt")]));
    // The composer had a draft: it is kept (the undone message is not lost: it is in the reflog and the notice).
    assert_eq!(app.message(cx), "Existing draft");
    assert_eq!(app.changes.read_with(cx, |changes, _| changes.selection().section()), ChangeSection::Staged);
    assert_eq!(app.notice(cx).as_deref(), Some("Commit undone · changes staged"));
}

// C#: ChangesGitTests.A_detached_HEAD_commits_but_offers_no_strip_or_undo.
#[gpui::test]
fn a_detached_head_commits_but_offers_no_strip_or_undo(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("detached");
    let repo = sandbox.repository("detached", &[("a.txt", "a\n")]);
    run(&repo, &["checkout", "-q", "--detach"]);
    sandbox.write(&repo, "a.txt", "a detached\n");
    run(&repo, &["add", "a.txt"]);
    let app = Harness::open(cx, &repo);
    wait_identity(&app, cx);
    app.type_message(cx, "Detached commit");
    assert!(commit(&app, cx));
    app.when_idle(cx);
    assert_eq!(run(&repo, &["log", "-1", "--format=%s"]).trim(), "Detached commit");
    app.composer.read_with(cx, |composer, cx| {
        assert!(composer.pending_commit().is_none());
        assert!(!composer.can_undo(cx));
    });
}

fn executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap(); // Git runs executable hooks only
    }
    let _ = path;
}

// C#: ChangesGitTests.A_failing_hook_keeps_the_draft_and_its_output_is_in_the_details.
fn a_failing_hook_keeps_the_draft_and_its_output_is_in_the_details_on(cx: &mut TestAppContext, native: bool) {
    let sandbox = Sandbox::new(if native { "hook_native" } else { "hook" });
    let repo = sandbox.repository("hook", &[("a.txt", "a\n")]);
    let hook = sandbox.write(
        &repo,
        ".git/hooks/pre-commit",
        "#!/bin/sh\necho 'lint: trailing whitespace in a.txt' >&2\nexit 1\n",
    );
    executable(&hook);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["add", "a.txt"]);
    let before = head(&repo);
    let (app, git) = open_on(cx, &repo, native, |_| {});
    wait_identity(&app, cx);
    app.type_message(cx, "Rejected by the hook");
    assert!(!commit(&app, cx));
    app.when_idle(cx);
    let error = app.operations.read_with(cx, |operations, _| operations.error().cloned()).expect("an error");
    assert!(error.details.contains("lint: trailing whitespace in a.txt"), "{}", error.details);
    assert_eq!(app.message(cx), "Rejected by the hook");
    assert_eq!(status(&repo), pairs(&[("M ", "a.txt")]));
    // The state after a failed hook is the state before the commit: no new commit, the staged file still staged.
    assert_eq!(head(&repo), before);
    assert!(app.composer.read_with(cx, |composer, cx| composer.can_commit(cx)), "the commit can be tried again");
    no_program_was_asked(git);
}

// C#: ChangesGitTests.A_failing_hook_keeps_the_draft_and_its_output_is_in_the_details.
#[gpui::test]
fn a_failing_hook_keeps_the_draft_and_its_output_is_in_the_details(cx: &mut TestAppContext) {
    a_failing_hook_keeps_the_draft_and_its_output_is_in_the_details_on(cx, false);
}

#[gpui::test]
fn a_failing_hook_keeps_the_draft_and_its_output_is_in_the_details_in_process(cx: &mut TestAppContext) {
    a_failing_hook_keeps_the_draft_and_its_output_is_in_the_details_on(cx, true);
}

// C#: ChangesGitTests.An_explicit_identity_is_the_commit_author.
fn an_explicit_identity_is_the_commit_author_on(cx: &mut TestAppContext, native: bool) {
    let sandbox = Sandbox::new(if native { "identity_native" } else { "identity" });
    let repo = sandbox.repository("identity", &[("a.txt", "a\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["add", "a.txt"]);
    let (app, git) = open_on(cx, &repo, native, |settings| {
        settings.author_profiles = vec![GitIdentity::new("Robin Example", "robin@example.invalid")];
    });
    let robin = app
        .composer
        .read_with(cx, |composer, cx| {
            composer.identity_options(cx).into_iter().find(|option| option.label == "Robin Example")
        })
        .and_then(|option| option.choice)
        .expect("Robin's profile is offered");
    app.composer.update(cx, |composer, cx| composer.choose(robin, cx));
    app.type_message(cx, "Authored by Robin");
    wait_identity(&app, cx);
    assert!(commit(&app, cx));
    assert_eq!(run(&repo, &["log", "-1", "--format=%an <%ae>"]).trim(), "Robin Example <robin@example.invalid>");
    assert_eq!(run(&repo, &["log", "-1", "--format=%cn <%ce>"]).trim(), "Robin Example <robin@example.invalid>");
    no_program_was_asked(git);
}

// C#: ChangesGitTests.An_explicit_identity_is_the_commit_author.
#[gpui::test]
fn an_explicit_identity_is_the_commit_author(cx: &mut TestAppContext) {
    an_explicit_identity_is_the_commit_author_on(cx, false);
}

#[gpui::test]
fn an_explicit_identity_is_the_commit_author_in_process(cx: &mut TestAppContext) {
    an_explicit_identity_is_the_commit_author_on(cx, true);
}

// C#: ChangesGitTests.Drafts_are_kept_per_checkout_across_switches_and_restarts_until_committed.
#[gpui::test]
fn drafts_are_kept_per_checkout_across_switches_and_restarts_until_committed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("drafts");
    let main = sandbox.repository("drafts", &[("a.txt", "a\n")]);
    let linked = sandbox.path(&["drafts-linked"]);
    run(&main, &["worktree", "add", "-q", "-b", "feature", linked.to_str().unwrap()]);
    sandbox.write(&main, "a.txt", "a changed\n");
    run(&main, &["add", "a.txt"]);

    let app = Harness::open(cx, &main);
    app.type_message(cx, "Main draft");
    open_checkout(&app, cx, &linked);
    assert_eq!(app.message(cx), "");
    app.type_message(cx, "Linked draft");
    open_checkout(&app, cx, &main);
    assert_eq!(app.message(cx), "Main draft");

    // A restart (new shell, same settings location) restores the draft of the checkout it opens.
    let restarted = app.restart(cx, &main);
    assert!(pump(cx, |cx| restarted.message(cx) == "Main draft"));
    restarted.when_idle(cx);
    wait_identity(&restarted, cx);
    assert!(commit(&restarted, cx));
    assert_eq!(restarted.message(cx), "");

    let again = restarted.restart(cx, &main);
    drain(cx, 300);
    assert_eq!(again.message(cx), "");
    open_checkout(&again, cx, &linked);
    assert_eq!(again.message(cx), "Linked draft");
}

// C#: ChangesGitTests.An_edit_during_the_commit_keeps_the_new_draft.
#[gpui::test]
fn an_edit_during_the_commit_keeps_the_new_draft(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("draft_race");
    let repo = sandbox.repository("draft-race", &[("a.txt", "a\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["add", "a.txt"]);
    let app = Harness::open(cx, &repo);
    wait_identity(&app, cx);
    app.type_message(cx, "Submitted");
    let task = app.actions.update(cx, |actions, cx| actions.commit(cx));
    let result = Slot::of(task, cx);
    app.type_message(cx, "Typed while committing");
    assert!(result.wait(cx));
    assert_eq!(run(&repo, &["log", "-1", "--format=%s"]).trim(), "Submitted");
    assert_eq!(app.message(cx), "Typed while committing");
}

// C#: ChangesGitTests.A_selection_made_while_Git_reads_after_a_write_is_respected.
#[gpui::test]
fn a_selection_made_while_git_reads_after_a_write_is_respected(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("respect");
    let repo = sandbox.repository("respect", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        sandbox.write(&repo, name, &format!("{} changed\n", &name[..1]));
    }
    let app = Harness::open(cx, &repo);
    // The refresh that follows the write is still reading when it starts: the user picks c.txt.
    let picked = Rc::new(Cell::new(false));
    let _pick = {
        let (changes, controller, picked) = (app.changes.clone(), app.controller.clone(), picked.clone());
        cx.update(|cx| {
            cx.subscribe(&controller, move |_, event: &WorkspaceEvent, cx| {
                if matches!(event, WorkspaceEvent::RefreshStarted { .. }) && !picked.replace(true) {
                    let c = changes.read(cx).unstaged().iter().find(|item| item.path == "c.txt").cloned();
                    changes.update(cx, |changes, cx| changes.select(c.as_ref(), cx));
                }
            })
        })
    };
    let a = app.unstaged(cx, "a.txt");
    assert!(stage(&app, cx, &[a]));
    assert!(picked.get());
    app.changes.read_with(cx, |changes, cx| {
        assert_eq!(changes.selected().map(|item| item.path.as_str()), Some("c.txt"));
        assert_eq!(changes.comparison().read(cx).request().map(|request| request.path.as_str()), Some("c.txt"));
    });

    // Without the user's choice the selection moves to the file that took a.txt's place.
    drop(_pick);
    let c = app.unstaged(cx, "c.txt");
    assert!(stage(&app, cx, &[c]));
    assert_eq!(
        app.changes.read_with(cx, |changes, _| changes.selected().map(|item| item.path.clone())).as_deref(),
        Some("b.txt")
    );
}

// C#: ChangesGitTests.The_unpushed_strip_leaves_once_the_commit_is_on_the_upstream.
#[gpui::test]
fn the_unpushed_strip_leaves_once_the_commit_is_on_the_upstream(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("strip");
    // A clone of a bare origin with one pushed commit (QA Linux D1).
    let seed = sandbox.repository("seed", &[("a.txt", "a\n")]);
    let origin = sandbox.path(&["origin.git"]);
    run(&sandbox.root, &["clone", "-q", "--bare", seed.to_str().unwrap(), origin.to_str().unwrap()]);
    let work = sandbox.path(&["work"]);
    run(&sandbox.root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]);
    sandbox.write(&work, "a.txt", "a changed\n");
    let app = Harness::open(cx, &work);
    assert!(stage_all(&app, cx));
    wait_identity(&app, cx);
    app.type_message(cx, "Change a");
    assert!(commit(&app, cx));
    app.when_idle(cx);
    wait_pending(&app, cx, "Change a");
    assert!(app.composer.read_with(cx, |composer, cx| composer.pending_caption(cx)).starts_with("Not pushed"));

    // Pushed elsewhere (the CLI), then F5: the commit is on the upstream, so the strip leaves.
    run(&work, &["push", "-q", "origin", "HEAD"]);
    assert_eq!(run(&work, &["rev-list", "@{upstream}..HEAD"]).trim(), "");
    app.refresh(cx);
    assert!(pump(cx, |cx| app.composer.read_with(cx, |composer, _| composer.pending_commit().is_none())));
    app.composer.read_with(cx, |composer, cx| {
        assert!(!composer.has_pending_commit());
        assert_eq!(composer.pending_caption(cx), "");
    });
}

/// Git's list of the commits to push can hold one the upstream has, where commit dates are out of order. The strip asks for the
/// ancestor instead.
#[gpui::test]
fn the_unpushed_strip_is_not_shown_for_a_commit_the_upstream_has_whatever_its_date(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stripdates");
    let work = sandbox.repository("work", &[("a.txt", "a\n")]);
    let dated = |when: u64, args: &[&str]| {
        common::run_process(&work, None, &[("GIT_COMMITTER_DATE", &format!("@{when} +0000"))], args).trim().to_string()
    };
    dated(2_200_000_000, &["commit", "-q", "--amend", "--no-edit"]);
    let head = run(&work, &["rev-parse", "HEAD"]).trim().to_string();
    let mut tip = head.clone();
    for number in 1..=10 {
        tip = dated(1_000_000_000 + number, &["commit-tree", "HEAD^{tree}", "-p", &tip, "-m", "later"]);
    }
    let branch = run(&work, &["symbolic-ref", "--short", "HEAD"]).trim().to_string();
    run(&work, &["update-ref", &format!("refs/remotes/origin/{branch}"), &tip]);
    for (key, value) in [
        ("remote.origin.url".to_string(), "nowhere".to_string()),
        ("remote.origin.fetch".to_string(), "+refs/heads/*:refs/remotes/origin/*".to_string()),
        (format!("branch.{branch}.remote"), "origin".to_string()),
        (format!("branch.{branch}.merge"), format!("refs/heads/{branch}")),
    ] {
        run(&work, &["config", &key, &value]);
    }
    assert_eq!(run(&work, &["rev-list", "@{upstream}..HEAD"]).trim(), head);
    let app = Harness::open(cx, &work);
    app.when_idle(cx);
    app.composer.update(cx, |composer, cx| {
        composer.set_recent_commit(Some(head.clone()));
        composer.update_pending(cx);
    });
    app.when_idle(cx);
    app.composer.read_with(cx, |composer, cx| {
        assert_eq!(composer.recent_commit(), Some(head.as_str()));
        assert!(!composer.has_pending_commit(), "{}", composer.pending_caption(cx));
        assert!(!composer.can_undo(cx));
    });

    // The other way round, with the commit not on the upstream: it is shown.
    run(
        &work,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            &dated(1, &["commit-tree", "HEAD^{tree}", "-m", "x"]),
        ],
    );
    app.refresh(cx);
    app.composer.update(cx, |composer, cx| composer.update_pending(cx));
    assert!(pump(cx, |cx| app.composer.read_with(cx, |composer, _| composer.has_pending_commit())));

    // The upstream moves and gets the commit, while the number of commits ahead is still what it was (no status is read here): the
    // strip goes.
    app.when_idle(cx);
    run(&work, &["update-ref", &format!("refs/remotes/origin/{branch}"), &tip]);
    app.composer.update(cx, |composer, cx| composer.update_pending(cx));
    assert!(pump(cx, |cx| app.composer.read_with(cx, |composer, _| !composer.has_pending_commit())));
}

// C#: ChangesGitTests.The_undo_dialog_says_whether_the_message_comes_back_or_the_draft_stays.
#[gpui::test]
fn the_undo_dialog_says_whether_the_message_comes_back_or_the_draft_stays(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo_draft");
    let repo = sandbox.repository("undo-draft", &[("a.txt", "a\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["commit", "-q", "-am", "Change a"]);
    let app = Harness::open(cx, &repo);
    wait_pending(&app, cx, "Change a");

    // An empty box: the message goes back to it.
    let explanation = Rc::new(std::cell::RefCell::new(String::new()));
    let keep = explanation.clone();
    assert!(undo_inspecting(&app, cx, move |text| *keep.borrow_mut() = text));
    assert!(explanation.borrow().ends_with("The message goes back to the commit message box."));
    assert_eq!(app.message(cx), "Change a");

    // A draft in the box: it stays, and the dialog says the undone message is not restored (PARITY §6).
    app.type_message(cx, "");
    run(&repo, &["commit", "-q", "-am", "Change a again"]);
    app.refresh(cx);
    wait_pending(&app, cx, "Change a again");
    app.type_message(cx, "Work in progress");
    let keep = explanation.clone();
    assert!(undo_inspecting(&app, cx, move |text| *keep.borrow_mut() = text));
    let text = explanation.borrow().clone();
    assert!(
        text.ends_with("The draft in the commit message box stays; the undone commit's message is not restored."),
        "{text}"
    );
    assert!(!text.contains("goes back"));
    assert_eq!(app.message(cx), "Work in progress");
}

fn staged_count(app: &Harness, cx: &mut TestAppContext, count: usize) {
    assert!(pump(cx, |cx| app.changes.read_with(cx, |changes, _| changes.staged().len() == count)));
}

// C#: CommitLabelTests.The_button_names_the_branch_and_its_tooltip_and_name_count_the_files.
#[gpui::test]
fn the_button_names_the_branch_and_its_tooltip_and_name_count_the_files(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("label");
    let repo = sandbox.repository(
        "label",
        &[(
            "seed.txt", "seed
",
        )],
    );
    run(&repo, &["checkout", "--quiet", "-b", "feature/x"]);
    sandbox.write(
        &repo, "one.txt", "1
",
    );
    sandbox.write(
        &repo, "two.txt", "2
",
    );
    run(&repo, &["add", "one.txt", "two.txt"]);
    let app = Harness::open(cx, &repo);
    staged_count(&app, cx, 2);
    app.composer.read_with(cx, |composer, cx| {
        assert_eq!(composer.commit_text(cx), "Commit to feature/x");
        assert_eq!(composer.commit_access_prefix(cx), "Co_mmit to");
        assert_eq!(composer.commit_branch_text(cx), "feature/x");
        assert_eq!(composer.commit_accessible_name(cx), "Commit 2 files to feature/x");
        assert_eq!(composer.commit_files_text(cx), "Commit 2 files");
    });

    let commands = app.shell.read_with(cx, |shell, _| shell.commands().clone());
    app.type_message(cx, "Add two files");
    let enabled = |cx: &mut TestAppContext| {
        commands.read_with(cx, |commands, cx| commands.can_execute(changes_commands::COMMIT, cx))
    };
    assert!(pump(cx, |cx| enabled(cx)), "{:?}", app.composer.read_with(cx, |c, cx| c.commit_blocked_reason(cx)));
    let tooltip = |cx: &mut TestAppContext| {
        commands.read_with(cx, |commands, _| {
            commands.get(changes_commands::COMMIT).map(|command| {
                (command.tooltip().to_string(), command.gesture_text().map(|g| g.to_string()).unwrap_or_default())
            })
        })
    };
    let (text, gesture) = tooltip(cx).expect("the Commit command");
    assert_eq!(text, format!("Commit 2 staged files to feature/x ({gesture})"));
    if cfg!(any(windows, target_os = "linux")) {
        assert_eq!(text, "Commit 2 staged files to feature/x (Ctrl+Enter)");
    }
    // Disabled: the tooltip says why, the rule is unchanged.
    app.type_message(cx, "");
    drain(cx, 10);
    let (text, _) = tooltip(cx).unwrap();
    assert_eq!(text, "Write a commit message");

    app.composer.update(cx, |composer, cx| composer.set_committing(true, cx));
    app.composer.read_with(cx, |composer, cx| {
        assert_eq!(composer.commit_text(cx), "Committing…");
        assert_eq!(composer.commit_access_prefix(cx), "Co_mmitting…");
        assert!(!composer.has_commit_branch_text(cx));
    });
    app.composer.update(cx, |composer, cx| composer.set_committing(false, cx));
}

// C#: CommitLabelTests.A_detached_head_and_an_unborn_branch.
#[gpui::test]
fn a_detached_head_and_an_unborn_branch(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("label_detached");
    let repo = sandbox.repository(
        "detached",
        &[(
            "seed.txt", "seed
",
        )],
    );
    run(&repo, &["checkout", "--quiet", "--detach"]);
    sandbox.write(
        &repo, "one.txt", "1
",
    );
    run(&repo, &["add", "one.txt"]);
    let app = Harness::open(cx, &repo);
    staged_count(&app, cx, 1);
    app.composer.read_with(cx, |composer, cx| {
        assert_eq!(composer.commit_text(cx), "Commit (detached HEAD)");
        assert_eq!(composer.commit_access_prefix(cx), "Co_mmit (detached HEAD)");
        assert!(!composer.has_commit_branch_text(cx));
        assert_eq!(composer.commit_accessible_name(cx), "Commit 1 file (detached HEAD)");
        assert_eq!(composer.commit_description(cx), "Commit 1 staged file (detached HEAD)");
    });

    let unborn = sandbox.repository("unborn", &[]);
    sandbox.write(
        &unborn,
        "first.txt",
        "1
",
    );
    run(&unborn, &["add", "first.txt"]);
    open_checkout(&app, cx, &unborn);
    staged_count(&app, cx, 1);
    app.composer.read_with(cx, |composer, cx| {
        assert_eq!(composer.commit_text(cx), "Commit to main");
        assert_eq!(composer.commit_accessible_name(cx), "Commit 1 file to main");
    });
}

// ---------------------------------------------------------------------------------- the built-in engine (T5a)

/// Stage, Stage all, Unstage and Unstage all run in process: the result is what Git's own commands leave, a rename
/// is staged under both names, and no Git program is asked for.
#[gpui::test]
fn files_are_staged_and_unstaged_by_the_built_in_engine(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stage_native");
    let repo = sandbox.repository(
        "repo",
        &[("a.txt", "one\n"), ("b.txt", "two\n"), ("old name.txt", "content that stays\nline two\nline three\n")],
    );
    sandbox.write(&repo, "a.txt", "one changed\n");
    run(&repo, &["mv", "old name.txt", "new name.txt"]);
    run(&repo, &["reset", "-q"]);
    std::fs::remove_file(repo.join("b.txt")).unwrap();
    sandbox.write(&repo, "c.txt", "new\n");
    let (app, git) = Harness::open_native(cx, &repo);

    let a = app.unstaged(cx, "a.txt");
    assert!(stage(&app, cx, &[a]));
    assert_eq!(app.staged_paths(cx), ["a.txt"]);
    assert_eq!(run(&repo, &["diff", "--cached", "--name-status"]).trim(), "M\ta.txt");

    assert!(stage_all(&app, cx));
    assert_eq!(
        sorted_by_path(status(&repo)),
        pairs(&[("M ", "a.txt"), ("D ", "b.txt"), ("A ", "c.txt"), ("R ", "new name.txt")])
    );
    let staged = app.changes.read_with(cx, |changes, _| changes.staged().to_vec());
    assert!(unstage(&app, cx, &staged));
    assert_eq!(
        sorted_by_path(status(&repo)),
        pairs(&[(" M", "a.txt"), (" D", "b.txt"), ("??", "c.txt"), ("??", "new name.txt"), (" D", "old name.txt"),])
    );
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

/// A Git LFS file is staged like any other: its content is in the store, and the index has the pointer.
#[gpui::test]
fn a_large_file_is_staged_as_its_pointer(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("stage_large");
    let repo = sandbox.repository("repo", &[(".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n")]);
    sandbox.write(&repo, "big.bin", &"0123456789".repeat(200_000));
    sandbox.write(&repo, "c.txt", "new\n");
    let (app, _) = Harness::open_native(cx, &repo);
    assert!(stage_all(&app, cx));
    assert_eq!(app.staged_paths(cx), ["big.bin", "c.txt"]);
    let pointer = run(&repo, &["show", ":big.bin"]);
    assert!(pointer.starts_with("version https://git-lfs") && pointer.ends_with("size 2000000\n"), "{pointer}");
    let id = pointer.lines().nth(1).unwrap().trim_start_matches("oid sha256:");
    let object = repo.join(".git/lfs/objects").join(&id[..2]).join(&id[2..4]).join(id);
    assert_eq!(std::fs::metadata(object).unwrap().len(), 2_000_000);
}

// ------------------------------------------------------------- commit on both routes (T5a, second half)

/// The first commit of a new repository, the message as Git cleans it up, the notice, the identity of Git's own
/// configuration: the same on both routes.
fn the_first_commit_cleans_the_message_and_names_the_commit_on(cx: &mut TestAppContext, native: bool) {
    let sandbox = Sandbox::new(if native { "first_native" } else { "first_command" });
    let repo = sandbox.repository("empty", &[]);
    sandbox.write(&repo, "first.txt", "first\n");
    sandbox.write(&repo, "dir/second.txt", "second\n");
    let (app, git) = open_on(cx, &repo, native, |_| {});
    assert!(stage_all(&app, cx));
    wait_identity(&app, cx);
    app.type_message(cx, "  First commit  \n\n\n\nBody line  \n\n");
    assert!(commit(&app, cx));
    app.when_idle(cx);
    assert_eq!(run(&repo, &["log", "-1", "--format=%B"]).trim_end(), "First commit\n\nBody line");
    assert_eq!(run(&repo, &["log", "-1", "--format=%an <%ae>"]).trim(), "Test Author <test@example.invalid>");
    assert_eq!(run(&repo, &["log", "-1", "--format=%P"]).trim(), "", "the first commit has no parent");
    assert_eq!(run(&repo, &["ls-tree", "-r", "--name-only", "HEAD"]).trim(), "dir/second.txt\nfirst.txt");
    assert_eq!(run(&repo, &["reflog", "-1", "--format=%gs"]).trim(), "commit (initial): First commit");
    assert_eq!(run(&repo, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    run(&repo, &["fsck", "--strict", "--no-progress"]);
    assert_eq!(status(&repo), Vec::<(String, String)>::new());
    assert_eq!(app.message(cx), "", "the draft is cleared once the commit is made");
    let id = head(&repo);
    assert_eq!(app.notice(cx).as_deref(), Some(format!("Committed {} · First commit", &id[..8]).as_str()));
    // The button is disabled again, with the reason, once nothing is staged.
    let reason = app.composer.read_with(cx, |composer, cx| composer.commit_blocked_reason(cx));
    assert_eq!(reason.as_deref(), Some("Stage the files to commit"));
    no_program_was_asked(git);
}

#[gpui::test]
fn the_first_commit_cleans_the_message_and_names_the_commit(cx: &mut TestAppContext) {
    the_first_commit_cleans_the_message_and_names_the_commit_on(cx, false);
}

#[gpui::test]
fn the_first_commit_cleans_the_message_and_names_the_commit_in_process(cx: &mut TestAppContext) {
    the_first_commit_cleans_the_message_and_names_the_commit_on(cx, true);
}

/// `pre-commit`, `commit-msg` (which may rewrite the message, as a sign-off hook does) and `post-commit` run in
/// Git's order, on both routes.
fn the_commit_hooks_run_in_order_and_may_rewrite_the_message_on(cx: &mut TestAppContext, native: bool) {
    let sandbox = Sandbox::new(if native { "hooks_native" } else { "hooks_command" });
    let repo = sandbox.repository("hooks", &[("a.txt", "a\n")]);
    for (name, body) in [
        ("pre-commit", "echo pre >> .git/order\n"),
        ("commit-msg", "echo msg >> .git/order\nprintf '\\nSigned-off-by: Hook <hook@example.invalid>\\n' >> \"$1\"\n"),
        ("post-commit", "echo post >> .git/order\n"),
    ] {
        let hook = sandbox.write(&repo, &format!(".git/hooks/{name}"), &format!("#!/bin/sh\n{body}"));
        executable(&hook);
    }
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["add", "a.txt"]);
    let (app, git) = open_on(cx, &repo, native, |_| {});
    wait_identity(&app, cx);
    app.type_message(cx, "Hooked");
    assert!(commit(&app, cx));
    app.when_idle(cx);
    let order = std::fs::read_to_string(repo.join(".git/order")).unwrap();
    assert_eq!(order.replace("\r\n", "\n"), "pre\nmsg\npost\n");
    assert_eq!(
        run(&repo, &["log", "-1", "--format=%B"]).trim_end(),
        "Hooked\n\nSigned-off-by: Hook <hook@example.invalid>"
    );
    assert_eq!(status(&repo), Vec::<(String, String)>::new());
    no_program_was_asked(git);
}

#[gpui::test]
fn the_commit_hooks_run_in_order_and_may_rewrite_the_message(cx: &mut TestAppContext) {
    the_commit_hooks_run_in_order_and_may_rewrite_the_message_on(cx, false);
}

#[gpui::test]
fn the_commit_hooks_run_in_order_and_may_rewrite_the_message_in_process(cx: &mut TestAppContext) {
    the_commit_hooks_run_in_order_and_may_rewrite_the_message_on(cx, true);
}

/// A `commit-msg` hook that refuses keeps the draft, the staged files and HEAD, and its words are in the details.
fn a_refusing_commit_msg_hook_leaves_everything_as_it_was_on(cx: &mut TestAppContext, native: bool) {
    let sandbox = Sandbox::new(if native { "msg_hook_native" } else { "msg_hook_command" });
    let repo = sandbox.repository("msghook", &[("a.txt", "a\n")]);
    let hook = sandbox.write(&repo, ".git/hooks/commit-msg", "#!/bin/sh\necho 'subject too vague' >&2\nexit 3\n");
    executable(&hook);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["add", "a.txt"]);
    let before = head(&repo);
    let (app, git) = open_on(cx, &repo, native, |_| {});
    wait_identity(&app, cx);
    app.type_message(cx, "stuff");
    assert!(!commit(&app, cx));
    app.when_idle(cx);
    let error = app.operations.read_with(cx, |operations, _| operations.error().cloned()).expect("an error");
    assert!(error.details.contains("subject too vague"), "{}", error.details);
    assert_eq!(app.message(cx), "stuff");
    assert_eq!(head(&repo), before);
    assert_eq!(status(&repo), pairs(&[("M ", "a.txt")]));
    assert_eq!(app.staged_paths(cx), ["a.txt"], "the list was read again after the failure");
    no_program_was_asked(git);
}

#[gpui::test]
fn a_refusing_commit_msg_hook_leaves_everything_as_it_was(cx: &mut TestAppContext) {
    a_refusing_commit_msg_hook_leaves_everything_as_it_was_on(cx, false);
}

#[gpui::test]
fn a_refusing_commit_msg_hook_leaves_everything_as_it_was_in_process(cx: &mut TestAppContext) {
    a_refusing_commit_msg_hook_leaves_everything_as_it_was_on(cx, true);
}

/// Nothing staged: the Commit button is disabled with its reason on both routes (an empty commit cannot be asked
/// for, and a tree equal to HEAD's is "nothing to commit").
fn nothing_staged_disables_the_commit_with_a_reason_on(cx: &mut TestAppContext, native: bool) {
    let sandbox = Sandbox::new(if native { "empty_native" } else { "empty_command" });
    let repo = sandbox.repository("nothing", &[("a.txt", "a\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    let (app, git) = open_on(cx, &repo, native, |_| {});
    wait_identity(&app, cx);
    app.type_message(cx, "Nothing to say");
    let reason = app.composer.read_with(cx, |composer, cx| composer.commit_blocked_reason(cx));
    assert_eq!(reason.as_deref(), Some("Stage the files to commit"));
    let commands = app.shell.read_with(cx, |shell, _| shell.commands().clone());
    assert!(!commands.read_with(cx, |commands, cx| commands.can_execute(changes_commands::COMMIT, cx)));
    assert!(!commit(&app, cx));
    assert_eq!(status(&repo), pairs(&[(" M", "a.txt")]));
    no_program_was_asked(git);
}

#[gpui::test]
fn nothing_staged_disables_the_commit_with_a_reason(cx: &mut TestAppContext) {
    nothing_staged_disables_the_commit_with_a_reason_on(cx, false);
}

#[gpui::test]
fn nothing_staged_disables_the_commit_with_a_reason_in_process(cx: &mut TestAppContext) {
    nothing_staged_disables_the_commit_with_a_reason_on(cx, true);
}

/// A repository that signs its commits with a program that is not there: the built-in engine says so before it writes
/// anything (an unsigned commit in its place would be wrong); the draft stays and nothing changed.
#[gpui::test]
fn a_signing_program_that_is_not_there_is_named_before_anything_is_written(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("signing_native");
    let repo = sandbox.repository("signed", &[("a.txt", "a\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["add", "a.txt"]);
    run(&repo, &["config", "commit.gpgsign", "true"]);
    run(&repo, &["config", "gpg.program", "/no/such/gpg"]);
    let before = head(&repo);
    let message_file = std::fs::read(repo.join(".git/COMMIT_EDITMSG")).ok();
    let (app, git) = Harness::open_native(cx, &repo);
    wait_identity(&app, cx);
    app.type_message(cx, "Signed, please");
    assert!(!commit(&app, cx));
    app.when_idle(cx);
    let error = app.operations.read_with(cx, |operations, _| operations.error().cloned()).expect("an error");
    assert!(error.details.contains("cannot run /no/such/gpg"), "{}", error.details);
    assert!(error.details.contains("failed to write commit object"), "{}", error.details);
    assert_eq!(head(&repo), before);
    assert_eq!(status(&repo), pairs(&[("M ", "a.txt")]));
    assert_eq!(std::fs::read(repo.join(".git/COMMIT_EDITMSG")).ok(), message_file, "nothing was written");
    assert_eq!(app.message(cx), "Signed, please");
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

/// The built-in engine offers Cancel while a hook runs: the hook is stopped, nothing is committed, the draft and the
/// staged files stay. (The test executor runs the commit on the test thread, so the token is cancelled from a thread
/// of its own, as the Cancel button's click would.)
#[gpui::test]
fn cancel_stops_a_running_commit_hook_and_leaves_the_repository_as_it_was(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cancel_hook_native");
    let repo = sandbox.repository("cancel", &[("a.txt", "a\n")]);
    let hook = sandbox.write(&repo, ".git/hooks/pre-commit", "#!/bin/sh\necho started > .git/started\nsleep 60\n");
    executable(&hook);
    sandbox.write(&repo, "a.txt", "a changed\n");
    run(&repo, &["add", "a.txt"]);
    let before = head(&repo);
    let (app, git) = Harness::open_native(cx, &repo);
    wait_identity(&app, cx);
    app.type_message(cx, "Cancel me");
    let done = Rc::new(Cell::new(false));
    let _subscription = cx.update(|cx| {
        let (done, repo) = (done.clone(), repo.clone());
        cx.subscribe(&app.operations, move |tracker, _: &sgd_workspace::operations::OperationEvent, cx| {
            if done.get() {
                return;
            }
            let operation = tracker.read(cx).running().iter().find(|op| op.text().starts_with("Committing"));
            if let Some(operation) = operation {
                assert!(operation.can_cancel(), "{} offers Cancel", operation.text());
                assert!(!operation.ends_with_the_window(), "closing the window waits for the commit");
                done.set(true);
                let token = operation.cancel_token().clone();
                let marker = repo.join(".git/started");
                std::thread::spawn(move || {
                    // Cancel once the hook is running (a loaded machine may take seconds to get there).
                    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    while !marker.exists() && std::time::Instant::now() < give_up {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    token.cancel();
                });
            }
        })
    });
    let started = std::time::Instant::now();
    assert!(!commit(&app, cx));
    assert!(started.elapsed().as_secs() < 30, "cancel took {:?}", started.elapsed());
    app.when_idle(cx);
    assert!(done.get(), "the commit was offered Cancel");
    assert!(repo.join(".git/started").exists(), "the hook had started");
    assert_eq!(head(&repo), before);
    assert_eq!(status(&repo), pairs(&[("M ", "a.txt")]));
    assert_eq!(app.message(cx), "Cancel me");
    assert!(!app.operations.read_with(cx, |operations, _| operations.has_error()));
    assert!(!repo.join(".git/index.lock").exists() && !repo.join(".git/HEAD.lock").exists());
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

/// M1 of the review of the guards: a drafts file that could not be read at the start was taken for "no drafts", and the
/// first edit replaced it with this session's message alone: the unsent messages of the other checkouts were gone. The
/// error shows, nothing is written while the file is unknown, and the next refresh reads it again and merges it.
#[cfg(windows)]
#[gpui::test]
fn drafts_that_could_not_be_read_are_not_overwritten_and_come_back_with_the_next_refresh(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    let sandbox = Sandbox::new("drafts_locked");
    let main = sandbox.repository("drafts-locked", &[("a.txt", "a\n")]);
    let linked = sandbox.path(&["drafts-locked-linked"]);
    run(&main, &["worktree", "add", "-q", "-b", "feature", linked.to_str().unwrap()]);
    let app = Harness::open(cx, &main);
    app.type_message(cx, "Main draft");
    open_checkout(&app, cx, &linked);
    app.type_message(cx, "Linked draft");
    app.composer.read_with(cx, |composer, _| composer.drafts().flush());
    let file = app.settings_folder.path(&["settings.drafts.json"]);
    assert!(file.exists());

    // the file is held (no sharing), as an antivirus scan or a backup does
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
    let restarted = app.restart(cx, &main);
    let blocked = restarted.composer.read_with(cx, |composer, _| composer.drafts().is_saving_blocked());
    assert!(blocked, "the unreadable file must stop the saving");
    let error = restarted
        .operations
        .read_with(cx, |operations, _| operations.error().map(|error| format!("{} {}", error.summary, error.details)));
    assert!(error.is_some_and(|text| text.contains("could not be read")), "the failed read is reported");
    restarted.type_message(cx, "Typed meanwhile");
    restarted.composer.read_with(cx, |composer, _| composer.drafts().flush());
    drop(held);

    // the next refresh reads the file again: saving starts and the other checkout's message is still in the file
    restarted.refresh(cx);
    assert!(pump(cx, |cx| !restarted.composer.read_with(cx, |composer, _| composer.drafts().is_saving_blocked())));
    restarted.composer.read_with(cx, |composer, _| composer.drafts().flush());
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("Linked draft"), "the other checkout's message is lost: {saved}");
    assert!(saved.contains("Typed meanwhile"), "{saved}");
}

/// F2: a copy of unsaved messages that an earlier session left is told once, also when the first read of the file
/// failed and the retry (the next refresh) is the one that finds it.
#[cfg(windows)]
#[gpui::test]
fn a_copy_left_by_an_earlier_session_is_told_when_the_retry_finds_it(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    let sandbox = Sandbox::new("drafts_copy_retry");
    let main = sandbox.repository("drafts-copy-retry", &[("a.txt", "a\n")]);
    let app = Harness::open(cx, &main);
    app.type_message(cx, "Saved before");
    app.composer.read_with(cx, |composer, _| composer.drafts().flush());
    let file = app.settings_folder.path(&["settings.drafts.json"]);
    let copy = app.settings_folder.path(&["settings.drafts.unsaved-1700000000.json"]);
    std::fs::write(&copy, "{}").unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
    let restarted = app.restart(cx, &main);
    assert!(restarted.composer.read_with(cx, |composer, _| composer.drafts().is_saving_blocked()));
    assert!(
        restarted.operations.read_with(cx, |operations, _| operations.notice().is_none_or(|n| !n.contains("unsaved")))
    );
    drop(held);
    restarted.refresh(cx);
    assert!(pump(cx, |cx| !restarted.composer.read_with(cx, |composer, _| composer.drafts().is_saving_blocked())));
    let notice = restarted
        .operations
        .read_with(cx, |operations, _| operations.notice().map(|n| n.to_string()))
        .unwrap_or_default();
    assert!(notice.contains("settings.drafts.unsaved-1700000000.json.kept"), "{notice}");
    assert!(!copy.exists());
}

/// N3 of the recheck: after a panic in the read of the saved messages the person is told, in the same words, that what
/// they type is not saved; typing reads the file again, and when that works the block is lifted although no refresh came.
#[gpui::test]
fn a_panic_in_the_read_of_the_drafts_says_that_nothing_is_saved_and_typing_lifts_the_block(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("drafts_panic");
    let main = sandbox.repository("drafts-panic", &[("a.txt", "a\n")]);
    let app = Harness::open(cx, &main);
    app.type_message(cx, "Saved before");
    app.composer.read_with(cx, |composer, _| composer.drafts().flush());
    let file = app.settings_folder.path(&["settings.drafts.json"]);
    assert!(file.exists());

    sgd_workspace::workflow::draft_test_hooks::panic_reading(&file, true);
    let restarted = app.restart(cx, &main);
    let text = restarted.operations.read_with(cx, |operations, _| {
        operations.error().map(|error| format!("{} {}", error.summary, error.details)).unwrap_or_default()
    });
    assert!(text.contains("could not be read") && text.contains("not saved"), "the panic is not told as such: {text}");
    assert!(text.contains("internal error"), "{text}");
    assert!(restarted.composer.read_with(cx, |composer, _| composer.drafts().is_saving_blocked()));

    // typing while it is still failing reads again and says so again (after the pause between tries)
    std::thread::sleep(sgd_workspace::shell::ComposerViewModel::DRAFTS_RETRY + std::time::Duration::from_millis(200));
    restarted.operations.update(cx, |operations, cx| operations.dismiss_error(cx));
    restarted.type_message(cx, "Typed during the failure");
    assert!(pump(cx, |cx| restarted.operations.read_with(cx, |operations, _| operations.error().is_some())));
    let again = restarted
        .operations
        .read_with(cx, |operations, _| operations.error().map(|error| error.details.clone()).unwrap_or_default());
    assert!(again.contains("not saved"), "a later failed read is silent: {again}");

    // the read works again: typing lifts the block, without a refresh, and what was typed is saved with the old message
    sgd_workspace::workflow::draft_test_hooks::panic_reading(&file, false);
    std::thread::sleep(sgd_workspace::shell::ComposerViewModel::DRAFTS_RETRY + std::time::Duration::from_millis(200));
    restarted.type_message(cx, "Typed after the failure");
    assert!(pump(cx, |cx| !restarted.composer.read_with(cx, |composer, _| composer.drafts().is_saving_blocked())));
    restarted.composer.read_with(cx, |composer, _| composer.drafts().flush());
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("Typed after the failure"), "{saved}");
}

/// N1 of the recheck (the part that was never wired): the app's quit writes what was typed in the last moments, which
/// the pause before a save would otherwise lose.
#[gpui::test]
fn the_app_quitting_writes_the_message_typed_a_moment_ago(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("drafts_quit");
    let main = sandbox.repository("drafts-quit", &[("a.txt", "a\n")]);
    let app = Harness::open(cx, &main);
    app.type_message(cx, "Typed just before the quit");
    let file = app.settings_folder.path(&["settings.drafts.json"]);
    assert!(!file.exists(), "the save pause has not passed yet");
    cx.update(|cx| cx.shutdown());
    let saved = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(saved.contains("Typed just before the quit"), "the quit did not write the message: {saved:?}");
}

/// A repository whose last commit changed `folder/a.txt` and `changed`, with a sparse checkout of `folder` and `more`.
fn sparse(sandbox: &Sandbox, name: &str, changed: &[String]) -> std::path::PathBuf {
    let mut files: Vec<(&str, &str)> = vec![("folder/a.txt", "a\n")];
    files.extend(changed.iter().map(|path| (path.as_str(), "before\n")));
    let repo = sandbox.repository(name, &files);
    for path in changed {
        sandbox.write(&repo, path, "after\n");
    }
    sandbox.write(&repo, "folder/a.txt", "a changed\n");
    run(&repo, &["commit", "-q", "-am", "Change files"]);
    run(&repo, &["sparse-checkout", "set", "--cone", "folder", "more"]);
    repo
}

/// Undoes from the strip as far as the second question, and reads it.
fn undo_until_asked(app: &Harness, cx: &mut TestAppContext) -> (Slot<bool>, String) {
    let task = app.actions.update(cx, |actions, cx| actions.undo(cx));
    let result = Slot::of(task, cx);
    app.wait_dialog::<UndoCommitDialog>(cx);
    app.accept(cx);
    (result, asked_files(app, cx))
}

fn asked_files(app: &Harness, cx: &mut TestAppContext) -> String {
    let dialog = app.wait_dialog::<ConfirmationDialog>(cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.message.contains("outside this sparse checkout"), "{}", dialog.message);
        assert!(dialog.message.ends_with("The files:"), "{}", dialog.message);
        assert_eq!(dialog.dialog().primary_text, "Undo anyway");
        assert!(dialog.dialog().destructive);
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
        dialog.target.as_ref().expect("the files").to_string()
    })
}

#[gpui::test]
fn an_undo_that_would_leave_files_out_of_a_sparse_checkout_asks_first(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo_sparse");
    let repo = sparse(&sandbox, "undo-sparse", &["out/b.txt".to_string()]);
    let before = head(&repo);
    let app = Harness::open(cx, &repo);
    wait_pending(&app, cx, "Change files");

    let (result, files) = undo_until_asked(&app, cx);
    assert_eq!(files, "out/b.txt");
    let current = app.dialogs.read_with(cx, |dialogs, _| dialogs.current().cloned()).expect("the question");
    cx.update(|cx| current.cancel(cx));
    assert!(!result.wait(cx));
    app.when_idle(cx);
    assert_eq!(head(&repo), before);
    assert_eq!(status(&repo), pairs(&[]));
    assert_eq!(app.message(cx), "");

    wait_pending(&app, cx, "Change files");
    let (result, _) = undo_until_asked(&app, cx);
    app.accept(cx);
    assert!(result.wait(cx));
    app.when_idle(cx);
    assert_ne!(head(&repo), before);
    assert_eq!(status(&repo), pairs(&[(" M", "folder/a.txt")]));
    assert_eq!(app.message(cx), "Change files");
    assert_eq!(app.notice(cx).as_deref(), Some("Commit undone · changes unstaged"));
}

#[gpui::test]
fn an_undo_asks_again_when_the_files_left_out_have_changed_meanwhile(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo_sparse_again");
    let repo = sparse(&sandbox, "undo-again", &["more/m.txt".to_string(), "out/b.txt".to_string()]);
    let before = head(&repo);
    let app = Harness::open(cx, &repo);
    wait_pending(&app, cx, "Change files");

    let (result, files) = undo_until_asked(&app, cx);
    assert_eq!(files, "out/b.txt");
    run(&repo, &["sparse-checkout", "set", "--cone", "folder"]);
    app.accept(cx);
    assert!(pump(cx, |cx| app.dialog::<ConfirmationDialog>(cx).is_some_and(|dialog| {
        dialog.read_with(cx, |dialog, _| dialog.target.as_ref().is_some_and(|files| files.contains("more/m.txt")))
    })));
    assert_eq!(asked_files(&app, cx), "more/m.txt\nout/b.txt");
    assert_eq!(head(&repo), before);
    app.accept(cx);
    assert!(result.wait(cx));
    app.when_idle(cx);
    assert_ne!(head(&repo), before);
}

#[gpui::test]
fn an_undo_names_every_file_it_would_leave_out(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("undo_sparse_many");
    let folder = "out/a-folder-with-a-rather-long-name-for-a-list/and-another-one-inside-of-it";
    let changed: Vec<String> = (0..500).map(|n| format!("{folder}/a-file-with-a-long-name-{n:03}.txt")).collect();
    let repo = sparse(&sandbox, "undo-many", &changed);
    let app = Harness::open(cx, &repo);
    wait_pending(&app, cx, "Change files");
    let (result, files) = undo_until_asked(&app, cx);
    assert_eq!(files.lines().collect::<Vec<_>>(), changed);
    app.accept(cx);
    assert!(result.wait(cx));
}
