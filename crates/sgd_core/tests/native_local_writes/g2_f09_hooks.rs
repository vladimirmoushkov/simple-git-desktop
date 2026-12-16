//! G2 finding 9: `.exe` hooks, the author variables Git always sets, and `GIT_DIR` in a linked worktree.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{CommitRequest, commit};
use std::path::Path;

fn env_logger(log: &Path) -> String {
    format!(
        r#"{{
echo "== $(basename "$0")"
env | grep -E '^GIT_(AUTHOR_NAME|AUTHOR_EMAIL|AUTHOR_DATE|COMMITTER_NAME|COMMITTER_EMAIL|DIR|INDEX_FILE|PREFIX)=' | sort
}} >> "{}"
"#,
        log.display().to_string().replace('\\', "/")
    )
}

/// The log with the checkout's folder name replaced and the date's digits masked.
fn normalise(text: &str, folder: &Path) -> String {
    let folder = folder.display().to_string().replace('\\', "/");
    let text = text.replace('\r', "").replace(&folder, "<ROOT>");
    text.lines()
        .map(|line| match line.strip_prefix("GIT_AUTHOR_DATE=") {
            Some(date) if date.starts_with('@') && date.len() > 8 => "GIT_AUTHOR_DATE=<date>".to_string(),
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_commit_hooks_see_the_author_variables_git_sets_without_any_in_the_environment() {
    let sb = Sandbox::new("g2_f09_env");
    let pair = Pair::new(&sb);
    let (log_g, log_n) = (sb.path("g.log"), sb.path("n.log"));
    pair.both(|d| {
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
    });
    for (dir, log) in [(&pair.git, &log_g), (&pair.native, &log_n)] {
        for hook in ["pre-commit", "prepare-commit-msg", "commit-msg", "post-commit"] {
            install_hook(dir, hook, &env_logger(log));
        }
    }
    let oracle = git_try(&pair.git, &["commit", "-q", "-m", "env"]);
    assert!(oracle.ok(), "{}", oracle.text());
    let request = CommitRequest { message: "env".into(), default_identity: None };
    commit(&native(), &pair.location(), &request, &Cancel::new()).unwrap();
    let g = normalise(&std::fs::read_to_string(&log_g).unwrap(), &pair.git);
    let n = normalise(&std::fs::read_to_string(&log_n).unwrap(), &pair.native);
    evidence("g2 f09 hook environment git", g.replace('\n', " | "));
    evidence("g2 f09 hook environment native", n.replace('\n', " | "));
    assert!(g.contains("GIT_AUTHOR_NAME="), "the oracle must set the author variables");
    assert_eq!(n, g, "the hooks must see the same variables as under Git");
}

#[test]
fn a_hook_in_a_linked_worktree_sees_git_dir() {
    let sb = Sandbox::new("g2_f09_worktree");
    let pair = Pair::new(&sb);
    let (wg, wn) = (sb.path("wtg/wt"), sb.path("wtn/wt"));
    git_ok(&pair.git, &["worktree", "add", "-q", "-b", "side", wg.to_str().unwrap()]);
    git_ok(&pair.native, &["worktree", "add", "-q", "-b", "side", wn.to_str().unwrap()]);
    let (log_g, log_n) = (sb.path("g.log"), sb.path("n.log"));
    for (dir, log) in [(&pair.git, &log_g), (&pair.native, &log_n)] {
        install_hook(dir, "pre-commit", &env_logger(log));
    }
    write(&wg, "w.txt", "w\n");
    write(&wn, "w.txt", "w\n");
    git_ok(&wg, &["add", "w.txt"]);
    git_ok(&wn, &["add", "w.txt"]);
    assert!(git_try(&wg, &["commit", "-q", "-m", "w"]).ok());
    let request = CommitRequest { message: "w".into(), default_identity: None };
    commit(&native(), &location(&wn), &request, &Cancel::new()).unwrap();
    // The two checkouts live in different folders (and the temporary folder may be spelled with 8.3 names): keep what
    // follows the sandbox's folder, without the name of the checkout.
    let marker = sb.root.file_name().unwrap().to_string_lossy().into_owned();
    let mask = |text: String| -> String {
        text.replace('\r', "")
            .lines()
            .map(|line| match line.find(&marker) {
                Some(at) => {
                    let (head, tail) = line.split_at(at);
                    let tail = tail[marker.len()..].trim_start_matches('/');
                    let tail = tail.split_once('/').map_or("", |(_, rest)| rest);
                    format!("{}<SB>/{tail}", &head[..head.find('=').map_or(0, |i| i + 1)])
                }
                None => line.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let g = mask(std::fs::read_to_string(&log_g).unwrap());
    let n = mask(std::fs::read_to_string(&log_n).unwrap());
    let keep = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| l.starts_with("GIT_DIR=") || l.starts_with("GIT_INDEX_FILE="))
            .map(str::to_string)
            .collect()
    };
    evidence("g2 f09 linked worktree git", g.replace('\n', " | "));
    evidence("g2 f09 linked worktree native", n.replace('\n', " | "));
    assert!(g.contains("GIT_DIR="), "Git must set GIT_DIR in a linked worktree: {g}");
    assert_eq!(keep(&n), keep(&g));
}

#[cfg(windows)]
#[test]
fn a_hook_that_is_an_exe_runs_as_git_runs_it() {
    let sb = Sandbox::new("g2_f09_exe");
    let pair = Pair::new(&sb);
    // `findstr.exe` is a standalone program: started with the message file as its only argument it searches
    // standard input (the null device) for that text, finds nothing and exits 1. As a `commit-msg.exe` hook it
    // therefore refuses every commit, which proves that the hook ran.
    let findstr = std::path::Path::new("C:/Windows/System32/findstr.exe");
    assert!(findstr.exists(), "findstr.exe");
    pair.both(|d| {
        let hooks = git_dir(d).join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::copy(findstr, hooks.join("commit-msg.exe")).unwrap();
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
    });
    let message = "exe hook";
    let oracle = git_dated_try(&pair.git, T0 + 900, &["commit", "-q", "-m", message]);
    evidence("g2 f09 exe hook git", oracle.text());
    assert!(!oracle.ok(), "Git must run commit-msg.exe, which refuses: {}", oracle.text());
    let before = snapshot(&pair.native);
    let request = CommitRequest { message: message.into(), default_identity: None };
    let error = commit(&native_dated(T0 + 900), &pair.location(), &request, &Cancel::new()).expect_err("hook refuses");
    let failed = sgd_core::native_write::hook_failed(&error).expect("a hook failure");
    assert_eq!(failed.hook, "commit-msg");
    assert_eq!(snapshot(&pair.native), before);
}
