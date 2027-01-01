//! How long the reads take that show what differs, in repositories of 1,000, 10,000 and 30,000 files. With 30,000 the topmost
//! folder has 300 entries: libgit2 keeps none that large. Nothing is written.
//!
//! - commit-files: `git diff-tree -r -M --name-status --no-commit-id` against `Git::commit_files_to_keep`, for a commit that
//!   changes files, one that renames them, and one that renames and edits them (the pairs are then found by content);
//! - branch-files: `git diff --name-status -M a b` against `Git::changed_files_to_keep`;
//! - branch-counts: `git rev-list --left-right --count a...b` against `Git::compare_commits` (which finds the common commit,
//!   too), 300 and 200 commits after 1,000 or 10,000 common ones;
//! - branch-page: the first 200 commits of `git log a..b` against `Git::list_commits_without`;
//! - missing-commits: `git rev-list --cherry-mark --right-only a...b` against `Git::list_missing_commits`; a tenth of the
//!   commits is on the other side, too. With `edited-elsewhere` the other side changed another line of these files before, so
//!   the same change has other contents there, as after a cherry-pick onto a branch where the file differs;
//! - compared-file: the comparison of a file of 8 lines: `git diff`, `git diff --cached` and `git diff-tree -p` against
//!   `Git::patch`;
//! - stash-files: `git stash show --name-status -u` against `Git::stash_changes`.
//!
//! Timed: the one Git process against the one engine call. Not timed: building the repositories, bringing both answers into
//! one form and comparing them. See `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test compared_files_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed commit-files|...` and those of the other reads.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "cells_speed/reading.rs"]
mod reading;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use reading::*;
use sgd_core::{Cancel, CommitFile, DiffKind, DiffRequest, Git, PatchLineKind, RepositoryLocation};
use std::path::Path;
use support::*;

fn row(code: char, path: &str, old_path: Option<&str>) -> String {
    match old_path {
        Some(old) => format!("{code} {old} {path}"),
        None => format!("{code} {path}"),
    }
}

fn rows(files: Vec<CommitFile>) -> String {
    sorted(files.iter().map(|file| row(file.code, &file.path, file.old_path.as_deref())))
}

fn commit(dir: &Path, at: i64, message: &str) -> String {
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, at, &["commit", "-q", "-m", message]);
    head_id(dir)
}

/// Moves the first `count` files into other folders; with `edited`, one of their eight lines is another one.
fn rename(dir: &Path, count: usize, edited: bool) {
    for file in 0..count {
        let old = dir.join(path_of(file));
        let text = std::fs::read_to_string(&old).unwrap();
        let text = if edited { text.replace("line 3:", "line three:") } else { text };
        std::fs::remove_file(old).unwrap();
        write(dir, &format!("moved{:03}/{file:05}.txt", file / 100), &text);
    }
}

/// Said of a repository whose topmost folder is a large one.
fn top_folders(files: usize) -> String {
    if files < 30_000 { String::new() } else { format!(" top-folders={}", files / 100) }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn listing_changed_files_against_git() {
    let mut ratios = Vec::new();
    for (files, what, count) in [
        (1_000, "changed", 10),
        (10_000, "changed", 1_000),
        (10_000, "renamed", 1_000),
        (10_000, "renamed-edited", 500),
        (30_000, "changed", 10),
    ] {
        let (files, _) = sizes(&[(files, count)])[0];
        let count = count.min(files);
        let sandbox = Sandbox::new("cell_changed_files");
        let repo = sandbox.path("repo");
        build_repository(&repo, files, 50);
        let before = head_id(&repo);
        match what {
            "changed" => change(&repo, 0..count, 1_000),
            what => rename(&repo, count, what == "renamed-edited"),
        }
        let after = commit(&repo, T0 + 500, what);
        let detail = format!("files={files} {what}={count}{}", top_folders(files));
        let args = ["diff-tree", "-r", "-M", "--name-status", "-z", "--no-commit-id", &after];
        let of_commit = |git: &Git, at: &RepositoryLocation| -> Text {
            let (files, _) = git.commit_files_to_keep(at, &after, None).expect("the files");
            Box::new(move || rows(files))
        };
        ratios.push(measure("commit-files", &detail, &mut Reading::new(&repo, &args, &name_status, &of_commit)));
        let args = ["diff", "--name-status", "-z", "-M", &before, &after];
        let between = |git: &Git, at: &RepositoryLocation| -> Text {
            let (files, _) = git.changed_files_to_keep(at, &before, &after, &Cancel::new()).expect("the files");
            Box::new(move || rows(files))
        };
        ratios.push(measure("branch-files", &detail, &mut Reading::new(&repo, &args, &name_status, &between)));
    }
    verdict(&ratios);
}

/// `text` with another text in its line `line` (of eight).
fn with_line(text: &str, line: usize) -> String {
    text.replace(&format!("line {line}:"), &format!("line {line}, edited:"))
}

/// `common` commits, then 300 on `main` and 200 on `side`, each of one of `files` files; every tenth of `side` is on `main`,
/// too. With `elsewhere`, `main` has one commit more before its own: it changes the first line of the files that these twenty change.
fn build_sides(dir: &Path, common: usize, files: usize, elsewhere: bool) {
    // (the text of a file after the common commits)
    let before = |file: usize| {
        let last = common - 1;
        text_of(file, if last < file { 0 } else { last - (last - file) % files })
    };
    build_history(dir, |stream| {
        let one = |stream: &mut dyn std::io::Write, branch: &str, from: Option<&str>, at: usize, changes: &str| {
            let from = from.map(|name| format!("from {name}\n")).unwrap_or_default();
            write!(
                stream,
                "commit refs/heads/{branch}\ncommitter Fixture Committer <committer@example.com> {} +0000\ndata 8\ncommit {}\n{from}{changes}\n",
                T0 + at as i64,
                at % 10,
            )
            .expect("write to fast-import");
        };
        let first: String = (0..files).map(|file| inline(&path_of(file), &text_of(file, 0))).collect();
        record(stream, T0, &first);
        for n in 1..common {
            one(stream, "main", None, n, &inline(&path_of(n % files), &text_of(n % files, n)));
        }
        for n in 0..200 {
            let from = (n == 0).then_some("refs/heads/main");
            let text = if elsewhere { with_line(&before(n), 7) } else { text_of(n, common + n) };
            one(stream, "side", from, common + 2 * n, &inline(&path_of(n), &text));
        }
        if elsewhere {
            let edits: String = (0..20).map(|n| inline(&path_of(n * 10), &with_line(&before(n * 10), 0))).collect();
            one(stream, "main", None, common, &edits);
        }
        for n in 0..300 {
            // (n * 10 below 200: the change of a commit of `side`)
            let (file, text) = match n * 10 {
                file if file < 200 && elsewhere => (file, with_line(&with_line(&before(file), 0), 7)),
                file if file < 200 => (file, text_of(file, common + file)),
                _ => (500 + n, text_of(500 + n, common + n)),
            };
            one(stream, "main", None, common + 2 * n + 1, &inline(&path_of(file), &text));
        }
    });
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn comparing_branches_against_git() {
    let mut ratios = Vec::new();
    // (the rows of 1,000 files don't name them)
    for (common, files, elsewhere, gc) in [
        (1_000, 1_000, false, false),
        (1_000, 1_000, false, true),
        (10_000, 1_000, false, false),
        (10_000, 1_000, false, true),
        (1_000, 10_000, false, false),
        (1_000, 30_000, false, false),
        (1_000, 30_000, false, true),
        (1_000, 1_000, true, false),
        (1_000, 1_000, true, true),
        (1_000, 30_000, true, false),
    ] {
        let (common, _) = sizes(&[(common, 0)])[0];
        let sandbox = Sandbox::new("cell_sides");
        let repo = sandbox.path("repo");
        build_sides(&repo, common, files, elsewhere);
        if gc {
            tidied_up(&repo, &format!("sides common={common} files={files}"));
        }
        let (one, two) = (head_id(&repo), branch_id(&repo, "side").expect("side"));
        let of_files = if files == 1_000 { String::new() } else { format!(" files={files}{}", top_folders(files)) };
        let of_files = of_files + if gc { " stored=gc" } else { "" };
        let detail = match elsewhere {
            true => format!("edited-elsewhere common={common} ahead=301 behind=200{of_files}"),
            false => format!("common={common} ahead=300 behind=200{of_files}"),
        };
        let both = format!("{one}...{two}");

        let args = ["rev-list", "--cherry-mark", "--right-only", &both];
        let missing = |git: &Git, at: &RepositoryLocation| -> Text {
            let found = git.list_missing_commits(at, Some(&one), &two, &Cancel::new()).expect("the commits");
            assert!(found.complete);
            assert_eq!(found.missing.len(), 180, "exactly twenty of the 200 are left out");
            Box::new(move || sorted(found.missing))
        };
        let plus =
            |printed: &str| sorted(printed.lines().filter_map(|line| line.strip_prefix('+')).map(str::to_string));
        ratios.push(measure("missing-commits", &detail, &mut Reading::new(&repo, &args, &plus, &missing)));
        if files == 30_000 || elsewhere {
            // (the others open no folder)
            continue;
        }

        let args = ["rev-list", "--left-right", "--count", &both];
        let count = |git: &Git, at: &RepositoryLocation| -> Text {
            let found = git.compare_commits(at, &one, &two, &Cancel::new()).expect("the numbers");
            Box::new(move || format!("{} {}", found.ahead, found.behind))
        };
        let numbers = |printed: &str| printed.split_whitespace().collect::<Vec<_>>().join(" ");
        ratios.push(measure("branch-counts", &detail, &mut Reading::new(&repo, &args, &numbers, &count)));

        let range = format!("{two}..{one}");
        let args = ["log", "-z", "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--max-count=201", &range];
        let page = |git: &Git, at: &RepositoryLocation| -> Text {
            let page = git.list_commits_without(at, &one, &two, 0, 200, 300, &Cancel::new()).expect("the page");
            Box::new(move || page.items.into_iter().map(|commit| commit.id + "\n").collect())
        };
        // (one commit more than the page tells Git's caller whether there is a next one; ours knows the number)
        let ids = |printed: &str| printed.split('\0').step_by(5).take(200).map(|id| id.to_string() + "\n").collect();
        ratios.push(measure("branch-page", &detail, &mut Reading::new(&repo, &args, &ids, &page)));
    }
    verdict(&ratios);
}

/// The changed lines of a patch, with their sign.
fn changed_lines(printed: &str) -> String {
    let body = printed.lines().skip_while(|line| !line.starts_with("@@"));
    body.filter(|line| line.starts_with(['+', '-'])).map(|line| line.to_string() + "\n").collect()
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn comparing_one_file_against_git() {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(1_000, 1_000), (10_000, 10_000)]) {
        let sandbox = Sandbox::new("cell_one_file");
        let repo = sandbox.path("repo");
        build_repository(&repo, files, 50);
        change(&repo, 0..1, 1_000);
        let changed = commit(&repo, T0 + 500, "changed");
        change(&repo, 1..2, 1_000);
        git_ok(&repo, &["add", "-A"]);
        change(&repo, 2..3, 1_000);
        settle(&repo);
        let kinds = [
            ("unstaged", DiffKind::Worktree, 2, vec!["diff", "--no-ext-diff", "--no-color", "--"]),
            ("staged", DiffKind::Index, 1, vec!["diff", "--cached", "--no-ext-diff", "--no-color", "--"]),
            (
                "commit",
                DiffKind::Commit,
                0,
                vec!["diff-tree", "-p", "-M", "--no-color", "--no-commit-id", &changed, "--"],
            ),
        ];
        for (name, kind, file, mut args) in kinds {
            let path = path_of(file);
            args.push(&path);
            let request = DiffRequest {
                directory: repo.clone(),
                path: path.clone(),
                old_path: None,
                kind,
                commit: (kind == DiffKind::Commit).then(|| changed.clone()),
                parent: None,
                ignore_whitespace: false,
                full_context: false,
            };
            let patch = |git: &Git, at: &RepositoryLocation| -> Text {
                let lines = git.patch(at, &request).expect("the comparison");
                Box::new(move || {
                    let changed =
                        lines.iter().filter(|l| matches!(l.kind, PatchLineKind::Added | PatchLineKind::Removed));
                    changed.map(|line| [line.text.as_str(), "\n"].concat()).collect()
                })
            };
            let detail = format!("files={files} kind={name}");
            ratios.push(measure("compared-file", &detail, &mut Reading::new(&repo, &args, &changed_lines, &patch)));
        }
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn listing_the_files_of_a_stash_against_git() {
    let mut ratios = Vec::new();
    for (files, changed) in sizes(&[(1_000, 10), (10_000, 1_000)]) {
        let sandbox = Sandbox::new("cell_stash_files");
        let repo = sandbox.path("repo");
        build_repository(&repo, files, 50);
        change(&repo, 0..changed, 1_000);
        write_new(&repo, changed, 0);
        git_dated_ok(&repo, T0 + 500, &["stash", "push", "-q", "-u"]);
        let entry = native().stashes(&location(&repo)).expect("the stashes").remove(0);
        let args = ["stash", "show", "--name-status", "-z", "-u", "stash@{0}"];
        let read = |git: &Git, at: &RepositoryLocation| -> Text {
            let files = git.stash_changes(at, &entry).expect("the files");
            Box::new(move || sorted(files.iter().map(|file| row(file.code, &file.path, file.old_path.as_deref()))))
        };
        let detail = format!("files={files} changed={changed} new={changed}");
        ratios.push(measure("stash-files", &detail, &mut Reading::new(&repo, &args, &name_status, &read)));
    }
    verdict(&ratios);
}
