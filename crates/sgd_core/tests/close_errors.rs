//! "No space left" that comes first from closing a written file, as on a full network disk (NFS, SMB): whatever the engine
//! and libgit2 write, the operation must not report success over a file that is cut off.
//!
//! This program has a `close` of its own, which the engine, the standard library and libgit2 (linked into it) all use. It
//! counts the files that were written and not flushed (after an `fsync` that succeeded nothing is left to fail), and for
//! the one a test chooses it cuts the file off in the middle, closes it and answers ENOSPC.
//!
//! `every_written_file_is_closed_with_its_error` runs each operation again and again, with the first such file failing,
//! then the second, until all had their turn. The outcome must name the reason every time, except for `UNTOLD`.

#![cfg(target_os = "linux")]

mod common;

use common::{Sandbox, native, run};
use sgd_core::{Cancel, CherryPickOptions, Git, RepositoryLocation};
use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_void};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Files whose error is not told, by a part of the path, and why.
const UNTOLD: &[(&str, &str)] = &[
    ("/logs/", "a line added to a reflog: the reference has moved"),
    ("/ORIG_HEAD.sgd-", "a stash resets as `git reset` does, which goes on with the old ORIG_HEAD"),
    ("/.git/hooks/", TEMPLATE),
    ("/.git/info/exclude", TEMPLATE),
    ("/.git/description", TEMPLATE),
    (".owner", "names a clone that is running, for a later start that clears up after it"),
];

const TEMPLATE: &str =
    "an example from the system's templates: libgit2 goes on with its own, and the cut-off copy is gone";

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn ftruncate(fd: c_int, length: i64) -> c_int;
    fn __errno_location() -> *mut c_int;
}

type OnFd = unsafe extern "C" fn(c_int) -> c_int;

fn real(name: &std::ffi::CStr) -> OnFd {
    const NEXT: *mut c_void = -1isize as *mut c_void;
    // SAFETY: both functions this is asked for take a descriptor and return an int.
    unsafe { std::mem::transmute::<*mut c_void, OnFd>(dlsym(NEXT, name.as_ptr())) }
}

struct Watch {
    below: PathBuf,
    /// Which one fails, counted from 0.
    fails: usize,
    seen: usize,
    flushed: HashSet<(u64, u64)>,
    failed: Option<PathBuf>,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
/// Off: a flushed file fails at its close like any other, as if it had not been flushed.
static FLUSHES_COUNT: AtomicBool = AtomicBool::new(true);
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The path and the metadata of a regular file below the watched folder that is open for writing.
fn written(fd: c_int, below: &Path) -> Option<(PathBuf, std::fs::Metadata)> {
    // SAFETY: F_GETFL (3) only reads the flags; a descriptor that is not open gives -1.
    let flags = unsafe { fcntl(fd, 3) };
    if flags < 0 || flags & 3 == 0 {
        return None;
    }
    let link = PathBuf::from(format!("/proc/self/fd/{fd}"));
    let path = std::fs::read_link(&link).ok().filter(|path| path.starts_with(below))?;
    let metadata = std::fs::metadata(&link).ok().filter(|metadata| metadata.is_file())?;
    Some((path, metadata))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fsync(fd: c_int) -> c_int {
    if let Some(watch) = WATCH.lock().unwrap_or_else(PoisonError::into_inner).as_mut()
        && FLUSHES_COUNT.load(Ordering::Relaxed)
        && let Some((_, metadata)) = written(fd, &watch.below)
    {
        watch.flushed.insert((metadata.dev(), metadata.ino()));
    }
    // SAFETY: the system's own function, with the caller's descriptor.
    unsafe { real(c"fsync")(fd) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn close(fd: c_int) -> c_int {
    let mut fails = false;
    if let Ok(mut watch) = WATCH.try_lock()
        && let Some(watch) = watch.as_mut()
        && let Some((path, metadata)) = written(fd, &watch.below)
        // (an empty file loses nothing)
        && metadata.len() > 0
        && !watch.flushed.contains(&(metadata.dev(), metadata.ino()))
    {
        fails = watch.seen == watch.fails;
        watch.seen += 1;
        if fails {
            // SAFETY: the descriptor is open for writing.
            unsafe { ftruncate(fd, metadata.len() as i64 / 2) };
            watch.failed = Some(path);
        }
    }
    // SAFETY: the system's own function, with the caller's descriptor; errno is this thread's.
    unsafe {
        let closed = real(c"close")(fd);
        if fails {
            *__errno_location() = 28;
            return -1;
        }
        closed
    }
}

/// Runs `operation` with the `fails`-th written file below `below` failing at its close; the file, when there was one.
fn with_failing<T>(below: &Path, fails: usize, operation: impl FnOnce() -> T) -> (T, Option<PathBuf>) {
    let below = below.canonicalize().unwrap();
    let watch = Watch { below, fails, seen: 0, flushed: HashSet::new(), failed: None };
    *WATCH.lock().unwrap() = Some(watch);
    let result = operation();
    let watch = WATCH.lock().unwrap().take().unwrap();
    (result, watch.failed)
}

fn engine() -> Git {
    native([])
}

fn open(git: &Git, checkout: &Path) -> RepositoryLocation {
    git.open(checkout).unwrap()
}

/// What an operation answered, with everything it says.
fn said<T: std::fmt::Debug>(result: anyhow::Result<T>) -> String {
    match result {
        Ok(value) => format!("ok: {value:?}"),
        Err(error) => format!("error: {error:?}"),
    }
}

/// `main` with a few files and commits, `side` that merges cleanly, `clash` that does not, `other` with a changed file,
/// and a remote with a commit more.
fn repository(sandbox: &Sandbox) -> PathBuf {
    let checkout = sandbox.init("work");
    sandbox.write(&checkout, "a.txt", "one\n");
    sandbox.write(&checkout, "folder/b.txt", "two\n");
    sandbox.commit(&checkout, "first");
    for (branch, file, text) in
        [("side", "side.txt", "side\n"), ("clash", "a.txt", "clash\n"), ("other", "folder/b.txt", "other two\n")]
    {
        run(&checkout, &["switch", "--quiet", "--create", branch, "main"]);
        sandbox.write(&checkout, file, text);
        sandbox.commit(&checkout, branch);
    }
    run(&checkout, &["switch", "--quiet", "main"]);
    sandbox.write(&checkout, "a.txt", "one and more\n");
    sandbox.commit(&checkout, "second");
    let remote = sandbox.path(&["remote.git"]).to_string_lossy().into_owned();
    run(&sandbox.root, &["clone", "--quiet", "--bare", &checkout.to_string_lossy(), &remote]);
    run(&checkout, &["remote", "add", "origin", &remote]);
    run(&checkout, &["fetch", "--quiet"]);
    run(&checkout, &["branch", "--quiet", "--set-upstream-to=origin/main"]);
    let push = sandbox.path(&["push"]);
    run(&sandbox.root, &["clone", "--quiet", &remote, &push.to_string_lossy()]);
    sandbox.write(&push, "pushed.txt", "pushed\n");
    run(&push, &["add", "-A"]);
    run(&push, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "pushed"]);
    run(&push, &["push", "--quiet"]);
    checkout
}

type Operation = (&'static str, fn(&Sandbox, &Path), fn(&Git, &Sandbox, &Path) -> String);

fn nothing(_: &Sandbox, _: &Path) {}

fn change(sandbox: &Sandbox, checkout: &Path) {
    sandbox.write(checkout, "folder/b.txt", "changed two\n");
    sandbox.write(checkout, "new.txt", "new\n");
}

fn staged(sandbox: &Sandbox, checkout: &Path) {
    change(sandbox, checkout);
    run(checkout, &["add", "-A"]);
}

fn stashed(sandbox: &Sandbox, checkout: &Path) {
    change(sandbox, checkout);
    run(checkout, &["stash", "push", "--quiet", "--include-untracked"]);
}

fn with_worktree(sandbox: &Sandbox, checkout: &Path) {
    run(checkout, &["worktree", "add", "--quiet", &sandbox.path(&["linked"]).to_string_lossy(), "side"]);
}

fn merge(git: &Git, checkout: &Path, source: &str) -> String {
    let head = run(checkout, &["rev-parse", "main"]).trim().to_string();
    said(git.merge_branch(&open(git, checkout), "main", &head, source, None, &Cancel::new()))
}

fn pick(git: &Git, checkout: &Path, source: &str) -> String {
    let id = run(checkout, &["rev-parse", source]).trim().to_string();
    said(git.cherry_pick(&open(git, checkout), &[id], &CherryPickOptions::default(), None, &Cancel::new()))
}

const OPERATIONS: &[Operation] = &[
    ("stage", change, |git, _, checkout| {
        let location = open(git, checkout);
        let changes = git.status(&location).unwrap().changes.to_vec();
        said(git.stage(&location, &changes))
    }),
    ("commit", staged, |git, _, checkout| said(git.commit(&open(git, checkout), "third", None, None, &Cancel::new()))),
    ("switch", nothing, |git, _, checkout| {
        said(git.switch_noticing(&open(git, checkout), "other", None, &Cancel::new()))
    }),
    ("create a branch", nothing, |git, _, checkout| said(git.create_branch(&open(git, checkout), "made"))),
    ("merge", nothing, |git, _, checkout| merge(git, checkout, "side")),
    ("merge with a conflict", nothing, |git, _, checkout| merge(git, checkout, "clash")),
    ("cherry-pick", nothing, |git, _, checkout| pick(git, checkout, "side")),
    ("cherry-pick with a conflict", nothing, |git, _, checkout| pick(git, checkout, "clash")),
    ("stash", change, |git, _, checkout| said(git.stash(&open(git, checkout), Some("kept"), true, &Cancel::new()))),
    ("apply a stash", stashed, |git, _, checkout| {
        let location = open(git, checkout);
        let stash = git.stashes(&location).unwrap()[0].clone();
        said(git.apply_stash(&location, &stash, true, &Cancel::new()))
    }),
    ("add a worktree", nothing, |git, sandbox, checkout| {
        let folder = sandbox.path(&["linked"]);
        said(git.add_worktree(&open(git, checkout), &folder, "made", Some("main"), None, &Cancel::new()))
    }),
    ("lock a worktree", with_worktree, |git, _, checkout| {
        let location = open(git, checkout);
        said(git.lock_worktree(&location, &git.worktrees(&location).unwrap()[1], Some("a reason")))
    }),
    ("move a worktree", with_worktree, |git, sandbox, checkout| {
        let location = open(git, checkout);
        let moved = sandbox.path(&["moved"]);
        said(git.move_worktree(&location, &git.worktrees(&location).unwrap()[1], &moved))
    }),
    ("fetch", nothing, |git, _, checkout| said(git.fetch(&open(git, checkout), &Cancel::new(), None))),
    ("pull", nothing, |git, _, checkout| said(git.pull(&open(git, checkout), None))),
    ("clone", nothing, |git, sandbox, _| {
        let remote = sandbox.path(&["remote.git"]).to_string_lossy().into_owned();
        said(git.clone_repository(&remote, &sandbox.path(&["cloned"]), &Cancel::new(), None))
    }),
];

#[test]
fn every_written_file_is_closed_with_its_error() {
    let _turn = turn();
    let only = std::env::var("CLOSE_ERRORS_ONLY").ok();
    let mut silent = Vec::new();
    for (name, prepare, operation) in OPERATIONS.iter().filter(|it| only.as_deref().is_none_or(|only| only == it.0)) {
        for fails in 0.. {
            let sandbox = Sandbox::new("close-errors");
            let checkout = repository(&sandbox);
            prepare(&sandbox, &checkout);
            let git = engine();
            let (answer, failed) = with_failing(&sandbox.root, fails, || operation(&git, &sandbox, &checkout));
            let Some(failed) = failed else {
                println!("{name}: {fails} written files; without a failure: {}", answer.lines().next().unwrap_or(""));
                assert!(fails > 0, "{name} wrote nothing: {answer}");
                break;
            };
            let path = failed.strip_prefix(sandbox.root.canonicalize().unwrap()).unwrap().display().to_string();
            let told = answer.contains("No space left");
            println!("{name}, {path}: {}", answer.lines().next().unwrap_or(""));
            // libgit2 writes an object a second time, by another way, when the first did not work. Then it must be whole.
            if !told && path.contains("/objects/tmp_object") {
                run(&checkout, &["fsck", "--strict"]);
                continue;
            }
            if !told && !UNTOLD.iter().any(|(part, _)| path.contains(part)) {
                silent.push(format!("{name}, {path}: {answer}"));
            }
        }
    }
    assert!(silent.is_empty(), "a file was cut off and nobody was told:\n{}", silent.join("\n"));
}

/// The file that was cut off is taken back, and the index must not take it for the one the branch has: not at once, and not
/// after a status that refreshed the index. The next try goes through.
#[test]
fn a_file_cut_off_at_its_close_is_taken_back() {
    let _turn = turn();
    let sandbox = Sandbox::new("close-errors-status");
    let checkout = repository(&sandbox);
    let git = engine();
    let mut found = false;
    for fails in 0.. {
        run(&checkout, &["reset", "--quiet", "--hard", "main"]);
        run(&checkout, &["switch", "--quiet", "main"]);
        let (answer, failed) = with_failing(&checkout, fails, || {
            said(git.switch_noticing(&open(&git, &checkout), "other", None, &Cancel::new()))
        });
        let Some(failed) = failed else {
            println!("nothing failed at {fails}: {answer}");
            break;
        };
        if !failed.ends_with("folder/b.txt") {
            continue;
        }
        found = true;
        assert!(answer.starts_with("error") && answer.contains("No space left"), "{answer}");
        assert!(!failed.exists(), "a file cut off in the middle is left: {answer}");
        for _ in 0..2 {
            assert!(run(&checkout, &["status", "--porcelain"]).contains("folder/b.txt"), "{answer}");
        }
        let again = said(git.switch_noticing(&open(&git, &checkout), "other", None, &Cancel::new()));
        assert!(again.starts_with("ok"), "{again}");
        assert_eq!(run(&checkout, &["status", "--porcelain"]), "");
    }
    assert!(found, "the switch wrote folder/b.txt");
}

/// The list of the commits a shallow history begins at. A clone that cannot write it fails, and leaves nothing. (The list
/// is flushed as packs are, and then the flush tells. Where nothing is flushed its close is the only one to tell.)
#[test]
fn a_clone_that_cannot_write_where_its_history_begins_fails() {
    let _turn = turn();
    let sandbox = Sandbox::new("close-errors-shallow");
    repository(&sandbox);
    let url = format!("file://{}", sandbox.path(&["remote.git"]).display());
    let push = sandbox.path(&["push"]);
    let commit = ["commit", "--quiet", "--allow-empty", "-m", "x"];
    run(&push, &[&["-c", "user.name=T", "-c", "user.email=t@example.com"], &commit[..]].concat());
    run(&push, &["push", "--quiet"]);
    let source = sandbox.path(&["shallow.git"]).to_string_lossy().into_owned();
    run(&sandbox.root, &["clone", "--quiet", "--bare", "--depth=1", &url, &source]);
    let git = engine();
    FLUSHES_COUNT.store(false, Ordering::Relaxed);
    let mut found = false;
    for fails in 0.. {
        let target = sandbox.path(&[&format!("cloned{fails}")]);
        let (answer, failed) =
            with_failing(&sandbox.root, fails, || said(git.clone_repository(&source, &target, &Cancel::new(), None)));
        let Some(failed) = failed else { break };
        if failed.ends_with(".git/shallow.lock") {
            found = true;
            assert!(answer.starts_with("error") && answer.contains("No space left"), "{answer}");
            assert!(!target.exists(), "the clone's folder is left");
        }
    }
    FLUSHES_COUNT.store(true, Ordering::Relaxed);
    assert!(found, "the clone wrote .git/shallow");
}

/// libgit2 copies the objects of a local clone. When it may link (`Local`) and cannot, as between two file systems, it
/// copies, and tries once more after an error; that try keeps every file that is there, so one that is cut off must be gone.
#[test]
fn a_local_clone_with_an_object_that_is_cut_off_fails_or_copies_it_again() {
    let _turn = turn();
    let sandbox = Sandbox::new("close-errors-local");
    repository(&sandbox);
    let device = |path: &Path| std::fs::metadata(path).map(|metadata| metadata.dev()).ok();
    let elsewhere = ["/dev/shm", "/tmp", "/var/tmp"]
        .map(Path::new)
        .into_iter()
        .find(|folder| device(folder).is_some_and(|other| Some(other) != device(&sandbox.root)))
        .expect("a second file system");
    let source = elsewhere.join(format!("sgd-close-errors-{}.git", std::process::id()));
    let remote = sandbox.path(&["remote.git"]).to_string_lossy().into_owned();
    run(&sandbox.root, &["clone", "--quiet", "--bare", "--no-local", &remote, &source.to_string_lossy()]);
    let (mut refused, mut again) = (0, 0);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for (name, local) in [("copied", git2::build::CloneLocal::NoLinks), ("linked", git2::build::CloneLocal::Local)]
        {
            for fails in 0.. {
                let target = sandbox.path(&[&format!("{name}{fails}")]);
                let (result, failed) = with_failing(&sandbox.root, fails, || {
                    let mut builder = git2::build::RepoBuilder::new();
                    builder.bare(true).clone_local(local).clone(&source.to_string_lossy(), &target).map(drop)
                });
                let Some(failed) = failed else { break };
                if !failed.to_string_lossy().contains("/objects/") {
                    continue;
                }
                match result {
                    Err(error) => {
                        assert!(error.message().contains("No space left"), "{name}: {error}");
                        assert!(!target.exists(), "{name}: the clone's folder is left");
                        refused += 1;
                    }
                    // (the second try made it whole)
                    Ok(()) => {
                        run(&target, &["fsck", "--strict"]);
                        again += 1;
                    }
                }
            }
        }
    }));
    let _ = std::fs::remove_dir_all(&source);
    outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    println!("refused {refused}, copied again {again}");
    assert!(refused > 0 && again > 0, "both ways were taken: {refused}, {again}");
}
