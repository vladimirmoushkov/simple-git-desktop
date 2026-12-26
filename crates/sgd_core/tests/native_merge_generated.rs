//! A generated comparison of `native_write::merge_compute::compute` with `git merge-tree --write-tree`.
//!
//! Each round builds a small history (a base tree, two sides that each change it in one to three commits, sometimes a
//! criss-cross with two merge bases, sometimes two unrelated histories), merges one side into the other with Git
//! (`merge-tree`, the oracle) and with the engine, and checks:
//!
//! - when the engine does not refuse, its answer equals Git's: the same tree when Git merges cleanly; otherwise the same
//!   conflicted paths with the same stage entries and the same clean entries.
//! - when the engine refuses, the reason is counted (and whether Git merged cleanly or conflicted).
//!
//! `SGD_GEN_PROFILE=gentle` makes smaller histories (one or two commits of one or two changes per side), closer to
//! what a person merges. `SGD_GEN_PROFILE=onesided` gives each side folders of its own (`p/`, `q/`) and makes most of its
//! changes there, with similar files, moves in and out of them and small rename limits: the folders the merge takes by
//! their id. `SGD_GEN_PROFILE=attributes` puts merge attributes in the working folder. The seed is printed and set with `SGD_GEN_SEED`; `SGD_GEN_ROUNDS` sets the number of rounds, `SGD_GEN_THREADS` the
//! threads, `SGD_GEN_ONLY=<round>` runs one round again with its description. `SGD_GEN_EXPECT_FAILURES=1` makes the
//! test pass when it finds violations.
//!
//! `SGD_GEN_MERGE=1` adds the whole merge to each round: `Git::merge_branch` in native mode on one copy of the history
//! and `git merge --ff --no-edit` (the command-line engine) on another, then the commit, refs, index with its stages,
//! working files (conflict markers included) and the state files (ORIG_HEAD, MERGE_HEAD, MERGE_MODE, MERGE_MSG,
//! AUTO_MERGE) are compared. Where the engine refuses it must have changed nothing; refusals are counted by their rule.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::merge_compute::{Computed, compute, compute_with_base, compute_without};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use support::*;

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

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Blob { bytes: Vec<u8>, exec: bool },
    Link(String),
    Gitlink(String),
}

type Tree = BTreeMap<String, Node>;

const POOL: &[&str] = &[
    "a.txt",
    "b.txt",
    "c.txt",
    "d/a.txt",
    "d/b.txt",
    "d/e/f.txt",
    "e/a.txt",
    "e/b.txt",
    "docs/g.txt",
    "Docs/h.txt",
    "m/n.txt",
    "x/y/z.txt",
    "n/n.txt",
    "bin.dat",
    "run.sh",
    "k.txt",
    "link",
    "sub",
    "d.txt",
];
const WORDS: &[&str] = &["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa"];

fn text(rng: &mut Rng, lines: usize) -> Vec<u8> {
    let eol = if rng.percent(6) { "\r\n" } else { "\n" };
    let mut out = String::new();
    for i in 0..lines {
        // some repeated lines make the differences ambiguous; most are distinct
        let word = if rng.percent(25) { rng.pick(WORDS).to_string() } else { format!("{} {}", rng.pick(WORDS), i) };
        out.push_str(&format!("{word}{eol}"));
    }
    out.into_bytes()
}

fn lines_of(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes).split_inclusive('\n').map(str::to_string).collect()
}

fn edit_text(rng: &mut Rng, bytes: &[u8]) -> Vec<u8> {
    let mut lines = lines_of(bytes);
    let eol = if bytes.windows(2).any(|w| w == b"\r\n") { "\r\n" } else { "\n" };
    for _ in 0..1 + rng.below(2) {
        match rng.below(4) {
            0 if !lines.is_empty() => {
                let at = rng.below(lines.len());
                lines[at] = format!("{} changed{}{eol}", rng.pick(WORDS), rng.below(4));
            }
            1 => {
                let at = rng.below(lines.len() + 1);
                lines.insert(at, format!("{} new{}{eol}", rng.pick(WORDS), rng.below(4)));
            }
            2 if lines.len() > 1 => {
                let at = rng.below(lines.len());
                lines.remove(at);
            }
            _ if lines.len() > 2 => {
                let at = rng.below(lines.len() - 1);
                lines.swap(at, at + 1);
            }
            _ => lines.push(format!("tail{eol}")),
        }
    }
    lines.concat().into_bytes()
}

/// Whether `path` can be added to `tree`: no file in the way above it and nothing below it.
fn fits(tree: &Tree, path: &str) -> bool {
    !tree.keys().any(|k| k == path || k.starts_with(&format!("{path}/")) || path.starts_with(&format!("{k}/")))
}

fn files_in(tree: &Tree, folder: &str) -> Vec<String> {
    tree.keys().filter(|k| k.starts_with(&format!("{folder}/"))).cloned().collect()
}

fn folders(tree: &Tree) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for key in tree.keys() {
        let mut at = 0;
        while let Some(i) = key[at..].find('/') {
            out.insert(key[..at + i].to_string());
            at += i + 1;
        }
    }
    out
}

fn random_node(rng: &mut Rng) -> Node {
    match rng.below(20) {
        0 => Node::Link(rng.pick(&["a.txt", "d/a.txt", "missing"]).to_string()),
        1 => Node::Gitlink(format!("{:01$x}", rng.next() as u128 * 0x1_0000_0001, common::id_digits())),
        2 => Node::Blob { bytes: vec![0, 1, 2, rng.below(250) as u8, 0, 7, 9], exec: false },
        _ => {
            let lines = 4 + rng.below(9);
            Node::Blob { bytes: text(rng, lines), exec: rng.percent(8) }
        }
    }
}

fn base_tree(rng: &mut Rng) -> Tree {
    let mut tree = Tree::new();
    for _ in 0..3 + rng.below(6) {
        let path = rng.pick(POOL).to_string();
        if fits(&tree, &path) {
            let node = random_node(rng);
            tree.insert(path, node);
        }
    }
    if tree.is_empty() {
        tree.insert("a.txt".into(), Node::Blob { bytes: text(rng, 6), exec: false });
    }
    tree
}

/// The folders one side has for itself in the profile `onesided`, ours and theirs: with a file of the same text in it, a
/// folder below it, and one beside it.
const OWN: [&[&str]; 2] = [
    &["p/a.txt", "p/b.txt", "p/s/c.txt", "p/s/d.txt", "p/z.txt"],
    &["q/a.txt", "q/b.txt", "q/t/c.txt", "q/t/d.txt", "q/z.txt"],
];

/// Adds both sides' own folders to the base of the profile `onesided`.
fn own_folders(rng: &mut Rng, tree: &mut Tree) {
    let same = text(rng, 8);
    for path in OWN.concat() {
        if rng.percent(80) {
            let bytes = if rng.percent(25) { same.clone() } else { text(rng, 8) };
            tree.insert(path.to_string(), Node::Blob { bytes, exec: false });
        }
    }
}

/// One change of a side in its own folder, or (a fifth of them) a move or a copy between it and the rest of the tree.
fn mutate_own(rng: &mut Rng, tree: &mut Tree, side: usize, log: &mut Vec<String>) {
    let own = &OWN[side][0][..2];
    let (inside, outside): (Vec<String>, Vec<String>) = tree.keys().cloned().partition(|path| path.starts_with(own));
    let across = rng.percent(20);
    let (from, to) = match (across, rng.percent(50)) {
        (true, true) => (&outside, OWN[side]),
        (true, false) => (&inside, POOL),
        (false, _) => (&inside, OWN[side]),
    };
    if from.is_empty() {
        return;
    }
    let (key, target) = (rng.pick(from).clone(), rng.pick(to).to_string());
    let node = tree.get(&key).cloned().unwrap();
    let edited = |rng: &mut Rng, node: Node| match node {
        Node::Blob { bytes, exec } if !bytes.contains(&0) => Node::Blob { bytes: edit_text(rng, &bytes), exec },
        other => other,
    };
    match if across { 4 + rng.below(4) } else { rng.below(9) } {
        0..=2 => {
            let node = edited(rng, node);
            tree.insert(key.clone(), node);
            log.push(format!("edit {key}"));
        }
        3 => {
            tree.remove(&key);
            log.push(format!("delete {key}"));
        }
        4..=6 => {
            tree.remove(&key);
            if fits(tree, &target) {
                let node = if rng.percent(40) { edited(rng, node) } else { node };
                tree.insert(target.clone(), node);
                log.push(format!("rename {key} -> {target}"));
            } else {
                tree.insert(key, node);
            }
        }
        _ => {
            if fits(tree, &target) {
                tree.insert(target.clone(), node);
                log.push(format!("copy {key} -> {target}"));
            }
        }
    }
}

/// One random change of one side, described in `log`.
fn mutate(rng: &mut Rng, tree: &mut Tree, log: &mut Vec<String>) {
    let keys: Vec<String> = tree.keys().cloned().collect();
    match rng.below(24) {
        0..=5 if !keys.is_empty() => {
            let key = rng.pick(&keys).clone();
            match tree.get(&key).cloned() {
                Some(Node::Blob { bytes, exec }) => {
                    let new =
                        if bytes.contains(&0) { vec![0, 3, rng.below(250) as u8, 0] } else { edit_text(rng, &bytes) };
                    tree.insert(key.clone(), Node::Blob { bytes: new, exec });
                    log.push(format!("edit {key}"));
                }
                Some(Node::Link(_)) => {
                    tree.insert(key.clone(), Node::Link(rng.pick(&["b.txt", "c.txt"]).to_string()));
                    log.push(format!("retarget {key}"));
                }
                Some(Node::Gitlink(_)) => {
                    tree.insert(
                        key.clone(),
                        Node::Gitlink(format!("{:01$x}", rng.next() as u128 * 0x3_0000_0001, common::id_digits())),
                    );
                    log.push(format!("move submodule {key}"));
                }
                None => {}
            }
        }
        6 | 7 => {
            let path = rng.pick(POOL).to_string();
            if fits(tree, &path) {
                let node = random_node(rng);
                tree.insert(path.clone(), node);
                log.push(format!("add {path}"));
            }
        }
        8 | 9 if !keys.is_empty() => {
            let key = rng.pick(&keys).clone();
            tree.remove(&key);
            log.push(format!("delete {key}"));
        }
        10..=13 if !keys.is_empty() => {
            // rename, with an edit half of the time
            let key = rng.pick(&keys).clone();
            let target = rng.pick(POOL).to_string();
            let node = tree.get(&key).cloned().unwrap();
            tree.remove(&key);
            if fits(tree, &target) {
                let node = match node {
                    Node::Blob { bytes, exec } if rng.percent(50) && !bytes.contains(&0) => {
                        Node::Blob { bytes: edit_text(rng, &bytes), exec }
                    }
                    other => other,
                };
                tree.insert(target.clone(), node);
                log.push(format!("rename {key} -> {target}"));
            } else {
                tree.insert(key, node);
            }
        }
        14 | 15 => {
            // a folder moves
            let all: Vec<String> = folders(tree).into_iter().collect();
            if let Some(folder) = (!all.is_empty()).then(|| rng.pick(&all).clone()) {
                let target = rng.pick(&["e", "n", "moved", "d2"]).to_string();
                let members = files_in(tree, &folder);
                let moved: Vec<(String, String)> =
                    members.iter().map(|old| (old.clone(), format!("{target}{}", &old[folder.len()..]))).collect();
                let removed: Vec<(String, Node)> =
                    moved.iter().map(|(old, _)| (old.clone(), tree.remove(old).unwrap())).collect();
                if moved.iter().all(|(_, new)| fits(tree, new)) {
                    for ((_, new), (_, node)) in moved.iter().zip(removed) {
                        tree.insert(new.clone(), node);
                    }
                    log.push(format!("move folder {folder} -> {target}"));
                } else {
                    for (old, node) in removed {
                        tree.insert(old, node);
                    }
                }
            }
        }
        16 if !keys.is_empty() => {
            let key = rng.pick(&keys).clone();
            if let Some(Node::Blob { bytes, exec }) = tree.get(&key).cloned() {
                tree.insert(key.clone(), Node::Blob { bytes, exec: !exec });
                log.push(format!("chmod {key}"));
            }
        }
        17 if !keys.is_empty() => {
            // the kind changes: a file becomes a folder with a file in it, or a link
            let key = rng.pick(&keys).clone();
            let node = tree.remove(&key).unwrap();
            let inner = format!("{key}/inner.txt");
            if rng.percent(50) && fits(tree, &inner) {
                let child = random_node(rng);
                tree.insert(inner, child);
                log.push(format!("file {key} becomes a folder"));
            } else {
                let _ = node;
                tree.insert(key.clone(), Node::Link("a.txt".into()));
                log.push(format!("file {key} becomes a link"));
            }
        }
        18 if !keys.is_empty() => {
            // a copy
            let key = rng.pick(&keys).clone();
            let target = rng.pick(POOL).to_string();
            if fits(tree, &target)
                && let Some(node) = tree.get(&key).cloned()
            {
                tree.insert(target.clone(), node);
                log.push(format!("copy {key} -> {target}"));
            }
        }
        19 if rng.percent(40) => {
            let rule = rng
                .pick(&[
                    "*.txt text eol=crlf\n",
                    "*.dat binary\n",
                    "*.txt merge=union\n",
                    "*.txt -merge\n",
                    "docs/* merge=binary\n",
                    "*.sh eol=lf\n",
                    "# nothing here\n",
                ])
                .to_string();
            tree.insert(".gitattributes".into(), Node::Blob { bytes: rule.clone().into_bytes(), exec: false });
            log.push(format!(".gitattributes {}", rule.trim()));
        }
        _ if !keys.is_empty() => {
            // a small edit again: most merges are about text
            let key = rng.pick(&keys).clone();
            if let Some(Node::Blob { bytes, exec }) = tree.get(&key).cloned()
                && !bytes.contains(&0)
            {
                tree.insert(key.clone(), Node::Blob { bytes: edit_text(rng, &bytes), exec });
                log.push(format!("edit {key}"));
            }
        }
        _ => {}
    }
}

struct Spec {
    tree: Tree,
    parents: Vec<usize>,
}

/// The paths of the profile `bases`: few, so that the sides meet, with names that sort between `f` and `f/a`, and three
/// folders that hold modes of an early Git (`old`) in half of the rounds.
const BASES_POOL: &[&str] =
    &["f", "f-", "f.txt", "f/a", "f/b", "g", "g/h", "x", "y", "z/x", "old/a", "old/b", "old/in/c", "older/d"];

/// The history of the profile `bases`: up to three levels of two (at the last one sometimes three) merge bases, with the
/// changes the bases are sensitive to. Answers the two tips.
///
/// With `ties` (the profile of that name) most changes add a line at one of two places, which `merge=union` joins in the
/// order of the sides, and three bases are common.
fn bases_history(rng: &mut Rng, specs: &mut Vec<Spec>, log: &mut Vec<String>, ties: bool) -> [usize; 2] {
    let long = |rng: &mut Rng| Node::Blob { bytes: text(rng, 12), exec: rng.percent(15) };
    let mut root = Tree::new();
    root.insert("keep".into(), Node::Blob { bytes: b"keep\n".to_vec(), exec: false });
    for path in BASES_POOL {
        if rng.percent(35) && fits(&root, path) {
            root.insert(path.to_string(), long(rng));
        }
    }
    let change = |rng: &mut Rng, tree: &mut Tree, log: &mut Vec<String>, shared: &Tree| {
        let keys: Vec<String> = tree.keys().cloned().collect();
        if keys.is_empty() {
            log.push("nothing left to change".to_string());
            return;
        }
        let (key, target) = (rng.pick(&keys).clone(), rng.pick(BASES_POOL).to_string());
        let node = tree.get(&key).cloned().unwrap();
        // about half of the lines of a file replaced
        let halved = |rng: &mut Rng, node: Node| match node {
            Node::Blob { bytes, exec } => {
                let share = 30 + rng.below(40) as u64;
                let lines = lines_of(&bytes)
                    .into_iter()
                    .map(|line| if rng.percent(share) { format!("{} new\n", rng.pick(WORDS)) } else { line });
                let lines: Vec<String> = lines.collect();
                Node::Blob { bytes: lines.concat().into_bytes(), exec }
            }
            other => other,
        };
        match if ties && rng.percent(70) { 10 } else { rng.below(10) } {
            10 => {
                if let Node::Blob { bytes, exec } = node {
                    let mut lines = lines_of(&bytes);
                    let at = if rng.percent(70) { lines.len() } else { lines.len().min(1) };
                    lines.insert(at, format!("{} {}\n", rng.pick(WORDS), rng.below(100)));
                    tree.insert(key.clone(), Node::Blob { bytes: lines.concat().into_bytes(), exec });
                    log.push(format!("add a line to {key}"));
                }
            }
            0..=2 => {
                if let Node::Blob { bytes, exec } = node {
                    tree.insert(key.clone(), Node::Blob { bytes: edit_text(rng, &bytes), exec });
                    log.push(format!("edit {key}"));
                }
            }
            3 => {
                tree.remove(&key);
                log.push(format!("delete {key}"));
            }
            4 | 5 => {
                tree.remove(&key);
                if fits(tree, &target) {
                    let node = if rng.percent(70) { halved(rng, node) } else { node };
                    tree.insert(target.clone(), node);
                    log.push(format!("rename {key} -> {target}"));
                } else {
                    tree.insert(key, node);
                }
            }
            6 => {
                if let Node::Blob { bytes, exec } = node {
                    tree.insert(key.clone(), Node::Blob { bytes, exec: !exec });
                    log.push(format!("chmod {key}"));
                }
            }
            7 | 8 => {
                // the same few files are added by both sides, with either mode, some of them empty
                if fits(tree, &target) {
                    let bytes = match (rng.below(4), shared.get(&target)) {
                        (0, _) => Vec::new(),
                        (1, Some(Node::Blob { bytes, .. })) => edit_text(rng, bytes),
                        (_, Some(Node::Blob { bytes, .. })) => bytes.clone(),
                        _ => format!("added {target}\n").into_bytes(),
                    };
                    let exec = rng.percent(50);
                    tree.insert(target.clone(), Node::Blob { bytes, exec });
                    log.push(format!("add {target}{}", if exec { " (exec)" } else { "" }));
                }
            }
            _ => {
                tree.insert(key.clone(), halved(rng, node));
                log.push(format!("rewrite {key}"));
            }
        }
        if tree.is_empty() {
            tree.insert("keep".into(), Node::Blob { bytes: b"keep\n".to_vec(), exec: false });
        }
    };
    specs.push(Spec { tree: root.clone(), parents: vec![] });
    let mut tips: Vec<usize> = vec![0];
    let levels = 1 + rng.below(3) + usize::from(rng.percent(20));
    for level in 0..levels {
        let last = level + 1 == levels;
        // (three bases for the last level come from three tips below it)
        let wide = if last || !rng.percent(if ties { 45 } else { 15 }) { 2 } else { 3 };
        let mut next = Vec::new();
        for side in 0..wide {
            // the merge takes one tip whole, or what one of them has at each path
            let first = tips[side % tips.len()];
            let mut tree = specs[first].tree.clone();
            if tips.len() > 1 && rng.percent(75) {
                for other in &tips {
                    for path in BASES_POOL {
                        let there = specs[*other].tree.get(*path).cloned();
                        if there != root.get(*path).cloned() && rng.percent(75) {
                            tree.remove(*path);
                            if let Some(node) = there
                                && fits(&tree, path)
                            {
                                tree.insert(path.to_string(), node);
                            }
                        }
                    }
                }
            }
            let mut said = Vec::new();
            for _ in 0..rng.below(3) + usize::from(tips.len() == 1) {
                change(rng, &mut tree, &mut said, &root);
            }
            let mut parents = vec![first];
            parents.extend(tips.iter().copied().filter(|tip| *tip != first));
            log.push(format!("commit {} on {parents:?}: {}", specs.len(), said.join("; ")));
            specs.push(Spec { tree, parents });
            next.push(specs.len() - 1);
        }
        tips = next;
    }
    [tips[0], tips[1]]
}

/// The commits of the profile `bases`, written as they are: `git fast-import` knows no mode of an early Git. With `early`,
/// the files below `old/` that are no programs have the mode 100664.
///
/// The dates are `step` seconds apart (0: one date for all).
fn write_commits(repo: &git2::Repository, specs: &[Spec], early: bool, step: i64) -> Vec<String> {
    fn folder(repo: &git2::Repository, tree: &Tree, at: &str, early: bool) -> git2::Oid {
        let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (path, node) in tree.range(at.to_string()..).take_while(|(path, _)| path.starts_with(at)) {
            let rest = &path[at.len()..];
            let (key, mode, name, id) = match rest.split_once('/') {
                Some((name, _)) => {
                    if entries.contains_key(&format!("{name}/")) {
                        continue;
                    }
                    (format!("{name}/"), "40000", name, folder(repo, tree, &format!("{at}{name}/"), early))
                }
                None => {
                    let Node::Blob { bytes, exec } = node else { unreachable!("this profile has files only") };
                    let mode = match (exec, early && path.starts_with("old/")) {
                        (true, _) => "100755",
                        (false, true) => "100664",
                        (false, false) => "100644",
                    };
                    (rest.to_string(), mode, rest, repo.blob(bytes).unwrap())
                }
            };
            let mut line = format!("{mode} {name}\0").into_bytes();
            line.extend_from_slice(id.as_bytes());
            entries.insert(key, line);
        }
        let bytes: Vec<u8> = entries.into_values().flatten().collect();
        repo.odb().unwrap().write(git2::ObjectType::Tree, &bytes).unwrap()
    }
    let mut ids: Vec<git2::Oid> = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let tree = repo.find_tree(folder(repo, &spec.tree, "", early)).unwrap();
        let who = git2::Signature::new("Gen", "gen@example.com", &git2::Time::new(T0 + i as i64 * step, 0)).unwrap();
        let parents: Vec<_> = spec.parents.iter().map(|at| repo.find_commit(ids[*at]).unwrap()).collect();
        let name = format!("refs/sgdgen/c{i}");
        let id = repo.commit(Some(&name), &who, &who, "c", &tree, &parents.iter().collect::<Vec<_>>());
        ids.push(id.unwrap_or_else(|error| panic!("commit {i}: {error}")));
    }
    ids.iter().map(git2::Oid::to_string).collect()
}

fn fast_import(dir: &Path, specs: &[Spec]) -> Vec<String> {
    let mut stream: Vec<u8> = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let message = format!("commit {i}\n");
        stream.extend(format!("commit refs/sgdgen/c{i}\nmark :{}\n", i + 1).bytes());
        stream.extend(format!("committer Gen <gen@example.com> {} +0000\n", T0 + i as i64 * 10).bytes());
        stream.extend(format!("data {}\n{message}", message.len()).bytes());
        if let Some(first) = spec.parents.first() {
            stream.extend(format!("from :{}\n", first + 1).bytes());
        }
        for other in spec.parents.iter().skip(1) {
            stream.extend(format!("merge :{}\n", other + 1).bytes());
        }
        stream.extend(b"deleteall\n");
        for (path, node) in &spec.tree {
            match node {
                Node::Blob { bytes, exec } => {
                    stream.extend(
                        format!("M {} inline {path}\ndata {}\n", if *exec { "100755" } else { "100644" }, bytes.len())
                            .bytes(),
                    );
                    stream.extend(bytes);
                    stream.push(b'\n');
                }
                Node::Link(target) => {
                    stream.extend(format!("M 120000 inline {path}\ndata {}\n{target}\n", target.len()).bytes());
                }
                Node::Gitlink(id) => stream.extend(format!("M 160000 {id} {path}\n").bytes()),
            }
        }
        stream.push(b'\n');
    }
    let mut command = common::command();
    command.current_dir(dir).args(["fast-import", "--quiet"]).env("LC_ALL", "C");
    for (k, v) in base_variables() {
        command.env(k, v);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git fast-import");
    let mut input = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(&stream);
    });
    let output = child.wait_with_output().unwrap();
    let _ = writer.join();
    assert!(output.status.success(), "fast-import: {}", String::from_utf8_lossy(&output.stderr));
    (0..specs.len()).map(|i| git_ok(dir, &["rev-parse", &format!("refs/sgdgen/c{i}")]).trim().to_string()).collect()
}

enum Oracle {
    Clean(String),
    /// `sides`: the names Git was given for the two sides.
    Conflict {
        tree: String,
        stages: Vec<(u16, String, String, String)>,
        sides: [String; 2],
    },
    Failed(i32, String),
}

fn run_oracle(dir: &Path, ours: &str, theirs: &str) -> Oracle {
    run_oracle_with_base(dir, None, ours, theirs)
}

/// `git merge-tree --write-tree`, with the merge base given when `base` is.
fn run_oracle_with_base(dir: &Path, base: Option<&str>, ours: &str, theirs: &str) -> Oracle {
    let mut command = common::command();
    command.current_dir(dir).args(["merge-tree", "--write-tree", "-z", "--no-messages"]).env("LC_ALL", "C");
    if let Some(base) = base {
        command.arg(format!("--merge-base={base}"));
    }
    command.args([ours, theirs]);
    for (k, v) in base_variables() {
        command.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().expect("start git merge-tree");
    let code = output.status.code().unwrap_or(-1);
    let raw = String::from_utf8_lossy(&output.stdout).into_owned();
    match code {
        0 => Oracle::Clean(raw.trim_end_matches('\0').trim().to_string()),
        1 => {
            let mut parts = raw.split('\0');
            let tree = parts.next().unwrap_or("").to_string();
            let mut stages = Vec::new();
            for record in parts {
                if record.is_empty() {
                    break;
                }
                // `<mode> <object> <stage>\t<path>`
                let Some((head, path)) = record.split_once('\t') else { continue };
                let fields: Vec<&str> = head.split(' ').collect();
                if fields.len() == 3 {
                    stages.push((
                        fields[2].parse().unwrap_or(9),
                        fields[0].to_string(),
                        fields[1].to_string(),
                        path.to_string(),
                    ));
                }
            }
            stages.sort_by(|a, b| (&a.3, a.0).cmp(&(&b.3, b.0)));
            Oracle::Conflict { tree, stages, sides: [ours.to_string(), theirs.to_string()] }
        }
        other => Oracle::Failed(other, String::from_utf8_lossy(&output.stderr).trim().to_string()),
    }
}

fn mode_text(mode: u32) -> String {
    format!("{mode:06o}")
}

#[derive(Default)]
struct Totals {
    rounds: usize,
    counts: BTreeMap<String, usize>,
    violations: Vec<String>,
}

fn bump(totals: &mut Totals, key: impl Into<String>) {
    *totals.counts.entry(key.into()).or_default() += 1;
}

fn round(seed: u64, number: usize, verbose: bool, profile: &str) -> (Vec<String>, Vec<String>) {
    // returns (count keys, violations)
    let mut rng = Rng::new(seed.wrapping_mul(1_000_003).wrapping_add(number as u64));
    let sandbox = Sandbox::new(&format!("mg{number}"));
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    let ignorecase = rng.percent(30);
    git_ok(&dir, &["config", "core.ignorecase", if ignorecase { "true" } else { "false" }]);
    let mut description: Vec<String> = Vec::new();
    // settings
    for (key, values) in [
        ("merge.renames", &["false", "true"][..]),
        ("merge.directoryRenames", &["true", "false"][..]),
        ("merge.renormalize", &["true"][..]),
        ("diff.renameLimit", &["3"][..]),
    ] {
        if rng.percent(3) {
            let value = rng.pick(values);
            git_ok(&dir, &["config", key, value]);
            description.push(format!("config {key}={value}"));
        }
    }

    let own = profile == "onesided";
    if own && rng.percent(15) {
        let (key, value) = (*rng.pick(&["merge.renameLimit", "diff.renameLimit"]), *rng.pick(&["1", "2"]));
        git_ok(&dir, &["config", key, value]);
        description.push(format!("config {key}={value}"));
    }

    let mut specs: Vec<Spec> = Vec::new();
    let mut side_tip;
    let mut early = false;
    let ties = profile == "ties";
    if profile == "bases" || ties {
        early = rng.percent(30);
        side_tip = bases_history(&mut rng, &mut specs, &mut description, ties);
        if ties {
            let rule = *rng.pick(&["* merge=union\n", "f* merge=union\n", "merge.default", ""]);
            if rule == "merge.default" {
                git_ok(&dir, &["config", "merge.default", "union"]);
            } else {
                for spec in &mut specs {
                    let bytes = rule.as_bytes().to_vec();
                    spec.tree.insert(".gitattributes".into(), Node::Blob { bytes, exec: false });
                }
            }
            description.push(format!("commits of one date, {rule:?}"));
        }
        if early {
            description.push("early modes below old/".into());
        }
    } else {
        let mut base = base_tree(&mut rng);
        if own {
            own_folders(&mut rng, &mut base);
        }
        specs = vec![Spec { tree: base.clone(), parents: vec![] }];
        let unrelated = rng.percent(2);
        let gentle = profile == "gentle";
        let criss_cross = !unrelated && rng.percent(if gentle { 3 } else { 10 });
        side_tip = [0usize, 0usize];
        let mut trees = [base.clone(), base.clone()];
        let mut start = [0usize, 0usize];
        if unrelated {
            let other = base_tree(&mut rng);
            specs.push(Spec { tree: other.clone(), parents: vec![] });
            trees[1] = other;
            start[1] = 1;
            side_tip[1] = 1;
            description.push("unrelated histories".into());
        }
        let mut side_logs: [Vec<String>; 2] = [Vec::new(), Vec::new()];
        for side in 0..2 {
            let mut parent = start[side];
            let commits = if gentle { 1 + rng.below(2) } else { 1 + rng.below(3) };
            for _ in 0..commits {
                let mut log = Vec::new();
                let changes = if gentle { 1 + rng.below(2) } else { 1 + rng.below(3) };
                for _ in 0..changes {
                    if own && rng.percent(75) {
                        mutate_own(&mut rng, &mut trees[side], side, &mut log);
                    } else {
                        mutate(&mut rng, &mut trees[side], &mut log);
                    }
                }
                side_logs[side].extend(log);
                specs.push(Spec { tree: trees[side].clone(), parents: vec![parent] });
                parent = specs.len() - 1;
            }
            side_tip[side] = parent;
        }
        if criss_cross {
            // each side merges the other's first commit, then both go on: two merge bases
            let (a, b) = (side_tip[0], side_tip[1]);
            for (side, (mine, theirs)) in [(a, b), (b, a)].into_iter().enumerate() {
                let mut tree = trees[side].clone();
                let mut log = Vec::new();
                mutate(&mut rng, &mut tree, &mut log);
                side_logs[side].push(format!("merge of the other side ({})", log.join(", ")));
                specs.push(Spec { tree: tree.clone(), parents: vec![mine, theirs] });
                let merged = specs.len() - 1;
                let mut log2 = Vec::new();
                mutate(&mut rng, &mut tree, &mut log2);
                side_logs[side].extend(log2);
                specs.push(Spec { tree: tree.clone(), parents: vec![merged] });
                side_tip[side] = specs.len() - 1;
                trees[side] = tree;
            }
            description.push("criss-cross".into());
        }
        description.push(format!("ours: {}", side_logs[0].join("; ")));
        description.push(format!("theirs: {}", side_logs[1].join("; ")));
    }
    let ids = if profile == "bases" || ties {
        let step = if ties { 0 } else { 10 };
        write_commits(&git2::Repository::open(&dir).unwrap(), &specs, early, step)
    } else {
        fast_import(&dir, &specs)
    };
    let (ours, theirs) = if rng.percent(50) { (side_tip[0], side_tip[1]) } else { (side_tip[1], side_tip[0]) };
    let (ours, theirs) = (ids[ours].clone(), ids[theirs].clone());
    if verbose {
        println!("round {number}: {}", description.join(" | "));
        for (label, at) in [
            ("base", 0usize),
            ("ours", if ours == ids[side_tip[0]] { side_tip[0] } else { side_tip[1] }),
            ("theirs", if theirs == ids[side_tip[0]] { side_tip[0] } else { side_tip[1] }),
        ] {
            println!("  {label}:");
            for (path, node) in &specs[at].tree {
                match node {
                    Node::Blob { bytes, exec } => {
                        println!(
                            "    {path}{} {:?}",
                            if *exec { " (exec)" } else { "" },
                            String::from_utf8_lossy(bytes)
                        )
                    }
                    Node::Link(target) => println!("    {path} -> {target}"),
                    Node::Gitlink(id) => println!("    {path} submodule {id}"),
                }
            }
        }
    }

    if profile == "attributes" {
        // the working folder's own rules, which Git's merge reads whether they are committed or not
        let mut rules = String::from("[attr]mine -merge\n");
        for _ in 0..1 + rng.below(3) {
            let path = *rng.pick(&["*", "*.txt", "a.txt", "d/*", "/b.txt", "e/"]);
            let rule =
                *rng.pick(&["merge", "-merge", "!merge", "binary", "mine", "merge=text", "merge=union", "merge=union"]);
            rules.push_str(&format!("{path} {rule}\n"));
        }
        std::fs::write(dir.join(".gitattributes"), &rules).unwrap();
        description.push(format!("working folder .gitattributes {rules:?}"));
    }
    let oracle = run_oracle(&dir, &ours, &theirs);
    let repo = git2::Repository::open(&dir).unwrap();
    let engine = compute(&repo, common::oid(&ours), common::oid(&theirs));
    let git_kind = match &oracle {
        Oracle::Clean(_) => "git merges cleanly",
        Oracle::Conflict { .. } => "git reports conflicts",
        Oracle::Failed(..) => "git fails",
    };
    let mut keys = Vec::new();
    let mut violations = Vec::new();
    let say = |what: String| format!("round {number} (seed {seed}): {what}\n    {}", description.join("\n    "));
    match engine {
        Err(error) => violations.push(say(format!("the engine failed: {error:#}"))),
        Ok(Err(refusal)) => {
            keys.push(format!("{git_kind}, engine refuses: {}", refusal.reason));
            // the measurement: what would lifting this one rule give, by Git's own answer
            if std::env::var("SGD_GEN_EXPLORE").is_ok() && !matches!(oracle, Oracle::Failed(..)) {
                let lifted = compute_without(&repo, common::oid(&ours), common::oid(&theirs), &[refusal.reason]);
                let key = match lifted {
                    Err(error) => format!("lifting fails: {error:#}"),
                    Ok(Err(still)) => format!("still refused by {}", still.reason),
                    Ok(Ok(computed)) => match judge(&oracle, &dir, &repo, computed) {
                        Ok(_) => "lifting agrees with git".to_string(),
                        Err(message) => {
                            let kind = message.lines().next().unwrap_or("").chars().take(60).collect::<String>();
                            if verbose {
                                println!("EXPLORE round {number}: {}\n  {message}", description.join(" | "));
                            }
                            format!("lifting differs: {kind}")
                        }
                    },
                };
                println!("EXPLORE round {number}: {} ({git_kind}): {key}", refusal.reason);
                keys.push(format!("explore {} ({git_kind}): {key}", refusal.reason));
            }
        }
        Ok(Ok(computed)) => match &oracle {
            Oracle::Failed(code, text) => {
                // Git failed (for example an unrelated history); the engine must not have answered
                violations.push(say(format!("git failed ({code}: {text}) and the engine answered")));
            }
            _ => match judge(&oracle, &dir, &repo, computed) {
                Ok(key) => keys.push(key.to_string()),
                Err(message) => violations.push(say(message)),
            },
        },
    }
    // SGD_GEN_PICK=1: the same histories merged as a cherry-pick merges them, with the parent of `theirs` as the base
    if std::env::var("SGD_GEN_PICK").is_ok() {
        let parent = git_try(&dir, &["rev-parse", "--verify", "-q", &format!("{theirs}^")]);
        if parent.ok() {
            let parent = parent.stdout.trim().to_string();
            let oracle = run_oracle_with_base(&dir, Some(&parent), &ours, &theirs);
            let engine = compute_with_base(&repo, common::oid(&parent), common::oid(&ours), common::oid(&theirs));
            let say = |what: String| {
                format!("round {number} (seed {seed}) with the base given: {what}\n    {}", description.join("\n    "))
            };
            match (engine, &oracle) {
                (Err(error), _) => violations.push(say(format!("the engine failed: {error:#}"))),
                (Ok(Err(refusal)), _) => keys.push(format!("with a base: engine refuses: {}", refusal.reason)),
                (Ok(Ok(_)), Oracle::Failed(code, text)) => {
                    violations.push(say(format!("git failed ({code}: {text}) and the engine answered")))
                }
                (Ok(Ok(computed)), _) => match judge(&oracle, &dir, &repo, computed) {
                    Ok(key) => keys.push(format!("with a base: {key}")),
                    Err(message) => violations.push(say(message)),
                },
            }
        }
    }
    // SGD_GEN_MERGE=1: the whole merge, `Git::merge_branch` in native mode against `git merge --ff --no-edit`
    if std::env::var("SGD_GEN_MERGE").is_ok() {
        let (more_keys, more_violations) = end_to_end(&sandbox, &dir, &ours, &theirs, number, seed, &description);
        keys.extend(more_keys);
        violations.extend(more_violations);
    }
    (keys, violations)
}

const STATE: [&str; 8] = [
    "ORIG_HEAD",
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "AUTO_MERGE",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "SQUASH_MSG",
];

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn state_text(dir: &Path) -> String {
    let mut out = String::new();
    for name in STATE {
        if let Ok(text) = std::fs::read(git_dir(dir).join(name)) {
            out.push_str(&format!("[{name}] {}\n", String::from_utf8_lossy(&text)));
        }
    }
    out
}

fn gen_oracle(time: i64) -> sgd_core::Git {
    let mut variables = base_variables();
    variables.extend(dated(time));
    let git = sgd_core::Git::with_environment(common::git_executable(), variables);
    git.locations().confirmed();
    git
}

/// The merge of `theirs` into `ours` as the app does it, with Git's command line in one copy of the history and the
/// engine in another: the same answer, refs, index with its stages, files (markers included), state files and commit.
/// Where the engine refuses it must have changed nothing; the refusal is counted by its rule.
fn end_to_end(
    sandbox: &Sandbox,
    dir: &Path,
    ours: &str,
    theirs: &str,
    number: usize,
    seed: u64,
    description: &[String],
) -> (Vec<String>, Vec<String>) {
    let (git_copy, native_copy) = (sandbox.path("copy-git"), sandbox.path("copy-native"));
    copy_tree(dir, &git_copy);
    copy_tree(dir, &native_copy);
    let say = |what: String| {
        format!("round {number} (seed {seed}) the whole merge: {what}\n    {}", description.join("\n    "))
    };
    // a third of the rounds change what surrounds the merge: where the branches start, what the person has changed,
    // the hooks and the settings that touch the message
    let variant = if number.is_multiple_of(3) { 1 + (number / 3) % 9 } else { 0 };
    let base = git_try(dir, &["merge-base", ours, theirs]);
    let base = base.ok().then(|| base.stdout.trim().to_string()).filter(|id| !id.is_empty());
    let (variant, name) = match (variant, &base) {
        (0, _) => (0, "merge"),
        (_, None) => (0, "merge"),
        (1, _) => (1, "merge, a fast-forward"),
        (2, _) => (2, "merge, up to date"),
        (3, _) => (3, "merge, an unstaged change"),
        (4, _) => (4, "merge, a staged change"),
        (5, _) => (5, "merge, an untracked file"),
        (6, _) => (6, "merge, a deleted file"),
        (7, _) => (7, "merge, a refusing hook"),
        (8, _) => (8, "merge, a hook that adds to the message"),
        _ => (9, "merge, merge.ff=false"),
    };
    let (start, side) = match (variant, &base) {
        (1 | 9, Some(base)) => (base.clone(), theirs.to_string()),
        (2, Some(base)) => (ours.to_string(), base.clone()),
        _ => (ours.to_string(), theirs.to_string()),
    };
    for copy in [&git_copy, &native_copy] {
        let out = git_try(copy, &["checkout", "-q", "-f", "-B", "main", &start]);
        if !out.ok() {
            return (vec![format!("{name}: the fixture does not check out")], Vec::new());
        }
        git_ok(copy, &["branch", "-q", "-f", "side", &side]);
        match variant {
            3 | 4 | 6 => {
                if let Some(file) = git_ok(copy, &["ls-files"]).lines().next().map(str::to_string) {
                    if variant == 6 {
                        let _ = std::fs::remove_file(copy.join(&file));
                    } else if git_try(copy, &["ls-files", "-s", "--", &file]).stdout.starts_with("100") {
                        // (a regular file: not a link, nor a submodule, whose path is a folder)
                        let mut text = std::fs::read(copy.join(&file)).unwrap_or_default();
                        text.extend_from_slice(b"\nmy own line\n");
                        std::fs::write(copy.join(&file), text).unwrap();
                        if variant == 4 {
                            git_ok(copy, &["add", "--", &file]);
                        }
                    }
                }
            }
            5 => {
                // an untracked file where the other side adds one (or, failing that, a plain one)
                let added = git_ok(copy, &["diff", "--name-only", "--diff-filter=A", &start, &side]);
                // (not one that is a folder here, or below something that is no folder: a kind change)
                let free = |file: &&str| {
                    !copy.join(file).is_dir()
                        && Path::new(file).ancestors().skip(1).all(|above| {
                            let above = copy.join(above);
                            std::fs::symlink_metadata(&above).is_err() || (above.is_dir() && !above.is_symlink())
                        })
                };
                let file = added.lines().find(free).unwrap_or("untracked-mine.txt").to_string();
                write(copy, &file, "mine\n");
            }
            7 => {
                let folder = git_dir(copy).join("hooks");
                std::fs::create_dir_all(&folder).unwrap();
                crate::common::write_hook(folder.join("pre-merge-commit"), "#!/bin/sh\necho 'not now'\nexit 1\n")
                    .unwrap();
            }
            8 => {
                let folder = git_dir(copy).join("hooks");
                std::fs::create_dir_all(&folder).unwrap();
                crate::common::write_hook(
                    folder.join("prepare-commit-msg"),
                    "#!/bin/sh\nprintf '# a comment\\nSigned-off-by: Hook <hook@example.com>\\n' >> \"$1\"\n",
                )
                .unwrap();
            }
            9 => {
                let _ = git_ok(copy, &["config", "merge.ff", "false"]);
            }
            _ => {}
        }
    }
    let time = T0 + 5_000;
    let cancel = sgd_core::Cancel::new();
    let ours = start.as_str();
    let git_result = gen_oracle(time).merge_branch(&location(&git_copy), "main", ours, "side", None, &cancel);
    let before = snapshot(&native_copy);
    let before_state = state_text(&native_copy);
    let native_git = native_dated(time);
    let native_result = native_git.merge_branch(
        &Pair { git: git_copy.clone(), native: native_copy.clone() }.location(),
        "main",
        ours,
        "side",
        None,
        &cancel,
    );
    let mut keys = Vec::new();
    let mut violations = Vec::new();
    if !native_git.cli_attempts().is_empty() {
        violations.push(say(format!("the engine asked for a Git program: {:?}", native_git.cli_attempts())));
    }
    let kind = match &git_result {
        Ok(()) => "git merges".to_string(),
        Err(e) if e.to_string().contains("Automatic merge failed") => "git stops on conflicts".to_string(),
        Err(_) => "git refuses".to_string(),
    };
    let kind = format!("{name}: {kind}");
    if let Err(error) = &native_result
        && sgd_core::unsupported(error).is_some()
    {
        let text = error.to_string();
        // why, without the names of files (the rule's own name is counted where the merge is computed)
        let why = text.split_once(" yet: ").map_or(text.as_str(), |(_, rest)| rest);
        let reason: String = why.split('\'').step_by(2).collect::<Vec<_>>().join("..").chars().take(90).collect();
        if !text.contains(" yet: ") || !text.contains(". Nothing was changed. ") || text.contains("not done here") {
            violations.push(say(format!("a refusal that is not in plain words: {text}")));
        }
        keys.push(format!("{kind}, engine refuses: {reason}"));
        // a refusal by name changes nothing: no file, no index entry, no state file (ORIG_HEAD included)
        if snapshot(&native_copy) != before || state_text(&native_copy) != before_state {
            violations.push(say(format!(
                "the engine refused ({reason}) and changed the checkout or its state files:\n  before: {before_state}\n  after: {}",
                state_text(&native_copy)
            )));
        }
        return (keys, violations);
    }
    match (&git_result, &native_result) {
        (Ok(()), Ok(())) => {}
        (Err(a), Err(b))
            if a.to_string() != b.to_string() && beside_the_point(&a.to_string(), &git_copy) == b.to_string() =>
        {
            keys.push(format!("{kind}: Git says more, about nothing it did"));
        }
        // Git reads the `.gitattributes` it has just left in conflict and complains about its marker lines on the error
        // output, which is then all the command route reports; the rest of the result is compared below
        (Err(a), Err(b))
            if a.to_string().lines().all(|line| line.contains(" is not a valid attribute name: "))
                && b.to_string().contains("Merge conflict in .gitattributes") =>
        {
            keys.push(format!("{kind}: Git complains about its conflict markers in .gitattributes"));
        }
        (Err(a), Err(b)) if a.to_string() == b.to_string() => {}
        (a, b) => {
            violations.push(say(format!("the answers differ:\n  git: {a:?}\n  native: {b:?}")));
            keys.push(format!("{kind}, answer differs"));
            return (keys, violations);
        }
    }
    // Git commits a folder with a mode of an early Git as it is when its index remembers the folder's tree, and else with
    // the usual mode; the engine keeps every folder it takes whole, as `git merge-tree` does. The same files: only counted
    let head = |d: &Path| git_ok(d, &["rev-parse", "HEAD", "HEAD^{tree}"]);
    let files = |d: &Path| git_ok(d, &["ls-tree", "-r", "HEAD"]);
    let ids: Vec<(String, String)> = head(&git_copy)
        .lines()
        .zip(head(&native_copy).lines())
        .filter(|(git, ours)| git != ours)
        .map(|(git, ours)| (git.to_string(), ours.to_string()))
        .collect();
    let early = ids.len() == 2
        && description.iter().any(|line| line.starts_with("early modes"))
        && files(&git_copy) == files(&native_copy);
    if early {
        keys.push(format!("{kind}: the tree has other ids, for modes of an early Git"));
    }
    let as_gits = |text: String| match early {
        true => ids.iter().fold(text, |text, (git, ours)| text.replace(ours, git)),
        false => text,
    };
    let commit = |d: &Path| as_gits(git_ok(d, &["cat-file", "-p", "HEAD"]));
    let mut failures: Vec<&str> = Vec::new();
    if commit(&git_copy) != commit(&native_copy) {
        failures.push("the commit");
    }
    let (g, n) = (snapshot(&git_copy), as_gits(snapshot(&native_copy)));
    // when `git merge` cannot bring back what it had put aside for itself, it has reset the checkout before: the person's
    // change, staged or not, is gone there. The engine puts nothing aside: its refusal has changed nothing but the reflog, which has
    // the line Git's has
    let git_lost_changes = matches!(&git_result, Err(e) if stash_not_back(&e.to_string()));
    let split = |text: &str| text.split_once("-- reflogs\n").map(|(state, logs)| (state.to_string(), logs.to_string()));
    let only_logged = split(&n).zip(split(&before)).is_some_and(|(now, then)| now.0 == then.0)
        && split(&n).zip(split(&g)).is_some_and(|(ours, gits)| ours.1 == gits.1);
    if g != n && git_lost_changes && only_logged {
        keys.push(format!("{kind}: Git lost the change it had put aside, the engine changed nothing"));
    } else if g != n && {
        // A file that a rule would store in another way (CRLF under `text`) reads as changed only when its content is looked
        // at, which Git does when the index was written in the same second as the file. With the times of both indexes
        // moved back every content is looked at, and the two have to say the same
        for copy in [&git_copy, &native_copy] {
            let index = std::fs::File::options().write(true).open(git_dir(copy).join("index")).unwrap();
            index.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).unwrap();
        }
        snapshot(&git_copy) == as_gits(snapshot(&native_copy))
    } {
        keys.push(format!("{kind}: a file read as changed on one side only, by the second the index was written in"));
    } else if g != n {
        failures.push("refs, index or files");
        let diff: Vec<String> = g
            .lines()
            .zip(n.lines())
            .filter(|(a, b)| a != b)
            .take(6)
            .map(|(a, b)| format!("git: {a}\n  native: {b}"))
            .collect();
        violations.push(say(format!("{kind}: refs, index or files differ:\n{}", diff.join("\n"))));
    }
    // the tree of the AUTO_MERGE a merge leaves when it is refused for local changes is not Git's (it holds the person's
    // changed files there; the engine's is the merge result, see `land_changes`): only that it is there is compared
    let refused_for_changes = matches!(&git_result, Err(e) if e.to_string().contains("Your local changes"));
    // and where the engine could not work the merge out (it declines that merge by name, so it has no tree to write),
    // the file is simply not there: a known deviation, counted below, that nothing reads
    let native_has_none = !git_dir(&native_copy).join("AUTO_MERGE").exists();
    if refused_for_changes && native_has_none && git_dir(&git_copy).join("AUTO_MERGE").exists() {
        keys.push(format!("{kind}: AUTO_MERGE not written (its merge cannot be worked out here)"));
    }
    // Refused for an untracked file, with changes of the person's: Git puts those aside and back (`git stash apply`, a merge
    // of its own), and the AUTO_MERGE of that stays. The engine puts nothing aside; nothing reads the file
    let stash_left_one = matches!(&git_result, Err(e) if e.to_string().contains("untracked working tree files would be"))
        && matches!(variant, 3 | 6)
        && git_dir(&git_copy).join("AUTO_MERGE").exists()
        && native_has_none;
    if stash_left_one {
        keys.push(format!("{kind}: AUTO_MERGE of Git's own stash, not written here"));
    }
    let refused_for_changes = refused_for_changes || stash_left_one;
    // Git takes its AUTO_MERGE away again (its own `reset --hard`) when it cannot bring back what it had put aside for
    // itself, and says so; the engine puts nothing aside and leaves the file, which nothing reads
    let git_took_it_away = matches!(&git_result, Err(e) if stash_not_back(&e.to_string()))
        && !git_dir(&git_copy).join("AUTO_MERGE").exists();
    if refused_for_changes && git_took_it_away && !native_has_none {
        keys.push(format!("{kind}: AUTO_MERGE left, where Git could not bring back its own stash"));
    }
    let masked = |text: String| {
        if !refused_for_changes {
            return text;
        }
        let mut out: Vec<&str> = Vec::new();
        let mut skip_blank = false;
        for line in text.lines() {
            if line.starts_with("[AUTO_MERGE]") {
                if native_has_none || git_took_it_away {
                    skip_blank = true;
                    continue;
                }
                out.push("[AUTO_MERGE]");
                continue;
            }
            if skip_blank && line.is_empty() {
                skip_blank = false;
                continue;
            }
            skip_blank = false;
            out.push(line);
        }
        out.join("\n")
    };
    // (a merge of a tree with modes of an early Git keeps them, and Git makes another tree of such an index)
    let is_old = description.iter().any(|line| line.starts_with("early modes"));
    let has_landed =
        native_result.as_ref().map_or_else(|e| e.to_string().contains("Automatic merge failed"), |()| true);
    if has_landed && !is_old {
        common::cache_tree::assert_next_commit(&native_copy, |d| {
            let done = native_dated(time + 100).commit(&location(d), "next", None, None, &cancel);
            done.map_err(|error| format!("{}: {error:#}", say(kind.clone())))
        });
    }
    if masked(state_text(&git_copy)) != masked(state_text(&native_copy)) {
        failures.push("the state files");
        violations.push(say(format!(
            "{kind}: the state files differ:\n  git: {}\n  native: {}",
            state_text(&git_copy),
            state_text(&native_copy)
        )));
    }
    if failures.is_empty() {
        keys.push(format!("{kind}, same as git"));
    } else {
        for f in failures {
            keys.push(format!("{kind}, differs in {f}"));
        }
        if violations.is_empty() {
            violations.push(say(format!("{kind}: the merge commits differ")));
        }
    }
    (keys, violations)
}

/// `git merge` says that it could not bring back the changes it had put aside for itself before its `reset --hard`.
fn stash_not_back(text: &str) -> bool {
    text.contains("Index was not unstashed.") || text.contains(EMPTY_STASH_PATCH)
}

const EMPTY_STASH_PATCH: &str = "\nerror: No valid patches in input (allow with \"--allow-empty\")\nerror: conflicts in index. Try without --index.";

/// Git's text without three things that are not about the merge, which the engine does not repeat:
/// - `directory in the way of <file> from <side>; moving it to <name> instead`, for a file only one side turned into a
///   folder, while no `<name>` is made (`ort` says it when it has opened the folders, also in a merge that is clean);
/// - a second refusal for local changes with `Index was not unstashed.`, when `git merge` cannot bring back the changes it
///   had put aside for itself (a file whose line endings always read as changed);
/// - what its own `git stash apply --index` says when the only staged difference it had put aside is the mode an early Git
///   wrote (100664, which the index holds as 100644): an empty patch. It then brings nothing back: the person's unstaged
///   change is gone from the checkout there, which `stash_not_back` is for.
fn beside_the_point(text: &str, dir: &Path) -> String {
    let listed = git_ok(dir, &["ls-files"]);
    let moved_nowhere = |line: &str| {
        line.strip_prefix("CONFLICT (file/directory): directory in the way of ")
            .and_then(|rest| rest.split_once("; moving it to "))
            .and_then(|(_, rest)| rest.strip_suffix(" instead."))
            .is_some_and(|name| {
                std::fs::symlink_metadata(dir.join(name)).is_err() && !listed.lines().any(|path| path == name)
            })
    };
    let text = text.split('\n').filter(|line| !moved_nowhere(line)).collect::<Vec<_>>().join("\n");
    let text = text.replace(EMPTY_STASH_PATCH, "");
    const NOT_BACK: &str = "\nIndex was not unstashed.";
    const AGAIN: &str = "\nerror: Your local changes to the following files would be overwritten by merge:\n\t";
    if let Some(at) = text.find(NOT_BACK) {
        let (said, rest) = (&text[..at], &text[at + NOT_BACK.len()..]);
        // the merge's own refusal comes first, so there is something before the one of the stash
        if let Some(again) = said.rfind(AGAIN).filter(|_| said.ends_with("\nAborting")) {
            return format!("{}{rest}", &said[..again]);
        }
    }
    text
}

/// Compares an answer of the engine with Git's. `Ok` names the kind of agreement, `Err` the difference.
fn judge(oracle: &Oracle, dir: &Path, repo: &git2::Repository, computed: Computed) -> Result<&'static str, String> {
    match oracle {
        Oracle::Failed(..) => Err("git failed and the engine answered".to_string()),
        Oracle::Clean(tree) => {
            if !computed.is_clean() {
                return Err(format!(
                    "git merges cleanly, the engine reports conflicts in {:?}",
                    computed.conflicts.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>()
                ));
            }
            let written = computed.write_tree(repo).unwrap().to_string();
            // libgit2's index, when libgit2 made the merge, written by libgit2 (the merge built from the changed
            // folders has none: its tree is compared with Git's below)
            let ours_tree = match computed.index {
                Some(mut index) => index.write_tree_to(repo).unwrap().to_string(),
                None => written.clone(),
            };
            if written != ours_tree {
                return Err(format!("the engine's two tree writers differ: {written} and {ours_tree}"));
            }
            if &ours_tree != tree {
                return Err(format!("both merge cleanly to different trees: git {tree}, engine {ours_tree}"));
            }
            Ok("both merge cleanly to the same tree")
        }
        Oracle::Conflict { tree, stages, sides } => {
            let engine_stages = stage_lines(repo, &computed, sides);
            if computed.is_clean() {
                return Err("git reports conflicts, the engine merges cleanly".to_string());
            }
            if &engine_stages != stages {
                return Err(format!("conflict entries differ:\n  git    {stages:?}\n  engine {engine_stages:?}"));
            }
            // the clean part equals Git's tree without the conflicted paths
            let conflicted: BTreeSet<String> = stages.iter().map(|s| s.3.clone()).collect();
            let git_clean = tree_entries(dir, tree, &conflicted);
            let engine_clean: Vec<(String, String, String)> = computed
                .files(repo)
                .unwrap()
                .iter()
                .filter(|e| e.stage == 0)
                .map(|e| (String::from_utf8_lossy(&e.path).into_owned(), mode_text(e.mode), e.id.to_string()))
                // (`git ls-tree` shows a mode of an early Git as the usual one)
                .map(|(path, mode, id)| (path, mode.replace("100664", "100644"), id))
                .filter(|(p, _, _)| !conflicted.contains(p))
                .collect();
            if git_clean != engine_clean {
                return Err(format!("the clean part differs:\n  git    {git_clean:?}\n  engine {engine_clean:?}"));
            }
            Ok("both report the same conflicts")
        }
    }
}

/// The conflict stages. `sides` are the names Git was given for the two sides: they are at the markers in a moved file that
/// met another.
fn stage_lines(
    repo: &git2::Repository,
    computed: &Computed,
    sides: &[String; 2],
) -> Vec<(u16, String, String, String)> {
    let mut lines: Vec<(u16, String, String, String)> = computed
        .laid_out(repo, &sides[0], &sides[1])
        .unwrap()
        .iter()
        .filter(|e| e.stage != 0)
        .map(|e| (e.stage, mode_text(e.mode), e.id.to_string(), String::from_utf8_lossy(&e.path).into_owned()))
        .collect();
    lines.sort_by(|a, b| (&a.3, a.0).cmp(&(&b.3, b.0)));
    lines
}

fn tree_entries(dir: &Path, tree: &str, skip: &BTreeSet<String>) -> Vec<(String, String, String)> {
    let listing = git_ok(dir, &["ls-tree", "-r", "-z", tree]);
    let mut out: Vec<(String, String, String)> = listing
        .split('\0')
        .filter(|r| !r.is_empty())
        .filter_map(|r| {
            let (head, path) = r.split_once('\t')?;
            let fields: Vec<&str> = head.split(' ').collect();
            Some((path.to_string(), fields[0].to_string(), fields[2].to_string()))
        })
        .filter(|(p, _, _)| !skip.contains(p))
        .collect();
    out.sort();
    out
}

#[test]
fn a_computed_merge_equals_git_merge_tree_or_is_refused_by_name() {
    compare_generated(&std::env::var("SGD_GEN_PROFILE").unwrap_or_default());
}

/// The same with folders only one side changed, which the merge does not read.
#[test]
fn a_merge_with_folders_of_one_side_equals_git_merge_tree_or_is_refused_by_name() {
    compare_generated("onesided");
}

/// The same with merge attributes in the working folder.
#[test]
fn a_merge_with_merge_attributes_equals_git_merge_tree_or_is_refused_by_name() {
    compare_generated("attributes");
}

/// Histories with several merge bases, at more than one level, and what those are sensitive to: files both sides add with
/// different modes, moves near half of the content, a file against a folder, modes of an early Git.
#[test]
fn a_merge_with_bases_of_bases_equals_git_merge_tree_or_is_refused_by_name() {
    compare_generated("bases");
}

/// The same with commits of one date, whose order Git's walk decides, and `merge=union`, which shows that order.
#[test]
fn a_merge_with_bases_of_one_date_equals_git_merge_tree_or_is_refused_by_name() {
    compare_generated("ties");
}

fn compare_generated(profile: &str) {
    let seed: u64 = std::env::var("SGD_GEN_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(20_261_217);
    let rounds: usize = std::env::var("SGD_GEN_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(40);
    let threads: usize = std::env::var("SGD_GEN_THREADS").ok().and_then(|s| s.parse().ok()).unwrap_or(2);
    let only: Option<usize> = std::env::var("SGD_GEN_ONLY").ok().and_then(|s| s.parse().ok());
    println!("seed {seed}, rounds {rounds}, threads {threads}, profile {profile:?}");
    // The engine puts libgit2's search paths in place (the test's own home, no system file) before any repository is opened,
    // once for the tests of this file, which run at once: libgit2 keeps the paths in global buffers without a lock, so a
    // second writer, or a reader beside the first, works on memory that may just have been given back. Every later engine
    // finds the same paths and leaves them.
    static PATHS: std::sync::Once = std::sync::Once::new();
    PATHS.call_once(|| {
        environment();
        native().configured_author(None).expect("the engine sets the search paths");
    });
    let totals = Mutex::new(Totals::default());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let numbers: Vec<usize> = match only {
        Some(n) => vec![n],
        None => (0..rounds).collect(),
    };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(&number) = numbers.get(at) else { break };
                    let (keys, violations) = round(seed, number, only.is_some(), profile);
                    let mut totals = totals.lock().unwrap();
                    totals.rounds += 1;
                    for key in keys {
                        bump(&mut totals, key);
                    }
                    totals.violations.extend(violations);
                }
            });
        }
    });
    let totals = totals.into_inner().unwrap();
    for (key, count) in &totals.counts {
        println!("{count:6} x {key}");
    }
    for violation in &totals.violations {
        println!("VIOLATION {violation}");
    }
    evidence(
        &format!("generated merge {profile} seed {seed}"),
        format!("rounds {}; violations {}", totals.rounds, totals.violations.len()),
    );
    for (key, count) in &totals.counts {
        evidence(&format!("generated merge {profile} seed {seed}: {key}"), format!("{count}"));
    }
    if std::env::var("SGD_GEN_EXPECT_FAILURES").is_ok() {
        assert!(!totals.violations.is_empty(), "the generator was expected to find violations");
    } else {
        assert!(totals.violations.is_empty(), "{} violations; seed {seed}", totals.violations.len());
    }
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
