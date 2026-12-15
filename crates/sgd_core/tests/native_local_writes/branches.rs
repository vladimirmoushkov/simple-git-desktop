//! Branch create, delete, rename and switch against `git switch -c`, `git branch -d`, `git branch -m` and
//! `git switch`.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{create_branch, delete_branch, rename_branch, switch_branch};

fn git_error_code(error: &anyhow::Error) -> Option<i32> {
    error.downcast_ref::<sgd_core::GitError>().map(|e| e.exit_code)
}

fn add_worktree(pair: &Pair, name: &str, branch: &str) -> (PathBuf, PathBuf) {
    let g = pair.git.parent().unwrap().join(format!("{name}-g"));
    let n = pair.native.parent().unwrap().join(format!("{name}-n"));
    git_ok(&pair.git, &["worktree", "add", "-q", g.to_str().unwrap(), branch]);
    git_ok(&pair.native, &["worktree", "add", "-q", n.to_str().unwrap(), branch]);
    (g, n)
}

use std::path::PathBuf;

// ------------------------------------------------------------------------------------------------ create

#[test]
fn create_matches_git_switch_create() {
    let sb = Sandbox::new("branch_create");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["switch", "-q", "-c", "feature/one"]);
    create_branch(&native(), &pair.location(), "feature/one", &Cancel::new()).unwrap();
    assert_same("create", &pair);
    // from a detached HEAD
    pair.both(|d| git_ok(d, &["switch", "-q", "--detach", "main"]));
    git_ok(&pair.git, &["switch", "-q", "-c", "from-detached"]);
    create_branch(&native(), &pair.location(), "from-detached", &Cancel::new()).unwrap();
    assert_same("create from a detached HEAD", &pair);
}

#[test]
fn create_refuses_existing_and_invalid_names_without_changes() {
    let sb = Sandbox::new("branch_create_refused");
    let pair = Pair::new(&sb);
    for name in ["main", "other", "a..b", "-x", "x.lock", "@", "with space", "a~b", ""] {
        let before = snapshot(&pair.native);
        let oracle = git_try(&pair.git, &["switch", "-q", "-c", name]);
        let error = create_branch(&native(), &pair.location(), name, &Cancel::new());
        assert_eq!(oracle.ok(), error.is_ok(), "{name:?}: git {}; native {error:?}", oracle.text());
        if let Err(error) = error {
            assert_eq!(git_error_code(&error), Some(128), "{name:?}: {error}");
            assert_eq!(snapshot(&pair.native), before, "{name:?}");
        }
        pair.both(|d| {
            let _ = git_try(d, &["switch", "-q", "main"]);
        });
    }
}

#[test]
fn create_before_the_first_commit_is_declined() {
    let sb = Sandbox::new("branch_create_unborn");
    let pair = Pair::empty(&sb);
    let oracle = git_try(&pair.git, &["switch", "-q", "-c", "x"]);
    evidence("switch -c on an unborn branch (git)", oracle.text());
    let before = snapshot(&pair.native);
    let error = create_branch(&native(), &pair.location(), "x", &Cancel::new()).expect_err("declined");
    assert!(sgd_core::unsupported(&error).is_some(), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

// ------------------------------------------------------------------------------------------------ delete

#[test]
fn delete_matches_git() {
    let sb = Sandbox::new("branch_delete");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["branch", "merged", "main"]);
        git_ok(d, &["config", "branch.merged.remote", "origin"]);
        git_ok(d, &["config", "branch.merged.merge", "refs/heads/merged"]);
        git_ok(d, &["config", "branch.keep.remote", "origin"]);
    });
    let oracle = git_try(&pair.git, &["branch", "--delete", "--", "merged"]);
    assert!(oracle.ok(), "{}", oracle.text());
    let deleted = delete_branch(&native(), &pair.location(), "merged", false, &Cancel::new()).unwrap();
    assert_eq!(deleted.name, "merged");
    assert_same("delete", &pair);
    assert_eq!(
        git_ok(&pair.git, &["config", "--local", "--list"])
            .lines()
            .filter(|l| l.contains("branch."))
            .collect::<Vec<_>>(),
        git_ok(&pair.native, &["config", "--local", "--list"])
            .lines()
            .filter(|l| l.contains("branch."))
            .collect::<Vec<_>>()
    );
    assert!(!git_dir(&pair.native).join("logs/refs/heads/merged").exists(), "the reflog goes with the branch");
    assert!(branch_id(&pair.native, "merged").is_none());
}

#[test]
fn delete_refuses_what_git_refuses_and_changes_nothing() {
    let sb = Sandbox::new("branch_delete_refused");
    let pair = Pair::new(&sb);
    // other is not merged into main; main is the current branch; missing is missing
    for name in ["other", "main", "missing"] {
        let before = snapshot(&pair.native);
        let oracle = git_try(&pair.git, &["branch", "--delete", "--", name]);
        let error = delete_branch(&native(), &pair.location(), name, false, &Cancel::new()).expect_err(name);
        assert!(!oracle.ok(), "{name}: git {}", oracle.text());
        assert_eq!(git_error_code(&error), Some(oracle.code), "{name}: git {}; native {error}", oracle.text());
        assert_eq!(snapshot(&pair.native), before, "{name}");
        assert_same(&format!("refused delete of {name}"), &pair);
    }
    // forced, the unmerged branch goes
    git_ok(&pair.git, &["branch", "-D", "other"]);
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap();
    assert_same("forced delete", &pair);
}

#[test]
fn delete_refuses_a_branch_checked_out_in_another_worktree() {
    let sb = Sandbox::new("branch_delete_worktree");
    let pair = Pair::new(&sb);
    pair.both(|d| git_ok(d, &["branch", "wt-branch", "main"]));
    let (_g, n) = add_worktree(&pair, "wt", "wt-branch");
    let oracle = git_try(&pair.git, &["branch", "--delete", "--", "wt-branch"]);
    assert!(!oracle.ok());
    let before = snapshot(&pair.native);
    let error = delete_branch(&native(), &pair.location(), "wt-branch", false, &Cancel::new()).expect_err("in use");
    assert_eq!(git_error_code(&error), Some(1), "{error}");
    assert_eq!(snapshot(&pair.native), before);
    // even with the worktree folder gone, as long as Git's own record names it
    std::fs::remove_dir_all(&n).unwrap();
    let error =
        delete_branch(&native(), &pair.location(), "wt-branch", true, &Cancel::new()).expect_err("still in use");
    assert!(error.to_string().contains("wt-branch"), "{error}");
}

// ------------------------------------------------------------------------------------------------ rename

#[test]
fn rename_matches_git() {
    let sb = Sandbox::new("branch_rename");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "branch.other.remote", "origin"]);
        git_ok(d, &["config", "branch.other.merge", "refs/heads/other"]);
        git_ok(d, &["config", "branch.other.rebase", "true"]);
    });
    git_ok(&pair.git, &["branch", "-m", "other", "renamed/other"]);
    rename_branch(&native(), &pair.location(), "other", "renamed/other", &Cancel::new()).unwrap();
    assert_same("rename of another branch", &pair);
    let section = |d: &std::path::Path| {
        git_ok(d, &["config", "--local", "--get-regexp", "^branch\\."]).lines().map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(section(&pair.git), section(&pair.native));
}

#[test]
fn renaming_the_current_branch_moves_head_and_every_worktrees_head() {
    let sb = Sandbox::new("branch_rename_current");
    let pair = Pair::new(&sb);
    pair.both(|d| git_ok(d, &["branch", "shared", "main"]));
    let (g, n) = add_worktree(&pair, "wt", "shared");
    git_ok(&pair.git, &["branch", "-m", "shared", "shared-new"]);
    rename_branch(&native(), &pair.location(), "shared", "shared-new", &Cancel::new()).unwrap();
    assert_eq!(
        read(&git_dir(&pair.git), "worktrees/wt-g/HEAD"),
        read(&git_dir(&pair.native), "worktrees/wt-n/HEAD").replace("wt-n", "wt-g")
    );
    assert_eq!(git_ok(&n, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/shared-new");
    assert_eq!(git_ok(&g, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/shared-new");
    let (rg, rn) = (reflogs(&pair.git), reflogs(&pair.native));
    let wt = |m: &std::collections::BTreeMap<String, Vec<String>>, w: &str| {
        m.get(&format!("worktrees/{w}/logs/HEAD")).cloned()
    };
    assert_eq!(wt(&rg, "wt-g"), wt(&rn, "wt-n"), "the worktree's HEAD reflog");
    assert_eq!(rg.get("logs/refs/heads/shared-new"), rn.get("logs/refs/heads/shared-new"));
    assert!(branch_id(&pair.native, "shared").is_none());
    // the current branch of the main worktree
    git_ok(&pair.git, &["branch", "-m", "main", "trunk"]);
    rename_branch(&native(), &pair.location(), "main", "trunk", &Cancel::new()).unwrap();
    assert_eq!(read(&git_dir(&pair.git), "HEAD"), read(&git_dir(&pair.native), "HEAD"));
    assert_eq!(reflogs(&pair.git).get("logs/HEAD"), reflogs(&pair.native).get("logs/HEAD"));
    assert_eq!(reflogs(&pair.git).get("logs/refs/heads/trunk"), reflogs(&pair.native).get("logs/refs/heads/trunk"));
}

#[test]
fn rename_refuses_without_changes() {
    let sb = Sandbox::new("branch_rename_refused");
    let pair = Pair::new(&sb);
    for (old, new) in [("other", "main"), ("missing", "x"), ("other", "a..b"), ("other", "other")] {
        let before = snapshot(&pair.native);
        let oracle = git_try(&pair.git, &["branch", "-m", old, new]);
        let result = rename_branch(&native(), &pair.location(), old, new, &Cancel::new());
        assert_eq!(oracle.ok(), result.is_ok(), "{old} -> {new}: git {}; native {result:?}", oracle.text());
        if result.is_err() {
            assert_eq!(snapshot(&pair.native), before, "{old} -> {new}");
        }
    }
    // a rebase in progress on the branch
    write(&git_dir(&pair.native), "rebase-merge/head-name", "refs/heads/other\n");
    let before = snapshot(&pair.native);
    let error = rename_branch(&native(), &pair.location(), "other", "later", &Cancel::new()).expect_err("rebase");
    assert!(sgd_core::unsupported(&error).is_some(), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn a_rename_that_fails_midway_never_loses_the_branch() {
    let sb = Sandbox::new("branch_rename_midway");
    let pair = Pair::new(&sb);
    git_ok(&pair.native, &["config", "branch.other.remote", "origin"]);
    let tip = branch_id(&pair.native, "other").unwrap();
    // another program holds config.lock: the configuration step fails after the new name exists
    let lock = git_dir(&pair.native).join("config.lock");
    std::fs::write(&lock, "").unwrap();
    let error =
        rename_branch(&native(), &pair.location(), "other", "later", &Cancel::new()).expect_err("config is locked");
    assert!(error.to_string().contains("Nothing was lost"), "{error}");
    assert_eq!(branch_id(&pair.native, "other").as_deref(), Some(tip.as_str()));
    assert_eq!(branch_id(&pair.native, "later").as_deref(), Some(tip.as_str()));
    assert!(lock.exists(), "somebody else's lock stays");
    std::fs::remove_file(&lock).unwrap();
}

// ------------------------------------------------------------------------------------------------ switch

#[test]
fn clean_switch_matches_git() {
    let sb = Sandbox::new("switch_clean");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["switch", "-q", "other"]);
    switch_branch(&native(), &pair.location(), "other", &Cancel::new()).unwrap();
    assert_same("switch", &pair);
    assert_eq!(read(&pair.git, "c.txt"), read(&pair.native, "c.txt"));
    git_ok(&pair.git, &["switch", "-q", "main"]);
    switch_branch(&native(), &pair.location(), "main", &Cancel::new()).unwrap();
    assert_same("switch back", &pair);
    assert!(!pair.native.join("c.txt").exists());
    // from a detached HEAD
    pair.both(|d| git_ok(d, &["switch", "-q", "--detach", "other"]));
    git_ok(&pair.git, &["switch", "-q", "main"]);
    switch_branch(&native(), &pair.location(), "main", &Cancel::new()).unwrap();
    assert_same("switch from a detached HEAD", &pair);
    // the branch we are on: Git says so and does nothing
    switch_branch(&native(), &pair.location(), "main", &Cancel::new()).unwrap();
    assert_same("already on it", &pair);
}

#[test]
fn dirty_switches_follow_git() {
    let sb = Sandbox::new("switch_dirty");
    let pair = Pair::new(&sb);
    // a change the target does not touch is carried over
    pair.both(|d| write(d, "a.txt", "a changed\n"));
    git_ok(&pair.git, &["switch", "-q", "other"]);
    switch_branch(&native(), &pair.location(), "other", &Cancel::new()).unwrap();
    assert_same("dirty but compatible", &pair);
    assert_eq!(read(&pair.native, "a.txt"), "a changed\n");
    // a change the target overwrites is refused and nothing moves
    pair.both(|d| {
        git_ok(d, &["checkout", "-q", "--", "a.txt"]);
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "c.txt", "mine\n");
    });
    // an untracked file in the way
    let oracle = git_try(&pair.git, &["switch", "other"]);
    assert!(!oracle.ok(), "{}", oracle.text());
    let before = (snapshot(&pair.native), read(&pair.native, "c.txt"));
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("untracked in the way");
    evidence("switch conflict message", error.to_string().replace('\n', " | "));
    assert_eq!(git_error_code(&error), Some(oracle.code), "git: {}", oracle.text());
    assert_eq!((snapshot(&pair.native), read(&pair.native, "c.txt")), before);
    assert_same("refused switch", &pair);
}

#[test]
fn a_switch_to_a_branch_in_use_elsewhere_or_missing_is_refused() {
    let sb = Sandbox::new("switch_refused");
    let pair = Pair::new(&sb);
    let (_g, _n) = add_worktree(&pair, "wt", "other");
    for name in ["other", "nope"] {
        let before = snapshot(&pair.native);
        let oracle = git_try(&pair.git, &["switch", name]);
        let error = switch_branch(&native(), &pair.location(), name, &Cancel::new()).expect_err(name);
        assert!(!oracle.ok());
        assert_eq!(git_error_code(&error), Some(oracle.code), "{name}: git {}; native {error}", oracle.text());
        assert_eq!(snapshot(&pair.native), before);
    }
}

#[test]
fn a_remote_tracking_branch_is_declined_not_guessed() {
    let sb = Sandbox::new("switch_remote_only");
    let pair = Pair::new(&sb);
    let remote = sb.path("remote");
    std::fs::create_dir_all(&remote).unwrap();
    git_ok(&remote, &["init", "-q", "--bare"]);
    git_ok(&pair.native, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git_ok(&pair.native, &["push", "-q", "origin", "other:refs/heads/theirs"]);
    git_ok(&pair.native, &["fetch", "-q", "origin"]);
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "theirs", &Cancel::new()).expect_err("remote only");
    assert!(sgd_core::unsupported(&error).is_some(), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn filtered_paths_and_sparse_checkouts_are_refused_before_anything_changes() {
    let sb = Sandbox::new("switch_filters");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "other"]);
        write(d, ".gitattributes", "*.big filter=lfs diff=lfs merge=lfs -text\n");
        write(d, "payload.big", "version https://git-lfs.github.com/spec/v1\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 2000, &["commit", "-q", "-m", "lfs"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let before = (snapshot(&pair.native), git_files(&pair.native));
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("filter attribute");
    let unsupported = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{error}"));
    assert!(unsupported.requirement.contains("filter"), "{}", unsupported.requirement);
    assert_eq!((snapshot(&pair.native), git_files(&pair.native)), before);
    assert!(!pair.native.join("payload.big").exists());
    // sparse checkout
    git_ok(&pair.native, &["config", "core.sparseCheckout", "true"]);
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("sparse");
    assert!(sgd_core::unsupported(&error).unwrap().requirement.contains("sparse"), "{error}");
}

#[test]
fn identity_files_are_escaped_and_leave_nothing_behind() {
    let sb = Sandbox::new("switch_identity");
    let pair = Pair::new(&sb);
    let name = "A \"B\" # C ; D \\ E";
    pair.both(|d| {
        git_ok(d, &["config", "user.name", name]);
        git_ok(d, &["config", "user.email", "odd@example.com"]);
    });
    git_ok(&pair.git, &["switch", "-q", "other"]);
    switch_branch(&native(), &pair.location(), "other", &Cancel::new()).unwrap();
    let (g, n) = (reflogs(&pair.git), reflogs(&pair.native));
    assert_eq!(g.get("logs/HEAD"), n.get("logs/HEAD"));
    assert!(n["logs/HEAD"].last().unwrap().contains(name), "{:?}", n["logs/HEAD"]);
    let folder = std::env::temp_dir().join("SimpleGitDesktop-identity");
    let left: Vec<_> = std::fs::read_dir(&folder)
        .map(|e| e.flatten().map(|x| x.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let mine: Vec<&String> = left.iter().filter(|f| f.contains(&format!("ident-{}-", std::process::id()))).collect();
    assert!(mine.is_empty(), "identity files left behind: {mine:?}");
}
