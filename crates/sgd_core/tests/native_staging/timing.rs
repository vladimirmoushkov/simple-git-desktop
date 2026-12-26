//! Stage all with 5,000 and 50,000 files: both routes timed, equal results, and a cancelled call that leaves nothing.
//! The big ones are `#[ignore]` (run them with `--ignored`; the evidence run does).

use crate::compare::*;
use crate::support::*;
use sgd_core::{Cancel, Change};
use std::path::Path;
use std::time::{Duration, Instant};

fn files(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("dir{:03}/sub{}/file{n}.txt", n % 400, n % 7)).collect()
}

fn fill(dir: &Path, names: &[String]) {
    for (n, name) in names.iter().enumerate() {
        let path = dir.join(name);
        if n < 400 * 7 {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        std::fs::write(path, format!("file number {n}\nsecond line {}\n", n * 7)).unwrap();
    }
}

fn untracked(names: &[String]) -> Vec<Change> {
    names
        .iter()
        .map(|n| {
            let mut c = plain(n);
            c.is_untracked = true;
            c.worktree_code = '?';
            c
        })
        .collect()
}

fn measure(count: usize) {
    let rig = Rig::empty(&format!("timing_{count}"));
    let names = files(count);
    rig.both(|d| fill(d, &names));
    let changes = untracked(&names);
    let git_location = location(&rig.pair.git);
    let native_location = location(&rig.pair.native);
    let mut rows: Vec<String> = Vec::new();
    for pass in ["cold", "warm"] {
        // Git first on the first pass, the engine first on the second: the load drifts.
        let (mut git_time, mut native_time) = (Duration::ZERO, Duration::ZERO);
        let run_git = |t: &mut Duration| {
            let started = Instant::now();
            rig.oracle.stage(&git_location, &changes).unwrap();
            *t = started.elapsed();
        };
        let run_native = |t: &mut Duration| {
            let started = Instant::now();
            rig.native.stage_cancellable(&native_location, &changes, &Cancel::new()).unwrap();
            *t = started.elapsed();
        };
        if pass == "cold" {
            run_git(&mut git_time);
            run_native(&mut native_time);
        } else {
            run_native(&mut native_time);
            run_git(&mut git_time);
        }
        rows.push(format!(
            "{count} files, {pass}: git add {:.2}s, engine {:.2}s ({:.2}x)",
            git_time.as_secs_f64(),
            native_time.as_secs_f64(),
            native_time.as_secs_f64() / git_time.as_secs_f64()
        ));
        assert_eq!(git_ok(&rig.pair.git, &["ls-files", "-s"]), git_ok(&rig.pair.native, &["ls-files", "-s"]));
        assert_eq!(git_ok(&rig.pair.git, &["write-tree"]), git_ok(&rig.pair.native, &["write-tree"]));
        if pass == "cold" {
            rig.both(|d| {
                git_ok(d, &["rm", "-r", "-q", "--cached", "."]);
            });
        }
    }
    for row in rows {
        evidence("staging-timing", row);
    }
}

#[test]
fn stage_all_with_5000_files() {
    measure(5_000);
}

#[test]
#[ignore = "the 50,000-file timing is part of the evidence run"]
fn stage_all_with_50000_files() {
    measure(50_000);
}

/// `before`, and `after` without the object lines (the last section of `state`) that `before` does not have. An object
/// that was there and is gone still differs. Both are written the same way: with no object the section is one empty
/// line, which the filtered side would otherwise lose.
fn without_new_objects(before: &str, after: &str) -> (String, String) {
    let (rest_before, had) = before.split_once("-- objects\n").expect("the objects");
    let had: std::collections::HashSet<&str> = had.lines().filter(|line| !line.is_empty()).collect();
    let (rest, objects) = after.split_once("-- objects\n").expect("the objects");
    let listed = |rest: &str, objects: &str, keep: &dyn Fn(&str) -> bool| {
        let kept: String =
            objects.lines().filter(|line| !line.is_empty() && keep(line)).map(|line| format!("{line}\n")).collect();
        format!("{rest}-- objects\n{kept}")
    };
    let (_, all) = before.split_once("-- objects\n").expect("the objects");
    (listed(rest_before, all, &|_| true), listed(rest, objects, &|line| had.contains(line)))
}

/// An empty repository has no object before a stage, and may have new ones after a cancelled one.
#[test]
fn new_objects_in_an_empty_repository_are_not_a_change() {
    let (before, after) = without_new_objects("x\n-- objects\n\n", "x\n-- objects\nabc blob 1\n");
    assert_eq!(before, after);
    let (before, after) = without_new_objects("x\n-- objects\nabc blob 1\n", "x\n-- objects\n\n");
    assert_ne!(before, after, "an object that is gone differs");
}

#[test]
fn a_cancelled_stage_leaves_nothing_behind() {
    let rig = Rig::empty("timing_cancel");
    let names = files(5_000);
    rig.both(|d| fill(d, &names));
    let changes = untracked(&names);
    let location = location(&rig.pair.native);
    let before = state(&rig.pair.native);
    let cancel = Cancel::new();
    let stopper = {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            cancel.cancel();
        })
    };
    let started = Instant::now();
    let result = rig.native.stage_cancellable(&location, &changes, &cancel);
    stopper.join().unwrap();
    let took = started.elapsed();
    match result {
        Err(error) => {
            assert!(sgd_core::is_cancelled(&error), "{error:#}");
            // blobs written before the cancellation stay, unreferenced, as after an interrupted `git add`
            let (kept, stored) = without_new_objects(&before, &state(&rig.pair.native));
            assert_eq!(kept, stored, "a cancelled call changed the repository");
            assert!(!git_dir(&rig.pair.native).join("index.lock").exists());
            evidence(
                "staging-timing",
                format!("cancelled after 150 ms, returned {:.0} ms after the start", took.as_millis()),
            );
        }
        Ok(()) => evidence(
            "staging-timing",
            format!("5,000 files were staged in {:.0} ms, before the cancellation", took.as_millis()),
        ),
    }
}

/// Where the time of a bulk stage goes (run by hand: `--ignored profile_parts --nocapture`).
#[test]
#[ignore]
fn profile_parts() {
    let rig = Rig::empty("profile_parts");
    let names = files(3000);
    rig.both(|d| fill(d, &names));
    let time = |label: &str, f: &mut dyn FnMut()| {
        let started = Instant::now();
        f();
        evidence("staging-profile", format!("{label}: {:.2}s", started.elapsed().as_secs_f64()));
    };
    let entry_of = |n: &String, id: git2::Oid| git2::IndexEntry {
        ctime: git2::IndexTime::new(0, 0),
        mtime: git2::IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: 0o100644,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path: n.as_bytes().to_vec(),
    };
    // A: write each object, then index.add (cold objects)
    {
        let dir = rig.pair.native.clone();
        let repo = git2::Repository::open(&dir).unwrap();
        let odb = repo.odb().unwrap();
        let mut ids = Vec::new();
        time("A odb.write, cold, relaxed flush", &mut || {
            let _relaxed = sgd_core::native_write::flush::nothing_for_tests();
            for n in &names {
                let bytes = std::fs::read(dir.join(n)).unwrap();
                ids.push(odb.write(git2::ObjectType::Blob, &bytes).unwrap());
            }
        });
        let mut index = repo.index().unwrap();
        time("A index.add of the written objects", &mut || {
            for (n, id) in names.iter().zip(&ids) {
                index.add(&entry_of(n, *id)).unwrap();
            }
        });
    }
    // B: add_frombuffer (cold objects)
    {
        let dir = rig.pair.git.clone();
        let repo = git2::Repository::open(&dir).unwrap();
        let mut index = repo.index().unwrap();
        time("B index.add_frombuffer, cold, relaxed flush", &mut || {
            let _relaxed = sgd_core::native_write::flush::nothing_for_tests();
            for n in &names {
                let bytes = std::fs::read(dir.join(n)).unwrap();
                index.add_frombuffer(&entry_of(n, git2::Oid::ZERO_SHA1), &bytes).unwrap();
            }
        });
    }
}

/// Whether the engine's time is over the bound: 1.5 times Git's and a second.
fn over(git: Duration, native: Duration) -> bool {
    native.as_secs_f64() > 1.5 * git.as_secs_f64() + 1.0
}

/// How often a pass may be over the bound. A machine that is busy with something else, or that scans new files, makes a pass
/// slow now and then, Git's as well as ours; a slow engine is over it each time.
const PASSES: usize = 3;

/// Runs `pass` (which gives its row, Git's time and the engine's) until one is within the bound, `PASSES` times at most. Each
/// row is printed, with "OVER THE BOUND" in one that is, and with all of them over the test fails.
fn within_the_bound(pass: impl FnMut(usize) -> (String, Duration, Duration)) {
    judge(pass, |row| evidence("staging-timing", row));
}

fn judge(mut pass: impl FnMut(usize) -> (String, Duration, Duration), say: impl Fn(&str)) {
    let mut slow = Vec::new();
    for number in 1..=PASSES {
        let (row, git, native) = pass(number);
        if !over(git, native) {
            say(&row);
            return;
        }
        let row = format!("OVER THE BOUND, pass {number} of {PASSES}: {row}");
        say(&row);
        slow.push(row);
    }
    panic!("the engine is over the bound (1.5x Git + 1 s) in every pass:\n{}", slow.join("\n"));
}

#[test]
fn a_pass_over_the_bound_is_repeated_and_three_of_them_fail() {
    let second = Duration::from_secs(1);
    let run = |slow: usize| {
        let mut passes = 0;
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let pass = |number| {
                passes = number;
                ("a made-up row".to_string(), second, if number <= slow { 3 * second } else { second })
            };
            judge(pass, |_| ());
        }));
        (passes, ended.is_ok())
    };
    assert_eq!([run(0), run(1), run(2), run(3)], [(1, true), (2, true), (3, true), (3, false)]);
}

/// Unstage all of `count` added and `count` modified files (HEAD has the modified ones): both routes timed, interleaved,
/// equal results. The review found the engine's unstaging quadratic (19.8 s against Git's 3.5 s for 5,000 + 5,000).
fn measure_unstage(count: usize) {
    measure_unstage_with(count, false, false);
}

/// `packed`: HEAD's blobs are in a pack (`git repack -a -d`) instead of loose files. `cold`: the objects are not read
/// before the timing (the trees are), so a route that looks every blob up pays for the first read of each (the review's
/// 6.7 to 9 times Git's time came from `Index::add` validating the loose objects one by one); only the engine's pass is
/// run first.
fn measure_unstage_with(count: usize, packed: bool, cold: bool) {
    let rig = Rig::empty(&format!(
        "timing_unstage_{count}_{}{}",
        if packed { "packed" } else { "loose" },
        if cold { "_cold" } else { "" }
    ));
    let old = files(count);
    // (the cold runs are the review's case: only modified files, whose HEAD copies are the restored entries)
    let fresh: Vec<String> = if cold {
        Vec::new()
    } else {
        (0..count).map(|n| format!("new{:03}/sub{}/added{n}.txt", n % 400, n % 7)).collect()
    };
    rig.both(|d| fill(d, &old));
    rig.commit_all("old files", T0 + 10);
    if packed {
        rig.both(|d| {
            git_ok(d, &["repack", "-a", "-d", "-q"]);
        });
    }
    rig.both(|d| {
        fill(d, &fresh);
        for (n, name) in old.iter().enumerate() {
            std::fs::write(d.join(name), format!("file number {n} edited\nsecond line {}\n", n * 7)).unwrap();
        }
        git_ok(d, &["add", "-A"]);
    });
    // Both copies are read once, through libgit2, before the timing: on a machine with a virus scan the first read of
    // a file that Git wrote moments ago takes about 15 ms in a program like this one (a plain libgit2 loop over 2,000
    // tree lookups took 28 s the first time and 1.4 s the second), and the first route to read would pay for it.
    rig.both(|d| {
        if cold {
            // The trees are read (the cost of reading a loose tree for the first time is the same for both routes and
            // would hide what is measured), the blobs are not: the lookup of each restored blob is what the engine must
            // not pay for.
            let repo = git2::Repository::open(d).unwrap();
            let head = repo.head().unwrap().peel_to_tree().unwrap();
            head.walk(git2::TreeWalkMode::PreOrder, |_, _| git2::TreeWalkResult::Ok).unwrap();
            return;
        }
        let repo = git2::Repository::open(d).unwrap();
        let odb = repo.odb().unwrap();
        let mut ids = Vec::new();
        odb.foreach(|id| {
            ids.push(*id);
            true
        })
        .unwrap();
        for id in ids {
            let _ = odb.read(id);
        }
    });
    let names: Vec<String> = old.iter().chain(fresh.iter()).cloned().collect();
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    let changes = rig.changes(&all);
    let git_location = location(&rig.pair.git);
    let native_location = location(&rig.pair.native);
    let orders: &[&str] = if cold { &["native first"] } else { &["native first", "git first"] };
    for order in orders.iter().copied() {
        within_the_bound(|_| {
            let run_git = || {
                let started = Instant::now();
                rig.oracle.unstage(&git_location, &changes).unwrap();
                started.elapsed()
            };
            let run_native = || {
                sgd_core::native_write::marks::start();
                let started = Instant::now();
                rig.native.unstage_cancellable(&native_location, &changes, &Cancel::new()).unwrap();
                (started.elapsed(), sgd_core::native_write::marks::take())
            };
            let (git_time, (native_time, steps)) = if order == "native first" {
                let native = run_native();
                (run_git(), native)
            } else {
                (run_git(), run_native())
            };
            let row = format!(
                "unstage {} added + {count} modified ({}{}), {order}: git {:.2}s, engine {:.2}s ({:.2}x; ms: {steps})",
                fresh.len(),
                if packed { "packed" } else { "loose" },
                if cold { ", cold" } else { "" },
                git_time.as_secs_f64(),
                native_time.as_secs_f64(),
                native_time.as_secs_f64() / git_time.as_secs_f64(),
            );
            assert_eq!(git_ok(&rig.pair.git, &["ls-files", "-s"]), git_ok(&rig.pair.native, &["ls-files", "-s"]));
            assert_eq!(git_ok(&rig.pair.git, &["write-tree"]), git_ok(&rig.pair.native, &["write-tree"]));
            rig.both(|d| {
                git_ok(d, &["add", "-A"]);
            });
            (row, git_time, native_time)
        });
    }
}

#[test]
fn unstage_all_with_2000_and_2000_files() {
    measure_unstage(2_000);
}

#[test]
#[ignore = "the 5,000 + 5,000 timing is part of the evidence run"]
fn unstage_all_with_5000_and_5000_files() {
    measure_unstage(5_000);
}

/// Sets the modification time of `path` to `seconds_ago` seconds before now.
fn age(path: &Path, seconds_ago: u64) {
    let when = std::time::SystemTime::now() - Duration::from_secs(seconds_ago);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
}

/// Every entry of `count` tracked files racy (the index file is older than the files), then one more file staged: Git
/// smudges a racy entry only after its stat data still match, and the engine does the same. The review measured 87 s
/// against Git's 4 s for 6,000 files when the engine read every one of them (and commit 91 s against 4 s).
fn measure_racy(count: usize) {
    let rig = Rig::empty(&format!("timing_racy_{count}"));
    let names = files(count);
    rig.both(|d| fill(d, &names));
    rig.commit_all("many files", T0 + 10);
    racy_rounds(&rig, &names, count, "files written by the test", Some(-30));
}

/// The same with files dated after the index file (a clock that was ahead, a file restored from a backup): every entry
/// is racy for libgit2 too, which compared each of them with its file on every write (12x Git for 1,000 files, 24x for
/// 6,000, in the review).
fn measure_racy_future_dated(count: usize) {
    let rig = Rig::empty(&format!("timing_racy_future_{count}"));
    let names = files(count);
    rig.both(|d| fill(d, &names));
    rig.commit_all("many files", T0 + 10);
    racy_rounds(&rig, &names, count, "files dated an hour ahead", Some(3600));
}

/// The same, in two checkouts that `git clone` made (Git's own checkout wrote their files and its index). The review
/// measured 2.2-5.9x Git here against 0.6-0.7x for files the test wrote.
fn measure_racy_after_clone(count: usize) {
    let sb = Sandbox::new(&format!("timing_racy_clone_{count}"));
    let names = files(count);
    let upstream = sb.path("upstream");
    std::fs::create_dir_all(&upstream).unwrap();
    git_ok(&upstream, &["init", "-q", "--initial-branch=main"]);
    git_ok(&upstream, &["config", "user.name", COMMITTER.0]);
    git_ok(&upstream, &["config", "user.email", COMMITTER.1]);
    git_ok(&upstream, &["config", "core.autocrlf", "false"]);
    fill(&upstream, &names);
    git_ok(&upstream, &["add", "-A"]);
    git_dated_ok(&upstream, T0 + 10, &["commit", "-q", "-m", "many files"]);
    let pair = Pair { git: sb.path("git"), native: sb.path("native") };
    for copy in [&pair.git, &pair.native] {
        git_ok(&sb.root, &["clone", "-q", "--no-hardlinks", upstream.to_str().unwrap(), copy.to_str().unwrap()]);
        git_ok(copy, &["config", "user.name", COMMITTER.0]);
        git_ok(copy, &["config", "user.email", COMMITTER.1]);
    }
    let rig = Rig { sb, pair, oracle: oracle(), native: native() };
    racy_rounds(&rig, &names, count, "files checked out by git clone", None);
}

/// `file_time` is where the files' modification time is set, in seconds from now (a negative one is in the past); None
/// leaves the files as the checkout wrote them, a few seconds old, and only the index file is made older than they are
/// (nothing then opens a file before the engine and Git do, as after a checkout by another Git).
fn racy_rounds(rig: &Rig, names: &[String], count: usize, made_by: &str, file_time: Option<i64>) {
    let git_location = location(&rig.pair.git);
    let native_location = location(&rig.pair.native);
    for order in ["git first", "native first"] {
        within_the_bound(|number| {
            let extra = format!("extra-{}-{number}.txt", order.replace(' ', "-"));
            rig.both(|d| write(d, &extra, "one more file\n"));
            // the files are as new as the index, and then the index looks old: every entry is racy
            match file_time {
                Some(file_time) => {
                    rig.both(|d| {
                        let index = d.join(".git").join("index");
                        age(&index, 120);
                        for name in names {
                            let file = d.join(name);
                            let now = std::time::SystemTime::now();
                            let when = if file_time < 0 {
                                now - Duration::from_secs(file_time.unsigned_abs())
                            } else {
                                now + Duration::from_secs(file_time as u64)
                            };
                            std::fs::File::options().write(true).open(&file).unwrap().set_modified(when).unwrap();
                        }
                    });
                    // (the entries record the old times of the files: a status brings them up to date, as it would in the app)
                    rig.both(|d| {
                        git_ok(d, &["update-index", "--really-refresh"]);
                        age(&d.join(".git").join("index"), 120);
                    });
                }
                None => rig.both(|d| age(&d.join(".git").join("index"), 3600)),
            }
            let change = rig.changes(&[extra.as_str()]);
            let run_git = || {
                let started = Instant::now();
                rig.oracle.stage(&git_location, &change).unwrap();
                started.elapsed()
            };
            let run_native = || {
                sgd_core::native_write::marks::start();
                let started = Instant::now();
                rig.native.stage_cancellable(&native_location, &change, &Cancel::new()).unwrap();
                (started.elapsed(), sgd_core::native_write::marks::take())
            };
            let (git_time, (native_time, steps)) = if order == "git first" {
                (run_git(), run_native())
            } else {
                let native = run_native();
                (run_git(), native)
            };
            let row = format!(
                "{count} tracked files all racy ({made_by}), stage one more, {order}: git {:.2}s, engine {:.2}s ({:.2}x; ms: {steps})",
                git_time.as_secs_f64(),
                native_time.as_secs_f64(),
                native_time.as_secs_f64() / git_time.as_secs_f64()
            );
            assert_eq!(git_ok(&rig.pair.git, &["ls-files", "-s"]), git_ok(&rig.pair.native, &["ls-files", "-s"]));
            (row, git_time, native_time)
        });
    }
}

#[test]
fn stage_one_file_with_2000_racy_entries() {
    measure_racy(2_000);
}

#[test]
#[ignore = "the 6,000-file timing is part of the evidence run"]
fn stage_one_file_with_6000_racy_entries() {
    measure_racy(6_000);
}

#[test]
fn stage_one_file_with_1000_future_dated_entries() {
    measure_racy_future_dated(1_000);
}

#[test]
#[ignore = "the 6,000-file timing is part of the evidence run"]
fn stage_one_file_with_6000_future_dated_entries() {
    measure_racy_future_dated(6_000);
}

#[test]
fn stage_one_file_with_2000_racy_entries_after_a_clone() {
    measure_racy_after_clone(2_000);
}

#[test]
#[ignore = "the 6,000-file timing is part of the evidence run"]
fn stage_one_file_with_6000_racy_entries_after_a_clone() {
    measure_racy_after_clone(6_000);
}

#[test]
fn unstage_all_with_2000_and_2000_files_from_a_pack() {
    measure_unstage_with(2_000, true, false);
}

#[test]
#[ignore = "the 5,000 + 5,000 timing is part of the evidence run"]
fn unstage_all_with_5000_and_5000_files_from_a_pack() {
    measure_unstage_with(5_000, true, false);
}

#[test]
fn unstage_3000_modified_files_read_for_the_first_time() {
    measure_unstage_with(3_000, false, true);
}

#[test]
fn unstage_3000_modified_files_from_a_pack_read_for_the_first_time() {
    measure_unstage_with(3_000, true, true);
}

#[test]
#[ignore = "the 5,000 + 5,000 timing is part of the evidence run"]
fn unstage_5000_modified_files_read_for_the_first_time() {
    measure_unstage_with(5_000, false, true);
}

/// The realistic racy case: the app's own switch of `count` files writes them all in a few seconds and the index at the
/// end, so the last files are racy, and a stage and a commit follow at once. Both routes are timed after the same switch.
fn measure_after_a_switch(count: usize) {
    within_the_bound(|number| after_a_switch(count, number));
}

/// One pass: its row, and the times of the step that is judged (the commit, unless the stage was the slow one).
fn after_a_switch(count: usize, number: usize) -> (String, Duration, Duration) {
    let rig = Rig::empty(&format!("timing_switch_{count}_{number}"));
    let names = files(count);
    rig.both(|d| fill(d, &names));
    rig.commit_all("one", T0 + 10);
    rig.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "other"]);
        for (n, name) in names.iter().enumerate() {
            std::fs::write(d.join(name), format!("file number {n} on the other branch\nsecond line {}\n", n * 7))
                .unwrap();
        }
    });
    rig.commit_all("two", T0 + 20);
    let git_location = location(&rig.pair.git);
    let native_location = location(&rig.pair.native);
    let started = Instant::now();
    git_ok(&rig.pair.git, &["switch", "-q", "main"]);
    let git_switch = started.elapsed();
    let started = Instant::now();
    sgd_core::native_write::switch_branch(&native(), &native_location, "main", &Cancel::new()).expect("switch");
    let native_switch = started.elapsed();
    rig.both(|d| write(d, "extra.txt", "one more file\n"));
    let change = rig.changes(&["extra.txt"]);
    let started = Instant::now();
    rig.oracle.stage(&git_location, &change).unwrap();
    let git_stage = started.elapsed();
    sgd_core::native_write::marks::start();
    let started = Instant::now();
    rig.native.stage_cancellable(&native_location, &change, &Cancel::new()).unwrap();
    let native_stage = started.elapsed();
    let stage_steps = sgd_core::native_write::marks::take();
    let started = Instant::now();
    git_dated_ok(&rig.pair.git, T0 + 30, &["commit", "-q", "-m", "three"]);
    let git_commit = started.elapsed();
    sgd_core::native_write::marks::start();
    let started = Instant::now();
    native_dated(T0 + 30).commit(&native_location, "three", None, None, &Cancel::new()).expect("commit");
    let native_commit = started.elapsed();
    let commit_steps = sgd_core::native_write::marks::take();
    let row = |what: &str, git: Duration, native: Duration| {
        format!(
            "{count} files switched by each route, then {what}: git {:.2}s, engine {:.2}s ({:.2}x)",
            git.as_secs_f64(),
            native.as_secs_f64(),
            native.as_secs_f64() / git.as_secs_f64()
        )
    };
    let rows = [
        row("the switch itself", git_switch, native_switch),
        row("stage one file", git_stage, native_stage),
        row("commit", git_commit, native_commit),
    ];
    assert_eq!(git_ok(&rig.pair.git, &["ls-files", "-s"]), git_ok(&rig.pair.native, &["ls-files", "-s"]));
    let row = format!("{} (ms of the stage: {stage_steps}; of the commit: {commit_steps})", rows.join("; "));
    if over(git_stage, native_stage) { (row, git_stage, native_stage) } else { (row, git_commit, native_commit) }
}

#[test]
fn stage_and_commit_after_a_switch_of_2000_files() {
    measure_after_a_switch(2_000);
}

#[test]
#[ignore = "the 6,000-file timing is part of the evidence run"]
fn stage_and_commit_after_a_switch_of_6000_files() {
    measure_after_a_switch(6_000);
}

/// PROBE, not for joining: stage and unstage of 2,000 files 40 times each, by Git and by the engine in turns. Every pass over
/// 300 ms of ours (with its steps) and over 1,000 ms of Git's is printed, and the median and the largest time of each side.
fn outliers(neighbour: bool) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    const ROUNDS: usize = 40;
    let what = if neighbour { "beside a thread that writes files" } else { "alone" };
    let rig = Rig::empty(if neighbour { "outliers_beside" } else { "outliers_alone" });
    let old = files(1_000);
    let fresh: Vec<String> = (0..1_000).map(|n| format!("new{:03}/sub{}/added{n}.txt", n % 400, n % 7)).collect();
    rig.both(|d| fill(d, &old));
    rig.commit_all("old files", T0 + 10);
    let names: Vec<String> = old.iter().chain(&fresh).cloned().collect();
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    let (git_location, native_location) = (location(&rig.pair.git), location(&rig.pair.native));
    let (stop, written) = (AtomicBool::new(false), AtomicUsize::new(0));
    let folder = rig.sb.path("neighbour");
    std::thread::scope(|scope| {
        if neighbour {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    for n in 0..4_000usize {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let dir = folder.join(format!("d{}", n % 100));
                        let _ = std::fs::create_dir_all(&dir);
                        std::fs::write(dir.join(format!("f{n}")), format!("the neighbour's file {n}\n")).unwrap();
                        written.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = std::fs::remove_dir_all(&folder);
                }
            });
        }
        // [stage, unstage][Git, ours]
        let mut times: [[Vec<f64>; 2]; 2] = Default::default();
        for round in 0..ROUNDS {
            rig.both(|d| {
                for (n, name) in names.iter().enumerate() {
                    let path = d.join(name);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, format!("file {n} of round {round}\n")).unwrap();
                }
            });
            for (step, name) in ["stage", "unstage"].into_iter().enumerate() {
                let changes = rig.changes(&all);
                for side in if round % 2 == 0 { [0, 1] } else { [1, 0] } {
                    sgd_core::native_write::marks::start();
                    let started = Instant::now();
                    match (side, step) {
                        (0, 0) => rig.oracle.stage(&git_location, &changes).unwrap(),
                        (0, _) => rig.oracle.unstage(&git_location, &changes).unwrap(),
                        (_, 0) => rig.native.stage_cancellable(&native_location, &changes, &Cancel::new()).unwrap(),
                        _ => rig.native.unstage_cancellable(&native_location, &changes, &Cancel::new()).unwrap(),
                    }
                    let took = started.elapsed().as_secs_f64() * 1000.0;
                    let steps = sgd_core::native_write::marks::take();
                    times[step][side].push(took);
                    if took > [1000.0, 300.0][side] || steps.contains("refused") {
                        let who = ["git", "engine"][side];
                        evidence("outlier", format!("{what}, round {round}, {name}, {who}: {took:.0} ms ({steps})"));
                    }
                }
                assert_eq!(git_ok(&rig.pair.git, &["ls-files", "-s"]), git_ok(&rig.pair.native, &["ls-files", "-s"]));
            }
        }
        stop.store(true, Ordering::Relaxed);
        for (step, name) in ["stage", "unstage"].into_iter().enumerate() {
            for (side, who) in ["git", "engine"].into_iter().enumerate() {
                let mut of = times[step][side].clone();
                of.sort_by(f64::total_cmp);
                let over = of.iter().filter(|time| **time > 300.0).count();
                evidence(
                    "outliers",
                    format!(
                        "{what}: {name} of 2,000 files, {who}: median {:.0} ms, largest {:.0}, over 300 ms {over} of {ROUNDS}",
                        of[ROUNDS / 2],
                        of[ROUNDS - 1]
                    ),
                );
            }
        }
    });
    evidence("outliers", format!("{what}: the neighbour wrote {} files", written.load(Ordering::Relaxed)));
}

#[test]
#[ignore = "a probe"]
fn outliers_1_alone() {
    outliers(false);
}

#[test]
#[ignore = "a probe"]
fn outliers_2_beside_a_neighbour() {
    outliers(true);
}
