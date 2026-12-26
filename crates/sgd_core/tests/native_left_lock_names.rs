//! macOS (15.8.3, APFS) can keep the old name of a file that was renamed while another program tried to create a file under
//! that name. When it was a lock, nobody holds it and nobody can take it: Git says "Unable to create index.lock: File
//! exists" from then on. The writes of the engine take such a name away (`native_write/left_name.rs`, and patch 101 of libgit2
//! for its own locks). Here such names are made for each file, and each write has to work, and Git after it. On Linux there are
//! none to make: the same writes run after the same race. Which were made is printed.
#![cfg(unix)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::{self, CommitRequest};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use support::*;

fn create_new(path: &Path) -> std::io::Result<std::fs::File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// `SGD_GHOSTS_EXPECTED` is set where the system is known to leave such names: a run that made none has shown nothing.
fn enough(made: usize) {
    evidence("left lock names", format!("{made} names were left"));
    assert!(
        made > 0 || std::env::var_os("SGD_GHOSTS_EXPECTED").is_none(),
        "no name of a lock was left: nothing is shown"
    );
}

/// Both names lead to one file with one link.
fn is_left(file: &Path, lock: &Path) -> bool {
    let of = |path: &Path| std::fs::symlink_metadata(path).ok().map(|data| (data.dev(), data.ino(), data.nlink()));
    of(lock).is_some_and(|lock| lock.2 == 1 && Some(lock) == of(file))
}

/// Replaces `file` by itself through its lock while a second thread tries to take that lock, until its name stays.
fn leave_the_name(file: &Path, lock: &Path) -> bool {
    let limit = Duration::from_secs(if cfg!(target_os = "macos") { 20 } else { 1 });
    let text = std::fs::read(file).unwrap();
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                if create_new(lock).is_ok() {
                    let _ = std::fs::remove_file(lock);
                }
            }
        });
        let begun = Instant::now();
        while begun.elapsed() < limit && !is_left(file, lock) {
            if let Ok(mut new) = create_new(lock) {
                new.write_all(&text).unwrap();
                drop(new);
                std::fs::rename(lock, file).unwrap();
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    is_left(file, lock)
}

/// A clone that is one commit behind, with a changed file `f` and a branch `gone`.
fn clone(sandbox: &Sandbox, format: &str) -> PathBuf {
    let (server, clone) = (sandbox.path("server"), sandbox.path("clone"));
    std::fs::create_dir_all(&server).unwrap();
    git_ok(&server, &["init", "-q", "--initial-branch=main"]);
    write(&server, "f", "one\n");
    git_ok(&server, &["add", "f"]);
    git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
    git_ok(&sandbox.root, &["clone", "-q", &format!("--ref-format={format}"), "server", "clone"]);
    git_ok(&clone, &["config", "user.name", COMMITTER.0]);
    git_ok(&clone, &["config", "user.email", COMMITTER.1]);
    git_ok(&clone, &["branch", "gone"]);
    git_ok(&clone, &["branch", "side"]);
    git_ok(&clone, &["pack-refs", "--all"]);
    let id = git_ok(&clone, &["rev-parse", "HEAD"]);
    if format == "files" {
        write(&clone, ".git/refs/heads/main", &id);
        write(&clone, ".git/refs/remotes/origin/main", &id);
    }
    write(&server, "f", "two\n");
    git_dated_ok(&server, T0 + 60, &["commit", "-q", "-a", "-m", "two"]);
    write(&clone, "f", "changed\n");
    clone
}

const WRITES: [&str; 6] = ["add", "commit", "new branch", "delete branch", "fetch", "switch"];

fn engine(d: &Path, write: &str) -> Result<(), String> {
    let (git, at, cancel) = (native(), location(d), Cancel::new());
    let done = match write {
        "add" => git.stage(&at, &git.status(&at).unwrap().changes),
        "commit" => {
            let request = CommitRequest { message: "mine".into(), default_identity: None };
            native_write::commit(&git, &at, &request, &cancel).map(drop)
        }
        "new branch" => native_write::create_branch(&git, &at, "new", &cancel),
        "delete branch" => native_write::delete_branch(&git, &at, "gone", true, &cancel).map(drop),
        "fetch" => git.fetch(&at, &cancel, None).map(drop),
        _ => native_write::switch_branch(&git, &at, "side", &cancel),
    };
    done.map_err(|error| format!("{error:#}"))
}

#[test]
fn a_lock_that_nobody_holds_stops_no_write() {
    let (mut wrong, mut made) = (Vec::new(), 0);
    for name in ["index", "HEAD", "packed-refs", "refs/heads/main", "refs/remotes/origin/main"] {
        let sandbox = Sandbox::new("left_name");
        let d = clone(&sandbox, "files");
        let file = d.join(".git").join(name);
        let lock = file.with_file_name(format!("{}.lock", file.file_name().unwrap().display()));
        for write in WRITES {
            let left = leave_the_name(&file, &lock);
            made += usize::from(left);
            let done = engine(&d, write);
            evidence("left lock names", format!("{name}, {write}: left {left}, then {done:?}"));
            if let Err(error) = done {
                wrong.push(format!("{name}, {write} (left: {left}): {error}"));
            }
            let locks = lock_files(&d);
            if !locks.is_empty() {
                wrong.push(format!("{name}, {write}: {locks:?}"));
            }
            // (what the write had no need of can still be there; a program that is run after us must find none)
            if is_left(&file, &lock) {
                let other = file.with_file_name("other");
                std::fs::hard_link(&file, &other).and_then(|()| std::fs::remove_file(&other)).unwrap();
            }
        }
        git_ok(&d, &["fsck", "--strict", "--no-dangling"]);
        git_ok(&d, &["refs", "verify", "--strict"]);
        write(&d, "f", "changed again\n");
        git_ok(&d, &["commit", "-q", "-a", "-m", "with Git"]);
        assert_eq!(git_ok(&d, &["log", "-1", "--format=%s", "main"]), "mine\n", "{name}");
        assert_eq!(git_ok(&d, &["log", "-1", "--format=%s", "origin/main"]), "two\n", "{name}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    enough(made);
}

/// The list of the tables: the engine's batch of references, and libgit2's own way.
#[test]
fn a_lock_of_the_list_of_tables_that_nobody_holds_stops_no_write() {
    let sandbox = Sandbox::new("left_table_name");
    let d = clone(&sandbox, "reftable");
    drop(native());
    let list = d.join(".git/reftable/tables.list");
    let lock = d.join(".git/reftable/tables.list.lock");
    let repo = git2::Repository::open(&d).unwrap();
    let id = repo.head().unwrap().target().unwrap();
    let (mut wrong, mut made) = (Vec::new(), 0);
    for turn in 0..6 {
        let left = leave_the_name(&list, &lock);
        made += usize::from(left);
        let name = format!("refs/heads/new-{turn}");
        let begun = Instant::now();
        let done = if turn % 2 == 0 {
            let edit = git2::RefEdit {
                expect: git2::RefExpect::Absent,
                change: git2::RefChange::Set(git2::RefValue::Id(id)),
                ..git2::RefEdit::new(name.as_str())
            };
            repo.reftable_apply(&[edit], &git2::ReftableOptions::default())
                .map(drop)
                .map_err(|error| format!("{error:?}"))
        } else {
            repo.reference(&name, id, false, "new").map(drop).map_err(|error| format!("{error:?}"))
        };
        evidence(
            "left lock names",
            format!("tables.list, {turn}: left {left}, then {done:?} in {:?}", begun.elapsed()),
        );
        if done.is_err() || !lock_files(&d).is_empty() {
            wrong.push(format!("{turn} (left: {left}): {done:?}, {:?}", lock_files(&d)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    enough(made);
    if is_left(&list, &lock) {
        let other = list.with_file_name("other");
        std::fs::hard_link(&list, &other).and_then(|()| std::fs::remove_file(&other)).unwrap();
    }
    git_ok(&d, &["refs", "verify", "--strict"]);
    git_ok(&d, &["branch", "with-git"]);
    assert_eq!(git_ok(&d, &["for-each-ref", "--format=%(refname)", "refs/heads/new-*"]).lines().count(), 6);
}

/// libgit2 asks about a lock that is there and tries once more when the answer is yes. Such a name can only be made on macOS: here
/// the answer takes an ordinary lock away, in the folders of this test alone.
#[cfg(not(target_os = "macos"))]
#[test]
fn libgit2_asks_about_a_lock_that_is_there() {
    use std::ffi::{CStr, c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn p_lock_refused_set(refused: extern "C" fn(*const c_char) -> c_int);
    }
    extern "C" fn refused(lock: *const c_char) -> c_int {
        // SAFETY: libgit2 gives a text that ends with a zero and lives for the call.
        let lock = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(lock) }.to_bytes()));
        let is_ours = lock.to_string_lossy().contains("asked_yes");
        c_int::from(is_ours && std::fs::remove_file(lock).is_ok())
    }
    drop(native());
    // SAFETY: the function lives as long as the process.
    unsafe { p_lock_refused_set(refused) };
    for (answer, works) in [("asked_yes", true), ("asked_no", false)] {
        for (format, name) in [("files", "refs/heads/new"), ("files", "config"), ("reftable", "reftable/tables.list")] {
            let sandbox = Sandbox::new(answer);
            let d = clone(&sandbox, format);
            let repo = git2::Repository::open(&d).unwrap();
            let id = repo.head().unwrap().target().unwrap();
            write(&d, &format!(".git/{name}.lock"), "");
            let done = match name {
                "config" => repo.config().unwrap().open_level(git2::ConfigLevel::Local).unwrap().set_str("a.b", "c"),
                _ => repo.reference("refs/heads/new", id, false, "new").map(drop),
            };
            assert_eq!(done.is_ok(), works, "{answer}, {name}: {done:?}");
            assert_eq!(lock_files(&d).is_empty(), works, "{answer}, {name}");
        }
    }
}
