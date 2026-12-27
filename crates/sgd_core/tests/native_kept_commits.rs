//! What a repository has that no remote branch does (`kept_commits`): commits, stashes, and commits that only a reflog names.
//! Compared with what Git's own lists say, for references in files and in tables, with SHA-1 and SHA-256. What cannot be read
//! is an error and never "nothing". The repository is written to by none of it.

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run};
use formats::snapshot;
use sgd_core::Cancel;
use sgd_core::kept_commits::{AtMost, KeptCommits, count_kept_commits};
use std::path::{Path, PathBuf};

const MANY: usize = 100_000;

fn git_directory(checkout: &Path) -> PathBuf {
    PathBuf::from(run(checkout, &["rev-parse", "--absolute-git-dir"]).trim())
}

fn numbers(kept: KeptCommits) -> [usize; 3] {
    let counts = [kept.commits, kept.stashes, kept.only_in_reflogs];
    assert!(counts.iter().all(|count| !count.more), "{kept:?}");
    assert_eq!(kept.is_empty(), counts.iter().all(|count| count.number == 0));
    counts.map(|count| count.number)
}

/// What the engine says; nothing below the folder is written.
fn ours(git_directory: &Path) -> [usize; 3] {
    common::prepare();
    let before = snapshot(git_directory);
    let kept = count_kept_commits(git_directory, MANY, &Cancel::new()).unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(snapshot(git_directory), before, "something was written");
    numbers(kept)
}

/// The same from Git's lists.
fn by_git(checkout: &Path) -> [usize; 3] {
    let stashes = run(checkout, &["stash", "list", "--format=%H"]);
    let stashes: Vec<&str> = stashes.lines().collect();
    let bases: Vec<String> = stashes.iter().map(|stash| format!("{stash}^1")).collect();
    let count = |parts: &[&[&str]]| {
        let arguments = [&["rev-list", "--count"], parts.concat().as_slice()].concat();
        run(checkout, &arguments).trim().parse().unwrap()
    };
    let bases: Vec<&str> = bases.iter().map(String::as_str).collect();
    let all: &[&str] = &["--exclude=refs/stash", "--exclude=refs/remotes/*", "--all"];
    [count(&[all, &bases, &["--not", "--remotes"]]), stashes.len(), count(&[&["--reflog", "--not", "--all"], &stashes])]
}

/// A clone with three commits that are all on the remote.
fn clone(sb: &Sandbox, tables: bool) -> PathBuf {
    let from = sb.init("from");
    for name in ["one", "two", "three"] {
        sb.write(&from, "f", name);
        sb.commit(&from, name);
    }
    run(&from, &["branch", "other", "HEAD~1"]);
    let format = format!("--ref-format={}", if tables { "reftable" } else { "files" });
    run(&sb.root, &["clone", "--quiet", &format, from.to_str().unwrap(), "at"]);
    sb.path(&["at"])
}

fn commits(sb: &Sandbox, at: &Path, names: &[&str]) {
    for name in names {
        sb.write(at, "f", name);
        sb.commit(at, name);
    }
}

type Step = fn(&Sandbox, &Path);

/// What was done in the clone, and the three numbers.
const CASES: &[(&str, Step, [usize; 3])] = &[
    ("nothing", |_, _| {}, [0, 0, 0]),
    ("commits on a branch", |sb, d| commits(sb, d, &["a", "b"]), [2, 0, 0]),
    (
        "pushed since",
        |sb, d| {
            commits(sb, d, &["a", "b"]);
            run(d, &["push", "--quiet", "origin", "main:new"]);
        },
        [0, 0, 0],
    ),
    (
        "on HEAD alone",
        |sb, d| {
            run(d, &["checkout", "--quiet", "--detach"]);
            commits(sb, d, &["a"]);
        },
        [1, 0, 0],
    ),
    (
        "behind tags",
        |sb, d| {
            commits(sb, d, &["a"]);
            run(d, &["tag", "-a", "-m", "t", "first"]);
            run(d, &["tag", "-a", "-m", "t", "second", "first"]);
            run(d, &["tag", "a-tree", "HEAD^{tree}"]);
            run(d, &["reset", "--quiet", "--hard", "origin/main"]);
        },
        [1, 0, 0],
    ),
    (
        "a note",
        |_, d| {
            run(d, &["notes", "add", "-m", "note"]);
        },
        [1, 0, 0],
    ),
    (
        "stashes on what was pushed",
        |sb, d| {
            for text in ["a", "b"] {
                sb.write(d, "f", text);
                sb.write(d, "untracked", text);
                run(d, &["stash", "push", "--quiet", "--include-untracked", "-m", text]);
            }
        },
        [0, 2, 0],
    ),
    (
        "a stash on a commit that nothing else names",
        |sb, d| {
            commits(sb, d, &["a"]);
            sb.write(d, "f", "b");
            run(d, &["stash", "--quiet"]);
            run(d, &["reset", "--quiet", "--hard", "origin/main"]);
        },
        [1, 1, 0],
    ),
    (
        "one of three stashes dropped",
        |sb, d| {
            for text in ["a", "b", "c"] {
                sb.write(d, "f", text);
                run(d, &["stash", "push", "--quiet", "-m", text]);
            }
            run(d, &["stash", "drop", "--quiet", "stash@{1}"]);
        },
        [0, 2, 0],
    ),
    (
        "taken back with a reset",
        |sb, d| {
            commits(sb, d, &["a", "b"]);
            run(d, &["reset", "--quiet", "--hard", "origin/main"]);
            commits(sb, d, &["c"]);
        },
        [1, 0, 2],
    ),
    (
        "on a branch that is gone",
        |sb, d| {
            run(d, &["switch", "--quiet", "-c", "side"]);
            commits(sb, d, &["a"]);
            run(d, &["switch", "--quiet", "main"]);
            run(d, &["branch", "--quiet", "-D", "side"]);
        },
        [0, 0, 1],
    ),
    (
        "in another worktree",
        |sb, d| {
            let side = sb.path(&["side"]);
            run(d, &["worktree", "add", "--quiet", "--detach", side.to_str().unwrap()]);
            commits(sb, &side, &["a", "b"]);
            run(&side, &["reset", "--quiet", "--hard", "HEAD~1"]);
            commits(sb, &side, &["c"]);
        },
        [2, 0, 1],
    ),
    (
        "no remote any more",
        |_, d| {
            run(d, &["remote", "remove", "origin"]);
        },
        [3, 0, 0],
    ),
    (
        "a remote branch that leads nowhere",
        |sb, d| {
            run(d, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/gone"]);
            commits(sb, d, &["a"]);
        },
        [1, 0, 0],
    ),
    (
        "a branch without a commit",
        |sb, d| {
            commits(sb, d, &["a"]);
            run(d, &["switch", "--quiet", "--orphan", "empty"]);
        },
        [1, 0, 0],
    ),
    (
        "packed",
        |sb, d| {
            commits(sb, d, &["a", "b"]);
            run(d, &["tag", "-a", "-m", "t", "tag"]);
            run(d, &["reset", "--quiet", "--hard", "HEAD~1"]);
            sb.write(d, "f", "c");
            run(d, &["stash", "--quiet"]);
            run(d, &["gc", "--quiet"]);
        },
        [2, 1, 0],
    ),
];

fn compare(tables: bool) {
    for (name, step, expected) in CASES {
        let sb = Sandbox::new("kept-commits");
        let at = clone(&sb, tables);
        step(&sb, &at);
        assert_eq!(by_git(&at), *expected, "{name}: Git");
        assert_eq!(ours(&git_directory(&at)), *expected, "{name}");
    }
}

#[test]
fn the_numbers_are_those_of_gits_lists() {
    compare(false);
}

#[test]
fn the_numbers_are_those_of_gits_lists_with_reftables() {
    compare(true);
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}

/// Git's `--all` leaves these out, and finds the commit in the reflog only; it is as good as on a branch.
#[test]
fn a_reference_that_another_worktree_has_for_itself_counts() {
    for tables in [false, true] {
        let sb = Sandbox::new("kept-own-reference");
        let at = clone(&sb, tables);
        let side = sb.path(&["side"]);
        run(&at, &["worktree", "add", "--quiet", "--detach", side.to_str().unwrap()]);
        commits(&sb, &side, &["a"]);
        run(&side, &["update-ref", "refs/worktree/mine", "HEAD"]);
        run(&side, &["checkout", "--quiet", "--detach", "origin/main"]);
        std::fs::remove_dir_all(&side).unwrap();
        assert_eq!(by_git(&at), [0, 0, 1], "tables {tables}: Git");
        assert_eq!(ours(&git_directory(&at)), [1, 0, 0], "tables {tables}");
    }
}

/// Files that no reference can have for its name: a lock that was left, and what a file manager puts into every folder.
#[test]
fn other_files_beside_the_references_do_not_count() {
    let sb = Sandbox::new("kept-other-files");
    let at = clone(&sb, false);
    for folder in ["refs/heads", "logs/refs/heads"] {
        for name in [".DS_Store", "left.lock"] {
            std::fs::write(at.join(".git").join(folder).join(name), "nonsense").unwrap();
        }
    }
    assert_eq!(ours(&at.join(".git")), [0, 0, 0]);
    // a remote branch whose commit is not here says nothing about the others
    commits(&sb, &at, &["mine"]);
    let gone: String = run(&at, &["rev-parse", "HEAD"]).trim().chars().rev().collect();
    std::fs::write(at.join(".git/refs/remotes/origin/gone"), gone + "\n").unwrap();
    assert_eq!(ours(&at.join(".git")), [1, 0, 0]);
}

/// Merges, several branches, commits on both sides.
#[test]
fn generated_histories_are_counted_as_by_git() {
    let mut found = [0; 2];
    for seed in 1..=40 {
        let sb = Sandbox::new("kept-histories");
        let at = sb.init("at");
        histories::history(&at, seed, 60, false);
        run(&at, &["branch", "side", &format!("origin/up~{}", seed % 3)]);
        if seed % 4 == 0 {
            run(&at, &["update-ref", "refs/remotes/origin/all", "main"]);
        }
        let right = by_git(&at);
        assert_eq!(ours(&git_directory(&at)), right, "seed {seed}");
        found[usize::from(right[0] > 0)] += 1;
    }
    assert!(found.iter().all(|times| *times >= 3), "both kinds: {found:?}");
}

/// The folder of a submodule's repository is enough: its working folder may be gone.
#[test]
fn a_repository_without_its_working_folder_is_counted() {
    let sb = Sandbox::new("kept-submodule");
    let library = sb.init("library");
    sb.commit(&library, "one");
    let at = sb.init("at");
    run(&at, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", library.to_str().unwrap(), "a/sub"]);
    let sub = at.join("a/sub");
    commits(&sb, &sub, &["mine", "more"]);
    sb.write(&sub, "f", "stashed");
    run(&sub, &["stash", "--quiet"]);
    run(&sub, &["reset", "--quiet", "--hard", "HEAD~1"]);
    let repository = git_directory(&sub);
    assert!(repository.ends_with("modules/a/sub"), "{}", repository.display());
    std::fs::remove_dir_all(&sub).unwrap();
    assert_eq!(ours(&repository), [2, 1, 0]);
}

#[test]
fn each_count_stops_at_the_limit() {
    let sb = Sandbox::new("kept-limit");
    let at = clone(&sb, false);
    commits(&sb, &at, &["a", "b", "c"]);
    run(&at, &["reset", "--quiet", "--hard", "HEAD~1"]);
    let folder = git_directory(&at);
    let count = |limit| count_kept_commits(&folder, limit, &Cancel::new()).unwrap();
    let at_most = |number, more| AtMost { number, more };
    for (limit, commits, logs) in [
        (1, at_most(1, true), at_most(1, false)),
        (2, at_most(2, false), at_most(1, false)),
        (3, at_most(2, false), at_most(1, false)),
    ] {
        let kept = count(limit);
        assert_eq!((kept.commits, kept.only_in_reflogs), (commits, logs), "limit {limit}");
        assert!(!kept.is_empty());
    }
    // (without a remote branch the walk itself ends early)
    run(&at, &["remote", "remove", "origin"]);
    assert_eq!(count(4).commits, at_most(4, true));
    assert_eq!(count(5).commits, at_most(5, false));
}

/// Without reflogs a file beside HEAD can be the only one that names a commit. What was fetched came from a remote.
#[test]
fn what_only_a_file_beside_head_names_is_counted() {
    let without_the_branch = |sb: &Sandbox, d: &Path| {
        run(d, &["checkout", "--quiet", "-b", "side", "HEAD~1"]);
        commits(sb, d, &["mine"]);
        run(d, &["checkout", "--quiet", "--detach", "origin/main"]);
    };
    let stops = |d: &Path, arguments: &[&str]| {
        let done = common::command().current_dir(d).args(arguments).output().unwrap();
        assert!(!done.status.success(), "{arguments:?} did not stop");
        run(d, &["branch", "--quiet", "-D", "side"]);
    };
    let mut wrong = Vec::new();
    for tables in [false, true] {
        for (name, expected) in [
            ("ORIG_HEAD", [0, 0, 1]),
            ("ORIG_HEAD of a worktree", [0, 0, 1]),
            ("MERGE_HEAD", [1, 0, 0]),
            ("CHERRY_PICK_HEAD", [1, 0, 0]),
            ("MERGE_AUTOSTASH", [2, 0, 0]),
            ("FETCH_HEAD", [0, 0, 0]),
        ] {
            let sb = Sandbox::new("kept-beside-head");
            let at = clone(&sb, tables);
            run(&at, &["config", "core.logAllRefUpdates", "false"]);
            if !tables {
                std::fs::remove_dir_all(at.join(".git/logs")).unwrap();
            }
            match name {
                "ORIG_HEAD" => {
                    commits(&sb, &at, &["mine"]);
                    run(&at, &["reset", "--quiet", "--hard", "origin/main"]);
                }
                "ORIG_HEAD of a worktree" => {
                    let side = sb.path(&["side"]);
                    run(&at, &["worktree", "add", "--quiet", "--detach", side.to_str().unwrap()]);
                    commits(&sb, &side, &["mine"]);
                    run(&side, &["reset", "--quiet", "--hard", "origin/main"]);
                }
                "MERGE_HEAD" => {
                    without_the_branch(&sb, &at);
                    stops(&at, &["merge", "side"]);
                }
                "CHERRY_PICK_HEAD" => {
                    without_the_branch(&sb, &at);
                    stops(&at, &["cherry-pick", "side"]);
                }
                "MERGE_AUTOSTASH" => {
                    sb.write(&at, "f", "edited");
                    let stash = run(&at, &["stash", "create"]);
                    run(&at, &["update-ref", "MERGE_AUTOSTASH", stash.trim()]);
                }
                _ => {
                    let other = sb.init("elsewhere");
                    commits(&sb, &other, &["theirs"]);
                    run(&at, &["fetch", "--quiet", other.to_str().unwrap(), "main"]);
                }
            }
            let counted = ours(&at.join(".git"));
            if counted != expected {
                wrong.push(format!("{name}, tables {tables}: {counted:?}, not {expected:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Without a remote branch the walk goes no further than the limit: a commit behind it that is gone is not looked for.
#[test]
fn a_long_history_is_not_walked_to_its_end() {
    let sb = Sandbox::new("kept-long");
    let at = clone(&sb, false);
    commits(&sb, &at, &["a", "b", "c"]);
    run(&at, &["remote", "remove", "origin"]);
    let first = run(&at, &["rev-list", "--max-parents=0", "HEAD"]).trim().to_string();
    histories::damage(&sb, &at, &first, true);
    let count = |limit| count_kept_commits(&at.join(".git"), limit, &Cancel::new());
    assert_eq!(count(2).unwrap().commits, AtMost { number: 2, more: true });
    count(MANY).expect_err("the first commit is gone");
}

/// A reflog can name a commit that is gone already: it is not counted, and it is no error.
#[test]
fn what_is_gone_already_is_not_counted() {
    let sb = Sandbox::new("kept-gone");
    let at = clone(&sb, false);
    commits(&sb, &at, &["a"]);
    let id = run(&at, &["rev-parse", "HEAD"]).trim().to_string();
    run(&at, &["reset", "--quiet", "--hard", "origin/main"]);
    assert_eq!(ours(&git_directory(&at)), [0, 0, 1]);
    histories::damage(&sb, &at, &id, true);
    assert_eq!(ours(&git_directory(&at)), [0, 0, 0]);
}

/// The clone has one commit of its own (`{id}`); each of these makes it impossible to tell.
#[test]
fn what_cannot_be_read_is_an_error_and_never_nothing() {
    type Spoil = fn(&Sandbox, &Path, &str);
    let cases: &[(&str, Spoil)] = &[
        ("a reference with other text", |_, d, _| std::fs::write(d.join(".git/refs/heads/odd"), "nonsense\n").unwrap()),
        ("an empty reference", |_, d, _| std::fs::write(d.join(".git/refs/heads/odd"), "").unwrap()),
        ("a reference to a missing commit", |_, d, id| {
            let other = id.chars().rev().collect::<String>();
            std::fs::write(d.join(".git/refs/heads/odd"), other + "\n").unwrap();
        }),
        ("a name that no reference can have", |_, d, id| {
            std::fs::write(d.join(".git/refs/heads/a..b"), format!("{id}\n")).unwrap();
        }),
        ("packed references with other text", |_, d, _| {
            std::fs::write(d.join(".git/packed-refs"), "nonsense\n").unwrap();
        }),
        ("a line of a reflog", |_, d, _| {
            let file = d.join(".git/logs/HEAD");
            std::fs::write(&file, [std::fs::read(&file).unwrap(), b"0000\n".to_vec()].concat()).unwrap();
        }),
        ("HEAD with other text", |_, d, _| std::fs::write(d.join(".git/HEAD"), "nonsense\n").unwrap()),
        ("no HEAD", |_, d, _| std::fs::remove_file(d.join(".git/HEAD")).unwrap()),
        ("HEAD of a worktree", |sb, d, _| {
            let side = sb.path(&["side"]);
            run(d, &["worktree", "add", "--quiet", "--detach", side.to_str().unwrap()]);
            std::fs::write(d.join(".git/worktrees/side/HEAD"), "nonsense\n").unwrap();
        }),
        ("a missing commit on the way", |sb, d, id| {
            commits(sb, d, &["later"]);
            histories::damage(sb, d, id, true);
        }),
        ("a damaged commit on the way", |sb, d, id| {
            commits(sb, d, &["later"]);
            histories::damage(sb, d, id, false);
        }),
        ("a damaged commit that a reflog names", |sb, d, id| {
            run(d, &["reset", "--quiet", "--hard", "origin/main"]);
            histories::damage(sb, d, id, false);
        }),
        ("a rebase that stopped", |sb, d, _| {
            run(d, &["checkout", "--quiet", "-b", "side", "HEAD~2"]);
            commits(sb, d, &["other"]);
            let done = common::command().current_dir(d).args(["rebase", "main"]).output().unwrap();
            assert!(!done.status.success() && d.join(".git/rebase-merge").is_dir());
        }),
        ("a cherry-pick of several that stopped", |sb, d, _| {
            run(d, &["checkout", "--quiet", "-b", "side", "HEAD~2"]);
            commits(sb, d, &["other", "more"]);
            let done = common::command().current_dir(d).args(["cherry-pick", "main~1", "main"]).output().unwrap();
            assert!(!done.status.success() && d.join(".git/sequencer").is_dir());
        }),
        ("MERGE_HEAD with other text", |_, d, _| std::fs::write(d.join(".git/MERGE_HEAD"), "nonsense\n").unwrap()),
        ("grafts", |_, d, id| {
            std::fs::create_dir_all(d.join(".git/info")).unwrap();
            std::fs::write(d.join(".git/info/grafts"), format!("{id}\n")).unwrap();
        }),
        ("a replaced commit", |_, d, id| {
            run(d, &["replace", id, "origin/main~1"]);
        }),
        ("an unknown extension", |_, d, _| {
            run(d, &["config", "core.repositoryFormatVersion", "1"]);
            run(d, &["config", "extensions.unheardOf", "true"]);
        }),
        ("no repository", |_, d, _| std::fs::remove_dir_all(d.join(".git/objects")).unwrap()),
        ("no folder", |_, d, _| std::fs::remove_dir_all(d.join(".git")).unwrap()),
    ];
    let mut quiet = Vec::new();
    for (name, spoil) in cases {
        let sb = Sandbox::new("kept-unreadable");
        let at = clone(&sb, false);
        commits(&sb, &at, &["mine"]);
        let id = run(&at, &["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(ours(&at.join(".git")), [1, 0, 0], "{name}: the premise");
        spoil(&sb, &at, &id);
        match count_kept_commits(&at.join(".git"), 1, &Cancel::new()) {
            Err(error) => assert!(format!("{error:#}").contains("could not be counted"), "{name}: {error:#}"),
            Ok(kept) => quiet.push(format!("{name}: {kept:?}")),
        }
    }
    assert!(quiet.is_empty(), "no error:\n{}", quiet.join("\n"));
}

/// To open a named pipe waits until somebody writes to it. It is an error in the place of any file that is read here; the socket of
/// Git's file system monitor is none of them.
#[cfg(unix)]
#[test]
fn a_named_pipe_is_an_error_and_is_not_waited_for() {
    for name in [
        "ORIG_HEAD",
        "MERGE_HEAD",
        "HEAD",
        "config",
        "packed-refs",
        "refs/heads/odd",
        // (HEAD and `origin/HEAD` lead to these)
        "refs/heads/main",
        "refs/remotes/origin/main",
        "logs/HEAD",
        "worktrees/side/HEAD",
        "worktrees/side/ORIG_HEAD",
    ] {
        let sb = Sandbox::new("kept-pipe");
        let at = clone(&sb, false);
        run(&at, &["worktree", "add", "--quiet", "--detach", sb.path(&["side"]).to_str().unwrap()]);
        let _socket = std::os::unix::net::UnixListener::bind(at.join(".git/fsmonitor--daemon.ipc")).unwrap();
        let folder = at.join(".git");
        assert!(count_kept_commits(&folder, 1, &Cancel::new()).unwrap().is_empty(), "{name}: the premise");
        let pipe = folder.join(name);
        let _ = std::fs::remove_file(&pipe);
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let (tell, told) = std::sync::mpsc::channel();
        // (one that waits is left behind: the test has to end)
        std::thread::spawn(move || tell.send(count_kept_commits(&folder, 1, &Cancel::new())));
        let counted = told.recv_timeout(std::time::Duration::from_secs(30));
        let error = counted.unwrap_or_else(|_| panic!("{name}: still waiting")).expect_err(name);
        assert!(format!("{error:#}").contains("is not a file"), "{name}: {error:#}");
    }
}

#[cfg(unix)]
#[test]
fn a_folder_that_may_not_be_read_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let mut looked = 0;
    for folder in ["refs/heads", "logs/refs", "worktrees"] {
        let sb = Sandbox::new("kept-closed");
        let at = clone(&sb, false);
        run(&at, &["worktree", "add", "--quiet", "--detach", sb.path(&["side"]).to_str().unwrap()]);
        let closed = at.join(".git").join(folder);
        let set = |mode| std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
        set(0o000);
        // (whoever may read everything is not stopped by this)
        let is_closed = std::fs::read_dir(&closed).is_err();
        let counted = count_kept_commits(&at.join(".git"), 1, &Cancel::new());
        set(0o755);
        if is_closed {
            looked += 1;
            assert!(counted.is_err(), "{folder}: {counted:?}");
        }
    }
    if looked == 0 {
        common::not_run("a_folder_that_may_not_be_read_is_an_error: this user may read everything");
    }
}

#[test]
fn a_stop_ends_with_cancelled_and_a_limit_of_nothing_is_refused() {
    let sb = Sandbox::new("kept-cancel");
    let at = clone(&sb, false);
    let cancel = Cancel::new();
    assert!(count_kept_commits(&at.join(".git"), 0, &cancel).is_err());
    cancel.cancel();
    let error = count_kept_commits(&at.join(".git"), 1, &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
}
