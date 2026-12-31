//! Clone speed over the local HTTP server: the engine's clone (an empty repository and the engine's fetch), the same clone
//! through libgit2's own clone (what the engine did before), and `git clone`, interleaved, at two sizes. Not a test of
//! behaviour: `#[ignore]`, run by hand with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 cargo test --test native_clone_bench --
//! --ignored --nocapture`. The "old" rounds read SGD_BENCH_OLD_CLONE, which only a build with a temporary switch in
//! `native_clone` (libgit2's `clone_to_stage` instead of `clone_by_fetch`) reads: in a normal build they measure the same
//! clone as "new".
#![cfg(windows)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, init, oracle_command, run_git, serial, timed_command};
use sgd_core::{Cancel, Git};
use std::io::Write;
use std::process::Stdio;
use std::time::Instant;

fn build(bare: &std::path::Path, files: usize, attributes: Option<&str>) {
    build_with(bare, files, attributes, false);
}

/// `keywords`: every file holds an `$Id$` line and some of its line ends are CRLF, so rules that convert have work on all of them.
fn build_with(bare: &std::path::Path, files: usize, attributes: Option<&str>, keywords: bool) {
    let mut child =
        oracle_command(bare).args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().expect("start fast-import");
    let mut input = Vec::new();
    let message = "many files";
    write!(
        input,
        "commit refs/heads/main\ncommitter T <t@example.com> 1700000000 +0000\ndata {}\n{message}\n",
        message.len()
    )
    .unwrap();
    if let Some(text) = attributes {
        write!(input, "M 100644 inline .gitattributes\ndata {}\n{text}\n", text.len()).unwrap();
    }
    for number in 0..files {
        let body = if keywords {
            let ending = if number % 3 == 0 { "\r\n" } else { "\n" };
            format!("file number {number}{ending}$Id$\n{}{ending}", "x".repeat(60 + number % 90))
        } else {
            format!("file number {number}\n{}\n", "x".repeat(60 + number % 90))
        };
        write!(
            input,
            "M 100644 inline d{:03}/s{:02}/f{number}.txt\ndata {}\n{body}\n",
            number % 100,
            number % 7,
            body.len()
        )
        .unwrap();
    }
    child.stdin.take().unwrap().write_all(&input).unwrap();
    assert!(child.wait().unwrap().success());
}

fn seconds(since: Instant) -> f64 {
    since.elapsed().as_secs_f64()
}

#[test]
#[ignore]
fn clone_speed() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("clone_bench");
    let engine = Git::native(harness::engine_variables());
    for files in [6000usize, 20000] {
        let name = format!("bench{files}");
        let server = harness::backend(&name, &[]);
        let bare = server.bare(&name);
        build(&bare, files, None);
        run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let address = format!("http://127.0.0.1:{}/{name}.git", server.port);
        let (mut fresh, mut old, mut git) = (Vec::new(), Vec::new(), Vec::new());
        for round in 0..4 {
            for which in ["new", "old", "git"] {
                let target = scratch.path(&format!("c{files}-{round}-{which}"));
                let started = Instant::now();
                match which {
                    "git" => {
                        let status = timed_command(&scratch.path(""))
                            .args(["clone", "--quiet", &address, target.to_str().unwrap()])
                            .status()
                            .unwrap();
                        assert!(status.success());
                    }
                    other => {
                        // SAFETY: the bench takes turns with itself and runs no other test.
                        unsafe {
                            if other == "old" {
                                std::env::set_var("SGD_BENCH_OLD_CLONE", "1");
                            } else {
                                std::env::remove_var("SGD_BENCH_OLD_CLONE");
                            }
                        }
                        engine
                            .clone_repository(&address, &target, &Cancel::new(), None)
                            .unwrap_or_else(|error| panic!("{other}: {error:#}"));
                    }
                }
                let took = seconds(started);
                match which {
                    "new" => fresh.push(took),
                    "old" => old.push(took),
                    _ => git.push(took),
                }
                println!("BENCH files={files} round={round} {which} {took:.2}s");
                let _ = std::fs::remove_dir_all(&target);
            }
        }
        // the first round of each size warms the server's and the disk's caches: it is shown but not counted
        let median = |values: &[f64]| {
            let mut rest: Vec<f64> = values[1..].to_vec();
            rest.sort_by(|a, b| a.partial_cmp(b).unwrap());
            rest[rest.len() / 2]
        };
        println!(
            "BENCH-SUMMARY files={files} median(rounds 1-3): new {:.2}s, old {:.2}s, git {:.2}s, new/git {:.2}, old/git {:.2}",
            median(&fresh),
            median(&old),
            median(&git),
            median(&fresh) / median(&git),
            median(&old) / median(&git)
        );
    }
}

/// Where the time of one engine clone goes: when each phase the progress callback names starts.
#[test]
#[ignore]
fn clone_phases() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("clone_phases");
    let engine = Git::native(harness::engine_variables());
    let files = 20000;
    let name = "phases20000";
    let server = harness::backend(name, &[]);
    let bare = server.bare(name);
    build(&bare, files, None);
    run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let address = format!("http://127.0.0.1:{}/{name}.git", server.port);
    for which in ["new", "old"] {
        unsafe {
            if which == "old" {
                std::env::set_var("SGD_BENCH_OLD_CLONE", "1");
            } else {
                std::env::remove_var("SGD_BENCH_OLD_CLONE");
            }
        }
        let target = scratch.path(&format!("p-{which}"));
        let started = Instant::now();
        let last = std::cell::RefCell::new(String::new());
        let marks = std::cell::RefCell::new(Vec::<(String, f64)>::new());
        let report = |progress: sgd_core::Progress| {
            let mut last = last.borrow_mut();
            if *last != progress.phase {
                *last = progress.phase.clone();
                marks.borrow_mut().push((progress.phase, started.elapsed().as_secs_f64()));
            }
        };
        engine.clone_repository_noticing(&address, &target, Some(&report), &Cancel::new(), None).unwrap();
        println!("PHASES {which}: total {:.2}s", started.elapsed().as_secs_f64());
        for (phase, at) in marks.borrow().iter() {
            println!("PHASES   {at:7.2}s  {phase}");
        }
        let _ = std::fs::remove_dir_all(&target);
    }
}

// ---- where the time of a checkout goes (an ignored measurement for the recommendation) -----------------------------------

fn timed<T>(label: &str, body: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = body();
    println!("PIECE {label}: {:.2}s", seconds(started));
    value
}

fn text(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// (mode, oid, path) of every file of `main`, from `git ls-tree -r`.
fn listing(bare: &std::path::Path) -> Vec<(git2::Oid, String)> {
    run_git(bare, &["ls-tree", "-r", "main"])
        .lines()
        .filter_map(|line| {
            let (meta, path) = line.split_once('\t')?;
            let id = meta.split(' ').nth(2)?;
            Some((git2::Oid::from_str(id).ok()?, path.to_string()))
        })
        .collect()
}

/// A clone of `bare` with nothing checked out (the pack as Git keeps it), in a folder of its own.
fn no_checkout(scratch: &Scratch, bare: &std::path::Path, name: &str) -> std::path::PathBuf {
    let target = scratch.path(name);
    run_git(&scratch.path(""), &["clone", "--no-checkout", "--quiet", "--no-hardlinks", &text(bare), &text(&target)]);
    target
}

fn read_all(repo_path: &std::path::Path, ids: &[(git2::Oid, String)]) -> usize {
    let repo = git2::Repository::open(repo_path).unwrap();
    let odb = repo.odb().unwrap();
    let mut total = 0;
    for (id, _) in ids {
        total += odb.read(*id).unwrap().len();
    }
    total
}

#[test]
#[ignore]
fn checkout_pieces() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("checkout_pieces");
    let files = 20000;
    let server = harness::backend("pieces", &[]);
    let bare = server.bare("pieces");
    build(&bare, files, None);
    run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    run_git(&bare, &["repack", "-a", "-d", "-q"]);
    let ids = listing(&bare);
    println!("PIECE fixture: {} files, pack {} bytes", ids.len(), pack_bytes(&bare));

    // 1. every blob out of the pack
    let source = no_checkout(&scratch, &bare, "src");
    for round in 0..2 {
        timed(&format!("1a libgit2 odb read all, defaults (round {round})"), || read_all(&source, &ids));
        unsafe { git2::opts::strict_hash_verification(false) }; // SAFETY: the measurement runs alone
        timed(&format!("1a libgit2 odb read all, strict hash verification off (round {round})"), || {
            read_all(&source, &ids)
        });
        unsafe { git2::opts::strict_hash_verification(true) }; // SAFETY: the measurement runs alone
        // SAFETY: the measurement runs alone.
        unsafe {
            git2::opts::set_cache_max_size(1024 * 1024 * 1024).unwrap();
            git2::opts::set_cache_object_limit(git2::ObjectType::Blob, 1024 * 1024).unwrap();
        }
        timed(&format!("1a libgit2 odb read all, cache 1 GiB and blobs cached (round {round})"), || {
            read_all(&source, &ids)
        });
        unsafe {
            git2::opts::set_cache_max_size(256 * 1024 * 1024).unwrap();
            git2::opts::set_cache_object_limit(git2::ObjectType::Blob, 0).unwrap();
        }
        timed(&format!("1b git cat-file --batch, all blobs (round {round})"), || {
            let mut child = timed_command(&source)
                .args(["cat-file", "--batch"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            let names: Vec<String> = ids.iter().map(|(id, _)| format!("{id}\n")).collect();
            let writer = std::thread::spawn(move || {
                for name in names {
                    stdin.write_all(name.as_bytes()).unwrap();
                }
            });
            let mut out = child.stdout.take().unwrap();
            std::io::copy(&mut out, &mut std::io::sink()).unwrap();
            writer.join().unwrap();
            child.wait().unwrap();
        });
    }

    // 2. the floor: the same bytes into new files
    let repo = git2::Repository::open(&source).unwrap();
    let odb = repo.odb().unwrap();
    let blobs: Vec<(Vec<u8>, &String)> =
        ids.iter().map(|(id, path)| (odb.read(*id).unwrap().data().to_vec(), path)).collect();
    for threads in [1usize, 4, 8] {
        let root = scratch.path(&format!("floor{threads}"));
        timed(&format!("2 fs::write of {} new files, {threads} thread(s), folders included", blobs.len()), || {
            let mut folders = std::collections::BTreeSet::new();
            for (_, path) in &blobs {
                if let Some((folder, _)) = path.rsplit_once('/') {
                    folders.insert(folder.to_string());
                }
            }
            for folder in &folders {
                std::fs::create_dir_all(root.join(folder)).unwrap();
            }
            let chunk = blobs.len().div_ceil(threads);
            std::thread::scope(|scope| {
                for part in blobs.chunks(chunk) {
                    let root = &root;
                    scope.spawn(move || {
                        for (bytes, path) in part {
                            std::fs::write(root.join(path.as_str()), bytes).unwrap();
                        }
                    });
                }
            });
        });
    }

    // 5. an index for the files just written: entries from the bytes and the stat of each file (no hashing again)
    let floor = scratch.path("floor4");
    {
        let target = no_checkout(&scratch, &bare, "indexonly");
        let repo = git2::Repository::open(&target).unwrap();
        timed("5 index of 20000 entries from fs stat data + git2 Index::add + write", || {
            let mut index = repo.index().unwrap();
            for (id, path) in &ids {
                let meta = std::fs::metadata(floor.join(path)).unwrap();
                let modified = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap();
                let time = git2::IndexTime::new(modified.as_secs() as i32, modified.subsec_nanos());
                let entry = git2::IndexEntry {
                    ctime: time,
                    mtime: time,
                    dev: 0,
                    ino: 0,
                    mode: 0o100644,
                    uid: 0,
                    gid: 0,
                    file_size: meta.len() as u32,
                    id: *id,
                    flags: path.len().min(0xfff) as u16,
                    flags_extended: 0,
                    path: path.as_bytes().to_vec(),
                };
                index.add(&entry).unwrap();
            }
            index.write().unwrap();
        });
    }

    // 3. libgit2's checkout of a fresh tree, with the clone's options and without parts of them
    for (label, variant) in [
        ("A clone's options (safe, recreate_missing)", 0),
        ("B A with strict hash verification off", 1),
        ("C A with filters disabled", 2),
        ("D force", 3),
        ("E git checkout -f (reference)", 4),
        ("A again", 0),
    ] {
        let target = no_checkout(&scratch, &bare, &format!("co{variant}-{label_len}", label_len = label.len()));
        let repo = git2::Repository::open(&target).unwrap();
        timed(&format!("3 checkout {label}"), || match variant {
            4 => {
                let status = timed_command(&target).args(["checkout", "-q", "-f", "main"]).status().unwrap();
                assert!(status.success());
            }
            other => {
                let mut options = git2::build::CheckoutBuilder::new();
                match other {
                    3 => {
                        options.force();
                    }
                    _ => {
                        options.safe().recreate_missing(true);
                    }
                }
                if other == 2 {
                    options.disable_filters(true);
                }
                if other == 1 {
                    unsafe { git2::opts::strict_hash_verification(false) }; // SAFETY: the measurement runs alone
                }
                repo.checkout_head(Some(&mut options)).unwrap();
                unsafe { git2::opts::strict_hash_verification(true) }; // SAFETY: the measurement runs alone
            }
        });
        let _ = std::fs::remove_dir_all(&target);
    }
}

fn pack_bytes(bare: &std::path::Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(bare.join("objects").join("pack")) {
        for entry in entries.flatten() {
            if entry.path().extension().is_some_and(|extension| extension == "pack") {
                total += entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            }
        }
    }
    total
}

/// 4 and 6: the engine's whole clone and Git's, with the time of the last "Updating files" report (the end of libgit2's
/// checkout; what follows is the attribute pass), on a fixture with no attributes and with `* text=auto`.
#[test]
#[ignore]
fn clone_with_attributes() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("clone_attrs");
    let engine = Git::native(harness::engine_variables());
    for (label, attributes) in [("none", None), ("text=auto", Some("* text=auto\n"))] {
        let name = format!("attrs-{}", label.replace('=', "-"));
        let server = harness::backend(&name, &[]);
        let bare = server.bare(&name);
        build(&bare, 20000, attributes);
        run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        run_git(&bare, &["repack", "-a", "-d", "-q"]);
        let address = format!("http://127.0.0.1:{}/{name}.git", server.port);
        for round in 0..2 {
            let target = scratch.path(&format!("e-{label}-{round}").replace('=', "-"));
            let started = Instant::now();
            let last = std::cell::Cell::new(0.0f64);
            let first = std::cell::Cell::new(f64::NAN);
            let report = |progress: sgd_core::Progress| {
                if progress.phase == "Updating files" {
                    if first.get().is_nan() {
                        first.set(started.elapsed().as_secs_f64());
                    }
                    last.set(started.elapsed().as_secs_f64());
                }
            };
            engine.clone_repository_noticing(&address, &target, Some(&report), &Cancel::new(), None).unwrap();
            println!(
                "PIECE attrs={label} round {round}: engine clone total {:.2}s; checkout from {:.2}s to {:.2}s; after it (attribute pass) {:.2}s",
                seconds(started),
                first.get(),
                last.get(),
                seconds(started) - last.get()
            );
            let _ = std::fs::remove_dir_all(&target);
            let target = scratch.path(&format!("g-{label}-{round}").replace('=', "-"));
            let started = Instant::now();
            let status = timed_command(&scratch.path(""))
                .args(["clone", "--quiet", &address, target.to_str().unwrap()])
                .status()
                .unwrap();
            assert!(status.success());
            println!("PIECE attrs={label} round {round}: git clone total {:.2}s", seconds(started));
            let _ = std::fs::remove_dir_all(&target);
        }
    }
}

/// The numbers of the clone-speed table: the engine's clone against `git clone`, interleaved, `SGD_BENCH_ROUNDS` rounds
/// (default 3) at 6,000 and 20,000 files, with no attributes, with `* text=auto` and with rules that convert every file
/// (`* text eol=crlf`, `ident` below the folders `s00` to `s02`, `$Id$` lines and mixed line ends in the files).
#[test]
#[ignore]
fn clone_matrix() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("clone_matrix");
    let engine = Git::native(harness::engine_variables());
    let rounds: usize = std::env::var("SGD_BENCH_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(3);
    let sizes: Vec<usize> = std::env::var("SGD_BENCH_SIZES")
        .ok()
        .map(|text| text.split(',').filter_map(|part| part.parse().ok()).collect())
        .unwrap_or_else(|| vec![6000, 20000]);
    let fixtures: [(&str, Option<&str>, bool); 3] = [
        ("none", None, false),
        ("text=auto", Some("* text=auto\n"), false),
        ("convert-all", Some("* text eol=crlf\nd*/s00/* ident\nd*/s01/* ident\nd*/s02/* ident\n"), true),
    ];
    for files in sizes {
        for (label, attributes, keywords) in fixtures {
            let name = format!("matrix{files}-{}", label.replace('=', "-"));
            let server = harness::backend(&name, &[]);
            let bare = server.bare(&name);
            build_with(&bare, files, attributes, keywords);
            run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            run_git(&bare, &["repack", "-a", "-d", "-q"]);
            let address = format!("http://127.0.0.1:{}/{name}.git", server.port);
            let (mut ours, mut theirs) = (Vec::new(), Vec::new());
            for round in 0..rounds {
                let target = scratch.path(&format!("e{files}-{round}-{}", label.replace('=', "-")));
                let started = Instant::now();
                engine.clone_repository_noticing(&address, &target, None, &Cancel::new(), None).unwrap();
                ours.push(seconds(started));
                let _ = std::fs::remove_dir_all(&target);
                let target = scratch.path(&format!("g{files}-{round}-{}", label.replace('=', "-")));
                let started = Instant::now();
                let status = timed_command(&scratch.path(""))
                    .args(["clone", "--quiet", &address, target.to_str().unwrap()])
                    .status()
                    .unwrap();
                assert!(status.success());
                theirs.push(seconds(started));
                let _ = std::fs::remove_dir_all(&target);
                println!(
                    "MATRIX files={files} attrs={label} round {round}: engine {:.2}s, git {:.2}s, ratio {:.2}",
                    ours[round],
                    theirs[round],
                    ours[round] / theirs[round]
                );
            }
            let median = |values: &[f64]| {
                let mut sorted = values.to_vec();
                sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
                sorted[sorted.len() / 2]
            };
            println!(
                "MATRIX-SUMMARY files={files} attrs={label}: median engine {:.2}s, git {:.2}s, pairs={rounds} ratio {:.2}{}",
                median(&ours),
                median(&theirs),
                median(&ours) / median(&theirs),
                if rounds < 9 { " (functional run, not a measurement)" } else { "" }
            );
        }
    }
}
