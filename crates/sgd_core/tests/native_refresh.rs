//! The index refresh before a move of the working files (`native_write::refresh`, Git's `refresh_index`): the same move
//! through Git and through this engine in two copies, each with files touched, copied back, edited, marked and removed
//! beforehand, where the move takes away the attributes the files were written by. Compared are the status, what
//! `git diff-files` names, and for every index entry its size, its flags and whether its stat data are its file's.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::index_txn::IndexTxn;
use sgd_core::native_write::refresh::{Refreshed, refresh_index};
use std::path::Path;
use std::time::{Duration, SystemTime};
use support::*;

const RULES: &str = "*.txt text eol=crlf\n*.id ident\n";

fn commit_all(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

fn set_time(file: &Path, time: SystemTime) {
    std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
}

fn time_of(file: &Path) -> SystemTime {
    std::fs::symlink_metadata(file).unwrap().modified().unwrap()
}

const FILES: [&str; 17] = [
    "a.txt",
    "assumed.txt",
    "copied.txt",
    "edited-restored.txt",
    "edited.txt",
    "empty.txt",
    "gone.txt",
    "grown.txt",
    "keep.id",
    "keep.txt",
    "linked/inside.txt",
    "mode.txt",
    "raw.bin",
    "skipped.txt",
    "sub/deep/keep.txt",
    "touched.id",
    "touched.txt",
];

/// The files of `main`, committed with the rules in force, and on the disk as Git writes them.
fn fill(d: &Path) {
    git_ok(d, &["config", "core.autocrlf", "false"]);
    write(d, ".gitattributes", RULES);
    for file in FILES {
        std::fs::create_dir_all(d.join(file).parent().unwrap()).unwrap();
        let text = match file {
            "empty.txt" => String::new(),
            file if file.ends_with(".id") => format!("$Id$\n{file}\n"),
            file => format!("{file}\nsecond line\n"),
        };
        write(d, file, &text);
    }
    #[cfg(unix)]
    for (link, target) in [("link", "keep.txt"), ("slash", "sub/deep")] {
        std::os::unix::fs::symlink(target, d.join(link)).unwrap();
    }
    commit_all(d, T0, "one");
    rewrite(d);
    assert_eq!(std::fs::read(d.join("keep.txt")).unwrap(), b"keep.txt\r\nsecond line\r\n", "fixture: CRLF");
    assert!(std::fs::read(d.join("keep.id")).unwrap().starts_with(b"$Id: "), "fixture: ident");
}

/// Every working file as Git writes it.
fn rewrite(d: &Path) {
    git_ok(d, &["rm", "-q", "--cached", "-r", "."]);
    git_ok(d, &["reset", "-q", "--hard"]);
}

/// What people and programs do to files between two moves. `trouble` false: only what leaves the content as it was.
fn disturb(d: &Path, trouble: bool) {
    let old = SystemTime::now() - Duration::from_secs(1000);
    set_time(&d.join("touched.txt"), old);
    set_time(&d.join("touched.id"), old);
    // the same bytes and time in a new file
    let (file, spare) = (d.join("copied.txt"), d.join("copied.tmp"));
    let time = time_of(&file);
    std::fs::copy(&file, &spare).unwrap();
    std::fs::rename(&spare, &file).unwrap();
    set_time(&file, time);
    #[cfg(unix)]
    {
        std::fs::remove_file(d.join("link")).unwrap();
        std::os::unix::fs::symlink("keep.txt", d.join("link")).unwrap();
    }
    if !trouble {
        return;
    }
    let edit = |name: &str| {
        let file = d.join(name);
        let mut bytes = std::fs::read(&file).unwrap();
        bytes[0] ^= 1;
        std::fs::write(&file, bytes).unwrap();
    };
    let time = time_of(&d.join("edited-restored.txt"));
    edit("edited-restored.txt");
    set_time(&d.join("edited-restored.txt"), time);
    edit("edited.txt");
    edit("assumed.txt");
    git_ok(d, &["update-index", "--assume-unchanged", "assumed.txt"]);
    write(d, "grown.txt", "grown.txt\r\nsecond line\r\nthird\r\n");
    std::fs::remove_file(d.join("gone.txt")).unwrap();
    write(d, "intended.txt", "not added yet\n");
    git_ok(d, &["add", "-N", "intended.txt"]);
    let nested = d.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    git_ok(&nested, &["init", "-q", "--initial-branch=main"]);
    git_ok(&nested, &["config", "user.name", COMMITTER.0]);
    git_ok(&nested, &["config", "user.email", COMMITTER.1]);
    write(&nested, "n", "n\n");
    commit_all(&nested, T0, "nested");
    git_ok(d, &["-c", "advice.addEmbeddedRepo=false", "add", "nested"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d.join("mode.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();
        // another target of the same length
        std::fs::remove_file(d.join("slash")).unwrap();
        std::os::unix::fs::symlink("sub\\deep", d.join("slash")).unwrap();
        // a folder of tracked files that is a link now: Git does not look beyond it
        std::fs::rename(d.join("linked"), d.join("moved")).unwrap();
        std::os::unix::fs::symlink("moved", d.join("linked")).unwrap();
    }
}

/// One line for each index entry: its size, its flags and how its stat data compare with the file.
fn entries(d: &Path) -> Vec<String> {
    let index = git2::Repository::open(d).unwrap().index().unwrap();
    index
        .iter()
        .map(|entry| {
            let path = String::from_utf8_lossy(&entry.path).into_owned();
            let file = match std::fs::symlink_metadata(d.join(&path)) {
                Err(_) => "no file".to_string(),
                Ok(_) if entry.mode == 0o160000 => "a folder".to_string(),
                Ok(meta) => {
                    let modified = meta.modified().unwrap().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
                    let same_time = entry.mtime.seconds() as u64 == modified;
                    #[cfg(unix)]
                    let same_file = {
                        use std::os::unix::fs::MetadataExt;
                        entry.ino == meta.ino() as u32 && i64::from(entry.ctime.seconds()) == meta.ctime()
                    };
                    #[cfg(not(unix))]
                    let same_file = true;
                    format!("time {same_time} file {same_file}")
                }
            };
            let size = if entry.mode == 0o160000 { 0 } else { entry.file_size };
            // (the low twelve bits are the length of the name)
            format!(
                "{path} {:o} size {size} flags {:x} {:x}: {file}",
                entry.mode,
                entry.flags >> 12,
                entry.flags_extended
            )
        })
        .collect()
}

/// Both copies after the move. Their indexes are made newer than every file first, so that a wrong entry shows.
fn compare(what: &str, git: &Path, native: &Path) {
    assert_eq!(entries(git), entries(native), "{what}: the index entries (Git, ours)");
    for d in [git, native] {
        let index = std::fs::File::options().write(true).open(git_dir(d).join("index")).unwrap();
        index.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
    }
    for args in [&["status", "--porcelain"][..], &["diff-files", "--name-status"][..], &["ls-files", "--stage"][..]] {
        assert_eq!(git_ok(git, args), git_ok(native, args), "{what}: `git {}` (Git, ours)", args.join(" "));
    }
}

fn index_time(d: &Path, racy: bool) {
    let file = time_of(&d.join("keep.txt"));
    let second = Duration::from_secs(1);
    let index = std::fs::File::options().write(true).open(git_dir(d).join("index")).unwrap();
    index.set_modified(if racy { file - second } else { file + second }).unwrap();
}

/// `main` with the rules and `other` without them.
fn two_branches(d: &Path) {
    fill(d);
    git_ok(d, &["switch", "-q", "-c", "other"]);
    std::fs::remove_file(d.join(".gitattributes")).unwrap();
    write(d, "a.txt", "a.txt\nchanged\n");
    git_ok(d, &["add", ".gitattributes", "a.txt"]);
    git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "no rules"]);
    git_ok(d, &["switch", "-q", "main"]);
    rewrite(d);
}

type Setting = (&'static str, bool, &'static [&'static [&'static str]]);

const SETTINGS: [Setting; 7] = [
    ("the index newer than the files", false, &[]),
    ("the files as new as the index", true, &[]),
    ("core.trustctime=false", false, &[&["config", "core.trustctime", "false"]]),
    ("core.checkstat=minimal", false, &[&["config", "core.checkstat", "minimal"]]),
    ("core.checkstat=minimal, racy", true, &[&["config", "core.checkstat", "minimal"]]),
    ("core.filemode=false", false, &[&["config", "core.filemode", "false"]]),
    ("no stat data in the index", false, &[&["read-tree", "HEAD"]]),
];

/// Every write of the index marks a racily clean entry whose file was edited (size 0), so that no later status takes it
/// for clean. Whether the change time counts is the repository's setting: where it does not, an edit that keeps the size and
/// the time is one of them.
#[test]
fn staging_another_file_never_hides_an_edited_one() {
    for (setting, racy, commands) in SETTINGS {
        let what = format!("staging, {setting}");
        let sb = Sandbox::new("refresh_stage");
        let pair = Pair::empty(&sb);
        pair.both(fill);
        std::thread::sleep(Duration::from_millis(1100));
        pair.both(|d| {
            disturb(d, true);
            write(d, "a.txt", "a.txt\r\nmine\r\n");
            for command in commands {
                git_ok(d, command);
            }
            index_time(d, racy);
        });
        std::thread::sleep(Duration::from_millis(1100));
        git_ok(&pair.git, &["add", "a.txt"]);
        let mut txn = IndexTxn::begin(&pair.native, "stage").unwrap();
        txn.stage_paths(&native(), "stage", &["a.txt"]).unwrap();
        txn.commit().unwrap();
        for d in [&pair.git, &pair.native] {
            let index = std::fs::File::options().write(true).open(git_dir(d).join("index")).unwrap();
            index.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        }
        let status = |d: &Path| git_ok(d, &["status", "--porcelain"]);
        assert_eq!(status(&pair.git), status(&pair.native), "{what}: the status (Git, ours)");
    }
}

/// A repository with `count` committed files and an index newer than them.
fn many_files(sb: &Sandbox, count: usize) -> std::path::PathBuf {
    let repo = git2::Repository::init(sb.path("repo")).unwrap();
    repo.config().unwrap().set_bool("core.autocrlf", false).unwrap();
    let workdir = repo.workdir().unwrap().to_path_buf();
    let mut index = repo.index().unwrap();
    let old = SystemTime::now() - Duration::from_secs(100);
    for at in 0..count {
        let path = format!("d{}/{at}.txt", at % 7);
        std::fs::create_dir_all(workdir.join(&path).parent().unwrap()).unwrap();
        std::fs::write(workdir.join(&path), format!("file {at}\n")).unwrap();
        set_time(&workdir.join(&path), old);
        index.add_path(Path::new(&path)).unwrap();
    }
    index.write().unwrap();
    workdir
}

/// What it costs: a clean checkout is one look a file and no reads, the paths of the move are left out, and only the
/// files whose stat data differ are read.
#[test]
fn a_clean_file_is_looked_at_once_and_not_read() {
    let sb = Sandbox::new("refresh_count");
    let workdir = many_files(&sb, 300);
    let git = native();
    let mut txn = IndexTxn::begin(&workdir, "test").unwrap();
    let moved = ["d0/0.txt", "d1/1.txt"];
    let done = refresh_index(&mut txn, &git, "test", moved).unwrap();
    assert_eq!(done, Refreshed { looked_at: 298, read: 0, renewed: 0 });
    drop(txn);
    let now = SystemTime::now() - Duration::from_secs(50);
    for path in ["d2/2.txt", "d3/3.txt", "d1/1.txt"] {
        set_time(&workdir.join(path), now);
    }
    std::fs::write(workdir.join("d4/4.txt"), "file 5\n").unwrap();
    std::fs::write(workdir.join("d5/5.txt"), "longer than before\n").unwrap();
    let mut txn = IndexTxn::begin(&workdir, "test").unwrap();
    let done = refresh_index(&mut txn, &git, "test", moved).unwrap();
    assert_eq!(done, Refreshed { looked_at: 298, read: 3, renewed: 2 }, "two touched, one edited, one resized");
    assert!(txn.commit_if_changed().unwrap());
}

/// A file that is edited after the refresh looked at it, with the size and the second its entry names: the entry must
/// not hide it, however much later the index is written.
#[test]
fn a_file_edited_after_the_refresh_is_not_hidden() {
    let sb = Sandbox::new("refresh_late");
    let workdir = many_files(&sb, 3);
    let git = native();
    let file = workdir.join("d1/1.txt");
    let soon = SystemTime::now() + Duration::from_secs(3);
    set_time(&file, soon);
    let mut txn = IndexTxn::begin(&workdir, "test").unwrap();
    let done = refresh_index(&mut txn, &git, "test", []).unwrap();
    assert_eq!((done.read, done.renewed), (1, 1));
    assert_ne!(txn.index.get_path(Path::new("d1/1.txt"), 0).unwrap().file_size, 0);
    // (some file systems count time in steps of a few milliseconds)
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(&file, "file 7\n").unwrap();
    set_time(&file, soon);
    assert!(txn.commit_if_changed().unwrap());
    let index = git2::Repository::open(&workdir).unwrap().index().unwrap();
    assert_eq!(index.get_path(Path::new("d1/1.txt"), 0).unwrap().file_size, 0, "a later status reads the file");
    assert_ne!(index.get_path(Path::new("d2/2.txt"), 0).unwrap().file_size, 0);
}
