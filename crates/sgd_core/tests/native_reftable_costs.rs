//! What reading a repository with a reftable costs, beside the same repository with files and beside Git: opening, the
//! status, the branch list and the first page of the history, with 1 branch and with 20,000. A measurement, never run by the
//! functional commands:
//!
//! `cargo test -p sgd_core --profile dev-opt --test native_reftable_costs -- --ignored --nocapture`
//!
//! Each round runs every reader once, in an order that turns, `SGD_ROUNDS` (31) times; the medians are printed. Ours
//! is a new `Git` value for each read, in this process; Git's is one program, its start included.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{Sandbox, run, run_input};
use formats::Kind;
use std::path::Path;
use std::time::{Duration, Instant};

fn median(times: &mut [Duration]) -> f64 {
    times.sort();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

fn by_git(repo: &Path, args: &[&str]) -> usize {
    let mut command = common::command();
    command.current_dir(repo).env("GIT_OPTIONAL_LOCKS", "0").args(args);
    let output = command.envs(common::as_installed::variables().iter().cloned()).output().unwrap();
    assert!(output.status.success(), "{args:?}");
    output.stdout.iter().filter(|byte| **byte == b'\n').count()
}

/// The Git command and our call for one read; both return how many lines or rows they gave.
type Read = (&'static str, &'static [&'static str], fn(&Path) -> usize);

const READS: [Read; 4] = [
    ("open", &["rev-parse", "--show-toplevel", "--absolute-git-dir", "--git-common-dir"], |repo| {
        common::native([]).open(repo).map(|_| 3).unwrap()
    }),
    ("status", &["status", "--porcelain=v2", "--branch", "--untracked-files=all"], |repo| {
        let git = common::native([]);
        git.status(&git.open(repo).unwrap()).unwrap().changes.len() + 2
    }),
    ("branches", &["for-each-ref", "--sort=refname", "--format=%(refname)%00%(worktreepath)", "refs/heads/"], |repo| {
        let git = common::native([]);
        git.read_inventory(&git.open(repo).unwrap(), None).unwrap().branches.len()
    }),
    ("history", &["log", "-100", "--decorate=no", "--format=%H%x00%P%x00%an%x00%at%x00%s", "main"], |repo| {
        let git = common::native([]);
        git.history_page(&git.open(repo).unwrap(), "main", 0, 100).unwrap().items.len()
    }),
];

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn reads_with_one_and_with_many_references() {
    let rounds: usize = std::env::var("SGD_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(31);
    let sandbox = Sandbox::new("reftable_costs");
    for count in [1, 20_000] {
        let repositories = [Kind::FilesSha1, Kind::ReftableSha1].map(|kind| {
            let repo = sandbox.path(&[&format!("{kind:?}_{count}")]);
            formats::init(kind, &repo, &[]);
            let mut stream = String::new();
            for n in 1..=300 {
                let time = 1_600_000_000 + n;
                stream.push_str(&format!("commit refs/heads/main\ncommitter A <a@example.com> {time} +0000\n"));
                stream.push_str(&format!("data 2\nc\nM 100644 inline f{}.txt\ndata 5\n{n:05}\n", n % 50));
            }
            run_input(&repo, &stream, &["fast-import", "--quiet"]);
            run(&repo, &["reset", "--quiet", "--hard", "main"]);
            let tip = run(&repo, &["rev-parse", "main"]);
            let made: String = (1..count).map(|n| format!("create refs/heads/topic/{n:05} {}\n", tip.trim())).collect();
            run_input(&repo, &made, &["update-ref", "--stdin"]);
            run(&repo, &["pack-refs", "--all"]);
            (kind, repo)
        });
        for (what, args, ours) in READS {
            let mut times = [const { Vec::new() }; 4];
            for round in 0..rounds {
                for turn in 0..4 {
                    let which = (round + turn) % 4;
                    let repo = &repositories[which / 2].1;
                    let start = Instant::now();
                    let rows = if which % 2 == 0 { by_git(repo, args) } else { ours(repo) };
                    times[which].push(start.elapsed());
                    let expected = [3, 2, count, 100][READS.iter().position(|read| read.0 == what).unwrap()];
                    assert_eq!(rows, expected, "{what}, {which}");
                }
            }
            let [a, b, c, d] = [0, 1, 2, 3].map(|which| median(&mut times[which]));
            println!(
                "EVIDENCE|reftable {what}, {count} branches, {rounds} rounds, ms: files Git {a:.2} ours {b:.2}, \
                 reftable Git {c:.2} ours {d:.2}"
            );
        }
    }
}

/// The first status of a new `Git` value, and the next ones of a value that is kept, as the app's is; right after a
/// checkout, when every file is as new as the index and has to be read again, and later.
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_first_status_and_the_next_ones() {
    let rounds: usize = std::env::var("SGD_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(31);
    let sandbox = Sandbox::new("status_costs");
    for files in [50, 5_000, 50_000] {
        let repo = sandbox.path(&[&format!("files_{files}")]);
        formats::init(Kind::FilesSha1, &repo, &[]);
        let mut stream =
            "commit refs/heads/main\ncommitter A <a@example.com> 1600000000 +0000\ndata 2\nc\n".to_string();
        for n in 0..files {
            stream.push_str(&format!("M 100644 inline d{:02}/f{n}.txt\ndata 5\n{:04}\n\n", n / 100, n));
        }
        run_input(&repo, &stream, &["fast-import", "--quiet"]);
        for settled in [false, true] {
            run(&repo, &["reset", "--quiet", "--hard", "main"]);
            if settled {
                std::thread::sleep(Duration::from_millis(1100));
                let old = std::time::SystemTime::now() - Duration::from_secs(3600);
                for n in 0..files {
                    let path = repo.join(format!("d{:02}", n / 100)).join(format!("f{n}.txt"));
                    std::fs::File::options().write(true).open(path).unwrap().set_modified(old).unwrap();
                }
                run(&repo, &["update-index", "-q", "--refresh"]);
            }
            let kept = common::native([]);
            let at = kept.open(&repo).unwrap();
            kept.status(&at).unwrap();
            let mut times = [const { Vec::new() }; 3];
            for round in 0..rounds {
                for turn in 0..3 {
                    let which = (round + turn) % 3;
                    let start = Instant::now();
                    let rows = match which {
                        0 => by_git(&repo, &["status", "--porcelain=v2", "--branch", "--untracked-files=all"]) - 2,
                        1 => {
                            let git = common::native([]);
                            git.status(&git.open(&repo).unwrap()).unwrap().changes.len()
                        }
                        _ => kept.status(&at).unwrap().changes.len(),
                    };
                    times[which].push(start.elapsed());
                    assert_eq!(rows, 0);
                }
            }
            let [a, b, c] = [0, 1, 2].map(|which| median(&mut times[which]));
            println!(
                "EVIDENCE|status, {files} files, settled {settled}, {rounds} rounds, ms: Git {a:.2}, ours first {b:.2}, \
                 ours again {c:.2}"
            );
        }
    }
}

/// One process with one engine: its first status and the next one of the checkout in `SGD_COST_REPO`, in microseconds, and
/// the most memory the process had, in KB. (A script starts programs of two versions and Git in turns.)
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn one_engine_in_a_process_of_its_own() {
    let Some(repo) = std::env::var_os("SGD_COST_REPO").map(std::path::PathBuf::from) else { return };
    // (what a program does once, and the tests' own preparation, is not a part of the first status)
    drop(common::native([]).open(&repo).unwrap());
    let start = Instant::now();
    let git = common::native([]);
    let at = git.open(&repo).unwrap();
    let rows = git.status(&at).unwrap().changes.len();
    let first = start.elapsed();
    let start = Instant::now();
    assert_eq!(git.status(&at).unwrap().changes.len(), rows);
    let next = start.elapsed();
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap_or("0 kB").trim();
    println!("ONE|{rows}|{}|{}|{}", first.as_micros(), next.as_micros(), peak.trim_end_matches(" kB"));
}

/// What reading and what hashing costs for files as a checkout has them, on 1 to 8 threads: right after a checkout a status reads
/// every file again. With `SGD_COLD_FOLDER` the files are below that folder, and the system forgets their content before each
/// round (their names and sizes stay known).
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn reading_and_hashing_on_several_threads() {
    use git2::{ObjectType, Oid};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let rounds: usize = std::env::var("SGD_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(31);
    let sandbox = Sandbox::new("hash_costs");
    for (count, size) in [(64, 5_000), (200, 5_000), (500, 5_000), (5_000, 5), (5_000, 5_000), (200, 100_000)] {
        let cold = std::env::var_os("SGD_COLD_FOLDER").map(std::path::PathBuf::from);
        let folder = match &cold {
            Some(cold) => cold.join(format!("{count}_{size}")),
            None => sandbox.path(&[&format!("{count}_{size}")]),
        };
        let files: Vec<_> = (0..count)
            .map(|n| sandbox.write(&folder, &format!("d{}/f{n}", n / 100), &format!("{n:04}\n").repeat(size / 5)))
            .collect();
        let contents: Vec<Vec<u8>> = files.iter().map(|file| std::fs::read(file).unwrap()).collect();
        type Work<'a> = &'a (dyn Fn(usize) + Sync);
        let works: [(&str, Work<'_>); 3] = [
            ("read", &|n| drop(std::fs::read(&files[n]).unwrap())),
            ("hash", &|n| _ = std::hint::black_box(Oid::hash_object(ObjectType::Blob, &contents[n]).unwrap())),
            ("both", &|n| _ = std::hint::black_box(Oid::hash_file(ObjectType::Blob, &files[n]).unwrap())),
        ];
        let threads = [1usize, 2, 3, 4, 6, 8];
        let mut times = vec![Vec::new(); works.len() * threads.len()];
        for round in 0..rounds {
            for turn in 0..times.len() {
                let which = (round + turn) % times.len();
                let (work, threads) = (works[which / threads.len()].1, threads[which % threads.len()]);
                if cold.is_some() {
                    files.iter().for_each(|file| forget_content(file));
                }
                let next = AtomicUsize::new(0);
                let go = || {
                    loop {
                        let n = next.fetch_add(1, Ordering::Relaxed);
                        if n >= count {
                            break;
                        }
                        work(n);
                    }
                };
                let start = Instant::now();
                std::thread::scope(|scope| {
                    for _ in 1..threads {
                        scope.spawn(go);
                    }
                    go();
                });
                times[which].push(start.elapsed());
            }
        }
        for (kind, (name, _)) in works.iter().enumerate() {
            let row: Vec<String> = threads
                .iter()
                .enumerate()
                .map(|(at, used)| format!("{used}: {:.2}", median(&mut times[kind * threads.len() + at])))
                .collect();
            println!("EVIDENCE|{count} files of {size} bytes, {name}, ms by threads|{}", row.join(" | "));
        }
    }
}

/// Has the system drop the file's content from its memory; it is read from the disk the next time.
fn forget_content(file: &std::path::Path) {
    let file = std::fs::File::open(file).unwrap();
    file.sync_all().unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn posix_fadvise(file: i32, offset: i64, length: i64, advice: i32) -> i32;
        }
        const DONT_NEED: i32 = 4;
        // SAFETY: a plain call with an open descriptor.
        assert_eq!(unsafe { posix_fadvise(file.as_raw_fd(), 0, 0, DONT_NEED) }, 0);
    }
}

/// What libgit2's status costs, and the half of it that a walk of our own cannot answer: the index against HEAD's tree. With the
/// index's cache tree (as Git writes it) and without: the index made again from a list.
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_index_against_heads_tree_alone() {
    let rounds: usize = std::env::var("SGD_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(31);
    for files in [50usize, 5_000, 50_000] {
        let sandbox = Sandbox::new("tree_index");
        let path = sandbox.init("repo");
        for n in 0..files {
            sandbox.write(&path, &format!("d{:03}/f{n}.txt", n / 100), &format!("{n}\n"));
        }
        sandbox.commit(&path, "files");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        run(&path, &["update-index", "-q", "--refresh"]);
        for cache_tree in [true, false] {
            if !cache_tree {
                let list = run(&path, &["ls-files", "-s"]);
                std::fs::remove_file(path.join(".git").join("index")).unwrap();
                common::run_input(&path, &list, &["update-index", "--index-info"]);
                run(&path, &["update-index", "-q", "--refresh"]);
            }
            let mut times = [const { Vec::new() }; 4];
            for _ in 0..rounds {
                let repo = git2::Repository::open(&path).unwrap();
                let tree = repo.head().unwrap().peel_to_tree().unwrap();
                let start = Instant::now();
                let index = repo.index().unwrap();
                times[0].push(start.elapsed());
                let start = Instant::now();
                assert_eq!(repo.diff_tree_to_index(Some(&tree), Some(&index), None).unwrap().deltas().len(), 0);
                times[1].push(start.elapsed());
                let start = Instant::now();
                assert_eq!(repo.diff_tree_to_index(Some(&tree), Some(&index), None).unwrap().deltas().len(), 0);
                times[2].push(start.elapsed());
                let mut options = git2::StatusOptions::new();
                options.include_untracked(false).include_ignored(false);
                let start = Instant::now();
                assert_eq!(repo.statuses(Some(&mut options)).unwrap().len(), 0);
                times[3].push(start.elapsed());
            }
            let [read, first, next, status] = times.each_mut().map(|times| median(times));
            println!(
                "EVIDENCE|{files} files, cache tree {cache_tree}|index read {read:.2} ms, tree to index first {first:.2} next {next:.2}, libgit2's whole status after them {status:.2}"
            );
        }
    }
}

/// What a refresh costs when the handles were closed since the last one (a shorter lifetime, or a release because Git replaced
/// packs), beside one that finds them open; and how long one page of the history and a search hold a handle, with all commits in
/// one pack. (The search finds nothing: it reads every commit, holding the pack from the first to the last. Both start with a new
/// handle: one that has just read the commits still has them in memory.)
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn a_refresh_after_the_handles_were_closed() {
    let rounds: usize = std::env::var("SGD_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(31);
    for (files, commits) in [(50usize, 500usize), (5_000, 5_000), (50_000, 50_000)] {
        let sandbox = Sandbox::new("handle_costs");
        let path = sandbox.init("repo");
        let mut stream = String::new();
        for n in 0..commits {
            let text = format!("change {n} of the history\n");
            stream += &format!(
                "commit refs/heads/main\ncommitter A <a@example.com> {} +0000\ndata {}\n{text}",
                1_600_000_000 + n,
                text.len()
            );
            // the files in the first commit, one of them changed in each later one
            for file in if n == 0 { 0..files } else { n % files..n % files + 1 } {
                let body = format!("{n} {file}\n");
                stream += &format!("M 100644 inline d{:03}/f{file}.txt\ndata {}\n{body}\n", file / 100, body.len());
            }
        }
        run_input(&path, &stream, &["fast-import", "--quiet"]);
        run(&path, &["reset", "--quiet", "--hard", "main"]);
        run(&path, &["repack", "-a", "-d", "-q"]);
        std::thread::sleep(Duration::from_millis(1100));
        run(&path, &["update-index", "-q", "--refresh"]);
        let git = common::native([]);
        let at = git.open(&path).unwrap();
        let tip = run(&path, &["rev-parse", "HEAD"]).trim().to_string();
        let mut times = [const { Vec::new() }; 6];
        let refresh = || {
            assert_eq!(git.status(&at).unwrap().changes.len(), 0);
            git.read_inventory(&at, None).unwrap();
        };
        for _ in 0..rounds {
            refresh();
            let mut take = |place: usize, work: &dyn Fn()| {
                let start = Instant::now();
                work();
                times[place].push(start.elapsed());
            };
            take(0, &refresh);
            git.close_repository(&at);
            take(1, &refresh);
            take(2, &|| assert!(!git.history_page(&at, &tip, 0, 200).unwrap().items.is_empty()));
            git.close_repository(&at);
            take(3, &|| assert!(!git.history_page(&at, &tip, 0, 200).unwrap().items.is_empty()));
            git.close_repository(&at);
            take(4, &|| assert!(!git.history_page(&at, &tip, commits / 200 - 1, 200).unwrap().items.is_empty()));
            git.close_repository(&at);
            take(5, &|| assert!(git.history_search_page(&at, &tip, "zebra", 0, 200).unwrap().items.is_empty()));
        }
        let [open, closed, page, page_closed, last, search] = times.each_mut().map(|times| median(times));
        println!(
            "EVIDENCE|{files} files, {commits} commits|refresh {open:.2} ms, after closing {closed:.2}|first page {page:.2}, \
             after closing {page_closed:.2}|last page {last:.2}|search of everything {search:.2}"
        );
    }
}
