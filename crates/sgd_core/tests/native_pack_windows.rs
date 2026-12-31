//! A pack is read through windows into its file. For an object that is stored as a difference to another, and that one to a third,
//! the window stays open for the whole read (libgit2 patch 145). Here the windows are small, one read goes through several of them,
//! and there is room for one only: the content is Git's, and each window is given back, also by a read that fails.

mod common;

use common::{Sandbox, run, run_input};
use std::collections::BTreeMap;
use std::ffi::c_uint;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The beginning of libgit2's own count of its windows.
#[repr(C)]
struct Windows {
    mapped: usize,
    open: c_uint,
    made: c_uint,
    _most_open: c_uint,
    _most_mapped: usize,
    /// How often one was looked for in the list of a file and taken.
    taken: usize,
}

unsafe extern "C" {
    static git_mwindow__mem_ctl: Windows;
    /// Other limits for the bases that a pack keeps (`pack.c`).
    fn git_pack_cache__set_limits(each: usize, shared: usize);
}

/// The tests of this file run one after the other: the limits and the count are those of the whole program.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A window begins at a multiple of its half, and on Windows only at a multiple of 64 KiB.
const SMALL: usize = 128 * 1024;
const USUAL: usize = 1 << 30;

fn windows() -> Windows {
    // SAFETY: numbers; no thread reads a pack while they are asked.
    unsafe { std::ptr::read_volatile(&raw const git_mwindow__mem_ctl) }
}

/// The size of a window, how much may be mapped, how many files may be open (0: any number), and whether bases are kept.
fn set_limits(size: usize, mapped: usize, files: usize, keeps_bases: bool) {
    let (each, shared) = if keeps_bases { (16 << 20, 80 << 20) } else { (0, 0) };
    // SAFETY: no thread reads a pack while they are set.
    unsafe {
        git2::opts::set_mwindow_size(size).unwrap();
        git2::opts::set_mwindow_mapped_limit(mapped).unwrap();
        git2::opts::set_mwindow_file_limit(files).unwrap();
        git_pack_cache__set_limits(each, shared);
    }
}

fn set_usual_limits() {
    set_limits(USUAL, 8 << 30, 0, true);
}

/// 150 versions of a file of 50 KB, each with 8 KB that are new: one pack, in which a version is up to 50 differences away from a
/// whole one, over 200 KB of the pack.
fn versions(repo: &Path, branch: &str, seed: u64) {
    let mut state = seed;
    let mut line = || {
        let mut line = String::new();
        for _ in 0..4 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            line += &format!("{:016x}", state ^ state >> 29);
        }
        line
    };
    let mut lines: Vec<String> = (0..800).map(|_| line()).collect();
    let mut stream = String::new();
    for number in 0..150 {
        for place in 0..120 {
            lines[(number * 120 + place * 7) % 800] = line();
        }
        let text = lines.join("\n");
        stream += &format!(
            "commit refs/heads/{branch}\ncommitter P <p@example.com> {} +0000\ndata 1\nm\nM 100644 inline folder/{branch}\n\
             data {}\n{text}\n",
            1_600_000_000 + number,
            text.len(),
        );
    }
    run_input(repo, &stream, &["fast-import", "--quiet", "--depth=50"]);
}

/// Every object as Git reads it: its type and its content.
fn objects(repo: &Path) -> BTreeMap<String, (String, Vec<u8>)> {
    let output =
        common::command().arg("-C").arg(repo).args(["cat-file", "--batch-all-objects", "--batch"]).output().unwrap();
    assert!(output.status.success());
    let (mut rest, mut found) = (output.stdout.as_slice(), BTreeMap::new());
    while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
        let head: Vec<&str> = std::str::from_utf8(&rest[..end]).unwrap().split(' ').collect();
        let size: usize = head[2].parse().unwrap();
        found.insert(head[0].to_string(), (head[1].to_string(), rest[end + 1..][..size].to_vec()));
        rest = &rest[end + 1 + size + 1..];
    }
    found
}

/// Of `verify-pack -v`: the place of each entry, its size in the pack, how many differences it is away from a whole object, and
/// its id. In the order of the pack.
fn entries(pack: &Path) -> Vec<(u64, u64, usize, String)> {
    let list = run(pack.parent().unwrap(), &["verify-pack", "-v", pack.to_str().unwrap()]);
    let entry = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let is_entry = words.len() >= 5 && ["commit", "tree", "blob"].contains(&words[1]);
        is_entry.then(|| {
            let depth = words.get(5).map_or(0, |depth| depth.parse().unwrap());
            (words[4].parse().unwrap(), words[3].parse().unwrap(), depth, words[0].to_string())
        })
    };
    let mut entries: Vec<_> = list.lines().filter_map(entry).collect();
    entries.sort();
    entries
}

fn packs(repo: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(repo.join(".git/objects/pack")).unwrap().map(|file| file.unwrap().path());
    files.filter(|file| file.extension().is_some_and(|end| end == "pack")).collect()
}

fn open(repo: &Path) -> git2::Repository {
    git2::Repository::open(repo).unwrap()
}

/// One read looks for its window once, however many differences lie between the object and a whole one; its header takes one more
/// for the beginning of the difference. (Each look has the locks that all readers of the pack share.)
#[test]
fn one_read_takes_its_window_once() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-windows-once");
    let repo = bench.init("repo");
    versions(&repo, "main", 1);
    let entries = entries(&packs(&repo)[0]);
    let deepest = entries.iter().max_by_key(|entry| entry.2).unwrap();
    assert!(deepest.2 >= 40, "{deepest:?}");
    set_usual_limits();
    for (reads_all, most) in [(true, 1), (false, 2)] {
        let repository = open(&repo);
        let odb = repository.odb().unwrap();
        let before = windows().taken;
        if reads_all {
            odb.read(common::oid(&deepest.3)).unwrap();
        } else {
            odb.read_header(common::oid(&deepest.3)).unwrap();
        }
        let taken = windows().taken - before;
        assert!((1..=most).contains(&taken), "all of it: {reads_all}, {taken} times");
    }
    assert_eq!((windows().open, windows().mapped), (0, 0));
}

/// A read that goes through several windows, with room for one: the one before is closed, and that of the read stays.
#[test]
fn a_read_goes_through_several_windows() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-windows-several");
    for format in ["sha1", "sha256"] {
        let repo = bench.path(&[format]);
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "--quiet", &format!("--object-format={format}")]);
        versions(&repo, "main", 2);
        let objects = objects(&repo);
        set_limits(SMALL, 1, 0, false);
        let repository = open(&repo);
        let odb = repository.odb().unwrap();
        let before = windows().made;
        for (id, (kind, content)) in &objects {
            let object = odb.read(common::oid(id)).unwrap();
            assert!(object.data() == content.as_slice() && object.kind().str() == kind.as_str(), "{format} {id}");
            assert_eq!(windows().open, 1, "{format} {id}");
            let (size, kind) = odb.read_header(common::oid(id)).unwrap();
            assert_eq!((size, kind), (content.len(), object.kind()), "{format} {id}");
            assert_eq!(windows().open, 1, "{format} {id}");
        }
        let made = (windows().made - before) as usize;
        assert!(made > 2 * objects.len(), "{format}: {made} windows for {} objects", objects.len());
        drop(odb);
        drop(repository);
        assert_eq!((windows().open, windows().mapped), (0, 0), "{format}");
    }
    set_usual_limits();
}

/// Several handles on the same two packs, each in a thread, with room for one window and one open file, and one of them is closed
/// and opened again all the time. No window goes that another thread reads from.
#[test]
fn handles_share_the_windows_of_a_pack() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-windows-shared");
    let repo = bench.init("repo");
    versions(&repo, "main", 3);
    versions(&repo, "other", 4);
    assert_eq!(packs(&repo).len(), 2);
    let objects: Vec<_> = objects(&repo).into_iter().collect();
    for (size, mapped, files, keeps_bases) in
        [(SMALL, 1, 0, false), (SMALL, 1, 1, false), (SMALL, 3 * SMALL, 0, true), (USUAL, 1, 1, true)]
    {
        set_limits(size, mapped, files, keeps_bases);
        let is_over = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let readers: Vec<_> = (0..4)
                .map(|thread| {
                    let (objects, repo) = (&objects, &repo);
                    scope.spawn(move || {
                        let repository = open(repo);
                        let odb = repository.odb().unwrap();
                        for turn in 0..objects.len() {
                            // (neighbours, which have most of their way in common, and others far away)
                            let (id, (_, content)) = &objects[(turn * [1, 1, 7, 11][thread] + thread) % objects.len()];
                            if turn % 3 == 0 {
                                assert_eq!(odb.read_header(common::oid(id)).unwrap().0, content.len(), "{id}");
                            }
                            assert!(odb.read(common::oid(id)).unwrap().data() == content.as_slice(), "{id}");
                        }
                    })
                })
                .collect();
            scope.spawn(|| {
                for (id, (_, content)) in objects.iter().cycle() {
                    if is_over.load(Ordering::Relaxed) {
                        break;
                    }
                    let repository = open(&repo);
                    assert!(
                        repository.odb().unwrap().read(common::oid(id)).unwrap().data() == content.as_slice(),
                        "{id}"
                    );
                }
            });
            let ended: Vec<_> = readers.into_iter().map(|reader| reader.join()).collect();
            is_over.store(true, Ordering::Relaxed);
            ended.into_iter().for_each(|ended| ended.unwrap());
        });
        assert_eq!((windows().open, windows().mapped), (0, 0), "{size} {mapped} {files}");
    }
    set_usual_limits();
}

/// The packs are replaced by others while threads read them.
///
/// (Not on Windows: there a file stays as long as it is mapped, and that is as long as a handle has the pack open, not as long as
/// one read takes.)
#[cfg(unix)]
#[test]
fn a_pack_is_replaced_while_it_is_read() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-windows-replaced");
    let repo = bench.init("repo");
    versions(&repo, "main", 5);
    versions(&repo, "other", 6);
    let objects: Vec<_> = objects(&repo).into_iter().collect();
    set_limits(SMALL, 1, 0, false);
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..3)
            .map(|thread| {
                let (objects, repo, is_over) = (&objects, &repo, &is_over);
                scope.spawn(move || {
                    let mut read = 0;
                    while !is_over.load(Ordering::Relaxed) {
                        let repository = open(repo);
                        let odb = repository.odb().unwrap();
                        for turn in 0..60 {
                            let (id, (_, content)) = &objects[(read * 13 + thread * 100) % objects.len()];
                            assert!(odb.read(common::oid(id)).unwrap().data() == content.as_slice(), "{id}, {turn}");
                            read += 1;
                        }
                    }
                    read
                })
            })
            .collect();
        // (the thread ends also when Git fails)
        let replaced = std::panic::catch_unwind(|| {
            for depth in ["10", "50", "3", "30"] {
                let before = packs(&repo);
                run(&repo, &["repack", "-adfq", &format!("--depth={depth}"), "--window=5"]);
                assert!(packs(&repo).iter().all(|pack| !before.contains(pack)), "the same pack");
            }
        });
        is_over.store(true, Ordering::Relaxed);
        let read: Vec<usize> = readers.into_iter().map(|reader| reader.join().unwrap()).collect();
        replaced.unwrap();
        assert!(read.iter().all(|read| *read > 60), "{read:?}");
    });
    assert_eq!((windows().open, windows().mapped), (0, 0));
    set_usual_limits();
}

/// (Git makes its packs read-only.)
#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(file: &Path) {
    let mut permissions = std::fs::metadata(file).unwrap().permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(file, permissions).unwrap();
}

/// A read fails on its way: bytes of an entry are damaged, and later a window can't be opened. What needs them can't be read, all
/// else is as before, and no window stays in use: a pack that is closed takes all of them with it.
#[test]
fn a_read_that_fails_gives_its_window_back() {
    let _one = ONE.lock().unwrap_or_else(|error| error.into_inner());
    let bench = Sandbox::new("pack-windows-fails");
    let repo = bench.init("repo");
    versions(&repo, "main", 7);
    let objects = objects(&repo);
    let pack = packs(&repo).remove(0);
    let entries = entries(&pack);
    // the content of each object that is still read, and how many are not
    let read = |what: &str| {
        let repository = open(&repo);
        let odb = repository.odb().unwrap();
        let mut failed = 0;
        for (id, (_, content)) in &objects {
            match odb.read(common::oid(id)) {
                Ok(object) => assert!(object.data() == content.as_slice(), "{what}: {id}"),
                Err(_) => failed += 1,
            }
            let _ = odb.read_header(common::oid(id));
        }
        drop(odb);
        drop(repository);
        assert_eq!((windows().open, windows().mapped), (0, 0), "{what}");
        failed
    };
    for keeps_bases in [false, true] {
        // (the second window would begin at a place where none can)
        set_limits(SMALL + 16, 1, 0, keeps_bases);
        assert!((50..objects.len()).contains(&read("a window that can't be opened")));
        set_limits(SMALL, 1, 0, keeps_bases);
        assert_eq!(read("all is well"), 0);
    }
    let of_a_file = |entry: &&(u64, u64, usize, String)| entry.2 == 20 && entry.1 > 4_000;
    let (at, size, _, _) = entries.iter().find(of_a_file).unwrap();
    let mut bytes = std::fs::read(&pack).unwrap();
    bytes[(at + size / 2) as usize..][..64].fill(0xff);
    make_writable(&pack);
    std::fs::write(&pack, bytes).unwrap();
    for (size, keeps_bases) in [(SMALL, false), (SMALL, true), (USUAL, false), (USUAL, true)] {
        set_limits(size, 1, 0, keeps_bases);
        // (it and the 30 that are made from it)
        assert_eq!(read("damaged"), 31, "{size}");
    }
    set_usual_limits();
}
