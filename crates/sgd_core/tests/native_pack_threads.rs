//! A new pack is unpacked on several threads. Its files are the same to the byte as with one thread, as without this way
//! (an indexer that checks the objects' links does not take it), and as Git's `index-pack` writes them.

mod common;

use common::{Sandbox, run, run_input};
use flate2::{Compression, write::ZlibEncoder};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

unsafe extern "C" {
    /// How many deltas were unpacked this way in this process (`pack_resolve.c`).
    static mut git_pack_resolve__count: usize;
    /// How many threads were started for it, and how many can be from now on.
    static mut git_pack_resolve__started: usize;
    static mut git_pack_resolve__threads_to_be_had: i32;
}

/// The tests of this file run one after the other: they read the counter.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn count() -> usize {
    // SAFETY: a counter; nothing unpacks while it is read.
    unsafe { std::ptr::read_volatile(&raw const git_pack_resolve__count) }
}

fn started() -> usize {
    // SAFETY: as above.
    unsafe { std::ptr::read_volatile(&raw const git_pack_resolve__started) }
}

/// Files that change a little in each commit, in folders, on one line of history.
fn history(bench: &Sandbox, name: &str, commits: usize) -> PathBuf {
    let repo = bench.init(name);
    let mut lines: Vec<Vec<String>> =
        (0..6).map(|file| (0..60).map(|line| format!("file {file} line {line} {}", line * 7919)).collect()).collect();
    let mut stream = String::new();
    for number in 0..commits {
        let file = number * 5 % 6;
        let line = number * 13 % 60;
        lines[file][line] = format!("changed in {number} {}", number * 104_729);
        let text = lines[file].join("\n");
        let message = format!("number {number}");
        stream += &format!(
            "commit refs/heads/main\ncommitter P <p@example.com> {} +0000\ndata {}\n{message}\nM 100644 inline d{}/e/f{file}\n\
             data {}\n{text}\n",
            1_000_000_000 + number,
            message.len(),
            file % 3,
            text.len(),
        );
    }
    run_input(&repo, &stream, &["fast-import", "--quiet"]);
    run(&repo, &["repack", "-adfq", "--depth=30", "--window=20"]);
    repo
}

fn pack(repo: &Path, revisions: &str, options: &[&str]) -> Vec<u8> {
    let input = repo.join("revisions");
    std::fs::write(&input, revisions).unwrap();
    let mut command = common::command();
    command.arg("-C").arg(repo).args(["pack-objects", "--revs", "--stdout", "-q"]).args(options);
    let output = command.stdin(std::fs::File::open(&input).unwrap()).stderr(Stdio::inherit()).output().unwrap();
    assert!(output.status.success());
    output.stdout
}

/// The files of the only pack that came.
fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let entries = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let kept = |path: &PathBuf| path.extension().is_some_and(|end| end == "pack" || end == "idx");
    entries
        .filter(kept)
        .map(|path| (path.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap()))
        .collect()
}

/// A repository that has what `before` of `from` leads to, as single objects.
fn receiver(bench: &Sandbox, name: &str, from: &Path, before: Option<&str>) -> PathBuf {
    let repo = bench.init(name);
    if let Some(before) = before {
        let packed = pack(from, &format!("{before}\n"), &[]);
        let file = bench.path(&[&format!("{name}.pack")]);
        std::fs::write(&file, packed).unwrap();
        let status = common::command()
            .arg("-C")
            .arg(&repo)
            .args(["unpack-objects", "-q"])
            .stdin(std::fs::File::open(&file).unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }
    repo
}

/// Stores the pack as a fetch does, and returns its files and how many deltas went the new way.
fn store(repo: &Path, pack: &[u8], settings: &[(&str, &str)]) -> (BTreeMap<String, Vec<u8>>, usize) {
    for (name, value) in settings {
        run(repo, &["config", name, value]);
    }
    let before = count();
    let repo = git2::Repository::open(repo).unwrap();
    let odb = repo.odb().unwrap();
    let mut writer = odb.packwriter().unwrap();
    for part in pack.chunks(60_000) {
        writer.write_all(part).unwrap();
    }
    writer.commit().unwrap();
    drop(writer);
    (files(&repo.path().join("objects/pack")), count() - before)
}

/// The same without the new way.
fn store_checked(repo: &Path, pack: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let repo = git2::Repository::open(repo).unwrap();
    let odb = repo.odb().unwrap();
    let folder = repo.path().join("objects/pack");
    let before = count();
    let mut indexer = git2::Indexer::new(Some(&odb), &folder, 0, true).unwrap();
    indexer.write_all(pack).unwrap();
    indexer.commit().unwrap();
    assert_eq!(count(), before);
    files(&folder)
}

fn store_with_git(repo: &Path, pack: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let file = repo.join("sent.pack");
    std::fs::write(&file, pack).unwrap();
    let mut command = common::command();
    command.arg("-C").arg(repo).args(["-c", "pack.writeReverseIndex=false", "index-pack", "--stdin", "--fix-thin"]);
    assert!(command.stdin(std::fs::File::open(&file).unwrap()).stdout(Stdio::null()).status().unwrap().success());
    files(&repo.join(".git/objects/pack"))
}

/// `least`: so many deltas have to go the new way.
fn all_the_same(bench: &Sandbox, name: &str, from: &Path, before: Option<&str>, pack: &[u8], least: usize) {
    let at = |way: &str| receiver(bench, &format!("{name}-{way}"), from, before);
    let expected = store_checked(&at("checked"), pack);
    assert_eq!(expected.len(), 2, "{name}");
    let git = store_with_git(&at("git"), pack);
    if before.is_none() {
        assert!(git == expected, "{name}: Git's files");
    } else {
        // (Git adds the bases that are missing in an order of its own)
        let indexes = |files: &BTreeMap<String, Vec<u8>>| files.keys().filter(|name| name.ends_with(".idx")).count();
        assert_eq!(indexes(&git), indexes(&expected));
    }
    for threads in ["1", "2", "8"] {
        for limit in ["96m", "0"] {
            // (these take a while)
            if pack.len() > 10_000_000 && threads == "2" {
                continue;
            }
            let settings = [("pack.threads", threads), ("core.deltaBaseCacheLimit", limit)];
            let repo = at(&format!("{threads}-{limit}"));
            let (files, new_way) = store(&repo, pack, &settings);
            assert!(files == expected, "{name}: {threads} threads, {limit}");
            assert!(new_way >= least, "{name}: {new_way} of {least}");
            if threads == "8" {
                run(&repo, &["fsck", "--strict", "--no-dangling"]);
            }
        }
    }
}

fn deltas_in(repo: &Path) -> usize {
    let index = files(&repo.join(".git/objects/pack")).into_keys().find(|name| name.ends_with(".idx")).unwrap();
    let list = run(repo, &["verify-pack", "-v", &format!(".git/objects/pack/{index}")]);
    // (id, type, size, size in the pack, offset; a delta has its depth and its base, too)
    list.lines().filter(|line| line.split_whitespace().count() == 7).count()
}

#[test]
fn a_whole_pack_is_the_same_with_any_number_of_threads() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-whole");
    let from = history(&bench, "from", 1500);
    let deltas = deltas_in(&from);
    assert!(deltas > 1000, "{deltas}");
    let by_offset = pack(&from, "refs/heads/main\n", &["--delta-base-offset"]);
    all_the_same(&bench, "offset", &from, None, &by_offset, deltas);
    let by_name = pack(&from, "refs/heads/main\n", &[]);
    all_the_same(&bench, "name", &from, None, &by_name, deltas);
}

/// The bases of a thin pack are added at its end, in the same order.
#[test]
fn a_thin_pack_gets_the_same_bases() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-thin");
    let from = history(&bench, "from", 800);
    let revisions = "refs/heads/main\n^refs/heads/main~450\n";
    for (name, options) in [("offset", &["--thin", "--delta-base-offset"][..]), ("name", &["--thin"])] {
        let pack = pack(&from, revisions, options);
        all_the_same(&bench, name, &from, Some("refs/heads/main~450"), &pack, 450);
    }
}

/// All deltas go the new way, also one that is the last object of the pack and waits for a base that is added behind it.
#[test]
fn a_delta_at_the_end_of_a_thin_pack_is_no_exception() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-end");
    let from = history(&bench, "from", 300);
    for (number, commits) in [1, 2, 7, 40].into_iter().enumerate() {
        let before = format!("refs/heads/main~{commits}");
        let pack = pack(&from, &format!("refs/heads/main\n^{before}\n"), &["--thin"]);
        let repo = receiver(&bench, &format!("to-{number}"), &from, Some(&before));
        let expected = store_checked(&receiver(&bench, &format!("checked-{number}"), &from, Some(&before)), &pack);
        let (files, new_way) = store(&repo, &pack, &[]);
        assert!(files == expected, "{commits} commits");
        let deltas = deltas_in(&repo);
        assert!(deltas > 0, "{commits} commits");
        assert_eq!(new_way, deltas, "{commits} commits");
    }
}

/// A line of `steps` deltas on a file of `size` bytes, and then a second delta on each of them.
fn long_line(steps: usize, size: usize) -> Vec<u8> {
    fn number(mut value: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        while value > 0x7f {
            bytes.push(value as u8 | 0x80);
            value >>= 7;
        }
        bytes.push(value as u8);
        bytes
    }
    // (a kind and a size; a delta by offset has how far back its base is, too)
    let add = |pack: &mut Vec<u8>, kind: usize, base: Option<usize>, text: &[u8]| {
        let at = pack.len();
        let first = kind << 4 | text.len() & 15;
        match text.len() >> 4 {
            0 => pack.push(first as u8),
            rest => {
                pack.push(first as u8 | 0x80);
                pack.extend(number(rest));
            }
        }
        if let Some(base) = base {
            let mut back = at - base;
            let mut bytes = vec![back as u8 & 0x7f];
            while back > 0x7f {
                back = (back >> 7) - 1;
                bytes.insert(0, back as u8 | 0x80);
            }
            pack.extend(bytes);
        }
        let mut packed = ZlibEncoder::new(&mut *pack, Compression::fast());
        packed.write_all(text).unwrap();
        packed.finish().unwrap();
        at
    };
    // the first eight bytes are new, the others are copied
    let delta = |mark: String| {
        let mut text = [number(size), number(size), vec![8], mark.into_bytes()].concat();
        text.extend([0x80 | 0x01 | 0x70, 8]);
        text.extend(&(size - 8).to_le_bytes()[..3]);
        text
    };
    let mut state = 7_u64;
    let mut noise = || {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (state >> 56) as u8
    };
    let mut pack = b"PACK\0\0\0\x02".to_vec();
    pack.extend((2 * steps as u32 + 1).to_be_bytes());
    let file: Vec<u8> = (0..size).map(|_| noise()).collect();
    let mut line = vec![add(&mut pack, 3, None, &file)];
    for step in 0..steps {
        let base = *line.last().unwrap();
        line.push(add(&mut pack, 6, Some(base), &delta(format!("L{step:07}"))));
    }
    for (step, base) in line[..steps].iter().enumerate() {
        add(&mut pack, 6, Some(*base), &delta(format!("S{step:07}")));
    }
    let sum = Sha1::digest(&pack);
    pack.extend(sum.as_slice());
    pack
}

/// More than a thread keeps lies above the last object of a line: it is unpacked again on the way back.
#[test]
fn a_long_line_of_deltas_is_the_same() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-line");
    let from = bench.init("from");
    // (50 MB in all; without a setting everything is kept, with 0 no more than 16 MiB)
    all_the_same(&bench, "line", &from, None, &long_line(500, 100_000), 1_000);
}

/// Many small trees of deltas: the threads take from each other all the time.
#[test]
fn many_small_folders_are_the_same() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-small");
    let from = bench.init("from");
    let mut stream = String::new();
    for number in 0..2_500 {
        stream += &format!(
            "commit refs/heads/main\ncommitter P <p@example.com> {} +0000\ndata 2\nm\nM 100644 inline d{}/e{}/f{}\ndata 5\n\
             {number:04}\n",
            1_000_000_000 + number,
            number % 40,
            number % 3,
            number % 77,
        );
    }
    run_input(&from, &stream, &["fast-import", "--quiet"]);
    run(&from, &["repack", "-adfq", "--depth=50", "--window=10"]);
    let deltas = deltas_in(&from);
    assert!(deltas > 1_000, "{deltas}");
    let pack = pack(&from, "refs/heads/main\n", &["--delta-base-offset"]);
    let expected = store_checked(&receiver(&bench, "checked", &from, None), &pack);
    for turn in 0..6 {
        let repo = receiver(&bench, &format!("to-{turn}"), &from, None);
        let (files, new_way) = store(&repo, &pack, &[("pack.threads", "8")]);
        assert!(files == expected, "turn {turn}");
        assert_eq!(new_way, deltas, "turn {turn}");
    }
}

/// Files so large that one thread at a time has them.
#[test]
fn large_files_are_the_same() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-large");
    let from = history(&bench, "from", 300);
    let mut state = 1_u64;
    let mut noise = || {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (state >> 56) as u8
    };
    for file in 0..2 {
        let mut text: Vec<u8> = (0..17 * 1024 * 1024).map(|_| noise()).collect();
        for version in 0..2 {
            text[version * 1_000_000..][..100].fill(b'x');
            std::fs::write(from.join(format!("large{file}")), &text).unwrap();
            run(&from, &["add", &format!("large{file}")]);
            bench.commit(&from, &format!("large {file} {version}"));
        }
    }
    let pack = pack(&from, "HEAD\n", &["--delta-base-offset", "--window=20"]);
    // (two of the four are differences)
    assert!(pack.len() < 60 * 1024 * 1024, "{}", pack.len());
    all_the_same(&bench, "large", &from, None, &pack, 200);
}

/// A cancel ends all threads, and nothing of the pack stays. (The other threads can be nearly done before the one that reports has
/// a processor, on a busy computer: then it is tried again.)
#[test]
fn a_cancel_while_deltas_are_unpacked_leaves_nothing() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-cancel");
    let from = history(&bench, "from", 1500);
    let pack = pack(&from, "refs/heads/main\n", &["--delta-base-offset"]);
    let mut early = Vec::new();
    for (threads, attempt) in ["1", "8"].into_iter().flat_map(|threads| (0..5).map(move |attempt| (threads, attempt))) {
        if early.contains(&threads) {
            continue;
        }
        let target = receiver(&bench, &format!("target-{threads}-{attempt}"), &from, None);
        run(&target, &["config", "pack.threads", threads]);
        let repo = git2::Repository::open(&target).unwrap();
        let odb = repo.odb().unwrap();
        let before = count();
        let seen = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
        let shown = seen.clone();
        let mut writer = odb.packwriter().unwrap();
        writer.progress(move |progress| {
            let (deltas, after) = shown.get();
            // (it stops at the first that shows a hundred)
            let stop = progress.indexed_deltas() >= 100;
            shown.set((deltas.max(progress.indexed_deltas()), after + usize::from(deltas >= 100)));
            !stop
        });
        writer.write_all(&pack).unwrap();
        let error = writer.commit().unwrap_err();
        assert_eq!(error.class(), git2::ErrorClass::Callback, "{error}");
        drop(writer);
        let (deltas, after) = seen.get();
        assert!(deltas >= 100 && after == 0, "{threads} threads: {deltas}, {after} more");
        println!("EVIDENCE|{threads} threads, try {attempt}: {} deltas done", count() - before);
        if count() - before < 1400 {
            early.push(threads);
        }
        assert_eq!(files(&target.join(".git/objects/pack")).len(), 0);
        let left = std::fs::read_dir(target.join(".git/objects/pack")).unwrap().count();
        assert_eq!(left, 0, "{threads} threads");
    }
    assert_eq!(early, ["1", "8"], "the others go on to the end");
}

/// Pushes `main` with the built-in engine to a new folder. At the second report in which everything was sent (it comes from the
/// deltas: the first is that of the last object) `stops` cancels. The folder, how it ended, and the threads that were started.
fn pushed(bench: &Sandbox, from: &Path, name: &str, stops: bool) -> (PathBuf, anyhow::Result<()>, usize) {
    let bare = bench.path(&[name]);
    run(&bench.root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    run(from, &["remote", "add", name, bare.to_str().unwrap()]);
    let git = common::native(Vec::new());
    let location = git.open(from).unwrap();
    let (cancel, reports) = (sgd_core::Cancel::new(), std::cell::Cell::new(0));
    let progress = |progress: sgd_core::Progress| {
        if progress.phase == "Writing objects" && progress.total.is_some() && progress.completed == progress.total {
            reports.set(reports.get() + 1);
            if stops && reports.get() == 2 {
                cancel.cancel();
            }
        }
    };
    let before = started();
    let ended = git.push_with_progress(&location, "main", Some(name), Some(&progress), &cancel, None);
    if !stops {
        run(from, &["branch", "--unset-upstream"]);
    }
    assert!(!stops || cancel.is_cancelled(), "no report came from the deltas");
    (bare, ended, started() - before)
}

/// A push to a folder stores its pack there itself, and works out the deltas with the threads that a fetch has (libgit2 patch
/// 78). The files are the same to the byte with one thread, with eight, and when none of the eight can be started.
#[test]
fn a_push_to_a_folder_has_the_threads_of_a_fetch() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-push");
    let from = history(&bench, "from", 1500);
    let mut all = Vec::new();
    for (name, threads, to_be_had) in
        [("one", "1", i32::MAX), ("eight", "8", i32::MAX), ("none", "8", 0), ("two", "8", 2)]
    {
        run(&from, &["config", "pack.threads", threads]);
        // SAFETY: a number for tests, and `ONE` keeps the others away.
        unsafe { git_pack_resolve__threads_to_be_had = to_be_had };
        let before = count();
        let (bare, ended, started) = pushed(&bench, &from, name, false);
        unsafe { git_pack_resolve__threads_to_be_had = i32::MAX };
        ended.unwrap();
        let processors = std::thread::available_parallelism().unwrap().get();
        let expected = match name {
            "one" | "none" => 0,
            "two" => 2.min(processors),
            _ => 8.min(processors),
        };
        assert_eq!(started, if expected == 1 { 0 } else { expected }, "{name}");
        // (without a thread the deltas are done one by one in the way of before)
        assert!(name == "none" || count() - before > 1000, "{name}: {}", count() - before);
        run(&bare, &["fsck", "--full", "--strict"]);
        assert_eq!(run(&bare, &["rev-parse", "main"]), run(&from, &["rev-parse", "main"]));
        let stored = files(&bare.join("objects/pack"));
        assert_eq!(stored.len(), 2, "{name}: {:?}", stored.keys());
        all.push(stored);
    }
    assert!(all.iter().all(|stored| *stored == all[0]), "the files differ");
}

/// A cancel is heard while threads work out the deltas, and nothing of the pack stays in the folder.
#[test]
fn a_cancel_of_a_push_is_heard_while_threads_unpack() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-threads-push-cancel");
    let from = bench.init("from");
    let mut lines: Vec<String> = (0..6_000).map(|line| format!("line {line} {}", line * 7919)).collect();
    let mut stream = String::new();
    for number in 0..500 {
        lines[number * 11] = format!("changed in {number}");
        let text = lines.join("\n");
        stream += &format!(
            "commit refs/heads/main\ncommitter P <p@example.com> {} +0000\ndata 1\nx\nM 100644 inline large\ndata {}\n{text}\n",
            1_000_000_000 + number,
            text.len(),
        );
    }
    run_input(&from, &stream, &["fast-import", "--quiet"]);
    run(&from, &["repack", "-adfq", "--depth=30", "--window=5"]);
    let deltas = deltas_in(&from);
    assert!(deltas > 400, "{deltas}");
    for threads in ["1", "8"] {
        run(&from, &["config", "pack.threads", threads]);
        let before = count();
        let (bare, ended, started) = pushed(&bench, &from, &format!("to-{threads}"), true);
        let error = ended.unwrap_err();
        let unsure =
            sgd_core::push_unsure(&error).is_some_and(|unsure| matches!(unsure.end, sgd_core::PushEnd::Cancelled));
        assert!(unsure || sgd_core::is_cancelled(&error), "{threads}: {error:#}");
        println!("EVIDENCE: {threads}: {started} threads, {} of {deltas} deltas done", count() - before);
        assert!(started > 1 || threads == "1" || std::thread::available_parallelism().unwrap().get() == 1);
        assert!(count() - before < deltas, "{threads}: all were done");
        assert!(run(&bare, &["for-each-ref"]).is_empty(), "{threads}");
        let left = std::fs::read_dir(bare.join("objects/pack")).unwrap().count();
        assert_eq!(left, 0, "{threads}");
        let (_, ended, _) = pushed(&bench, &from, &format!("again-{threads}"), false);
        ended.unwrap();
    }
}
