//! A tracked file whose name the disk of Windows has with another capital of an accented letter (`É` in the index, `é` in the
//! folder). The disk finds it under both. What Git shows, stages and stashes then is what the engine is held to; Git's
//! answers are printed (`EVIDENCE`), since Windows is needed to see them.
#![cfg(windows)]

mod common;

use common::{Sandbox, command, run, run_input};
use sgd_core::{Cancel, Change, Git};
use std::path::{Path, PathBuf};

const CAPITAL: (&str, &str) = ("\u{c9}t\u{e9}", "\u{c9}.txt");
const SMALL: (&str, &str) = ("\u{e9}t\u{e9}", "\u{e9}.txt");

struct Case {
    what: &'static str,
    tracked: &'static [(&'static str, &'static str)],
    on_disk: (&'static str, &'static str),
    edited: bool,
}

const CASES: [Case; 6] = [
    Case { what: "a capital in the index", tracked: &[CAPITAL], on_disk: SMALL, edited: false },
    Case { what: "a capital in the index, edited", tracked: &[CAPITAL], on_disk: SMALL, edited: true },
    Case { what: "a capital on the disk", tracked: &[SMALL], on_disk: CAPITAL, edited: false },
    Case { what: "a capital on the disk, edited", tracked: &[SMALL], on_disk: CAPITAL, edited: true },
    Case { what: "both in the index", tracked: &[CAPITAL, SMALL], on_disk: SMALL, edited: false },
    Case { what: "both in the index, edited", tracked: &[CAPITAL, SMALL], on_disk: SMALL, edited: true },
];

/// The file at the top and in a folder, and a new one beside each.
fn repository(bench: &Sandbox, name: &str, case: &Case) -> PathBuf {
    let repo = bench.init(name);
    let blob = run_input(&repo, "one\n", &["hash-object", "-w", "--stdin"]);
    for (folder, file) in case.tracked {
        for path in
            [file.to_string(), format!("{folder}/{file}"), format!("{folder}/plain.txt"), format!("docs/{file}")]
        {
            let entry = format!("100644,{},{path}", blob.trim());
            run(&repo, &["-c", "core.ignorecase=false", "update-index", "--add", "--cacheinfo", &entry]);
        }
    }
    run(&repo, &["commit", "--quiet", "-m", "one"]);
    run(&repo, &["config", "core.ignorecase", "true"]);
    let (folder, file) = case.on_disk;
    for path in [file.to_string(), format!("{folder}/{file}"), format!("{folder}/plain.txt"), format!("docs/{file}")] {
        bench.write(&repo, &path, if case.edited { "longer\n" } else { "one\n" });
    }
    bench.write(&repo, &format!("{folder}/new-{file}"), "new\n");
    repo
}

/// Each case, with a fresh copy for Git and one for the engine, and what differs.
fn each_case(name: &str, compare: &mut dyn FnMut(&Case, &Path, &Path, &Git) -> Vec<String>) {
    common::prepare();
    let bench = Sandbox::new(name);
    let mut failed = Vec::new();
    for (number, case) in CASES.iter().enumerate() {
        let [git, ours] = ["git", "ours"].map(|who| repository(&bench, &format!("{who}-{number}"), case));
        let differs = compare(case, &git, &ours, &common::native(Vec::new()));
        failed.extend(differs.into_iter().map(|text| format!("{}: {text}", case.what)));
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

fn staged(repo: &Path) -> String {
    run(repo, &["-c", "core.quotepath=false", "ls-files", "--stage"])
}

fn contents(repo: &Path, folder: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for place in [repo.to_path_buf(), repo.join(folder)] {
        for entry in std::fs::read_dir(place).unwrap().map(|entry| entry.unwrap()) {
            if entry.file_type().unwrap().is_file() {
                let content = std::fs::read_to_string(entry.path()).unwrap();
                found.push((entry.path().strip_prefix(repo).unwrap().display().to_string(), content));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn the_status_has_gits_rows() {
    each_case("capitals_status", &mut |case, git, ours, engine| {
        let porcelain =
            ["-c", "core.quotepath=false", "--no-optional-locks", "status", "--porcelain", "--untracked-files=all"];
        let mut by_git: Vec<String> = run(git, &porcelain).lines().map(str::to_string).collect();
        by_git.sort();
        eprintln!("EVIDENCE|status|{}|{by_git:?}", case.what);
        let status = engine.status(&engine.open(ours).unwrap()).unwrap();
        if !status.unread.is_empty() || status.refused.is_some() {
            return vec![format!("git: {by_git:?}\nours: {:?} {:?}", status.refused, status.unread)];
        }
        let letter = |code: char| if code == '.' { ' ' } else { code };
        let rows = status.changes.iter();
        let mut rows: Vec<String> =
            rows.map(|row| format!("{}{} {}", letter(row.index_code), letter(row.worktree_code), row.path)).collect();
        rows.sort();
        if rows == by_git { Vec::new() } else { vec![format!("git:  {by_git:?}\nours: {rows:?}")] }
    });
}

#[test]
fn a_folder_and_everything_are_staged_as_git_stages_them() {
    each_case("capitals_stage", &mut |case, git, ours, engine| {
        let location = engine.open(ours).unwrap();
        let folder = Change {
            path: case.on_disk.0.to_string(),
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
        };
        let mut failed = Vec::new();
        let mut step = |what: &str, args: &[&str], rows: &[Change]| {
            run(git, args);
            eprintln!("EVIDENCE|stage {what}|{}|{:?}", case.what, staged(git));
            let before = staged(ours);
            match engine.stage(&location, rows) {
                Ok(()) if staged(git) != staged(ours) => {
                    failed.push(format!("{what}\ngit:\n{}ours:\n{}", staged(git), staged(ours)))
                }
                Ok(()) => {}
                Err(error) => failed
                    .push(format!("{what} is refused (the index is as before: {}): {error:#}", staged(ours) == before)),
            }
        };
        step("the folder", &["add", "-A", "--", case.on_disk.0], &[folder]);
        let rows = engine.status(&location).unwrap().changes;
        step("everything", &["add", "-A"], &rows);
        failed
    });
}

/// A stash holds what Git's holds and leaves the same contents, or it is refused and nothing is changed.
#[test]
fn a_stash_loses_no_file() {
    each_case("capitals_stash", &mut |case, git, ours, engine| {
        let folder = case.on_disk.0;
        let before = contents(ours, folder);
        let answer = engine.stash(&engine.open(ours).unwrap(), None, true, &Cancel::new());
        let output = command().current_dir(git).args(["stash", "push", "--include-untracked"]).output().unwrap();
        eprintln!(
            "EVIDENCE|stash|{}|git {}: {}{:?}|ours {}",
            case.what,
            output.status,
            String::from_utf8_lossy(&output.stderr),
            contents(git, folder),
            answer.as_ref().map(|stash| stash.created.to_string()).unwrap_or_else(|error| format!("{error:#}")),
        );
        if answer.is_err() {
            let same = contents(ours, folder) == before && run(ours, &["stash", "list"]).is_empty();
            return if same { Vec::new() } else { vec!["refused, and something is changed".to_string()] };
        }
        if !output.status.success() {
            return vec!["Git refuses it, and the engine does not".to_string()];
        }
        let mut failed = Vec::new();
        for part in ["stash@{0}^{tree}", "stash@{0}^3^{tree}"] {
            if run(git, &["rev-parse", part]) != run(ours, &["rev-parse", part]) {
                failed.push(format!("another {part}"));
            }
        }
        // (the spelling on the disk may be another one than Git's: the contents count)
        let texts = |repo: &Path| contents(repo, folder).into_iter().map(|(_, text)| text).collect::<Vec<_>>();
        if texts(git) != texts(ours) {
            failed.push(format!("git:  {:?}\nours: {:?}", contents(git, folder), contents(ours, folder)));
        }
        failed
    });
}

/// Each row alone leads to its own path: the same row is staged by Git with `git add -A -- <path>`.
#[test]
fn each_row_is_staged_as_git_stages_its_path() {
    common::prepare();
    let bench = Sandbox::new("capitals_rows");
    let engine = common::native(Vec::new());
    let mut failed = Vec::new();
    for (number, case) in CASES.iter().enumerate() {
        let first = repository(&bench, &format!("rows-{number}"), case);
        let count = engine.status(&engine.open(&first).unwrap()).unwrap().changes.len();
        for at in 0..count {
            let [git, ours] = ["git", "ours"].map(|who| repository(&bench, &format!("{who}-{number}-{at}"), case));
            let location = engine.open(&ours).unwrap();
            let row = engine.status(&location).unwrap().changes.remove(at);
            run(&git, &["add", "-A", "--", &row.path]);
            engine.stage(&location, std::slice::from_ref(&row)).unwrap();
            if staged(&git) != staged(&ours) {
                let (by_git, by_us) = (staged(&git), staged(&ours));
                failed.push(format!("{}, {}\ngit:\n{by_git}ours:\n{by_us}", case.what, row.path));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}
