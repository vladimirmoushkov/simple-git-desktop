//! Task 2: libgit2's lock protocol against Git's, expected-value checks under the lock, and linked worktrees.

use super::index_txn::IndexTxn;
use super::*;
use git2::{ErrorCode, Oid, Repository};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn raw(dir: &Path) -> super::rawindex::RawIndex {
    super::rawindex::RawIndex::read(&git_dir(dir).join("index")).unwrap()
}

// ------------------------------------------------------------------ index

/// A lock held the way Git holds it (`index.lock`, exclusive, empty): libgit2 fails with the "locked" kind and
/// changes nothing, including the foreign lock; Git fails in the same way for the same file.
#[test]
fn git_style_index_lock_makes_libgit2_fail_cleanly() {
    let sb = Sandbox::new("lock_index");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "new.txt", "n\n"));
    let lock_git = take_lock(&git_dir(&pair.git).join("index"));
    let lock_native = take_lock(&git_dir(&pair.native).join("index"));
    let bytes = std::fs::read(git_dir(&pair.native).join("index")).unwrap();
    let before = tree_listing(&pair.native);

    let git = git_try(&pair.git, &["add", "new.txt"]);
    let repo = Repository::open(&pair.native).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("new.txt")).unwrap();
    let error = index.write().expect_err("a locked index must not be written");
    evidence("locks", format!("index.lock held: git -> {}; libgit2 -> {}", git.text(), describe(&error)));
    assert!(!git.ok());
    assert!(git.stderr.contains("index.lock"));
    assert_eq!(error.code(), ErrorCode::Locked, "{}", describe(&error));
    assert_eq!(bytes, std::fs::read(git_dir(&pair.native).join("index")).unwrap());
    assert_eq!(before, tree_listing(&pair.native), "libgit2 left residue or removed the foreign lock");
    assert!(lock_native.exists() && lock_git.exists());
    assert_eq!(std::fs::metadata(&lock_native).unwrap().len(), 0, "the foreign lock was modified");

    // Released: both succeed.
    std::fs::remove_file(&lock_git).unwrap();
    std::fs::remove_file(&lock_native).unwrap();
    git_ok(&pair.git, &["add", "new.txt"]);
    let repo = Repository::open(&pair.native).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("new.txt")).unwrap();
    index.write().unwrap();
    assert_eq!(raw(&pair.git).logical(), raw(&pair.native).logical());
}

/// Resets the index to HEAD and adds `count` entries under `bulk/` (one blob, no files on disk), then returns how long
/// libgit2 takes to write that index. Git builds the big index (`update-index --index-info`, seconds): adding a few
/// million entries one by one through libgit2 took minutes.
#[cfg(windows)]
fn fill_index(dir: &Path, count: u32) -> std::time::Duration {
    use std::io::Write as _;
    let blob = Repository::open(dir).unwrap().blob(b"bulk\n").unwrap();
    git_ok(dir, &["read-tree", "HEAD"]);
    let list = dir.join("bulk-index-info.txt");
    {
        let mut out = std::io::BufWriter::new(std::fs::File::create(&list).unwrap());
        for i in 0..count {
            writeln!(out, "100644 {blob}\tbulk/f{i:07}.txt").unwrap();
        }
        out.flush().unwrap();
    }
    let status = Command::new(crate::common::git_executable())
        .current_dir(dir)
        .args(["update-index", "--index-info"])
        .env("LC_ALL", "C")
        .stdin(Stdio::from(std::fs::File::open(&list).unwrap()))
        .creation_flags_hidden()
        .status()
        .expect("start git");
    std::fs::remove_file(&list).unwrap();
    assert!(status.success(), "update-index --index-info failed");
    let repo = Repository::open(dir).unwrap();
    let mut index = repo.index().unwrap();
    let at = std::time::Instant::now();
    index.write().unwrap();
    at.elapsed()
}

#[cfg(windows)]
trait HiddenWindow {
    fn creation_flags_hidden(&mut self) -> &mut Self;
}

#[cfg(windows)]
impl HiddenWindow for Command {
    fn creation_flags_hidden(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x0800_0000)
    }
}

/// Reverse direction, Windows: while libgit2 holds the lock file of its own `Index::write` (its final rename is
/// blocked by a handle without delete sharing on the target, so it keeps retrying), Git must refuse because of
/// `index.lock`. The test proves that libgit2 held the lock for the whole time Git ran: the lock existed right
/// before Git started and right after it ended, and libgit2's write had not finished by then. Git's message must
/// name `index.lock`. The window is a few hundred milliseconds, so the attempt is repeated; a run that never
/// catches the window fails the test.
#[cfg(windows)]
#[test]
fn libgit2_index_lock_makes_git_fail_cleanly() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("lock_reverse");
    let pair = Pair::new(&sb);
    write(&pair.native, "new.txt", "n\n");
    write(&pair.native, "other.txt", "o\n");
    let index_path = git_dir(&pair.native).join("index");
    let lock = git_dir(&pair.native).join("index.lock");
    // libgit2 retries a blocked rename only 10 times with 5 ms sleeps, a window shorter than Git's start-up. What makes
    // the lock live long enough for Git to run into it is the write itself: a large index (one blob, many
    // paths) takes libgit2 hundreds of milliseconds to serialise, hash and flush while it holds index.lock.
    //
    // How long that is compared with Git's start-up depends on the machine's load, so nothing here is a fixed size:
    // Git's start-up is measured first (a dry run, which takes no lock), the index is sized so that libgit2's write is
    // expected to last several start-ups, and every attempt that misses because Git was too slow makes the index
    // bigger for the next one (up to a cap). What an attempt must prove is unchanged.
    let test_began = std::time::Instant::now();
    // the median of three: the first run of a fresh process family is often slow (virus scanners), a stall is not
    // Git's usual start-up
    let startup = {
        let mut runs: Vec<_> = (0..3)
            .map(|_| {
                let at = std::time::Instant::now();
                git_ok(&pair.native, &["add", "--dry-run", "other.txt"]);
                at.elapsed()
            })
            .collect();
        runs.sort();
        runs[1]
    };
    const STEP: u32 = 250_000;
    const MAX_ENTRIES: u32 = 3_000_000;
    let mut entries = 250_000u32;
    let mut write_time = fill_index(&pair.native, entries);
    // the write should outlast several Git start-ups; scale the entry count by what the measurement says (a quiet
    // machine needs a small index, a busy one a big one: that is why the size is measured, not fixed)
    let wanted = startup * 4;
    if write_time < wanted || write_time > wanted * 4 {
        let scale = wanted.as_secs_f64() / write_time.as_secs_f64().max(0.001);
        entries = (((entries as f64 * scale) as u32 / STEP + 1) * STEP).clamp(STEP, MAX_ENTRIES);
        write_time = fill_index(&pair.native, entries);
    }
    let calibrated = test_began.elapsed();
    let mut attempts = vec![format!("git start-up {startup:?}; {entries} entries; libgit2 write {write_time:?}")];
    let mut proven = None;
    for attempt in 0..10 {
        let blocker = std::fs::OpenOptions::new().read(true).share_mode(1).open(&index_path).unwrap();
        let native = pair.native.clone();
        let writer = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let result = super::index_ops::plain_stage(&native, "new.txt").map_err(|e| describe(&e));
            (result, started.elapsed())
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !lock.exists() && !writer.is_finished() {
            assert!(std::time::Instant::now() < deadline, "libgit2 never created index.lock");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let held_before = lock.exists();
        let git_started = std::time::Instant::now();
        let git = git_try(&pair.native, &["add", "other.txt"]);
        let git_took = git_started.elapsed();
        let writer_still_running = !writer.is_finished();
        let held_after = lock.exists();
        drop(blocker);
        let (result, elapsed) = writer.join().unwrap();
        attempts.push(format!(
            "#{attempt}: {entries} entries, lock before {held_before} after {held_after}, libgit2 still writing {writer_still_running} (git took {git_took:?}, libgit2 {elapsed:?}), git {}",
            git.text().replace('\n', " | ")
        ));
        if held_before && held_after && writer_still_running && !git.ok() && git.stderr.contains("index.lock") {
            proven = Some((git.text(), result, elapsed));
            break;
        }
        assert!(lock_files(&pair.native).is_empty(), "residue between attempts: {:?}", lock_files(&pair.native));
        // Git was slower than the write: a bigger index lengthens the window (the attempt's own write did not change
        // the entry count: it staged one more file)
        if !writer_still_running && entries < MAX_ENTRIES {
            entries = (entries + entries / 2).min(MAX_ENTRIES);
            fill_index(&pair.native, entries);
        }
    }
    let (git_text, result, elapsed) = proven
        .unwrap_or_else(|| panic!("never caught libgit2 holding index.lock while Git ran; attempts: {attempts:#?}"));
    evidence("locks", format!("while libgit2 holds index.lock (rename blocked): git add -> {git_text}"));
    evidence(
        "locks",
        format!(
            "libgit2 meanwhile: {result:?} after {elapsed:?}; attempts needed: {}; {}; calibration took {calibrated:?}, the test {:?}",
            attempts.len() - 1,
            attempts[0],
            test_began.elapsed()
        ),
    );
    // Whatever libgit2 decided, the repository is consistent and Git reads the index (a full `git status` over a
    // million missing files is not the point here).
    git_ok(&pair.native, &["ls-files", "--stage", "--", "bulk/f0000000.txt", "new.txt"]);
    assert!(!lock.exists(), "the lock is gone after the write finished or failed");
}

// ------------------------------------------------------------------- refs

fn reflog_len(dir: &Path, name: &str) -> usize {
    std::fs::read_to_string(git_dir(dir).join("logs").join(name)).map(|s| s.lines().count()).unwrap_or(0)
}

/// `refs/heads/main.lock` held: libgit2's update fails with the locked kind, the ref, its reflog and the foreign
/// lock are untouched; Git's `update-ref` fails on the same file.
#[test]
fn git_style_ref_lock_makes_libgit2_fail_cleanly() {
    let sb = Sandbox::new("lock_ref");
    let pair = Pair::new(&sb);
    let repo = Repository::open(&pair.native).unwrap();
    let old = repo.refname_to_id("refs/heads/main").unwrap();
    let new = native_commit_object(&repo, old, "child", T0 + 500);
    let lock = take_lock(&git_dir(&pair.native).join("refs/heads/main"));
    let log_before = reflog_len(&pair.native, "refs/heads/main");
    let listing = tree_listing(&pair.native);

    let git = git_try(&pair.native, &["update-ref", "refs/heads/main", &new.to_string(), &old.to_string()]);
    let error = matching(&repo, "refs/heads/main", new, true, old, "native: test").expect_err("must be locked");
    evidence(
        "locks",
        format!("refs/heads/main.lock held: git update-ref -> {}; libgit2 -> {}", git.text(), describe(&error)),
    );
    assert!(!git.ok() && git.stderr.contains("main.lock"));
    assert_eq!(error.code(), ErrorCode::Locked, "{}", describe(&error));
    assert_eq!(repo.refname_to_id("refs/heads/main").unwrap(), old);
    assert_eq!(reflog_len(&pair.native, "refs/heads/main"), log_before, "a failed update wrote the reflog");
    assert_eq!(listing, tree_listing(&pair.native));
    assert!(lock.exists());
    // symbolic HEAD update is locked by HEAD.lock the same way
    let head_lock = take_lock(&git_dir(&pair.native).join("HEAD"));
    let error = symbolic_matching(&repo, "HEAD", "refs/heads/other", true, "refs/heads/main", "native: switch")
        .expect_err("HEAD locked");
    assert_eq!(error.code(), ErrorCode::Locked, "{}", describe(&error));
    assert_eq!(git_ok(&pair.native, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    std::fs::remove_file(head_lock).unwrap();
    std::fs::remove_file(lock).unwrap();
    matching(&repo, "refs/heads/main", new, true, old, "native: test").unwrap();
    assert_eq!(ref_id(&pair.native, "main").unwrap(), new.to_string());
}

/// libgit2 holds a ref lock (a `Transaction`): Git fails cleanly and changes nothing; when the transaction is
/// dropped the lock is removed.
#[test]
fn libgit2_ref_lock_makes_git_fail_cleanly() {
    let sb = Sandbox::new("lock_ref_reverse");
    let pair = Pair::new(&sb);
    let repo = Repository::open(&pair.native).unwrap();
    let old = repo.refname_to_id("refs/heads/main").unwrap();
    let new = native_commit_object(&repo, old, "child", T0 + 500);
    let mut tx = repo.transaction().unwrap();
    tx.lock_ref("refs/heads/main").unwrap();
    let lock = git_dir(&pair.native).join("refs/heads/main.lock");
    assert!(lock.exists(), "libgit2's lock must be Git's main.lock");
    let git = git_try(&pair.native, &["update-ref", "refs/heads/main", &new.to_string()]);
    let branch = git_try(&pair.native, &["branch", "-f", "other", &new.to_string()]);
    let on_main = git_try(&pair.native, &["branch", "-f", "main", &new.to_string()]);
    evidence(
        "locks",
        format!(
            "libgit2 holds main.lock: git update-ref -> {}; git branch -f main -> {}; (control) git branch -f other -> exit {}",
            git.text(),
            on_main.text(),
            branch.code
        ),
    );
    assert!(!git.ok() && git.stderr.contains("main.lock"));
    assert!(!on_main.ok());
    assert_eq!(ref_id(&pair.native, "main").unwrap(), old.to_string());
    drop(tx);
    assert!(!lock.exists(), "dropping the transaction must release the lock");
    git_ok(&pair.native, &["update-ref", "refs/heads/main", &new.to_string()]);
    git_accepts(&pair.native);
}

/// Deleting a packed ref takes `packed-refs.lock`; a held one makes libgit2 fail without losing the ref.
#[test]
fn packed_refs_lock_is_respected() {
    let sb = Sandbox::new("lock_packed");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["pack-refs", "--all", "--prune"]);
    });
    assert!(!git_dir(&pair.native).join("refs/heads/other").exists(), "fixture: other must be packed only");
    let lock = take_lock(&git_dir(&pair.native).join("packed-refs"));
    let repo = Repository::open(&pair.native).unwrap();
    let mut branch = repo.find_branch("other", git2::BranchType::Local).unwrap();
    let error = branch.delete().expect_err("packed-refs is locked");
    let git_lock = take_lock(&git_dir(&pair.git).join("packed-refs"));
    let git = git_try(&pair.git, &["branch", "-D", "other"]);
    evidence(
        "locks",
        format!(
            "packed-refs.lock held: libgit2 Branch::delete -> {}; git branch -D -> {}",
            describe(&error),
            git.text()
        ),
    );
    assert_eq!(error.code(), ErrorCode::Locked, "{}", describe(&error));
    assert!(ref_id(&pair.native, "other").is_some(), "the ref must still exist");
    assert!(lock.exists());
    assert!(!git.ok(), "Git also fails on a held packed-refs.lock");
    assert!(ref_id(&pair.git, "other").is_some());
    std::fs::remove_file(git_lock).unwrap();
}

// --------------------------------------------------------- expected values

/// A competing writer between our read and our write: `reference_matching` with the old id fails with the
/// "modified" kind and leaves the competitor's value; an unconditional update (the negative control) overwrites it.
#[test]
fn expected_old_value_catches_a_competing_writer() {
    let sb = Sandbox::new("cas_ref");
    let pair = Pair::new(&sb);
    let repo = Repository::open(&pair.native).unwrap();
    let old = repo.refname_to_id("refs/heads/main").unwrap();
    let mine = native_commit_object(&repo, old, "mine", T0 + 600);
    let theirs_out = git_dated_ok(
        &pair.native,
        T0 + 601,
        &["commit-tree", "-p", &old.to_string(), "-m", "theirs", &format!("{old}^{{tree}}")],
    );
    let theirs = Oid::from_str(theirs_out.trim()).unwrap();
    // the competitor wins between our read (old) and our write
    git_ok(&pair.native, &["update-ref", "refs/heads/main", &theirs.to_string(), &old.to_string()]);
    let log_before = reflog_len(&pair.native, "refs/heads/main");
    let error = matching(&repo, "refs/heads/main", mine, true, old, "native: mine").expect_err("stale expected value");
    evidence("locks", format!("competing writer: reference_matching -> {}", describe(&error)));
    assert_eq!(error.code(), ErrorCode::Modified, "{}", describe(&error));
    assert_eq!(ref_id(&pair.native, "main").unwrap(), theirs.to_string());
    assert_eq!(reflog_len(&pair.native, "refs/heads/main"), log_before);
    assert!(lock_files(&pair.native).is_empty());

    // `Reference::set_target` carries the value the Reference was loaded with as its expected value.
    let mut stale = repo.find_reference("refs/heads/main").unwrap();
    git_ok(&pair.native, &["update-ref", "refs/heads/main", &old.to_string(), &theirs.to_string()]);
    let error =
        stale.set_target(mine, "native: stale set_target").map(|_| ()).expect_err("a stale Reference must not win");
    assert_eq!(error.code(), ErrorCode::Modified, "{}", describe(&error));
    evidence(
        "locks",
        format!(
            "Reference::set_target on a stale Reference object: {} (it checks the value it was loaded with)",
            describe(&error)
        ),
    );
    // Negative control: `Repository::reference(.., force = true)` has no expected value and overwrites a competitor.
    git_ok(&pair.native, &["update-ref", "refs/heads/main", &theirs.to_string(), &old.to_string()]);
    create_ref(&repo, "refs/heads/main", mine, true, "native: unconditional").unwrap();
    assert_eq!(ref_id(&pair.native, "main").unwrap(), mine.to_string(), "a forced create overwrote the competitor");
    evidence(
        "locks",
        "negative control: Repository::reference(force=true) has no expected value; a competitor's update made after our read is silently lost (never use it for writes)",
    );

    // The symbolic HEAD has its own matching variant.
    git_ok(&pair.native, &["symbolic-ref", "HEAD", "refs/heads/other"]);
    let error = symbolic_matching(&repo, "HEAD", "refs/heads/feature", true, "refs/heads/main", "native: switch")
        .expect_err("HEAD moved");
    assert_eq!(error.code(), ErrorCode::Modified, "{}", describe(&error));
    assert_eq!(git_ok(&pair.native, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/other");
}

/// A creation must not overwrite an existing ref (`force = false`).
#[test]
fn creating_a_ref_never_overwrites() {
    let sb = Sandbox::new("cas_create");
    let pair = Pair::new(&sb);
    let repo = Repository::open(&pair.native).unwrap();
    let main = repo.refname_to_id("refs/heads/main").unwrap();
    let other = repo.refname_to_id("refs/heads/other").unwrap();
    let error = create_ref(&repo, "refs/heads/other", main, false, "native: create").expect_err("exists");
    assert_eq!(error.code(), ErrorCode::Exists, "{}", describe(&error));
    assert_eq!(repo.refname_to_id("refs/heads/other").unwrap(), other);
}

/// Stress: libgit2 and Git advance one branch concurrently, each with an expected-old-value update. No update is
/// lost: the chain is exactly as long as the successes of both together.
#[test]
fn concurrent_writers_never_lose_an_update() {
    let sb = Sandbox::new("cas_stress");
    let pair = Pair::new(&sb);
    let dir = pair.native.clone();
    git_ok(&dir, &["branch", "race", "main"]);
    let base = ref_id(&dir, "race").unwrap();
    let native_ok = Arc::new(AtomicUsize::new(0));
    let git_ok_count = Arc::new(AtomicUsize::new(0));
    let retried = Arc::new(AtomicUsize::new(0));
    const EACH: usize = 12;

    let native = {
        let (dir, ok, retried) = (dir.clone(), native_ok.clone(), retried.clone());
        std::thread::spawn(move || {
            let repo = Repository::open(&dir).unwrap();
            let mut done = 0;
            while done < EACH {
                let tip = repo.refname_to_id("refs/heads/race").unwrap();
                let child = native_commit_object(&repo, tip, &format!("native {done} on {tip}"), T0 + 1000);
                match matching(&repo, "refs/heads/race", child, true, tip, "native: advance") {
                    Ok(_) => {
                        done += 1;
                        ok.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) if matches!(e.code(), ErrorCode::Modified | ErrorCode::Locked) => {
                        retried.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) => panic!("native update failed unexpectedly: {}", describe(&e)),
                }
                std::thread::sleep(std::time::Duration::from_millis(230 + (done as u64 * 37) % 90));
            }
        })
    };
    let git = {
        let (dir, ok, retried) = (dir.clone(), git_ok_count.clone(), retried.clone());
        std::thread::spawn(move || {
            let mut done = 0;
            while done < EACH {
                let tip = git_ok(&dir, &["rev-parse", "refs/heads/race"]).trim().to_string();
                let child = git_dated_ok(
                    &dir,
                    T0 + 1001,
                    &["commit-tree", "-p", &tip, "-m", &format!("git {done} on {tip}"), &format!("{tip}^{{tree}}")],
                );
                let child = child.trim().to_string();
                let update = git_try(&dir, &["update-ref", "refs/heads/race", &child, &tip]);
                if update.ok() {
                    done += 1;
                    ok.fetch_add(1, Ordering::SeqCst);
                } else {
                    retried.fetch_add(1, Ordering::SeqCst);
                }
            }
        })
    };
    native.join().unwrap();
    git.join().unwrap();
    let length: usize =
        git_ok(&dir, &["rev-list", "--count", &format!("{base}..refs/heads/race")]).trim().parse().unwrap();
    evidence(
        "locks",
        format!(
            "concurrent writers: native {} + git {} successful updates, {} retries (modified/locked), chain length {length}",
            native_ok.load(Ordering::SeqCst),
            git_ok_count.load(Ordering::SeqCst),
            retried.load(Ordering::SeqCst)
        ),
    );
    assert_eq!(length, 2 * EACH, "an update was lost");
    assert!(lock_files(&dir).is_empty());
    git_accepts(&dir);
}

// ------------------------------------------------------ index: lost update

/// Negative control: a libgit2 `Index` loaded before a competing `git add` and written after it silently removes
/// the competitor's staged file. This is the hazard `index.write()` alone has: it never re-reads under the lock.
#[test]
fn plain_index_write_loses_a_competing_update() {
    let sb = Sandbox::new("index_lost");
    let pair = Pair::new(&sb);
    write(&pair.native, "mine.txt", "m\n");
    write(&pair.native, "theirs.txt", "t\n");
    let repo = Repository::open(&pair.native).unwrap();
    let mut index = repo.index().unwrap(); // our read
    git_ok(&pair.native, &["add", "theirs.txt"]); // the competitor wins between our read and our write
    index.add_path(Path::new("mine.txt")).unwrap();
    index.write().unwrap();
    let logical = raw(&pair.native).logical();
    let lost = !logical.iter().any(|l| l.ends_with("theirs.txt"));
    evidence("locks", format!("stale Index::write after a competing git add: competitor's entry lost = {lost}"));
    assert!(lost, "libgit2 unexpectedly merged the competitor's index change; revisit the protocol");
}

/// The owned-lock protocol: lock first, read under the lock, edit, write, rename. The competitor's earlier change
/// is kept, and a competitor during the lock fails cleanly.
#[test]
fn owned_index_lock_prevents_the_lost_update() {
    let sb = Sandbox::new("index_owned");
    let pair = Pair::new(&sb);
    write(&pair.native, "mine.txt", "m\n");
    write(&pair.native, "theirs.txt", "t\n");
    git_ok(&pair.native, &["add", "theirs.txt"]); // landed before we took the lock: must be kept
    let mut txn = IndexTxn::begin(&pair.native).expect("take the lock");
    let during = git_try(&pair.native, &["add", "theirs.txt"]);
    assert!(
        !during.ok() && during.stderr.contains("index.lock"),
        "Git must fail while the owned lock is held: {}",
        during.text()
    );
    let second = IndexTxn::begin(&pair.native).err().expect("a second owner must fail");
    assert_eq!(second.code(), ErrorCode::Locked);
    txn.stage("mine.txt").unwrap();
    txn.commit().unwrap();
    assert!(lock_files(&pair.native).is_empty(), "residue: {:?}", lock_files(&pair.native));
    let logical = raw(&pair.native).logical();
    assert!(logical.iter().any(|l| l.ends_with("theirs.txt")), "the competitor's entry was lost");
    assert!(logical.iter().any(|l| l.ends_with("mine.txt")));
    // the same result as Git doing both
    write(&pair.git, "theirs.txt", "t\n");
    git_ok(&pair.git, &["add", "theirs.txt"]);
    write(&pair.git, "mine.txt", "m\n");
    git_ok(&pair.git, &["add", "mine.txt"]);
    assert_eq!(raw(&pair.git).logical(), logical);
    git_accepts(&pair.native);
    assert_eq!(index_tree(&pair.native), truth_tree(&pair.native));
    // and the guard releases the lock when the operation is abandoned
    let txn = IndexTxn::begin(&pair.native).unwrap();
    drop(txn);
    assert!(lock_files(&pair.native).is_empty());
    evidence(
        "locks",
        "owned lock: held across read-edit-write-rename, Git blocked meanwhile (stderr names index.lock), no lost update, no residue on abandon",
    );
}

// --------------------------------------------------------- linked worktrees

pub fn add_worktree(dir: &Path, name: &str) -> std::path::PathBuf {
    let wt = dir.parent().unwrap().join(format!("{}-{name}", dir.file_name().unwrap().to_string_lossy()));
    git_ok(dir, &["worktree", "add", "-q", "-b", name, wt.to_str().unwrap(), "main"]);
    wt
}

#[test]
fn linked_worktree_has_its_own_head_and_index_and_shared_refs() {
    let sb = Sandbox::new("worktrees");
    let pair = Pair::new(&sb);
    let wt_git = add_worktree(&pair.git, "feat");
    let wt_native = add_worktree(&pair.native, "feat");
    let admin = git_dir(&pair.native).join("worktrees").join(wt_native.file_name().unwrap());
    assert!(admin.join("HEAD").exists() && admin.join("index").exists());

    // Stage in the linked worktree: only its index changes, and equals Git's result.
    write(&wt_git, "w.txt", "w\n");
    write(&wt_native, "w.txt", "w\n");
    let main_index = std::fs::read(git_dir(&pair.native).join("index")).unwrap();
    git_ok(&wt_git, &["add", "w.txt"]);
    super::index_ops::native_stage(&wt_native, "w.txt").unwrap();
    assert_eq!(main_index, std::fs::read(git_dir(&pair.native).join("index")).unwrap(), "the main index changed");
    let g = super::rawindex::RawIndex::read(
        &git_dir(&pair.git).join("worktrees").join(wt_git.file_name().unwrap()).join("index"),
    )
    .unwrap();
    let n = super::rawindex::RawIndex::read(&admin.join("index")).unwrap();
    assert_eq!(g.logical(), n.logical());
    assert_eq!(status(&wt_git), status(&wt_native));
    git_accepts(&wt_native);

    // Index locks are per worktree: a lock on the linked one does not block the main one, and the reverse.
    let wt_lock = take_lock(&admin.join("index"));
    assert!(super::index_ops::native_stage(&wt_native, "w.txt").is_err_and(|e| e.code() == ErrorCode::Locked));
    write(&pair.native, "m.txt", "m\n");
    super::index_ops::native_stage(&pair.native, "m.txt").unwrap();
    std::fs::remove_file(wt_lock).unwrap();
    let main_lock = take_lock(&git_dir(&pair.native).join("index"));
    write(&wt_native, "w2.txt", "w2\n");
    super::index_ops::native_stage(&wt_native, "w2.txt").unwrap();
    std::fs::remove_file(main_lock).unwrap();

    // Refs are shared: one lock in the common directory blocks updates from both handles.
    let shared = take_lock(&git_dir(&pair.native).join("refs/heads/other"));
    let main_repo = Repository::open(&pair.native).unwrap();
    let wt_repo = Repository::open(&wt_native).unwrap();
    let old = main_repo.refname_to_id("refs/heads/other").unwrap();
    let new = native_commit_object(&main_repo, old, "c", T0 + 700);
    for repo in [&main_repo, &wt_repo] {
        let error = matching(repo, "refs/heads/other", new, true, old, "t").expect_err("locked");
        assert_eq!(error.code(), ErrorCode::Locked);
    }
    std::fs::remove_file(shared).unwrap();
    matching(&wt_repo, "refs/heads/other", new, true, old, "native: via the linked worktree").unwrap();
    assert_eq!(main_repo.refname_to_id("refs/heads/other").unwrap(), new, "refs are shared");

    // HEAD is per worktree: moving the linked one leaves the main one alone.
    let main_head = std::fs::read(git_dir(&pair.native).join("HEAD")).unwrap();
    symbolic_matching(&wt_repo, "HEAD", "refs/heads/other", true, "refs/heads/feat", "native: switch").unwrap();
    assert_eq!(main_head, std::fs::read(git_dir(&pair.native).join("HEAD")).unwrap());
    assert!(std::fs::read_to_string(admin.join("HEAD")).unwrap().contains("refs/heads/other"));
    evidence(
        "worktrees",
        "linked worktree: HEAD and index are per-worktree files under .git/worktrees/<name>, refs and their locks are shared",
    );
}
