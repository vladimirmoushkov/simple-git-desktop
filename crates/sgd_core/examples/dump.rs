//! Prints what `sgd_core` reads, and how long each read takes (to stderr, as `# ...` lines).
//!
//! cargo run -p sgd_core --profile dev-opt --example dump -- <checkout> status|worktrees|branches|history [page]|files <commit>|patch <path> [--staged|--commit <id>|--untracked]|stashes|identity
//!
//! Options (anywhere after the checkout): `--times N` repeats the read N times (every time is printed, the last result is
//! the one shown); `--page-size N` (History, default 200).

use sgd_core::*;
use std::path::PathBuf;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut times = 1usize;
    let mut page_size = 200usize;
    let take = |args: &mut Vec<String>, name: &str| -> Option<String> {
        let index = args.iter().position(|a| a == name)?;
        args.remove(index);
        Some(args.remove(index))
    };
    if let Some(value) = take(&mut args, "--times") {
        times = value.parse()?;
    }
    if let Some(value) = take(&mut args, "--page-size") {
        page_size = value.parse()?;
    }
    if args.len() < 2 {
        eprintln!(
            "usage: dump <checkout> status|worktrees|branches|history [page]|files <commit>|patch <path> [--staged|--commit <id>|--untracked]|stashes|identity [--times N]"
        );
        std::process::exit(2);
    }
    let checkout = PathBuf::from(&args[0]);
    let command = args[1].clone();
    let rest = &args[2..];

    if command_is(&args, "startup") {
        // start_read: open + status on one thread; the time until it is taken.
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
    let git = Git::native(Vec::new());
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
