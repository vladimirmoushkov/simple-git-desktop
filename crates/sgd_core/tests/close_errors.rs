//! "No space left" that comes first from closing a written file, as on a full network disk (NFS, SMB): whatever the engine
//! and libgit2 write, the operation must not report success over a file that is cut off.
//!
//! This program has a `close` of its own, which the engine, the standard library and libgit2 (linked into it) all use. It
//! counts the files that were written and not flushed (after an `fsync` that succeeded nothing is left to fail), and for
//! the one a test chooses it cuts the file off in the middle, closes it and answers ENOSPC.
//!
//! `every_written_file_is_closed_with_its_error` runs each write of the engine again and again, with the first such file
//! failing, then the second, until all had their turn. The outcome must name the reason every time, except for `UNTOLD`, and
//! what a person had is there, before and after the next try.
//!
//! No file is closed twice, whatever failed: by then the number can be that of a file which another thread has opened.

#![cfg(target_os = "linux")]

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/stands.rs"]
mod stands;
#[path = "common/writes.rs"]
mod writes;

use common::{Sandbox, native, run};
use sgd_core::{Cancel, CherryPickOptions, DiscardList, Git, Keep, RepositoryLocation};
use stands::Looks;
use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_void};
use std::mem::ManuallyDrop;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
/// How often a descriptor was closed that was not open.
static CLOSED_AGAIN: AtomicUsize = AtomicUsize::new(0);
/// The flushes of written files, and which of them fails, counted from 0.
static FLUSHES: AtomicUsize = AtomicUsize::new(0);
static FLUSH_THAT_FAILS: AtomicUsize = AtomicUsize::new(usize::MAX);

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
        if FLUSHES.fetch_add(1, Ordering::Relaxed) == FLUSH_THAT_FAILS.load(Ordering::Relaxed) {
            // SAFETY: errno is this thread's. (5: EIO)
            unsafe { *__errno_location() = 5 };
            return -1;
        }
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
        // (9: EBADF; -1 is no file)
        if closed < 0 && fd >= 0 && *__errno_location() == 9 {
            CLOSED_AGAIN.fetch_add(1, Ordering::Relaxed);
        }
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
    let again = CLOSED_AGAIN.swap(0, Ordering::Relaxed);
    assert_eq!(again, 0, "closed twice after {:?} failed", watch.failed);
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

/// The write, which file fails (none: past the last one), and the folder it happens in.
const TASK: &str = "SGD_CLOSE_TASK";
/// In the place of the number: only the scene is made.
const BEFORE: &str = "before";

/// Where a write happens, and the checkouts there are or can come to be.
struct Place {
    root: PathBuf,
    checkouts: Vec<PathBuf>,
}

/// Every write of the engine with the scene it works in (`common/writes.rs`), except those that are the same one by another
/// name.
fn table() -> Vec<writes::Row> {
    let mut rows = writes::writes();
    let is_same = |name: &str| {
        let ends = ["_noticing", "_with_progress", "_cancellable", "_agreed", "_as_seen", "_with", "_with_cancel"];
        ends.iter().any(|end| name.ends_with(end)) || name.ends_with("_with_placement")
    };
    // (the two of the speed-up are Git's alone, and the checks before a switch write nothing)
    let not_here = ["apply_speed_up", "remove_speed_up", "bring_large_files_for_switch", "check_switch_before_stash"];
    // (a push that arrived ends well, and what it could not note here is told by these only)
    let telling = ["push_noticing", "rewrite_remote_noticing"];
    let is_silent = |name: &str| telling.iter().any(|telling| telling.strip_suffix("_noticing") == Some(name));
    rows.retain(|row| {
        telling.contains(&row.name) || !is_same(row.name) && !is_silent(row.name) && !not_here.contains(&row.name)
    });
    rows
}

impl Place {
    fn of(name: &str, root: &Path) -> Place {
        let names: &[&str] = match OPERATIONS.iter().any(|it| it.0 == name) {
            true => &["work", "linked", "moved", "cloned"],
            false => &["repo", "side", "stopped", "added", "moved"],
        };
        Place { root: root.to_path_buf(), checkouts: names.iter().map(|name| root.join(name)).collect() }
    }

    fn make(name: &str, sandbox: &Sandbox) -> Place {
        match OPERATIONS.iter().find(|it| it.0 == name) {
            Some((_, prepare, _)) => prepare(sandbox, &repository(sandbox)),
            None => unreachable!("the scene of the table makes its own folder"),
        }
        Place::of(name, &sandbox.root)
    }

    /// `name` once, by an engine that has done nothing yet.
    fn call(&self, name: &str) -> String {
        let git = native(writes::dated());
        let Some((_, _, operation)) = OPERATIONS.iter().find(|it| it.0 == name) else {
            let scene = ManuallyDrop::new(writes::Scene::there(formats::Kind::FilesSha1, &self.root));
            let row = table().into_iter().find(|row| row.name == name).unwrap();
            return said((row.call)(&git, &scene));
        };
        let sandbox = ManuallyDrop::new(Sandbox { root: self.root.clone() });
        operation(&git, &sandbox, &self.checkouts[0])
    }

    fn look(&self) -> Looks {
        Looks::at(&self.root, &self.checkouts)
    }
}

/// The other process: one write with one file failing, how things are then, the same write again, and how they are at the end.
#[test]
fn does_one_write_with_a_failing_file() {
    let Ok(task) = std::env::var(TASK) else { return };
    let parts: Vec<&str> = task.split('\n').collect();
    let (name, fails) = (parts[0], parts[1].parse().unwrap_or(usize::MAX));
    if parts[1] == BEFORE {
        let scene = ManuallyDrop::new(writes::Scene::there(formats::Kind::FilesSha1, Path::new(parts[2])));
        return (table().into_iter().find(|row| row.name == name).unwrap().before)(&scene);
    }
    let place = Place::of(name, Path::new(parts[2]));
    common::git_executable();
    let (answer, failed) = with_failing(&place.root, fails, || place.call(name));
    let line = |text: String| text.replace('\n', " / ");
    println!("ANSWER|{}", line(answer.clone()));
    place.look().print("FIRST");
    let Some(failed) = failed else { return };
    println!("FILE|{}", failed.strip_prefix(place.root.canonicalize().unwrap()).unwrap().display());
    if answer.starts_with("error") {
        println!("AGAIN|{}", line(place.call(name)));
        place.look().print("SECOND");
    }
}

/// One line for each file that `name` writes; each begins with `!` where something is wrong.
fn with_each_file_failing(name: &str) -> Vec<String> {
    let (sandbox, place);
    if OPERATIONS.iter().any(|it| it.0 == name) {
        sandbox = Sandbox::new("close-errors");
        place = Place::make(name, &sandbox);
    } else {
        let scene = writes::Scene::new(formats::Kind::FilesSha1, "closed");
        // (in a process of its own, whose end is what the note of an interrupted merge is about)
        let task = format!("{name}\n{BEFORE}\n{}", scene.fixture.sandbox.root.display());
        let output = stands::in_a_process("does_one_write_with_a_failing_file", TASK, &task);
        assert!(output.status.success(), "{name}: {output:?}");
        place = Place::of(name, &scene.fixture.sandbox.root);
        sandbox = scene.fixture.sandbox;
    }
    let kept = Sandbox::new("kept");
    let kept = kept.path(&["scene"]);
    stands::copy(&sandbox.root, &kept);
    let run = |fails: &str| {
        let task = format!("{name}\n{fails}\n{}", place.root.display());
        let output = stands::in_a_process("does_one_write_with_a_failing_file", TASK, &task);
        let answer = stands::lines_of(&output, "ANSWER|").pop();
        (answer.unwrap_or_else(|| panic!("{name}, {fails}: no answer: {output:?}")), output)
    };
    let before = place.look();
    let (whole, output) = run("none");
    let after = Looks::read(&output, "FIRST");
    if !whole.starts_with("ok") && !name.ends_with("with a conflict") {
        return vec![format!("! {name}: the write itself: {whole}")];
    }
    let mut report = Vec::new();
    for fails in 0.. {
        stands::copy(&kept, &place.root);
        let (answer, output) = run(&fails.to_string());
        let Some(file) = stands::lines_of(&output, "FILE|").pop() else {
            report.push(format!("  {name}: {fails} written files"));
            break;
        };
        let first = Looks::read(&output, "FIRST");
        let is_told = answer.contains("No space left");
        // libgit2 writes an object a second time, by another way, when the first did not work. Then it must be whole.
        let is_untold = UNTOLD.iter().any(|(part, _)| file.contains(part));
        let is_no_matter = file.contains("/objects/tmp_object") || is_untold;
        let mut wrong = first.is_wrong(&before, &after);
        let mut end = String::new();
        if let Some(again) = stands::lines_of(&output, "AGAIN|").pop() {
            let second = Looks::read(&output, "SECOND");
            wrong.extend(second.is_wrong(&before, &after));
            let stands = second.is(&before, &after);
            // (not by the words: a discard with its Undo ends as it began)
            let is_after = second.stands == after.stands || has_one_copy_more(name, &second.stands, &after.stands);
            let is_done = is_after && (again.starts_with("ok") || name.ends_with("with a conflict"));
            if !is_done && !NEXT_TRY.iter().any(|(write, words)| *write == name && again.contains(words)) {
                wrong.push("the next try does not end it".to_string());
            }
            end = format!(" | again: {} | {stands}", again.chars().take(300).collect::<String>());
        } else if first.stands != after.stands && !is_untold {
            wrong.push("reported as done, and is not".to_string());
        }
        if !is_told && !is_no_matter {
            wrong.push("nobody was told".to_string());
        }
        let mark = if wrong.is_empty() { " " } else { "!" };
        let answer: String = answer.chars().take(300).collect();
        report.push(format!("{mark} {name} | {file} | {answer} | {}{end} | {wrong:?}", first.is(&before, &after)));
    }
    report
}

/// What the next try says where it does not do the rest by itself: the first one told what is done already and how it goes on.
const NEXT_TRY: &[(&str, &str)] = &[
    ("merge", "Git has an operation in progress"),
    ("merge_branch", "Git has an operation in progress"),
    ("cherry-pick", "Cherry-pick in progress. Finish it first."),
    ("cherry-pick with a conflict", "Cherry-pick in progress. Finish it first."),
    ("cherry_pick", "Cherry-pick in progress. Finish it first."),
    // (each file of the stash is in the stash that was made)
    ("stash", "already holds everything that is left in the working folder"),
    // (the files are there, and the stash stays)
    ("apply a stash", "already exists, no checkout"),
    ("clone", "The destination is no longer empty"),
    // (as with Git, whose lock with a cut-off reason stays)
    ("lock a worktree", "is already locked"),
    ("lock_worktree", "is already locked"),
    // (the file is chosen as the list had it before. How it goes on with the list as it is then:
    // `a_stopped_discard_names_the_step_that_ends_it`)
    ("discard", "src/code.txt changed since it was read; nothing was changed"),
    // (begins with the discard)
    ("undo_discard", "src/code.txt changed since it was read; nothing was changed"),
];

/// The write whose copy stays in the stash list when it stopped halfway: the next try makes one of its own, and an Undo takes
/// only its own away.
const LEAVES_A_COPY: (&str, &str) = ("undo_discard", "On main: Discarded: src/code.txt ");

/// `second` is `after` with that copy as one stash more, and with nothing else.
fn has_one_copy_more(name: &str, second: &str, after: &str) -> bool {
    // (a stash more changes the number of the others, and what `refs/stash` is)
    fn bare(stands: &str) -> Vec<&str> {
        let lines = stands.lines().filter(|line| !line.starts_with("refs/stash "));
        lines
            .map(|line| line.strip_prefix("stash@{").and_then(|line| line.split_once("} ")).map_or(line, |it| it.1))
            .collect()
    }
    let (mut second, after) = (bare(second), bare(after));
    let copy = second.iter().position(|line| line.starts_with(LEAVES_A_COPY.1));
    copy.map(|at| second.remove(at)).is_some() && name == LEAVES_A_COPY.0 && second == after
}

/// Whichever file it is: the reason is told, the repository is whole, nothing that a person had is gone, no lock and no
/// half-written file stays, and the same write once more does it all.
#[test]
fn every_written_file_is_closed_with_its_error() {
    if std::env::var(TASK).is_ok() {
        return;
    }
    let only = std::env::var("CLOSE_ERRORS_ONLY").ok();
    // (the first scene of the process, before there are threads: it sets the environment)
    drop(writes::Scene::new(formats::Kind::FilesSha1, "first"));
    let mut names: Vec<&str> = OPERATIONS.iter().map(|it| it.0).collect();
    names.extend(table().iter().map(|row| row.name));
    names.retain(|name| only.as_ref().is_none_or(|only| only.split(',').any(|only| only == *name)));
    assert!(!names.is_empty());
    let next = AtomicUsize::new(0);
    let report = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let lines = with_each_file_failing(name);
                    lines.iter().for_each(|line| println!("CLOSE{line}"));
                    report.lock().unwrap().extend(lines);
                }
            });
        }
    });
    let report = report.into_inner().unwrap();
    let wrong: Vec<&String> = report.iter().filter(|line| line.starts_with('!')).collect();
    assert!(wrong.is_empty(), "{} of {}:\n{wrong:#?}", wrong.len(), report.len());
    assert!(only.is_some() || report.len() > names.len() * 3, "{} files", report.len());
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

/// A file that cannot be flushed is closed all the same. (On Windows one that stays open cannot be deleted either.)
#[test]
fn a_file_whose_flush_fails_is_closed() {
    let _turn = turn();
    let sandbox = Sandbox::new("close-errors-flush");
    let checkout = repository(&sandbox);
    run(&checkout, &["config", "core.fsync", "all"]);
    // (a clone of a path copies the files, and this one receives a pack)
    let source = format!("file://{}", sandbox.path(&["remote.git"]).display());
    let below = sandbox.root.canonicalize().unwrap();
    let git = engine();
    for name in ["clone", "commit"] {
        let (mut failed, mut refused) = (0, 0);
        for fails in 0.. {
            FLUSHES.store(0, Ordering::Relaxed);
            FLUSH_THAT_FAILS.store(fails, Ordering::Relaxed);
            let (answer, _) = with_failing(&sandbox.root, usize::MAX, || match name {
                "clone" => {
                    let target = sandbox.path(&[&format!("cloned{fails}")]);
                    said(git.clone_repository(&source, &target, &Cancel::new(), None))
                }
                _ => {
                    sandbox.write(&checkout, "a.txt", &format!("{fails}\n"));
                    let here = open(&git, &checkout);
                    let changes = git.status(&here).unwrap().changes;
                    said(
                        git.stage(&here, &changes)
                            .and_then(|()| git.commit(&here, "more", None, None, &Cancel::new()).map(drop)),
                    )
                }
            });
            FLUSH_THAT_FAILS.store(usize::MAX, Ordering::Relaxed);
            let left: Vec<PathBuf> = std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter_map(|entry| entry.file_name().to_string_lossy().parse().ok())
                .filter_map(|fd| written(fd, &below).map(|(path, _)| path))
                .collect();
            assert!(left.is_empty(), "{name}, flush {fails}: still open: {left:?}: {answer}");
            if FLUSHES.load(Ordering::Relaxed) <= fails {
                assert!(answer.starts_with("ok"), "{name}: {answer}");
                break;
            }
            failed += 1;
            refused += usize::from(answer.starts_with("error"));
        }
        println!("{name}: {failed} flushes, refused {refused}");
        assert!(refused > 0, "{name}: {failed}");
    }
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

/// Discards those of the `chosen` files that `list` still shows, with the list as it is now; `None` where it shows none.
fn discard_shown(
    git: &Git,
    checkout: &Path,
    list: DiscardList,
    chosen: &[&str],
) -> anyhow::Result<Option<sgd_core::Discarded>> {
    let place = open(git, checkout);
    let mut rows = git.status(&place)?.changes.to_vec();
    rows.retain(|row| {
        let code = if list == DiscardList::Staged { row.index_code } else { row.worktree_code };
        code != '.' && chosen.contains(&row.path.as_str())
    });
    if rows.is_empty() {
        return Ok(None);
    }
    let seen = git.discard_preview(&place, &rows, list)?;
    git.discard(&place, &seen, &Keep::AsStash("Discarded".to_string()), None, &Cancel::new()).map(Some)
}

const NEXT_STEP: &str = "Fix that, then discard again those of the chosen files that the list still shows.";

/// A discard and its Undo that the full disk stopped halfway, from both lists, with a file that is staged and changed again:
/// the copy has all of it, and the step that the answer names is the one that leads to the end.
#[test]
fn a_stopped_discard_names_the_step_that_ends_it() {
    const HEAD: &str = "one and more\n";
    const STAGED: &str = "staged for the next commit\n";
    const LAST: &str = "what the person wrote last\n";
    let _turn = turn();
    let sandbox = Sandbox::new("close-errors-discard");
    let checkout = repository(&sandbox);
    sandbox.write(&checkout, "a.txt", STAGED);
    run(&checkout, &["add", "a.txt"]);
    sandbox.write(&checkout, "a.txt", LAST);
    let kept = Sandbox::new("close-errors-discard-kept");
    let kept = kept.path(&["scene"]);
    stands::copy(&sandbox.root, &kept);
    let git = engine();
    let place = open(&git, &checkout);
    let on_disk = || std::fs::read_to_string(checkout.join("a.txt")).unwrap_or_else(|_| "gone".to_string());
    let content = |name: &str| run(&checkout, &["cat-file", "blob", name]);
    let discard = |list| discard_shown(&git, &checkout, list, &["a.txt"]);
    for (list, wanted) in [(DiscardList::Unstaged, STAGED), (DiscardList::Staged, HEAD)] {
        for is_undo in [false, true] {
            let mut halfway = Vec::new();
            for fails in 0.. {
                stands::copy(&kept, &sandbox.root);
                let done = is_undo.then(|| discard(list).unwrap().unwrap());
                let act = || match &done {
                    Some(done) => said(git.undo_discard(&place, done, None, &Cancel::new())),
                    None => said(discard(list)),
                };
                let (answer, failed) = with_failing(&checkout, fails, act);
                let Some(failed) = failed else { break };
                let what = format!("{list:?}, Undo {is_undo}, {}: {answer}", failed.display());
                if !answer.contains("stopped halfway") {
                    if answer.starts_with("error") {
                        assert_eq!(on_disk(), if is_undo { wanted } else { LAST }, "{what}");
                        assert!(act().starts_with("ok"), "{what}");
                    }
                    assert_eq!(on_disk(), if is_undo { LAST } else { wanted }, "{what}");
                    continue;
                }
                let copy = git.stashes(&place).unwrap()[0].clone();
                assert_eq!(content(&format!("{}:a.txt", copy.id)), LAST, "{what}");
                assert!(answer.contains("The copy is in the stash list"), "{what}");
                assert_eq!(answer.contains(NEXT_STEP), !is_undo, "{what}");
                if is_undo {
                    assert!(answer.contains("from where you can apply it."), "{what}");
                } else {
                    let again = said(discard(list));
                    assert!(again.starts_with("ok"), "{what}\n{again}");
                    assert_eq!((on_disk().as_str(), content(":a.txt").as_str()), (wanted, wanted), "{what}");
                }
                // (a second copy can be above it by now)
                let copy = git.stashes(&place).unwrap().into_iter().find(|entry| entry.id == copy.id).unwrap();
                let applied = said(git.apply_stash(&place, &copy, true, &Cancel::new()));
                assert!(applied.starts_with("ok") && applied.contains("conflicts: []"), "{what}\n{applied}");
                assert_eq!((on_disk().as_str(), content(":a.txt").as_str()), (LAST, STAGED), "{what}\n{applied}");
                halfway.push(failed.file_name().unwrap().to_string_lossy().into_owned());
            }
            let is_index = |name: &String| name.starts_with("index.");
            assert!(halfway.iter().any(|name| name == "a.txt") && halfway.iter().any(is_index), "{halfway:?}");
        }
    }
}

/// Three of ten changed files are discarded, and the disk is full at the first, the second or the third: the named step, with
/// the chosen ones that are still shown, leads to the end, and the other seven are as they were.
#[test]
fn the_named_step_leaves_the_files_that_were_not_chosen() {
    const CHOSEN: [&str; 3] = ["f1.txt", "f4.txt", "f8.txt"];
    let _turn = turn();
    let sandbox = Sandbox::new("close-errors-chosen");
    let checkout = repository(&sandbox);
    let names: Vec<String> = (0..10).map(|at| format!("f{at}.txt")).collect();
    let write = |names: &[String], state: &str| {
        for name in names {
            sandbox.write(&checkout, name, &format!("{name} as {state}\n"));
        }
    };
    write(&names, "committed");
    sandbox.commit(&checkout, "ten files");
    write(&names[6..8], "staged");
    run(&checkout, &["add", "-A"]);
    write(&names, "changed");
    let kept = Sandbox::new("close-errors-chosen-kept");
    let kept = kept.path(&["scene"]);
    stands::copy(&sandbox.root, &kept);
    let git = engine();
    let is_chosen = |name: &str| CHOSEN.contains(&name);
    // (their bytes, and what is staged of them)
    let others = || -> Vec<(Vec<u8>, String)> {
        let others = names.iter().filter(|name| !is_chosen(name));
        others
            .map(|name| (std::fs::read(checkout.join(name)).unwrap(), run(&checkout, &["ls-files", "--stage", name])))
            .collect()
    };
    let shown = || {
        let rows = git.status(&open(&git, &checkout)).unwrap().changes.to_vec();
        rows.iter().filter(|row| is_chosen(&row.path)).count()
    };
    let before = others();
    assert_eq!(before.len(), 7);
    let mut left = Vec::new();
    for fails in 0.. {
        stands::copy(&kept, &sandbox.root);
        let discard = || said(discard_shown(&git, &checkout, DiscardList::Unstaged, &CHOSEN));
        let (answer, failed) = with_failing(&checkout, fails, discard);
        let Some(failed) = failed else { break };
        if !failed.file_name().is_some_and(|name| is_chosen(&name.to_string_lossy())) {
            continue;
        }
        let what = format!("{}: {answer}", failed.display());
        assert!(answer.contains("stopped halfway") && answer.contains(NEXT_STEP), "{what}");
        assert!(others() == before, "{what}");
        left.push(shown());
        let copy = git.stashes(&open(&git, &checkout)).unwrap()[0].id.clone();
        for name in CHOSEN {
            assert_eq!(run(&checkout, &["show", &format!("{copy}:{name}")]), format!("{name} as changed\n"), "{what}");
        }
        let again = discard();
        assert!(again.starts_with("ok"), "{what}\n{again}");
        assert_eq!(shown(), 0, "{what}\n{again}");
        for name in CHOSEN {
            let now = std::fs::read_to_string(checkout.join(name)).unwrap();
            assert_eq!(now, format!("{name} as committed\n"), "{what}\n{again}");
        }
        assert!(others() == before, "{what}\n{again}");
    }
    // (whichever is written first: at the second one of them is done, at the third two)
    assert!(left.len() == 3 && left[1] < 3 && left[2] == 1, "{left:?}");
}
