//! Branches in use by other worktrees: what Git refuses, what libgit2 refuses, and the app-side guard that reads
//! every worktree's own files (`HEAD`, a rebase or a bisect in progress), including worktrees whose folder is gone.

use super::locks::add_worktree;
use super::*;
use git2::{BranchType, Oid, Repository};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct BranchUse {
    /// "main worktree" or the worktree's admin folder name.
    pub place: String,
    /// "checked out", "rebase in progress" or "bisect in progress".
    pub reason: &'static str,
}

fn text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// PROTOTYPE: who uses `branch`? Reads the main worktree's and every `worktrees/<id>/` folder's own files, the way
/// Git does, instead of opening the worktrees (libgit2 skips a worktree whose folder is missing and does not know
/// about rebase or bisect). `include_own` also reports the worktree of `repo` itself (wanted for delete and rename,
/// not for switch).
pub fn branch_uses(repo: &Repository, branch: &str, include_own: bool) -> Vec<BranchUse> {
    let full = format!("refs/heads/{branch}");
    let common = repo.commondir().to_path_buf();
    let mut places: Vec<(String, PathBuf)> = vec![("main worktree".to_string(), common.clone())];
    if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
        let mut ids: Vec<_> = entries.flatten().filter(|e| e.path().is_dir()).collect();
        ids.sort_by_key(|e| e.file_name());
        for entry in ids {
            places.push((entry.file_name().to_string_lossy().into_owned(), entry.path()));
        }
    }
    let mut found = Vec::new();
    for (place, admin) in places {
        if !include_own && same_folder(&admin, repo.path()) {
            continue;
        }
        if text(&admin.join("HEAD")).as_deref().and_then(|h| h.strip_prefix("ref: ")) == Some(full.as_str()) {
            found.push(BranchUse { place: place.clone(), reason: "checked out" });
        }
        for state in ["rebase-merge", "rebase-apply"] {
            if text(&admin.join(state).join("head-name")).as_deref() == Some(full.as_str()) {
                found.push(BranchUse { place: place.clone(), reason: "rebase in progress" });
            }
        }
        if let Some(start) = text(&admin.join("BISECT_START"))
            && (start == branch || start == full)
        {
            found.push(BranchUse { place: place.clone(), reason: "bisect in progress" });
        }
    }
    found
}

fn commit_in(dir: &Path, file: &str, content: &str, time: i64) {
    write(dir, file, content);
    git_dated_ok(dir, time, &["add", "--", file]);
    git_dated_ok(dir, time, &["commit", "-q", "-m", &format!("edit {file} at {time}")]);
}

/// Git's guards (the oracle): moving, deleting and switching to a branch that is in use elsewhere. (`branch -m` is
/// not one: Git renames it and rewrites the other worktree's HEAD, see the rename test.)
fn git_guards(main: &Path, wt: &Path, branch: &str) -> Vec<(String, Out)> {
    let other = ref_id(main, "other").unwrap();
    vec![
        ("branch -f".to_string(), git_try(main, &["branch", "-f", branch, &other])),
        ("branch -D".to_string(), git_try(main, &["branch", "-D", branch])),
        ("switch (from the worktree)".to_string(), git_try(wt, &["switch", "main"])),
    ]
}

/// libgit2 (1.9.7) refuses `Branch::delete` of a branch checked out in a linked worktree; it does not guard a plain
/// reference update or setting HEAD, and the guard that is there has a hole (next tests).
#[test]
fn libgit2_refuses_to_delete_a_branch_of_a_linked_worktree_but_guards_nothing_else() {
    let sb = Sandbox::new("wt_guard");
    let pair = Pair::new(&sb);
    let wt_git = add_worktree(&pair.git, "feat");
    let _wt_native = add_worktree(&pair.native, "feat");
    let target = ref_id(&pair.git, "other").unwrap();

    let guards = git_guards(&pair.git, &wt_git, "feat");
    for (what, out) in &guards {
        assert!(!out.ok(), "git {what} must refuse a branch used by another worktree: {}", out.text());
    }
    evidence(
        "worktrees",
        format!(
            "git guards: {}",
            guards
                .iter()
                .map(|(w, o)| format!("{w} -> {}", o.text().replace('\n', " | ")))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    );

    let repo = Repository::open(&pair.native).unwrap();
    let mut feat = repo.find_branch("feat", BranchType::Local).unwrap();
    let deleted = feat.delete();
    assert!(deleted.is_err(), "libgit2 1.9.7 refuses Branch::delete of a linked worktree's branch");
    assert!(ref_id(&pair.native, "feat").is_some(), "the refused delete removed the branch");
    let delete_error = describe(&deleted.unwrap_err());
    // the other routes are not guarded
    let old = repo.refname_to_id("refs/heads/feat").unwrap();
    let moved = matching(&repo, "refs/heads/feat", Oid::from_str(&target).unwrap(), true, old, "native: move");
    let head_in_main = symbolic_matching(&repo, "HEAD", "refs/heads/feat", true, "refs/heads/main", "native: switch");
    evidence(
        "worktrees",
        format!(
            "libgit2: Branch::delete -> {delete_error}; reference_matching on that branch -> {:?}; set HEAD of the main worktree to it -> {:?}",
            moved.as_ref().map_err(describe),
            head_in_main.as_ref().map_err(describe),
        ),
    );
    assert!(moved.is_ok(), "if libgit2 now guards plain reference updates, the app-side check becomes optional");
    assert!(head_in_main.is_ok(), "if libgit2 now guards HEAD updates, the app-side check becomes optional");
}

/// Git renames a branch that another worktree has checked out and rewrites that worktree's HEAD. A native rename
/// cannot be assumed to do the same: the app must refuse it (or rewrite the other HEADs itself).
#[test]
fn renaming_a_branch_of_another_worktree_is_followed_by_git_but_not_assumed_of_libgit2() {
    let sb = Sandbox::new("wt_rename");
    let pair = Pair::new(&sb);
    let wt_git = add_worktree(&pair.git, "feat");
    let wt_native = add_worktree(&pair.native, "feat");
    let git = git_try(&pair.git, &["branch", "-m", "feat", "renamed"]);
    assert!(git.ok(), "{}", git.text());
    let git_head =
        std::fs::read_to_string(git_dir(&pair.git).join("worktrees").join(wt_git.file_name().unwrap()).join("HEAD"))
            .unwrap();
    assert_eq!(git_head.trim(), "ref: refs/heads/renamed", "Git follows the rename in the other worktree");
    assert_eq!(git_ok(&wt_git, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/renamed");

    let repo = Repository::open(&pair.native).unwrap();
    let mut feat = repo.find_branch("feat", BranchType::Local).unwrap();
    let outcome = feat.rename("renamed", false).map(|_| ()).map_err(|e| describe(&e));
    let native_head = std::fs::read_to_string(
        git_dir(&pair.native).join("worktrees").join(wt_native.file_name().unwrap()).join("HEAD"),
    )
    .unwrap();
    evidence(
        "worktrees",
        format!(
            "branch -m of a branch checked out elsewhere: Git rewrites the other HEAD to refs/heads/renamed; libgit2 rename -> {outcome:?}, other worktree HEAD afterwards: {:?}, symbolic-ref there: {:?}",
            native_head.trim(),
            git_try(&wt_native, &["symbolic-ref", "HEAD"]).text().trim()
        ),
    );
    // either libgit2 refuses, or it must have followed like Git; leaving the other HEAD on a name that no longer
    // exists would be a silent break, so that outcome fails the test and the app must keep refusing the rename
    if outcome.is_ok() {
        assert_eq!(native_head.trim(), "ref: refs/heads/renamed", "libgit2 left the other worktree on a dead name");
    } else {
        assert!(ref_id(&pair.native, "feat").is_some(), "a refused rename must change nothing");
    }
}

#[test]
fn guard_finds_a_branch_checked_out_in_another_worktree() {
    let sb = Sandbox::new("wt_guard_scan");
    let pair = Pair::new(&sb);
    let wt = add_worktree(&pair.native, "feat");
    let main = Repository::open(&pair.native).unwrap();
    let linked = Repository::open(&wt).unwrap();
    let in_use = |r: &Repository, b: &str, own: bool| branch_uses(r, b, own);
    assert_eq!(in_use(&main, "feat", false).len(), 1);
    assert_eq!(in_use(&linked, "main", false).len(), 1, "main is checked out in the main worktree");
    assert!(in_use(&main, "other", true).is_empty());
    assert!(in_use(&linked, "feat", false).is_empty(), "its own HEAD is not 'elsewhere'");
    assert_eq!(in_use(&linked, "feat", true).len(), 1, "but delete and rename must see it");
    assert_eq!(in_use(&main, "feat", true)[0].reason, "checked out");
}

/// A worktree whose folder was deleted (`git worktree prune` has not run yet) still owns its branch for Git.
/// libgit2 does not see it (it skips worktrees whose folder is missing), the app-side guard does.
#[test]
fn guard_sees_a_worktree_whose_folder_is_missing() {
    let sb = Sandbox::new("wt_missing");
    let pair = Pair::new(&sb);
    let wt_git = add_worktree(&pair.git, "feat");
    let wt_native = add_worktree(&pair.native, "feat");
    std::fs::remove_dir_all(&wt_git).unwrap();
    std::fs::remove_dir_all(&wt_native).unwrap();

    let git = git_try(&pair.git, &["branch", "-D", "feat"]);
    evidence(
        "worktrees",
        format!("worktree folder missing: git branch -D feat -> {}", git.text().replace('\n', " | ")),
    );
    assert!(!git.ok(), "Git still refuses while the worktree's admin folder exists: {}", git.text());

    let repo = Repository::open(&pair.native).unwrap();
    let uses = branch_uses(&repo, "feat", true);
    assert_eq!(uses.len(), 1, "{uses:?}");
    assert_eq!(uses[0].reason, "checked out");
    let libgit2 = repo.find_branch("feat", BranchType::Local).unwrap().delete();
    evidence(
        "worktrees",
        format!(
            "worktree folder missing: libgit2 Branch::delete -> {:?} (the branch exists afterwards: {})",
            libgit2.as_ref().map_err(describe),
            ref_id(&pair.native, "feat").is_some()
        ),
    );
}

#[test]
fn guard_sees_a_rebase_in_another_worktree() {
    let sb = Sandbox::new("wt_rebase");
    let pair = Pair::new(&sb);
    for d in [&pair.git, &pair.native] {
        let wt = add_worktree(d, "feat");
        commit_in(&wt, "a.txt", "alpha\nmain edit\nfeat edit\n", T0 + 300);
        let rebase = git_try(&wt, &["rebase", "other"]);
        assert!(!rebase.ok(), "fixture: the rebase must stop on a conflict: {}", rebase.text());
    }
    // Git: the branch is in use by the rebasing worktree, though that worktree's HEAD is detached
    let git = git_try(&pair.git, &["branch", "-D", "feat"]);
    evidence("worktrees", format!("rebase in progress: git branch -D feat -> {}", git.text().replace('\n', " | ")));
    assert!(!git.ok(), "Git must refuse to delete a branch that is being rebased: {}", git.text());

    let repo = Repository::open(&pair.native).unwrap();
    let uses = branch_uses(&repo, "feat", true);
    assert!(uses.iter().any(|u| u.reason == "rebase in progress"), "{uses:?}");
    let libgit2 = repo.find_branch("feat", BranchType::Local).unwrap().delete();
    evidence(
        "worktrees",
        format!("rebase in progress: libgit2 Branch::delete -> {:?}", libgit2.as_ref().map(|_| ()).map_err(describe)),
    );
}

#[test]
fn guard_sees_a_bisect_in_another_worktree() {
    let sb = Sandbox::new("wt_bisect");
    let pair = Pair::new(&sb);
    for d in [&pair.git, &pair.native] {
        let wt = add_worktree(d, "feat");
        for i in 1..=4 {
            commit_in(&wt, "step.txt", &format!("{i}\n"), T0 + 300 + i);
        }
        git_dated_ok(&wt, T0 + 400, &["bisect", "start"]);
        git_dated_ok(&wt, T0 + 400, &["bisect", "bad", "feat"]);
        git_dated_ok(&wt, T0 + 400, &["bisect", "good", "feat~4"]);
        assert!(
            git_try(&wt, &["symbolic-ref", "-q", "HEAD"]).code != 0,
            "fixture: bisect must have detached the worktree's HEAD"
        );
    }
    let git = git_try(&pair.git, &["branch", "-D", "feat"]);
    evidence("worktrees", format!("bisect in progress: git branch -D feat -> {}", git.text().replace('\n', " | ")));
    assert!(!git.ok(), "Git must refuse to delete a branch that is being bisected: {}", git.text());

    let repo = Repository::open(&pair.native).unwrap();
    let uses = branch_uses(&repo, "feat", true);
    assert!(uses.iter().any(|u| u.reason == "bisect in progress"), "{uses:?}");
}
