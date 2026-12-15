//! Task 4: ref transactions with several refs, and branch rename, branch delete and a fetch-like multi-ref update.

use super::*;
use git2::{BranchType, ErrorCode, Oid, Repository};
use std::path::Path;

fn refs_listing(dir: &Path) -> Vec<String> {
    git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().map(str::to_string).collect()
}

fn reflog_lines(dir: &Path, name: &str) -> Vec<String> {
    std::fs::read_to_string(git_dir(dir).join("logs").join(name))
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// A reflog line without its timestamp and zone: `<old> <new> <identity> <tab> <message>`.
fn normalize_reflog(line: &str) -> String {
    let (head, message) = line.split_once('\t').unwrap_or((line, ""));
    let end = head.rfind('>').map(|i| i + 1).unwrap_or(head.len());
    format!("{}\t{}", &head[..end], message)
}

// ------------------------------------------------------- no rollback

/// `git2::Transaction` applies its refs one by one and stops at the first failure: refs applied before it stay
/// applied. The failure is injected after every lock is held, by a directory appearing where one ref belongs.
#[test]
fn transaction_has_no_rollback() {
    let mut worst = 0;
    let mut results = Vec::new();
    for blocked in 0..4 {
        let sb = Sandbox::new(&format!("tx_partial_{blocked}"));
        let dir = recipe(&sb, "r");
        let repo = Repository::open(&dir).unwrap();
        let target = repo.refname_to_id("refs/heads/other").unwrap();
        let names: Vec<String> = (0..4).map(|i| format!("refs/heads/tx/n{i}")).collect();
        let mut tx = repo.transaction().unwrap();
        for name in &names {
            tx.lock_ref(name).unwrap();
        }
        for name in &names {
            tx.set_target(name, target, None, "tx: create").unwrap();
        }
        // a competing process makes a directory where one ref has to go, after our lock was taken
        std::fs::create_dir_all(git_dir(&dir).join(&names[blocked])).unwrap();
        let outcome = tx.commit();
        let applied: Vec<&String> = names
            .iter()
            .enumerate()
            .filter(|(i, n)| *i != blocked && ref_id(&dir, n).is_some())
            .map(|(_, n)| n)
            .collect();
        results.push(format!(
            "blocked n{blocked}: commit -> {:?}; applied {}",
            outcome.as_ref().map_err(describe),
            applied.len()
        ));
        assert!(outcome.is_err(), "the blocked ref must make the commit fail");
        worst = worst.max(applied.len());
        assert!(
            lock_files(&dir).is_empty() || lock_files(&dir).iter().all(|l| l.contains("tx/n")),
            "{:?}",
            lock_files(&dir)
        );
        let leftover: Vec<String> = lock_files(&dir);
        assert!(leftover.is_empty(), "locks must be released when the transaction is dropped: {leftover:?}");
    }
    evidence("transactions", format!("no rollback: {}", results.join(" | ")));
    assert!(
        worst >= 1,
        "expected at least one configuration where earlier refs stayed applied (iteration order is the map's)"
    );
}

// ------------------------------------------------------- the strategy

#[derive(Debug, Clone)]
pub struct RefUpdate {
    pub name: String,
    /// What the ref must be right now (`None`: it must not exist).
    pub expected: Option<Oid>,
    /// The new value (`None`: delete the ref).
    pub new: Option<Oid>,
}

#[derive(Debug)]
pub enum RefUpdateError {
    /// A lock is held by someone else: nothing was changed.
    Locked(String),
    /// A ref was not what the caller read: nothing was changed.
    Modified(String),
    /// The commit failed midway. `restored` says whether the compensation put every ref that this call had applied
    /// back to its expected value. `left_alone` lists refs that somebody else moved after our commit (they no longer
    /// hold the value we wrote, so they are not ours to undo); `unrestored` lists refs whose lock could not be taken
    /// or whose restore failed.
    CommitFailed { error: String, restored: bool, left_alone: Vec<String>, unrestored: Vec<String> },
}

impl RefUpdateError {
    /// A failure before anything was committed: there is nothing to restore.
    fn nothing_applied(error: String) -> RefUpdateError {
        RefUpdateError::CommitFailed { error, restored: true, left_alone: vec![], unrestored: vec![] }
    }
}

fn current(repo: &Repository, name: &str) -> Result<Option<Oid>, git2::Error> {
    match repo.find_reference(name) {
        Ok(r) => Ok(r.target()),
        Err(e) if e.code() == ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// PROTOTYPE: the strategy for a multi-ref update. Order the refs by name, lock every one first (all or nothing),
/// verify each expected value under its lock, then commit; if the commit fails midway, put the applied refs back
/// with a second transaction. Never atomic: the compensation can fail too, and then the caller reports it.
pub fn update_refs(
    repo: &Repository,
    updates: &[RefUpdate],
    message: &str,
    before_commit: impl FnOnce(),
    before_compensation: impl FnOnce(),
) -> Result<(), RefUpdateError> {
    let mut ordered = updates.to_vec();
    ordered.sort_by(|a, b| a.name.cmp(&b.name));
    let mut tx = repo.transaction().map_err(|e| RefUpdateError::nothing_applied(describe(&e)))?;
    for update in &ordered {
        if let Err(e) = tx.lock_ref(&update.name) {
            // dropping `tx` releases the locks taken so far
            return Err(if e.code() == ErrorCode::Locked {
                RefUpdateError::Locked(update.name.clone())
            } else {
                RefUpdateError::Modified(format!("{}: {}", update.name, describe(&e)))
            });
        }
    }
    for update in &ordered {
        let now = current(repo, &update.name).map_err(|e| RefUpdateError::Modified(describe(&e)))?;
        if now != update.expected {
            return Err(RefUpdateError::Modified(update.name.clone()));
        }
    }
    for update in &ordered {
        let result = match update.new {
            Some(new) => tx.set_target(&update.name, new, None, message),
            None => tx.remove(&update.name),
        };
        result.map_err(|e| RefUpdateError::nothing_applied(describe(&e)))?;
    }
    before_commit();
    let outcome = tx.commit();
    let Err(error) = outcome else { return Ok(()) };
    // Compensate. Only refs that this call applied and that still hold exactly the value this call wrote are put
    // back: lock them all, re-read each under its lock, and restore the ones that are still ours. A ref somebody
    // else moved in the meantime (or deleted) is left alone and reported.
    before_compensation();
    let mut back = match repo.transaction() {
        Ok(tx) => tx,
        Err(e) => {
            return Err(RefUpdateError::CommitFailed {
                error: format!("{} / {}", describe(&error), describe(&e)),
                restored: false,
                left_alone: vec![],
                unrestored: ordered.iter().map(|u| u.name.clone()).collect(),
            });
        }
    };
    // Read first: a ref that is back at its expected value was never applied, one that holds neither value was
    // moved by somebody else (not ours to undo); only refs still at the value this call wrote are locked (a lock
    // request would also remove an empty directory that stands in the way of a ref that was never created).
    let mut left_alone = Vec::new();
    let mut ours = Vec::new();
    for update in ordered.iter().filter(|u| u.expected != u.new) {
        let now = current(repo, &update.name).ok().flatten();
        if now == update.new {
            ours.push(update);
        } else if now != update.expected {
            left_alone.push(update.name.clone());
        }
    }
    let mut locked = Vec::new();
    let mut unrestored = Vec::new();
    for update in ours {
        match back.lock_ref(&update.name) {
            Ok(()) => locked.push(update),
            Err(_) => unrestored.push(update.name.clone()),
        }
    }
    // re-read under the locks: a competitor can still have moved a ref between the first read and its lock
    let mut to_restore = Vec::new();
    for update in locked {
        let now = current(repo, &update.name).ok().flatten();
        if now == update.new {
            to_restore.push(update);
        } else {
            left_alone.push(update.name.clone());
        }
    }
    for update in to_restore {
        let queued = match update.expected {
            Some(old) => back.set_target(&update.name, old, None, "restore after a failed multi-ref update"),
            None => back.remove(&update.name),
        };
        if queued.is_err() {
            unrestored.push(update.name.clone());
        }
    }
    if back.commit().is_err() {
        unrestored.push("(the restoring transaction failed)".to_string());
    }
    Err(RefUpdateError::CommitFailed {
        error: describe(&error),
        restored: unrestored.is_empty() && left_alone.is_empty(),
        left_alone,
        unrestored,
    })
}

fn fetch_like_fixture(name: &str) -> (Sandbox, std::path::PathBuf, Vec<RefUpdate>, Vec<String>) {
    let sb = Sandbox::new(name);
    let dir = recipe(&sb, "r");
    let main = Oid::from_str(&ref_id(&dir, "main").unwrap()).unwrap();
    let other = Oid::from_str(&ref_id(&dir, "other").unwrap()).unwrap();
    // two remote-tracking refs exist (at `other`), two are new
    git_ok(&dir, &["update-ref", "refs/remotes/origin/a", &other.to_string()]);
    git_ok(&dir, &["update-ref", "refs/remotes/origin/b", &other.to_string()]);
    let updates = vec![
        RefUpdate { name: "refs/remotes/origin/a".into(), expected: Some(other), new: Some(main) },
        RefUpdate { name: "refs/remotes/origin/b".into(), expected: Some(other), new: Some(main) },
        RefUpdate { name: "refs/remotes/origin/c".into(), expected: None, new: Some(main) },
        RefUpdate { name: "refs/remotes/origin/d".into(), expected: None, new: Some(main) },
    ];
    let before = refs_listing(&dir);
    (sb, dir, updates, before)
}

#[test]
fn strategy_applies_all_refs() {
    let (_sb, dir, updates, _) = fetch_like_fixture("tx_strategy_ok");
    let repo = Repository::open(&dir).unwrap();
    update_refs(&repo, &updates, "fetch: test", || {}, || {}).expect("all refs applied");
    for update in &updates {
        assert_eq!(ref_id(&dir, &update.name).unwrap(), update.new.unwrap().to_string());
    }
    assert!(lock_files(&dir).is_empty());
    git_accepts(&dir);
}

#[test]
fn strategy_aborts_before_changing_anything_when_a_ref_moved() {
    let (_sb, dir, updates, before) = fetch_like_fixture("tx_strategy_moved");
    let repo = Repository::open(&dir).unwrap();
    // a competitor moves one ref after we read it
    let main = ref_id(&dir, "main").unwrap();
    git_ok(&dir, &["update-ref", "refs/remotes/origin/b", &main]);
    let after_competitor = refs_listing(&dir);
    let error = update_refs(&repo, &updates, "fetch: test", || {}, || {}).expect_err("must refuse");
    evidence("transactions", format!("fetch-like update with a moved ref: {error:?}"));
    assert!(matches!(error, RefUpdateError::Modified(ref n) if n.ends_with("origin/b")), "{error:?}");
    assert_eq!(refs_listing(&dir), after_competitor, "nothing may change");
    assert_ne!(before, after_competitor);
    assert!(lock_files(&dir).is_empty(), "locks released: {:?}", lock_files(&dir));
}

#[test]
fn strategy_aborts_before_changing_anything_when_a_lock_is_held() {
    let (_sb, dir, updates, before) = fetch_like_fixture("tx_strategy_locked");
    let repo = Repository::open(&dir).unwrap();
    let lock = take_lock(&git_dir(&dir).join("refs/remotes/origin/c"));
    let error = update_refs(&repo, &updates, "fetch: test", || {}, || {}).expect_err("locked");
    assert!(matches!(error, RefUpdateError::Locked(ref n) if n.ends_with("origin/c")), "{error:?}");
    assert_eq!(refs_listing(&dir), before);
    assert_eq!(lock_files(&dir), vec!["refs/remotes/origin/c.lock".to_string()], "only the foreign lock remains");
    std::fs::remove_file(lock).unwrap();
}

#[test]
fn strategy_restores_refs_when_the_commit_fails_midway() {
    for blocked in ["refs/remotes/origin/a", "refs/remotes/origin/c", "refs/remotes/origin/d"] {
        let (_sb, dir, mut updates, before) =
            fetch_like_fixture(&format!("tx_strategy_fail_{}", blocked.rsplit('/').next().unwrap()));
        let repo = Repository::open(&dir).unwrap();
        // a ref that does not exist yet can be blocked by a directory; for existing ones block a sibling instead
        let blocker = if blocked.ends_with("/a") {
            updates.push(RefUpdate { name: "refs/remotes/origin/z".into(), expected: None, new: updates[0].new });
            "refs/remotes/origin/z".to_string()
        } else {
            blocked.to_string()
        };
        let path = git_dir(&dir).join(&blocker);
        let error = update_refs(&repo, &updates, "fetch: test", || std::fs::create_dir_all(&path).unwrap(), || {})
            .expect_err("commit must fail");
        std::fs::remove_dir_all(&path).unwrap();
        evidence("transactions", format!("failure inside commit (blocked {blocker}): {error:?}"));
        let RefUpdateError::CommitFailed { restored, .. } = error else {
            panic!("expected a commit failure, got {error:?}")
        };
        assert!(restored, "the compensation failed");
        assert_eq!(refs_listing(&dir), before, "refs are not back to their old values");
        assert!(lock_files(&dir).is_empty(), "{:?}", lock_files(&dir));
        git_accepts(&dir);
    }
}

/// The three refs of the fixture that the commit applies before the blocked one fails, plus the blocked one.
fn failing_updates(updates: &mut Vec<RefUpdate>) -> String {
    updates.push(RefUpdate { name: "refs/remotes/origin/z".into(), expected: None, new: updates[0].new });
    "refs/remotes/origin/z".to_string()
}

fn reflog_tail(dir: &Path, name: &str, n: usize) -> Vec<String> {
    let all = reflog_lines(dir, name);
    all[all.len().saturating_sub(n)..].iter().map(|l| normalize_reflog(l)).collect()
}

#[test]
fn compensation_writes_the_restore_into_the_reflog_and_leaves_no_lock() {
    let (_sb, dir, mut updates, before) = fetch_like_fixture("tx_comp_reflog");
    let repo = Repository::open(&dir).unwrap();
    let blocker = failing_updates(&mut updates);
    let path = git_dir(&dir).join(&blocker);
    let other = updates[0].expected.unwrap();
    let main = updates[0].new.unwrap();
    let error = update_refs(&repo, &updates, "fetch: test", || std::fs::create_dir_all(&path).unwrap(), || {})
        .expect_err("commit must fail");
    std::fs::remove_dir_all(&path).unwrap();
    let RefUpdateError::CommitFailed { restored, left_alone, unrestored, .. } = &error else { panic!("{error:?}") };
    assert!(*restored && left_alone.is_empty() && unrestored.is_empty(), "{error:?}");
    assert_eq!(refs_listing(&dir), before);
    // the reflog keeps the whole story: the forward entry, then the restore with the old value back
    let tail = reflog_tail(&dir, "refs/remotes/origin/a", 2);
    evidence("transactions", format!("reflog of a restored ref (last two entries): {tail:?}"));
    assert_eq!(tail.len(), 2, "{tail:?}");
    assert!(tail[0].contains("fetch: test") && tail[0].starts_with(&format!("{other} {main} ")), "{tail:?}");
    assert!(
        tail[1].contains("restore after a failed multi-ref update") && tail[1].starts_with(&format!("{main} {other} ")),
        "{tail:?}"
    );
    assert!(lock_files(&dir).is_empty(), "{:?}", lock_files(&dir));
    git_accepts(&dir);
}

#[test]
fn compensation_brings_back_a_deleted_ref() {
    let (_sb, dir, mut updates, before) = fetch_like_fixture("tx_comp_delete");
    let repo = Repository::open(&dir).unwrap();
    // `a` is deleted instead of updated; the commit then fails on `z`
    updates[0].new = None;
    let blocker = failing_updates(&mut updates);
    let applied_value = updates[1].new;
    updates.last_mut().unwrap().new = applied_value;
    let path = git_dir(&dir).join(&blocker);
    let deleted_when_compensating = std::cell::Cell::new(None);
    let error = update_refs(
        &repo,
        &updates,
        "fetch: test",
        || std::fs::create_dir_all(&path).unwrap(),
        || deleted_when_compensating.set(Some(ref_id(&dir, "refs/remotes/origin/a").is_none())),
    )
    .expect_err("commit must fail");
    std::fs::remove_dir_all(&path).unwrap();
    assert_eq!(
        deleted_when_compensating.get(),
        Some(true),
        "fixture: the deletion must have been applied before the failure, or the test does not exercise the undo"
    );
    let RefUpdateError::CommitFailed { restored, .. } = &error else { panic!("{error:?}") };
    assert!(*restored, "{error:?}");
    assert_eq!(refs_listing(&dir), before, "the deleted ref must be back at its old value");
    let tail = reflog_tail(&dir, "refs/remotes/origin/a", 1);
    assert!(tail.iter().all(|l| l.contains("restore after a failed multi-ref update")), "{tail:?}");
    assert!(lock_files(&dir).is_empty());
    git_accepts(&dir);
}

#[test]
fn compensation_leaves_a_ref_that_somebody_else_moved_after_the_commit() {
    let (_sb, dir, mut updates, _before) = fetch_like_fixture("tx_comp_competitor");
    let repo = Repository::open(&dir).unwrap();
    let blocker = failing_updates(&mut updates);
    let path = git_dir(&dir).join(&blocker);
    let third = git_ok(&dir, &["rev-parse", "main~1"]).trim().to_string();
    let error = update_refs(
        &repo,
        &updates,
        "fetch: test",
        || std::fs::create_dir_all(&path).unwrap(),
        // a competitor moves `b` (already applied by us) between the failed commit and our undo
        || {
            git_ok(&dir, &["update-ref", "refs/remotes/origin/b", &third]);
        },
    )
    .expect_err("commit must fail");
    std::fs::remove_dir_all(&path).unwrap();
    let RefUpdateError::CommitFailed { restored, left_alone, unrestored, .. } = &error else { panic!("{error:?}") };
    evidence("transactions", format!("compensation with a competitor's move: {error:?}"));
    assert!(!*restored, "{error:?}");
    assert_eq!(left_alone, &vec!["refs/remotes/origin/b".to_string()], "{error:?}");
    assert!(unrestored.is_empty(), "{error:?}");
    assert_eq!(
        ref_id(&dir, "refs/remotes/origin/b").as_deref(),
        Some(third.as_str()),
        "the competitor's value must stay"
    );
    // the refs that are still ours went back
    let other = ref_id(&dir, "other").unwrap();
    assert_eq!(ref_id(&dir, "refs/remotes/origin/a").as_deref(), Some(other.as_str()));
    assert!(ref_id(&dir, "refs/remotes/origin/c").is_none() && ref_id(&dir, "refs/remotes/origin/d").is_none());
    assert!(lock_files(&dir).is_empty(), "{:?}", lock_files(&dir));
}

#[test]
fn compensation_reports_a_ref_whose_lock_it_cannot_take() {
    let (_sb, dir, mut updates, _before) = fetch_like_fixture("tx_comp_locked");
    let repo = Repository::open(&dir).unwrap();
    let blocker = failing_updates(&mut updates);
    let path = git_dir(&dir).join(&blocker);
    let main = ref_id(&dir, "main").unwrap();
    let lock = std::cell::RefCell::new(None);
    let error = update_refs(
        &repo,
        &updates,
        "fetch: test",
        || std::fs::create_dir_all(&path).unwrap(),
        || *lock.borrow_mut() = Some(take_lock(&git_dir(&dir).join("refs/remotes/origin/c"))),
    )
    .expect_err("commit must fail");
    std::fs::remove_dir_all(&path).unwrap();
    let RefUpdateError::CommitFailed { restored, left_alone, unrestored, .. } = &error else { panic!("{error:?}") };
    evidence("transactions", format!("compensation with a foreign lock on an applied ref: {error:?}"));
    assert!(!*restored && left_alone.is_empty(), "{error:?}");
    assert_eq!(unrestored, &vec!["refs/remotes/origin/c".to_string()], "{error:?}");
    // c stays at the value we wrote (reported, not hidden), the others went back, the foreign lock is untouched
    assert_eq!(ref_id(&dir, "refs/remotes/origin/c").as_deref(), Some(main.as_str()));
    assert!(ref_id(&dir, "refs/remotes/origin/d").is_none());
    assert_eq!(lock_files(&dir), vec!["refs/remotes/origin/c.lock".to_string()]);
    std::fs::remove_file(lock.borrow().as_ref().unwrap()).unwrap();
}

// ------------------------------------------------------ branch rename/delete

/// Normalised view of everything `git branch -m` and `git branch -D` touch.
fn branch_state(dir: &Path, names: &[&str]) -> String {
    let mut out = String::new();
    out.push_str(&format!("refs:\n{}\n", refs_listing(dir).join("\n")));
    out.push_str(&format!("HEAD: {}\n", git_ok(dir, &["symbolic-ref", "HEAD"]).trim()));
    let config = git_try(dir, &["config", "--local", "--get-regexp", "^branch\\."]);
    out.push_str(&format!("config:\n{}\n", config.stdout.trim()));
    for name in names {
        let log = reflog_lines(dir, &format!("refs/heads/{name}"));
        out.push_str(&format!(
            "reflog {name}:\n{}\n",
            log.iter().map(|l| normalize_reflog(l)).collect::<Vec<_>>().join("\n")
        ));
    }
    out
}

fn with_upstream(d: &Path) {
    git_ok(d, &["remote", "add", "origin", "https://example.com/r.git"]);
    git_ok(d, &["config", "branch.other.remote", "origin"]);
    git_ok(d, &["config", "branch.other.merge", "refs/heads/other"]);
    git_ok(d, &["config", "branch.other.rebase", "true"]);
}

fn compare_states(what: &str, pair: &Pair, names: &[&str]) {
    let (g, n) = (branch_state(&pair.git, names), branch_state(&pair.native, names));
    if g != n {
        evidence("transactions", format!("DIFF in {what}:\n--- git\n{g}\n--- libgit2\n{n}"));
    } else {
        evidence("transactions", format!("{what}: refs, HEAD, branch config and reflogs identical to git"));
    }
    // The only accepted difference: libgit2 words its rename reflog entry "branch: renamed ..." where Git writes
    // "Branch: renamed ...".
    let fold = |s: &str| s.replace("Branch: renamed", "branch: renamed");
    assert_eq!(fold(&g), fold(&n), "{what}: state differs from git");
    git_accepts(&pair.native);
}

#[test]
fn branch_rename_matches_git() {
    let sb = Sandbox::new("branch_rename");
    let pair = Pair::new(&sb);
    pair.both(with_upstream);
    git_ok(&pair.git, &["branch", "-m", "other", "renamed"]);
    let repo = Repository::open(&pair.native).unwrap();
    repo.find_branch("other", BranchType::Local).unwrap().rename("renamed", false).unwrap();
    compare_states("rename a non-current branch with upstream config", &pair, &["other", "renamed"]);
}

#[test]
fn branch_rename_of_the_current_branch_matches_git() {
    let sb = Sandbox::new("branch_rename_head");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["branch", "-m", "main", "trunk"]);
    let repo = Repository::open(&pair.native).unwrap();
    repo.find_branch("main", BranchType::Local).unwrap().rename("trunk", false).unwrap();
    compare_states("rename the current branch", &pair, &["main", "trunk"]);
    assert_eq!(git_ok(&pair.native, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/trunk");
}

/// FINDING: libgit2's `refdb_fs_backend__rename` deletes the old ref *before* it locks the new name. When the new
/// name is locked the branch is gone (its reflog and config stay behind). `Branch::rename` must not be called bare.
#[test]
fn bare_branch_rename_onto_a_locked_name_loses_the_branch() {
    let sb = Sandbox::new("branch_rename_loss");
    let pair = Pair::new(&sb);
    pair.both(with_upstream);
    let repo = Repository::open(&pair.native).unwrap();
    let id = ref_id(&pair.native, "other").unwrap();
    let lock = take_lock(&git_dir(&pair.native).join("refs/heads/renamed"));
    let error =
        repo.find_branch("other", BranchType::Local).unwrap().rename("renamed", false).map(|_| ()).expect_err("locked");
    let lost = ref_id(&pair.native, "other").is_none();
    evidence(
        "transactions",
        format!(
            "bare Branch::rename onto a locked name: {} ; the old branch still exists: {}",
            describe(&error),
            !lost
        ),
    );
    // Git, in the same situation, changes nothing.
    let git_lock = take_lock(&git_dir(&pair.git).join("refs/heads/renamed"));
    let git = git_try(&pair.git, &["branch", "-m", "other", "renamed"]);
    assert!(!git.ok());
    assert_eq!(ref_id(&pair.git, "other").as_deref(), Some(id.as_str()), "git must keep the branch");
    assert!(lost, "libgit2 now keeps the branch: the guard below becomes optional, re-evaluate");
    std::fs::remove_file(lock).unwrap();
    std::fs::remove_file(git_lock).unwrap();
}

/// PROTOTYPE: rename a branch only through this guard: probe the new name's lock first (nothing destructive has
/// happened yet), and if libgit2 still fails after deleting the old ref, put the old ref back at its old id.
pub fn rename_branch_guarded(repo: &Repository, old: &str, new: &str, probe: bool) -> Result<(), git2::Error> {
    let old_ref = format!("refs/heads/{old}");
    let new_ref = format!("refs/heads/{new}");
    let id = repo.refname_to_id(&old_ref)?;
    if probe {
        let lock = repo.commondir().join(format!("{new_ref}.lock"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(file) => {
                drop(file);
                let _ = std::fs::remove_file(&lock);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(git2::Error::new(
                    ErrorCode::Locked,
                    git2::ErrorClass::Reference,
                    format!("{new_ref}.lock exists"),
                ));
            }
            Err(_) => {}
        }
    }
    let mut branch = repo.find_branch(old, BranchType::Local)?;
    match branch.rename(new, false) {
        Ok(_) => Ok(()),
        Err(error) => {
            let old_gone = repo.find_reference(&old_ref).is_err();
            let new_missing = repo.find_reference(&new_ref).is_err();
            if old_gone && new_missing {
                repo.reference(&old_ref, id, false, "branch: restored after a failed rename")?;
            }
            Err(error)
        }
    }
}

#[test]
fn guarded_branch_rename_changes_nothing_on_failure() {
    let sb = Sandbox::new("branch_rename_guard");
    let pair = Pair::new(&sb);
    pair.both(with_upstream);
    let before = branch_state(&pair.native, &["other", "main"]);
    let repo = Repository::open(&pair.native).unwrap();
    // onto an existing name
    let error = rename_branch_guarded(&repo, "other", "main", true).expect_err("exists");
    let git = git_try(&pair.git, &["branch", "-m", "other", "main"]);
    assert!(!git.ok());
    assert_eq!(
        branch_state(&pair.native, &["other", "main"]),
        before,
        "rename onto an existing branch changed something"
    );
    // onto a locked name, caught by the probe: not even a reflog line is added
    let lock = take_lock(&git_dir(&pair.native).join("refs/heads/renamed"));
    let locked = rename_branch_guarded(&repo, "other", "renamed", true).expect_err("locked");
    assert_eq!(locked.code(), ErrorCode::Locked, "{}", describe(&locked));
    assert_eq!(
        branch_state(&pair.native, &["other", "main"]),
        before,
        "the probe must stop it before anything changes"
    );
    // without the probe (a lock that appears after it): the compensation restores the ref
    let bare = rename_branch_guarded(&repo, "other", "renamed", false).expect_err("locked");
    let after = branch_state(&pair.native, &["other", "main"]);
    evidence(
        "transactions",
        format!(
            "guarded rename: onto existing -> {}; onto a locked name -> probe {} / compensation after a bare failure {}",
            describe(&error),
            describe(&locked),
            describe(&bare)
        ),
    );
    assert!(ref_id(&pair.native, "other").is_some(), "the compensation did not restore the branch");
    let strip =
        |s: &str| s.lines().filter(|l| !l.contains("restored after a failed rename")).collect::<Vec<_>>().join("\n");
    assert_eq!(strip(&after), strip(&before), "state differs after the compensation (apart from its reflog line)");
    std::fs::remove_file(lock).unwrap();
    git_accepts(&pair.native);
}

#[test]
fn branch_delete_removes_upstream_config_like_git() {
    let sb = Sandbox::new("branch_delete");
    let pair = Pair::new(&sb);
    pair.both(with_upstream);
    git_ok(&pair.git, &["branch", "-D", "other"]);
    let repo = Repository::open(&pair.native).unwrap();
    repo.find_branch("other", BranchType::Local).unwrap().delete().unwrap();
    compare_states("delete a branch that has upstream config", &pair, &["other"]);
    assert!(!git_dir(&pair.native).join("logs/refs/heads/other").exists(), "the reflog of a deleted branch must go");
    // the current branch cannot be deleted by either
    let git = git_try(&pair.git, &["branch", "-D", "main"]);
    let error = repo.find_branch("main", BranchType::Local).unwrap().delete().expect_err("current branch");
    evidence(
        "transactions",
        format!("delete the current branch: git -> {}; libgit2 -> {}", git.text(), describe(&error)),
    );
    assert!(!git.ok());
    assert!(ref_id(&pair.native, "main").is_some());
}

/// Git's `branch -D` refuses nothing for an unmerged branch; `-d` does. libgit2's delete has no merge check: the
/// app must implement the "not fully merged" safeguard itself if it offers a plain delete.
#[test]
fn branch_delete_has_no_merge_check_in_libgit2() {
    let sb = Sandbox::new("branch_delete_unmerged");
    let pair = Pair::new(&sb);
    let git = git_try(&pair.git, &["branch", "-d", "other"]);
    assert!(!git.ok(), "git -d must refuse an unmerged branch: {}", git.text());
    let repo = Repository::open(&pair.native).unwrap();
    let deleted = repo.find_branch("other", BranchType::Local).unwrap().delete();
    evidence(
        "transactions",
        format!(
            "unmerged branch: git branch -d -> {}; libgit2 Branch::delete -> {:?}",
            git.text(),
            deleted.as_ref().map_err(describe)
        ),
    );
    assert!(deleted.is_ok(), "libgit2 deletes without a merge check");
}
