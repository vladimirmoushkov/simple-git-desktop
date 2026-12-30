//! A file that a move of the working folder creates and cannot finish (the disk is full, or the close tells it) is taken
//! back: the same operation goes through once there is room, and nobody has to delete a file by hand first.

use super::support::*;
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const T0: i64 = 1_700_000_000;

fn long(text: &str) -> String {
    format!("{text}\n").repeat(2000)
}

fn commit(d: &Path, time: i64, text: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", text]);
}

/// `other` is one commit after `main`: a changed file, a new one, a new one in new folders, and a file that becomes a
/// folder; where links can be made, a link that becomes a file too. HEAD is on `main`.
fn repository(sb: &Sandbox) -> PathBuf {
    let d = sb.path("repo");
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &["init", "-q", "-b", "main"]);
    git_ok(&d, &["config", "user.name", "T"]);
    git_ok(&d, &["config", "user.email", "t@example.com"]);
    write(&d, "keep.txt", "keep\n");
    write(&d, "tracked.txt", &long("old"));
    write(&d, "turns", "a file\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink("keep.txt", d.join("kind")).unwrap();
    commit(&d, T0, "first");
    git_ok(&d, &["switch", "-q", "-c", "other"]);
    change(&d);
    std::fs::remove_file(d.join("turns")).unwrap();
    write(&d, "turns/in.txt", &long("in a folder now"));
    #[cfg(unix)]
    {
        std::fs::remove_file(d.join("kind")).unwrap();
        write(&d, "kind", &long("a file now"));
    }
    commit(&d, T0 + 10, "second");
    git_ok(&d, &["switch", "-q", "main"]);
    d
}

fn change(d: &Path) {
    write(d, "tracked.txt", &long("new"));
    write(d, "new.txt", &long("added"));
    write(d, "fresh/deep/new.txt", &long("added below"));
}

fn merge(git: &Git, d: &Path) -> anyhow::Result<()> {
    git.merge_branch(&location(d), "main", &head_id(d), "other", None, &Cancel::new())
}

type Run = fn(&Git, &Path) -> anyhow::Result<()>;
type Operation = (&'static str, &'static [&'static str], fn(&Path), Run, &'static str);

const ALL: &[&str] = &[
    "tracked.txt",
    "new.txt",
    "fresh/deep/new.txt",
    "turns/in.txt",
    #[cfg(unix)]
    "kind",
];

/// The operation, the files it writes, what comes before it, the operation, and what `git status` says after it.
const OPERATIONS: &[Operation] = &[
    ("switch", ALL, |_| {}, |git, d| git.switch_noticing(&location(d), "other", None, &Cancel::new()).map(drop), ""),
    ("fast-forward", ALL, |_| {}, merge, ""),
    (
        "merge",
        ALL,
        |d| {
            write(d, "ours.txt", "ours\n");
            commit(d, T0 + 20, "ours");
        },
        merge,
        "",
    ),
    (
        "pull",
        ALL,
        |d| {
            let remote = d.with_file_name("remote.git").to_string_lossy().into_owned();
            git_ok(d, &["clone", "-q", "--bare", ".", &remote]);
            git_ok(d, &["remote", "add", "origin", &remote]);
            git_ok(d, &["fetch", "-q", "origin"]);
            git_ok(d, &["branch", "-q", "--set-upstream-to=origin/other", "main"]);
        },
        |git, d| git.pull(&location(d), None),
        "",
    ),
    (
        "stash apply",
        &["tracked.txt", "new.txt", "fresh/deep/new.txt"],
        |d| {
            change(d);
            git_ok(d, &["add", "-A"]);
            git_ok(d, &["stash", "push", "-q"]);
        },
        |git, d| {
            let place = location(d);
            let stash = git.stashes(&place)?.remove(0);
            git.apply_stash(&place, &stash, false, &Cancel::new()).map(drop)
        },
        "A  fresh/deep/new.txt\nA  new.txt\nM  tracked.txt\n",
    ),
    // (the stash of the first try holds the change: the next one is refused, see below)
    (
        "stash",
        &["tracked.txt"],
        |d| write(d, "tracked.txt", &long("my work")),
        |git, d| {
            let answer = git.stash(&location(d), None, false, &Cancel::new()).map(drop);
            let first = git_ok(d, &["stash", "list", "--format=%H"]);
            let first = first.lines().last().expect("a stash was made");
            assert_eq!(git_ok(d, &["show", &format!("{first}:tracked.txt")]), long("my work"));
            answer
        },
        "",
    ),
    (
        "abort a merge",
        &["tracked.txt"],
        |d| {
            write(d, "keep.txt", "ours\n");
            commit(d, T0 + 20, "ours");
            git_ok(d, &["switch", "-q", "other"]);
            write(d, "keep.txt", "theirs\n");
            commit(d, T0 + 30, "theirs");
            git_ok(d, &["switch", "-q", "main"]);
            assert_ne!(git_try(d, &["merge", "other"]).code, 0, "keep.txt conflicts");
        },
        |git, d| {
            let lost = git.count_lost_with_merge(&location(d))?;
            git.abort_merge(&location(d), &lost, None, &Cancel::new()).map(drop)
        },
        "",
    ),
];

/// Runs `operation` with the step `step` failing as on a full disk.
fn with_full_disk(git: &Git, d: &Path, step: &str, operation: Run) -> String {
    let wanted = step.to_string();
    let hit = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = hit.clone();
    set_failpoint(Some(Box::new(move |name| {
        (name == wanted).then(|| {
            seen.set(true);
            false
        })
    })));
    let answer = operation(git, d);
    set_failpoint(None);
    assert!(hit.get(), "{step} was reached: {answer:?}");
    format!("{:#}", answer.expect_err("a full disk stops it"))
}

#[test]
fn a_move_whose_write_failed_goes_through_the_next_time() {
    let mut wrong = Vec::new();
    for (name, files, before, operation, status) in OPERATIONS {
        for file in *files {
            let last = file.rsplit('/').next().unwrap();
            for step in [format!("worktree:write:{file}"), format!("close:{last}")] {
                let sb = Sandbox::new("unfinished");
                let d = repository(&sb);
                before(&d);
                let git = native_dated(T0 + 100);
                let mut note = |text: String| wrong.push(format!("{name}, {step}: {text}"));
                let said = with_full_disk(&git, &d, &step, *operation);
                // (as a sentence of its own, or after "Cause: ")
                if !said.contains("halfway. The disk is full") && !said.contains(": the disk is full") {
                    note(format!("the cause is not told: {said}"));
                }
                // (of two files of one name the close of the first one met fails)
                if step.starts_with("worktree") && std::fs::symlink_metadata(d.join(file)).is_ok() {
                    note(format!("a part of the file is left: {said}"));
                }
                if *file == "fresh/deep/new.txt" && step.starts_with("worktree") && d.join("fresh").exists() {
                    note("the folders made for it are left".to_string());
                }
                match (operation(&git, &d), *name) {
                    // a stash is complete already, and says how to go on
                    (Err(error), "stash") if error.to_string().contains("already holds everything") => {
                        git_ok(&d, &["reset", "-q", "--hard"]);
                        assert_eq!(git_ok(&d, &["stash", "list"]).lines().count(), 1, "{step}");
                    }
                    (Err(error), _) => {
                        note(format!("the next try stops: {error:#}"));
                        continue;
                    }
                    (Ok(()), "stash") => note("a second stash was made of the rest of the first".to_string()),
                    (Ok(()), _) => {}
                }
                let after = git_ok(&d, &["status", "--porcelain"]);
                if after.trim_end() != status.trim_end() {
                    note(format!("afterwards: {after}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Another program's work on the unfinished file is kept, and the message says that it is there.
#[test]
fn an_unfinished_file_that_another_program_changed_is_kept_and_named() {
    type Act = fn(&Path);
    // the step it happens at, and what the other program does
    let act: [(&str, &str, Act); 4] = [
        ("grown", "unfinished", |path| {
            use std::io::Write;
            std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(b"theirs").unwrap();
        }),
        ("edited in place, the time put back", "unfinished", |path| {
            let (size, time) = std::fs::metadata(path).map(|meta| (meta.len(), meta.modified().unwrap())).unwrap();
            std::fs::write(path, "x".repeat(size as usize)).unwrap();
            std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
        }),
        // (ours is written over its beginning)
        ("written before our write", "write", |path| std::fs::write(path, "theirs\n".repeat(9000)).unwrap()),
        ("exchanged", "unfinished", |path| {
            let size = std::fs::metadata(path).unwrap().len() as usize;
            std::fs::remove_file(path).unwrap();
            std::fs::write(path, "x".repeat(size)).unwrap();
        }),
    ];
    for (what, step, act) in act {
        let sb = Sandbox::new("unfinished_theirs");
        let d = repository(&sb);
        let path = d.join("fresh/deep/new.txt");
        let theirs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (at, kept) = (path.clone(), theirs.clone());
        set_failpoint(Some(Box::new(move |name| {
            let now = name.strip_suffix(":fresh/deep/new.txt")?.strip_prefix("worktree:")?;
            if now == step {
                act(&at);
            }
            if now == "unfinished" {
                *kept.borrow_mut() = std::fs::read(&at).unwrap();
            }
            (now == "write").then_some(false)
        })));
        let answer = native().switch_noticing(&location(&d), "other", None, &Cancel::new());
        set_failpoint(None);
        let said = format!("{:#}", answer.expect_err("a full disk stops it"));
        assert!(said.contains("the unfinished file fresh/deep/new.txt is still there"), "{what}: {said}");
        assert!(!theirs.borrow().is_empty(), "{what}");
        assert_eq!(std::fs::read(&path).unwrap(), *theirs.borrow(), "{what}: it is as they left it");
    }
}
