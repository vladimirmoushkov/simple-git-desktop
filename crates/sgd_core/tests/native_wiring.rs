//! `Git::commit`, `Git::initialize`, `Git::create_branch` and `Git::delete_branch` of the built-in engine (the entry
//! points the application calls, not `native_write` itself) against real Git as the oracle: the same action in two
//! copies of a disposable repository, then everything a write can change is compared (`snapshot`). `Git::switch` runs in
//! process too, since the wire-switch merge. Isolation as in `native_local_writes`.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, Identity};
use std::time::{Duration, Instant};
use support::*;

fn no_program(git: &sgd_core::Git) {
    assert_eq!(git.cli_attempts(), Vec::<String>::new(), "a Git program was asked for");
}

fn stage_both(pair: &Pair, name: &str, text: &str) {
    pair.both(|d| {
        write(d, name, text);
        git_ok(d, &["add", name]);
    });
}

#[test]
fn commit_through_the_application_entry_point_matches_git() {
    let sb = Sandbox::new("wiring_commit");
    let pair = Pair::new(&sb);
    stage_both(&pair, "d.txt", "d\n");
    let message = "add d\n\nbody  \n\n\n";
    let oracle = git_dated_try(&pair.git, T0 + 300, &["commit", "-q", "-m", message]);
    assert!(oracle.ok(), "{}", oracle.text());
    let git = native_dated(T0 + 300);
    let progress = std::cell::RefCell::new(Vec::new());
    git.commit(
        &pair.location(),
        message,
        None,
        Some(&|p| progress.borrow_mut().push(format!("{p:?}"))),
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native), "the commit objects are identical");
    assert_same("commit", &pair);
    no_program(&git);
}

#[test]
fn the_identity_of_the_app_is_author_and_committer() {
    let sb = Sandbox::new("wiring_identity");
    let pair = Pair::new(&sb);
    stage_both(&pair, "d.txt", "d\n");
    let robin = [
        ("GIT_AUTHOR_NAME", "Robin Example"),
        ("GIT_AUTHOR_EMAIL", "robin@example.com"),
        ("GIT_COMMITTER_NAME", "Robin Example"),
        ("GIT_COMMITTER_EMAIL", "robin@example.com"),
        ("GIT_AUTHOR_DATE", "1700000300 +0000"),
        ("GIT_COMMITTER_DATE", "1700000300 +0000"),
    ];
    let env: Vec<(String, String)> = robin.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let oracle = git_try_env(&pair.git, &env, &["commit", "-q", "-m", "by robin"]);
    assert!(oracle.ok(), "{}", oracle.text());
    // The engine is given only the dates: the identity comes from the application's choice.
    let git = native_with(&[("GIT_AUTHOR_DATE", "1700000300 +0000"), ("GIT_COMMITTER_DATE", "1700000300 +0000")]);
    let identity = Identity { name: "Robin Example".into(), email: "robin@example.com".into() };
    git.commit(&pair.location(), "by robin", Some(&identity), None, &Cancel::new()).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    assert_same("identity", &pair);
    no_program(&git);
}

#[test]
fn a_blank_message_and_a_signing_repository_change_nothing() {
    let sb = Sandbox::new("wiring_refusals");
    let pair = Pair::new(&sb);
    stage_both(&pair, "d.txt", "d\n");
    let git = native_dated(T0 + 300);
    let before = snapshot(&pair.native);
    let blank = git.commit(&pair.location(), "  \n", None, None, &Cancel::new()).unwrap_err();
    assert!(blank.to_string().contains("A commit message is required"), "{blank}");
    git_ok(&pair.native, &["config", "commit.gpgsign", "true"]);
    git_ok(&pair.native, &["config", "gpg.program", "/no/such/gpg"]);
    let signing = git.commit(&pair.location(), "x", None, None, &Cancel::new()).unwrap_err();
    assert!(signing.to_string().contains("cannot run /no/such/gpg"), "{signing}");
    git_ok(&pair.native, &["config", "--unset", "gpg.program"]);
    git_ok(&pair.native, &["config", "--unset", "commit.gpgsign"]);
    assert_eq!(snapshot(&pair.native), before);
    assert!(lock_files(&pair.native).is_empty());
    no_program(&git);
}

#[test]
fn cancel_stops_a_running_hook_and_leaves_the_repository_as_it_was() {
    let sb = Sandbox::new("wiring_cancel");
    let pair = Pair::new(&sb);
    stage_both(&pair, "d.txt", "d\n");
    let hook = pair.native.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho started > .git/started\nsleep 60\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let before = snapshot(&pair.native);
    let git = native_dated(T0 + 300);
    let cancel = Cancel::new();
    let token = cancel.clone();
    let marker = pair.native.join(".git/started");
    let stopper = std::thread::spawn(move || {
        // Cancel once the hook is running (a loaded machine may take seconds to get there).
        let give_up = Instant::now() + Duration::from_secs(60);
        while !marker.exists() && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(300));
        token.cancel();
    });
    let started = Instant::now();
    let error = git.commit(&pair.location(), "never", None, None, &cancel).unwrap_err();
    stopper.join().unwrap();
    assert!(sgd_core::is_cancelled(&error), "{error}");
    assert!(started.elapsed() < Duration::from_secs(30), "cancel took {:?}", started.elapsed());
    assert!(pair.native.join(".git/started").exists(), "the hook had started");
    std::fs::remove_file(pair.native.join(".git/started")).unwrap();
    std::fs::remove_file(pair.native.join(".git/COMMIT_EDITMSG")).ok();
    assert_eq!(snapshot(&pair.native), before);
    assert!(lock_files(&pair.native).is_empty());
    no_program(&git);
}

#[test]
fn create_branch_matches_switch_create() {
    let sb = Sandbox::new("wiring_create");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "a.txt", "changed in the working tree\n"));
    git_dated_ok(&pair.git, T0 + 500, &["switch", "-q", "--create", "topic"]);
    let git = native_dated(T0 + 500);
    git.create_branch(&pair.location(), "topic").unwrap();
    assert_same("create", &pair);
    // A name taken: Git's refusal, nothing changed.
    let before = snapshot(&pair.native);
    let again = git.create_branch(&pair.location(), "topic").unwrap_err().to_string();
    let oracle = git_try(&pair.git, &["switch", "--create", "topic"]);
    assert!(!oracle.ok() && again.contains("already exists") && oracle.text().contains("already exists"), "{again}");
    assert_eq!(snapshot(&pair.native), before);
    no_program(&git);
}

#[test]
fn nothing_to_commit_in_a_clean_working_tree_says_what_git_says() {
    let sb = Sandbox::new("wiring_clean");
    let pair = Pair::new(&sb);
    let oracle = git_try(&pair.git, &["commit", "-m", "nothing"]);
    assert_eq!(oracle.code, 1, "{}", oracle.text());
    let git = native();
    let error = git.commit(&pair.location(), "nothing", None, None, &Cancel::new()).expect_err("nothing to commit");
    let failed = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
    assert_eq!(failed.exit_code, 1);
    assert_eq!(failed.message.trim(), oracle.stdout.trim(), "the sentence is Git's");
    no_program(&git);
}

#[test]
fn a_branch_name_that_clashes_with_a_branch_folder_is_refused_in_gits_words() {
    let sb = Sandbox::new("wiring_name_clash");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["branch", "old"]);
        git_ok(d, &["branch", "dir/inner"]);
    });
    let git = native();
    for name in ["old/y", "dir"] {
        let oracle = git_try(&pair.git, &["switch", "--create", name]);
        assert_eq!(oracle.code, 128, "{}", oracle.text());
        let error = git.create_branch(&pair.location(), name).expect_err("a name that clashes");
        let failed = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
        assert_eq!(failed.exit_code, 128);
        let wanted = oracle.stderr.lines().find(|l| l.contains("cannot lock ref")).expect("Git's sentence").trim();
        assert_eq!(failed.message.trim(), wanted, "{name}");
    }
    assert_same("clashing names", &pair);
    no_program(&git);
}

#[test]
fn a_post_checkout_hook_with_another_code_fails_the_call_with_one_and_gits_first_line() {
    let sb = Sandbox::new("wiring_create_hook_code");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        crate::common::write_hook(d.join(".git/hooks/post-checkout"), "#!/bin/sh\necho 'hook says hi'\nexit 3\n")
            .unwrap()
    });
    let oracle = git_dated_try(&pair.git, T0 + 500, &["switch", "--create", "topic"]);
    assert_eq!(oracle.code, 1, "{}", oracle.text());
    let git = native_dated(T0 + 500);
    let error = git.create_branch(&pair.location(), "topic").expect_err("the hook fails the call");
    let failed = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
    assert_eq!(failed.exit_code, 1, "{error:#}");
    assert_eq!(failed.message.trim_end(), oracle.stderr.trim_end().replace("\r\n", "\n"), "{error:#}");
    assert!(failed.message.starts_with("Switched to a new branch 'topic'"), "{}", failed.message);
    assert_same("create with a post-checkout that exits 3", &pair);
    no_program(&git);
}

#[test]
fn a_failing_post_checkout_hook_still_leaves_the_new_branch_and_fails_the_call_like_git() {
    let sb = Sandbox::new("wiring_create_hook");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        crate::common::write_hook(
            d.join(".git/hooks/post-checkout"),
            "#!/bin/sh\necho 'post-checkout says no' >&2\nexit 1\n",
        )
        .unwrap()
    });
    let oracle = git_dated_try(&pair.git, T0 + 500, &["switch", "-q", "--create", "topic"]);
    assert_eq!(oracle.code, 1, "{}", oracle.text());
    let git = native_dated(T0 + 500);
    let error = git.create_branch(&pair.location(), "topic").expect_err("the hook fails the call");
    let failed = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
    assert_eq!(failed.exit_code, 1, "{error:#}");
    assert!(failed.message.contains("post-checkout says no"), "the hook's output is in the details: {error:#}");
    assert!(oracle.stderr.contains("post-checkout says no"));
    assert_same("create with a failing post-checkout", &pair);
    no_program(&git);
}

#[test]
fn create_branch_before_the_first_commit_moves_only_head() {
    let sb = Sandbox::new("wiring_create_unborn");
    let pair = Pair::empty(&sb);
    git_ok(&pair.git, &["switch", "-q", "--create", "topic"]);
    let git = native();
    git.create_branch(&pair.location(), "topic").unwrap();
    assert_same("create on an unborn branch", &pair);
    no_program(&git);
}

#[test]
fn delete_branch_removes_a_merged_branch_and_refuses_an_unmerged_one_like_git() {
    let sb = Sandbox::new("wiring_delete");
    let pair = Pair::new(&sb);
    pair.both(|d| git_ok(d, &["branch", "merged"]));
    let git = native();
    git_ok(&pair.git, &["branch", "--delete", "--", "merged"]);
    git.delete_branch(&pair.location(), "merged").unwrap();
    assert_same("delete a merged branch", &pair);
    // `other` is one commit ahead of main: not merged.
    let before = snapshot(&pair.native);
    let ours = git.delete_branch(&pair.location(), "other").unwrap_err().to_string();
    let theirs = git_try(&pair.git, &["branch", "--delete", "--", "other"]);
    assert!(!theirs.ok());
    assert!(ours.contains("not fully merged") && theirs.text().contains("not fully merged"), "{ours}");
    assert_eq!(snapshot(&pair.native), before);
    assert_same("refuse an unmerged branch", &pair);
    let missing = git.delete_branch(&pair.location(), "nope").unwrap_err().to_string();
    assert!(missing.contains("not found"), "{missing}");
    no_program(&git);
}

#[test]
fn initialize_creates_main_and_opens_it_and_a_second_call_opens_what_is_there() {
    let sb = Sandbox::new("wiring_init");
    let (git_dir, native_dir) = (sb.path("oracle"), sb.path("native").join("deeper"));
    std::fs::create_dir_all(&git_dir).unwrap();
    git_ok(&git_dir, &["init", "-q", "--initial-branch=main"]);
    let git = native();
    let location = git.initialize(&native_dir).unwrap();
    assert_eq!(
        location.worktree_path.as_deref().map(|p| p.canonicalize().unwrap()),
        Some(native_dir.canonicalize().unwrap())
    );
    assert_eq!(read(&git_dir.join(".git"), "HEAD"), read(&native_dir.join(".git"), "HEAD"));
    assert_eq!(git_ok(&native_dir, &["status", "--porcelain"]), "");
    write(&native_dir, "kept.txt", "kept\n");
    let again = git.initialize(&native_dir).unwrap();
    assert_eq!(again.git_directory, location.git_directory);
    assert_eq!(read(&native_dir, "kept.txt"), "kept\n");
    no_program(&git);
}

#[test]
fn switching_through_the_application_entry_point_matches_git_switch() {
    let sb = Sandbox::new("wiring_switch");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["switch", "-q", "other"]);
    let git = native();
    git.switch(&pair.location(), "other", None, &Cancel::new()).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    assert_same("switch", &pair);
    no_program(&git);
}
