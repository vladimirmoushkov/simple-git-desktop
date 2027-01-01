//! A named pipe or a socket where a tracked file was, and one that is not tracked: the built-in engine beside the real Git.
//! Nobody opens it: to open a pipe for reading waits for a writer, for ever when there is none. So everything here has a time
//! limit and a process of its own.
#![cfg(unix)]

mod common;

use common::{Sandbox, run};
use sgd_core::{
    Cancel, Change, ConflictSide, DiffKind, DiffRequest, LinePick, PickedLine, RepositoryLocation, RepositoryStatus,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The task of the process that `in_time` starts: `<what>\n<checkout>\n<paths, one a line>`.
const TASK: &str = "SGD_TEST_SPECIAL_FILES";

/// Not a test of its own: does one task with the built-in engine and prints the answer, one line behind "ANSWER|" each.
#[test]
fn does_one_task() {
    let Ok(task) = std::env::var(TASK) else { return };
    let mut lines = task.lines();
    let (what, checkout) = (lines.next().unwrap(), PathBuf::from(lines.next().unwrap()));
    let paths: Vec<&str> = lines.collect();
    common::git_executable();
    let git = common::native([]);
    let location: RepositoryLocation = git.open(&checkout).unwrap();
    let done = |result: anyhow::Result<()>| match result {
        Ok(()) => vec!["ok".to_string()],
        Err(error) => format!("refused: {error:#}").lines().map(String::from).collect(),
    };
    // "<task>, swapped": the first path is a file until the engine opens it, and a pipe from then on
    let (what, swapped) = what.strip_suffix(", swapped").map_or((what, false), |what| (what, true));
    let swaps = std::rc::Rc::new(std::cell::Cell::new(0));
    if swapped {
        let (file, swaps) = (checkout.join(paths[0]), swaps.clone());
        let step = format!("open:{}", file.file_name().unwrap().to_str().unwrap());
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            if name == step && swaps.get() == 0 {
                swaps.set(1);
                pipe(&file);
            }
            None
        })));
    }
    let answer = match what {
        "status, whatever it says" => done(git.status(&location).map(|_| ())),
        "status" => rows(&git.status(&location).unwrap()),
        "stage" => {
            // (rows as a list from before the pipes came would have them)
            let row = |path: &&str| {
                let mut row = Change { path: path.to_string(), ..row_of("template") };
                if git_knows(&checkout, path) {
                    (row.index_code, row.worktree_code, row.is_untracked) = ('.', 'M', false);
                }
                row
            };
            done(git.stage(&location, &paths.iter().map(row).collect::<Vec<_>>()))
        }
        "stage all" => done(git.stage(&location, &git.status(&location).unwrap().changes)),
        "switch" => done(git.switch(&location, paths.last().unwrap(), None, &Cancel::new())),
        "merge" => {
            let head = run(&checkout, &["rev-parse", "HEAD"]);
            done(git.merge_branch(&location, "main", head.trim(), paths[0], None, &Cancel::new()))
        }
        "pick" => {
            let commit = run(&checkout, &["rev-parse", paths[0]]).trim().to_string();
            done(git.cherry_pick(&location, &[commit], &Default::default(), None, &Cancel::new()).map(|_| ()))
        }
        "abort the pick" => done(git.abort_cherry_pick(&location, None, &Cancel::new())),
        "abort the merge" => {
            let lost = git.count_lost_with_merge(&location).unwrap();
            done(git.abort_merge(&location, &lost, None, &Cancel::new()).map(|_| ()))
        }
        "take ours" => done(git.take_conflict_side(&location, paths[0], ConflictSide::Ours, &Cancel::new())),
        "apply the stash" => {
            let stash = git.stashes(&location).unwrap().remove(0);
            done(git.apply_stash(&location, &stash, false, &Cancel::new()).map(|_| ()))
        }
        "commit" => done(git.commit(&location, "a commit", None, None, &Cancel::new()).map(|_| ())),
        "undo the commit" => {
            let head = run(&checkout, &["rev-parse", "HEAD"]);
            done(git.undo_commit(&location, "main", head.trim()).map(|_| ()))
        }
        "unstage" => done(git.unstage(&location, &[Change { index_code: 'M', ..row_of(paths[0]) }])),
        "stage lines" => {
            let line = |text: &str| vec![PickedLine { number: 1, text: text.into() }];
            let pick = LinePick { removed: line("a.txt"), added: line("x") };
            done(git.apply_lines(&location, &diff_of(&checkout, paths[0], DiffKind::Worktree), &pick).map(|_| ()))
        }
        "stash" => match git.stash(&location, None, true, &Cancel::new()) {
            Ok(stashed) => vec![format!("ok, created {}", stashed.created)],
            Err(error) => done(Err(error)),
        },
        "diff" | "diff of a new one" => {
            let kind = if what == "diff" { DiffKind::Worktree } else { DiffKind::Untracked };
            let request = diff_of(&checkout, paths[0], kind);
            done(git.patch(&location, &request).map(|_| ()))
        }
        other => panic!("{other}"),
    };
    assert_eq!(swaps.get() == 1, swapped, "the file is opened where a pipe can come in between");
    answer.iter().for_each(|line| println!("\nANSWER|{line}"));
}

fn diff_of(checkout: &Path, path: &str, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: checkout.into(),
        path: path.into(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

fn row_of(path: &str) -> Change {
    Change {
        path: path.into(),
        old_path: None,
        index_code: '?',
        worktree_code: '?',
        is_untracked: true,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

fn git_knows(repo: &Path, path: &str) -> bool {
    !run(repo, &["ls-files", "--", path]).is_empty()
}

/// The answer of the built-in engine to one task, in a process of its own that is stopped when it takes too long.
fn in_time(checkout: &Path, what: &str, paths: &[&str]) -> Vec<String> {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "does_one_task", "--nocapture", "--test-threads=1"])
        .env(TASK, format!("{what}\n{}\n{}", checkout.display(), paths.join("\n")))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let begun = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if begun.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            child.wait().unwrap();
            let locked = checkout.join(".git/index.lock").exists();
            panic!("{what} {paths:?}: no answer in 20 seconds (index.lock there: {locked})");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{what} {paths:?}: {said}\n{}", String::from_utf8_lossy(&output.stderr));
    assert!(!checkout.join(".git/index.lock").exists(), "{what} {paths:?}: a lock is left");
    said.lines().filter_map(|line| line.strip_prefix("ANSWER|")).map(String::from).collect()
}

fn pipe(path: &Path) {
    let _ = std::fs::remove_file(path);
    assert!(std::process::Command::new("mkfifo").arg(path).status().unwrap().success());
}

fn socket(path: &Path) {
    let _ = std::fs::remove_file(path);
    // (the name of a socket has to be short: it is made elsewhere and moved)
    static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let number = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let made = std::env::temp_dir().join(format!("s{}-{number}", std::process::id()));
    drop(std::os::unix::net::UnixListener::bind(&made).unwrap());
    std::fs::rename(&made, path).unwrap();
}

/// `main` and `side`, which changes `a.txt`; then pipes and a socket for some files, and new ones.
fn checkout(sandbox: &Sandbox, name: &str) -> PathBuf {
    let repo = sandbox.init(name);
    for path in ["a.txt", "b.txt", "c.txt", "d/e.txt", "empty", "z.txt"] {
        sandbox.write(&repo, path, if path == "empty" { "" } else { path });
    }
    std::os::unix::fs::symlink("a.txt", repo.join("link")).unwrap();
    sandbox.commit(&repo, "one");
    run(&repo, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(&repo, "a.txt", "side\n");
    sandbox.commit(&repo, "two");
    run(&repo, &["switch", "--quiet", "main"]);
    repo
}

fn fill(sandbox: &Sandbox, repo: &Path) {
    pipe(&repo.join("a.txt"));
    pipe(&repo.join("d/e.txt"));
    pipe(&repo.join("empty"));
    pipe(&repo.join("link"));
    socket(&repo.join("b.txt"));
    sandbox.write(repo, "c.txt", "changed\n");
    pipe(&repo.join("new"));
    std::fs::create_dir_all(repo.join("only")).unwrap();
    pipe(&repo.join("only/new"));
    sandbox.write(repo, "new.txt", "new\n");
}

fn rows(status: &RepositoryStatus) -> Vec<String> {
    assert!(status.unread.is_empty(), "{:?}", status.unread);
    status.changes.iter().map(|change| format!("{change:?}")).collect()
}

fn of_git(repo: &Path) -> RepositoryStatus {
    common::oracle::workspace_status(repo).unwrap()
}

#[test]
fn a_pipe_in_the_place_of_a_tracked_file_is_modified_and_a_new_one_is_not_listed() {
    let sandbox = Sandbox::new("special_status");
    for settings in
        [&[][..], &["core.filemode", "false"], &["core.untrackedcache", "true"], &["core.ignorecase", "true"]]
    {
        let repo = checkout(&sandbox, &format!("repo{}", settings.join("_")));
        if let [key, value] = settings {
            run(&repo, &["config", key, value]);
        }
        fill(&sandbox, &repo);
        let ours = in_time(&repo, "status", &[]);
        let theirs = of_git(&repo);
        assert_eq!(ours, rows(&theirs), "{settings:?}");
        let codes: String = theirs.changes.iter().map(|change| change.worktree_code).collect();
        assert_eq!(codes, "MMMMMT?", "what Git says of a, b, c, d/e, empty, link and new.txt");
    }
}

/// Git refuses to stage it, with its name, and stages nothing else then either. A new one is passed over.
#[test]
fn a_pipe_is_not_staged_by_name_nor_with_all_the_rest() {
    let sandbox = Sandbox::new("special_stage");
    let repo = checkout(&sandbox, "repo");
    fill(&sandbox, &repo);
    let before = std::fs::read(repo.join(".git/index")).unwrap();
    for (paths, named) in [
        (&["a.txt"][..], "a.txt"),
        (&["b.txt"], "b.txt"),
        (&["link"], "link"),
        (&["empty"], "empty"),
        (&["c.txt", "d/e.txt"], "d/e.txt"),
        (&["c.txt", "d/e.txt", "a.txt"], "a.txt"),
        (&["d"], "d/e.txt"),
        (&["."], "a.txt"),
    ] {
        let ours = if paths == ["."] { in_time(&repo, "stage all", &[]) } else { in_time(&repo, "stage", paths) };
        let by_git = common::command().current_dir(&repo).args(["add", "-A", "--"]).args(paths).output().unwrap();
        assert!(!by_git.status.success(), "{paths:?}");
        let said = String::from_utf8(by_git.stderr).unwrap();
        assert_eq!(ours.join("\n"), format!("refused: {}", said.trim()), "{paths:?}");
        assert!(said.contains(&format!("error: {named}: ")), "{said}");
        assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), before, "{paths:?}: the index is as it was");
    }
    // a new one has no row; a list of files from before does nothing with it
    assert_eq!(in_time(&repo, "stage", &["new"]), ["ok"]);
    run(&repo, &["add", "-A", "--", "new"]);
    assert_eq!(in_time(&repo, "stage", &["only"]), ["ok"]);
    run(&repo, &["add", "-A", "--", "only"]);
    assert_eq!(in_time(&repo, "stage", &["new", "c.txt"]), ["ok"]);
    assert_eq!(run(&repo, &["diff", "--cached", "--name-only"]), "c.txt\n");
}

#[test]
fn the_other_writes_and_the_diff_answer_at_once() {
    let sandbox = Sandbox::new("special_writes");
    let repo = checkout(&sandbox, "repo");
    fill(&sandbox, &repo);
    for (path, what) in
        [("a.txt", "diff"), ("b.txt", "diff"), ("link", "diff"), ("empty", "diff"), ("new", "diff of a new one")]
    {
        let answer = in_time(&repo, what, &[path]).join(" ");
        println!("EVIDENCE|{what} {path}: {answer}");
        assert!(answer.starts_with("refused: "), "{path}: there is no content to show");
    }
    // a switch that would write the file is refused, as with every other change
    let answer = in_time(&repo, "switch", &["side"]).join(" ");
    assert!(answer.starts_with("refused: ") && answer.contains("a.txt"), "{answer}");
    let answer = in_time(&repo, "stash", &[]).join(" ");
    println!("EVIDENCE|stash: {answer}");
    assert!(answer.starts_with("refused: "));
    assert_eq!(run(&repo, &["stash", "list"]), "");
    use std::os::unix::fs::FileTypeExt;
    assert!(repo.join("a.txt").symlink_metadata().unwrap().file_type().is_fifo(), "it is still there");
    assert_eq!(std::fs::read(repo.join("c.txt")).unwrap(), b"changed\n");
    // with only a new pipe there is nothing to stash, and it stays
    let clean = checkout(&sandbox, "clean");
    pipe(&clean.join("new"));
    assert_eq!(in_time(&clean, "stash", &[]), ["ok, created false"]);
    assert!(clean.join("new").symlink_metadata().is_ok());
    // it does not hinder a switch that does not touch it
    pipe(&clean.join("b.txt"));
    assert_eq!(in_time(&clean, "switch", &["side"]), ["ok"]);
    assert_eq!(run(&clean, &["status", "--porcelain"]), " M b.txt\n");
}

/// Each write with a pipe in the place of a file it would change, and in the place of one it has nothing to do with: it answers,
/// and the pipe is still there unless the write was about it.
#[test]
fn no_write_waits_for_a_pipe() {
    use std::os::unix::fs::FileTypeExt;
    let sandbox = Sandbox::new("special_every_write");
    let is_pipe = |file: &Path| file.symlink_metadata().is_ok_and(|found| found.file_type().is_fifo());
    for (number, what) in [
        "merge",
        "pick",
        "abort the merge",
        "abort the pick",
        "take ours",
        "apply the stash",
        "commit",
        "undo the commit",
        "unstage",
        "stage lines",
    ]
    .into_iter()
    .enumerate()
    {
        // `a.txt` is what the write is about, `b.txt` and `empty` are not
        for at in ["a.txt", "b.txt", "empty"] {
            let repo = checkout(&sandbox, &format!("{number}_{at}"));
            for (key, value) in [("user.name", "Test"), ("user.email", "test@example.com")] {
                run(&repo, &["config", key, value]);
            }
            // (a conflict or a pick of its own needs a commit on `main` that `side` has not)
            sandbox.write(&repo, "c.txt", "main\n");
            if what.starts_with("abort") || what == "take ours" {
                sandbox.write(&repo, "a.txt", "main\n");
            }
            sandbox.commit(&repo, "three");
            match what {
                "abort the merge" | "take ours" => drop(in_time(&repo, "merge", &["side"])),
                "abort the pick" => drop(in_time(&repo, "pick", &["side"])),
                "apply the stash" => {
                    sandbox.write(&repo, "a.txt", "stashed\n");
                    run(&repo, &["stash"]);
                }
                "commit" | "unstage" => {
                    sandbox.write(&repo, "a.txt", "staged\n");
                    run(&repo, &["add", "a.txt"]);
                }
                _ => {}
            }
            pipe(&repo.join(at));
            let paths: &[&str] = if matches!(what, "merge" | "pick") { &["side"] } else { &["a.txt"] };
            let answer = in_time(&repo, what, paths).join(" ");
            println!("EVIDENCE|{what}, a pipe at {at}: {answer} (still there: {})", is_pipe(&repo.join(at)));
            if at != "a.txt" {
                // (there are no such lines to stage in a file that did not change)
                assert!(answer == "ok" || what == "stage lines", "{what}: {at}: {answer}");
                assert!(is_pipe(&repo.join(at)), "{what}: {at}");
            } else if matches!(what, "merge" | "pick" | "take ours" | "apply the stash" | "stage lines") {
                assert!(answer.starts_with("refused: "), "{what}: {answer}");
                assert!(is_pipe(&repo.join(at)), "{what}: {at}");
            }
        }
    }
}

/// A look at the name is not enough: the pipe can come between the look and the opening.
#[test]
fn a_pipe_that_comes_just_before_the_file_is_opened_is_not_waited_for() {
    let sandbox = Sandbox::new("special_swapped");
    let same_size = |repo: &Path| sandbox.write(repo, "a.txt", "A.TXT");
    for (what, path, more) in [
        ("stage", "a.txt", &[][..]),
        ("status, whatever it says", "a.txt", &[]),
        ("status, whatever it says", ".gitattributes", &[]),
        ("status, whatever it says", ".gitignore", &[]),
        ("diff", "a.txt", &[]),
        ("switch", "a.txt", &["side"]),
    ] {
        let repo = checkout(&sandbox, &format!("{} {path}", what.replace(',', "")));
        sandbox.write(&repo, ".gitattributes", "*.none text\n");
        sandbox.write(&repo, ".gitignore", "*.none\n");
        sandbox.commit(&repo, "rules");
        if what == "switch" {
            // (a time that the index doesn't have, so the file is read whatever second Git wrote the two in)
            let earlier = std::time::SystemTime::now() - Duration::from_secs(3_600);
            let file = std::fs::File::options().write(true).open(repo.join("a.txt")).unwrap();
            file.set_modified(earlier).unwrap();
        } else {
            same_size(&repo);
        }
        let before = run(&repo, &["ls-files", "--stage"]);
        let paths: Vec<&str> = [path].into_iter().chain(more.iter().copied()).collect();
        let answer = in_time(&repo, &format!("{what}, swapped"), &paths);
        println!("EVIDENCE|{what} {path}: {answer:?}");
        if what == "stage" {
            assert!(answer[0].starts_with("refused: "), "{answer:?}");
            assert_eq!(run(&repo, &["ls-files", "--stage"]), before);
        }
    }
}
