//! What artifacts/nogit/design/abort-and-flush-behaviour.md says of `git cherry-pick --abort` and `git merge --abort`, one row
//! after the other, against Git: the files, the index, HEAD, the logs and the state files. Where the engine is meant to
//! differ the row says how.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::Path;
use support::*;

const STATE: [&str; 9] = [
    "ORIG_HEAD",
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "MERGE_AUTOSTASH",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "SQUASH_MSG",
    "AUTO_MERGE",
];
const FILES: [&str; 7] = ["clash", "theirs", "ours", "gone", "del", "new", "extra"];

/// What the engine is meant to do with a row.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Meant {
    /// What Git does: done with the same result, or refused with nothing changed.
    AsGit,
    /// Git goes on, or loses something, where the engine refuses with nothing changed.
    Refuses,
    /// Git refuses, and the engine goes back to the start.
    GoesBack,
}
use Meant::{AsGit, GoesBack, Refuses};

type Edit = fn(&Path);
type Row = (&'static str, Edit, Meant);

fn append(d: &Path, name: &str, more: &str) {
    let text = std::fs::read_to_string(d.join(name)).unwrap();
    write(d, name, &format!("{text}{more}"));
}

fn remove(d: &Path, name: &str) {
    std::fs::remove_file(d.join(name)).unwrap();
}

fn stage(d: &Path, name: &str) {
    git_ok(d, &["add", "-A", "--", name]);
}

fn folder(d: &Path, name: &str) {
    remove(d, name);
    write(d, &format!("{name}/x"), "x\n");
}

fn id(d: &Path, name: &str) -> String {
    git_ok(d, &["rev-parse", name])
}

fn in_git(d: &Path, name: &str, text: &str) {
    std::fs::write(git_dir(d).join(name), text).unwrap();
}

fn not_in_git(d: &Path, name: &str) {
    std::fs::remove_file(git_dir(d).join(name)).unwrap();
}

/// The files as they are (a folder by what is in it, a file with its mode), the snapshot and the state files.
fn whole(d: &Path) -> String {
    let mut out = snapshot(d);
    for name in FILES {
        let path = d.join(name);
        let what = match std::fs::symlink_metadata(&path) {
            Err(_) => "is not there".to_string(),
            Ok(meta) if meta.is_dir() => {
                format!("is a folder with {} in it", std::fs::read_dir(&path).unwrap().count())
            }
            Ok(meta) => format!("{} {:?}", executable(&meta), std::fs::read_to_string(&path).unwrap()),
        };
        out.push_str(&format!("{name}: {what}\n"));
    }
    for name in STATE {
        if let Ok(text) = std::fs::read_to_string(git_dir(d).join(name)) {
            out.push_str(&format!("[{name}] {text}\n"));
        }
    }
    let mut sequence: Vec<String> = std::fs::read_dir(git_dir(d).join("sequencer"))
        .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    sequence.sort();
    out + &format!("sequencer: {sequence:?}\n")
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn make_executable(d: &Path, name: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(d.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Conflicts in `clash` and `del`; `side` changes `theirs`, deletes `gone` and adds `new`; `ours` is changed on `main` only.
fn branches(d: &Path) {
    for name in ["clash", "theirs", "ours", "gone", "del"] {
        write(d, name, &format!("{name}\n"));
    }
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
    git_ok(d, &["switch", "-q", "-c", "side"]);
    write(d, "first", "first\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 5, &["commit", "-q", "-m", "first"]);
    for name in ["clash", "theirs", "new"] {
        write(d, name, "side\n");
    }
    remove(d, "gone");
    remove(d, "del");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "side"]);
    git_ok(d, &["switch", "-q", "main"]);
    for name in ["clash", "ours", "del"] {
        write(d, name, "main\n");
    }
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 20, &["commit", "-q", "-m", "main"]);
}

/// Brings two copies into the same state with Git, edits both, aborts one with each, and adds what is wrong to `wrong`.
fn compare(
    kind: &str,
    begin: &dyn Fn(&Path),
    abort: &[&str],
    engine: &dyn Fn(&Path) -> anyhow::Result<()>,
    row: Row,
    wrong: &mut Vec<String>,
) {
    let (what, edit, meant) = row;
    let sb = Sandbox::new("abort_table");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        branches(d);
        begin(d);
        // (a time that is not that of the merge, so that nothing hangs on two saves within one tick)
        std::thread::sleep(std::time::Duration::from_millis(15));
        edit(d);
    });
    let start = whole(&pair.native);
    assert_eq!(start, whole(&pair.git), "{kind}: {what}: the two copies differ at the start");
    let git = git_dated_try(&pair.git, T0 + 60, abort);
    let ours = engine(&pair.native);
    let (after, theirs) = (whole(&pair.native), whole(&pair.git));
    let said = match &ours {
        Ok(()) => "done".to_string(),
        Err(error) => format!("refused: {error:#}"),
    };
    let right = match meant {
        AsGit => ours.is_ok() == git.ok() && after == theirs,
        Refuses => ours.is_err() && after == start,
        GoesBack => !git.ok() && ours.is_ok() && !after.contains("[MERGE_HEAD]") && !after.contains("<<<<"),
    };
    if !right || (ours.is_err() && after != start) {
        wrong.push(format!(
            "== {kind}: {what} ({meant:?})\nGit {}: {}\nours {said}\n{}",
            git.code,
            git.text().trim(),
            lines_that_differ(&theirs, &after)
        ));
    }
}

fn lines_that_differ(git: &str, ours: &str) -> String {
    let only = |one: &str, other: &str, who: &str| -> String {
        let there: Vec<&str> = other.lines().collect();
        one.lines().filter(|line| !there.contains(line)).map(|line| format!("  {who}: {line}\n")).collect()
    };
    only(git, ours, "Git") + &only(ours, git, "ours")
}

/// The rows about files, for a merge and for a pick.
fn files() -> Vec<Row> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut rows: Vec<Row> = vec![
        ("nothing", |_| {}, AsGit),
        ("in conflict: edited", |d| append(d, "clash", "mine\n"), AsGit),
        ("in conflict: staged", |d| stage(d, "clash"), AsGit),
        (
            "in conflict: staged, edited again",
            |d| {
                stage(d, "clash");
                append(d, "clash", "mine\n");
            },
            AsGit,
        ),
        ("in conflict: deleted", |d| remove(d, "clash"), AsGit),
        (
            "in conflict: deleted and staged",
            |d| {
                remove(d, "clash");
                stage(d, "clash");
            },
            AsGit,
        ),
        ("in conflict: a folder in its place", |d| folder(d, "clash"), AsGit),
        ("theirs: edited", |d| append(d, "theirs", "mine\n"), AsGit),
        (
            "theirs: edited and staged",
            |d| {
                append(d, "theirs", "mine\n");
                stage(d, "theirs");
            },
            AsGit,
        ),
        (
            "theirs: staged, edited again",
            |d| {
                append(d, "theirs", "mine\n");
                stage(d, "theirs");
                append(d, "theirs", "more\n");
            },
            AsGit,
        ),
        ("theirs: deleted", |d| remove(d, "theirs"), AsGit),
        (
            "theirs: deleted and staged",
            |d| {
                remove(d, "theirs");
                stage(d, "theirs");
            },
            AsGit,
        ),
        ("theirs: a folder in its place", |d| folder(d, "theirs"), AsGit),
        // (the content is the merge's, so nothing can be lost)
        (
            "theirs: saved again as it was",
            |d| {
                let file = std::fs::File::options().write(true).open(d.join("theirs")).unwrap();
                file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)).unwrap();
            },
            GoesBack,
        ),
        ("ours: edited", |d| append(d, "ours", "mine\n"), AsGit),
        (
            "ours: edited and staged",
            |d| {
                append(d, "ours", "mine\n");
                stage(d, "ours");
            },
            AsGit,
        ),
        ("ours: deleted", |d| remove(d, "ours"), AsGit),
        (
            "ours: deleted and staged",
            |d| {
                remove(d, "ours");
                stage(d, "ours");
            },
            AsGit,
        ),
        ("ours: a folder in its place", |d| folder(d, "ours"), AsGit),
        ("new: edited", |d| append(d, "new", "mine\n"), AsGit),
        (
            "new: edited and staged",
            |d| {
                append(d, "new", "mine\n");
                stage(d, "new");
            },
            AsGit,
        ),
        ("new: deleted", |d| remove(d, "new"), AsGit),
        ("new: a folder in its place", |d| folder(d, "new"), AsGit),
        ("changed here, deleted there: edited", |d| append(d, "del", "mine\n"), AsGit),
        (
            "changed here, deleted there: gone",
            |d| {
                remove(d, "del");
                stage(d, "del");
            },
            AsGit,
        ),
        ("deleted there: made again", |d| write(d, "gone", "mine\n"), AsGit),
        ("deleted there: made again as it was", |d| write(d, "gone", "gone\n"), AsGit),
        (
            "deleted there: made again and staged",
            |d| {
                write(d, "gone", "mine\n");
                stage(d, "gone");
            },
            AsGit,
        ),
        ("deleted there: a folder with a file", |d| write(d, "gone/x", "x\n"), AsGit),
        ("deleted there: an empty folder", |d| std::fs::create_dir(d.join("gone")).unwrap(), AsGit),
        ("untracked elsewhere", |d| write(d, "extra", "x\n"), AsGit),
        (
            "a new file staged",
            |d| {
                write(d, "extra", "x\n");
                stage(d, "extra");
            },
            AsGit,
        ),
        (
            "a new file staged, edited again",
            |d| {
                write(d, "extra", "x\n");
                stage(d, "extra");
                append(d, "extra", "mine\n");
            },
            AsGit,
        ),
    ];
    #[cfg(unix)]
    rows.extend([
        ("in conflict: mode", (|d| make_executable(d, "clash")) as Edit, AsGit),
        ("theirs: mode", |d| make_executable(d, "theirs"), AsGit),
        ("ours: mode", |d| make_executable(d, "ours"), AsGit),
    ]);
    rows
}

#[test]
fn an_aborted_merge_is_gits_row_for_row() {
    let mut rows = files();
    rows.extend([
        ("MERGE_HEAD is gone", (|d| not_in_git(d, "MERGE_HEAD")) as Edit, AsGit),
        ("MERGE_MSG is gone", |d| not_in_git(d, "MERGE_MSG"), AsGit),
        ("MERGE_MODE is gone", |d| not_in_git(d, "MERGE_MODE"), AsGit),
        ("AUTO_MERGE is gone", |d| not_in_git(d, "AUTO_MERGE"), AsGit),
        ("MERGE_HEAD is empty", |d| in_git(d, "MERGE_HEAD", ""), AsGit),
        ("MERGE_HEAD names nothing", |d| in_git(d, "MERGE_HEAD", "rubbish\n"), AsGit),
        (
            "other state files are there",
            |d| {
                in_git(d, "SQUASH_MSG", "x\n");
                for name in ["CHERRY_PICK_HEAD", "REVERT_HEAD"] {
                    in_git(d, name, &id(d, "HEAD"));
                }
            },
            AsGit,
        ),
        (
            "the branch has a new commit of the same files",
            |d| {
                let made = git_dated_ok(d, T0 + 40, &["commit-tree", "-p", "HEAD", "-m", "x", "HEAD^{tree}"]);
                git_dated_ok(d, T0 + 40, &["update-ref", "refs/heads/main", made.trim()]);
            },
            AsGit,
        ),
        (
            "committed",
            |d| {
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + 40, &["commit", "-q", "-m", "done"]);
            },
            AsGit,
        ),
        ("HEAD is on the other branch", |d| drop(git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/side"])), AsGit),
        ("HEAD is detached where it was", |d| in_git(d, "HEAD", &id(d, "HEAD")), AsGit),
        ("reset before", |d| drop(git_dated_ok(d, T0 + 40, &["reset", "-q", "--hard"])), AsGit),
    ]);
    let begin = |d: &Path| assert_eq!(git_dated_try(d, T0 + 30, &["merge", "-q", "side"]).code, 1);
    let engine = |d: &Path| {
        let at = location(d);
        let git = native_dated(T0 + 60);
        let lost = git.count_lost_with_merge(&at)?;
        git.abort_merge(&at, &lost, None, &Cancel::new()).map(|_| ())
    };
    let mut wrong = Vec::new();
    for row in rows {
        compare("merge", &begin, &["merge", "--abort"], &engine, row, &mut wrong);
    }
    assert!(wrong.is_empty(), "{} rows:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn an_aborted_pick_is_gits_row_for_row() {
    let engine = |d: &Path| native_dated(T0 + 60).abort_cherry_pick(&location(d), None, &Cancel::new()).map(|_| ());
    let both: [Row; 5] = [
        ("MERGE_MSG is gone", |d| not_in_git(d, "MERGE_MSG"), AsGit),
        ("reset before", |d| drop(git_dated_ok(d, T0 + 40, &["reset", "-q", "--hard"])), AsGit),
        ("the branch is at its parent", |d| drop(git_dated_ok(d, T0 + 40, &["update-ref", "HEAD", "HEAD~1"])), AsGit),
        (
            "committed by hand",
            |d| {
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + 40, &["commit", "-q", "-m", "by hand"]);
            },
            AsGit,
        ),
        ("CHERRY_PICK_HEAD is gone", |d| not_in_git(d, "CHERRY_PICK_HEAD"), AsGit),
    ];
    let sequence: [Row; 9] = [
        // Git takes back only the pick that stopped and leaves half a sequence
        ("head is gone", |d| not_in_git(d, "sequencer/head"), Refuses),
        ("head is empty", |d| in_git(d, "sequencer/head", ""), AsGit),
        ("head names nothing", |d| in_git(d, "sequencer/head", "rubbish\n"), AsGit),
        ("head without a line end", |d| in_git(d, "sequencer/head", id(d, "main@{1}").trim()), AsGit),
        (
            "head with more after the id",
            |d| in_git(d, "sequencer/head", &format!("{} more\n", id(d, "main@{1}").trim())),
            AsGit,
        ),
        (
            "head names a commit that is not there",
            |d| in_git(d, "sequencer/head", &format!("{}\n", "1".repeat(id(d, "HEAD").trim().len()))),
            AsGit,
        ),
        ("head names another commit", |d| in_git(d, "sequencer/head", &id(d, "side")), AsGit),
        ("abort-safety names another commit", |d| in_git(d, "sequencer/abort-safety", &id(d, "side")), AsGit),
        ("todo is gone", |d| not_in_git(d, "sequencer/todo"), AsGit),
    ];
    let mut wrong = Vec::new();
    for several in [false, true] {
        let begin = |d: &Path| {
            let picks: &[&str] =
                if several { &["cherry-pick", "side~1", "side", "side~1"] } else { &["cherry-pick", "side"] };
            assert_eq!(git_dated_try(d, T0 + 30, picks).code, 1);
        };
        let mut rows = files();
        rows.extend(both);
        if several {
            rows.extend(sequence);
        }
        for row in rows {
            let kind = if several { "several picks" } else { "one pick" };
            compare(kind, &begin, &["cherry-pick", "--abort"], &engine, row, &mut wrong);
        }
    }
    assert!(wrong.is_empty(), "{} rows:\n{}", wrong.len(), wrong.join("\n"));
}
