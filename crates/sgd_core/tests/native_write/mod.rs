//! Shared fixtures and helpers of the native write prototype (see `native_write_safety.rs`).
#![allow(dead_code)]

mod helpers;
pub mod index_txn;
pub mod rawindex;
pub use helpers::*;

mod checkout;
mod commit_parity;
mod failures;
mod incremental_twins;
mod index_features;
mod index_ops;
mod locks;
mod owned_lock;
mod reflogs;
mod transactions;
mod worktrees;

use crate::common::{self, Sandbox};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Prints one evidence line and appends it to `NATIVE_WRITE_EVIDENCE` when that names a file.
pub fn evidence(topic: &str, text: impl std::fmt::Display) {
    let line = scrub(&format!("EVIDENCE|{topic}|{text}"));
    println!("{line}");
    if let Some(path) = std::env::var_os("NATIVE_WRITE_EVIDENCE")
        && let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Evidence never carries the user's name: the temporary folder is written as `%TEMP%`.
fn scrub(text: &str) -> String {
    let mut out = text.to_string();
    let mut folders = vec![std::env::temp_dir().display().to_string()];
    folders.extend(["TEMP", "TMP"].iter().filter_map(|v| std::env::var(v).ok()));
    for folder in folders {
        let folder = folder.trim_end_matches(['\\', '/']).to_string();
        if folder.is_empty() {
            continue;
        }
        out = out.replace(&folder, "%TEMP%").replace(&folder.replace('\\', "/"), "%TEMP%");
    }
    // Any remaining home folder (a long or short spelling of the temporary folder): mask the account name.
    for marker in ["Users/", "Users\\"] {
        let mut result = String::new();
        let mut rest = out.as_str();
        while let Some(at) = rest.find(marker) {
            let after = at + marker.len();
            result.push_str(&rest[..after]);
            let tail = &rest[after..];
            let end = tail.find(['/', '\\']).unwrap_or(tail.len());
            result.push_str("%USER%");
            rest = &tail[end..];
        }
        result.push_str(rest);
        out = result;
    }
    out
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    pub fn text(&self) -> String {
        format!("exit {}: {} {}", self.code, self.stdout.trim(), self.stderr.trim())
    }
}

/// Runs the oracle Git and returns its result without panicking on failure.
pub fn git_try(dir: &Path, args: &[&str]) -> Out {
    git_try_env(dir, &[], args)
}

/// The exit code of a Git that did not finish in [`GIT_TIMEOUT`]: it was killed by its process ID.
pub const TIMED_OUT: i32 = -9999;

/// How long one Git call of these tests may take. A call that waits for something that never comes (the built-in
/// fsmonitor daemon of a loaded machine, a lock nobody holds any more) is killed and fails the test with a message
/// instead of hanging it.
pub const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

pub fn git_try_env(dir: &Path, env: &[(&str, &str)], args: &[&str]) -> Out {
    let mut command = common::command();
    command
        .current_dir(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    for (name, value) in env {
        command.env(name, value);
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git");
    let (mut out_pipe, mut err_pipe) = (child.stdout.take().expect("stdout"), child.stderr.take().expect("stderr"));
    let read_out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out_pipe, &mut bytes);
        bytes
    });
    let read_err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = std::io::Read::read_to_end(&mut err_pipe, &mut bytes);
        bytes
    });
    let started = std::time::Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait().expect("wait for git") {
            Some(status) => break Some(status),
            None if started.elapsed() > GIT_TIMEOUT => {
                // by its own process ID, never by name
                let _ = child.kill();
                let _ = child.wait();
                timed_out = true;
                break None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    };
    let (stdout, mut stderr) = (read_out.join().unwrap_or_default(), read_err.join().unwrap_or_default());
    if timed_out {
        stderr.extend_from_slice(
            format!("\nTIMEOUT: git {} did not finish in {} s and was killed", args.join(" "), GIT_TIMEOUT.as_secs())
                .as_bytes(),
        );
    }
    Out {
        code: if timed_out { TIMED_OUT } else { status.and_then(|s| s.code()).unwrap_or(-1) },
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

/// Git with the default optional-lock behaviour (what a user's terminal does: `git status` may write the index).
pub fn git_try_default_locks(dir: &Path, args: &[&str]) -> Out {
    git_try_env(dir, &[("GIT_OPTIONAL_LOCKS", "1")], args)
}

pub fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = git_try(dir, args);
    assert!(out.ok(), "git {} failed: {}", args.join(" "), out.text());
    out.stdout
}

pub const AUTHOR: (&str, &str) = ("Fixture Author", "author@example.com");
pub const COMMITTER: (&str, &str) = ("Fixture Committer", "committer@example.com");
pub const T0: i64 = 1_700_000_000;

/// The environment that makes a Git commit deterministic (identity and both dates).
pub fn commit_env(time: i64) -> Vec<(String, String)> {
    let date = format!("{time} +0000");
    vec![
        ("GIT_AUTHOR_NAME".into(), AUTHOR.0.into()),
        ("GIT_AUTHOR_EMAIL".into(), AUTHOR.1.into()),
        ("GIT_AUTHOR_DATE".into(), date.clone()),
        ("GIT_COMMITTER_NAME".into(), COMMITTER.0.into()),
        ("GIT_COMMITTER_EMAIL".into(), COMMITTER.1.into()),
        ("GIT_COMMITTER_DATE".into(), date),
    ]
}

pub fn git_dated(dir: &Path, time: i64, args: &[&str]) -> Out {
    let env = commit_env(time);
    let borrowed: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    git_try_env(dir, &borrowed, args)
}

pub fn git_dated_ok(dir: &Path, time: i64, args: &[&str]) -> String {
    let out = git_dated(dir, time, args);
    assert!(out.ok(), "git {} failed: {}", args.join(" "), out.text());
    out.stdout
}

pub fn write(dir: &Path, relative: &str, content: &str) {
    let full = dir.join(relative);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

pub fn read(dir: &Path, relative: &str) -> Vec<u8> {
    std::fs::read(dir.join(relative)).unwrap_or_default()
}

/// The deterministic fixture: three commits, branches `main` (c1, c2) and `other` (c1, c3), HEAD on `main`, a clean
/// working tree. Identical ids in every repository built from it.
///
/// c1: a.txt d.txt dir/b.txt dir/sub/c.txt run.sh keep.txt. c2 (main): edits a.txt, adds e.txt. c3 (other): edits
/// a.txt differently, adds x.txt.
pub fn recipe(sandbox: &Sandbox, name: &str) -> PathBuf {
    let dir = sandbox.init(name);
    git_ok(&dir, &["config", "user.name", "Fixture Committer"]);
    git_ok(&dir, &["config", "user.email", "committer@example.com"]);
    git_ok(&dir, &["config", "core.fileMode", "false"]);
    git_ok(&dir, &["config", "core.symlinks", "false"]);
    write(&dir, "a.txt", "alpha\n");
    write(&dir, "d.txt", "delta\n");
    write(&dir, "dir/b.txt", "bravo\n");
    write(&dir, "dir/sub/c.txt", "charlie\n");
    write(&dir, "run.sh", "#!/bin/sh\necho hi\n");
    write(&dir, "keep.txt", "keep\n");
    git_dated_ok(&dir, T0, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    git_dated_ok(&dir, T0 + 100, &["checkout", "-q", "-b", "other"]);
    write(&dir, "a.txt", "alpha\nother edit\n");
    write(&dir, "x.txt", "xray\n");
    git_dated_ok(&dir, T0 + 100, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 100, &["commit", "-q", "-m", "other second"]);
    git_dated_ok(&dir, T0 + 200, &["checkout", "-q", "main"]);
    write(&dir, "a.txt", "alpha\nmain edit\n");
    write(&dir, "e.txt", "echo\n");
    git_dated_ok(&dir, T0 + 200, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 200, &["commit", "-q", "-m", "main second"]);
    dir
}

/// Two repositories from the same recipe: `git` gets the Git operation, `native` the libgit2 one.
pub struct Pair {
    pub git: PathBuf,
    pub native: PathBuf,
}

impl Pair {
    pub fn new(sandbox: &Sandbox) -> Pair {
        let git = recipe(sandbox, "git-side");
        let native = recipe(sandbox, "native-side");
        let a = git_ok(&git, &["rev-parse", "HEAD", "other"]);
        let b = git_ok(&native, &["rev-parse", "HEAD", "other"]);
        assert_eq!(a, b, "the recipe must be deterministic");
        Pair { git, native }
    }

    pub fn both(&self, mut f: impl FnMut(&Path)) {
        f(&self.git);
        f(&self.native);
    }
}

/// `git status --porcelain=v1 -uall` (no optional locks: it never writes).
pub fn status(dir: &Path) -> String {
    git_ok(dir, &["status", "--porcelain=v1", "-uall"])
}

pub fn head_id(dir: &Path) -> String {
    git_ok(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

pub fn ref_id(dir: &Path, name: &str) -> Option<String> {
    let out = git_try(dir, &["rev-parse", "--verify", "--quiet", name]);
    out.ok().then(|| out.stdout.trim().to_string())
}

/// `git ls-files --stage` as lines (mode, id, stage, path).
pub fn ls_stage(dir: &Path) -> Vec<String> {
    git_ok(dir, &["ls-files", "--stage"]).lines().map(|l| l.to_string()).collect()
}

/// Checks Git accepts the repository: status, ls-files and a strict fsck all succeed. Returns fsck's output.
pub fn git_accepts(dir: &Path) -> String {
    common::cache_tree::assert_right(dir);
    let status = git_try(dir, &["status", "--porcelain=v1"]);
    assert!(status.ok(), "git status refused the repository: {}", status.text());
    let ls = git_try(dir, &["ls-files", "--stage"]);
    assert!(ls.ok(), "git ls-files refused the repository: {}", ls.text());
    let fsck = git_try(dir, &["fsck", "--strict", "--no-progress"]);
    assert!(fsck.ok(), "git fsck failed: {}", fsck.text());
    format!("{}{}", fsck.stdout.trim(), fsck.stderr.trim())
}

/// The tree id Git would write for the index, computed without trusting the cache-tree: the stage output is loaded
/// into a scratch index file and written out.
pub fn truth_tree(dir: &Path) -> String {
    let scratch = dir.join(".git").join("scratch-index");
    let listing = git_ok(dir, &["ls-files", "--stage"]);
    let _ = std::fs::remove_file(&scratch);
    let env = [("GIT_INDEX_FILE", scratch.to_str().unwrap())];
    let mut child = {
        let mut command = common::command();
        command.current_dir(dir).args(["update-index", "--index-info"]).env("GIT_INDEX_FILE", env[0].1);
        command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command.spawn().unwrap()
    };
    child.stdin.take().unwrap().write_all(listing.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    let tree = git_try_env(dir, &env, &["write-tree"]);
    assert!(tree.ok(), "scratch write-tree: {}", tree.text());
    let _ = std::fs::remove_file(&scratch);
    tree.stdout.trim().to_string()
}

/// The tree id the repository's own index yields (`git write-tree` uses the cache-tree where it is valid).
pub fn index_tree(dir: &Path) -> String {
    git_ok(dir, &["write-tree"]).trim().to_string()
}

pub fn git_dir(dir: &Path) -> PathBuf {
    dir.join(".git")
}

/// `git2` errors in one line: class, code, message.
pub fn describe(error: &git2::Error) -> String {
    format!("{:?}/{:?}: {}", error.class(), error.code(), error.message())
}
