//! Prints what `sgd_core` reads, and how long each read takes (to stderr, as `# ...` lines).
//!
//! cargo run -p sgd_core --profile dev-opt --example dump -- <checkout> status|worktrees|branches|history [page]|files <commit>|patch <path> [--staged|--commit <id>|--untracked]|stashes|identity
//!
//! Options (anywhere after the checkout): `--route command|native|auto` forces the route of status, history and
//! commit files; `--times N` repeats the read N times (every time is printed, the last result is the one shown);
//! `--page-size N` (History, default 200).
//! `patch-compare [--commits N]` compares the in-process patch with the command route's, byte for byte, for every change
//! of the status and every file of the first N commits (default 50); `--max-files N` samples at most N files per commit
//! (default 200, evenly spread; the skipped count is printed); `--commit-ids a,b` compares those commits too.

use sgd_core::*;
use std::path::PathBuf;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut route = ReadRoute::Auto;
    let mut times = 1usize;
    let mut page_size = 200usize;
    let take = |args: &mut Vec<String>, name: &str| -> Option<String> {
        let index = args.iter().position(|a| a == name)?;
        args.remove(index);
        Some(args.remove(index))
    };
    if let Some(value) = take(&mut args, "--route") {
        route = match value.as_str() {
            "command" => ReadRoute::Command,
            "native" => ReadRoute::Native,
            "helper" => ReadRoute::Helper,
            _ => ReadRoute::Auto,
        };
    }
    if let Some(value) = take(&mut args, "--times") {
        times = value.parse()?;
    }
    if let Some(value) = take(&mut args, "--page-size") {
        page_size = value.parse()?;
    }
    let commits_wanted: usize = take(&mut args, "--commits").and_then(|v| v.parse().ok()).unwrap_or(50);
    let max_files: usize = take(&mut args, "--max-files").and_then(|v| v.parse().ok()).unwrap_or(200);
    let extra_commits: Vec<String> =
        take(&mut args, "--commit-ids").map(|v| v.split(',').map(String::from).collect()).unwrap_or_default();
    if args.len() < 2 {
        eprintln!(
            "usage: dump <checkout> status|worktrees|branches|history [page]|files <commit>|patch <path> [--staged|--commit <id>|--untracked]|stashes|identity [--route command|native|auto] [--times N]"
        );
        std::process::exit(2);
    }
    let checkout = PathBuf::from(&args[0]);
    let command = args[1].clone();
    let rest = &args[2..];

    if command_is(&args, "startup") {
        // start_read: find + open + status (and the Git version) on one thread; the time until it is taken.
        let started = Instant::now();
        let read = start_read(PathBuf::from(&args[0]), Git::native(Vec::new()));
        eprintln!("# start_read returned after {:.2} ms", ms(started));
        let result = read.wait().expect("not taken yet")?;
        eprintln!(
            "# startup read ready after {:.1} ms (find {:.1}, open {:.1}, status {:.1}; routes: open {}, status {}); {} changes",
            ms(started),
            result.find_ms,
            result.open_ms,
            result.status_ms,
            result.git.last_route("open").unwrap_or("?"),
            result.git.last_route("status").unwrap_or("?"),
            result.status.changes.len()
        );
        return Ok(());
    }
    let started = Instant::now();
    let git = Git::find()?;
    eprintln!(
        "# find: {:.1} ms ({})",
        ms(started),
        git.executable().map(|p| p.display().to_string()).unwrap_or_default()
    );
    let other = if route == ReadRoute::Helper { ReadRoute::Auto } else { route };
    git.set_read_options(ReadOptions {
        status: other,
        history: other,
        commit_files: route,
        patch: if route == ReadRoute::Command { ReadRoute::Command } else { ReadRoute::Auto },
        ..Default::default()
    });
    let started = Instant::now();
    let location = git.open(&checkout)?;
    eprintln!("# open: {:.1} ms ({})", ms(started), git.last_route("open").unwrap_or("?"));
    eprintln!("# git version: {:?}", git.version());
    println!(
        "location: common={} git={} worktree={:?} bare={}",
        location.common_directory.display(),
        location.git_directory.display(),
        location.worktree_path,
        location.is_bare
    );

    for round in 0..times {
        let started = Instant::now();
        let print = round + 1 == times;
        match command.as_str() {
            "status" => {
                let status = git.status(&location)?;
                eprintln!(
                    "# status: {:.1} ms ({} changes, {})",
                    ms(started),
                    status.changes.len(),
                    git.last_route("status").unwrap_or("?")
                );
                if print {
                    println!(
                        "head={:?} branch={:?} upstream={:?} ahead={} behind={} operation={:?}",
                        status.head, status.branch, status.upstream, status.ahead, status.behind, status.operation
                    );
                    for change in &status.changes {
                        println!(
                            "{}{} {}{}{}{}",
                            change.index_code,
                            change.worktree_code,
                            change.path,
                            change.old_path.as_ref().map(|o| format!(" <- {o}")).unwrap_or_default(),
                            if change.is_unmerged { " [unmerged]" } else { "" },
                            if change.is_submodule { " [submodule]" } else { "" },
                        );
                    }
                }
            }
            "worktrees" => {
                let worktrees = git.worktrees(&location)?;
                eprintln!("# worktrees: {:.1} ms ({})", ms(started), worktrees.len());
                if print {
                    for w in &worktrees {
                        println!("{w:?}");
                    }
                }
            }
            "branches" => {
                let branches = git.branches(&location)?;
                eprintln!("# branches: {:.1} ms ({})", ms(started), branches.len());
                if print {
                    for b in &branches {
                        println!("{} {:?}", b.name, b.worktree_path);
                    }
                }
            }
            "history" => {
                let page: usize = rest.first().and_then(|p| p.parse().ok()).unwrap_or(0);
                let tip = match rest.iter().find(|a| a.starts_with("--tip=")) {
                    Some(tip) => tip["--tip=".len()..].to_string(),
                    // Like the app: the tip is the commit ID the status read just gave (not timed here).
                    None => git.status(&location)?.head.unwrap_or_else(|| "HEAD".to_string()),
                };
                let started = Instant::now();
                let result = git.history_page(&location, &tip, page, page_size)?;
                eprintln!(
                    "# history page {page}: {:.1} ms ({} commits, has_next={}, {})",
                    ms(started),
                    result.items.len(),
                    result.has_next,
                    git.last_route("history").unwrap_or("?")
                );
                if print {
                    for c in &result.items {
                        println!("{} [{}] {} {} {}", c.id, c.parents.join(" "), c.author, c.date, c.subject);
                    }
                }
            }
            "files" => {
                let name = rest.first().cloned().unwrap_or_else(|| "HEAD".into());
                // Like the app: a commit ID, resolved before the timed read.
                let commit = git.history_page(&location, &name, 0, 1)?.items[0].id.clone();
                let started = Instant::now();
                let parent =
                    rest.iter().find(|a| a.starts_with("--parent=")).map(|a| a["--parent=".len()..].to_string());
                let files = git.commit_files(&location, &commit, parent.as_deref())?;
                eprintln!(
                    "# files: {:.1} ms ({}, {})",
                    ms(started),
                    files.len(),
                    git.last_route("commit_files").unwrap_or("?")
                );
                if print {
                    for f in &files {
                        println!(
                            "{}\t{}{}",
                            f.code,
                            f.path,
                            f.old_path.as_ref().map(|o| format!("\t<- {o}")).unwrap_or_default()
                        );
                    }
                }
            }
            "files-compare" => {
                files_compare(&git, &location, commits_wanted, &extra_commits)?;
            }
            "patch-compare" => {
                patch_compare(&git, &location, commits_wanted, max_files, &extra_commits)?;
            }
            "patch" => {
                let path = rest.first().cloned().expect("patch <path>");
                let mut kind = DiffKind::Worktree;
                let mut commit = None;
                if rest.iter().any(|a| a == "--staged") {
                    kind = DiffKind::Index;
                }
                if rest.iter().any(|a| a == "--untracked") {
                    kind = DiffKind::Untracked;
                }
                if rest.iter().any(|a| a == "--conflict") {
                    kind = DiffKind::Conflict;
                }
                if let Some(index) = rest.iter().position(|a| a == "--commit") {
                    kind = DiffKind::Commit;
                    let id = rest[index + 1].clone();
                    commit = Some(git.history_page(&location, &id, 0, 1)?.items[0].id.clone());
                }
                let request = DiffRequest {
                    directory: location.command_directory().clone(),
                    path,
                    old_path: None,
                    kind,
                    commit,
                    parent: None,
                    ignore_whitespace: false,
                    full_context: false,
                };
                let started = Instant::now();
                let lines = git.patch(&location, &request)?;
                eprintln!(
                    "# patch: {:.1} ms ({} lines, {})",
                    ms(started),
                    lines.len(),
                    git.last_route("patch").unwrap_or("?")
                );
                if print {
                    for line in &lines {
                        println!("{}", line.text);
                    }
                }
            }
            "side" => {
                // side <path> [--staged|--untracked|--conflict|--commit <id>] [--old]: the text a diff side would be coloured from
                let path = rest.first().cloned().expect("side <path>");
                let mut kind = DiffKind::Worktree;
                let (mut commit, mut parent) = (None, None);
                if rest.iter().any(|a| a == "--staged") {
                    kind = DiffKind::Index;
                }
                if rest.iter().any(|a| a == "--untracked") {
                    kind = DiffKind::Untracked;
                }
                if rest.iter().any(|a| a == "--conflict") {
                    kind = DiffKind::Conflict;
                }
                if let Some(index) = rest.iter().position(|a| a == "--commit") {
                    kind = DiffKind::Commit;
                    let page = git.history_page(&location, &rest[index + 1], 0, 1)?;
                    commit = Some(page.items[0].id.clone());
                    parent = page.items[0].parents.first().cloned();
                }
                let request = DiffRequest {
                    directory: location.command_directory().clone(),
                    path,
                    old_path: None,
                    kind,
                    commit,
                    parent,
                    ignore_whitespace: false,
                    full_context: false,
                };
                let started = Instant::now();
                let text = git.side_text(&location, &request, !rest.iter().any(|a| a == "--old"))?;
                eprintln!(
                    "# side: {:.1} ms ({})",
                    ms(started),
                    text.as_ref().map(|t| format!("{} bytes", t.len())).unwrap_or("none".into())
                );
                if print && let Some(text) = text {
                    print!("{text}");
                }
            }
            "stashes" => {
                let stashes = git.stashes(&location)?;
                eprintln!("# stashes: {:.1} ms ({})", ms(started), stashes.len());
                if print {
                    for s in &stashes {
                        println!("stash@{{{}}} {} {:?} {} {}", s.index, s.id, s.branch, s.created, s.message);
                    }
                }
            }
            "identity" => {
                let identity = git.identity(&location)?;
                eprintln!("# identity: {:.1} ms", ms(started));
                if print {
                    println!("{identity:?}");
                }
            }
            other => anyhow::bail!("unknown read {other}"),
        }
    }
    Ok(())
}

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn command_is(args: &[String], name: &str) -> bool {
    args.get(1).is_some_and(|a| a == name)
}

fn render(lines: &[PatchLine]) -> String {
    lines
        .iter()
        .map(|l| {
            format!(
                "{:?}|{:?}|{:?}|{}
",
                l.kind, l.old_line, l.new_line, l.text
            )
        })
        .collect()
}

#[derive(Default)]
struct Counts {
    native: usize,
    fell_back: usize,
    mismatched: usize,
    native_ms: Vec<f64>,
    command_ms: Vec<f64>,
}

fn compare_one(git: &Git, location: &RepositoryLocation, request: &DiffRequest, label: &str, counts: &mut Counts) {
    let base = git.read_options();
    git.set_read_options(ReadOptions { patch: ReadRoute::Command, ..base });
    let started = Instant::now();
    let command = git.patch(location, request);
    let command_ms = ms(started);
    git.set_read_options(ReadOptions { patch: ReadRoute::Auto, ..base });
    let started = Instant::now();
    let native = git.patch(location, request);
    let native_ms = ms(started);
    let used_native = git.last_route("patch") == Some("native");
    match (command, native) {
        (Ok(c), Ok(n)) => {
            if used_native {
                counts.native += 1;
                counts.native_ms.push(native_ms);
                counts.command_ms.push(command_ms);
            } else {
                counts.fell_back += 1;
            }
            let (c, n) = (render(&c), render(&n));
            if c != n {
                counts.mismatched += 1;
                if counts.mismatched <= 5 {
                    println!("MISMATCH {label}");
                    let (c_lines, n_lines): (Vec<&str>, Vec<&str>) = (c.lines().collect(), n.lines().collect());
                    let at =
                        (0..c_lines.len().max(n_lines.len())).find(|i| c_lines.get(*i) != n_lines.get(*i)).unwrap_or(0);
                    for i in at.saturating_sub(1)..(at + 3) {
                        println!("  command[{i}]: {:?}", c_lines.get(i));
                        println!("  native [{i}]: {:?}", n_lines.get(i));
                    }
                }
            }
        }
        (c, n) => {
            counts.fell_back += 1;
            if c.is_ok() != n.is_ok() {
                counts.mismatched += 1;
                println!("MISMATCH {label}: command ok={} native ok={}", c.is_ok(), n.is_ok());
            }
        }
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

fn patch_compare(
    git: &Git,
    location: &RepositoryLocation,
    commits: usize,
    max_files: usize,
    extra: &[String],
) -> anyhow::Result<()> {
    let directory = location.command_directory().clone();
    let request = |path: &str, kind: DiffKind, commit: Option<String>, parent: Option<String>| DiffRequest {
        directory: directory.clone(),
        path: path.to_string(),
        old_path: None,
        kind,
        commit,
        parent,
        ignore_whitespace: false,
        full_context: false,
    };
    let mut working = Counts::default();
    let status = git.status(location)?;
    for change in &status.changes {
        if change.is_unmerged
            || change.is_submodule
            || change.is_untracked
            || change.worktree_code == '.'
            || change.worktree_code == ' '
        {
            continue;
        }
        let r = request(&change.path, DiffKind::Worktree, None, None);
        compare_one(git, location, &r, &format!("worktree {}", change.path), &mut working);
    }
    let mut commit_counts = Counts::default();
    let mut history =
        git.history_page(location, &status.head.clone().unwrap_or_else(|| "HEAD".into()), 0, commits)?.items;
    for name in extra {
        history.extend(git.history_page(location, name, 0, 1)?.items);
    }
    let (mut files, mut skipped) = (0, 0);
    for commit in &history {
        let all: Vec<_> =
            git.commit_files(location, &commit.id, None)?.into_iter().filter(|f| f.old_path.is_none()).collect();
        let step = all.len().div_ceil(max_files.max(1)).max(1);
        let chosen: Vec<_> = all.iter().step_by(step).collect();
        skipped += all.len() - chosen.len();
        if all.len() > chosen.len() {
            println!("commit {}: {} files, sampled {}", &commit.id[..8], all.len(), chosen.len());
        }
        for file in chosen {
            files += 1;
            let r = request(&file.path, DiffKind::Commit, Some(commit.id.clone()), None);
            compare_one(git, location, &r, &format!("commit {} {}", &commit.id[..8], file.path), &mut commit_counts);
            if let Some(parent) = commit.parents.first() {
                let r = request(&file.path, DiffKind::Commit, Some(commit.id.clone()), Some(parent.clone()));
                compare_one(
                    git,
                    location,
                    &r,
                    &format!("commit {} {} (parent given)", &commit.id[..8], file.path),
                    &mut commit_counts,
                );
            }
        }
    }
    for (name, counts) in [("worktree", &mut working), ("commit", &mut commit_counts)] {
        println!(
            "{name}: in-process {} / fell back {} / mismatched {}; median ms native {:.2}, command {:.2} (over the in-process reads)",
            counts.native,
            counts.fell_back,
            counts.mismatched,
            median(&mut counts.native_ms),
            median(&mut counts.command_ms)
        );
    }
    println!("commits {}, files {}, skipped by --max-files {}", history.len(), files, skipped);
    Ok(())
}

fn files_compare(git: &Git, location: &RepositoryLocation, commits: usize, extra: &[String]) -> anyhow::Result<()> {
    let base = git.read_options();
    let status = git.status(location)?;
    let mut history =
        git.history_page(location, &status.head.clone().unwrap_or_else(|| "HEAD".into()), 0, commits)?.items;
    for name in extra {
        history.extend(git.history_page(location, name, 0, 1)?.items);
    }
    let started = Instant::now();
    git.warm_up(location);
    println!("warm_up (cold start of the helper): {:.1} ms; helpers started {}", ms(started), git.helpers_started());
    let read = |route: ReadRoute,
                commit: &str,
                parent: Option<&str>|
     -> anyhow::Result<(Vec<CommitFile>, f64, &'static str)> {
        git.set_read_options(ReadOptions { commit_files: route, ..base });
        let started = Instant::now();
        let files = git.commit_files(location, commit, parent)?;
        Ok((files, ms(started), git.last_route("commit_files").unwrap_or("?")))
    };
    let (mut helper_used, mut helper_fell, mut native_used, mut native_fell, mut mismatched, mut reads) =
        (0, 0, 0, 0, 0, 0);
    let (mut helper_ms, mut command_ms) = (Vec::new(), Vec::new());
    for commit in &history {
        let mut parents: Vec<Option<&str>> = vec![None];
        parents.extend(commit.parents.iter().map(|p| Some(p.as_str())));
        for parent in parents {
            reads += 1;
            let (expected, command_time, _) = read(ReadRoute::Command, &commit.id, parent)?;
            let (helper, helper_time, helper_route) = read(ReadRoute::Helper, &commit.id, parent)?;
            let (native, _, native_route) = read(ReadRoute::Native, &commit.id, parent)?;
            let render = |files: &[CommitFile]| {
                files
                    .iter()
                    .map(|f| {
                        format!(
                            "{:?}
",
                            f
                        )
                    })
                    .collect::<String>()
            };
            let expected_text = render(&expected);
            for (name, route, files) in [("helper", helper_route, &helper), ("native", native_route, &native)] {
                if render(files) != expected_text {
                    mismatched += 1;
                    println!(
                        "MISMATCH {name} {} parent {:?}: command {} files, {name} {} files",
                        &commit.id[..8],
                        parent.map(|p| &p[..8]),
                        expected.len(),
                        files.len()
                    );
                }
                match (name, route) {
                    ("helper", "helper") => helper_used += 1,
                    ("helper", _) => helper_fell += 1,
                    ("native", "native") => native_used += 1,
                    _ => native_fell += 1,
                }
            }
            if helper_route == "helper" {
                helper_ms.push(helper_time);
                command_ms.push(command_time);
            }
            if commit.subject.starts_with("bench:") {
                println!(
                    "{} {:<50} parent {:?}: {} files; command {:.1} ms, helper {:.1} ms ({})",
                    &commit.id[..8],
                    commit.subject,
                    parent.map(|p| &p[..8]),
                    expected.len(),
                    command_time,
                    helper_time,
                    helper_route
                );
            }
        }
    }
    println!(
        "reads {reads}: helper answered {helper_used} / fell back {helper_fell}; native answered {native_used} / fell back {native_fell}; mismatched {mismatched}; median ms helper {:.2}, command {:.1}; helpers started {}",
        median(&mut helper_ms),
        median(&mut command_ms),
        git.helpers_started()
    );
    git.set_read_options(base);
    git.close_repository(location);
    Ok(())
}
