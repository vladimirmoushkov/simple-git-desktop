//! One reftable store with several writers: Git and `Repository::reftable_apply` at the same time, writers that are killed
//! in the middle of a write, and a merging of tables that fails (third_party/libgit2-sys/README.md, patch 9). What counts
//! is that every write that was reported is there, with its log line, and that none is there by half.

mod common;

use common::{Sandbox, command, run, run_input};
use git2::{
    ErrorCode, ObjectFormat, Oid, RefChange, RefEdit, RefExpect, RefValue, ReftableApplied, ReftableLogLine,
    ReftableOptions, Repository, reftable_read, reftable_read_log,
};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// A reftable repository made by Git with `count` commits on `main`; the ids, the oldest first.
fn repository(sandbox: &Sandbox, name: &str, count: usize) -> (PathBuf, Vec<Oid>) {
    common::require_git_at_least(2, 48);
    let folder = sandbox.path(&[name]);
    std::fs::create_dir_all(&folder).unwrap();
    run(&folder, &["init", "--quiet", "--initial-branch=main", "--ref-format=reftable"]);
    let commits: String = (0..count)
        .map(|i| {
            format!(
                "commit refs/heads/main\ncommitter Ada Example <ada@example.com> 1700000000 +0000\ndata 3\n{i:03}\n"
            )
        })
        .collect();
    run_input(&folder, &commits, &["fast-import", "--quiet"]);
    let ids = run(&folder, &["rev-list", "--reverse", "main"]).lines().map(|id| Oid::from_str(id).unwrap()).collect();
    (folder, ids)
}

fn line(old: Oid, new: Oid, message: String) -> ReftableLogLine {
    ReftableLogLine {
        key: None,
        old,
        new,
        name: b"Ada Example".to_vec(),
        email: b"ada@example.com".to_vec(),
        message: message.into_bytes(),
        time: 1_700_000_000,
        offset: 0,
    }
}

/// `name` goes from `old` (`None`: it must not exist) to `new`, with a line in its log.
fn moves(name: &str, old: Option<Oid>, new: Oid, message: String) -> RefEdit {
    RefEdit {
        expect: old.map_or(RefExpect::Absent, |id| RefExpect::Is(RefValue::Id(id))),
        change: RefChange::Set(RefValue::Id(new)),
        lines: vec![line(old.unwrap_or(Oid::ZERO_SHA1), new, message)],
        ..RefEdit::new(name)
    }
}

fn value(repo: &Path, name: &str) -> Option<Oid> {
    match reftable_read(&repo.join(".git"), ObjectFormat::Sha1, name.as_bytes()).unwrap()? {
        RefValue::Id(id) => Some(id),
        RefValue::Symbolic(target) => panic!("{name} is symbolic: {target:?}"),
    }
}

/// The messages of a log, the oldest first. Every line must begin where the one before it ended, and the last must end at
/// the reference's value: a lost, doubled or half-written line breaks the chain.
#[track_caller]
fn whole_log(repo: &Path, name: &str) -> Vec<String> {
    let mut lines = reftable_read_log(&repo.join(".git"), ObjectFormat::Sha1, name.as_bytes()).unwrap();
    lines.reverse();
    let mut at = Oid::ZERO_SHA1;
    for line in &lines {
        assert_eq!(line.old, at, "{name}: a line before {:?} is lost", String::from_utf8_lossy(&line.message));
        at = line.new;
    }
    assert_eq!((!lines.is_empty()).then_some(at), value(repo, name), "{name}: the log ends elsewhere");
    lines.iter().map(|line| String::from_utf8_lossy(&line.message).trim_end().to_string()).collect()
}

fn store_of(repo: &Path) -> PathBuf {
    repo.join(".git").join("reftable")
}

fn stored(repo: &Path) -> BTreeSet<String> {
    let files = std::fs::read_dir(store_of(repo)).unwrap();
    files.map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|name| name != "tables.list").collect()
}

fn listed(repo: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(store_of(repo).join("tables.list")).unwrap().lines().map(String::from).collect()
}

/// Git finds nothing wrong, and can go on: 3.2 of the design note is a damage that only later writes show.
#[track_caller]
fn git_is_content(repo: &Path) {
    run(repo, &["refs", "verify", "--strict"]);
    run(repo, &["fsck", "--strict", "--no-dangling"]);
    for i in 0..3 {
        run(repo, &["commit", "--quiet", "--allow-empty", "-m", &format!("later {i}")]);
    }
    run(repo, &["pack-refs"]);
    run(repo, &["refs", "verify", "--strict"]);
}

/// Git with an exit that the caller looks at. It must have ended by itself: a failed assertion inside Git is an abort.
#[track_caller]
fn try_git(repo: &Path, args: &[&str]) -> Result<(), String> {
    let output = command().current_dir(repo).args(args).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.code().is_some() && !said.contains("ssertion"), "{args:?}: {said}");
    if output.status.success() { Ok(()) } else { Err(said) }
}

// ----------------------------------------------------------------------------------------------- at the same time

const TURNS: usize = 60;

/// Our part of the next test: branches of our own, and one that Git moves too. Returns how often `shared` was moved.
fn write_batches(repo: &Path, ids: &[Oid]) -> usize {
    let handle = Repository::open(repo).unwrap();
    for turn in 0..TURNS {
        let name = format!("refs/heads/ours-{}", turn % 4);
        let old = turn.checked_sub(4).map(|turn| ids[turn]);
        loop {
            // the branch is only written if the shared one, read before the lock, is still what it was
            let shared = value(repo, "refs/heads/shared").unwrap();
            let next = ids[(ids.iter().position(|id| *id == shared).unwrap() + 1) % ids.len()];
            let edits = [
                moves(&name, old, ids[turn], format!("ours {turn}")),
                moves("refs/heads/shared", Some(shared), next, format!("ours {turn}")),
                RefEdit {
                    expect: RefExpect::Is(RefValue::Symbolic(b"refs/heads/main".to_vec())),
                    ..RefEdit::new("HEAD")
                },
            ];
            match handle.reftable_apply(&edits, &ReftableOptions::default()) {
                Ok(applied) => {
                    assert_eq!(applied, ReftableApplied::Done);
                    break;
                }
                Err(refused) => match refused.error.code() {
                    ErrorCode::Locked => {}
                    ErrorCode::Modified => assert_eq!(refused.edit, Some(1), "{}", refused.error),
                    _ => panic!("{refused:?}"),
                },
            }
        }
    }
    TURNS
}

/// Windows only: Git gives up with an I/O error when somebody has the list of tables open at the wrong moment without
/// letting others replace it. Nothing is written then, and a person tries again. They are counted.
fn in_the_way(said: &str, count: &AtomicUsize) -> bool {
    let found = cfg!(windows) && said.contains("I/O error");
    count.fetch_add(usize::from(found), Ordering::Relaxed);
    found
}

/// Git's part, on the branches `<side>-0` to `<side>-3` and the shared one.
fn write_with_git(repo: &Path, ids: &[Oid], side: &str, io_errors: &AtomicUsize) -> usize {
    let (mut moved, zero) = (0, Oid::ZERO_SHA1.to_string());
    for turn in 0..TURNS {
        let name = format!("refs/heads/{side}-{}", turn % 4);
        let old = turn.checked_sub(4).map_or(zero.clone(), |turn| ids[turn].to_string());
        let (new, message) = (ids[turn].to_string(), format!("{side} {turn}"));
        let mut tries = 0;
        while let Err(said) = try_git(repo, &["update-ref", "--create-reflog", "-m", &message, &name, &new, &old]) {
            assert!(in_the_way(&said, io_errors) || said.contains("lock"), "{said}");
            tries += 1;
            assert!(tries < 1000, "{said}");
        }
        let shared = value(repo, "refs/heads/shared").unwrap();
        let next = ids[(ids.iter().position(|id| *id == shared).unwrap() + 1) % ids.len()].to_string();
        match try_git(repo, &["update-ref", "-m", &message, "refs/heads/shared", &next, &shared.to_string()]) {
            Ok(()) => moved += 1,
            Err(said) => drop(in_the_way(&said, io_errors)),
        }
    }
    moved
}

/// Git merges tables until the others are done.
fn pack_with_git(repo: &Path, done: &AtomicBool, io_errors: &AtomicUsize) {
    while !done.load(Ordering::Relaxed) {
        if let Err(said) = try_git(repo, &["pack-refs"]) {
            // somebody else was writing, or merged the same tables first; Git says nothing when only its tidying
            // up found the lock taken (exit 251). Two Gits alone end in these three ways, too.
            let expected = said.is_empty() || said.contains("is locked") || said.contains("concurrently modified");
            assert!(expected || in_the_way(&said, io_errors), "{said}");
        }
    }
}

/// The same work with Git alone (two writers, one that packs, one that reads): how often Git is in its own way.
fn git_beside_git(sandbox: &Sandbox) -> usize {
    let (repo, ids) = repository(sandbox, "git-alone", 100);
    run(&repo, &["update-ref", "--create-reflog", "-m", "made", "refs/heads/shared", &ids[0].to_string()]);
    let (done, io_errors) = (AtomicBool::new(false), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        scope.spawn(|| pack_with_git(&repo, &done, &io_errors));
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                let _ = try_git(&repo, &["for-each-ref"]);
            }
        });
        let writers = ["one", "two"].map(|side| {
            let (repo, ids, io_errors) = (&repo, &ids, &io_errors);
            scope.spawn(move || write_with_git(repo, ids, side, io_errors))
        });
        let ended = writers.map(|writer| writer.join());
        done.store(true, Ordering::Relaxed);
        for count in ended {
            count.expect("a writer failed");
        }
    });
    io_errors.into_inner()
}

/// Git and we write one store, Git packs it all the while, and a reader looks on.
#[test]
fn git_and_batches_write_one_store_at_the_same_time() {
    let sandbox = Sandbox::new("safety_together");
    let (repo, ids) = repository(&sandbox, "repo", 100);
    let fixed: String = (0..200).map(|i| format!("create refs/tags/t{i:03} {}\n", ids[i % 100])).collect();
    run_input(&repo, &fixed, &["update-ref", "--stdin"]);
    run(&repo, &["update-ref", "--create-reflog", "-m", "made", "refs/heads/shared", &ids[0].to_string()]);
    let (done, io_errors) = (AtomicBool::new(false), AtomicUsize::new(0));
    let moved = std::thread::scope(|scope| {
        scope.spawn(|| pack_with_git(&repo, &done, &io_errors));
        scope.spawn(|| {
            let handle = Repository::open(&repo).unwrap();
            while !done.load(Ordering::Relaxed) {
                // (`expect` on every item: a table that vanished under the iterator must not shorten the list)
                let tags = handle.references_glob("refs/tags/*").unwrap().map(|r| r.expect("a reference"));
                assert_eq!(tags.count(), 200);
                assert_eq!(handle.head().unwrap().target(), ids.last().copied());
            }
        });
        let writers = [
            scope.spawn(|| write_batches(&repo, &ids)),
            scope.spawn(|| write_with_git(&repo, &ids, "git", &io_errors)),
        ];
        let moved = writers.map(|writer| writer.join());
        done.store(true, Ordering::Relaxed);
        moved.map(|count| count.expect("a writer failed"))
    });
    for side in ["ours", "git"] {
        for branch in 0..4 {
            let name = format!("refs/heads/{side}-{branch}");
            let expected: Vec<_> = (branch..TURNS).step_by(4).map(|turn| format!("{side} {turn}")).collect();
            assert_eq!(whole_log(&repo, &name), expected, "{name}");
        }
    }
    let shared = whole_log(&repo, "refs/heads/shared");
    let count = |side: &str| shared.iter().filter(|message| message.starts_with(side)).count();
    assert_eq!([count("ours"), count("git")], moved, "a line for each write that succeeded, and no other");
    assert!(moved[1] > 0, "Git never came between");
    git_is_content(&repo);
    assert_eq!(stored(&repo), listed(&repo), "files that no list names were left behind");
    // whose fault is it that Git failed? Ours, unless Git does the same to itself
    let beside_us = io_errors.into_inner();
    if beside_us > 0 {
        let alone = git_beside_git(&sandbox);
        println!("Git gave up with an I/O error {beside_us} times beside us, {alone} times beside Git alone");
        assert!(alone > 0, "Git gave up with an I/O error {beside_us} times beside us, and never beside Git alone");
    }
}

/// What makes the person's Git fail on Windows, one after the other instead of by chance: whoever has `tables.list` open
/// must let others replace it. Git's own reads do, and so must libgit2's (third_party/libgit2-sys/README.md, patch 22).
#[cfg(windows)]
#[test]
fn a_file_that_is_being_read_can_be_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    const READ_WRITE: u32 = 1 | 2; // FILE_SHARE_READ | FILE_SHARE_WRITE
    const DELETE_TOO: u32 = READ_WRITE | 4; // FILE_SHARE_DELETE
    const DELETE: u32 = 0x0001_0000; // the right a rename over the file asks for
    let sandbox = Sandbox::new("safety_sharing");
    let (repo, ids) = repository(&sandbox, "repo", 5);
    let list = store_of(&repo).join("tables.list");
    let hold = |share: u32| std::fs::File::options().read(true).share_mode(share).open(&list).unwrap();
    let write = |name: &str| try_git(&repo, &["update-ref", name, &ids[0].to_string()]);

    let held = hold(READ_WRITE);
    let said = write("refs/heads/refused").expect_err("the list cannot be replaced");
    assert!(said.contains("I/O error"), "{said}");
    drop(held);
    let held = hold(DELETE_TOO);
    write("refs/heads/written").unwrap();
    drop(held);

    // libgit2 closes the list after each read, too soon to look at it. A pack it keeps open, by the same function.
    run(&repo, &["repack", "--quiet", "-a", "-d"]);
    let packs = std::fs::read_dir(repo.join(".git").join("objects").join("pack")).unwrap();
    let pack = packs.map(|entry| entry.unwrap().path()).find(|path| path.extension().is_some_and(|e| e == "pack"));
    let pack = pack.expect("a pack");
    let handle = Repository::open(&repo).unwrap();
    handle.find_commit(ids[0]).unwrap();
    let open = |access: u32, share: u32| std::fs::File::options().access_mode(access).share_mode(share).open(&pack);
    assert!(open(DELETE, 0).is_err(), "libgit2 has the pack open, or this test shows nothing");
    open(DELETE, DELETE_TOO).expect("libgit2 lets others delete or replace the file");
    drop(handle);
}

/// As above for a reflog that is appended to. libgit2 closes it after the line, so its open is called here by itself, with
/// the flags of the append (`refdb_fs.c`).
#[cfg(windows)]
#[test]
fn a_log_that_is_appended_to_can_be_replaced() {
    use std::ffi::{CString, c_char, c_int};
    unsafe extern "C" {
        fn p_open(path: *const c_char, flags: c_int, ...) -> c_int;
        fn _close(file: c_int) -> c_int;
    }
    const WRONLY: c_int = 0x0001;
    const APPEND: c_int = 0x0008;
    const CREAT: c_int = 0x0100;
    let sandbox = Sandbox::new("safety_append");
    let (repo, _) = repository(&sandbox, "repo", 1); // (libgit2 is started)
    let (log, new) = (repo.join("log"), repo.join("log.lock"));
    let path = CString::new(log.to_str().unwrap()).unwrap();
    for (flags, replaced) in [(WRONLY | CREAT | APPEND, true), (WRONLY | CREAT, false)] {
        std::fs::write(&log, "old\n").unwrap();
        std::fs::write(&new, "new\n").unwrap();
        let file = unsafe { p_open(path.as_ptr(), flags, 0o666 as c_int) };
        assert!(file >= 0, "{flags}: {}", std::io::Error::last_os_error());
        let renamed = std::fs::rename(&new, &log);
        assert_eq!(renamed.is_ok(), replaced, "{flags}: {renamed:?}");
        assert_eq!(unsafe { _close(file) }, 0);
        assert_eq!(std::fs::read(&log).unwrap(), if replaced { b"new\n" } else { b"old\n" });
    }
}

// ------------------------------------------------------------------------------------------------ killed writers

const WRITER_IN: &str = "SGD_TEST_REFTABLE_WRITER_IN";

/// The process that `a_killed_writer_leaves_a_whole_store` kills.
#[test]
#[ignore = "started by a_killed_writer_leaves_a_whole_store, which kills it"]
fn a_writer_until_it_is_killed() {
    let Some(repo) = std::env::var_os(WRITER_IN).map(PathBuf::from) else { return };
    let ids: Vec<Oid> =
        std::fs::read_to_string(repo.join("ids")).unwrap().lines().map(|id| Oid::from_str(id).unwrap()).collect();
    let handle = Repository::open(&repo).unwrap();
    let mut turn = whole_log(&repo, "refs/heads/a").len();
    loop {
        let (old, new) = (value(&repo, "refs/heads/a"), ids[turn % ids.len()]);
        let edits = ["refs/heads/a", "refs/heads/b"].map(|name| moves(name, old, new, format!("turn {turn}")));
        let applied = handle.reftable_apply(&edits, &ReftableOptions::default()).unwrap();
        assert_eq!(applied, ReftableApplied::Done);
        println!("\nwrote {turn}");
        turn += 1;
    }
}

#[test]
fn a_killed_writer_leaves_a_whole_store() {
    let sandbox = Sandbox::new("safety_killed");
    let (repo, ids) = repository(&sandbox, "repo", 50);
    std::fs::write(repo.join("ids"), ids.iter().map(|id| format!("{id}\n")).collect::<String>()).unwrap();
    let mut left_a_lock = 0;
    for round in 0..40_u64 {
        let mut writer = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_writer_until_it_is_killed", "--ignored", "--nocapture"])
            .env(WRITER_IN, &repo)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut reported = BufReader::new(writer.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| line.strip_prefix("wrote ").map(|turn| turn.parse::<usize>().unwrap()));
        reported.next().expect("the writer writes");
        std::thread::sleep(Duration::from_micros(1500 + round * 397));
        writer.kill().unwrap();
        writer.wait().unwrap();
        let last = reported.last();

        // both branches or none, everything that was reported, and at most the one write that was under way
        let log = whole_log(&repo, "refs/heads/a");
        assert_eq!(whole_log(&repo, "refs/heads/b"), log, "round {round}: half a batch");
        assert_eq!(value(&repo, "refs/heads/a"), value(&repo, "refs/heads/b"));
        let expected: Vec<_> = (0..log.len()).map(|turn| format!("turn {turn}")).collect();
        assert_eq!(log, expected, "round {round}");
        if let Some(last) = last {
            assert!(log.len() == last + 1 || log.len() == last + 2, "round {round}: {last} and {}", log.len());
        }
        run(&repo, &["refs", "verify"]);

        // a lock that is left is respected, by both programs, until somebody takes it away
        let lock = store_of(&repo).join("tables.list.lock");
        let handle = Repository::open(&repo).unwrap();
        let tag = |name: String| moves(&name, None, ids[0], "a tag".to_string());
        if lock.exists() {
            left_a_lock += 1;
            let refused = handle.reftable_apply(&[tag(format!("refs/tags/r{round}"))], &ReftableOptions::default());
            assert_eq!(refused.unwrap_err().error.code(), ErrorCode::Locked);
            try_git(&repo, &["update-ref", &format!("refs/tags/r{round}"), &ids[0].to_string()]).unwrap_err();
        }
        for file in stored(&repo).into_iter().filter(|name| name.ends_with(".lock")) {
            std::fs::remove_file(store_of(&repo).join(file)).unwrap();
        }
        let applied = handle.reftable_apply(&[tag(format!("refs/tags/r{round}"))], &ReftableOptions::default());
        assert_eq!(applied.unwrap(), ReftableApplied::Done);
        run(&repo, &["update-ref", &format!("refs/tags/g{round}"), &ids[0].to_string()]);
    }
    println!("{left_a_lock} of 40 writers left their lock");
    git_is_content(&repo);
}

fn copy_store(from: &Path, to: &Path) {
    for name in stored(from).into_iter().chain(["tables.list".to_string()]) {
        std::fs::copy(store_of(from).join(&name), store_of(to).join(&name)).unwrap();
    }
}

/// The table is there under its name, the lock holds the new list, and the writer is gone before the last rename: nothing
/// was written, for Git and for us. The kills above meet this moment only now and then.
#[test]
fn a_table_that_never_came_into_the_list_is_not_there() {
    let sandbox = Sandbox::new("safety_unlisted");
    for with_git in [true, false] {
        let (repo, ids) = repository(&sandbox, if with_git { "git" } else { "ours" }, 5);
        run(&repo, &["update-ref", "--create-reflog", "-m", "one", "refs/heads/a", &ids[0].to_string()]);
        let other = sandbox.path(&[if with_git { "git-after" } else { "ours-after" }]);
        run(
            &sandbox.root,
            &["clone", "--quiet", "--ref-format=reftable", repo.to_str().unwrap(), other.to_str().unwrap()],
        );
        for name in stored(&other) {
            std::fs::remove_file(store_of(&other).join(name)).unwrap();
        }
        copy_store(&repo, &other);
        let (before, list) = (listed(&repo), std::fs::read(store_of(&repo).join("tables.list")).unwrap());

        // the write in the other copy, without merging (its tables would take part in it)
        let edit = moves("refs/heads/a", Some(ids[0]), ids[1], "two".to_string());
        if with_git {
            let (new, old) = (ids[1].to_string(), ids[0].to_string());
            run(&other, &["update-ref", "-m", "two", "refs/heads/a", &new, &old]);
        } else {
            let applied = Repository::open(&other)
                .unwrap()
                .reftable_apply(std::slice::from_ref(&edit), &ReftableOptions::default());
            assert_eq!(applied.unwrap(), ReftableApplied::Done);
        }
        for name in listed(&other).difference(&before) {
            std::fs::copy(store_of(&other).join(name), store_of(&repo).join(name)).unwrap();
        }
        let lock = store_of(&repo).join("tables.list.lock");
        std::fs::copy(store_of(&other).join("tables.list"), &lock).unwrap();
        assert!(stored(&repo).len() > before.len() + 1);

        assert_eq!(value(&repo, "refs/heads/a"), Some(ids[0]));
        assert_eq!(run(&repo, &["rev-parse", "refs/heads/a"]).trim(), ids[0].to_string());
        assert_eq!(whole_log(&repo, "refs/heads/a"), ["one"]);
        let handle = Repository::open(&repo).unwrap();
        let refused = handle.reftable_apply(std::slice::from_ref(&edit), &ReftableOptions::default()).unwrap_err();
        assert_eq!(refused.error.code(), ErrorCode::Locked, "{}", refused.error);
        assert_eq!(std::fs::read(store_of(&repo).join("tables.list")).unwrap(), list);

        std::fs::remove_file(&lock).unwrap();
        assert_eq!(handle.reftable_apply(&[edit], &ReftableOptions::default()).unwrap(), ReftableApplied::Done);
        assert_eq!(whole_log(&repo, "refs/heads/a"), ["one", "two"]);
        git_is_content(&repo);
    }
}

// ----------------------------------------------------------------------------------------------- merging of tables

fn tag_batches(repo: &Path, prefix: &str, count: usize, id: Oid) {
    let handle = Repository::open(repo).unwrap();
    for i in 0..count {
        let edit = moves(&format!("refs/tags/{prefix}{i}"), None, id, format!("{prefix} {i}"));
        assert_eq!(handle.reftable_apply(&[edit], &ReftableOptions::default()).unwrap(), ReftableApplied::Done);
    }
}

/// A program that died while it merged tables leaves their locks. Writes go on, the merging waits, and nothing is lost.
#[test]
fn locks_left_by_a_merging_of_tables_stop_no_write() {
    let sandbox = Sandbox::new("safety_table_locks");
    let (repo, ids) = repository(&sandbox, "repo", 3);
    let locks: Vec<_> = listed(&repo).iter().map(|table| store_of(&repo).join(format!("{table}.lock"))).collect();
    for lock in &locks {
        std::fs::write(lock, "").unwrap();
    }
    tag_batches(&repo, "locked", 12, ids[0]);
    for i in 0..12 {
        run(&repo, &["update-ref", &format!("refs/tags/git{i}"), &ids[0].to_string()]);
    }
    assert!(locks.iter().all(|lock| lock.exists()), "somebody else's lock was taken away");
    assert_eq!(run(&repo, &["tag"]).lines().count(), 24);
    for lock in &locks {
        std::fs::remove_file(lock).unwrap();
    }
    tag_batches(&repo, "free", 8, ids[0]);
    assert!(listed(&repo).len() <= 5, "{:?}", listed(&repo));
    assert_eq!(stored(&repo), listed(&repo));
    for i in 0..12 {
        assert_eq!(whole_log(&repo, &format!("refs/tags/locked{i}")), [format!("locked {i}")]);
    }
    git_is_content(&repo);
}

/// The place of the logs in a table: its footer (68 bytes: the header's 24, four places of 8 bytes, a checksum) has it.
fn log_place(table: &[u8]) -> usize {
    let at = table.len() - 68 + 24 + 3 * 8;
    u64::from_be_bytes(table[at..at + 8].try_into().unwrap()) as usize
}

/// A write is done once its table is in the list. The merging that follows meets a damaged block and fails; reported as a
/// failed write, a commit would be made twice.
#[test]
fn a_merging_that_fails_after_the_write_is_no_failed_write() {
    let sandbox = Sandbox::new("safety_merging_fails");
    let mut tables = Vec::new();
    for damaged in [false, true] {
        let (repo, ids) = repository(&sandbox, if damaged { "damaged" } else { "sound" }, 3);
        run(&repo, &["pack-refs"]);
        run(&repo, &["update-ref", "--create-reflog", "-m", "one", "refs/heads/a", &ids[0].to_string()]);
        run(&repo, &["pack-refs"]);
        if damaged {
            let [table] = listed(&repo).into_iter().collect::<Vec<_>>().try_into().unwrap();
            let table = store_of(&repo).join(table);
            let mut bytes = std::fs::read(&table).unwrap();
            let logs = log_place(&bytes);
            assert_eq!(bytes[logs], b'g', "a block of logs");
            bytes[logs + 8..logs + 16].fill(0xff);
            // (a new file: Git keeps its tables read-only, and nobody has this one mapped)
            std::fs::remove_file(&table).unwrap();
            std::fs::write(&table, bytes).unwrap();
        }
        let handle = Repository::open(&repo).unwrap();
        for i in 0..6 {
            let edit = RefEdit {
                expect: RefExpect::Absent,
                change: RefChange::Set(RefValue::Id(ids[1])),
                ..RefEdit::new(format!("refs/tags/t{i}"))
            };
            let applied =
                handle.reftable_apply(&[edit], &ReftableOptions { compaction_factor: 200, ..Default::default() });
            assert_eq!(applied.unwrap(), ReftableApplied::Done, "damaged {damaged}, tag {i}");
            assert_eq!(value(&repo, &format!("refs/tags/t{i}")), Some(ids[1]));
        }
        assert_eq!(run(&repo, &["tag"]).lines().count(), 6);
        tables.push(listed(&repo).len());
        assert_eq!(stored(&repo), listed(&repo), "damaged {damaged}");
    }
    assert!(tables[0] == 1 && tables[1] > 1, "the merging did not fail: {tables:?}");
}

// ----------------------------------------------------------------------------------------- between the two stores

/// What is known of the lock of `name` and of `name` itself: by the name, by opening it, and in the folder's list. Then
/// every other lock of the folder.
#[cfg(unix)]
fn look(folder: &Path, name: &str) -> String {
    use std::os::unix::fs::MetadataExt;
    let tell = |data: std::io::Result<std::fs::Metadata>| match data {
        Ok(data) => {
            let age = data.modified().ok().and_then(|time| time.elapsed().ok());
            let (inode, links, mode) = (data.ino(), data.nlink(), data.mode());
            format!("inode {inode}, links {links}, mode {mode:o}, size {}, age {age:?}", data.len())
        }
        Err(error) => error.to_string(),
    };
    let one = |name: &str| {
        let path = folder.join(name);
        let opened = std::fs::File::open(&path).and_then(|file| file.metadata());
        format!("{name}: by name [{}], opened [{}]", tell(std::fs::symlink_metadata(&path)), tell(opened))
    };
    let lock = format!("{name}.lock");
    let mut listed: Vec<String> =
        std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    listed.sort();
    let mut said = format!("{} {}, listed {}; {}", folder.display(), one(&lock), listed.contains(&lock), one(name));
    for other in listed.iter().filter(|other| other.ends_with(".lock") && **other != lock) {
        said.push_str(&format!("; {}", one(other)));
    }
    said
}

/// The same meeting without libgit2 and without a reftable: one thread creates a lock and gives it the name of the file,
/// the other tries to create the lock all the while. When both are done no lock may be there.
#[cfg(unix)]
#[test]
fn probe_a_lock_that_was_renamed_is_free_again() {
    use std::io::Write;
    use std::time::Instant;
    let limit = std::env::var("SGD_PROBE_SECONDS").ok().and_then(|text| text.parse().ok()).unwrap_or(1);
    let sandbox = Sandbox::new("safety_probe");
    let folder = sandbox.path(&["store"]);
    std::fs::create_dir_all(&folder).unwrap();
    let (list, lock) = (folder.join("list"), folder.join("list.lock"));
    let create = || std::fs::File::options().write(true).create_new(true).open(&lock);
    let (started, mut rounds, mut met, mut bad) = (Instant::now(), 0u64, 0u64, 0u64);
    while started.elapsed().as_secs() < limit && bad < 20 {
        rounds += 1;
        let (over, held, refused) = (AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false));
        met += std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                while !held.load(Ordering::SeqCst) {
                    std::hint::spin_loop()
                }
                while !over.load(Ordering::Relaxed) {
                    if rounds.is_multiple_of(2) && lock.exists() {
                        refused.store(true, Ordering::SeqCst);
                    }
                    if create().is_ok() {
                        std::fs::remove_file(&lock).unwrap();
                        return 1;
                    }
                    refused.store(true, Ordering::SeqCst);
                }
                0
            });
            write!(create().unwrap(), "{rounds}").unwrap();
            held.store(true, Ordering::SeqCst);
            // the other one is trying when the name goes
            while !refused.load(Ordering::SeqCst) {
                std::hint::spin_loop()
            }
            std::fs::rename(&lock, &list).unwrap();
            // longer than any program holds a lock here, so that the other one can have it
            let until = Instant::now();
            while !other.is_finished() && until.elapsed().as_millis() < 500 {}
            over.store(true, Ordering::Relaxed);
            other.join().unwrap()
        });
        let text = std::fs::read_to_string(&list).unwrap();
        assert_eq!(text, rounds.to_string(), "the list is another file; {}", look(&folder, "list"));
        if std::fs::symlink_metadata(&lock).is_ok() {
            bad += 1;
            let found = Instant::now();
            println!("round {rounds}: {}", look(&folder, "list"));
            println!("round {rounds}: creating says {:?}", create().map(|_| ()));
            std::fs::write(folder.join("neighbour"), "").unwrap();
            println!("round {rounds}: with a new neighbour: {}", look(&folder, "list"));
            while std::fs::symlink_metadata(&lock).is_ok() && found.elapsed().as_secs() < 25 {
                std::thread::sleep(Duration::from_millis(50));
            }
            println!("round {rounds}: after {:?}: {}", found.elapsed(), look(&folder, "list"));
            println!("round {rounds}: removing says {:?}; {}", std::fs::remove_file(&lock), look(&folder, "list"));
        }
    }
    println!("{rounds} rounds, the other one had the lock in {met}, {bad} left a lock");
    assert!(met * 2 > rounds, "the two hardly met");
    assert_eq!(bad, 0, "a lock is there that nobody holds");
}

/// The shared store is written, the linked worktree's cannot be: its folder becomes read-only in between. This is timed by
/// the lock of the shared list: it is free for a moment after the first store is written, and whoever takes it then makes
/// the batch wait before it merges tables and goes on to the second store. The moment is short, and a busy computer misses
/// it in most turns: the writes go on until it was met a few times.
#[cfg(unix)]
#[test]
fn a_batch_that_stops_between_the_stores_says_what_is_written() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    let sandbox = Sandbox::new("safety_partly");
    let (main, ids) = repository(&sandbox, "repo", 60);
    let linked = sandbox.path(&["linked"]);
    run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap(), &ids[0].to_string()]);
    let handle = Repository::open(&linked).unwrap();
    let own = handle.path().join("reftable");
    let shared_lock = store_of(&main).join("tables.list.lock");
    let set_mode = |mode| std::fs::set_permissions(&own, std::fs::Permissions::from_mode(mode)).unwrap();
    let own_list = || std::fs::read(own.join("tables.list")).unwrap();
    let head_log = || reftable_read_log(handle.path(), ObjectFormat::Sha1, b"HEAD").unwrap().len();
    let locks_in = |store: &Path| -> Vec<PathBuf> {
        let files = std::fs::read_dir(store).unwrap().map(|entry| entry.unwrap().path());
        files.filter(|path| path.extension().is_some_and(|extension| extension == "lock")).collect()
    };
    let mut partly = 0;
    let mut turn = 0;
    let started = Instant::now();
    let seconds = |name: &str| std::env::var(name).ok().and_then(|text| text.parse::<u64>().ok()).unwrap_or(0);
    let (at_least, hold_before, hold_after) =
        (seconds("SGD_PROBE_SECONDS"), seconds("SGD_PROBE_HOLD_BEFORE"), seconds("SGD_PROBE_HOLD_AFTER"));
    while (partly < 3 && turn < 5_000) || started.elapsed().as_secs() < at_least {
        turn += 1;
        let step = AtomicUsize::new(0);
        let begun = Instant::now();
        let (old, new) = (ids[(turn - 1) % ids.len()], ids[turn % ids.len()]);
        let (before, lines) = (own_list(), head_log());
        let edits = [
            moves("refs/heads/side", Some(old), new, format!("turn {turn}")),
            RefEdit { lines: vec![line(old, new, format!("turn {turn}"))], ..RefEdit::new("HEAD") },
        ];
        let over = AtomicBool::new(false);
        let applied = std::thread::scope(|scope| {
            // the locks of a turn that takes long, while it does
            scope.spawn(|| {
                let mut next = 1;
                while !over.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                    if begun.elapsed().as_secs() >= next {
                        next += 4;
                        let step = step.load(Ordering::SeqCst);
                        println!("turn {turn}, after {:?}, helper {step}", begun.elapsed());
                        println!("  shared {}", look(&store_of(&main), "tables.list"));
                        println!("  own {}", look(&own, "tables.list"));
                    }
                }
            });
            scope.spawn(|| {
                while !shared_lock.exists() && !over.load(Ordering::Relaxed) {}
                step.store(1, Ordering::SeqCst);
                while !over.load(Ordering::Relaxed) {
                    if std::fs::File::options().write(true).create_new(true).open(&shared_lock).is_ok() {
                        step.store(2, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_secs(hold_before));
                        set_mode(0o555);
                        step.store(3, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_secs(hold_after));
                        std::fs::remove_file(&shared_lock).unwrap();
                        step.store(4, Ordering::SeqCst);
                        return;
                    }
                }
            });
            // so many tables that each write has some to merge
            let options =
                ReftableOptions { lock_timeout_ms: 20_000, compaction_factor: 200, ..ReftableOptions::default() };
            let applied = handle.reftable_apply(&edits, &options);
            over.store(true, Ordering::Relaxed);
            applied
        });
        set_mode(0o755);
        if applied.is_err() || begun.elapsed().as_secs() >= 1 {
            for wait in [0, 100, 1_000, 5_000] {
                std::thread::sleep(Duration::from_millis(wait));
                let at = format!(
                    "turn {turn} ended after {:?} with {applied:?}, helper {step:?}, {wait} ms on",
                    begun.elapsed()
                );
                println!("{at}: shared {}", look(&store_of(&main), "tables.list"));
                println!("{at}: own {}", look(&own, "tables.list"));
            }
        }
        let applied = applied.unwrap();
        assert_eq!(locks_in(&store_of(&main)), Vec::<PathBuf>::new(), "turn {turn}");
        // nobody can remove a file from a folder that has become read-only: a write that was stopped there leaves the
        // lock of the list, and one that was done already and merged its tables leaves the locks of those
        for lock in locks_in(&own) {
            println!("turn {turn}, {applied:?}: {} is left", lock.file_name().unwrap().display());
            let of_the_list = lock.ends_with("tables.list.lock");
            assert!(of_the_list || applied == ReftableApplied::Done, "turn {turn}: {}", lock.display());
            std::fs::remove_file(lock).unwrap();
        }
        assert_eq!(value(&main, "refs/heads/side"), Some(new), "turn {turn}");
        match applied {
            ReftableApplied::Done => assert_eq!(head_log(), lines + 1),
            ReftableApplied::WorktreeStoreNotWritten => {
                partly += 1;
                assert_eq!(own_list(), before);
                assert_eq!(head_log(), lines);
                assert_eq!(run(&linked, &["rev-parse", "HEAD"]).trim(), new.to_string());
            }
        }
    }
    println!("{partly} of {turn} writes stopped between the stores");
    assert!(partly > 0, "the folder was never read-only at the right moment");
    git_is_content(&linked);
    git_is_content(&main);
}

/// `core.sharedRepository`: every file of a write has the permissions that were asked for.
#[cfg(unix)]
#[test]
fn new_files_get_the_permissions_of_a_shared_repository() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("safety_shared");
    let (repo, ids) = repository(&sandbox, "repo", 3);
    let edit = moves("refs/heads/a", None, ids[0], "one".to_string());
    let options = ReftableOptions { permissions: 0o664, ..ReftableOptions::default() };
    let before = listed(&repo);
    let applied = Repository::open(&repo).unwrap().reftable_apply(&[edit], &options).unwrap();
    assert_eq!(applied, ReftableApplied::Done);
    let new: Vec<String> = listed(&repo).difference(&before).cloned().chain(["tables.list".to_string()]).collect();
    assert!(new.len() > 1);
    for name in new {
        let mode = std::fs::metadata(store_of(&repo).join(&name)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o664, "{name}");
    }
}
