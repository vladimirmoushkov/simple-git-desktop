//! A generated comparison of `native_write::switch_branch` with `git switch`.
//!
//! Each round builds a small repository with two random commits on two branches and a random working folder (edited,
//! staged, staged-and-edited, deleted, untracked and ignored files, embedded repositories, a submodule folder, files
//! whose names differ in capitals or in composed and decomposed letters, folders, files and links that swap places;
//! `core.ignorecase` and `core.autocrlf` both ways), copies the checkout, runs `git switch` in one copy and the engine
//! in the other, and checks:
//!
//! - (a) no content that existed before only in the working folder or the index is gone after the engine, unless Git
//!   removed it as well. No exceptions.
//! - (b) when the engine succeeds, the files, the index and HEAD equal Git's.
//! - (c) when the engine refuses, nothing at all has changed.
//! - (d) the rounds where Git succeeds and the engine refuses are counted by reason.
//!
//! The seed is printed and set with `SGD_GEN_SEED`; `SGD_GEN_ROUNDS` sets the number of rounds (a small number by
//! default) and `SGD_GEN_ONLY=<round>` runs one round again. Failures are listed with the seed and round that repeat them.
//! `SGD_GEN_EXPECT_FAILURES=1` makes the test pass when it finds violations (it then prints them): used to show that
//! the generator finds a known defect.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::{partial_write, set_failpoint, switch_branch_with_notices};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::Path;
#[cfg(windows)]
use std::process::Command;
use std::process::Stdio;
use support::*;

// ---------------------------------------------------------------------------------------------------------------
// Randomness

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn percent(&mut self, p: u64) -> bool {
        self.next() % 100 < p
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Trees

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Blob { text: String, exec: bool },
    Link(String),
    Gitlink(String),
}

type Tree = BTreeMap<String, Node>;

const FILES: &[&str] = &[
    "a.txt",
    "b.txt",
    "c.txt",
    "C.TXT",
    "x.txt",
    "d/a.txt",
    "d/b.txt",
    "d/e/f.txt",
    "Docs/a.txt",
    "docs/b.txt",
    "\u{c9}.txt",
    "\u{e9}.txt",
    "e\u{301}.txt",
    "\u{dc}/u.txt",
    "\u{fc}/v.txt",
    "m/n.txt",
    "k.log",
    "ign/z.log",
];
/// Names Windows cannot hold: Git and the engine must both refuse to write them (rarely in a tree).
const ODD: &[&str] = &["aux.txt", "trail.", "nul"];
/// Names that are also folders in other trees: they swap between file, link and folder.
const SWAPPERS: &[&str] = &["d", "m", "Docs", "ign"];

fn fold(path: &str) -> String {
    path.chars().flat_map(char::to_lowercase).collect()
}

fn flip(component: &str) -> String {
    let mut chars = component.chars();
    match chars.next() {
        Some(first) => {
            let head: String =
                if first.is_lowercase() { first.to_uppercase().collect() } else { first.to_lowercase().collect() };
            head + chars.as_str()
        }
        None => String::new(),
    }
}

/// Whether `path` can join `tree`: no file above it, nothing below it, no other spelling of a folder or file in it.
fn fits(tree: &Tree, path: &str) -> bool {
    let folded = fold(path);
    for existing in tree.keys() {
        let other = fold(existing);
        if other == folded || other.starts_with(&format!("{folded}/")) || folded.starts_with(&format!("{other}/")) {
            if existing == path {
                continue;
            }
            return false;
        }
    }
    // A folder spelled one way must be spelled that way everywhere in the tree.
    let parts: Vec<&str> = path.split('/').collect();
    for existing in tree.keys() {
        let theirs: Vec<&str> = existing.split('/').collect();
        for depth in 0..parts.len().min(theirs.len()) {
            let both_folders = depth + 1 < parts.len() && depth + 1 < theirs.len();
            let same_so_far = parts[..depth] == theirs[..depth];
            if same_so_far && both_folders && parts[depth] != theirs[depth] && fold(parts[depth]) == fold(theirs[depth])
            {
                return false;
            }
        }
    }
    true
}

struct Counter(u64);

impl Counter {
    fn text(&mut self, path: &str) -> String {
        self.0 += 1;
        format!("{path}#{}\n", self.0)
    }
}

/// File content with the line ends and keywords that conversion rules act on.
fn body(rng: &mut Rng, counter: &mut Counter, path: &str) -> String {
    let mut text = counter.text(path);
    match rng.below(9) {
        0 => text.push_str("second\r\nthird\r\n"),
        1 => text.push_str("$Id$\n"),
        2 => text.push_str("mixed\r\nlf only\n"),
        3 => text = text.replace('\n', "\r\n"),
        _ => {}
    }
    text
}

fn new_node(rng: &mut Rng, counter: &mut Counter, path: &str, gitlink: &str) -> Node {
    if path == "sm" {
        return Node::Gitlink(gitlink.to_string());
    }
    match rng.below(10) {
        // a link whose target has folders in it (it is read back with the other separator on Windows)
        0 if rng.percent(50) => {
            Node::Link(format!("s/x{}/{}", rng.below(3), counter.text("l").trim().replace('#', "-")))
        }
        0 => Node::Link(format!("target-{}", counter.text("l").trim())),
        1 => Node::Blob { text: body(rng, counter, path), exec: true },
        _ => Node::Blob { text: body(rng, counter, path), exec: false },
    }
}

/// Rules for `.gitattributes` that change how a checkout writes files.
const RULES: &[&str] = &[
    "*.txt text eol=crlf\n",
    "*.txt text eol=lf\n",
    "*.txt -text\n",
    "*.txt text\n*.log -text\n",
    "d/** text eol=crlf\n",
    "* text=auto\n",
    "*.txt ident\n",
    "*.txt text=auto eol=crlf\n",
    "# nothing\n",
];

fn random_tree(rng: &mut Rng, counter: &mut Counter, gitlink: &str) -> Tree {
    let mut tree = Tree::new();
    tree.insert(".gitignore".into(), Node::Blob { text: "*.log\nign/\n".into(), exec: false });
    let mut names: Vec<&str> = FILES.to_vec();
    names.extend(SWAPPERS);
    names.push("sm");
    for name in names {
        if rng.percent(45) && fits(&tree, name) {
            let node = new_node(rng, counter, name, gitlink);
            tree.insert(name.to_string(), node);
        }
    }
    if rng.percent(30) {
        tree.insert(".gitattributes".into(), Node::Blob { text: rng.pick(RULES).to_string(), exec: false });
    }
    tree
}

fn mutate(tree: &Tree, rng: &mut Rng, counter: &mut Counter, gitlink: &str, allow_odd: bool) -> Tree {
    let mut tree = tree.clone();
    for _ in 0..1 + rng.below(4) {
        let keys: Vec<String> = tree.keys().filter(|k| *k != ".gitignore").cloned().collect();
        if rng.percent(12) {
            // the rules change between the branches (or arrive, or go)
            if rng.percent(25) {
                tree.remove(".gitattributes");
            } else {
                tree.insert(".gitattributes".into(), Node::Blob { text: rng.pick(RULES).to_string(), exec: false });
            }
        }
        match rng.below(7) {
            0 if !keys.is_empty() => {
                let key = rng.pick(&keys).clone();
                let fresh = body(rng, counter, &key);
                if let Some(Node::Blob { text, .. }) = tree.get_mut(&key)
                    && key != ".gitattributes"
                {
                    *text = fresh;
                }
            }
            1 if !keys.is_empty() => {
                let key = rng.pick(&keys).clone();
                tree.remove(&key);
            }
            2 => {
                let name = if allow_odd && rng.percent(8) { *rng.pick(ODD) } else { *rng.pick(FILES) };
                if fits(&tree, name) {
                    let node = new_node(rng, counter, name, gitlink);
                    tree.insert(name.to_string(), node);
                }
            }
            3 | 4 => {
                // a folder, a file and a link swap places
                let name = *rng.pick(SWAPPERS);
                let below: Vec<String> = tree.keys().filter(|k| k.starts_with(&format!("{name}/"))).cloned().collect();
                if !below.is_empty() {
                    for key in below {
                        tree.remove(&key);
                    }
                    let node = new_node(rng, counter, name, gitlink);
                    tree.insert(name.to_string(), node);
                } else if tree.contains_key(name) {
                    tree.remove(name);
                    let child = format!("{name}/q.txt");
                    if fits(&tree, &child) {
                        let node = new_node(rng, counter, &child, gitlink);
                        tree.insert(child, node);
                    }
                } else if fits(&tree, name) {
                    let node = new_node(rng, counter, name, gitlink);
                    tree.insert(name.to_string(), node);
                }
            }
            5 if !keys.is_empty() => {
                // the same file under another spelling
                let key = rng.pick(&keys).clone();
                let mut parts: Vec<String> = key.split('/').map(str::to_string).collect();
                let at = rng.below(parts.len());
                parts[at] = flip(&parts[at]);
                let renamed = parts.join("/");
                // an earlier change of this round may have taken the key away (the rules file)
                let Some(node) = tree.remove(&key) else { continue };
                if fits(&tree, &renamed) && renamed != key {
                    tree.insert(renamed, node);
                } else {
                    tree.insert(key, node);
                }
            }
            _ if !keys.is_empty() => {
                let key = rng.pick(&keys).clone();
                let Some(node) = tree.get(&key).cloned() else { continue };
                let swapped = match node {
                    Node::Blob { .. } => Node::Link(format!("to-{}", counter.text("s").trim())),
                    Node::Link(_) => Node::Blob { text: counter.text(&key), exec: false },
                    Node::Gitlink(_) => Node::Gitlink(gitlink.to_string()),
                };
                tree.insert(key, swapped);
            }
            _ => {}
        }
    }
    tree
}

// ---------------------------------------------------------------------------------------------------------------
// Git, in bulk

fn git_input(dir: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut command = common::command();
    command
        .current_dir(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().unwrap();
    let data = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = writer.join();
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr)))
    }
}

fn quote(path: &str) -> String {
    // fast-import takes a path with plain UTF-8 letters as it is
    path.to_string()
}

fn stream_commit(
    out: &mut Vec<u8>,
    reference: &str,
    mark: usize,
    parent: Option<usize>,
    tree: &Tree,
    blobs: &HashMap<String, usize>,
) {
    let message = format!("commit {mark}");
    out.extend_from_slice(
        format!(
            "commit {reference}\nmark :{mark}\ncommitter Fixture Committer <committer@example.com> {} +0000\ndata {}\n{message}\n",
            T0 + mark as i64 * 60,
            message.len()
        )
        .as_bytes(),
    );
    if let Some(parent) = parent {
        out.extend_from_slice(format!("from :{parent}\n").as_bytes());
    }
    out.extend_from_slice(b"deleteall\n");
    for (path, node) in tree {
        match node {
            Node::Blob { exec, text } => {
                let mark = blobs[&format!("b:{text}")];
                out.extend_from_slice(
                    format!("M {} :{mark} {}\n", if *exec { "100755" } else { "100644" }, quote(path)).as_bytes(),
                );
            }
            Node::Link(target) => {
                let mark = blobs[&format!("l:{target}")];
                out.extend_from_slice(format!("M 120000 :{mark} {}\n", quote(path)).as_bytes());
            }
            Node::Gitlink(id) => out.extend_from_slice(format!("M 160000 {id} {}\n", quote(path)).as_bytes()),
        }
    }
    out.push(b'\n');
}

fn import(dir: &Path, base: &Tree, main: &Tree, topic: &Tree) -> Result<(), String> {
    let mut blobs: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<u8> = Vec::new();
    let mut mark = 0;
    for tree in [base, main, topic] {
        for node in tree.values() {
            let (key, bytes): (String, Vec<u8>) = match node {
                Node::Blob { text, .. } => (format!("b:{text}"), text.as_bytes().to_vec()),
                Node::Link(target) => (format!("l:{target}"), target.as_bytes().to_vec()),
                Node::Gitlink(_) => continue,
            };
            if blobs.contains_key(&key) {
                continue;
            }
            mark += 1;
            blobs.insert(key, mark);
            out.extend_from_slice(format!("blob\nmark :{mark}\ndata {}\n", bytes.len()).as_bytes());
            out.extend_from_slice(&bytes);
            out.push(b'\n');
        }
    }
    let first = mark + 1;
    stream_commit(&mut out, "refs/heads/base", first, None, base, &blobs);
    stream_commit(&mut out, "refs/heads/main", first + 1, Some(first), main, &blobs);
    stream_commit(&mut out, "refs/heads/t", first + 2, Some(first), topic, &blobs);
    out.extend_from_slice(b"done\n");
    git_input(dir, &["fast-import", "--quiet", "--done"], &out).map(|_| ())
}

// ---------------------------------------------------------------------------------------------------------------
// The working folder

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Everything under `dir` outside its own `.git`, embedded repositories included: path -> what it is.
fn walk(dir: &Path) -> BTreeMap<String, String> {
    fn go(base: &Path, at: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let relative = path.strip_prefix(base).unwrap();
            if relative == Path::new(".git") {
                continue;
            }
            let name = relative.to_string_lossy().replace('\\', "/");
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).map(|t| t.to_string_lossy().into_owned()).unwrap_or_default();
                out.insert(name, format!("link {target}"));
            } else if meta.is_dir() {
                out.insert(name.clone(), "dir".into());
                go(base, &path, out);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                out.insert(name, format!("file {} {:016x}", bytes.len(), hash_bytes(&bytes)));
            }
        }
    }
    let mut out = BTreeMap::new();
    go(dir, dir, &mut out);
    out
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let source = entry.path();
        let target = to.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&source).unwrap();
        if meta.file_type().is_symlink() {
            #[cfg(unix)]
            {
                let link = std::fs::read_link(&source).unwrap();
                let _ = std::os::unix::fs::symlink(link, &target);
            }
        } else if meta.is_dir() {
            copy_tree(&source, &target);
        } else {
            std::fs::copy(&source, &target).unwrap();
        }
    }
}

#[derive(Clone)]
struct State {
    head: String,
    refs: String,
    index_bytes: Vec<u8>,
    config: String,
    files: BTreeMap<String, String>,
    bag: HashSet<u64>,
    reflogs: String,
}

fn state(dir: &Path) -> State {
    common::cache_tree::assert_right(dir);
    let files = walk(dir);
    let mut bag: HashSet<u64> = HashSet::new();
    let mut refs = String::new();
    if let Ok(repo) = git2::Repository::open(dir) {
        if let Ok(index) = repo.index() {
            for entry in index.iter() {
                if entry.mode & 0o170000 == 0o160000 {
                    continue;
                }
                if let Ok(blob) = repo.find_blob(entry.id) {
                    bag.insert(hash_bytes(blob.content()));
                }
            }
        }
        if let Ok(all) = repo.references() {
            let mut lines: Vec<String> = all
                .flatten()
                .map(|r| {
                    format!("{} {}", r.name().unwrap_or(""), r.target().map(|t| t.to_string()).unwrap_or_default())
                })
                .collect();
            lines.sort();
            refs = lines.join("\n");
        }
    }
    for path in files.keys() {
        let full = dir.join(path);
        if let Ok(meta) = std::fs::symlink_metadata(&full)
            && meta.is_file()
            && let Ok(bytes) = std::fs::read(&full)
        {
            bag.insert(hash_bytes(&bytes));
        }
    }
    State {
        head: read(&git_dir(dir), "HEAD"),
        refs,
        index_bytes: index_bytes(dir),
        config: read(&git_dir(dir), "config").replace("\r\n", "\n"),
        files,
        bag,
        reflogs: reflogs(dir).iter().map(|(k, v)| format!("{k}: {}\n", v.join("|"))).collect(),
    }
}

/// What Git itself lists for the index: its mode, id, stage and flag letter, path.
fn index_text(dir: &Path) -> String {
    git_try(dir, &["ls-files", "-s", "-v"]).stdout
}

/// Contents of every file in every branch's tree: what a commit already keeps.
fn committed(dir: &Path) -> HashSet<u64> {
    let mut found = HashSet::new();
    let Ok(repo) = git2::Repository::open(dir) else { return found };
    for branch in ["main", "t", "base"] {
        let Ok(tree) = repo.revparse_single(branch).and_then(|o| o.peel_to_tree()) else { continue };
        let _ = tree.walk(git2::TreeWalkMode::PreOrder, |_, entry| {
            if entry.kind() == Some(git2::ObjectType::Blob)
                && let Ok(blob) = repo.find_blob(entry.id())
            {
                found.insert(hash_bytes(blob.content()));
            }
            0
        });
    }
    found
}

// ---------------------------------------------------------------------------------------------------------------
// A round

struct Round {
    ignorecase: bool,
    autocrlf: bool,
    notes: Vec<String>,
    hold: Option<String>,
    unreadable: Option<String>,
    late_edit: Option<String>,
}

/// A folder made unreadable for a while (restored when dropped).
struct Unreadable {
    path: std::path::PathBuf,
    #[cfg(windows)]
    user: String,
}

impl Unreadable {
    fn make(path: &Path) -> Option<Unreadable> {
        #[cfg(windows)]
        {
            let user = std::env::var("USERNAME").ok()?;
            let status = Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg(format!("{user}:(RX)"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .ok()?;
            let guard = Unreadable { path: path.to_path_buf(), user };
            (status.success() && std::fs::read_dir(path).is_err()).then_some(guard)
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).ok()?;
            let guard = Unreadable { path: path.to_path_buf() };
            std::fs::read_dir(path).is_err().then_some(guard)
        }
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let _ = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.user)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// A file held open without sharing delete (Windows only; nothing elsewhere).
fn hold_open(path: &Path) -> Option<std::fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(1).open(path).ok()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

fn write_file(dir: &Path, path: &str, text: &str) -> bool {
    let full = dir.join(path);
    if let Some(parent) = full.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    if std::fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    std::fs::write(full, text).is_ok()
}

fn init_embedded(dir: &Path, at: &str) -> bool {
    let target = if at == "." { dir.to_path_buf() } else { dir.join(at) };
    if std::fs::create_dir_all(&target).is_err() || target.join(".git").exists() {
        return false;
    }
    let made = (|| -> Result<(), git2::Error> {
        let mut options = git2::RepositoryInitOptions::new();
        options.initial_head("main")?;
        let repo = git2::Repository::init_opts(&target, &options)?;
        std::fs::write(target.join("inner.txt"), format!("inner of {at}\n"))
            .map_err(|e| git2::Error::from_str(&e.to_string()))?;
        let mut index = repo.index()?;
        index.add_path(Path::new("inner.txt"))?;
        index.write()?;
        let tree = repo.find_tree(index.write_tree()?)?;
        let signature = git2::Signature::new("Inner", "inner@example.com", &git2::Time::new(T0, 0))?;
        repo.commit(Some("HEAD"), &signature, &signature, "inner", &tree, &[])?;
        Ok(())
    })();
    made.is_ok()
}

/// Changes the working folder of `dir`, which has `main` checked out.
fn disturb(
    dir: &Path,
    rng: &mut Rng,
    counter: &mut Counter,
    gitlink_repo: Option<&Path>,
    topic: &Tree,
    round: &mut Round,
) {
    let tracked: Vec<String> =
        git_try(dir, &["ls-files"]).stdout.lines().map(|l| l.trim_matches('"').to_string()).collect();
    let on_disk: Vec<String> =
        tracked.iter().filter(|p| std::fs::symlink_metadata(dir.join(p)).is_ok_and(|m| m.is_file())).cloned().collect();
    for _ in 0..2 + rng.below(5) {
        match rng.below(20) {
            11 if !on_disk.is_empty() => {
                // a second name for a tracked file (a hard link)
                let path = rng.pick(&on_disk).clone();
                let alias = format!("hl-{}.alias", counter.0);
                counter.0 += 1;
                if std::fs::hard_link(dir.join(&path), dir.join(&alias)).is_ok() {
                    round.notes.push(format!("hard link {alias} of {path}"));
                }
            }
            12 if !on_disk.is_empty() => {
                let path = rng.pick(&on_disk).clone();
                if let Ok(meta) = std::fs::metadata(dir.join(&path)) {
                    let mut permissions = meta.permissions();
                    permissions.set_readonly(true);
                    if std::fs::set_permissions(dir.join(&path), permissions).is_ok() {
                        round.notes.push(format!("read-only {path}"));
                    }
                }
            }
            13 if !on_disk.is_empty() => {
                let path = rng.pick(&on_disk).clone();
                if git_try(dir, &["update-index", "--assume-unchanged", "--", &path]).ok() {
                    if rng.percent(50) {
                        write_file(dir, &path, &counter.text(&path));
                    }
                    round.notes.push(format!("assume-unchanged {path}"));
                }
            }
            14 if !on_disk.is_empty() => {
                let path = rng.pick(&on_disk).clone();
                if git_try(dir, &["update-index", "--skip-worktree", "--", &path]).ok() {
                    match rng.below(3) {
                        0 => {
                            let _ = std::fs::remove_file(dir.join(&path));
                            round.notes.push(format!("skip-worktree and missing {path}"));
                        }
                        1 => {
                            write_file(dir, &path, &counter.text(&path));
                            round.notes.push(format!("skip-worktree and edited {path}"));
                        }
                        _ => round.notes.push(format!("skip-worktree {path}")),
                    }
                }
            }
            15 | 16 => {
                // a new file, staged (or only intended to be)
                let names: Vec<&&str> = FILES.iter().filter(|n| !tracked.contains(&n.to_string())).collect();
                if !names.is_empty() {
                    let name = (**rng.pick(&names)).to_string();
                    if !dir.join(&name).exists() && write_file(dir, &name, &counter.text(&name)) {
                        let flags: &[&str] = if rng.percent(50) { &["add", "-N", "--"] } else { &["add", "--"] };
                        let mut args = flags.to_vec();
                        args.push(&name);
                        if git_try(dir, &args).ok() {
                            round.notes.push(format!(
                                "{} {name}",
                                if flags.len() == 3 { "intent-to-add" } else { "staged new" }
                            ));
                        }
                    }
                }
            }
            17 if !on_disk.is_empty() && rng.percent(70) => {
                // a file that another program holds open (Windows) during the switch
                round.hold = Some(rng.pick(&on_disk).clone());
                round.notes.push(format!("held open {}", round.hold.as_ref().unwrap()));
            }
            18 if tracked.iter().any(|t| t.starts_with("d/")) => {
                // a folder that cannot be read inside a tracked folder
                if write_file(dir, "d/secret/x.txt", "mine\n") {
                    round.unreadable = Some("d/secret".to_string());
                    round.notes.push("unreadable d/secret".to_string());
                }
            }
            19 if !on_disk.is_empty() && rng.percent(60) => {
                // a save between the proof and the write
                round.late_edit = Some(rng.pick(&on_disk).clone());
                round.notes.push(format!("late edit {}", round.late_edit.as_ref().unwrap()));
            }
            10 => {
                // an untracked file that has exactly the content the target brings
                let brought: Vec<(&String, &String)> = topic
                    .iter()
                    .filter_map(|(p, n)| match n {
                        Node::Blob { text, .. } => Some((p, text)),
                        _ => None,
                    })
                    .collect();
                if !brought.is_empty() {
                    let (path, text) = *rng.pick(&brought);
                    if !tracked.contains(path) && !dir.join(path).exists() && write_file(dir, path, text) {
                        round.notes.push(format!("untracked with the target's content {path}"));
                    }
                }
            }
            0 | 1 if !on_disk.is_empty() => {
                let path = rng.pick(&on_disk).clone();
                if write_file(dir, &path, &counter.text(&path)) {
                    round.notes.push(format!("edit {path}"));
                }
            }
            2 if !on_disk.is_empty() => {
                let path = rng.pick(&on_disk).clone();
                if write_file(dir, &path, &counter.text(&path)) && git_try(dir, &["add", "--", &path]).ok() {
                    round.notes.push(format!("stage {path}"));
                }
            }
            3 if !on_disk.is_empty() => {
                let path = rng.pick(&on_disk).clone();
                if write_file(dir, &path, &counter.text(&path))
                    && git_try(dir, &["add", "--", &path]).ok()
                    && write_file(dir, &path, &counter.text(&path))
                {
                    round.notes.push(format!("stage and edit {path}"));
                }
            }
            4 if !on_disk.is_empty() => {
                let path = rng.pick(&on_disk).clone();
                if rng.percent(50) {
                    if std::fs::remove_file(dir.join(&path)).is_ok() {
                        round.notes.push(format!("delete {path}"));
                    }
                } else if git_try(dir, &["rm", "-q", "-f", "--", &path]).ok() {
                    round.notes.push(format!("stage delete {path}"));
                }
            }
            5 if !on_disk.is_empty() => {
                // the same file under another spelling, edited
                let path = rng.pick(&on_disk).clone();
                let mut parts: Vec<String> = path.split('/').map(str::to_string).collect();
                let at = rng.below(parts.len());
                let flipped = flip(&parts[at]);
                if flipped != parts[at] {
                    let old_prefix = parts[..=at].join("/");
                    parts[at] = flipped;
                    let new_prefix = parts[..=at].join("/");
                    if std::fs::rename(dir.join(&old_prefix), dir.join(&new_prefix)).is_ok() {
                        let new_path = parts.join("/");
                        if rng.percent(70) {
                            write_file(dir, &new_path, &counter.text(&new_path));
                        }
                        round.notes.push(format!("respell {path} as {new_path}"));
                    }
                }
            }
            6 | 7 => {
                let mut names: Vec<&str> = FILES.to_vec();
                names.extend(SWAPPERS);
                let mut name = rng.pick(&names).to_string();
                if rng.percent(30) {
                    let mut parts: Vec<String> = name.split('/').map(str::to_string).collect();
                    let at = rng.below(parts.len());
                    parts[at] = flip(&parts[at]);
                    name = parts.join("/");
                }
                if !tracked.contains(&name)
                    && !dir.join(&name).exists()
                    && !name.is_empty()
                    && write_file(dir, &name, &counter.text(&name))
                {
                    round.notes.push(format!("untracked {name}"));
                }
            }
            8 => {
                let name = if rng.percent(50) { "k.log" } else { "ign/z.log" };
                if write_file(dir, name, &counter.text(name)) {
                    round.notes.push(format!("ignored {name}"));
                }
            }
            _ => {
                if rng.percent(60) {
                    let folders: Vec<String> = walk(dir)
                        .into_iter()
                        .filter(|(p, kind)| kind == "dir" && !p.contains("/.git") && !p.ends_with(".git"))
                        .map(|(p, _)| p)
                        .collect();
                    let at = if !folders.is_empty() && rng.percent(70) {
                        format!("{}/emb", rng.pick(&folders))
                    } else {
                        "d/emb".to_string()
                    };
                    if !tracked.iter().any(|t| t.starts_with(&format!("{at}/")) || *t == at) && init_embedded(dir, &at)
                    {
                        round.notes.push(format!("embedded repository {at}"));
                    }
                } else if let Some(source) = gitlink_repo
                    && tracked.iter().any(|t| t == "sm")
                    && !dir.join("sm").join(".git").exists()
                {
                    let _ = std::fs::remove_dir_all(dir.join("sm"));
                    copy_tree(source, &dir.join("sm"));
                    round.notes.push("submodule folder is a repository".into());
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    Done,
    Unsupported(String),
    Conflict(String),
    Partial(String),
    Other(String),
}

/// A round's index, whether Git succeeded, how ours ended, the violations, and the note of the round.
type RoundResult = (u64, bool, Outcome, Vec<String>, String);

fn classify(result: Result<(), anyhow::Error>) -> Outcome {
    let Err(error) = result else { return Outcome::Done };
    if let Some(u) = sgd_core::unsupported(&error) {
        let key: String = u.requirement.chars().take_while(|c| *c != ':' && *c != ';').collect();
        let key: String = key.chars().filter(|c| !c.is_ascii_digit()).collect();
        let key = key.trim();
        // names vary round by round: one reason, one key
        let key = if key.starts_with("the branch you are leaving has") {
            "a name differs only in capitals from one the branch brings"
        } else if key.starts_with("your working folder already has") {
            "a working folder entry differs only in capitals from a path the branch brings"
        } else if key.starts_with("the folder of the submodule") {
            "a submodule folder the branch does not have still holds files"
        } else {
            key
        };
        return Outcome::Unsupported(key.to_string());
    }
    if partial_write(&error).is_some() {
        return Outcome::Partial(format!("{error:#}"));
    }
    if error.downcast_ref::<sgd_core::GitError>().is_some() {
        return Outcome::Conflict(format!("{error:#}"));
    }
    Outcome::Other(format!("{error:#}"))
}

struct Verdict {
    problems: Vec<String>,
    git_ok: bool,
    ours: Outcome,
}

fn one_round(seed: u64, index: u64) -> Option<(Round, Verdict, String)> {
    let mut rng = Rng::new(seed.wrapping_mul(1_000_003).wrapping_add(index));
    let mut counter = Counter(0);
    let sb = Sandbox::new("gen");
    let base = sb.path("base");
    std::fs::create_dir_all(&base).unwrap();
    let mut round = Round {
        ignorecase: rng.percent(60),
        autocrlf: rng.percent(30),
        notes: Vec::new(),
        hold: None,
        unreadable: None,
        late_edit: None,
    };

    // an optional submodule source (a repository of its own, and the commit the gitlinks name)
    let gitlink_repo = sb.path("subsrc");
    let mut gitlink = "1111111111111111111111111111111111111111".to_string();
    if rng.percent(40) {
        std::fs::create_dir_all(&gitlink_repo).unwrap();
        if init_embedded(&gitlink_repo, ".") {
            gitlink = git_try(&gitlink_repo, &["rev-parse", "HEAD"]).stdout.trim().to_string();
        }
    }
    let has_sub_repo = gitlink_repo.join(".git").exists();

    let t0 = random_tree(&mut rng, &mut counter, &gitlink);
    let main = mutate(&t0, &mut rng, &mut counter, &gitlink, false);
    let topic = mutate(&t0, &mut rng, &mut counter, &gitlink, true);

    let setup = (|| -> Result<(), String> {
        git_ok_msg(&base, &["init", "-q", "--initial-branch=main"])?;
        let settings = format!(
            "[user]\n\tname = {}\n\temail = {}\n[core]\n\tignorecase = {}\n\tautocrlf = {}\n\tsafecrlf = false\n",
            COMMITTER.0, COMMITTER.1, round.ignorecase, round.autocrlf
        );
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(base.join(".git").join("config"))
            .map_err(|e| e.to_string())?;
        config.write_all(settings.as_bytes()).map_err(|e| e.to_string())?;
        drop(config);
        import(&base, &t0, &main, &topic)?;
        git_ok_msg(&base, &["reset", "-q", "--hard", "main"])?;
        Ok(())
    })();
    if let Err(message) = setup {
        return Some((
            round,
            Verdict { problems: Vec::new(), git_ok: false, ours: Outcome::Done },
            format!("skipped: {message}"),
        ));
    }
    disturb(&base, &mut rng, &mut counter, has_sub_repo.then_some(gitlink_repo.as_path()), &topic, &mut round);
    if rng.percent(6) {
        let target = if rng.percent(50) { "t" } else { "base" };
        let place = sb.path("linked");
        let _ = git_try(&base, &["worktree", "add", "-q", "--force", place.to_str().unwrap(), target]);
        round.notes.push(format!("linked worktree on {target}"));
    }

    let (g, n) = (sb.path("git"), sb.path("ours"));
    copy_tree(&base, &g);
    copy_tree(&base, &n);
    let before = state(&n);
    let kept_by_commits = committed(&n);
    // what is held open or unreadable is so in both copies while both run
    let held: Vec<std::fs::File> =
        round.hold.iter().flat_map(|path| [hold_open(&g.join(path)), hold_open(&n.join(path))]).flatten().collect();
    let unreadable: Vec<Unreadable> = round
        .unreadable
        .iter()
        .flat_map(|path| [Unreadable::make(&g.join(path)), Unreadable::make(&n.join(path))])
        .flatten()
        .collect();

    let oracle = git_try(&g, &["switch", "-q", "t"]);
    let location = location_of(&n);
    // a save between the proof and the write, as a program that watches the files could make it
    let late = std::rc::Rc::new(std::cell::Cell::new(false));
    // the content the late save replaced: Git's run never saw the save, so its folder still holds it
    let replaced = std::rc::Rc::new(std::cell::Cell::new(None::<u64>));
    if let Some(path) = round.late_edit.clone() {
        let (target, seen, replaced) = (n.join(&path), late.clone(), replaced.clone());
        set_failpoint(Some(Box::new(move |name| {
            if name == "worktree:writes" && std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_file()) {
                replaced.set(std::fs::read(&target).ok().map(|old| hash_bytes(&old)));
                seen.set(std::fs::write(&target, "LATE EDIT\n").is_ok());
            }
            None
        })));
    }
    let result = switch_branch_with_notices(&native(), &location, "t", &Cancel::new());
    set_failpoint(None);
    drop((held, unreadable));
    let ours = classify(result.map(|_| ()));
    let git_after = state(&g);
    let ours_after = state(&n);

    let mut problems = Vec::new();
    // (a) nothing that lived only in the working folder or the index is lost, unless Git removed it too
    let lost: Vec<&u64> = before
        .bag
        .iter()
        .filter(|c| {
            !kept_by_commits.contains(c)
                && git_after.bag.contains(c)
                && !ours_after.bag.contains(c)
                && !(late.get() && replaced.get() == Some(**c))
        })
        .collect();
    if !lost.is_empty() {
        let paths: Vec<&String> =
            before.files.keys().filter(|p| ours_after.files.get(*p) != before.files.get(*p)).collect();
        let folder_became_file = before.files.iter().any(|(p, kind)| {
            kind == "dir" && ours_after.files.get(p).is_some_and(|after| after != "dir")
                || kind == "dir"
                    && !ours_after.files.contains_key(p)
                    && ours_after.files.keys().any(|k| fold(k) == fold(p))
        });
        let other_spelling = before.files.keys().any(|p| {
            !ours_after.files.contains_key(p) && ours_after.files.keys().any(|k| k != p && fold(k) == fold(p))
        });
        let hint = format!(
            "{}{}",
            if folder_became_file { " [a folder became a file: N1]" } else { "" },
            if other_spelling { " [another spelling of a name: N2/N3]" } else { "" }
        );
        problems.push(format!("(a) {} contents are gone{hint}, paths changed: {:?}", lost.len(), paths));
    }
    match &ours {
        Outcome::Done if late.get() => {
            // a file saved between the proof and the write stays as it was saved, whatever the switch brings
            let path = round.late_edit.clone().unwrap();
            let saved = format!("file {} {:016x}", "LATE EDIT\n".len(), hash_bytes(b"LATE EDIT\n"));
            // the save went to whichever spelling the disk has (a case-insensitive disk finds the file by either)
            let found = ours_after.files.get(&path).or_else(|| {
                ours_after.files.iter().find(|(k, _)| fold(k.as_str()) == fold(path.as_str())).map(|(_, v)| v)
            });
            if found != Some(&saved) {
                problems.push(format!("(a) the late edit of {path} was lost: {:?}", found));
            }
            if !oracle.ok() {
                problems.push(format!("(b) ours succeeded where Git refused: {}", oracle.text().trim()));
            }
        }
        Outcome::Done => {
            common::cache_tree::assert_next_commit(&n, |d| {
                let done = native().commit(&location_of(d), "next", None, None, &sgd_core::Cancel::new());
                done.map_err(|error| format!("{error:#}"))
            });
            // (b) equal to Git's
            if !oracle.ok() {
                problems.push(format!("(b) ours succeeded where Git refused: {}", oracle.text().trim()));
            }
            if git_after.head != ours_after.head {
                problems.push(format!("(b) HEAD {:?} against Git's {:?}", ours_after.head, git_after.head));
            }
            let (git_index, our_index) = (index_text(&g), index_text(&n));
            if git_index != our_index {
                problems.push(format!("(b) index differs:\n--- git\n{git_index}\n--- ours\n{our_index}"));
            }
            if git_after.files != ours_after.files {
                let all: BTreeSet<&String> = git_after.files.keys().chain(ours_after.files.keys()).collect();
                let differing: Vec<String> = all
                    .into_iter()
                    .filter(|p| git_after.files.get(*p) != ours_after.files.get(*p))
                    .map(|p| format!("{p}: git {:?} ours {:?}", git_after.files.get(p), ours_after.files.get(p)))
                    .collect();
                problems.push(format!("(b) files differ: {}", differing.join("; ")));
            }
        }
        _ => {
            // (c) a refusal changes nothing
            let same = before.head == ours_after.head
                && before.refs == ours_after.refs
                && before.index_bytes == ours_after.index_bytes
                && before.config == ours_after.config
                && before.files == ours_after.files
                && before.reflogs == ours_after.reflogs;
            if !same {
                let changed: Vec<String> = before
                    .files
                    .keys()
                    .chain(ours_after.files.keys())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .filter(|p| before.files.get(*p) != ours_after.files.get(*p))
                    .cloned()
                    .collect();
                problems.push(format!(
                    "(c) a refusal ({ours:?}) changed things: head {} refs {} index {} files {changed:?}",
                    before.head != ours_after.head,
                    before.refs != ours_after.refs,
                    before.index_bytes != ours_after.index_bytes
                ));
            }
            if let Outcome::Partial(text) = &ours {
                problems.push(format!("(c) a partial write in the generated cases: {text}"));
            }
            if let Outcome::Other(text) = &ours {
                problems.push(format!("(c) an error that is neither a refusal nor Git's own: {text}"));
            }
        }
    }
    let show = |tree: &Tree| -> String {
        tree.iter()
            .map(|(path, node)| match node {
                Node::Blob { .. } => path.clone(),
                Node::Link(_) => format!("{path}@link"),
                Node::Gitlink(_) => format!("{path}@sub"),
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    let description = format!(
        "ignorecase={} autocrlf={} | main[{}] topic[{}] | {} | git: {} | ours: {:?}",
        round.ignorecase,
        round.autocrlf,
        show(&main),
        show(&topic),
        round.notes.join("; "),
        oracle.text().trim(),
        ours
    );
    Some((round, Verdict { problems, git_ok: oracle.ok(), ours }, description))
}

fn git_ok_msg(dir: &Path, args: &[&str]) -> Result<(), String> {
    let out = git_try(dir, args);
    if out.ok() { Ok(()) } else { Err(format!("git {}: {}", args.join(" "), out.text())) }
}

fn location_of(dir: &Path) -> sgd_core::RepositoryLocation {
    native().open(dir).expect("open the fixture")
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
fn a_generated_switch_loses_nothing_and_matches_git() {
    let seed = env_u64("SGD_GEN_SEED", 20_261_216);
    let rounds = env_u64("SGD_GEN_ROUNDS", 30);
    let threads = env_u64("SGD_GEN_THREADS", 1).max(1);
    let only = std::env::var("SGD_GEN_ONLY").ok().and_then(|v| v.parse::<u64>().ok());
    let expect_failures = std::env::var("SGD_GEN_EXPECT_FAILURES").is_ok();
    println!("seed {seed}, rounds {rounds}, threads {threads}");
    let next = std::sync::atomic::AtomicU64::new(0);
    let results: std::sync::Mutex<Vec<RoundResult>> = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let index = match only {
                        Some(one) => {
                            if next.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                                break;
                            }
                            one
                        }
                        None => {
                            let at = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            if at >= rounds {
                                break;
                            }
                            at
                        }
                    };
                    if let Some((_, verdict, description)) = one_round(seed, index) {
                        results.lock().unwrap().push((
                            index,
                            verdict.git_ok,
                            verdict.ours,
                            verdict.problems,
                            description,
                        ));
                    }
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|r| r.0);
    let (mut skipped, mut both_ok, mut both_refuse, mut git_only, mut ours_only) = (0, 0, 0, 0, 0);
    let mut reasons: BTreeMap<String, u64> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    for (index, git_ok, ours, problems, description) in results {
        if description.starts_with("skipped") {
            skipped += 1;
            continue;
        }
        match (git_ok, &ours) {
            (true, Outcome::Done) => both_ok += 1,
            (false, Outcome::Done) => ours_only += 1,
            (true, other) => {
                git_only += 1;
                let key = match other {
                    Outcome::Unsupported(reason) => format!("refused: {reason}"),
                    Outcome::Conflict(text) => {
                        if std::env::var("SGD_GEN_SHOW_CONFLICTS").is_ok() {
                            println!(
                                "CONFLICT seed {seed} round {index}: {}\n    {description}",
                                text.lines().take(3).collect::<Vec<_>>().join(" | ")
                            );
                        }
                        "refused: Git-style conflict where Git succeeds".to_string()
                    }
                    Outcome::Partial(_) => "partial write".to_string(),
                    _ => "other error".to_string(),
                };
                *reasons.entry(key).or_default() += 1;
            }
            (false, _) => both_refuse += 1,
        }
        if !problems.is_empty() {
            failures.push(format!("seed {seed} round {index}: {}\n    {description}", problems.join("\n    ")));
        }
    }
    println!(
        "EVIDENCE|generated switch seed {seed}|rounds {rounds}; skipped {skipped}; both succeed {both_ok}; both refuse {both_refuse}; \
         git succeeds and ours refuses {git_only}; ours succeeds and git refuses {ours_only}; violations {}",
        failures.len()
    );
    for (reason, count) in &reasons {
        println!("EVIDENCE|generated switch seed {seed}: git succeeds, ours refuses|{count} x {reason}");
    }
    for failure in &failures {
        println!("VIOLATION {failure}");
    }
    if expect_failures {
        assert!(!failures.is_empty(), "the generator was expected to find a defect and found none");
    } else {
        assert!(failures.is_empty(), "{} violations; the first:\n{}", failures.len(), failures[0]);
    }
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
