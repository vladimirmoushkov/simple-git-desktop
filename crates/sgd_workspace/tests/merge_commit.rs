//! A merge in progress is finished with Commit as with `git commit`: each case is compared with a twin copy of the
//! repository that Git commits.

mod common;

use std::path::{Path, PathBuf};

use gpui::TestAppContext;

use common::{Harness, Sandbox, Slot, git_executable, pump, run, run_with};

/// Git run for its exit code (a merge that stops on a conflict fails).
fn succeeds(repo: &Path, args: &[&str]) -> bool {
    std::process::Command::new(git_executable()).current_dir(repo).args(args).output().unwrap().status.success()
}

/// A checkout stopped by a conflict in `f.txt`. `options` go to `git merge`, `settings` to the repository first.
fn stopped(sandbox: &Sandbox, settings: &[(&str, &str)], options: &[&str]) -> PathBuf {
    let repo = sandbox.repository("work", &[("f.txt", "base\n")]);
    for (key, value) in settings {
        run(&repo, &["config", key, value]);
    }
    run(&repo, &["switch", "-q", "-c", "side"]);
    sandbox.write(&repo, "f.txt", "theirs\n");
    sandbox.commit(&repo, "theirs");
    run(&repo, &["switch", "-q", "main"]);
    sandbox.write(&repo, "f.txt", "ours\n");
    sandbox.commit(&repo, "ours");
    let merge = [&["merge", "-q"], options, &["side"]].concat();
    assert!(!succeeds(&repo, &merge), "the merge was to stop on a conflict");
    repo
}

fn resolve(repo: &Path, content: &str) {
    std::fs::write(repo.join("f.txt"), content).unwrap();
    run(repo, &["add", "f.txt"]);
}

/// The same repository, byte for byte, for Git to commit.
fn twin(sandbox: &Sandbox, repo: &Path) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let other = sandbox.path(&["twin"]);
    copy(repo, &other);
    other
}

/// What the commit records apart from the time it was made, and what it leaves behind.
fn result(repo: &Path) -> (String, String, bool, bool) {
    (
        run(repo, &["log", "-1", "--format=%T %P%n%B"]),
        run(repo, &["status", "--porcelain=v2"]),
        repo.join(".git/MERGE_HEAD").exists(),
        repo.join(".git/MERGE_MSG").exists(),
    )
}

fn wait_message(app: &Harness, cx: &mut TestAppContext, expected: &str) {
    let found = pump(cx, |cx| app.composer.read_with(cx, |composer, _| composer.message() == expected));
    let message = app.composer.read_with(cx, |composer, _| composer.message().to_string());
    assert!(found, "the box holds {message:?}, not {expected:?}");
}

fn blocked(app: &Harness, cx: &mut TestAppContext) -> Option<String> {
    app.composer.read_with(cx, |composer, cx| composer.commit_blocked_reason(cx))
}

fn commit_and_compare(cx: &mut TestAppContext, sandbox: &Sandbox, repo: &Path, offered: &str) {
    let other = twin(sandbox, repo);
    let (app, git) = Harness::open_native(cx, repo);
    wait_message(&app, cx, offered);
    assert!(pump(cx, |cx| app.composer.read_with(cx, |composer, _| composer.has_identity())), "no commit identity");
    assert_eq!(blocked(&app, cx), None);
    let task = app.actions.update(cx, |actions, cx| actions.commit(cx));
    assert!(Slot::of(task, cx).wait(cx), "the commit failed");
    app.when_idle(cx);
    assert_eq!(git.cli_attempts(), Vec::<String>::new());

    // `git commit` with an editor that is left as it is.
    run_with(&[("GIT_EDITOR", "true")], &other, &["commit", "-q"]);
    assert_eq!(result(repo), result(&other));
    wait_message(&app, cx, "");
}

/// Resolved to what HEAD has: nothing is staged, and `git commit` still records the merge.
#[gpui::test]
fn a_resolution_equal_to_head_is_committed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_head");
    let repo = stopped(&sandbox, &[], &[]);
    resolve(&repo, "ours\n");
    commit_and_compare(cx, &sandbox, &repo, "Merge branch 'side'");
    assert_eq!(run(&repo, &["rev-parse", "HEAD^2"]), run(&repo, &["rev-parse", "side"]));
}

#[gpui::test]
fn gits_message_is_offered_without_its_comments(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_message");
    let repo = stopped(&sandbox, &[], &[]);
    assert!(std::fs::read_to_string(repo.join(".git/MERGE_MSG")).unwrap().contains("# Conflicts:"));
    resolve(&repo, "both\n");
    commit_and_compare(cx, &sandbox, &repo, "Merge branch 'side'");
}

#[gpui::test]
fn the_comment_character_and_the_scissors_part_are_left_out(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_scissors");
    let repo = stopped(&sandbox, &[("core.commentChar", ";")], &["--cleanup=scissors"]);
    let kept = std::fs::read_to_string(repo.join(".git/MERGE_MSG")).unwrap();
    assert!(kept.contains("; ------------------------ >8"), "{kept}");
    resolve(&repo, "both\n");
    commit_and_compare(cx, &sandbox, &repo, "Merge branch 'side'");
}

#[gpui::test]
fn conflicts_that_are_left_still_block(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_conflict");
    let repo = stopped(&sandbox, &[], &[]);
    let (app, _git) = Harness::open_native(cx, &repo);
    wait_message(&app, cx, "Merge branch 'side'");
    assert_eq!(blocked(&app, cx).as_deref(), Some("Resolve the conflicts before committing"));
}

/// An offered message is no draft; it leaves with the merge, and what the person typed or cleared is theirs.
#[gpui::test]
fn the_offered_message_leaves_with_the_merge_unless_it_was_changed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_abort");
    let repo = stopped(&sandbox, &[], &[]);
    let (app, _git) = Harness::open_native(cx, &repo);
    wait_message(&app, cx, "Merge branch 'side'");
    let key = app.composer.read_with(cx, |composer, _| composer.draft_key().unwrap().to_string());
    let saved = |cx: &mut TestAppContext| app.composer.read_with(cx, |composer, _| composer.drafts().get(&key));
    assert_eq!(saved(cx), "", "an offered message was saved as a draft");
    let abort = |cx: &mut TestAppContext| {
        run(&repo, &["merge", "--abort"]);
        app.refresh(cx);
    };
    let merge = |cx: &mut TestAppContext| {
        assert!(!succeeds(&repo, &["merge", "-q", "side"]));
        app.refresh(cx);
    };
    abort(cx);
    wait_message(&app, cx, "");

    // Cleared by the person: a refresh does not put it back.
    merge(cx);
    wait_message(&app, cx, "Merge branch 'side'");
    app.composer.update(cx, |composer, cx| composer.set_message("", cx));
    app.refresh(cx);
    app.when_idle(cx);
    wait_message(&app, cx, "");
    abort(cx);

    // Changed by the person: it stays after Abort, and the next merge does not overwrite it.
    merge(cx);
    wait_message(&app, cx, "Merge branch 'side'");
    app.composer.update(cx, |composer, cx| composer.set_message("My words", cx));
    abort(cx);
    wait_message(&app, cx, "My words");
    merge(cx);
    app.when_idle(cx);
    wait_message(&app, cx, "My words");
}

/// `core.commentString` and `core.commentChar` are one setting: the one set last is the one in force.
#[gpui::test]
fn the_comment_setting_that_was_set_last_counts(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_two_settings");
    let repo = stopped(&sandbox, &[("core.commentString", "//"), ("core.commentChar", ";")], &[]);
    assert!(std::fs::read_to_string(repo.join(".git/MERGE_MSG")).unwrap().contains("; Conflicts:"));
    resolve(&repo, "both\n");
    commit_and_compare(cx, &sandbox, &repo, "Merge branch 'side'");
}

#[gpui::test]
fn with_auto_only_what_git_added_is_left_out(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_auto");
    let repo = stopped(&sandbox, &[("core.commentChar", "auto")], &[]);
    resolve(&repo, "both\n");
    commit_and_compare(cx, &sandbox, &repo, "Merge branch 'side'");
}

/// A first line that starts with `#` is the message's own. (`git commit` then picks another character and records
/// the list of conflicts too, which the box leaves out.)
#[gpui::test]
fn with_auto_a_line_of_the_message_that_starts_with_a_hash_stays(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_auto_hash");
    let repo = stopped(&sandbox, &[("core.commentChar", "auto")], &["-m", "#12 joined"]);
    resolve(&repo, "both\n");
    let (app, _git) = Harness::open_native(cx, &repo);
    wait_message(&app, cx, "#12 joined");
}

#[gpui::test]
fn a_message_that_is_not_utf8_is_offered_as_git_records_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_latin1");
    let repo = stopped(&sandbox, &[], &[]);
    std::fs::write(repo.join(".git/MERGE_MSG"), b"Caf\xe9 merged\n\n# Conflicts:\n#\tf.txt\n").unwrap();
    resolve(&repo, "both\n");
    commit_and_compare(cx, &sandbox, &repo, "Caf\u{e9} merged");
}

#[gpui::test]
fn a_message_with_crlf_line_ends(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_crlf");
    let repo = stopped(&sandbox, &[], &[]);
    let message = "Subject\r\n\r\nbody  \r\n\r\n# Conflicts:\r\n#\tf.txt\r\n";
    std::fs::write(repo.join(".git/MERGE_MSG"), message).unwrap();
    resolve(&repo, "both\n");
    commit_and_compare(cx, &sandbox, &repo, "Subject\n\nbody");
}

#[gpui::test]
fn a_message_of_more_than_a_megabyte_is_not_offered(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_huge");
    let repo = stopped(&sandbox, &[], &[]);
    std::fs::write(repo.join(".git/MERGE_MSG"), "x".repeat((1 << 20) + 1)).unwrap();
    resolve(&repo, "both\n");
    let (app, _git) = Harness::open_native(cx, &repo);
    app.when_idle(cx);
    wait_message(&app, cx, "");
}

/// The merge was quit in a terminal after the person saw it: Commit must not make an ordinary commit under the
/// merge's message.
#[gpui::test]
#[ignore = "waits for the engine to take the merge heads that were read with the status"]
fn a_merge_quit_in_a_terminal_is_not_committed_as_an_ordinary_commit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("merge_commit_quit");
    let repo = stopped(&sandbox, &[], &[]);
    resolve(&repo, "both\n");
    let (app, _git) = Harness::open_native(cx, &repo);
    wait_message(&app, cx, "Merge branch 'side'");
    assert!(pump(cx, |cx| app.composer.read_with(cx, |composer, _| composer.has_identity())), "no commit identity");
    let head = run(&repo, &["rev-parse", "HEAD"]);
    run(&repo, &["merge", "--quit"]);
    let task = app.actions.update(cx, |actions, cx| actions.commit(cx));
    assert!(!Slot::of(task, cx).wait(cx), "the commit was made");
    assert_eq!(run(&repo, &["rev-parse", "HEAD"]), head);
}
