//! The index refresh before a move of the working files (`native_write::refresh`, as `git update-index --refresh`): the
//! same move through Git and through this engine in two copies, each with files touched, copied back, edited, marked
//! and removed beforehand, where the move takes away the attributes the files were written by. Compared are the status,
//! what `git diff-files` names, and for every index entry its size, its flags and whether its stat data are its file's.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::index_txn::IndexTxn;
use sgd_core::native_write::refresh::{Refreshed, refresh_index, set_by_folders};
use sgd_core::native_write::worktree_writer::set_workers;
use std::path::{Path, PathBuf};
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

/// Every working file as Git writes it. All of them within half a second, however busy or slow the computer is: `index_time` goes
/// by the time of one of them.
fn rewrite(d: &Path) {
    for _ in 0..50 {
        git_ok(d, &["rm", "-q", "--cached", "-r", "."]);
        git_ok(d, &["reset", "-q", "--hard"]);
        let files = git_ok(d, &["ls-files"]);
        let files: Vec<PathBuf> = files.lines().map(|file| d.join(file)).collect();
        let first_and_last = || {
            let times: Vec<SystemTime> = files.iter().map(|file| time_of(file)).collect();
            (*times.iter().min().unwrap(), *times.iter().max().unwrap())
        };
        let half_a_second = Duration::from_millis(500);
        let (first, last) = first_and_last();
        if last.duration_since(first).unwrap() < half_a_second {
            return;
        }
        // Thousands of files take longer than that on a slow disk. Then all get the time of the last, and the index knows it.
        let is_link = |file: &&PathBuf| std::fs::symlink_metadata(file).unwrap().is_symlink();
        for file in files.iter().filter(|file| !is_link(file)) {
            set_time(file, last);
        }
        // (A link by itself: opened, it would be the file that it leads to.)
        #[cfg(unix)]
        for link in files.iter().filter(is_link) {
            let done =
                std::process::Command::new("touch").arg("-h").arg("-r").arg(d.join("keep.txt")).arg(link).status();
            assert!(done.unwrap().success(), "fixture: the time of {}", link.display());
        }
        git_ok(d, &["update-index", "-q", "--refresh"]);
        let (first, last) = first_and_last();
        if last.duration_since(first).unwrap() < half_a_second {
            return;
        }
    }
    panic!("fixture: the times of the files are never within half a second");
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
    // The next command writes the index, and Git then empties the recorded size of an entry whose stat data match its
    // file while the content differs, if the file is as new as the index. Whether `edited-restored.txt` was written in the
    // same tick of the file system's clock as the index before it is chance (likely on Windows), and differed between the
    // two copies. The index is made newer, so that both fixtures are the same; `index_time` sets the case under test.
    index_time(d, false);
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

fn switch(what: &str, pair: &Pair, target: &str) -> bool {
    let oracle = git_try(&pair.git, &["switch", "-q", target]);
    let git = native();
    let at = git.open(&pair.native).unwrap();
    let ours = sgd_core::native_write::switch_branch(&git, &at, target, &Cancel::new());
    assert_eq!(oracle.ok(), ours.is_ok(), "{what}: Git: {}; ours: {:?}", oracle.text(), ours.err());
    oracle.ok()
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

#[test]
fn a_switch_refreshes_the_index_as_git_does() {
    for trouble in [false, true] {
        for (setting, racy, commands) in SETTINGS {
            let what = format!("switch, {setting}, edits {trouble}");
            let sb = Sandbox::new("refresh_switch");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                two_branches(d);
                for command in commands {
                    git_ok(d, command);
                }
            });
            // the changes fall into a later second than the files' own times
            std::thread::sleep(Duration::from_millis(1100));
            pair.both(|d| {
                disturb(d, trouble);
                index_time(d, racy);
            });
            std::thread::sleep(Duration::from_millis(1100));
            assert!(switch(&what, &pair, "other"), "{what}: Git switches");
            compare(&what, &pair.git, &pair.native);
            let status = git_ok(&pair.native, &["status", "--porcelain"]);
            if trouble {
                assert!(status.contains(" M edited.txt"), "{what}: an edited file stays changed: {status}");
            } else {
                assert_eq!(status, "", "{what}: nobody changed a file");
            }
        }
    }
}

/// So many files that several threads look at them, some touched, edited or gone, with the troubles of the other tests among
/// them.
#[test]
fn a_switch_with_many_files_refreshes_the_index_as_git_does() {
    for racy in [false, true] {
        let what = format!("many files, racy {racy}");
        let name = |at: usize| format!("many/d{}/{at}.txt", at % 30);
        let sb = Sandbox::new("refresh_many");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            for at in 0..MANY {
                write(d, &name(at), &format!("file {at}\n"));
            }
            two_branches(d);
        });
        std::thread::sleep(Duration::from_millis(1100));
        pair.both(|d| {
            disturb(d, true);
            let old = SystemTime::now() - Duration::from_secs(1000);
            for at in 0..MANY {
                let file = d.join(name(at));
                match at % 100 {
                    7 => set_time(&file, old),
                    31 => std::fs::write(&file, format!("FILE {at}\r\n")).unwrap(),
                    57 => std::fs::remove_file(&file).unwrap(),
                    _ => {}
                }
            }
            index_time(d, racy);
        });
        std::thread::sleep(Duration::from_millis(1100));
        assert!(switch(&what, &pair, "other"), "{what}: Git switches");
        compare(&what, &pair.git, &pair.native);
        let status = git_ok(&pair.native, &["status", "--porcelain", "--", "many"]);
        let of = |mark: &str| status.lines().filter(|line| line.starts_with(mark)).count();
        assert_eq!((of(" M"), of(" D")), (MANY / 100, MANY / 100), "{what}");
    }
}

const MANY: usize = 2_500;

/// A tracked file that lies beyond a link now and is newer than the index: the switch marks it, so that the next status reads it.
/// Beside it one that nobody changed, which keeps its size.
#[cfg(unix)]
#[test]
fn a_file_beyond_a_link_that_is_newer_than_the_index_is_marked_as_git_does() {
    let sb = Sandbox::new("refresh_newer");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        two_branches(d);
        let later = time_of(&d.join("keep.txt")) + Duration::from_secs(2);
        for file in ["linked/inside.txt", "touched.txt"] {
            set_time(&d.join(file), later);
        }
        git_ok(d, &["update-index", "-q", "--refresh"]);
        std::fs::rename(d.join("linked"), d.join("moved")).unwrap();
        std::os::unix::fs::symlink("moved", d.join("linked")).unwrap();
        index_time(d, false);
    });
    assert!(switch("newer", &pair, "other"), "Git switches");
    for d in [&pair.git, &pair.native] {
        let found = entries(d);
        let size = |file: &str| {
            found.iter().find(|line| line.starts_with(file)).unwrap().split(' ').nth(3).unwrap().to_string()
        };
        assert_eq!((size("linked/inside.txt").as_str(), size("touched.txt") == "0"), ("0", false), "{found:?}");
    }
    compare("newer", &pair.git, &pair.native);
}

/// The same where the link is not the folder of the files but one further above, with several folders of files behind it, and
/// beside it a folder that is one still.
#[cfg(unix)]
#[test]
fn files_further_below_a_link_are_marked_as_git_does() {
    const BEHIND: [&str; 4] = ["top/link/a/1.txt", "top/link/b/2.txt", "top/link/b/c/3.txt", "top/link/z/4.txt"];
    const BESIDE: &str = "top/real/b/5.txt";
    let sb = Sandbox::new("refresh_further_below");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        two_branches(d);
        for file in BEHIND.into_iter().chain([BESIDE]) {
            write(d, file, "deep\r\n");
        }
        commit_all(d, T0 + 90, "deep files");
        git_ok(d, &["switch", "-q", "other"]);
        git_dated_ok(d, T0 + 95, &["cherry-pick", "main"]);
        git_ok(d, &["switch", "-q", "main"]);
        rewrite(d);
        let later = time_of(&d.join("keep.txt")) + Duration::from_secs(2);
        for file in BEHIND.into_iter().chain([BESIDE]) {
            set_time(&d.join(file), later);
        }
        git_ok(d, &["update-index", "-q", "--refresh"]);
        std::fs::rename(d.join("top/link"), d.join("top/moved")).unwrap();
        std::os::unix::fs::symlink("moved", d.join("top/link")).unwrap();
        index_time(d, false);
    });
    assert!(switch("further below", &pair, "other"), "Git switches");
    for d in [&pair.git, &pair.native] {
        let found = entries(d);
        let deep = found.iter().filter(|line| line.starts_with("top/") && line.contains(" size 0 "));
        let marked: Vec<&str> = deep.filter_map(|line| line.split(' ').next()).collect();
        assert_eq!(marked, BEHIND, "{found:?}");
    }
    compare("further below", &pair.git, &pair.native);
}

/// The same size and the time put back: the change time tells, and where the settings leave it out and the index is newer,
/// Git takes the file for clean before the switch and after it, and so does this engine. (Windows has no such time: the one
/// an index holds there is the file's creation. An edit with its time put back is seen only where the content is read.)
#[test]
fn an_edited_file_never_becomes_clean_in_a_switch() {
    for (setting, racy, commands) in SETTINGS {
        let what = format!("an edit with its time put back, {setting}");
        let sb = Sandbox::new("refresh_restored");
        let pair = Pair::empty(&sb);
        pair.both(two_branches);
        std::thread::sleep(Duration::from_millis(1100));
        pair.both(|d| {
            disturb(d, true);
            for command in commands {
                git_ok(d, command);
            }
            index_time(d, racy);
        });
        assert!(switch(&what, &pair, "other"), "{what}: Git switches");
        let [by_git, ours] = [&pair.git, &pair.native].map(|d| {
            let index = std::fs::File::options().write(true).open(git_dir(d).join("index")).unwrap();
            index.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
            git_ok(d, &["status", "--porcelain", "--", "edited-restored.txt"])
        });
        assert_eq!(ours, by_git, "{what} (right: after Git's switch)");
        let blind = if cfg!(windows) {
            !racy && setting != "no stat data in the index"
        } else {
            setting.starts_with("core.trustctime") || setting == "core.checkstat=minimal"
        };
        assert_eq!(by_git.is_empty(), blind, "{what}: {by_git:?}");
    }
}

/// A switch Git refuses leaves the index file as it was, although Git has refreshed it in memory by then.
#[test]
fn a_refused_switch_leaves_the_index_file_as_it_was() {
    let sb = Sandbox::new("refresh_refused");
    let pair = Pair::empty(&sb);
    pair.both(two_branches);
    std::thread::sleep(Duration::from_millis(1100));
    pair.both(|d| {
        disturb(d, true);
        write(d, "a.txt", "mine\n");
    });
    let bytes = |d: &Path| std::fs::read(git_dir(d).join("index")).unwrap();
    let (git, native) = (bytes(&pair.git), bytes(&pair.native));
    assert!(!switch("refused", &pair, "other"), "Git refuses");
    assert!(git == bytes(&pair.git), "Git leaves the index file");
    assert!(native == bytes(&pair.native), "this engine leaves the index file");
}

/// `git stash push` refreshes the index first, then `reset --hard` puts HEAD's files back: here the rules the files were
/// written by are an uncommitted change, so the stash takes them away.
#[test]
fn a_stash_that_takes_a_rule_away_leaves_the_files_clean_as_git_does() {
    for racy in [false, true] {
        let what = format!("stash push, racy {racy}");
        let sb = Sandbox::new("refresh_stash");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            fill(d);
            // HEAD has no rules; the working folder and its files do
            git_ok(d, &["rm", "-q", "--cached", ".gitattributes"]);
            git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "no rules"]);
            git_ok(d, &["add", ".gitattributes"]);
        });
        std::thread::sleep(Duration::from_millis(1100));
        pair.both(|d| {
            disturb(d, false);
            write(d, "a.txt", "a.txt\r\nmine\r\n");
            index_time(d, racy);
        });
        std::thread::sleep(Duration::from_millis(1100));
        git_dated_ok(&pair.git, T0 + 600, &["stash", "push", "-q"]);
        let git = native_dated(T0 + 600);
        let done = git.stash(&git.open(&pair.native).unwrap(), None, false, &Cancel::new()).unwrap();
        assert!(done.created, "{what}");
        compare(&what, &pair.git, &pair.native);
        assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), "", "{what}: everything is HEAD's");
    }
}

/// Taking a side of a conflict is `git checkout --ours -- <path>` and `git add`, which refresh nothing else; the write of
/// the index compares the racily clean entries by the conversion, so a CRLF file nobody changed keeps its size.
#[test]
fn a_side_taken_leaves_the_other_entries_as_git_does() {
    for racy in [false, true] {
        let what = format!("a side taken, racy {racy}");
        let sb = Sandbox::new("refresh_side");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            fill(d);
            git_ok(d, &["switch", "-q", "-c", "theirs"]);
            write(d, "a.txt", "theirs\n");
            git_dated_ok(d, T0 + 60, &["commit", "-qam", "theirs"]);
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "a.txt", "ours\n");
            git_dated_ok(d, T0 + 120, &["commit", "-qam", "ours"]);
            rewrite(d);
            assert!(!git_dated_try(d, T0 + 180, &["merge", "-q", "theirs"]).ok(), "the fixture conflicts");
            index_time(d, racy);
        });
        std::thread::sleep(Duration::from_millis(1100));
        git_ok(&pair.git, &["checkout", "-q", "--ours", "--", "a.txt"]);
        git_ok(&pair.git, &["add", "--", "a.txt"]);
        let git = native();
        let at = git.open(&pair.native).unwrap();
        git.take_conflict_side(&at, "a.txt", sgd_core::ConflictSide::Ours, &Cancel::new()).unwrap();
        compare(&what, &pair.git, &pair.native);
        assert_eq!(git_ok(&pair.native, &["diff-files", "--name-only"]), "", "{what}: nobody changed a file");
    }
}

/// `git submodule update` checks the recorded commit out in the submodule, as a switch does.
#[test]
fn a_submodule_update_refreshes_the_submodule_s_index_as_git_does() {
    for (setting, racy, commands) in SETTINGS {
        for trouble in [false, true] {
            let what = format!("submodule update, {setting}, edits {trouble}");
            let sb = Sandbox::new("refresh_submodule");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                let sub = d.join("sub");
                std::fs::create_dir_all(&sub).unwrap();
                git_ok(&sub, &["init", "-q", "--initial-branch=main"]);
                git_ok(&sub, &["config", "user.name", COMMITTER.0]);
                git_ok(&sub, &["config", "user.email", COMMITTER.1]);
                two_branches(&sub);
                write(d, ".gitmodules", "[submodule \"sub\"]\n\tpath = sub\n\turl = ../nowhere\n");
                git_ok(&sub, &["switch", "-q", "other"]);
                commit_all(d, T0 + 200, "the submodule at other");
                git_ok(&sub, &["switch", "-q", "main"]);
                rewrite(&sub);
                git_ok(d, &["submodule", "--quiet", "init"]);
                for command in commands {
                    git_ok(&sub, command);
                }
            });
            std::thread::sleep(Duration::from_millis(1100));
            pair.both(|d| {
                disturb(&d.join("sub"), trouble);
                index_time(&d.join("sub"), racy);
            });
            std::thread::sleep(Duration::from_millis(1100));
            git_ok(&pair.git, &["submodule", "--quiet", "update", "--", "sub"]);
            let git = native();
            let at = git.open(&pair.native).unwrap();
            git.check_out_recorded_submodules(&at, &["sub".to_string()], None, &Cancel::new())
                .unwrap_or_else(|error| panic!("{what}: {error:#}"));
            compare(&what, &pair.git.join("sub"), &pair.native.join("sub"));
        }
    }
}

/// The same for a pull that moves the branch forward, and for one that Git refuses.
#[test]
fn a_pull_refreshes_the_index_as_git_does() {
    for (setting, racy, commands) in SETTINGS {
        for (trouble, refused) in [(false, false), (true, false), (true, true)] {
            let what = format!("pull, {setting}, edits {trouble}, refused {refused}");
            let sb = Sandbox::new("refresh_pull");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                two_branches(d);
                // the branch to pull is a repository of its own, in which `main` is ahead
                let server = d.with_extension("server");
                git_ok(d, &["clone", "-q", "--bare", ".", server.to_str().unwrap()]);
                git_ok(&server, &["update-ref", "refs/heads/main", "refs/heads/other"]);
                git_ok(d, &["remote", "add", "origin", server.to_str().unwrap()]);
                git_ok(d, &["config", "branch.main.remote", "origin"]);
                git_ok(d, &["config", "branch.main.merge", "refs/heads/main"]);
                for command in commands {
                    git_ok(d, command);
                }
            });
            std::thread::sleep(Duration::from_millis(1100));
            pair.both(|d| {
                disturb(d, trouble);
                if refused {
                    write(d, "a.txt", "mine\n");
                }
                index_time(d, racy);
            });
            std::thread::sleep(Duration::from_millis(1100));
            let bytes = |d: &Path| std::fs::read(git_dir(d).join("index")).unwrap();
            let before = (bytes(&pair.git), bytes(&pair.native));
            let oracle = git_dated_try(&pair.git, T0 + 600, &["pull", "-q", "--ff-only", "--no-rebase"]);
            let git = native_dated(T0 + 600);
            let ours = git.pull_with_progress(&git.open(&pair.native).unwrap(), None, &Cancel::new(), None);
            assert_eq!(oracle.ok(), ours.is_ok(), "{what}: Git: {}; ours: {:?}", oracle.text(), ours.err());
            assert_eq!(oracle.ok(), !refused, "{what}: {}", oracle.text());
            if refused {
                assert!(before.0 == bytes(&pair.git), "{what}: Git leaves the index file");
                assert!(before.1 == bytes(&pair.native), "{what}: this engine leaves the index file");
            } else {
                compare(&what, &pair.git, &pair.native);
            }
        }
    }
}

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
/// files whose stat data differ are read. Where the folders are listed, only those are looked at by their names.
#[test]
fn a_clean_file_is_looked_at_once_and_not_read() {
    for by_folders in [false, true] {
        set_by_folders(Some(by_folders));
        count_the_looks(by_folders);
    }
    set_by_folders(None);
}

fn count_the_looks(by_folders: bool) {
    let sb = Sandbox::new("refresh_count");
    let workdir = many_files(&sb, 300);
    let git = native();
    let mut txn = IndexTxn::begin(&workdir, "test").unwrap();
    let moved = ["d0/0.txt", "d1/1.txt"];
    let done = refresh_index(&mut txn, &git, "test", moved).unwrap();
    let by_name = if by_folders { 0 } else { 298 };
    assert_eq!(done, Refreshed { looked_at: 298, by_name, read: 0, renewed: 0 });
    drop(txn);
    let now = SystemTime::now() - Duration::from_secs(50);
    for path in ["d2/2.txt", "d3/3.txt", "d1/1.txt"] {
        set_time(&workdir.join(path), now);
    }
    std::fs::write(workdir.join("d4/4.txt"), "file 5\n").unwrap();
    std::fs::write(workdir.join("d5/5.txt"), "longer than before\n").unwrap();
    let mut txn = IndexTxn::begin(&workdir, "test").unwrap();
    let done = refresh_index(&mut txn, &git, "test", moved).unwrap();
    let by_name = if by_folders { 4 } else { 298 };
    let two_touched_one_edited_one_resized = Refreshed { looked_at: 298, by_name, read: 3, renewed: 2 };
    assert_eq!(done, two_touched_one_edited_one_resized);
    assert!(txn.commit_if_changed().unwrap());
}

/// The index is the same, byte for byte, however many threads look at the files.
#[test]
fn the_number_of_threads_makes_no_difference_to_the_index() {
    let sb = Sandbox::new("refresh_threads");
    let workdir = many_files(&sb, MANY);
    let now = SystemTime::now() - Duration::from_secs(50);
    for at in (0..MANY).filter(|at| at % 9 == 0) {
        let file = workdir.join(format!("d{}/{at}.txt", at % 7));
        match at % 4 {
            0 | 1 => set_time(&file, now),
            2 => std::fs::write(&file, format!("FILE {at}\n")).unwrap(),
            _ => std::fs::remove_file(&file).unwrap(),
        }
    }
    let file = workdir.join(".git").join("index");
    let (before, time) = (std::fs::read(&file).unwrap(), time_of(&file));
    let git = native();
    let mut first = None;
    for workers in [Some(1), None, Some(2), Some(8), Some(3)] {
        std::fs::write(&file, &before).unwrap();
        set_time(&file, time);
        set_workers(workers);
        let mut txn = IndexTxn::begin(&workdir, "test").unwrap();
        let done = refresh_index(&mut txn, &git, "test", ["d0/0.txt"]).unwrap();
        assert!(txn.commit_if_changed().unwrap());
        set_workers(None);
        let found = (done, std::fs::read(&file).unwrap());
        assert_eq!(found.0.looked_at, MANY - 1);
        assert!(found.0.renewed > 100 && found.0.read > found.0.renewed, "{done:?}");
        let first = first.get_or_insert_with(|| found.clone());
        assert!(*first == found, "{workers:?} workers: {done:?}, with one {:?}", first.0);
    }
}

/// A file that is edited after the refresh looked at it, with the size and the second its entry names: the entry must
/// not hide it, however much later the index is written.
#[test]
fn a_file_edited_after_the_refresh_is_not_hidden() {
    let sb = Sandbox::new("refresh_late");
    let workdir = many_files(&sb, 3);
    let git = native();
    let file = workdir.join("d1/1.txt");
    let seconds = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() + 3;
    let soon = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_millis(100);
    set_time(&file, soon);
    let mut txn = IndexTxn::begin(&workdir, "test").unwrap();
    let done = refresh_index(&mut txn, &git, "test", []).unwrap();
    assert_eq!((done.read, done.renewed), (1, 1));
    assert_ne!(txn.index.get_path(Path::new("d1/1.txt"), 0).unwrap().file_size, 0);
    // (some file systems count time in steps of a few milliseconds)
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(&file, "file 7\n").unwrap();
    // the same time again, which only the change time tells; Windows has none, so there it is later in the same second
    set_time(&file, if cfg!(windows) { soon + Duration::from_millis(50) } else { soon });
    assert!(txn.commit_if_changed().unwrap());
    let index = git2::Repository::open(&workdir).unwrap().index().unwrap();
    assert_eq!(index.get_path(Path::new("d1/1.txt"), 0).unwrap().file_size, 0, "a later status reads the file");
    assert_ne!(index.get_path(Path::new("d2/2.txt"), 0).unwrap().file_size, 0);
}

/// The refresh by the listings of the folders and the one by the names of the files write the same index, byte for byte: for
/// files that were touched, copied, edited, resized, marked, removed or replaced by something else, a file whose name has other
/// capitals than the index says, a folder with one tracked file, and one with many others beside its tracked files.
#[test]
fn the_listing_of_a_folder_says_what_the_looks_by_name_say() {
    for (setting, racy, commands) in SETTINGS {
        let sb = Sandbox::new("refresh_listed");
        let d = sb.path("repo");
        std::fs::create_dir_all(&d).unwrap();
        git_ok(&d, &["init", "-q", "--initial-branch=main"]);
        git_ok(&d, &["config", "user.name", COMMITTER.0]);
        git_ok(&d, &["config", "user.email", COMMITTER.1]);
        for name in ["crowded/a.txt", "crowded/z.txt", "one/alone.txt", "capitals/Name.txt", "capitals/b.txt"] {
            write(&d, name, &format!("{name}\n"));
        }
        for name in ["was/a-file.txt", "was/a-link.txt", "was/a-folder/x.txt", "was/a-folder/y.txt", "was/there.txt"] {
            write(&d, name, &format!("{name}\n"));
        }
        fill(&d);
        for command in commands {
            git_ok(&d, command);
        }
        std::thread::sleep(Duration::from_millis(1100));
        disturb(&d, true);
        for number in 0..300 {
            write(&d, &format!("crowded/other-{number}.txt"), "not tracked\n");
        }
        // (a disk that tells capitals apart has no `Name.txt` then)
        std::fs::rename(d.join("capitals/Name.txt"), d.join("capitals/between")).unwrap();
        std::fs::rename(d.join("capitals/between"), d.join("capitals/NAME.txt")).unwrap();
        std::fs::remove_file(d.join("was/a-file.txt")).unwrap();
        std::fs::create_dir(d.join("was/a-file.txt")).unwrap();
        std::fs::remove_dir_all(d.join("was/a-folder")).unwrap();
        write(&d, "was/a-folder", "a file\n");
        #[cfg(unix)]
        {
            std::fs::remove_file(d.join("was/a-link.txt")).unwrap();
            std::os::unix::fs::symlink("there.txt", d.join("was/a-link.txt")).unwrap();
        }
        index_time(&d, racy);

        let index = git_dir(&d).join("index");
        let (before, time) = (std::fs::read(&index).unwrap(), time_of(&index));
        let git = native();
        let [by_name, listed] = [false, true].map(|by_folders| {
            std::fs::write(&index, &before).unwrap();
            set_time(&index, time);
            set_by_folders(Some(by_folders));
            let mut txn = IndexTxn::begin(&d, "test").unwrap();
            let done = refresh_index(&mut txn, &git, "test", []).unwrap();
            set_by_folders(None);
            txn.commit_if_changed().unwrap();
            (done, std::fs::read(&index).unwrap())
        });
        assert_eq!(Refreshed { by_name: 0, ..by_name.0 }, Refreshed { by_name: 0, ..listed.0 }, "{setting}");
        assert!(by_name.1 == listed.1, "{setting}: another index");
        // (without stat data in the index no file is clean before it was read, and racy ones are read too)
        let is_asked_less = listed.0.by_name < by_name.0.by_name;
        assert_eq!(is_asked_less, !racy && setting != "no stat data in the index", "{setting}: {by_name:?} {listed:?}");
        assert!(by_name.0.read > 0 && by_name.0.looked_at > 20, "{setting}: {:?}", by_name.0);
    }
}

/// A file that got new content through another name of it (a hard link), and one that a program has written and still has open:
/// Windows is late with their sizes and times in the listing of the folder. A move that leaves them alone leaves them changed, as
/// Git's does, and one that would write them is refused, as Git's is.
#[test]
fn a_change_that_a_listing_is_late_with_stays_visible() {
    use std::io::Write;
    // (`waits`: the first status is asked when the file is closed. One that was asked before would have looked at it by its name,
    // which can bring the listing up to date.)
    for case in 0..8 {
        let [longer, is_moved, waits] = [1, 2, 4].map(|bit| case & bit != 0);
        let what = format!("longer {longer}, the move writes them {is_moved}, first asked when closed {waits}");
        let sb = Sandbox::new("refresh_late_listing");
        let pair = Pair::empty(&sb);
        let names = ["edited.txt", "grown.txt"];
        let other_name = |d: &Path| git_dir(d).join("other-name");
        pair.both(|d| {
            two_branches(d);
            if is_moved {
                git_ok(d, &["switch", "-q", "other"]);
                names.iter().for_each(|name| write(d, name, "of the other branch\n"));
                git_ok(d, &["add", "--", names[0], names[1]]);
                git_dated_ok(d, T0 + 120, &["commit", "-q", "-m", "both"]);
                git_ok(d, &["switch", "-q", "main"]);
            }
            std::fs::hard_link(d.join(names[0]), other_name(d)).unwrap();
            rewrite_index(d);
        });
        std::thread::sleep(Duration::from_millis(1100));
        let new = |d: &Path, name: &str| {
            let mut bytes = std::fs::read(d.join(name)).unwrap();
            bytes[0] ^= 1;
            bytes.extend_from_slice(if longer { b"more" } else { b"" });
            bytes
        };
        let expected = names.map(|name| new(&pair.native, name));
        let open = [&pair.git, &pair.native].map(|d| {
            let through_the_other = new(d, names[0]);
            std::fs::write(other_name(d), through_the_other).unwrap();
            let bytes = new(d, names[1]);
            let mut file = std::fs::File::options().write(true).open(d.join(names[1])).unwrap();
            file.write_all(&bytes).unwrap();
            file
        });
        assert_eq!(switch(&what, &pair, "other"), !is_moved, "{what}: Git switches");
        // Our own status asks the listings too, as Git's does with `core.fscache`, which the installer of Git for Windows sets: it
        // may be as late as that one, never later. (So Git's is asked before it: what the listing learns in between is no fault.
        // Git's without that setting is asked last: it looks at each file by its name.)
        let who = ["Git's with core.fscache", "ours", "Git's without"];
        let status = |moment: &str| {
            let (git, at, d) = (native(), location(&pair.native), &pair.native);
            let by_git = |fscache: &str| -> Vec<String> {
                let args = ["--no-optional-locks", "-c", fscache, "status", "--porcelain"];
                git_ok(d, &args).lines().map(|line| line[3..].to_string()).collect()
            };
            let cached = by_git("core.fscache=true");
            let ours: Vec<String> = git.status(&at).unwrap().changes.into_iter().map(|change| change.path).collect();
            let all = [cached, ours, by_git("core.fscache=false")];
            let seen = all.map(|status| names.map(|name| status.iter().any(|path| path == name)));
            for (who, [linked, open]) in who.iter().zip(seen) {
                println!("EVIDENCE|late listing|{what}, {moment}|{who}: the hard link {linked}, the open file {open}");
            }
            let [cached, ours, by_name] = seen;
            assert_eq!(by_name, [true; 2], "{what}, {moment}: Git's look by name");
            for (at, name) in names.iter().enumerate() {
                assert!(
                    ours[at] || !cached[at],
                    "{what}, {moment}: Git's status with core.fscache shows {name}, ours does not"
                );
            }
            // (nowhere else is a listing late, and on Windows it is not once the file was opened by its own name)
            let is_late = cfg!(windows) && moment != "opened by its own name";
            assert!(is_late || ours == [true; 2], "{what}, {moment}: {ours:?}");
        };
        if !waits {
            status("still open");
        }
        drop(open);
        status("closed");
        for name in names {
            drop(std::fs::File::open(pair.native.join(name)).unwrap());
        }
        status("opened by its own name");
        for d in [&pair.git, &pair.native] {
            for (name, expected) in names.iter().zip(&expected) {
                assert!(std::fs::read(d.join(name)).unwrap() == *expected, "{what}: the content of {name}");
            }
            let status = git_ok(d, &["-c", "core.fscache=false", "status", "--porcelain"]);
            assert_eq!(status, " M edited.txt\n M grown.txt\n", "{what}: {}", d.display());
        }
        compare(&what, &pair.git, &pair.native);
    }
}

/// The index knows the files as they are now, and is newer than they are.
fn rewrite_index(d: &Path) {
    git_ok(d, &["update-index", "-q", "--refresh"]);
    index_time(d, false);
}
