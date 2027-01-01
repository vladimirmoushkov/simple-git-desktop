//! The proof looks at the disk ahead of its loop, on several threads, for a long list of paths. What it answers must be
//! what the one-thread loop answers: the same refusal text (with the same order of its lists), and the same files.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::switch_branch_with_notices;
use sgd_core::native_write::worktree_guard::{prelook_runs, set_prelook_at};
use std::path::Path;
use support::*;

const FOLDERS: usize = 30;
const PER_FOLDER: usize = 25;

fn name(folder: usize, file: usize) -> String {
    format!("d{folder:02}/sub{}/f{file:02}.txt", file % 3)
}

/// `main` and `other` that differ in every file: 750 changes in 30 folders.
fn repository(sb: &Sandbox, name_of_folder: &str) -> std::path::PathBuf {
    let dir = sb.path(name_of_folder);
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    git_ok(&dir, &["config", "core.autocrlf", "false"]);
    for folder in 0..FOLDERS {
        for file in 0..PER_FOLDER {
            write(&dir, &name(folder, file), &format!("main {folder} {file}\n"));
        }
    }
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    git_ok(&dir, &["switch", "-q", "-c", "other"]);
    for folder in 0..FOLDERS {
        for file in 0..PER_FOLDER {
            write(&dir, &name(folder, file), &format!("other {folder} {file}\n"));
        }
        // a file only `other` has
        write(&dir, &format!("d{folder:02}/new.txt"), "new\n");
    }
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    git_ok(&dir, &["switch", "-q", "main"]);
    dir
}

fn answer(dir: &Path, at: usize) -> (String, Vec<(String, String)>) {
    let before = prelook_runs();
    set_prelook_at(Some(at));
    let outcome = switch_branch_with_notices(&native(), &location(dir), "other", &Cancel::new());
    set_prelook_at(None);
    // the look-ahead ran when it was asked to (tests run side by side, so this only counts a run, never a non-run)
    assert!(at == usize::MAX || prelook_runs() > before, "the look-ahead did not run");
    let text = match outcome {
        Ok(notices) => format!("ok {notices:?}"),
        Err(error) => format!("{error:#}").replace(&dir.to_string_lossy().to_string(), "<repo>"),
    };
    let mut files = Vec::new();
    for folder in 0..FOLDERS {
        for file in [0, 7, 24] {
            let path = name(folder, file);
            files.push((path.clone(), std::fs::read_to_string(dir.join(&path)).unwrap_or_default()));
        }
    }
    (text, files)
}

/// A clean switch of 750 files: the same files and notices with the look-ahead on and off.
#[test]
fn a_long_clean_switch_is_the_same_with_the_look_ahead() {
    let sb = Sandbox::new("prelook_clean");
    let (ahead, serial) = (repository(&sb, "ahead"), repository(&sb, "serial"));
    let (a, s) = (answer(&ahead, 1), answer(&serial, usize::MAX));
    assert!(a.0.starts_with("ok"), "{}", a.0);
    assert_eq!(a, s);
    assert_eq!(read(&ahead, "d03/sub1/f04.txt"), "other 3 4\n");
}

/// A refused switch: untracked files where `other` adds files, edited files and a file made a folder; the refusal's
/// text, with the order of its lists, is the same.
#[test]
fn a_refusal_reads_the_same_with_the_look_ahead() {
    let sb = Sandbox::new("prelook_refuse");
    let (ahead, serial) = (repository(&sb, "ahead"), repository(&sb, "serial"));
    for dir in [&ahead, &serial] {
        for folder in [2, 9, 17, 29] {
            // somebody's file at a name `other` adds
            write(dir, &format!("d{folder:02}/new.txt"), "mine\n");
            // an edited tracked file that `other` changes
            write(dir, &name(folder, 5), "edited\n");
        }
        // a name that `other` writes as a file, here a folder
        std::fs::remove_file(dir.join(name(11, 3))).unwrap();
        std::fs::create_dir_all(dir.join(name(11, 3))).unwrap();
        write(dir, &format!("{}/inside.txt", name(11, 3)), "x\n");
    }
    let (a, s) = (answer(&ahead, 1), answer(&serial, usize::MAX));
    assert!(!a.0.starts_with("ok"), "refused: {}", a.0);
    assert_eq!(a.0, s.0, "the refusal text");
    assert_eq!(a, s);
}

/// A folder made unreadable for the length of one test (the helper of `g2fix3_writer.rs`, which lives in another test
/// binary).
struct Unreadable {
    path: std::path::PathBuf,
    #[cfg(windows)]
    user: String,
}

impl Unreadable {
    #[cfg(windows)]
    fn make(path: &Path) -> Option<Unreadable> {
        let user = std::env::var("USERNAME").ok()?;
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg(format!("{user}:(RX)"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        let guard = Unreadable { path: path.to_path_buf(), user };
        (status.success() && std::fs::read_dir(path).is_err()).then_some(guard)
    }

    #[cfg(unix)]
    fn make(path: &Path) -> Option<Unreadable> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).ok()?;
        let guard = Unreadable { path: path.to_path_buf() };
        std::fs::read_dir(path).is_err().then_some(guard)
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.user)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// A file whose reading is denied, with the size and the times that the index has: Git replaces it unread in a switch, and so do we.
/// The denial is there before the file is: a later one is a change of the file, which moves its change time.
#[test]
fn a_file_that_cannot_be_read_is_replaced_where_git_replaces_it() {
    let sb = Sandbox::new("prelook_unread_file");
    let mut said = Vec::new();
    for side in ["git", "ours"] {
        let dir = sb.path(side);
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
        git_ok(&dir, &["config", "user.name", COMMITTER.0]);
        git_ok(&dir, &["config", "user.email", COMMITTER.1]);
        git_ok(&dir, &["config", "core.autocrlf", "false"]);
        write(&dir, ".gitattributes", "late filter=late\n");
        write(&dir, "late", "late\n");
        for (branch, text) in [("main", "main\n"), ("other", "othr\n")] {
            if branch == "other" {
                git_ok(&dir, &["switch", "-q", "-c", "other"]);
            }
            write(&dir, "d/f.txt", text);
            git_ok(&dir, &["add", "."]);
            git_dated_ok(&dir, T0, &["commit", "-q", "-m", branch]);
        }
        git_ok(&dir, &["switch", "-q", "main"]);
        for name in ["d/f.txt", "late"] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        // (the index is written after the second file, which takes its time: so it is younger than the first one)
        let slowly = ["-c", "filter.late.smudge=sleep 2; cat", "checkout-index", "-u", "--", "d/f.txt", "late"];
        let file = dir.join("d/f.txt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // (nothing that Git makes there can be read, the index too)
            let slowly = format!("alias.slowly=!umask 0444; git -c '{}' {}", slowly[1], slowly[2..].join(" "));
            git_ok(&dir, &["-c", &slowly, "slowly"]);
            std::fs::set_permissions(dir.join(".git/index"), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        #[cfg(windows)]
        let user = {
            let user = std::env::var("USERNAME").unwrap();
            let denied = std::process::Command::new("icacls")
                .arg(dir.join("d"))
                .args(["/deny", &format!("{user}:(OI)(IO)(RD)")])
                .output()
                .unwrap();
            assert!(denied.status.success(), "{denied:?}");
            git_ok(&dir, &slowly);
            user
        };
        if std::fs::read(&file).is_ok() {
            eprintln!("NOT RUN: a file that cannot be read: this account reads it whatever its permissions say");
            return;
        }
        // (not asked of the second file, which is as young as the index: Git would have to read it)
        assert!(git_try(&dir, &["diff-files", "--quiet", "--", "d/f.txt"]).ok(), "fixture: Git takes it for unchanged");
        let outcome = match side {
            "git" => git_try(&dir, &["switch", "-q", "other"]).ok(),
            _ => match switch_branch_with_notices(&native(), &location(&dir), "other", &Cancel::new()) {
                Ok(notices) => {
                    assert!(notices.is_empty(), "{notices:?}");
                    true
                }
                Err(error) => {
                    println!("EVIDENCE|a file that cannot be read|ours: {error:#}");
                    false
                }
            },
        };
        #[cfg(windows)]
        {
            let given =
                std::process::Command::new("icacls").arg(dir.join("d")).args(["/remove:d", &user]).output().unwrap();
            assert!(given.status.success(), "{given:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        said.push((outcome, read(&dir, "d/f.txt"), git_ok(&dir, &["symbolic-ref", "--short", "HEAD"])));
    }
    println!("EVIDENCE|a file that cannot be read|Git: {:?}", said[0]);
    assert_eq!(said[0], said[1], "Git, ours");
}

/// Two folders that cannot be read, one early and one late in the change order and far apart (300 folders between
/// them, so in different chunks of the look-ahead), each with several changed files: the refusal names each once, in the
/// order of the serial loop, with the look-ahead on and off.
#[test]
fn unreadable_folders_in_different_chunks_are_named_in_the_serial_order() {
    let sb = Sandbox::new("prelook_unreadable");
    let build = |folder: &str| {
        let dir = sb.path(folder);
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
        git_ok(&dir, &["config", "user.name", COMMITTER.0]);
        git_ok(&dir, &["config", "user.email", COMMITTER.1]);
        git_ok(&dir, &["config", "core.autocrlf", "false"]);
        let names: Vec<String> = ["a/f1.txt", "a/f2.txt", "a/f3.txt", "zz/g1.txt", "zz/g2.txt"]
            .iter()
            .map(|n| n.to_string())
            .chain((0..300).map(|i| format!("m{i:03}/x.txt")))
            .collect();
        for name in &names {
            write(&dir, name, "main\n");
        }
        git_ok(&dir, &["add", "."]);
        git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
        git_ok(&dir, &["switch", "-q", "-c", "other"]);
        for name in &names {
            write(&dir, name, "other\n");
        }
        git_ok(&dir, &["add", "."]);
        git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
        git_ok(&dir, &["switch", "-q", "main"]);
        dir
    };
    let (ahead, serial) = (build("ahead"), build("serial"));
    let mut guards = Vec::new();
    for dir in [&ahead, &serial] {
        for folder in ["a", "zz"] {
            match Unreadable::make(&dir.join(folder)) {
                Some(guard) => guards.push(guard),
                None => {
                    eprintln!("not run: this account can read a folder whatever its permissions say");
                    return;
                }
            }
        }
    }
    let run = |dir: &Path, at: usize| {
        let before = prelook_runs();
        set_prelook_at(Some(at));
        let outcome = switch_branch_with_notices(&native(), &location(dir), "other", &Cancel::new());
        set_prelook_at(None);
        assert!(at == usize::MAX || prelook_runs() > before, "the look-ahead did not run");
        format!("{:#}", outcome.expect_err("refused")).replace(&dir.to_string_lossy().to_string(), "<repo>")
    };
    let (a, s) = (run(&ahead, 1), run(&serial, usize::MAX));
    drop(guards);
    assert_eq!(a, s, "the refusal text");
    assert!(a.contains("could not be read, so what it holds is unknown: a, zz;"), "{a}");
    assert_eq!(read(&ahead, "m100/x.txt"), "main\n", "nothing was written");
}
