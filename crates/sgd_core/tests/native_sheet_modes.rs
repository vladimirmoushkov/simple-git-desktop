//! artifacts/nogit/design/behaviour-modes.md: which mode a file gets in the index, and how Git reads a mode that a tree
//! holds. Every line of the sheet is a case here.
#![cfg(unix)]

mod common;
mod sheet;

use common::{Sandbox, command, run, run_input};
use sgd_core::{Cancel, ConflictSide, Git};
use sheet::shown;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Ids that differ from Git today.
const FAILS: &[&str] = &[];

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn index_of(repo: &Path) -> String {
    run(repo, &["ls-files", "-s"])
}

/// The index entry of `f` as `mode stage`, one for each stage.
fn entries(repo: &Path) -> String {
    let lines: Vec<String> = index_of(repo)
        .lines()
        .filter(|line| line.ends_with("\tf"))
        .map(|line| {
            let mut parts = line.split([' ', '\t']);
            let mode = parts.next().unwrap();
            format!("{mode} {}", parts.nth(1).unwrap())
        })
        .collect();
    if lines.is_empty() { "no entry".to_string() } else { lines.join(", ") }
}

fn stage_with_engine(built_in: &Git, repo: &Path) -> Result<(), String> {
    let location = built_in.open(repo).map_err(|e| format!("{e:#}"))?;
    let changes = built_in.status(&location).map_err(|e| format!("{e:#}"))?.changes;
    built_in.stage(&location, &changes).map_err(|e| format!("{e:#}"))
}

#[derive(Clone, Copy)]
enum Entry {
    None,
    File,
    Executable,
    Link,
}

/// (id, entry the index has, core.filemode, core.symlinks, mode of the file on the disk)
fn staged() -> Vec<(String, Entry, bool, bool, u32)> {
    let mut cases = Vec::new();
    for (number, disk) in [0o600, 0o644, 0o664, 0o666, 0o700, 0o755, 0o775, 0o777, 0o744, 0o654, 0o645, 0o400, 0o500]
        .into_iter()
        .enumerate()
    {
        cases.push((format!("a{:02}", number + 1), Entry::None, true, true, disk));
        cases.push((format!("b{:02}", number + 1), Entry::File, true, true, disk));
        cases.push((format!("c{:02}", number + 1), Entry::Executable, true, true, disk));
    }
    let mut number = 0;
    for entry in [Entry::None, Entry::File, Entry::Executable, Entry::Link] {
        for (filemode, symlinks) in [(false, true), (true, false), (false, false)] {
            for disk in [0o644, 0o755] {
                number += 1;
                cases.push((format!("d{number:02}"), entry, filemode, symlinks, disk));
            }
        }
    }
    cases
}

fn prepared(sandbox: &Sandbox, name: &str, entry: Entry, filemode: bool, symlinks: bool, disk: u32) -> PathBuf {
    let repo = sandbox.init(name);
    run(&repo, &["config", "core.filemode", "true"]);
    let file = repo.join("f");
    match entry {
        Entry::None => {}
        Entry::File | Entry::Executable => {
            sandbox.write(&repo, "f", "old\n");
            chmod(&file, if matches!(entry, Entry::Executable) { 0o755 } else { 0o644 });
        }
        Entry::Link => std::os::unix::fs::symlink("target", &file).unwrap(),
    }
    sandbox.commit(&repo, "base");
    run(&repo, &["config", "core.filemode", &filemode.to_string()]);
    run(&repo, &["config", "core.symlinks", &symlinks.to_string()]);
    let _ = std::fs::remove_file(&file);
    sandbox.write(&repo, "f", "new content\n");
    chmod(&file, disk);
    repo
}

/// A conflict in `f` between a side with mode `ours` and a side with mode `theirs`.
fn conflicted(sandbox: &Sandbox, name: &str, ours: &str, theirs: &str, filemode: bool) -> PathBuf {
    let repo = sandbox.init(name);
    run(&repo, &["config", "core.filemode", "true"]);
    sandbox.write(&repo, "f", "base\n");
    sandbox.commit(&repo, "base");
    for (branch, mode, text) in [("other", theirs, "theirs\n"), ("main", ours, "ours\n")] {
        if branch == "other" {
            run(&repo, &["switch", "--quiet", "-c", "other"]);
        } else {
            run(&repo, &["switch", "--quiet", "main"]);
        }
        sandbox.write(&repo, "f", text);
        chmod(&repo.join("f"), u32::from_str_radix(mode, 8).unwrap());
        sandbox.commit(&repo, branch);
    }
    let merged = command().current_dir(&repo).args(["merge", "other"]).output().expect("git merge");
    assert_eq!(merged.status.code(), Some(1), "a conflict");
    run(&repo, &["config", "core.filemode", &filemode.to_string()]);
    repo
}

/// (id, the two modes of the one file in two trees)
const TREES: &[(&str, &str, &str)] = &[
    ("t01", "100644", "100664"),
    ("t02", "100644", "100600"),
    ("t03", "100644", "100700"),
    ("t04", "100755", "100775"),
    ("t05", "100755", "100744"),
    ("t06", "100644", "100654"),
    ("t07", "100755", "100777"),
    ("t08", "100664", "100600"),
    ("t09", "100644", "100755"),
    ("t10", "100644", "120000"),
    ("t11", "120000", "120777"),
    ("t12", "100644", "100444"),
];

fn check(want_failing: bool) {
    let sandbox = Sandbox::new("sheet_modes");
    let built_in = common::native(Vec::new());
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (id, entry, filemode, symlinks, disk) in staged() {
        if !sheet::takes(&id, FAILS, want_failing) {
            continue;
        }
        let theirs = prepared(&sandbox, &format!("theirs-{id}"), entry, filemode, symlinks, disk);
        let ours = prepared(&sandbox, &format!("ours-{id}"), entry, filemode, symlinks, disk);
        let added = command().current_dir(&theirs).args(["add", "-A"]).output().expect("git add");
        let code = added.status.code().expect("an exit code");
        let result = stage_with_engine(&built_in, &ours);
        let was = match entry {
            Entry::None => "none",
            Entry::File => "100644",
            Entry::Executable => "100755",
            Entry::Link => "120000",
        };
        let said = format!("exit {code}, {}", entries(&theirs));
        lines.push(format!("| {id} | {was} | {filemode} | {symlinks} | {disk:o} | {said} |"));
        if result.is_ok() != (code == 0) || index_of(&ours) != index_of(&theirs) {
            differences.push(format!("{id}: Git {said}\n    built in {result:?}, {}", entries(&ours)));
        }
    }
    sheet::record("modes-staged", &lines);
    let mut lines = Vec::new();
    let mut number = 0;
    for (ours_mode, theirs_mode) in [("644", "755"), ("755", "644")] {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            for filemode in [true, false] {
                number += 1;
                let id = format!("k{number:02}");
                if !sheet::takes(&id, FAILS, want_failing) {
                    continue;
                }
                let theirs = conflicted(&sandbox, &format!("theirs-{id}"), ours_mode, theirs_mode, filemode);
                let ours = conflicted(&sandbox, &format!("ours-{id}"), ours_mode, theirs_mode, filemode);
                let option = if side == ConflictSide::Ours { "--ours" } else { "--theirs" };
                run(&theirs, &["checkout", option, "--", "f"]);
                run(&theirs, &["add", "-A", "--", "f"]);
                let location = built_in.open(&ours).unwrap();
                let result = built_in.take_conflict_side(&location, "f", side, &Cancel::new());
                let disk = |repo: &Path| std::fs::metadata(repo.join("f")).unwrap().permissions().mode() & 0o111 != 0;
                let said = format!("{}, executable on the disk: {}", entries(&theirs), disk(&theirs));
                lines.push(format!("| {id} | {ours_mode} | {theirs_mode} | {option} | {filemode} | {said} |"));
                if result.is_err() || index_of(&ours) != index_of(&theirs) || disk(&ours) != disk(&theirs) {
                    let error = result.err().map(|error| format!(" ({error:#})")).unwrap_or_default();
                    differences.push(format!(
                        "{id}: Git {said}\n    built in {}, executable: {}{error}",
                        entries(&ours),
                        disk(&ours)
                    ));
                }
            }
        }
    }
    sheet::record("modes-conflict", &lines);
    let mut lines = Vec::new();
    let repo = sandbox.init("trees");
    sandbox.write(&repo, "f", "content\n");
    let blob = run(&repo, &["hash-object", "-w", "f"]).trim().to_string();
    for (id, before, after) in TREES {
        if !sheet::takes(id, FAILS, want_failing) {
            continue;
        }
        let commit = |mode: &str, parent: Option<&str>| {
            let tree = run_input(&repo, &format!("{mode} blob {blob}\tf\n"), &["mktree"]).trim().to_string();
            let mut arguments = vec!["commit-tree", &tree, "-m", mode];
            if let Some(parent) = parent {
                arguments.extend(["-p", parent]);
            }
            run(&repo, &arguments).trim().to_string()
        };
        let first = commit(before, None);
        let second = commit(after, Some(&first));
        let listed = run(&repo, &["ls-tree", &second]);
        let stored = listed.split(' ').next().unwrap_or_default().to_string();
        let want = run(&repo, &["diff", "--name-status", &first, &second]);
        let location = built_in.open(&repo).unwrap();
        let got = built_in
            .commit_files(&location, &second, Some(&first))
            .map(|files| files.iter().map(|file| format!("{}\t{}\n", file.code, file.path)).collect::<String>());
        let said = format!("ls-tree shows {stored}, diff says {}", shown(want.as_bytes()));
        lines.push(format!("| {id} | {before} | {after} | {said} |"));
        match got {
            Ok(got) if got == want => {}
            Ok(got) => differences.push(format!("{id}: Git {said}\n    built in {}", shown(got.as_bytes()))),
            Err(error) => differences.push(format!("{id}: Git {said}\n    built in: {error:#}")),
        }
    }
    sheet::record("modes-trees", &lines);
    sheet::verdict(differences);
}

#[test]
fn a_mode_is_taken_as_git_takes_it() {
    check(false);
}
