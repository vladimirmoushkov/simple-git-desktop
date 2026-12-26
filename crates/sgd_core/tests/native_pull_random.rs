//! A random comparison of the fast-forward of `pull_with_progress` with `git pull --progress --ff-only --no-rebase`.
//!
//! For every seed a repository is made with files of every shape that decides a conversion (see `native_clone_random`)
//! and `.gitattributes` files at two levels, under one of eight `core.autocrlf` / `core.eol` settings, and cloned. The
//! server then gets one more commit: files changed, removed, added, made executable or not, a folder that becomes a file's
//! place, a link, a submodule pointer added or moved, and sometimes new attribute rules. The clone is copied twice (the
//! copies keep the modification times), the same local state is made in both (nothing, a dirty file the pull changes or
//! removes, a dirty file it does not touch, an untracked file in its way, a staged change, a file deleted from the
//! working folder, ignored files), the installed Git pulls in one and the engine in the other, and
//!
//! - both succeed or both refuse (the engine may also decline by name, for what it does not do; those are counted, and the
//!   repository must be as it was);
//! - on success every working file, folder and byte, `ls-files --stage`, `status --porcelain`, HEAD, the references,
//!   `ORIG_HEAD`, the three reflogs (without their times) and the hooks that ran (`reference-transaction`,
//!   `post-index-change`, `post-merge`, their arguments and what they were told) are the same, and no lock or owner file
//!   is left;
//! - on a refusal that Git makes as well, the words are Git's, and the repository is exactly as it was before the pull
//!   (apart from the fetch and `ORIG_HEAD`, which Git leaves behind when it refuses and the engine leaves the same).
//!
//! `SGD_RANDOM_SEEDS` (default 9) is the last seed, `SGD_RANDOM_FIRST` (default 1) the first; three local states each. A violation is printed with its seed.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 2] = [("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_LFS_SKIP_SMUDGE", "1")];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, count: usize) -> usize {
        (self.next() % count as u64) as usize
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// The engine with the places of Git for Windows (the hooks need its `sh`) and no system configuration file.
fn native() -> Git {
    common::git_executable();
    let mut variables = vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())];
    for name in ["ProgramFiles", "LOCALAPPDATA"] {
        if let Ok(value) = std::env::var(name) {
            variables.push((name.to_string(), value));
        }
    }
    common::native(variables)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn lines(rng: &mut Rng, ending: &str) -> Vec<u8> {
    let count = 1 + rng.below(5);
    let mut out = String::new();
    for number in 0..count {
        out.push_str(&format!("line {number} {}", "w".repeat(rng.below(30))));
        if number + 1 < count || rng.chance(70) {
            out.push_str(ending);
        }
    }
    out.into_bytes()
}

fn content(rng: &mut Rng, name: &str) -> Vec<u8> {
    if name.ends_with(".enc") {
        let mut out = vec![0xFF, 0xFE];
        for unit in "enc line\r\nsecond\r\n".encode_utf16() {
            out.extend(unit.to_le_bytes());
        }
        return out;
    }
    let mut bytes = match rng.below(11) {
        0 => Vec::new(),
        1 | 2 => lines(rng, "\n"),
        3 | 4 => lines(rng, "\r\n"),
        5 => {
            let mut out = lines(rng, "\n");
            out.extend(lines(rng, "\r\n"));
            out
        }
        6 => {
            let mut out = lines(rng, "\n");
            out.extend(b"old mac\rline\r");
            out
        }
        7 => {
            let mut out = lines(rng, "\n");
            let at = rng.below(out.len().max(1));
            out.insert(at, 0);
            out
        }
        8 => b"$Id$\r\nkeyword $Id: stale $ here\n".to_vec(),
        9 => {
            let mut out = vec![0xEF, 0xBB, 0xBF];
            out.extend(lines(rng, "\r\n"));
            out
        }
        _ => b"\n".to_vec(),
    };
    if rng.chance(6) {
        bytes.extend(b"$Id$");
    }
    bytes
}

const RULES: [&str; 17] = [
    "*.txt text",
    "*.txt text eol=crlf",
    "*.txt text eol=lf",
    "*.dat text=auto",
    "*.dat text=auto eol=crlf",
    "* text=auto",
    "* text=auto eol=lf",
    "*.bin -text",
    "*.bin binary",
    "*.crlf eol=crlf",
    "*.lf eol=lf",
    "*.md text=auto eol=lf",
    "*.sh text eol=lf",
    "*.txt -text",
    "*.dat !text",
    "*.md ident",
    "*.dat ident",
];

const EXTENSIONS: [&str; 8] = ["txt", "dat", "bin", "crlf", "lf", "enc", "md", "sh"];
const FOLDERS: [&str; 3] = ["", "sub/", "sub/deep/"];

const SETTINGS: [(&str, &str); 8] = [
    ("none", ""),
    ("autocrlf=true", "[core]\n\tautocrlf = true\n"),
    ("autocrlf=input", "[core]\n\tautocrlf = input\n"),
    ("autocrlf=false", "[core]\n\tautocrlf = false\n"),
    ("eol=crlf", "[core]\n\teol = crlf\n"),
    ("eol=lf", "[core]\n\teol = lf\n"),
    ("autocrlf=true eol=lf", "[core]\n\tautocrlf = true\n\teol = lf\n"),
    ("autocrlf=input eol=crlf", "[core]\n\tautocrlf = input\n\teol = crlf\n"),
];

fn set_global(original: &str, extra: &str) {
    let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
    std::fs::write(home.join(".gitconfig"), format!("{original}{extra}")).unwrap();
}

/// A file stored as it is (no conversion), with the mode: the server's index is made directly.
fn store(server: &Path, path: &str, bytes: &[u8], mode: &str) {
    let full = server.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(&full, bytes).unwrap();
    let id = run(server, &["hash-object", "-w", "--no-filters", "--", path]);
    run(server, &["update-index", "--add", "--cacheinfo", &format!("{mode},{},{path}", id.trim())]);
}

fn store_link(server: &Path, path: &str, target: &str) {
    let full = server.join("link-object.tmp");
    std::fs::write(&full, target).unwrap();
    let id = run(server, &["hash-object", "-w", "--no-filters", "--", "link-object.tmp"]);
    std::fs::remove_file(&full).unwrap();
    run(server, &["update-index", "--add", "--cacheinfo", &format!("120000,{},{path}", id.trim())]);
}

fn store_gitlink(server: &Path, path: &str, id: &str) {
    run(server, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},{path}")]);
}

fn remove(server: &Path, path: &str) {
    run(server, &["update-index", "--force-remove", "--", path]);
    let _ = std::fs::remove_file(server.join(path));
}

fn commit_index(server: &Path, message: &str) {
    run(server, &["commit", "--quiet", "--allow-empty", "-m", message]);
}

struct Case {
    server: PathBuf,
    rng: Rng,
    names: Vec<String>,
    /// What the commit the pull brings did, by kind (known after `advance`).
    modified: Vec<String>,
    removed: Vec<String>,
    added: Vec<String>,
    untouched: Vec<String>,
}

fn make(sandbox: &Sandbox, seed: u64) -> Case {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let server = sandbox.init(&format!("server{seed}"));
    let mut names: Vec<String> = Vec::new();
    for number in 0..(16 + rng.below(10)) {
        let extension = EXTENSIONS[rng.below(EXTENSIONS.len())];
        let folder = FOLDERS[rng.below(FOLDERS.len())];
        let path = format!("{folder}f{number}.{extension}");
        let bytes = content(&mut rng, &path);
        let mode = if extension == "sh" && rng.chance(50) { "100755" } else { "100644" };
        store(&server, &path, &bytes, mode);
        names.push(path);
    }
    if rng.chance(15) {
        store_gitlink(&server, "mod0", "1111111111111111111111111111111111111111");
    }
    commit_index(&server, "one");
    // the attribute rules, in a commit of their own: the files above stay as they were stored
    for (file, count) in [(".gitattributes", 2 + rng.below(4)), ("sub/.gitattributes", rng.below(3))] {
        if count == 0 {
            continue;
        }
        let mut body = String::new();
        for _ in 0..count {
            body.push_str(RULES[rng.below(RULES.len())]);
            body.push('\n');
        }
        store(&server, file, body.as_bytes(), "100644");
    }
    commit_index(&server, "attributes");
    Case { server, rng, names, modified: Vec::new(), removed: Vec::new(), added: Vec::new(), untouched: Vec::new() }
}

/// The commit the pull will bring, made after every clone was.
fn advance(case: &mut Case) {
    let server = case.server.clone();
    let server = &server;
    let rng = &mut case.rng;
    let names = case.names.clone();
    let mut modified = Vec::new();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut untouched = Vec::new();
    for path in &names {
        let roll = rng.below(100);
        if roll < 30 {
            let bytes = content(rng, path);
            store(server, path, &bytes, "100644");
            modified.push(path.clone());
        } else if roll < 40 {
            remove(server, path);
            removed.push(path.clone());
        } else if roll < 48 {
            let bytes = std::fs::read(server.join(path)).unwrap();
            store(server, path, &bytes, "100755");
            modified.push(path.clone());
        } else {
            untouched.push(path.clone());
        }
    }
    for number in 0..(2 + rng.below(4)) {
        let extension = EXTENSIONS[rng.below(EXTENSIONS.len())];
        let folder = ["", "sub/", "newdir/", "newdir/deeper/"][rng.below(4)];
        let path = format!("{folder}n{number}.{extension}");
        let bytes = content(rng, &path);
        store(server, &path, &bytes, "100644");
        added.push(path);
    }
    if rng.chance(25) {
        let bytes = format!("{}\n", RULES[rng.below(RULES.len())]);
        store(server, ".gitattributes", bytes.as_bytes(), "100644");
        modified.push(".gitattributes".to_string());
    }
    if rng.chance(15) {
        store_link(server, "link0", "f0.txt");
        added.push("link0".to_string());
    }
    if rng.chance(15) {
        let head = run(server, &["rev-parse", "HEAD"]);
        store_gitlink(server, "mod1", head.trim());
        added.push("mod1".to_string());
    }
    if (names.iter().any(|name| name == "mod0")
        || run(server, &["ls-files", "--stage", "--", "mod0"]).contains("160000"))
        && rng.chance(60)
    {
        let head = run(server, &["rev-parse", "HEAD"]);
        store_gitlink(server, "mod0", head.trim());
        modified.push("mod0".to_string());
    }
    if rng.chance(8) && !untouched.is_empty() {
        // a file's place becomes a folder
        let path = untouched.remove(rng.below(untouched.len()));
        remove(server, &path);
        store(server, &format!("{path}/inner.txt"), b"inner\n", "100644");
        removed.push(path);
    }
    commit_index(server, "two");
    removed.sort();
    case.modified = modified;
    case.removed = removed;
    case.added = added;
    case.untouched = untouched;
}

const STATES: [&str; 9] = [
    "clean",
    "a dirty file the pull changes",
    "a dirty file the pull does not touch",
    "an untracked file in the way",
    "untracked and ignored files elsewhere",
    "a staged change to a file the pull changes",
    "a staged change to a file the pull does not touch",
    "a file the pull changes, deleted from the working folder",
    "a dirty file the pull removes",
];

/// The local states Git pulls through, and those it refuses (when the server's commit touches the file).
const SAFE: [usize; 5] = [0, 4, 2, 6, 7];
const REFUSING: [usize; 4] = [1, 3, 5, 8];

fn regular(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|p| !p.starts_with("mod") && !p.starts_with("link") && !p.ends_with(".gitattributes"))
        .cloned()
        .collect()
}

fn local_state(clone: &Path, state: usize, case: &Case) {
    let modified = regular(&case.modified);
    let removed = regular(&case.removed);
    let added = regular(&case.added);
    let untouched = regular(&case.untouched);
    let dirty = |path: &str| std::fs::write(clone.join(path), b"local work\n").unwrap();
    match state {
        1 => {
            if let Some(path) = modified.first() {
                dirty(path);
            }
        }
        2 => {
            if let Some(path) = untouched.first() {
                dirty(path);
            }
        }
        3 => {
            if let Some(path) = added.first() {
                std::fs::create_dir_all(clone.join(path).parent().unwrap()).unwrap();
                dirty(path);
            }
        }
        4 => {
            std::fs::write(clone.join(".git/info/exclude"), "*.ign\n").unwrap();
            std::fs::write(clone.join("x.ign"), b"ignored\n").unwrap();
            std::fs::write(clone.join("u.txt"), b"untracked\n").unwrap();
        }
        5 => {
            if let Some(path) = modified.first() {
                dirty(path);
                run(clone, &["add", "--", path]);
            }
        }
        6 => {
            if let Some(path) = untouched.first() {
                dirty(path);
                run(clone, &["add", "--", path]);
            }
        }
        7 => {
            if let Some(path) = modified.first() {
                std::fs::remove_file(clone.join(path)).unwrap();
            }
        }
        8 => {
            if let Some(path) = removed.first() {
                dirty(path);
            }
        }
        _ => {}
    }
}

fn install_hooks(clone: &Path) {
    let log = text(&clone.join(".git").join("hooklog"));
    for hook in ["reference-transaction", "post-index-change", "post-merge"] {
        let body = format!(
            "#!/bin/sh\nprintf '%s %s\\n' '{hook}' \"$*\" >> '{log}'\n{}",
            if hook == "reference-transaction" { format!("cat >> '{log}'\n") } else { String::new() }
        );
        let path = clone.join(".git").join("hooks").join(hook);
        crate::common::write_hook(&path, body).unwrap();
    }
}

/// Everything in the working folder: files with their bytes, folders as `name/`.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    common::cache_tree::assert_right(root);
    fn walk(root: &Path, folder: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if folder == root && name == ".git" {
                continue;
            }
            let path = entry.path();
            let relative = text(path.strip_prefix(root).unwrap());
            if entry.metadata().unwrap().is_dir() {
                out.insert(format!("{relative}/"), Vec::new());
                walk(root, &path, out);
            } else {
                out.insert(relative, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn try_git(directory: &Path, args: &[&str]) -> String {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    let output = common::command()
        .arg("-C")
        .arg(directory)
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

/// `git pull --progress --ff-only --no-rebase`: whether it worked, and what it said on standard error.
fn git_pull(clone: &Path) -> (bool, String) {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    let output = common::command()
        .arg("-C")
        .arg(clone)
        .current_dir(clone)
        .args(["pull", "--progress", "--ff-only", "--no-rebase"])
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run git pull");
    let said = String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n");
    // Git prints "Updating <old>..<new>" on standard output, before it refuses for local changes or untracked files; piped,
    // that line comes out later than the error. In the order Git means: in front of the refusal.
    let out = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let said = match (out.lines().find(|line| line.starts_with("Updating ")), said.find("error: ")) {
        (Some(updating), Some(at)) if !output.status.success() => {
            let mut text = said.clone();
            text.insert_str(at, &format!("{updating}\n"));
            text
        }
        _ => said,
    };
    (output.status.success(), said.trim().to_string())
}

/// A reflog without its times: `old new who<TAB>message`.
fn reflog(clone: &Path, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(clone.join(".git").join("logs").join(name)).unwrap_or_default();
    text.lines()
        .map(|line| {
            let (head, message) = line.split_once('\t').unwrap_or((line, ""));
            let mut parts: Vec<&str> = head.split(' ').collect();
            parts.truncate(parts.len().saturating_sub(2));
            format!("{}\t{message}", parts.join(" "))
        })
        .collect()
}

fn hook_events(clone: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(clone.join(".git").join("hooklog")).unwrap_or_default();
    // an event is the hook's line and, for reference-transaction, the ref lines that follow it
    let mut events: Vec<String> = Vec::new();
    for line in log.lines() {
        let line = line.trim();
        if line.starts_with("reference-transaction ") || line.starts_with("post-") {
            events.push(line.to_string());
        } else if let Some(last) = events.last_mut() {
            last.push_str(&format!(" | {line}"));
        }
    }
    // Git's AUTO_MERGE, which a merge makes, is not made by a fast-forward here.
    events.retain(|event| !event.contains("AUTO_MERGE"));
    // in the order they happened, but for the one known move (see `native_pull.rs`, `in_git_order`): Git announces
    // `prepared` for HEAD and the branch after the files and the index were written, this engine before the first file
    common::in_git_order(events, "post-merge")
}

/// Gives the clone a stat state that does not depend on when it was made: every tracked file's time is a minute in the past
/// (the same for all, to the nanosecond) and the index records it, so no entry is racily clean (the same second as the
/// index) in either clone. Before this, the two clones of a seed differed in which entries were racy, and Git's refresh and
/// its smudging made the comparison depend on timing (review M1).
fn settle(clone: &Path) {
    use std::time::{Duration, SystemTime};
    let past = SystemTime::now() - Duration::from_secs(60);
    for path in try_git(clone, &["ls-files"]).lines() {
        let file = clone.join(path);
        if file.is_file()
            && let Ok(handle) = std::fs::OpenOptions::new().write(true).open(&file)
        {
            let _ = handle.set_modified(past);
        }
    }
    let _ = run_with(&[], clone, &["update-index", "-q", "--refresh"]);
}

/// The repository as a pull may change it: HEAD, the branches, ORIG_HEAD, the index, the files, the logs of HEAD and the branch.
fn repository_state(clone: &Path, with_orig_head: bool) -> String {
    format!(
        "{}\n{}\n{}\n{}\n{:?}\n{:?}",
        try_git(clone, &["rev-parse", "HEAD"]),
        try_git(clone, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads", "refs/tags"]),
        try_git(clone, &["ls-files", "--stage"]),
        if with_orig_head { try_git(clone, &["rev-parse", "--verify", "-q", "ORIG_HEAD"]) } else { String::new() },
        snapshot(clone),
        [reflog(clone, "HEAD"), reflog(clone, "refs/heads/main")]
    )
}

fn named(said: &str) -> BTreeSet<String> {
    said.lines().filter_map(|line| line.strip_prefix('\t')).map(str::to_string).collect()
}

#[derive(Default)]
struct Tally {
    compared: usize,
    both_refused: usize,
    declined: BTreeMap<String, usize>,
}

/// Whether two `status --porcelain` outputs differ only in ` M` lines of files whose conversion does not round-trip (the
/// working file does not clean to the blob of the index). For those Git itself answers by the clock: it smudges a racily
/// clean entry (the entry's second is the index's) and shows ` M`, or finds the stat data matching and shows nothing, and
/// the two clones are pulled some seconds apart. The racy rule itself is the deterministic Git-twin test of `native_pull.rs`
/// (`a_racily_clean_entry_is_smudged_by_the_pull_as_git_smudges_it`).
fn only_timing_dependent(oracle: &Path, ours: &Path, x: &str, y: &str) -> bool {
    let differing: Vec<&str> = x
        .lines()
        .filter(|line| !y.lines().any(|o| o == *line))
        .chain(y.lines().filter(|l| !x.lines().any(|o| o == *l)))
        .collect();
    differing.iter().all(|line| {
        let Some(path) = line.strip_prefix(" M ") else { return false };
        let blob = try_git(ours, &["ls-files", "--stage", "--", path]);
        let id = blob.split_whitespace().nth(1).unwrap_or("").to_string();
        let same_index =
            try_git(oracle, &["ls-files", "--stage", "--", path]).split_whitespace().nth(1) == Some(id.as_str());
        let cleaned = try_git(ours, &["hash-object", "--path", path, "--", path]);
        same_index && cleaned.trim() != id
    })
}

fn one(
    (label, key): (&str, &str),
    case: &Case,
    state: usize,
    git: &Git,
    sandbox: &Sandbox,
    tally: &mut Tally,
    violations: &mut Vec<String>,
) {
    let oracle = sandbox.path(&[&format!("{key}-oracle")]);
    let ours = sandbox.path(&[&format!("{key}-ours")]);
    for clone in [&oracle, &ours] {
        local_state(clone, state, case);
        install_hooks(clone);
    }
    // the clones must start alike: the files Git sees as changed before the pull (printed, and a violation when they differ)
    let changed = |clone: &Path| try_git(clone, &["diff-files", "--name-only"]);
    let (changed_oracle, changed_ours) = (changed(&oracle), changed(&ours));
    println!("diff-files before the pull, {label}: oracle {changed_oracle:?}, ours {changed_ours:?}");
    if changed_oracle != changed_ours {
        violations.push(format!(
            "{label}: the clones differ before the pull: diff-files {changed_oracle:?} | {changed_ours:?}"
        ));
        return;
    }
    // the state before the pull, for the engine's refusals (the fetch changes only references of the remote)
    let before = repository_state(&ours, true);
    let before_without_orig_head = repository_state(&ours, false);
    let (worked, said) = git_pull(&oracle);
    let location = git.open(&ours).unwrap();
    let attempts = Git::cli_attempts_total();
    let outcome = git.pull_with_progress(&location, None, &Cancel::new(), None);
    if Git::cli_attempts_total() != attempts || git.processes_started() != 0 {
        violations.push(format!("{label}: the engine started a Git program"));
    }
    let engine_said = match &outcome {
        Ok(()) => String::new(),
        Err(error) => format!("{error:#}"),
    };
    match (worked, &outcome) {
        (true, Ok(())) => {
            tally.compared += 1;
            let (a, b) = (snapshot(&oracle), snapshot(&ours));
            if a != b {
                let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
                for key in keys {
                    if a.get(key) != b.get(key) {
                        violations.push(format!(
                            "{label}: {key} differs: git {:?}, engine {:?}",
                            a.get(key).map(|v| String::from_utf8_lossy(v).into_owned()),
                            b.get(key).map(|v| String::from_utf8_lossy(v).into_owned())
                        ));
                    }
                }
            }
            // the hooks first: the `git status` below may write the index again and run `post-index-change`
            let hooks = (hook_events(&oracle), hook_events(&ours));
            for (what, args) in [
                ("ls-files --stage", &["ls-files", "--stage"][..]),
                ("status --porcelain", &["status", "--porcelain"][..]),
                ("HEAD", &["rev-parse", "HEAD"][..]),
                ("the references", &["for-each-ref", "--format=%(refname) %(objectname)"][..]),
                ("ORIG_HEAD", &["rev-parse", "--verify", "-q", "ORIG_HEAD"][..]),
            ] {
                let (x, y) = (try_git(&oracle, args), try_git(&ours, args));
                if what == "status --porcelain" && x != y && only_timing_dependent(&oracle, &ours, &x, &y) {
                    continue;
                }
                if x != y {
                    let mut more = String::new();
                    if what == "status --porcelain" {
                        // the entries and the files, for the paths that differ
                        for line in y.lines().filter(|line| !x.lines().any(|other| other == *line)) {
                            let path = line.get(3..).unwrap_or("");
                            more.push_str(&format!(
                                "\n{path}: attributes {:?} | git entry {} | engine entry {} | file {:?}",
                                try_git(&ours, &["check-attr", "-a", "--", path]).replace('\n', "; "),
                                try_git(&oracle, &["ls-files", "--debug", "--", path]).replace('\n', " "),
                                try_git(&ours, &["ls-files", "--debug", "--", path]).replace('\n', " "),
                                std::fs::metadata(ours.join(path)).map(|m| (m.len(), m.modified().ok()))
                            ));
                        }
                    }
                    violations.push(format!("{label}: {what} differs:\n--- git\n{x}\n--- engine\n{y}{more}"));
                }
            }
            for name in ["HEAD", "refs/heads/main", "refs/remotes/origin/main"] {
                let (x, y) = (reflog(&oracle, name), reflog(&ours, name));
                if x != y {
                    violations
                        .push(format!("{label}: the reflog of {name} differs:\n--- git\n{x:?}\n--- engine\n{y:?}"));
                }
            }
            let (x, y) = hooks;
            if x != y {
                violations.push(format!("{label}: the hooks differ:\n--- git\n{x:#?}\n--- engine\n{y:#?}"));
            }
            let leftovers: Vec<String> = std::fs::read_dir(ours.join(".git"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".lock") || name.starts_with("sgd-") || name.starts_with("index.sgd"))
                .collect();
            if !leftovers.is_empty() {
                violations.push(format!("{label}: left behind: {leftovers:?}"));
            }
            common::cache_tree::assert_next_commit(&ours, |clone| {
                let done = git.commit(&git.open(clone).unwrap(), "next", None, None, &Cancel::new());
                done.map_err(|error| format!("{label}: {error:#}"))
            });
            // the index holds the size and time of each file as it is: nothing shows as modified that is not
            for line in try_git(&ours, &["diff-files", "--name-only"]).lines() {
                let staged = try_git(&ours, &["ls-files", "--stage", "--", line]);
                let id = staged.split_whitespace().nth(1).unwrap_or("");
                if try_git(&ours, &["hash-object", "--path", line, "--", line]).trim() == id {
                    violations.push(format!("{label}: `git diff-files` names {line}, which cleans to its blob"));
                }
            }
        }
        (false, Err(_)) => {
            tally.both_refused += 1;
            // Git leaves ORIG_HEAD behind when it refuses for local changes or untracked files: the engine does too
            if repository_state(&ours, false) != before_without_orig_head {
                violations.push(format!("{label}: the engine's refusal changed the repository"));
            }
            let orig = |clone: &Path| try_git(clone, &["rev-parse", "--verify", "-q", "ORIG_HEAD"]);
            if orig(&ours) != orig(&oracle) {
                violations.push(format!(
                    "{label}: ORIG_HEAD after the refusal: Git {:?}, the engine {:?}",
                    orig(&oracle),
                    orig(&ours)
                ));
            }
            let tail = said.rsplit_once("\nerror: ").map(|(_, rest)| format!("error: {rest}")).unwrap_or(said.clone());
            let blocks = said.matches("\nerror: ").count() + usize::from(said.starts_with("error: "));
            let own_words = !engine_said.contains("Simple Git Desktop can't");
            if own_words {
                let ok = if blocks <= 1 {
                    said.ends_with(engine_said.trim())
                } else {
                    named(&engine_said).is_subset(&named(&said))
                };
                if !ok {
                    violations.push(format!("{label}: Git said\n{said}\nthe engine said\n{engine_said}\n({tail})"));
                }
            }
        }
        (true, Err(error)) => {
            // the engine declines by name what it does not do; it must leave the repository as it was
            let after = repository_state(&ours, true);
            if sgd_core::unsupported(error).is_none() {
                violations.push(format!("{label}: Git pulled, the engine failed: {engine_said}"));
            } else {
                if after != before {
                    violations.push(format!("{label}: the engine's refusal changed the repository"));
                }
                let reason: String = engine_said.chars().take(110).collect();
                *tally.declined.entry(reason).or_default() += 1;
            }
        }
        (false, Ok(())) => {
            violations.push(format!("{label}: Git refused ({said}) and the engine pulled"));
        }
    }
}

#[test]
fn the_fast_forward_equals_git_for_random_repositories_and_local_states() {
    common::require_git_at_least(2, 56); // the hook calls are those of Git 2.56 (`preparing` first)
    let seeds: u64 = std::env::var("SGD_RANDOM_SEEDS").ok().and_then(|text| text.parse().ok()).unwrap_or(9);
    let sandbox = Sandbox::new("pull_random");
    let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
    let original = std::fs::read_to_string(home.join(".gitconfig")).unwrap();
    let git = native();
    let mut violations = Vec::new();
    let mut tally = Tally::default();
    let mut cases = 0;
    // `SGD_RANDOM_FIRST` starts at a later seed (to look at one that failed)
    let first: u64 = std::env::var("SGD_RANDOM_FIRST").ok().and_then(|text| text.parse().ok()).unwrap_or(1);
    for seed in first..=seeds {
        let (name, extra) = SETTINGS[(seed as usize - 1) % SETTINGS.len()];
        set_global(&original, extra);
        let mut case = make(&sandbox, seed);
        // every clone is made before the server moves on, so that the files are fresh in each
        for step in 0..3 {
            for which in ["oracle", "ours"] {
                let clone = sandbox.path(&[&format!("s{seed}-{step}-{which}")]);
                run_with(
                    &NO_SYSTEM,
                    &sandbox.root,
                    &["clone", "--quiet", "--no-hardlinks", &text(&case.server), &text(&clone)],
                );
                settle(&clone);
            }
        }
        advance(&mut case);
        for step in 0..3 {
            // two local states that let the pull through (one of them carries local work over), and one that stops it
            let state = match step {
                0 => SAFE[seed as usize % SAFE.len()],
                1 => SAFE[(seed as usize + 2) % SAFE.len()],
                _ => REFUSING[seed as usize % REFUSING.len()],
            };
            let label = format!("seed {seed}, {name}, {}", STATES[state]);
            one((&label, &format!("s{seed}-{step}")), &case, state, &git, &sandbox, &mut tally, &mut violations);
            cases += 1;
        }
        let _ = (&case.server, &case.removed);
    }
    set_global(&original, "");
    println!(
        "RANDOM {cases} pulls: {} compared after success, {} refused by both, declined by name: {:#?}, {} violations",
        tally.compared,
        tally.both_refused,
        tally.declined,
        violations.len()
    );
    assert!(violations.is_empty(), "{} violations:\n{}", violations.len(), violations.join("\n"));
    // What the sample must show: the engine declined few of the pulls Git made (`declined`, by name: at most a quarter), and enough cases were
    // compared to mean something. A third of the cases carry a state that stops the pull in both (refused by both by
    // design), and the fixture stores its files before the attribute rules, so many files look modified after the clone
    // (the conversion does not round-trip) and stop the pull in both as well: on seeds 1-24 34 of 72 pulls are compared
    // (seeds 18-24 alone: 6 of 21), none declined. So the floor is a quarter of the cases, not a half.
    let declined: usize = tally.declined.values().sum();
    assert!(declined * 4 <= cases, "the engine declined too many pulls Git made: {:#?}", tally.declined);
    assert!(tally.compared * 4 >= cases, "too few pulls were compared ({} of {cases})", tally.compared);
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
