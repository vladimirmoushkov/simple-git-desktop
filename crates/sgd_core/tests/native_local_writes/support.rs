//! The isolated environment, the oracle Git, fixtures and comparisons.
#![allow(dead_code)]

use sgd_core::{Git, RepositoryLocation};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const AUTHOR: (&str, &str) = ("Fixture Author", "author@example.com");
pub const COMMITTER: (&str, &str) = ("Fixture Committer", "committer@example.com");
pub const T0: i64 = 1_700_000_000;

pub struct Environment {
    pub root: PathBuf,
    pub home: PathBuf,
    pub global: PathBuf,
}

pub fn environment() -> &'static Environment {
    static ENV: OnceLock<Environment> = OnceLock::new();
    ENV.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("simplegit-w2-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let global = home.join("global.gitconfig");
        // (without this Git tidies the repository behind the test's back, long after its command has ended: it removed a
        // file from .git/worktrees between two looks)
        std::fs::write(&global, OWN_SETTINGS).unwrap();
        Environment { root, home, global }
    })
}

const OWN_SETTINGS: &str = "[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n";

/// Adds `more` to the settings that every test of the program reads (nothing: as at the start). The file is replaced as a whole:
/// written in place, it is empty for a moment, and another test's engine read "expected 34 bytes, read 0".
#[allow(dead_code)]
pub fn set_global(more: &str) {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (global, wanted) = (&environment().global, format!("{OWN_SETTINGS}{more}"));
    if std::fs::read_to_string(global).unwrap() == wanted {
        return;
    }
    let new = global.with_extension("new");
    std::fs::write(&new, wanted).unwrap();
    // (on Windows a reader can hold the file)
    for attempt in 0.. {
        match std::fs::rename(&new, global) {
            Ok(()) => return,
            Err(_) if attempt < 200 => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(error) => panic!("the tests' settings: {error}"),
        }
    }
}

/// Git and the engine clone submodules from folders.
#[allow(dead_code)]
pub fn allow_folders() {
    set_global("[protocol \"file\"]\n\tallow = always\n");
}

/// The variables of the engine under test (and of every oracle process): identical for all tests.
pub fn base_variables() -> Vec<(String, String)> {
    let e = environment();
    let home = e.home.display().to_string();
    vec![
        ("HOME".into(), home.clone()),
        ("USERPROFILE".into(), home.clone()),
        ("XDG_CONFIG_HOME".into(), e.home.join("xdg").display().to_string()),
        ("GIT_CONFIG_GLOBAL".into(), e.global.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
    ]
}

/// A built-in engine with the base variables plus `extra`.
pub fn native_with(extra: &[(&str, &str)]) -> Git {
    let mut variables = base_variables();
    variables.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    Git::native(variables)
}

pub fn native() -> Git {
    native_with(&[])
}

/// The deterministic identity and dates of a commit (author and committer, both at `time`).
pub fn dated(time: i64) -> Vec<(String, String)> {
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

pub fn native_dated(time: i64) -> Git {
    let vars = dated(time);
    let refs: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    native_with(&refs)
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

pub fn git_try_env(dir: &Path, env: &[(String, String)], args: &[&str]) -> Out {
    let mut command = super::common::command();
    command
        .current_dir(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().expect("start git");
    Out {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

pub fn git_try(dir: &Path, args: &[&str]) -> Out {
    git_try_env(dir, &[], args)
}

pub fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = git_try(dir, args);
    assert!(out.ok(), "git {} failed: {}", args.join(" "), out.text());
    out.stdout
}

/// As [`git_ok`] with the variables `env`, for a Git that is timed: on Windows with what the installer sets
/// (`common::as_installed`).
pub fn git_timed_ok(dir: &Path, env: &[(String, String)], args: &[&str]) -> String {
    let out = git_try_env(dir, &[env, super::common::as_installed::variables()].concat(), args);
    assert!(out.ok(), "git {} failed: {}", args.join(" "), out.text());
    out.stdout
}

pub fn git_dated_try(dir: &Path, time: i64, args: &[&str]) -> Out {
    git_try_env(dir, &dated(time), args)
}

pub fn git_dated_ok(dir: &Path, time: i64, args: &[&str]) -> String {
    let out = git_dated_try(dir, time, args);
    assert!(out.ok(), "git {} failed: {}", args.join(" "), out.text());
    out.stdout
}

/// A folder for one test, removed when dropped.
pub struct Sandbox {
    pub root: PathBuf,
}

impl Sandbox {
    pub fn new(name: &str) -> Sandbox {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = environment().root.join(format!("{name}-{}", COUNTER.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&root).unwrap();
        Sandbox { root }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // read-only pack files and the like: clear the attribute first
        fn clear(path: &Path) {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if let Ok(meta) = std::fs::symlink_metadata(&p) {
                        if meta.is_dir() {
                            clear(&p);
                        } else if !meta.is_symlink() {
                            // (of a link, the file that it leads to would be changed, wherever that is)
                            let mut permissions = meta.permissions();
                            #[allow(clippy::permissions_set_readonly_false)]
                            permissions.set_readonly(false);
                            let _ = std::fs::set_permissions(&p, permissions);
                        }
                    }
                }
            }
        }
        clear(&self.root);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

pub fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap_or_default()
}

pub fn git_dir(dir: &Path) -> PathBuf {
    dir.join(".git")
}

pub fn location(dir: &Path) -> RepositoryLocation {
    native().open(dir).expect("open the fixture")
}

/// Two checkouts built by the same recipe, one for Git (the oracle) and one for the code under test.
pub struct Pair {
    pub git: PathBuf,
    pub native: PathBuf,
}

impl Pair {
    /// `main` with two commits (`a.txt`, `b.txt`), `other` one commit ahead (`c.txt`), HEAD on `main`, identity
    /// configured in each repository.
    pub fn new(sb: &Sandbox) -> Pair {
        let pair = Pair::empty(sb);
        pair.both(|d| {
            write(d, "a.txt", "a\n");
            git_ok(d, &["add", "a.txt"]);
            git_dated_ok(d, T0, &["commit", "-q", "-m", "first"]);
            write(d, "b.txt", "b\n");
            git_ok(d, &["add", "b.txt"]);
            git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "second"]);
            git_ok(d, &["switch", "-q", "-c", "other"]);
            write(d, "c.txt", "c\n");
            git_ok(d, &["add", "c.txt"]);
            git_dated_ok(d, T0 + 120, &["commit", "-q", "-m", "third"]);
            git_ok(d, &["switch", "-q", "main"]);
        });
        pair
    }

    /// Two empty repositories with the identity configured and `main` unborn.
    pub fn empty(sb: &Sandbox) -> Pair {
        let pair = Pair { git: sb.path("git"), native: sb.path("native") };
        for d in [&pair.git, &pair.native] {
            std::fs::create_dir_all(d).unwrap();
            git_ok(d, &["init", "-q", "--initial-branch=main"]);
            git_ok(d, &["config", "user.name", COMMITTER.0]);
            git_ok(d, &["config", "user.email", COMMITTER.1]);
            git_ok(d, &["config", "core.autocrlf", "false"]);
        }
        pair
    }

    pub fn both<R>(&self, f: impl Fn(&Path) -> R) {
        let _ = f(&self.git);
        let _ = f(&self.native);
    }

    pub fn location(&self) -> RepositoryLocation {
        location(&self.native)
    }
}

/// Everything a write can change, in a form that can be compared between the oracle's repository and ours: HEAD, the
/// refs, the index (with Git's flag letters: assume-unchanged, skip-worktree), the status (which shows intent-to-add),
/// the repository's configuration file, every file of the working tree (name, size and a hash of the bytes) and the
/// reflogs.
pub fn snapshot(dir: &Path) -> String {
    // (not on Git's side of a pair: Git drops an entry whose name it refuses and leaves the node of its folder valid)
    if !dir.ends_with("git") {
        super::common::cache_tree::assert_right(dir);
    }
    let mut out = String::new();
    out.push_str(&format!("HEAD: {}\n", read(&git_dir(dir), "HEAD").trim()));
    out.push_str(&git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"]));
    out.push_str("-- index\n");
    out.push_str(&git_ok(dir, &["ls-files", "-s", "-v"]));
    out.push_str("-- status\n");
    out.push_str(&git_ok(dir, &["status", "--porcelain=v1", "--untracked-files=all"]));
    out.push_str("-- config\n");
    out.push_str(&read(&git_dir(dir), "config").replace("\r\n", "\n"));
    out.push_str("-- files\n");
    out.push_str(&worktree_files(dir));
    out.push_str("-- reflogs\n");
    for (name, lines) in reflogs(dir) {
        for line in lines {
            out.push_str(&format!("{name}: {line}\n"));
        }
    }
    out
}

/// The working tree's files outside `.git` (and outside the submodules' own `.git` folders): `path size hash`.
pub fn worktree_files(dir: &Path) -> String {
    fn walk(base: &Path, at: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name() == ".git" {
                continue;
            }
            if path.is_dir() {
                walk(base, &path, out);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let hash = bytes
                    .iter()
                    .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
                let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.push(format!("{name} {} {hash:016x}", bytes.len()));
            }
        }
    }
    let mut lines = Vec::new();
    walk(dir, dir, &mut lines);
    lines.sort();
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// Every reflog under `.git/logs` (and under `worktrees/*/logs`), lines without timestamp and zone.
pub fn reflogs(dir: &Path) -> std::collections::BTreeMap<String, Vec<String>> {
    fn walk(base: &Path, at: &Path, out: &mut std::collections::BTreeMap<String, Vec<String>>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(name, text.lines().map(normalize_reflog).collect());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    let base = git_dir(dir);
    walk(&base, &base.join("logs"), &mut out);
    if let Ok(entries) = std::fs::read_dir(base.join("worktrees")) {
        for entry in entries.flatten() {
            let root = entry.path();
            walk(&base, &root.join("logs"), &mut out);
        }
    }
    out
}

/// `<old> <new> <identity>\t<message>` (no timestamp, no zone).
pub fn normalize_reflog(line: &str) -> String {
    let (head, message) = line.split_once('\t').unwrap_or((line, ""));
    let end = head.rfind('>').map(|i| i + 1).unwrap_or(head.len());
    format!("{}\t{}", &head[..end], message)
}

pub fn head_id(dir: &Path) -> String {
    git_ok(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

pub fn branch_id(dir: &Path, name: &str) -> Option<String> {
    let out = git_try(dir, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]);
    out.ok().then(|| out.stdout.trim().to_string())
}

/// Every file under `.git` except objects, relative, sorted (residue checks).
pub fn git_files(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, at: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.push(path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let base = git_dir(dir);
    let mut out = Vec::new();
    walk(&base, &base, &mut out);
    out.retain(|n| !n.starts_with("objects/"));
    out.sort();
    out
}

pub fn lock_files(dir: &Path) -> Vec<String> {
    git_files(dir).into_iter().filter(|n| n.ends_with(".lock") || n.contains("index.sgd-")).collect()
}

/// What is staged, as Git lists it. Used where the index file's own bytes may legitimately change (Git also rewrites
/// the index to store its cache tree before it runs `pre-commit`).
pub fn staged(dir: &Path) -> String {
    git_ok(dir, &["ls-files", "-s"])
}

pub fn index_bytes(dir: &Path) -> Vec<u8> {
    std::fs::read(git_dir(dir).join("index")).unwrap_or_default()
}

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

/// The temporary folder is written as `%TEMP%`, and any account folder is masked.
pub fn scrub(text: &str) -> String {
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

/// Asserts the two snapshots are equal, with a readable difference.
pub fn assert_same(what: &str, pair: &Pair) {
    let (g, n) = (snapshot(&pair.git), snapshot(&pair.native));
    if g != n {
        let diff: Vec<String> =
            g.lines().zip(n.lines()).filter(|(a, b)| a != b).map(|(a, b)| format!("git: {a}\n  native: {b}")).collect();
        panic!("{what}: native result differs from Git's:\n{}\n--- git\n{g}\n--- native\n{n}", diff.join("\n"));
    }
}

/// Runs the native commit and the oracle's `git commit -m` with the same message and dates.
pub fn commit_pair(
    pair: &Pair,
    message: &str,
    time: i64,
) -> (Out, anyhow::Result<sgd_core::native_write::CommitOutcome>) {
    let oracle = git_dated_try(&pair.git, time, &["commit", "-q", "-m", message]);
    let git = native_dated(time);
    let location = pair.location();
    let request = sgd_core::native_write::CommitRequest { message: message.to_string(), default_identity: None };
    let result = sgd_core::native_write::commit(&git, &location, &request, &sgd_core::Cancel::new());
    (oracle, result)
}

/// Whether the Git under test runs the `reference-transaction` hook in its `preparing` state (Git 2.56, the newest and
/// CI's). That Git also names only the branch in `prepared` and `committed`, where older Git added a HEAD line. The
/// engine follows the newest Git, so a test that compares hook logs sees the whole log with it and [`hook_view`] with
/// an older one.
pub fn git_announces_preparing() -> bool {
    static NEWER: OnceLock<bool> = OnceLock::new();
    *NEWER.get_or_init(|| {
        let sb = Sandbox::new("hook_phases");
        let repo = sb.path("r");
        std::fs::create_dir_all(&repo).unwrap();
        git_ok(&repo, &["init", "-q"]);
        let hook = git_dir(&repo).join("hooks").join("reference-transaction");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\ncat >/dev/null\necho \"$1\" >> .git/phases\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let made = git_dated_try(&repo, T0, &["commit", "-q", "--allow-empty", "-m", "probe"]);
        assert!(made.ok(), "{}", made.text());
        read(&git_dir(&repo), "phases").lines().any(|phase| phase.trim() == "preparing")
    })
}

/// A hook log (blocks that start with `== `, `reference-transaction` ones followed by `stdin:` lines) as it compares
/// with the built-in engine's under any Git: with Git 2.56 as it is; with older Git without the `preparing` blocks
/// and the HEAD lines that only the older announcements had.
pub fn hook_view(log: &str) -> String {
    if git_announces_preparing() {
        return log.to_string();
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut in_preparing = false;
    for line in log.lines() {
        if line.starts_with("== ") {
            in_preparing = line.starts_with("== reference-transaction preparing");
        }
        let head_line = line.starts_with("stdin: ") && line.ends_with(" HEAD");
        if !in_preparing && !head_line {
            kept.push(line);
        }
    }
    let mut text = kept.join("\n");
    if log.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Merges and cherry-picks made by both, compared.
pub mod merges {
    use super::*;

    /// The state files a merge or a pick leaves, but for the times and what only one of the two engines keeps.
    pub fn state(dir: &Path) -> String {
        let mut out = snapshot(dir);
        for name in ["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "CHERRY_PICK_HEAD", "AUTO_MERGE", "ORIG_HEAD"] {
            let text = std::fs::read(git_dir(dir).join(name)).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
            out.push_str(&format!("-- {name}: {text:?}\n"));
        }
        out
    }

    /// Whether a refusal says to a person what is not done, why, that nothing was changed and what to do.
    pub fn plain_words(said: &str) -> Result<(), String> {
        let (what, rest) = said.split_once(" yet: ").ok_or(format!("no reason: {said}"))?;
        let (why, way_out) = rest.split_once(". Nothing was changed. ").ok_or(format!("no way out: {said}"))?;
        let own_words = ["criss-cross", "merge base", "not done here", "nothing was changed", " yet", "rename meets"];
        if !what.starts_with("Simple Git Desktop can't ")
            || why.is_empty()
            || own_words.iter().any(|word| rest.contains(word))
            || !way_out.ends_with('.')
            || way_out.ends_with("..")
        {
            return Err(format!("not in plain words: {said}"));
        }
        Ok(())
    }

    /// Merges (or picks) `side` in both copies. `Ok(true)`: refused by name, nothing changed; `Ok(false)`: as Git.
    pub fn act(pair: &Pair, pick: bool) -> Result<bool, String> {
        let before = state(&pair.native);
        let head = head_id(&pair.native);
        let side = git_ok(&pair.native, &["rev-parse", "side"]).trim().to_string();
        let args: &[&str] = if pick { &["cherry-pick", "side"] } else { &["merge", "--no-edit", "side"] };
        let by_git = git_dated_try(&pair.git, T0 + 9, args);
        let (engine, at, cancel) = (native_dated(T0 + 9), pair.location(), sgd_core::Cancel::new());
        let ours: anyhow::Result<String> = if pick {
            engine
                .cherry_pick(
                    &at,
                    &[side],
                    &sgd_core::CherryPickOptions { record_origin: false, ..Default::default() },
                    None,
                    &cancel,
                )
                .map(|result| format!("{result:?}"))
        } else {
            sgd_core::native_write::merge_branch(&engine, &at, "main", &head, "side", None, &cancel)
                .map(|()| String::new())
        };
        let (git, native) = (state(&pair.git), state(&pair.native));
        if let Err(error) = &ours
            && sgd_core::unsupported(error).is_some()
        {
            return if native == before {
                println!("refused: {error:#}");
                plain_words(&error.to_string()).map(|()| true)
            } else {
                Err(format!("refused ({error:#}) and changed\n{before}\nto\n{native}"))
            };
        }
        if git != native {
            return Err(format!("Git ({}):\n{git}\nwe ({ours:?}):\n{native}", by_git.text()));
        }
        // what a stopped merge says is Git's standard output, word for word
        if !pick && by_git.code == 1 {
            let said = ours.err().map(|error| format!("{error:#}")).unwrap_or_default();
            if said.trim() != by_git.stdout.trim() {
                return Err(format!("Git said:\n{}\nwe said:\n{said}", by_git.stdout));
            }
        }
        Ok(false)
    }
}
