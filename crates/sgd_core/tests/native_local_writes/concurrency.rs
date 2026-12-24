//! A terminal Git holding locks, competing writers, failure injection and the defects found in the first review.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::index_txn::IndexTxn;
use sgd_core::native_write::lock_owner::set_volume_allows_recovery;
use sgd_core::native_write::{CommitRequest, commit, lock_held, set_failpoint, switch_branch};
use std::time::{Duration, Instant};

fn staged(pair: &Pair) {
    pair.both(|d| {
        write(d, "s.txt", "s\n");
        git_ok(d, &["add", "s.txt"]);
    });
}

#[test]
fn a_held_index_lock_makes_every_write_fail_cleanly() {
    let sb = Sandbox::new("conc_index_lock");
    let pair = Pair::new(&sb);
    staged(&pair);
    let lock = git_dir(&pair.native).join("index.lock");
    std::fs::write(&lock, "held by a terminal").unwrap();
    let before = (snapshot(&pair.native), index_bytes(&pair.native));
    let request = CommitRequest { message: "locked".into(), default_identity: None };
    let error = commit(&native_dated(T0), &pair.location(), &request, &Cancel::new()).expect_err("locked");
    assert!(lock_held(&error).is_some(), "{error}");
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("locked");
    assert!(lock_held(&error).is_some(), "{error}");
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), "held by a terminal", "the other program's lock is untouched");
    assert_eq!((snapshot(&pair.native), index_bytes(&pair.native)), before);
    assert!(lock_files(&pair.native).iter().all(|f| f == "index.lock"), "{:?}", lock_files(&pair.native));
}

#[test]
fn a_held_branch_lock_fails_the_commit_and_moves_nothing() {
    let sb = Sandbox::new("conc_ref_lock");
    let pair = Pair::new(&sb);
    staged(&pair);
    let lock = git_dir(&pair.native).join("refs/heads/main.lock");
    std::fs::write(&lock, "").unwrap();
    let tip = head_id(&pair.native);
    let request = CommitRequest { message: "locked ref".into(), default_identity: None };
    let error = commit(&native_dated(T0), &pair.location(), &request, &Cancel::new()).expect_err("ref lock");
    assert!(lock_held(&error).is_some(), "{error}");
    assert_eq!(head_id(&pair.native), tip);
    assert!(lock.exists());
    // Git agrees that it cannot commit now
    let oracle_lock = git_dir(&pair.git).join("refs/heads/main.lock");
    std::fs::write(&oracle_lock, "").unwrap();
    assert!(!git_dated_try(&pair.git, T0, &["commit", "-q", "-m", "x"]).ok());
}

#[test]
fn a_branch_that_moved_underneath_is_never_overwritten() {
    let sb = Sandbox::new("conc_moved");
    let pair = Pair::new(&sb);
    staged(&pair);
    let other = branch_id(&pair.native, "other").unwrap();
    // after the commit's own preflight a competing writer moves the branch (a hook is the user's code: it runs Git)
    let script = format!("{} update-ref refs/heads/main {other}", crate::common::git_in_sh());
    let folder = git_dir(&pair.native).join("hooks");
    std::fs::create_dir_all(&folder).unwrap();
    crate::common::write_hook(folder.join("commit-msg"), format!("#!/bin/sh\n{script}\n")).unwrap();
    let request = CommitRequest { message: "race".into(), default_identity: None };
    let error = commit(&native_dated(T0), &pair.location(), &request, &Cancel::new()).expect_err("moved");
    assert!(error.to_string().contains("different value than expected"), "{error}");
    assert_eq!(branch_id(&pair.native, "main").as_deref(), Some(other.as_str()), "the competing write must stand");
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
}

#[test]
fn the_index_transaction_never_leaves_index_lock_lock() {
    let sb = Sandbox::new("conc_residue");
    let pair = Pair::new(&sb);
    write(&pair.native, "t.txt", "t\n");
    let mut txn = IndexTxn::begin(&pair.native, "test").unwrap();
    // libgit2 writes through `<index path>.lock`: it must not be `index.lock.lock`
    let path = txn.index.path().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).unwrap();
    assert!(path.starts_with("index.sgd-"), "{path}");
    txn.stage("t.txt").unwrap();
    txn.index.write().unwrap();
    let during = git_files(&pair.native);
    assert!(during.iter().any(|f| f == "index.lock"), "{during:?}");
    assert!(!during.iter().any(|f| f.contains("index.lock.lock")), "{during:?}");
    txn.commit().unwrap();
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
    assert!(git_ok(&pair.native, &["ls-files"]).contains("t.txt"));
    // dropped without commit: nothing stays and the index is as it was
    let bytes = index_bytes(&pair.native);
    {
        let mut txn = IndexTxn::begin(&pair.native, "test").unwrap();
        write(&pair.native, "u.txt", "u\n");
        txn.stage("u.txt").unwrap();
    }
    assert!(lock_files(&pair.native).is_empty());
    assert_eq!(index_bytes(&pair.native), bytes);
    // a lock held by somebody else is reported and kept
    std::fs::write(git_dir(&pair.native).join("index.lock"), "x").unwrap();
    let error = IndexTxn::begin(&pair.native, "test").err().expect("held");
    assert!(lock_held(&error).is_some());
    assert!(git_dir(&pair.native).join("index.lock").exists());
}

#[test]
fn stale_work_copies_are_swept_and_fresh_ones_kept() {
    let sb = Sandbox::new("conc_sweep");
    let pair = Pair::new(&sb);
    let old = git_dir(&pair.native).join("index.sgd-1-0");
    let fresh = git_dir(&pair.native).join("index.sgd-2-0");
    std::fs::write(&old, "junk").unwrap();
    std::fs::write(&fresh, "junk").unwrap();
    let two_hours_ago = std::time::SystemTime::now() - Duration::from_secs(7200);
    std::fs::OpenOptions::new().write(true).open(&old).unwrap().set_modified(two_hours_ago).unwrap();
    drop(IndexTxn::begin(&pair.native, "test").unwrap());
    assert!(!old.exists(), "a stale copy must be swept");
    assert!(fresh.exists(), "a fresh one may belong to a running write");
}

/// Run by the next test in a process of its own: a stage that ends at the named step without any clean-up. Without the
/// variables it does nothing.
#[test]
fn child_stage_that_ends_halfway() {
    let (Ok(repo), Ok(step)) = (std::env::var("SGD_TEST_CHILD_REPO"), std::env::var("SGD_TEST_CHILD_STEP")) else {
        return;
    };
    let dir = std::path::PathBuf::from(repo);
    set_failpoint(Some(Box::new(move |name| {
        if name == step {
            std::process::exit(77);
        }
        None
    })));
    let git = native();
    let changes = git.status(&location(&dir)).unwrap().changes;
    let _ = git.stage(&location(&dir), &changes);
}

/// A process that ends in the middle of a stage: the index is the old one, whole; `index.lock` stays, as after a killed
/// `git add`, and both programs name it; once it is removed both go on, and what else was left goes when it is safe.
#[test]
fn a_stage_that_ends_halfway_leaves_the_old_index_and_a_lock_that_is_named() {
    for step in ["index:locked", "index:written", "index:install"] {
        let sb = Sandbox::new("conc_ended");
        let pair = Pair::new(&sb);
        write(&pair.native, "one.txt", "one\n");
        write(&pair.native, "two.txt", "two\n");
        let before = index_bytes(&pair.native);
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["concurrency::child_stage_that_ends_halfway", "--exact", "--nocapture", "--test-threads=1"])
            .env("SGD_TEST_CHILD_REPO", &pair.native)
            .env("SGD_TEST_CHILD_STEP", step)
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(77), "{step}: {}", String::from_utf8_lossy(&child.stdout));
        assert_eq!(index_bytes(&pair.native), before, "{step}");
        let lock = git_dir(&pair.native).join("index.lock");
        assert!(lock.exists(), "{step}");
        let left = lock_files(&pair.native);
        assert!(left.iter().all(|name| name == "index.lock" || name.starts_with("index.sgd-")), "{step}: {left:?}");
        let copies = || lock_files(&pair.native).len();
        // Git reads the repository, and neither program writes
        git_ok(&pair.native, &["fsck", "--strict"]);
        let out = git_try(&pair.native, &["add", "-A"]);
        assert!(!out.ok() && out.text().contains("index.lock"), "{step}: {}", out.text());
        let git = native();
        let changes = git.status(&pair.location()).unwrap().changes;
        assert_eq!(changes.len(), 2, "{step}: {changes:?}");
        let error = git.stage(&pair.location(), &changes).expect_err("held").to_string();
        for part in ["index.lock", "no other window of this app, terminal or editor", "remove that file"] {
            assert!(error.contains(part), "{step}: {part} in {error}");
        }
        // the advice followed: both go on. (At the last step the private copy has become the lock.) The private copy is too new to go, then the volume does not allow the question
        std::fs::remove_file(&lock).unwrap();
        let left = copies();
        assert_eq!(left, usize::from(step == "index:written"), "{step}");
        drop(IndexTxn::begin(&pair.native, "test").unwrap());
        assert_eq!(copies(), left, "{step}: a new one stays");
        for name in lock_files(&pair.native) {
            let file = std::fs::OpenOptions::new().write(true).open(git_dir(&pair.native).join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(120)).unwrap();
        }
        set_volume_allows_recovery(Some(false));
        drop(IndexTxn::begin(&pair.native, "test").unwrap());
        assert_eq!(copies(), left, "{step}: it cannot be told whether its process ended");
        set_volume_allows_recovery(Some(true));
        // one of a process that runs (this one) stays, and so does a file that only looks like it
        let ours = git_dir(&pair.native).join(format!("index.sgd-{}-900", std::process::id()));
        let other = git_dir(&pair.native).join("index.sgd-notes");
        for path in [&ours, &other] {
            std::fs::write(path, "x").unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(120)).unwrap();
        }
        git.stage(&pair.location(), &changes).unwrap();
        set_volume_allows_recovery(None);
        assert!(ours.exists() && other.exists(), "{step}");
        assert_eq!(copies(), 2, "{step}: {:?}", lock_files(&pair.native));
        assert_eq!(git_ok(&pair.native, &["diff", "--cached", "--name-only"]), "one.txt\ntwo.txt\n", "{step}");
        git_ok(&pair.native, &["fsck", "--strict"]);
    }
}

#[test]
fn a_waiting_writer_gets_the_lock_when_it_is_released() {
    let sb = Sandbox::new("conc_wait");
    let pair = Pair::new(&sb);
    let lock = git_dir(&pair.native).join("index.lock");
    std::fs::write(&lock, "").unwrap();
    let releaser = {
        let lock = lock.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            std::fs::remove_file(lock).unwrap();
        })
    };
    let started = Instant::now();
    let txn =
        IndexTxn::begin_retry(&pair.native, "test", Duration::from_secs(5)).expect("the lock is released in time");
    assert!(started.elapsed() >= Duration::from_millis(100));
    drop(txn);
    releaser.join().unwrap();
    // and a lock that is never released is reported after the budget, not removed
    std::fs::write(&lock, "").unwrap();
    let started = Instant::now();
    let error = IndexTxn::begin_retry(&pair.native, "test", Duration::from_millis(200)).err().expect("still held");
    assert!(lock_held(&error).is_some());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(lock.exists());
}

#[test]
fn case_folding_is_ascii_only() {
    let sb = Sandbox::new("conc_fold");
    let pair = Pair::empty(&sb);
    let dir = &pair.native;
    git_ok(dir, &["config", "core.ignorecase", "true"]);
    // the Kelvin sign is not an ASCII letter: Git keeps `K` and `k` apart, so must we
    write(dir, "\u{212A}.txt", "kelvin\n");
    write(dir, "k.txt", "k\n");
    let mut txn = IndexTxn::begin(dir, "test").unwrap();
    txn.stage("\u{212A}.txt").unwrap();
    txn.stage("k.txt").unwrap();
    txn.commit().unwrap();
    let listing = git_ok(dir, &["-c", "core.quotepath=false", "ls-files"]);
    assert_eq!(listing.lines().count(), 2, "{listing}");
    // The rest writes a file under one spelling and finds it under another: a disk that ignores capitals.
    if !super::g2fix3_writer::disk_ignores_case(dir) {
        evidence("case folding", "the folded spellings are not run: this disk tells capitals apart");
        return;
    }
    // ASCII case still folds: a file that differs only in ASCII case keeps the spelling already in the index
    write(dir, "Docs/Readme.txt", "r\n");
    let mut txn = IndexTxn::begin(dir, "test").unwrap();
    txn.stage("Docs/Readme.txt").unwrap();
    txn.commit().unwrap();
    std::fs::remove_dir_all(dir.join("Docs")).unwrap();
    write(dir, "docs/readme.TXT", "r2\n");
    let mut txn = IndexTxn::begin(dir, "test").unwrap();
    txn.stage("docs/readme.TXT").unwrap();
    txn.commit().unwrap();
    let listing = git_ok(dir, &["-c", "core.quotepath=false", "ls-files"]);
    assert!(listing.lines().any(|l| l == "Docs/Readme.txt"), "{listing}");
    assert_eq!(listing.lines().count(), 3, "{listing}");
    // new files in folders spelled differently take the index's spelling of the folder
    let mut txn = IndexTxn::begin(dir, "test").unwrap();
    write(dir, "docs/more.txt", "m\n");
    txn.stage("DOCS/more.txt").unwrap();
    txn.commit().unwrap();
    let listing = git_ok(dir, &["-c", "core.quotepath=false", "ls-files"]);
    assert!(listing.lines().any(|l| l == "Docs/more.txt" || l == "docs/more.txt"), "{listing}");
}

/// Names an index holds, made without files: libgit2's `add_path` reads and hashes a file (2.5 to 5 ms on Windows
/// whatever we do, about what `git add` takes), which says nothing about how a name is looked up.
fn index_with_paths(dir: &std::path::Path, count: usize) {
    let repo = git2::Repository::open(dir).unwrap();
    let empty = repo.blob(b"").unwrap();
    let mut index = repo.index().unwrap();
    for i in 0..count {
        let path = format!("bulk/f{i}.txt");
        let entry = git2::IndexEntry {
            ctime: git2::IndexTime::new(0, 0),
            mtime: git2::IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: 0o100644,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: empty,
            flags: 0,
            flags_extended: 0,
            path: path.into_bytes(),
        };
        index.add(&entry).unwrap();
    }
    index.write().unwrap();
}

/// Looking a name up costs the same in a big index as in a small one: the case-folding tables are hashed, not scanned.
#[test]
fn case_folding_lookups_do_not_scan_the_index() {
    let sb = Sandbox::new("conc_fold_scale");
    let (small, big) = (1_000usize, 10_000usize);
    let mut per_name = Vec::new();
    for count in [small, big] {
        let pair = Pair::empty(&sb);
        let dir = &pair.native;
        git_ok(dir, &["config", "core.ignorecase", "true"]);
        index_with_paths(dir, count);
        // the fastest of a few runs: a loaded machine slows runs, it does not speed one up
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let mut txn = IndexTxn::begin(dir, "test").unwrap();
            let started = Instant::now();
            for i in 0..1_000 {
                // an upper-case spelling of a name in the index: found through the table
                txn.stage_delete(&format!("BULK/F{}.TXT", (i * 7) % count)).unwrap();
            }
            best = best.min(started.elapsed());
            drop(txn);
        }
        evidence("ignorecase lookups", format!("1000 names in an index of {count}: {best:?}"));
        per_name.push(best);
    }
    // 10 times the entries: a scan makes a lookup 10 times slower, a table does not (the removals shift entries, which
    // costs a little more in a big index)
    assert!(per_name[1] < per_name[0] * 6 + Duration::from_millis(20), "{per_name:?}");
}

#[test]
fn a_cancel_in_the_middle_of_a_switch_waiting_for_nothing_is_not_possible_after_the_ref_moves() {
    // The commit is reported as made when only a later hook fails or the token is cancelled after the ref update.
    let sb = Sandbox::new("conc_after_durable");
    let pair = Pair::new(&sb);
    staged(&pair);
    crate::common::write_hook(git_dir(&pair.native).join("hooks/post-commit"), "#!/bin/sh\nexit 1\n").unwrap();
    let request = CommitRequest { message: "durable".into(), default_identity: None };
    let outcome =
        commit(&native_dated(T0 + 10), &pair.location(), &request, &Cancel::new()).expect("the commit stands");
    assert_eq!(outcome.id, head_id(&pair.native));
    assert!(lock_files(&pair.native).is_empty());
}
