//! A setting without a value (`rebase` alone on a line) is NULL inside libgit2, and libgit2 matched a regular expression
//! against it or compiled it: an access violation that ends the process. Every setting the built-in engine's operations
//! make libgit2 read is put into a disposable repository without a value, one case at a time, and the operations (open,
//! list the remotes, fetch, push and a diff) run in a child process of this test binary, so that a crash is a failed case
//! and does not end the run. Where Git says "missing value for '<name>'", the engine refuses with the setting's name;
//! where Git goes on, so does the engine. The installed Git is the oracle.
//!
//! libgit2 itself also walks and rewrites such settings (`git_config_get_multivar`, `set_multivar` and `delete_multivar`,
//! which it calls when it writes a remote's refspec): those four calls run in a child of their own for every case.
//! `diff.<driver>.funcname` / `xfuncname` without a value were found not to crash libgit2 1.9.7 (the loop that adds
//! the patterns ends on NULL); the cases stay as a guard.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, DiffKind, DiffRequest, Git};
use std::path::{Path, PathBuf};
use std::process::Command;

/// (case, section, the line without a value). The section is written as a new block at the end of the file.
const CASES: &[(&str, &str, &str)] = &[
    ("branch.rebase", "[branch \"main\"]", "rebase"),
    ("branch.remote", "[branch \"main\"]", "remote"),
    ("branch.merge", "[branch \"main\"]", "merge"),
    ("remote.url", "[remote \"origin\"]", "url"),
    ("remote.pushurl", "[remote \"origin\"]", "pushurl"),
    ("remote.fetch", "[remote \"origin\"]", "fetch"),
    ("remote.push", "[remote \"origin\"]", "push"),
    ("remote.tagopt", "[remote \"origin\"]", "tagOpt"),
    ("remote.proxy", "[remote \"origin\"]", "proxy"),
    ("remote.prune", "[remote \"origin\"]", "prune"),
    ("url.insteadof", "[url \"mirror-null://\"]", "insteadOf"),
    ("url.pushinsteadof", "[url \"mirror-null://\"]", "pushInsteadOf"),
    ("http.proxy", "[http]", "proxy"),
    ("diff.funcname", "[diff \"d\"]", "funcname"),
    ("diff.xfuncname", "[diff \"d\"]", "xfuncname"),
];

fn engine() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-null-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    Git::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn outcome<T>(name: &str, result: std::thread::Result<anyhow::Result<T>>) {
    match result {
        Ok(Ok(_)) => println!("RESULT {name} ok"),
        Ok(Err(error)) => println!("RESULT {name} error {}", format!("{error:#}").replace('\n', " | ")),
        Err(_) => println!("RESULT {name} panic"),
    }
}

/// The child for the libgit2 calls on the setting itself: walking it with a pattern, rewriting and deleting it, and the
/// call libgit2 makes when it adds a refspec to a remote.
#[test]
fn null_value_config_runner() {
    let (Some(repo), Some(key)) = (std::env::var_os("SGD_NULL_REPO"), std::env::var("SGD_NULL_KEY").ok()) else {
        return;
    };
    let repository = git2::Repository::open(PathBuf::from(repo)).unwrap();
    let mut config = repository.config().unwrap();
    let walked = (|| -> Result<usize, git2::Error> {
        let mut count = 0;
        let mut entries = config.multivar(&key, Some("^x"))?;
        while let Some(entry) = entries.next() {
            entry?;
            count += 1;
        }
        Ok(count)
    })();
    println!("RESULT multivar {}", if walked.is_ok() { "ok" } else { "error" });
    println!("RESULT set_multivar {}", if config.set_multivar(&key, "^x", "y").is_ok() { "ok" } else { "error" });
    println!("RESULT remove_multivar {}", if config.remove_multivar(&key, "^x").is_ok() { "ok" } else { "error" });
    let added = repository.remote_add_fetch("origin", "+refs/heads/feature:refs/remotes/origin/feature");
    println!("RESULT remote_add_fetch {}", if added.is_ok() { "ok" } else { "error" });
    println!("END");
}

/// The child: runs the five operations in the repository named by `SGD_NULL_REPO` and prints one line for each.
#[test]
fn null_value_case_runner() {
    let Some(repo) = std::env::var_os("SGD_NULL_REPO") else { return };
    let repo = PathBuf::from(repo);
    let git = engine();
    let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| git.open(&repo)));
    let location = match opened {
        Ok(Ok(location)) => {
            println!("RESULT open ok");
            Some(location)
        }
        other => {
            outcome("open", other);
            None
        }
    };
    if let Some(location) = location {
        let guarded = |f: &dyn Fn() -> anyhow::Result<()>| std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        outcome("list_remotes", guarded(&|| git.list_remotes(&location).map(|_| ())));
        outcome("fetch", guarded(&|| git.fetch(&location, &Cancel::new(), None)));
        outcome("push", guarded(&|| git.push(&location, "main", None, None)));
        let request = DiffRequest {
            directory: repo.clone(),
            path: "a.txt".into(),
            old_path: None,
            kind: DiffKind::Worktree,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        outcome("patch", guarded(&|| git.patch(&location, &request).map(|_| ())));
    }
    println!("END");
}

/// What the installed Git says to the same operation: Ok, or its error text.
fn oracle(directory: &Path, args: &[&str]) -> Result<(), String> {
    let output = Command::new(common::git_executable())
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run Git");
    if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).into_owned()) }
}

/// The name in Git's "missing value for 'name'".
fn missing_value_name(message: &str) -> Option<String> {
    let rest = message.split("missing value for '").nth(1)?;
    Some(rest.split('\'').next()?.to_string())
}

/// `[branch "main"]` and `rebase` are `branch.main.rebase` to libgit2 (the section and the name in lower case).
fn key_of(section: &str, line: &str) -> String {
    let inner = section.trim_matches(['[', ']']);
    let (name, subsection) = match inner.split_once(' ') {
        Some((name, sub)) => (name.to_ascii_lowercase(), Some(sub.trim_matches('"').to_string())),
        None => (inner.to_ascii_lowercase(), None),
    };
    match subsection {
        Some(sub) => format!("{name}.{sub}.{}", line.to_ascii_lowercase()),
        None => format!("{name}.{}", line.to_ascii_lowercase()),
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The state every case starts from, made once: a bare remote and a working repository that has something to fetch (a
/// branch another clone pushed), something to push, and something to compare. The remote is addressed with forward slashes
/// so that a copy of the folders can be pointed at its new place by a text replacement.
fn template(sandbox: &Sandbox) {
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let work = sandbox.init("work");
    sandbox.write(&work, ".gitattributes", "*.txt diff=d\n");
    sandbox.write(&work, "a.txt", "one\ntwo\nthree\n");
    sandbox.commit(&work, "first");
    run(&work, &["remote", "add", "origin", &text(&remote)]);
    run(&work, &["push", "--quiet", "origin", "main"]);
    run(&work, &["branch", "--set-upstream-to=origin/main", "main"]);
    let other = sandbox.path(&["other"]);
    run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    run(&other, &["config", "user.name", "Other"]);
    run(&other, &["config", "user.email", "other@example.com"]);
    run(&other, &["checkout", "--quiet", "-b", "feature"]);
    sandbox.write(&other, "b.txt", "b\n");
    sandbox.commit(&other, "feature");
    run(&other, &["push", "--quiet", "origin", "feature"]);
    sandbox.write(&work, "c.txt", "c\n");
    sandbox.commit(&work, "second");
    sandbox.write(&work, "a.txt", "one\nTWO\nthree\n");
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A copy of the template in `sandbox` with the setting without a value added; returns the working repository.
fn repository(template_root: &Path, sandbox: &Sandbox, section: &str, line: &str) -> PathBuf {
    copy_tree(template_root, &sandbox.root);
    let work = sandbox.path(&["work"]);
    let config = work.join(".git").join("config");
    let mut config_text = std::fs::read_to_string(&config).unwrap().replace(&text(template_root), &text(&sandbox.root));
    config_text.push_str(&format!("{section}\n\t{line}\n"));
    std::fs::write(&config, config_text).unwrap();
    work
}

#[test]
fn a_setting_without_a_value_never_ends_the_process_and_is_refused_where_git_refuses() {
    common::git_executable();
    let mut report = String::new();
    let mut failures = Vec::new();
    let base = Sandbox::new("null_values_template");
    template(&base);
    for (case, section, line) in CASES {
        let sandbox = Sandbox::new("null_values");
        let work = repository(&base.root, &sandbox, section, line);
        // what Git does
        let theirs_fetch = oracle(&work, &["fetch", "origin"]);
        let theirs_push = oracle(&work, &["push", "origin", "main"]);
        // the engine's run, from a fresh copy of the same state
        let child_sandbox = Sandbox::new("null_values_child");
        let work = repository(&base.root, &child_sandbox, section, line);
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["null_value_case_runner", "--exact", "--nocapture", "--test-threads=1"])
            .env("SGD_NULL_REPO", &work)
            .output()
            .expect("start the child");
        let config_sandbox = Sandbox::new("null_values_config");
        let config_work = repository(&base.root, &config_sandbox, section, line);
        let config_output = Command::new(std::env::current_exe().unwrap())
            .args(["null_value_config_runner", "--exact", "--nocapture", "--test-threads=1"])
            .env("SGD_NULL_REPO", &config_work)
            .env("SGD_NULL_KEY", key_of(section, line))
            .output()
            .expect("start the child");
        let config_stdout = String::from_utf8_lossy(&config_output.stdout).into_owned();
        report.push_str(&format!("== {case} (libgit2 on the setting)\n{config_stdout}"));
        if !config_output.status.success() || !config_stdout.lines().any(|l| l == "END") {
            failures.push(format!(
                "{case}: libgit2's own calls on the setting ended the process ({:?})",
                config_output.status
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let results: Vec<&str> = stdout.lines().filter(|l| l.starts_with("RESULT ") || *l == "END").collect();
        report.push_str(&format!("== {case}\n  git fetch: {theirs_fetch:?}\n  git push: {theirs_push:?}\n"));
        for line in &results {
            report.push_str(&format!("  {line}\n"));
        }
        if !output.status.success() || !results.contains(&"END") {
            failures.push(format!("{case}: the child ended abnormally ({:?})\n{stdout}", output.status));
            continue;
        }
        for line in &results {
            if line.ends_with(" panic") {
                failures.push(format!("{case}: {line}"));
            }
        }
        for (operation, theirs) in [("fetch", &theirs_fetch), ("push", &theirs_push)] {
            let ours = results.iter().find(|l| l.starts_with(&format!("RESULT {operation} "))).copied().unwrap_or("");
            match theirs.as_ref().err().and_then(|message| missing_value_name(message)) {
                Some(name) => {
                    if !ours.contains(" error ") || !ours.to_ascii_lowercase().contains(&name.to_ascii_lowercase()) {
                        failures.push(format!("{case}: Git refuses {operation} for '{name}', the engine said: {ours}"));
                    }
                }
                None if theirs.is_ok() => {
                    if ours.to_ascii_lowercase().contains("missing value") {
                        failures.push(format!("{case}: Git's {operation} goes on, the engine refused: {ours}"));
                    }
                }
                None => {}
            }
        }
    }
    println!("{report}");
    assert!(failures.is_empty(), "{}\n\n{report}", failures.join("\n"));
}
