//! Four shapes of a checkout, each a twin against `git status --porcelain=v2 -z`, asked twice of one engine (the first
//! read and a later one): a name in decomposed and in composed letters, a disk that ignores capitals, a file over 4 GB,
//! and a checkout copied with its index. Two tracked names for one file have an answer of their own.
//!
//! The first two shapes need a disk of that kind and print `NOT RUN` on any other. The big file is read several times over, so it
//! runs only with `SGD_BIG_FILES=1`.

mod common;

use common::{Sandbox, command, run, run_input};
use sgd_core::{Git, RepositoryLocation};
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A row of a status: the two codes, the path, and the path it was renamed from.
type Row = (char, char, String, Option<String>);

/// The rows of `git status --porcelain=v2 -z`.
fn git_rows(repo: &Path) -> Vec<Row> {
    let output = command()
        .current_dir(repo)
        .args(["status", "--porcelain=v2", "-z", "--untracked-files=all"])
        .output()
        .expect("git status");
    assert!(output.status.success(), "git status: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).expect("the names of these tests are text");
    let mut records = text.split('\0').filter(|record| !record.is_empty());
    let mut rows = Vec::new();
    while let Some(record) = records.next() {
        // the path is the last field, after the fixed ones of its kind of record
        let fields = match &record[..1] {
            "1" => 9,
            "2" => 10,
            "u" => 11,
            "?" => {
                rows.push(('?', '?', record[2..].to_string(), None));
                continue;
            }
            other => panic!("a record of kind {other}: {record}"),
        };
        let mut parts = record.splitn(fields, ' ');
        let codes: Vec<char> = parts.nth(1).expect("the codes").chars().collect();
        let path = parts.last().expect("a path").to_string();
        let from = record.starts_with('2').then(|| records.next().expect("the old path").to_string());
        rows.push((codes[0], codes[1], path, from));
    }
    rows.sort();
    rows
}

fn engine_rows(built_in: &Git, location: &RepositoryLocation, what: &str) -> Vec<Row> {
    let status =
        built_in.status(location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert!(status.refused.is_none() && status.unread.is_empty(), "{what}: {:?} {:?}", status.refused, status.unread);
    let mut rows: Vec<Row> = status
        .changes
        .into_iter()
        .map(|change| (change.index_code, change.worktree_code, change.path, change.old_path))
        .collect();
    rows.sort();
    rows
}

/// The engine's status, first and later read, is Git's. Returns the rows.
fn assert_same(built_in: &Git, repo: &Path, what: &str) -> Vec<Row> {
    let location = built_in.open(repo).unwrap_or_else(|error| panic!("{what}: open: {error:#}"));
    let want = git_rows(repo);
    let beside = format!("{what} (git status: {want:?})");
    let first = engine_rows(built_in, &location, &beside);
    let later = engine_rows(built_in, &location, &beside);
    assert!(
        first == want && later == want,
        "{what}\ngit status:        {want:?}\nbuilt in, first:   {first:?}\nbuilt in, later:   {later:?}"
    );
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    want
}

/// Every comparison of a test, so that one run shows all that differ.
struct Comparisons {
    built_in: Git,
    failed: Vec<String>,
}

impl Comparisons {
    fn new() -> Comparisons {
        common::prepare();
        Comparisons { built_in: common::native(Vec::new()), failed: Vec::new() }
    }

    fn same(&mut self, repo: &Path, what: &str) {
        let compared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let rows = assert_same(&self.built_in, repo, what);
            evidence(&format!("status shapes|{what}|git and built in {rows:?}"));
        }));
        if let Err(said) = compared {
            self.failed.push(said.downcast_ref::<String>().cloned().unwrap_or_else(|| what.to_string()));
        }
    }

    fn finish(self) {
        assert!(self.failed.is_empty(), "{} comparison(s) differ:\n{}", self.failed.len(), self.failed.join("\n\n"));
    }
}

/// Whether the disk under `folder` finds a file written as `written` under the name `asked`.
fn one_file_for_both(folder: &Path, written: &str, asked: &str) -> bool {
    let probe = folder.join("probe");
    std::fs::create_dir_all(&probe).unwrap();
    std::fs::write(probe.join(written), "probe").unwrap();
    probe.join(asked).exists()
}

/// An index entry written as `name` byte for byte, whatever the settings say about names.
fn entry(repo: &Path, name: &str, content: &str) {
    let blob = run_input(repo, content, &["hash-object", "-w", "--stdin"]).trim().to_string();
    let info = format!("100644,{blob},{name}");
    let exact = ["-c", "core.precomposeunicode=false", "-c", "core.ignorecase=false"];
    run(repo, &[&exact[..], &["update-index", "--add", "--cacheinfo", &info]].concat());
}

/// A line a passing test leaves in the log too (the test harness keeps what `println!` writes to itself).
fn evidence(line: &str) {
    let _ = writeln!(std::io::stderr(), "EVIDENCE|{line}");
}

fn commit_index(repo: &Path) {
    run(repo, &["-c", "core.precomposeunicode=false", "commit", "--quiet", "-m", "base"]);
}

// "résumé" in a folder "été", with each accented letter in one piece and in two
const COMPOSED: (&str, &str) = ("\u{e9}t\u{e9}", "r\u{e9}sum\u{e9}.txt");
const DECOMPOSED: (&str, &str) = ("e\u{301}te\u{301}", "re\u{301}sume\u{301}.txt");

#[test]
fn a_name_in_the_other_spelling_of_its_letters_has_gits_status() {
    let sandbox = Sandbox::new("shapes_accents");
    if !one_file_for_both(&sandbox.root, DECOMPOSED.1, COMPOSED.1) {
        eprintln!("NOT RUN: this disk tells composed and decomposed letters apart");
        return;
    }
    let mut compare = Comparisons::new();
    let directions = [("index decomposed", DECOMPOSED, COMPOSED), ("index composed", COMPOSED, DECOMPOSED)];
    for (number, (direction, tracked, on_disk)) in directions.into_iter().enumerate() {
        for precompose in ["true", "false", "unset"] {
            let what = format!("{direction}, core.precomposeunicode={precompose}");
            let repo = sandbox.init(&format!("repo-{number}-{precompose}"));
            let nested = format!("{}/{}", tracked.0, tracked.1);
            entry(&repo, tracked.1, "one\n");
            entry(&repo, &nested, "two\n");
            commit_index(&repo);
            match precompose {
                // (`git init` may have set it; a repository made elsewhere does not have it)
                "unset" => {
                    drop(command().current_dir(&repo).args(["config", "--unset", "core.precomposeunicode"]).output())
                }
                _ => drop(run(&repo, &["config", "core.precomposeunicode", precompose])),
            }
            sandbox.write(&repo, on_disk.1, "one\n");
            sandbox.write(&repo, &format!("{}/{}", on_disk.0, on_disk.1), "two\n");
            compare.same(&repo, &format!("{what}, unchanged"));
            sandbox.write(&repo, on_disk.1, "one, edited\n");
            sandbox.write(&repo, &format!("{}/new-{}", on_disk.0, on_disk.1), "new\n");
            compare.same(&repo, &format!("{what}, edited and a new file"));
        }
    }
    compare.finish();
}

#[test]
fn a_disk_that_ignores_capitals_has_gits_status() {
    let sandbox = Sandbox::new("shapes_capitals");
    if !one_file_for_both(&sandbox.root, "Probe-Name", "probe-name") {
        eprintln!("NOT RUN: this disk tells capitals apart");
        return;
    }
    let mut compare = Comparisons::new();
    let repository = |name: &str| {
        let repo = sandbox.init(name);
        run(&repo, &["config", "core.ignorecase", "true"]);
        repo
    };

    let repo = repository("file");
    sandbox.write(&repo, "harbour-notes.txt", "one\n");
    sandbox.write(&repo, "other.txt", "other\n");
    sandbox.commit(&repo, "base");
    std::fs::rename(repo.join("harbour-notes.txt"), repo.join("Harbour-Notes.txt")).unwrap();
    compare.same(&repo, "a file renamed only in capitals");
    sandbox.write(&repo, "Harbour-Notes.txt", "one, edited\n");
    compare.same(&repo, "the renamed file edited");

    let repo = repository("folder");
    sandbox.write(&repo, "lantern/a.txt", "a\n");
    sandbox.write(&repo, "lantern/inner/b.txt", "b\n");
    sandbox.commit(&repo, "base");
    std::fs::rename(repo.join("lantern"), repo.join("Lantern")).unwrap();
    compare.same(&repo, "a folder renamed only in capitals");
    sandbox.write(&repo, "Lantern/inner/b.txt", "b, edited\n");
    sandbox.write(&repo, "Lantern/inner/new.txt", "new\n");
    sandbox.write(&repo, "Lantern/deeper/new.txt", "new\n");
    compare.same(&repo, "the renamed folder with an edit and new files");

    compare.finish();
}

/// Two tracked names that are one file on such a disk: the engine does not say which of them the file is. It names both
/// as unread, gives neither a row, and shows the rest. Git's rows are only written down.
#[test]
fn two_tracked_names_for_one_file_are_named_and_the_rest_is_shown() {
    let sandbox = Sandbox::new("shapes_two_names");
    if !one_file_for_both(&sandbox.root, "Probe-Name", "probe-name") {
        eprintln!("NOT RUN: this disk tells capitals apart");
        return;
    }
    common::prepare();
    let built_in = common::native(Vec::new());
    for (name, second) in [("same", "one\n"), ("differs", "two\n")] {
        let repo = sandbox.init(&format!("pair-{name}"));
        run(&repo, &["config", "core.ignorecase", "true"]);
        entry(&repo, "Orchard.txt", "one\n");
        entry(&repo, "orchard.txt", second);
        entry(&repo, "meadow.txt", "grass\n");
        commit_index(&repo);
        sandbox.write(&repo, "meadow.txt", "grass, edited\n");
        let held = [("holds the first", Some("one\n")), ("holds the second", Some(second)), ("removed", None)];
        for (state, content) in held {
            match content {
                Some(content) => drop(sandbox.write(&repo, "Orchard.txt", content)),
                None => std::fs::remove_file(repo.join("Orchard.txt")).unwrap(),
            }
            let what = format!("content {name}, the file {state}");
            evidence(&format!("two names for one file|{what}|git {:?}", git_rows(&repo)));
            let location = built_in.open(&repo).expect("open");
            for read in ["first", "later"] {
                let status = built_in.status(&location).unwrap_or_else(|error| panic!("{what}: {error:#}"));
                let mut unread: Vec<&str> = status.unread.iter().map(|path| path.path.as_str()).collect();
                unread.sort_unstable();
                let rows: Vec<(char, char, &str)> = status
                    .changes
                    .iter()
                    .map(|change| (change.index_code, change.worktree_code, change.path.as_str()))
                    .collect();
                evidence(&format!("two names for one file|{what}|built in, {read}: rows {rows:?}, unread {unread:?}"));
                assert!(status.refused.is_none(), "{what}, {read}: {:?}", status.refused);
                assert_eq!(unread, ["Orchard.txt", "orchard.txt"], "{what}, {read}: the paths named as unread");
                assert_eq!(rows, [('.', 'M', "meadow.txt")], "{what}, {read}: the rows");
            }
        }
    }
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// Just over what 32 bits hold, so that the size in the index is a small number.
const BIG: u64 = (1 << 32) + 5;

/// An empty file of `BIG` bytes that takes (almost) no room, or why there is none here.
fn sparse_file(path: &Path) -> Result<File, String> {
    let file = File::create(path).map_err(|error| error.to_string())?;
    // NTFS keeps a file sparse only when it is marked so
    #[cfg(windows)]
    {
        let marked = std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(path).output();
        if !marked.is_ok_and(|output| output.status.success()) {
            return Err("fsutil could not mark the file as sparse".to_string());
        }
    }
    file.set_len(BIG).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let taken = file.metadata().map_err(|error| error.to_string())?.blocks() * 512;
        if taken > 1 << 20 {
            return Err(format!("the disk gave the file {taken} bytes, it is not sparse"));
        }
    }
    Ok(file)
}

/// Puts a file's time of change well into the past, so that an index written now is clearly newer.
fn set_old(path: &Path, seconds_ago: u64) {
    let time = SystemTime::now() - Duration::from_secs(seconds_ago);
    OpenOptions::new().write(true).open(path).unwrap().set_modified(time).unwrap();
}

#[test]
fn a_file_over_four_gigabytes_has_gits_status() {
    if std::env::var_os("SGD_BIG_FILES").is_none() {
        eprintln!("NOT RUN: a file over 4 GB is read several times over; set SGD_BIG_FILES=1");
        return;
    }
    let sandbox = Sandbox::new("shapes_big");
    let repo = sandbox.init("repo");
    let path = repo.join("big.bin");
    if let Err(why) = sparse_file(&path) {
        eprintln!("NOT RUN: {why}");
        return;
    }
    set_old(&path, 3600);
    sandbox.commit(&repo, "base");
    let mut compare = Comparisons::new();
    compare.same(&repo, "over 4 GB, unchanged");
    let mut file = OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(BIG / 2)).unwrap();
    file.write_all(b"x").unwrap();
    drop(file);
    set_old(&path, 1800);
    compare.same(&repo, "over 4 GB, one byte changed");
    compare.finish();
}

/// Copies a folder with everything in it, as another disk would get it: new files, the content and the mode the same.
fn copy_tree(from: &Path, to: &Path, keep_times: bool) {
    std::fs::create_dir_all(to).unwrap();
    for item in std::fs::read_dir(from).unwrap() {
        let item = item.unwrap();
        let (source, target) = (item.path(), to.join(item.file_name()));
        let kind = item.file_type().unwrap();
        if kind.is_dir() {
            copy_tree(&source, &target, keep_times);
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&source).unwrap(), &target).unwrap();
            #[cfg(not(unix))]
            panic!("these tests make no links here: {}", source.display());
        } else {
            std::fs::write(&target, std::fs::read(&source).unwrap()).unwrap();
            std::fs::set_permissions(&target, item.metadata().unwrap().permissions()).unwrap();
            let time = if keep_times { item.metadata().unwrap().modified().unwrap() } else { SystemTime::now() };
            // objects are read-only, and nothing looks at their times
            if let Ok(file) = OpenOptions::new().write(true).open(&target) {
                file.set_modified(time).unwrap();
            }
        }
    }
}

fn original(sandbox: &Sandbox) -> PathBuf {
    let repo = sandbox.init("original");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.write(&repo, "empty", "");
    sandbox.write(&repo, "folder/inner/b.txt", "two\n");
    sandbox.write(&repo, "tool.sh", "#!/bin/sh\n");
    common::make_executable(&repo.join("tool.sh")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.txt", repo.join("link")).unwrap();
    for name in ["a.txt", "empty", "folder/inner/b.txt", "tool.sh"] {
        set_old(&repo.join(name), 3600);
    }
    sandbox.commit(&repo, "base");
    repo
}

#[test]
fn a_checkout_copied_with_its_index_is_clean_at_the_first_read() {
    let sandbox = Sandbox::new("shapes_copied");
    let repo = original(&sandbox);
    // the change times of the copies are then other seconds than those in the index
    std::thread::sleep(Duration::from_millis(1100));
    for keep_times in [true, false] {
        let what = format!("a copied checkout, times of change {}", if keep_times { "kept" } else { "new" });
        let copy = sandbox.path(&[if keep_times { "kept" } else { "new" }]);
        copy_tree(&repo, &copy, keep_times);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let inode = |folder: &Path| std::fs::metadata(folder.join("a.txt")).unwrap().ino();
            assert_ne!(inode(&repo), inode(&copy), "{what}: another file");
        }
        // the engine first: nothing has looked at the copy before it
        let built_in = Comparisons::new().built_in;
        let location = built_in.open(&copy).expect("open");
        let first = engine_rows(&built_in, &location, &what);
        assert_eq!(first, Vec::<Row>::new(), "{what}: clean at the first read");
        assert_eq!(assert_same(&built_in, &copy, &what), Vec::<Row>::new(), "{what}: clean for Git too");
    }
}
