//! The oracle, the pair of checkouts and what is compared.
#![allow(dead_code)]

use crate::git_does::{Plain, Writes as _};
use crate::rawindex::RawIndex;
use crate::support::*;
use sgd_core::{Cancel, Change, Git, RepositoryLocation};
use std::path::Path;

/// What a person types, with the same private environment as the engine under test.
pub fn oracle() -> Plain {
    Plain::with(base_variables())
}

/// The engine follows the newest Git's words (2.56: `git config set advice.…` in the hint, and an `unable to index file`
/// line after a repository without a commit). Against an older Git, which words those differently, the engine's message
/// is put into the older words before the two are compared; against the newest it is compared as it is.
fn in_the_words_of(git: &Outcome, native: Outcome) -> Outcome {
    let (Outcome::Git { message: older, .. }, Outcome::Git { code, message }) = (git, &native) else {
        return native;
    };
    let mut message = message.clone();
    if older.contains("git config advice.") {
        message = message.replace("git config set advice.", "git config advice.");
    }
    if !older.contains("unable to index file") {
        message =
            message.lines().filter(|l| !l.starts_with("error: unable to index file")).collect::<Vec<_>>().join("\n");
    }
    Outcome::Git { code: *code, message }
}

/// What a call did, in terms that Git and the engine can be compared by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// Git's own error: its exit code and its words.
    Git {
        code: i32,
        message: String,
    },
    /// The engine does not do this one: what it says.
    Unsupported(String),
    Other(String),
}

/// A line of Git's stderr that only warns: the line-end warnings of `core.safecrlf=warn`, the one about a `!` in a
/// `.gitattributes` line (with its second line) and the like. They change nothing that is staged.
fn is_git_warning(line: &str) -> bool {
    line.starts_with("warning: ") || line.starts_with("Use '\\!' for literal leading exclamation")
}

pub fn outcome(result: anyhow::Result<()>) -> Outcome {
    match result {
        Ok(()) => Outcome::Done,
        Err(error) => {
            if let Some(git) = error.downcast_ref::<sgd_core::GitError>() {
                // `core.safecrlf=warn` (Git's default) makes Git print "warning: in the working copy of ..." on stderr
                // for each file whose line ends it would change; the engine does not print them (nothing stages
                // differently), so they are left out of the comparison.
                let message = git.message.trim().replace("\r\n", "\n");
                let message: Vec<&str> = message.lines().filter(|line| !is_git_warning(line)).collect();
                Outcome::Git { code: git.exit_code, message: message.join("\n") }
            } else if let Some(unsupported) = sgd_core::unsupported(&error) {
                Outcome::Unsupported(unsupported.to_string())
            } else {
                Outcome::Other(format!("{error:#}"))
            }
        }
    }
}

/// A change record for a path the status does not list (a missing path, a folder).
pub fn plain(path: &str) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: 'M',
        is_untracked: false,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

pub struct Rig {
    pub sb: Sandbox,
    pub pair: Pair,
    pub oracle: Plain,
    pub native: Git,
}

impl Rig {
    /// `main` with `a.txt` and `b.txt` committed, as `Pair::new` makes it.
    pub fn based(name: &str) -> Rig {
        let sb = Sandbox::new(name);
        let pair = Pair::new(&sb);
        Rig { sb, pair, oracle: oracle(), native: native() }
    }

    /// Two repositories whose branch is unborn.
    pub fn empty(name: &str) -> Rig {
        let sb = Sandbox::new(name);
        let pair = Pair::empty(&sb);
        Rig { sb, pair, oracle: oracle(), native: native() }
    }

    pub fn both(&self, f: impl Fn(&Path)) {
        self.pair.both(f);
    }

    pub fn config(&self, key: &str, value: &str) {
        self.both(|d| {
            git_ok(d, &["config", key, value]);
        });
    }

    /// Commits everything in both copies at one fixed time (the commit ids are then equal).
    pub fn commit_all(&self, message: &str, time: i64) {
        self.both(|d| {
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, time, &["commit", "-q", "--allow-empty", "-m", message]);
        });
    }

    pub fn location_of(&self, dir: &Path) -> RepositoryLocation {
        location(dir)
    }

    /// The change records of the oracle's copy, narrowed to `paths` (a path the status does not list gets a plain
    /// record).
    pub fn changes(&self, paths: &[&str]) -> Vec<Change> {
        let status = self.oracle.rows(&location(&self.pair.git)).expect("read the status");
        paths
            .iter()
            .map(|path| status.iter().find(|c| c.path == *path).cloned().unwrap_or_else(|| plain(path)))
            .collect()
    }

    pub fn run_stage(&self, files: &[Change]) -> (Outcome, Outcome) {
        let git = outcome(self.oracle.stage(&location(&self.pair.git), files));
        let native = outcome(self.native.stage_cancellable(&location(&self.pair.native), files, &Cancel::new()));
        let native = in_the_words_of(&git, native);
        (git, native)
    }

    pub fn run_unstage(&self, files: &[Change]) -> (Outcome, Outcome) {
        let git = outcome(self.oracle.unstage(&location(&self.pair.git), files));
        let native = outcome(self.native.unstage_cancellable(&location(&self.pair.native), files, &Cancel::new()));
        let native = in_the_words_of(&git, native);
        (git, native)
    }

    /// Stages `paths` with Git and with the engine and asserts they did and left the same. Returns the common outcome.
    pub fn stage(&self, what: &str, paths: &[&str]) -> Outcome {
        let files = self.changes(paths);
        let before = worktree_files(&self.pair.native);
        let (git, native) = self.run_stage(&files);
        self.finish(what, git, native, &before)
    }

    pub fn unstage(&self, what: &str, paths: &[&str]) -> Outcome {
        let files = self.changes(paths);
        let before = worktree_files(&self.pair.native);
        let (git, native) = self.run_unstage(&files);
        self.finish(what, git, native, &before)
    }

    fn finish(&self, what: &str, git: Outcome, native: Outcome, before: &str) -> Outcome {
        assert_eq!(git, native, "{what}: Git and the engine ended differently");
        assert_eq!(before, worktree_files(&self.pair.native), "{what}: a working file changed");
        assert_same_state(&self.pair, what);
        git
    }

    /// For a case the engine refuses on purpose while Git does it: the engine's refusal contains `reason`, names
    /// nothing it did not do, and leaves the repository exactly as it was.
    pub fn refused(&self, what: &str, stage: bool, paths: &[&str], reason: &str) {
        let files = self.changes(paths);
        let before = state(&self.pair.native);
        let result = if stage {
            self.native.stage_cancellable(&location(&self.pair.native), &files, &Cancel::new())
        } else {
            self.native.unstage_cancellable(&location(&self.pair.native), &files, &Cancel::new())
        };
        match outcome(result) {
            Outcome::Unsupported(text) => assert!(text.contains(reason), "{what}: {text}"),
            other => panic!("{what}: expected a refusal naming {reason:?}, got {other:?}"),
        }
        assert_eq!(before, state(&self.pair.native), "{what}: a refusal changed the repository");
        assert!(!git_dir(&self.pair.native).join("index.lock").exists(), "{what}: a lock was left behind");
    }
}

pub fn normalized_debug(dir: &Path) -> String {
    // `ls-files --debug`: stat data differ between two checkouts; whether they are set does not.
    let mut out = String::new();
    for line in git_ok(dir, &["ls-files", "--debug", "-s"]).lines() {
        let trimmed = line.trim_start();
        if !line.starts_with(' ') {
            out.push_str(line);
        } else if let Some(rest) = trimmed.strip_prefix("ctime: ").or_else(|| trimmed.strip_prefix("mtime: ")) {
            out.push_str(&format!("  time: {}", if rest == "0:0" { "zero" } else { "set" }));
        } else if trimmed.starts_with("dev:") || trimmed.starts_with("uid:") {
            continue;
        } else if let Some(rest) = trimmed.strip_prefix("size: ") {
            // Both Git and libgit2 write size 0 for an entry that is racily clean (the file's time is not before
            // the index's), so whether the size is the file's depends on timing; only the flags are compared.
            out.push_str(&format!(
                "  size: *{}",
                rest.split_once('\t').map_or(String::new(), |(_, flags)| format!("\t{flags}"))
            ));
        } else {
            out.push_str(&format!("  {trimmed}"));
        }
        out.push('\n');
    }
    out
}

/// Everything compared between the two copies: the snapshot of the write tests plus the index in detail.
pub fn state(dir: &Path) -> String {
    let mut out = snapshot(dir);
    out.push_str("-- debug\n");
    out.push_str(&normalized_debug(dir));
    out.push_str("-- resolve-undo\n");
    out.push_str(&git_ok(dir, &["ls-files", "--resolve-undo"]));
    out.push_str("-- objects\n");
    let mut objects: Vec<String> =
        git_ok(dir, &["cat-file", "--batch-all-objects", "--batch-check"]).lines().map(String::from).collect();
    objects.sort();
    out.push_str(&objects.join("\n"));
    out.push('\n');
    out
}

/// Rewrites the index without stat data (`update-index --index-info`), so that `status` compares contents: whether
/// an entry is racily clean (its size smudged to 0) depends on timing and would make `status` differ between two
/// copies that hold the same index.
fn forget_stat(dir: &Path) {
    use std::io::Write;
    use std::process::Stdio;
    let listing = git_ok(dir, &["ls-files", "-s", "-z"]);
    let mut command = crate::common::command();
    command.current_dir(dir).args(["update-index", "-z", "--index-info"]).env("LC_ALL", "C");
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git");
    child.stdin.take().unwrap().write_all(listing.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "update-index --index-info: {}", String::from_utf8_lossy(&output.stderr));
}

/// The part of `state` that a staging can change, with fewer Git processes (the generated rounds use it).
pub fn light_state(dir: &Path) -> String {
    forget_stat(dir);
    let mut out = String::new();
    out.push_str(&normalized_debug(dir));
    out.push_str("-- status\n");
    out.push_str(&git_ok(dir, &["status", "--porcelain=v1", "--untracked-files=all"]));
    out.push_str("-- resolve-undo\n");
    out.push_str(&git_ok(dir, &["ls-files", "--resolve-undo"]));
    out.push_str("-- objects\n");
    let mut objects: Vec<String> =
        git_ok(dir, &["cat-file", "--batch-all-objects", "--batch-check"]).lines().map(String::from).collect();
    objects.sort();
    out.push_str(&objects.join("\n"));
    out.push_str("\n-- files\n");
    out.push_str(&worktree_files(dir));
    out
}

pub fn assert_same_state(pair: &Pair, what: &str) {
    check_state(pair, what, false);
}

pub fn assert_same_light(pair: &Pair, what: &str) {
    check_state(pair, what, true);
}

fn check_state(pair: &Pair, what: &str, light: bool) {
    let (git, native) = if light {
        (light_state(&pair.git), light_state(&pair.native))
    } else {
        (state(&pair.git), state(&pair.native))
    };
    if git != native {
        let diff: Vec<String> = git
            .lines()
            .zip(native.lines())
            .filter(|(a, b)| a != b)
            .map(|(a, b)| format!("git: {a}\n  native: {b}"))
            .collect();
        panic!("{what}: the repositories differ:\n{}\n--- git\n{git}\n--- native\n{native}", diff.join("\n"));
    }
    let git_raw = RawIndex::read(&git_dir(&pair.git).join("index")).ok();
    let native_raw = RawIndex::read(&git_dir(&pair.native).join("index")).expect("a readable index");
    if let Some(git_raw) = &git_raw {
        assert_eq!(git_raw.logical(), native_raw.logical(), "{what}: logical entries differ");
        assert_eq!(git_raw.has_extension("REUC"), native_raw.has_extension("REUC"), "{what}: resolve-undo differs");
    }
    assert_eq!(native_raw.checksum, crate::rawindex::Checksum::Valid, "{what}: the checksum is wrong");
    // (without Git's warnings, which it repeats whenever it reads the patterns of a sparse checkout)
    let tree = |dir: &Path| {
        let out = git_try(dir, &["write-tree"]);
        let errors: Vec<String> =
            out.stderr.lines().filter(|line| !line.starts_with("warning: ")).map(String::from).collect();
        (out.code, out.stdout, errors)
    };
    assert_eq!(tree(&pair.git), tree(&pair.native), "{what}: the trees differ");
    assert!(!git_dir(&pair.native).join("index.lock").exists(), "{what}: a lock was left behind");
    assert!(lock_files(&pair.native).is_empty(), "{what}: a lock file was left behind");
    assert!(
        std::fs::read_dir(git_dir(&pair.native))
            .unwrap()
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().starts_with("index.sgd-")),
        "{what}: the private index copy was left behind"
    );
    if light {
        return;
    }
    evidence(
        "staging",
        format!(
            "{what}: same index, objects, status and files; extensions git={:?} native={:?}",
            git_raw.map(|r| r.extensions),
            native_raw.extensions
        ),
    );
}
