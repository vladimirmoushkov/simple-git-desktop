//! The four kinds of repository Git makes (references in files or in a reftable, SHA-1 or SHA-256 object ids), all with
//! the same history, and Git's answers about them. A test binary takes it next to the common helpers:
//!
//! ```ignore
//! mod common;
//! #[path = "common/formats.rs"]
//! mod formats;
//!
//! for kind in formats::Kind::ALL {
//!     let ours = formats::make(kind, "commit_ours");
//!     let theirs = formats::make(kind, "commit_theirs"); // the same repository again: same ids, same times
//!     // the engine writes in ours.repo, Git in theirs.repo (`formats::git_at`, for the same time), then:
//!     assert_eq!(ours.answers(), theirs.answers());
//!     formats::verify(&ours.repo);
//! }
//! ```
//!
//! - [`make`] gives the standard fixture (its content is described at [`Fixture`]), [`import`] one with the test's own
//!   fast-import stream, [`init`] an empty repository (a bare one for a server, for example).
//! - The readers ([`log`], [`status`], [`refs`], [`worktrees`], [`reflogs`], [`index`]) return Git's own output for the
//!   checkout they are given; [`verify`] panics with Git's words when `fsck` or `refs verify` finds something.
//! - [`Fixture::neutral`] replaces every object id by a name that depends on the object's content only, so texts of a
//!   SHA-1 and of a SHA-256 repository can be compared. [`Fixture::answers`] is all readers for all checkouts, neutral.
//! - [`snapshot`] is every file with its bytes and its time, for "refused, and nothing changed".
//!
//! Everything is in a [`Sandbox`] (temporary, deleted when the fixture is dropped) and runs with the private
//! configuration of `common`. Nothing here uses the engine or libgit2, so it is the same for every libgit2 version.
#![allow(dead_code)]

use crate::common::{self, Sandbox, run, run_with};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::OnceLock;
use std::time::SystemTime;

/// How a repository keeps its references, and which object ids it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    FilesSha1,
    FilesSha256,
    ReftableSha1,
    ReftableSha256,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::FilesSha1, Kind::FilesSha256, Kind::ReftableSha1, Kind::ReftableSha256];

    /// `git init --object-format=…`, and the value of `extensions.objectFormat`.
    pub fn object_format(self) -> &'static str {
        if self.is_sha256() { "sha256" } else { "sha1" }
    }

    /// `git init --ref-format=…`, and the value of `extensions.refStorage`.
    pub fn ref_format(self) -> &'static str {
        if self.is_reftable() { "reftable" } else { "files" }
    }

    pub fn is_sha256(self) -> bool {
        matches!(self, Kind::FilesSha256 | Kind::ReftableSha256)
    }

    pub fn is_reftable(self) -> bool {
        matches!(self, Kind::ReftableSha1 | Kind::ReftableSha256)
    }

    /// The length of an object id in text: 40 or 64.
    pub fn hex_len(self) -> usize {
        if self.is_sha256() { 64 } else { 40 }
    }
}

/// One repository of a kind. The standard one ([`make`]) has:
///
/// - `repo`, the main working folder, on `main`, with changes: `notes.txt` staged, `src/code.txt` changed and not
///   staged, `docs/größe.txt` deleted, `new file ü.txt` untracked. Two stashes, the older one with an untracked file.
/// - `side`, a clean linked worktree on the branch `side`.
/// - `stopped`, a linked worktree on the branch `picked` (at `main`), where a cherry-pick of `side~1` stopped on a
///   conflict in `shared.txt`.
/// - `detached`, a clean linked worktree without a branch, locked with a reason.
/// - History (in a pack): two authors, a merge, a merge of three parents, a rename, an executable file, a binary file.
///   The branch `odd-names` has paths Git quotes that Windows cannot check out (a tab, double quotes) and a link.
///   Branches `main`, `side`, `picked`, `feature/größe`, `odd-names`; the tags `v1.0` (annotated) and `light`.
/// - A remote `origin` with `refs/remotes/origin/main` two merges behind `main` (its upstream) and `origin/HEAD`. Its
///   address is `../origin.git`, a folder of the sandbox that is there only if the test makes it.
///
/// A fixture of [`import`] has `repo` only: the other three folders are not made.
pub struct Fixture {
    pub kind: Kind,
    /// The folder that holds everything; a test may put more into it.
    pub sandbox: Sandbox,
    pub repo: PathBuf,
    pub side: PathBuf,
    pub stopped: PathBuf,
    pub detached: PathBuf,
}

/// The time of the first commit of the stream; the Git commands after it have the times of [`date`].
const EPOCH: u64 = 1_600_000_000;

/// The line the branches `main` and `side` change differently.
const SHARED: &str = "one\ntwo\nthree\nfour\nfive\n";

/// The time for the `step`th Git command after the import (from 1): fixed, so that two fixtures have the same ids and
/// logs. The steps below 100 are the fixture's own.
fn date(step: u64) -> String {
    format!("{} +0000", EPOCH + 100_000 + step * 60)
}

/// An empty repository of the kind at `path`, on `main`; `options` are more options for `git init` (`--bare`).
pub fn init(kind: Kind, path: &Path, options: &[&str]) {
    static CHECKED: OnceLock<()> = OnceLock::new();
    CHECKED.get_or_init(|| common::require_git_at_least(2, 56));
    std::fs::create_dir_all(path).expect("create the repository folder");
    let (objects, refs) =
        (format!("--object-format={}", kind.object_format()), format!("--ref-format={}", kind.ref_format()));
    let mut args = vec!["init", "--quiet", "--initial-branch=main", &objects, &refs];
    args.extend(options);
    run(path, &args);
    configure(path, "[core]\n\tautocrlf = false\n\tsafecrlf = false\n");
}

/// Adds the lines to the repository's configuration file.
fn configure(path: &Path, lines: &str) {
    let folder = path.join(".git");
    let config = if folder.is_dir() { folder } else { path.to_path_buf() }.join("config");
    let mut file = std::fs::OpenOptions::new().append(true).open(config).expect("open the configuration");
    file.write_all(lines.as_bytes()).expect("write the configuration");
}

/// A repository of the kind with the history of a `git fast-import` stream (`refs/heads/main` is checked out). The
/// history is in one pack and the references are packed, so what is written later is beside them.
pub fn import(kind: Kind, name: &str, stream: &str) -> Fixture {
    let fixture = place(kind, name);
    let repo = &fixture.repo;
    init(kind, repo, &[]);
    // (without `core.protectNTFS=false` Git for Windows refuses the names that Windows cannot check out)
    let settings = ["-c", "fastimport.unpackLimit=1", "-c", "core.protectNTFS=false"];
    let import = ["fast-import", "--quiet", "--done", "--date-format=raw"];
    let output = git_output(repo, 1, Some(stream), &[settings, import].concat());
    assert!(output.status.success(), "git fast-import: {}", String::from_utf8_lossy(&output.stderr));
    run(repo, &["pack-refs", "--all"]);
    git_at(2, repo, &["reset", "--quiet", "--hard", "main"]);
    fixture
}

/// A new sandbox and the paths of a fixture in it; nothing is made there yet.
fn place(kind: Kind, name: &str) -> Fixture {
    let sandbox = Sandbox::new(&format!("{name}-{}-{}", kind.ref_format(), kind.object_format()));
    let at = |folder: &str| sandbox.path(&[folder]);
    let (repo, side, stopped, detached) = (at("repo"), at("side"), at("stopped"), at("detached"));
    Fixture { kind, sandbox, repo, side, stopped, detached }
}

/// The standard repository of the kind (see [`Fixture`]); `name` is the test's. Two calls give the same ids, logs and
/// files, whatever the time, so a second call makes the twin.
///
/// Git builds it once for each kind and test binary (some thirty processes); every call writes those files into a new
/// sandbox, with the folder's name replaced where Git keeps it, and lets Git take the new files' times into the indexes.
pub fn make(kind: Kind, name: &str) -> Fixture {
    static BUILT: [OnceLock<Vec<Stored>>; 4] = [const { OnceLock::new() }; 4];
    let stored = BUILT[kind as usize].get_or_init(|| store(&build(kind)));
    let fixture = place(kind, name);
    let root = slashed(&fixture.sandbox.root);
    for file in stored {
        let path = fixture.sandbox.root.join(&file.path);
        let Some(bytes) = &file.bytes else {
            std::fs::create_dir_all(&path).expect("create a folder");
            continue;
        };
        let bytes = if file.names_the_root {
            std::str::from_utf8(bytes).expect("a path is text").replace(ROOT, &root).into_bytes()
        } else {
            bytes.clone()
        };
        std::fs::write(&path, bytes).expect("write a file");
        std::fs::set_permissions(&path, file.permissions.clone()).expect("set a file's permissions");
    }
    for checkout in fixture.checkouts() {
        // (exit 1: it names the files that are changed, which stay so)
        let output = git_output(checkout, 0, None, &["update-index", "-q", "--refresh"]);
        assert!(matches!(output.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&output.stderr));
    }
    fixture
}

/// A file or folder (no bytes) of a built fixture, by its path in the sandbox.
struct Stored {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
    /// One of the two files that link a worktree and its Git directory: [`ROOT`] stands for the sandbox in it.
    names_the_root: bool,
    permissions: std::fs::Permissions,
}

const ROOT: &str = "<root>";

fn slashed(path: &Path) -> String {
    path.to_str().expect("a UTF-8 path").replace('\\', "/")
}

fn store(fixture: &Fixture) -> Vec<Stored> {
    let root = &fixture.sandbox.root;
    // (in the order of the paths: a folder comes before what is in it)
    let store = |(path, (_, bytes)): (PathBuf, (SystemTime, Option<Vec<u8>>))| {
        let permissions = std::fs::metadata(&path).expect("a file's metadata").permissions();
        let mut stored =
            Stored { path: path.strip_prefix(root).unwrap().to_path_buf(), bytes, names_the_root: false, permissions };
        if let Some(bytes) = &mut stored.bytes
            && path.file_name().is_some_and(|name| name == ".git" || name == "gitdir")
        {
            let text = std::str::from_utf8(bytes).expect("a path is text").replace(&slashed(root), ROOT);
            assert!(text.contains(ROOT), "{} does not name the folder: {text}", path.display());
            *bytes = text.into_bytes();
            stored.names_the_root = true;
        }
        stored
    };
    snapshot(root).into_iter().map(store).collect()
}

fn build(kind: Kind) -> Fixture {
    let fixture = import(kind, "formats_build", &standard_stream());
    let Fixture { sandbox, repo, side, stopped, detached, .. } = &fixture;
    let text = |path: &Path| path.to_str().expect("a UTF-8 path").to_string();
    configure(
        repo,
        "[remote \"origin\"]\n\turl = ../origin.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\
         [branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n",
    );
    git_at(3, repo, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);

    git_at(4, repo, &["worktree", "add", "--quiet", &text(side), "side"]);
    git_at(5, repo, &["worktree", "add", "--quiet", "-b", "picked", &text(stopped), "main"]);
    let lock = ["worktree", "add", "--quiet", "--detach", "--lock", "--reason", "on a drive that is away"];
    git_at(6, repo, &[&lock[..], &[&text(detached), "main~1"]].concat());
    stop_cherry_pick(stopped);

    sandbox.write(repo, "notes.txt", "notes of the first stash\n");
    sandbox.write(repo, "stashed.txt", "untracked, in the first stash\n");
    git_at(8, repo, &["stash", "push", "--quiet", "--include-untracked", "-m", "the first stash"]);
    sandbox.write(repo, "src/code.txt", "code of the second stash\n");
    run(repo, &["add", "src/code.txt"]);
    git_at(9, repo, &["stash", "push", "--quiet", "-m", "the second stash"]);

    sandbox.write(repo, "notes.txt", "notes\nstaged\n");
    run(repo, &["add", "notes.txt"]);
    sandbox.write(repo, "src/code.txt", &format!("{}not staged\n", code()));
    std::fs::remove_file(repo.join("docs/größe.txt")).expect("delete a tracked file");
    sandbox.write(repo, "new file ü.txt", "untracked\n");
    fixture
}

/// Starts a cherry-pick of `side~1` in a clean checkout of `main`'s history; it stops on a conflict in `shared.txt`.
pub fn stop_cherry_pick(checkout: &Path) {
    let output = git_output(checkout, 7, None, &["cherry-pick", "side~1"]);
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(output.status.code(), Some(1), "{text}{}", String::from_utf8_lossy(&output.stderr));
    assert!(text.contains("CONFLICT (content): Merge conflict in shared.txt"), "{text}");
}

/// Git in `checkout` at a fixed time (`step` minutes after the fixture's last one, from 100 for a test's own steps), so
/// that the same command in two fixtures gives the same ids. Panics with Git's error, as `common::run`.
pub fn git_at(step: u64, checkout: &Path, args: &[&str]) -> String {
    let date = date(step);
    run_with(&[("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)], checkout, args)
}

/// Git's exit and raw output, for what the common helpers do not give: a failure that is expected, bytes, input with a
/// fixed time.
pub fn git_output(folder: &Path, step: u64, input: Option<&str>, args: &[&str]) -> Output {
    let temp = std::fs::canonicalize(std::env::temp_dir()).expect("the temporary folder");
    assert!(common::guard_allows(folder, args, &temp), "refusing to run Git in {}", folder.display());
    let mut command = common::command();
    command
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .env("GIT_AUTHOR_DATE", date(step))
        .env("GIT_COMMITTER_DATE", date(step))
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("start git");
    if let Some(input) = input {
        // (an early exit of Git closes the pipe: its error is in the output)
        let _ = child.stdin.take().expect("stdin").write_all(input.as_bytes());
    }
    child.wait_with_output().expect("wait for git")
}

// ---- Git's answers ----

/// Every commit any reference reaches, newest first: id, parents, tree, author, committer, times, decoration, message.
pub fn log(checkout: &Path) -> String {
    let format = "--format=%H%n  parents %P%n  tree %T%n  %an <%ae> %ad%n  %cn <%ce> %cd%n  refs %D%n%w(0,4,4)%B";
    run(checkout, &["log", "--all", "--topo-order", "--date=raw", "--decorate=full", format])
}

/// `status --porcelain=v2`, with the branch and stash headers and every untracked file.
pub fn status(checkout: &Path) -> String {
    run(checkout, &["status", "--porcelain=v2", "--branch", "--show-stash", "--untracked-files=all"])
}

/// Every reference with its type, id, symbolic target and the object a tag points at, with `HEAD`, `ORIG_HEAD`,
/// `CHERRY_PICK_HEAD` and `AUTO_MERGE` of this checkout (Git never lists `MERGE_HEAD` and `FETCH_HEAD`: always files).
pub fn refs(checkout: &Path) -> String {
    let format = "--format=%(refname) %(objecttype) %(objectname) [%(symref)] [%(*objectname)]";
    run(checkout, &["for-each-ref", "--include-root-refs", format])
}

/// `worktree list --porcelain`: paths, HEADs, branches, locks.
pub fn worktrees(checkout: &Path) -> String {
    run(checkout, &["worktree", "list", "--porcelain"])
}

/// Every entry of every log: reference and time, new id, who, message. The logs of the other checkouts' `HEAD` are in it.
pub fn reflogs(checkout: &Path) -> String {
    run(checkout, &["reflog", "show", "--all", "--date=raw", "--format=%gD %H %gn <%ge> %gs"])
}

/// `ls-files --stage`: modes, ids, stages (the conflict's too) and paths of the index.
pub fn index(checkout: &Path) -> String {
    run(checkout, &["ls-files", "--stage"])
}

/// `fsck --strict` and `refs verify --strict` find nothing (it panics with Git's words).
pub fn verify(checkout: &Path) {
    run(checkout, &["fsck", "--strict", "--no-dangling", "--no-progress"]);
    run(checkout, &["refs", "verify", "--strict"]);
}

impl Fixture {
    /// The checkouts that are there: the main one, then the linked ones.
    pub fn checkouts(&self) -> Vec<&Path> {
        [&self.repo, &self.side, &self.stopped, &self.detached]
            .into_iter()
            .filter(|folder| folder.join(".git").exists())
            .map(PathBuf::as_path)
            .collect()
    }

    /// Everything the readers say about every checkout, [`neutral`](Self::neutral): the same for two fixtures with the
    /// same content, of whatever kind.
    pub fn answers(&self) -> String {
        type Reader = fn(&Path) -> String;
        let shared: [(&str, Reader); 3] = [("log", log), ("worktrees", worktrees), ("reflogs", reflogs)];
        let own: [(&str, Reader); 3] = [("status", status), ("refs", refs), ("index", index)];
        let mut text = String::new();
        for (name, read) in shared {
            text.push_str(&format!("== {name}\n{}\n", read(&self.repo)));
        }
        for checkout in self.checkouts() {
            let folder = checkout.file_name().expect("a folder name").to_string_lossy();
            for (name, read) in own {
                text.push_str(&format!("== {folder}: {name}\n{}\n", read(checkout)));
            }
        }
        self.neutral(&text)
    }

    /// `text` with every object id, also a short one of 7 digits or more, replaced by a name made from the object's
    /// type and content (`<commit 0f3a…>`; ids inside the content are replaced first, so it is the same for SHA-1 and
    /// SHA-256), the zero id by `<none>` and the sandbox's folder by `<root>`. It reads every object: for small
    /// repositories only.
    pub fn neutral(&self, text: &str) -> String {
        let mut names = Names { hex_len: self.kind.hex_len(), objects: objects(&self.repo), done: BTreeMap::new() };
        let text = String::from_utf8(names.replace(text.as_bytes())).expect("still UTF-8");
        let root = &self.sandbox.root;
        text.replace(&slashed(root), ROOT).replace(root.to_str().expect("a UTF-8 path"), ROOT)
    }
}

/// Every object of the repository: id, type and content.
fn objects(checkout: &Path) -> BTreeMap<String, (String, Vec<u8>)> {
    let output = git_output(checkout, 0, None, &["cat-file", "--batch-all-objects", "--batch"]);
    assert!(output.status.success(), "git cat-file: {}", String::from_utf8_lossy(&output.stderr));
    let (mut rest, mut objects) = (&output.stdout[..], BTreeMap::new());
    while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
        let header = std::str::from_utf8(&rest[..end]).expect("a header is text");
        let [id, kind, size] = header.split(' ').collect::<Vec<_>>()[..] else { panic!("cat-file said {header:?}") };
        let content = end + 1..end + 1 + size.parse::<usize>().expect("a size");
        objects.insert(id.to_string(), (kind.to_string(), rest[content.clone()].to_vec()));
        rest = &rest[content.end + 1..];
    }
    objects
}

struct Names {
    hex_len: usize,
    objects: BTreeMap<String, (String, Vec<u8>)>,
    done: BTreeMap<String, String>,
}

impl Names {
    /// The name of the one object whose id starts with `hex`.
    fn of(&mut self, hex: &str) -> Option<String> {
        if hex.len() == self.hex_len && hex.bytes().all(|byte| byte == b'0') {
            return Some("<none>".to_string());
        }
        let mut found = self.objects.range(hex.to_string()..).take_while(|(id, _)| id.starts_with(hex));
        let (id, (kind, content)) = found.next()?;
        if found.next().is_some() {
            return None;
        }
        let (id, kind, content) = (id.clone(), kind.clone(), content.clone());
        if let Some(name) = self.done.get(&id) {
            return Some(name.clone());
        }
        let plain = if kind == "tree" { self.tree(&content) } else { self.replace(&content) };
        // FNV-1a: enough to tell a few hundred objects apart, and the same on every system
        let hash = plain
            .iter()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3));
        let name = format!("<{kind} {hash:016x}>");
        self.done.insert(id, name.clone());
        Some(name)
    }

    /// A tree's entries (`<mode> <name>\0<raw id>`) with the ids replaced.
    fn tree(&mut self, mut rest: &[u8]) -> Vec<u8> {
        let mut plain = Vec::new();
        while let Some(end) = rest.iter().position(|byte| *byte == 0) {
            let (entry, after) = rest.split_at(end + 1);
            let (raw, next) = after.split_at(self.hex_len / 2);
            let id = hex(raw);
            plain.extend_from_slice(entry);
            plain.extend_from_slice(self.of(&id).unwrap_or(id).as_bytes());
            rest = next;
        }
        plain
    }

    /// `text` with every word of hexadecimal digits that is an object's id, or the start of one, replaced.
    fn replace(&mut self, text: &[u8]) -> Vec<u8> {
        let mut plain = Vec::with_capacity(text.len());
        let mut rest = text;
        while !rest.is_empty() {
            let word = rest.iter().take_while(|byte| byte.is_ascii_alphanumeric()).count();
            if word == 0 {
                plain.push(rest[0]);
                rest = &rest[1..];
                continue;
            }
            let (digits, next) = rest.split_at(word);
            let is_id = (7..=self.hex_len).contains(&word)
                && digits.iter().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
            let name = is_id.then(|| std::str::from_utf8(digits).expect("ASCII")).and_then(|digits| self.of(digits));
            plain.extend_from_slice(name.as_deref().map_or(digits, str::as_bytes));
            rest = next;
        }
        plain
    }
}

/// Bytes as Git writes an id.
pub fn hex(raw: &[u8]) -> String {
    raw.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Every file and folder below `folder` (the Git directory too) with its time and, for a file, its bytes. Equal before
/// and after means that nothing was written, not even the same bytes again.
pub fn snapshot(folder: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).expect("list a folder") {
            let path = entry.expect("an entry").path();
            let metadata = std::fs::symlink_metadata(&path).expect("an entry's metadata");
            let bytes = metadata.is_file().then(|| std::fs::read(&path).expect("read a file"));
            if metadata.is_dir() {
                open.push(path.clone());
            }
            found.insert(path, (metadata.modified().expect("a time"), bytes));
        }
    }
    found
}

// ---- The standard history ----

fn code() -> String {
    (1..=20).map(|line| format!("line {line}\n")).collect()
}

/// The standard history as a `git fast-import` stream. The commits, by mark:
///
/// ```text
/// 1 -- 2 -- 5 -- 7 -- 10 -- 11   main; origin/main is 5; the tag v1.0 is on 7, light on 2
///      |\       /     /
///      | \---- 6     /             feature/größe
///      |\           /
///      | \---- 8, 9                (two commits, both on 2)
///       \----- 3 -- 4              side; 3 conflicts with 5
/// ```
///
/// 12 (`odd-names`) is on 1; 11 renames a file.
fn standard_stream() -> String {
    let mut stream = Stream::default();
    let first = [
        ("100644", "notes.txt", "notes\n"),
        ("100644", "shared.txt", SHARED),
        ("100644", "src/code.txt", &code()),
        ("100644", "docs/größe.txt", "a name Git quotes\n"),
        ("100644", "with space.txt", "a name with a space\n"),
        ("100644", "data.bin", "\0\u{1}\u{2}binary\0"),
        ("100755", "run.sh", "#!/bin/sh\necho run\n"),
    ];
    stream.commit(1, "refs/heads/main", &[], "Start the project\n", &first);
    let body = "Describe the second step\n\nThe body has two paragraphs, and\na line that goes on.\n\nReviewed-by: Bo <bo@example.com>\n";
    stream.commit(2, "refs/heads/main", &[1], body, &[("100644", "notes.txt", "notes\nmore notes\n")]);
    let line = |text: &str| SHARED.replace("three", text);
    let shared = line("three, as side has it");
    stream.commit(3, "refs/heads/side", &[2], "Side: change the shared line\n", &[("100644", "shared.txt", &shared)]);
    stream.commit(4, "refs/heads/side", &[3], "Side: add a file\n", &[("100644", "side.txt", "side\n")]);
    let shared = line("three, as main has it");
    stream.commit(5, "refs/heads/main", &[2], "Main: change the shared line\n", &[("100644", "shared.txt", &shared)]);
    stream.commit(6, "refs/heads/feature/größe", &[2], "Größe ändern\n", &[("100644", "docs/neu.txt", "neu\n")]);
    let merged = [("100644", "docs/neu.txt", "neu\n")];
    stream.commit(7, "refs/heads/main", &[5, 6], "Merge branch 'feature/größe'\n", &merged);
    // (no branch keeps these two: only the merge of three reaches them)
    stream.commit(8, "refs/heads/main", &[2], "Three: the first\n", &[("100644", "three/a.txt", "a\n")]);
    stream.commit(9, "refs/heads/main", &[2], "Three: the second\n", &[("100644", "three/b.txt", "b\n")]);
    let merged = [("100644", "three/a.txt", "a\n"), ("100644", "three/b.txt", "b\n")];
    stream.commit(10, "refs/heads/main", &[7, 8, 9], "Merge three lines of work\n", &merged);
    stream.commit(11, "refs/heads/main", &[10], "Rename a file\n", &[("R", "with space.txt", "renamed file.txt")]);
    let odd = [
        ("100644", "\"tab\\there.txt\"", "a tab\n"),
        ("100644", "\"say \\\"hello\\\".txt\"", "double quotes\n"),
        ("100644", "日本語/ファイル.txt", "no Latin letter\n"),
        ("120000", "link", "notes.txt"),
    ];
    stream.commit(12, "refs/heads/odd-names", &[1], "Names Git quotes\n", &odd);
    stream.text.push_str("reset refs/remotes/origin/main\nfrom :5\n\nreset refs/tags/light\nfrom :2\n\n");
    let message = "Version 1.0\n\nThe first one.\n";
    stream.text.push_str(&format!("tag v1.0\nfrom :7\ntagger Ada Example <ada@example.com> {} +0100\n", EPOCH + 5_000));
    stream.data(message);
    stream.text.push_str("done\n");
    stream.text
}

#[derive(Default)]
struct Stream {
    text: String,
}

impl Stream {
    fn data(&mut self, content: &str) {
        self.text.push_str(&format!("data {}\n{content}\n", content.len()));
    }

    /// A commit with the first parent's files and `files` changed: (mode, path, content), or ("R", from, to).
    fn commit(&mut self, mark: u64, branch: &str, parents: &[u64], message: &str, files: &[(&str, &str, &str)]) {
        let time = EPOCH + mark * 600;
        self.text.push_str(&format!(
            "commit {branch}\nmark :{mark}\nauthor Ada Example <ada@example.com> {time} +0100\n\
             committer Bo Müller <bo@example.com> {} -0330\n",
            time + 60
        ));
        self.data(message);
        for (at, parent) in parents.iter().enumerate() {
            self.text.push_str(&format!("{} :{parent}\n", if at == 0 { "from" } else { "merge" }));
        }
        for (mode, path, content) in files {
            if *mode == "R" {
                self.text.push_str(&format!("R \"{path}\" \"{content}\"\n"));
            } else {
                self.text.push_str(&format!("M {mode} inline {path}\n"));
                self.data(content);
            }
        }
        self.text.push('\n');
    }
}
