//! Whether the cache of trees in an index (its `TREE` extension) tells the truth: every node that is marked valid must hold
//! the number of entries below its folder and the id of the tree that they give. An engine that believes a wrong node
//! commits old content without a word (artifacts/nogit/design/tree-cache-behaviour.md).
//!
//! Its own reader of the file format (gitformat-index) and its own hashing, so that it shares no mistake with the engine.

use sha1::Digest;
use std::path::{Path, PathBuf};

struct Entry {
    path: Vec<u8>,
    mode: u32,
    id: Vec<u8>,
    /// At a stage above 0, or added with `git add -N`: no tree can hold it.
    in_no_tree: bool,
}

struct Node {
    /// The folder with a slash at its end; empty for the root.
    folder: Vec<u8>,
    entries: i64,
    id: Vec<u8>,
}

/// What a look at an index found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// How many nodes are marked valid.
    pub valid: usize,
    /// How many are not.
    pub invalid: usize,
    pub wrong: Vec<String>,
    /// For each line of `wrong` about another tree: the line, the tree that the node names, and what is in the index below it.
    others: Vec<(String, String, Vec<String>)>,
}

/// Looks at the index of the checkout `dir`. `None`: it has none, one that is damaged, or a split one (whose entries are in
/// another file).
pub fn look_at(dir: &Path) -> Option<Look> {
    look(&std::fs::read(git_folder(dir)?.join("index")).ok()?)
}

/// Fails when a valid node of the index of `dir` is wrong. The answer is how many valid nodes there were.
///
/// A tree of an early Git may give a file the mode 664. The index then says 644 and the node keeps that tree, in Git too. So a
/// tree that is not the one the entries give is read, and it is right when only such modes differ.
#[track_caller]
pub fn assert_right(dir: &Path) -> usize {
    let mut look = look_at(dir).unwrap_or_default();
    for (line, id, entries) in std::mem::take(&mut look.others) {
        if in_tree(dir, &id) == entries {
            look.wrong.retain(|wrong| *wrong != line);
        }
    }
    assert!(look.wrong.is_empty(), "the cache of trees in the index of {} is wrong: {:#?}", dir.display(), look.wrong);
    look.valid
}

/// Mode, id and path of each file of a tree, with the modes an index has.
fn in_tree(dir: &Path, id: &str) -> Vec<String> {
    let listed = super::run(dir, &["ls-tree", "-r", "-z", "--full-tree", id]);
    let line = |line: &str| {
        let (about, path) = line.split_once('\t').expect("a path");
        let mut about = about.split(' ');
        let mode = u32::from_str_radix(about.next().expect("a mode"), 8).expect("a number");
        let mode = match mode & 0o170000 {
            0o100000 => 0o100644 | (mode & 0o100) | (mode & 0o100) >> 3 | (mode & 0o100) >> 6,
            _ => mode,
        };
        format!("{mode:o} {} {path}", about.next_back().expect("an id"))
    };
    listed.split_terminator('\0').map(line).collect()
}

fn hex(id: &[u8]) -> String {
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn git_folder(dir: &Path) -> Option<PathBuf> {
    let git = dir.join(".git");
    if git.is_dir() {
        return Some(git);
    }
    let text = std::fs::read_to_string(&git).ok()?;
    Some(dir.join(text.strip_prefix("gitdir: ")?.trim_end()))
}

pub fn look(bytes: &[u8]) -> Option<Look> {
    let ends_with = |sum: &[u8]| bytes.len() > sum.len() && bytes.ends_with(sum);
    let sha256 = bytes.len() > 32 && ends_with(&sha2::Sha256::digest(&bytes[..bytes.len() - 32]));
    let (entries, nodes) = parse(bytes, if sha256 { 32 } else { 20 })?;
    let mut look = Look::default();
    for node in nodes {
        if node.entries < 0 {
            look.invalid += 1;
            continue;
        }
        look.valid += 1;
        let from = entries.partition_point(|entry| entry.path < node.folder);
        let below = &entries[from..];
        let below = &below[..below.iter().take_while(|entry| entry.path.starts_with(&node.folder)).count()];
        let name = String::from_utf8_lossy(&node.folder).into_owned();
        if below.len() as i64 != node.entries {
            look.wrong.push(format!("'{name}' has {} entries, the node says {}", below.len(), node.entries));
        } else if below.is_empty() && !node.folder.is_empty() {
            look.wrong.push(format!("'{name}' is a valid node of a folder that is not there"));
        } else if let Some(entry) = below.iter().find(|entry| entry.in_no_tree) {
            look.wrong.push(format!("'{name}' is valid and has {}", String::from_utf8_lossy(&entry.path)));
        } else if tree(below, node.folder.len(), sha256) != node.id {
            let line = format!("'{name}' has another tree than the node says");
            let entry = |entry: &Entry| {
                let path = String::from_utf8_lossy(&entry.path[node.folder.len()..]);
                format!("{:o} {} {path}", entry.mode, hex(&entry.id))
            };
            look.others.push((line.clone(), hex(&node.id), below.iter().map(entry).collect()));
            look.wrong.push(line);
        }
    }
    Some(look)
}

/// The id of the tree of `entries`, all below one folder whose name (with its slash) takes `cut` bytes.
fn tree(entries: &[Entry], cut: usize, sha256: bool) -> Vec<u8> {
    // (a sparse index has a whole folder as one entry, whose name ends with a slash)
    if let [only] = entries
        && only.path.len() == cut
        && cut > 0
    {
        return only.id.clone();
    }
    let mut text = Vec::new();
    let mut line = |mode: u32, name: &[u8], id: &[u8]| {
        text.extend_from_slice(format!("{mode:o} ").as_bytes());
        text.extend_from_slice(name);
        text.push(0);
        text.extend_from_slice(id);
    };
    let mut at = 0;
    while let Some(entry) = entries.get(at) {
        let rest = &entry.path[cut..];
        match rest.iter().position(|byte| *byte == b'/') {
            None => {
                line(entry.mode, rest, &entry.id);
                at += 1;
            }
            Some(slash) => {
                let folder = &entry.path[..cut + slash + 1];
                let count = entries[at..].iter().take_while(|entry| entry.path.starts_with(folder)).count();
                line(0o40000, &rest[..slash], &tree(&entries[at..at + count], folder.len(), sha256));
                at += count;
            }
        }
    }
    let head = format!("tree {}\0", text.len());
    if sha256 {
        sha2::Sha256::new().chain_update(head).chain_update(&text).finalize().to_vec()
    } else {
        sha1::Sha1::new().chain_update(head).chain_update(&text).finalize().to_vec()
    }
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The bytes up to `end`, which is stepped over.
fn up_to<'a>(bytes: &'a [u8], at: &mut usize, end: u8) -> Option<&'a [u8]> {
    let rest = bytes.get(*at..)?;
    let len = rest.iter().position(|byte| *byte == end)?;
    *at += len + 1;
    Some(&rest[..len])
}

fn parse(bytes: &[u8], id_len: usize) -> Option<(Vec<Entry>, Vec<Node>)> {
    if bytes.get(..4)? != b"DIRC" {
        return None;
    }
    let (version, count) = (number(bytes, 4)?, number(bytes, 8)?);
    let bytes = &bytes[..bytes.len().checked_sub(id_len)?];
    let mut entries: Vec<Entry> = Vec::new();
    let mut at = 12;
    for _ in 0..count {
        let start = at;
        let mode = number(bytes, at + 24)?;
        let id = bytes.get(at + 40..at + 40 + id_len)?.to_vec();
        at += 40 + id_len;
        let flags = number(bytes, at.checked_sub(2)?)? as u16;
        at += 2;
        let mut intent_to_add = false;
        if version >= 3 && flags & 0x4000 != 0 {
            intent_to_add = number(bytes, at.checked_sub(2)?)? & 0x2000 != 0;
            at += 2;
        }
        let path = if version == 4 {
            let mut strip = 0usize;
            loop {
                let byte = *bytes.get(at)?;
                at += 1;
                strip = (strip << 7) + usize::from(byte & 0x7f);
                if byte & 0x80 == 0 {
                    break;
                }
                strip += 1;
            }
            let before = entries.last().map_or(&[][..], |entry| &entry.path);
            let mut path = before.get(..before.len().checked_sub(strip)?)?.to_vec();
            path.extend_from_slice(up_to(bytes, &mut at, 0)?);
            path
        } else {
            let path = up_to(bytes, &mut at, 0)?.to_vec();
            // (one to eight zero bytes fill the entry up to a multiple of eight)
            at = start + (at - 1 - start + 8) / 8 * 8;
            path
        };
        entries.push(Entry { path, mode, id, in_no_tree: intent_to_add || flags & 0x3000 != 0 });
    }
    let mut nodes = Vec::new();
    while at + 8 <= bytes.len() {
        let (name, size) = (&bytes[at..at + 4], number(bytes, at + 4)? as usize);
        let content = bytes.get(at + 8..)?.get(..size)?;
        at += 8 + size;
        match name {
            b"link" => return None,
            b"TREE" if !content.is_empty() => read_node(content, &mut 0, b"", id_len, &mut nodes)?,
            _ => {}
        }
    }
    Some((entries, nodes))
}

fn read_node(bytes: &[u8], at: &mut usize, above: &[u8], id_len: usize, nodes: &mut Vec<Node>) -> Option<()> {
    let name = up_to(bytes, at, 0)?;
    let mut folder = above.to_vec();
    if !name.is_empty() {
        folder.extend_from_slice(name);
        folder.push(b'/');
    }
    let counts = std::str::from_utf8(up_to(bytes, at, b'\n')?).ok()?;
    let (entries, subfolders) = counts.split_once(' ')?;
    let (entries, subfolders) = (entries.parse::<i64>().ok()?, subfolders.parse::<usize>().ok()?);
    let id = bytes.get(*at..*at + if entries < 0 { 0 } else { id_len })?.to_vec();
    *at += id.len();
    nodes.push(Node { folder: folder.clone(), entries, id });
    for _ in 0..subfolders {
        read_node(bytes, at, &folder, id_len, nodes)?;
    }
    Some(())
}

/// `index` without its cache of trees.
fn without_trees(index: &[u8]) -> Vec<u8> {
    let sha256 = index.len() > 32 && index.ends_with(&sha2::Sha256::digest(&index[..index.len() - 32]));
    let end = index.len() - if sha256 { 32 } else { 20 };
    let Some(at) = index[..end].windows(4).rposition(|name| name == b"TREE") else { return index.to_vec() };
    let after = at + 8 + number(index, at + 4).expect("a size") as usize;
    let mut out = [&index[..at], &index[after..end]].concat();
    let sum = if sha256 { sha2::Sha256::digest(&out).to_vec() } else { sha1::Sha1::digest(&out).to_vec() };
    out.extend(sum);
    out
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_folder(&source, &target);
        } else if kind.is_file() {
            std::fs::copy(&source, &target).unwrap();
        } else {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&source).unwrap(), &target).unwrap();
        }
    }
}

/// Git in a copy that may lack objects: whether it ended well, and what it said.
fn ask_git(dir: &Path, args: &[&str]) -> (bool, String) {
    let mut command = std::process::Command::new(&super::environment().git);
    command.arg("-C").arg(dir).args(args).env("LC_ALL", "C").env("GIT_CONFIG_NOSYSTEM", "1");
    let output = command.output().expect("start git");
    let said = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8_lossy(&said).into_owned())
}

/// What `git fsck` finds.
fn faults(dir: &Path) -> Vec<String> {
    let (is_well, said) = ask_git(dir, &["fsck", "--full", "--no-dangling", "--no-progress"]);
    let mut found: Vec<String> = said.lines().map(str::to_string).collect();
    if !is_well && found.is_empty() {
        found.push("it failed without a word".to_string());
    }
    found
}

/// Commits what is staged in a copy of `dir`, by `commit`: a new file when there is nothing, and with conflicts what the files
/// hold. The commit has the tree that Git makes of the index, with what the index remembers of its trees and without it, and
/// `git fsck` finds nothing that it did not find before.
#[track_caller]
pub fn assert_next_commit(dir: &Path, commit: impl FnOnce(&Path) -> Result<(), String>) {
    assert_right(dir);
    let name = dir.file_name().expect("a name").to_string_lossy();
    let copy = dir.with_file_name(format!("{name}-committed"));
    let _ = std::fs::remove_dir_all(&copy);
    copy_folder(dir, &copy);
    // (a hook of the test may refuse a commit)
    super::run(&copy, &["config", "core.hooksPath", "no-hooks"]);
    // (where HEAD has a tree that is not in the store, Git cannot say it: those tests have something staged)
    let staged = ask_git(&copy, &["diff", "--cached", "--raw", "--no-ext-diff"]).1;
    if !super::run(&copy, &["ls-files", "--unmerged"]).is_empty() {
        super::run(&copy, &["add", "--all", "--force", "--sparse"]);
    } else if staged.is_empty() {
        std::fs::write(copy.join("next-commit.txt"), "next\n").unwrap();
        super::run(&copy, &["add", "--force", "--sparse", "next-commit.txt"]);
    }
    let index = git_folder(&copy).expect("a repository").join("index");
    let bytes = std::fs::read(&index).unwrap();
    let faults_before = faults(&copy);
    commit(&copy).unwrap_or_else(|error| panic!("{name}: the commit: {error}"));
    // (before Git writes a tree: that would put in what the commit left out. A repository that lacked an object may lack it
    // still.)
    let wrong: Vec<String> = faults(&copy).into_iter().filter(|line| !faults_before.contains(line)).collect();
    assert!(wrong.is_empty(), "{name}: git fsck after the commit: {wrong:#?}");
    let made = super::run(&copy, &["rev-parse", "HEAD^{tree}"]);
    let other = index.with_file_name("index-of-the-test");
    // (Git makes no tree of a file whose blob is missing: such an index can only be asked for the trees that it knows)
    let makes_trees = !faults_before.iter().any(|line| line.starts_with("missing blob"));
    let indexes = [("as it is", bytes.clone()), ("without its trees", without_trees(&bytes))];
    for (what, bytes) in indexes.into_iter().take(if makes_trees { 2 } else { 1 }) {
        std::fs::write(&other, bytes).unwrap();
        let tree = super::run_with(&[("GIT_INDEX_FILE", &other.to_string_lossy())], &copy, &["write-tree"]);
        assert_eq!(made, tree, "{name}: the commit has another tree than Git makes of the index {what}");
    }
    let _ = std::fs::remove_dir_all(&copy);
}
