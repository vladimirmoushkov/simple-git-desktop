//! Fetch rules made at random, with negative ones and with the same names on both sides, beside Git: the references after a
//! fetch and after a prune, the upstream of every branch, and what a new branch follows.
//!
//! A difference names the seed: `SGD_RULES_FROM=<seed> SGD_RULES_COUNT=1` runs that case alone.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use support::*;

/// xorshift64: the same rules every time.
struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % limit
    }

    fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// `gone` is on no server.
const NAMED: &[&str] = &["refs/heads/side", "refs/heads/side", "refs/heads/main", "refs/heads/other", "refs/tags/v1"];
const PATTERNS: &[&str] = &["refs/heads/*", "refs/heads/*", "refs/heads/s*", "refs/heads/a/*", "refs/tags/*"];
const TO_NAMED: &[&str] =
    &["refs/remotes/two/side", "refs/remotes/two/moved", "refs/heads/copy", "refs/remotes/x/side"];
const TO_PATTERNS: &[&str] =
    &["refs/remotes/two/*", "refs/remotes/two/*", "refs/remotes/x/*", "refs/heads/copy/*", "refs/remotes/two/x/*"];
const NEGATIVE: &[&str] = &[
    "refs/heads/side",
    "refs/heads/side",
    "refs/heads/s*",
    "refs/heads/*",
    "refs/heads/gone",
    "refs/heads/main",
    "refs/heads/*e",
    "refs/heads/a/*",
    "refs/heads/copy",
    "refs/heads/copy/*",
    "refs/remotes/two/side",
    "refs/remotes/two/*",
    "refs/tags/*",
    "refs/tags/v1",
];
const THERE: &[&str] = &[
    "refs/heads/side",
    "refs/heads/gone",
    "refs/heads/other",
    "refs/heads/copy",
    "refs/heads/s1",
    "refs/remotes/two/side",
    "refs/remotes/two/main",
    "refs/remotes/two/gone",
    "refs/remotes/two/moved",
    "refs/remotes/x/side",
    "refs/remotes/x/gone",
    "refs/tags/v1",
    "refs/tags/old",
];

struct Case {
    settings: String,
    refs: Vec<&'static str>,
    /// The branch that is checked out in a worktree of its own.
    beside: Option<&'static str>,
    start: &'static str,
}

fn made(seed: u64) -> Case {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..4 {
        rng.below(2);
    }
    let mut rules = Vec::new();
    for _ in 0..1 + rng.below(3) {
        let pattern = rng.chance(50);
        let from = if pattern { rng.one(PATTERNS) } else { rng.one(NAMED) };
        let to = match rng.below(10) {
            0..=3 => format!(":{from}"),
            4 => String::new(),
            _ => format!(":{}", if pattern { rng.one(TO_PATTERNS) } else { rng.one(TO_NAMED) }),
        };
        // (Git has no pattern without a right side)
        let to = if pattern && to.is_empty() { format!(":{from}") } else { to };
        rules.push(format!("{}{from}{to}", if rng.chance(70) { "+" } else { "" }));
    }
    for _ in 0..rng.below(3) {
        let at = rng.below(rules.len() + 1);
        rules.insert(at, format!("^{}", rng.one(NEGATIVE)));
    }
    let mut settings = String::from("[remote \"two\"]\n\turl = ../server\n");
    rules.iter().for_each(|rule| settings += &format!("\tfetch = {rule}\n"));
    settings += rng.one(&["", "", "\ttagOpt = --no-tags\n", "\ttagOpt = --tags\n"]);
    settings += rng.one(&["\tprune = true\n", "\tprune = true\n", "\tprune = true\n\tpruneTags = true\n"]);
    for branch in ["work", "side", "other"] {
        if branch == "work" {
            settings += "[branch \"work\"]\n\tremote = two\n";
        }
        if rng.chance(50) {
            let merge = rng.one(&["refs/heads/side", "refs/heads/main", "refs/heads/other", "refs/tags/v1"]);
            let remote = if branch == "work" { "" } else { "\tremote = two\n" };
            settings += &format!("[branch \"{branch}\"]\n{remote}\tmerge = {merge}\n");
        }
    }
    settings += rng.one(&["", "", "[branch]\n\tautoSetupMerge = always\n", "[branch]\n\tautoSetupMerge = simple\n"]);
    let refs: Vec<&str> = THERE.iter().filter(|_| rng.chance(50)).copied().collect();
    let local: Vec<&str> = refs.iter().filter(|name| name.starts_with("refs/heads/")).copied().collect();
    let beside = (!local.is_empty() && rng.chance(25)).then(|| rng.one(&local));
    let start = if refs.is_empty() { "refs/heads/work" } else { rng.one(&refs) };
    Case { settings, refs, beside, start }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy_tree(&entry.path(), &target),
            false => drop(std::fs::copy(entry.path(), target).unwrap()),
        }
    }
}

struct Bench {
    sandbox: Sandbox,
    base: PathBuf,
}

impl Bench {
    /// HEAD on `work`, which no server has, so that a rule may write `main`.
    fn new(name: &str) -> Bench {
        let sandbox = Sandbox::new(name);
        let (server, base) = (sandbox.path("server"), sandbox.path("base"));
        std::fs::create_dir_all(&server).unwrap();
        git_ok(&server, &["init", "-q", "--initial-branch=main"]);
        write(&server, "a.txt", "a\n");
        git_ok(&server, &["add", "."]);
        git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
        copy_tree(&server, &base);
        git_ok(&base, &["branch", "-m", "main", "work"]);
        git_ok(&server, &["tag", "v1"]);
        for branch in ["side", "a/b", "other"] {
            git_ok(&server, &["switch", "-q", "-c", branch]);
            write(&server, "a.txt", branch);
            git_dated_ok(&server, T0, &["commit", "-q", "-a", "-m", branch]);
            git_ok(&server, &["tag", &format!("on-{}", branch.replace('/', "-"))]);
        }
        git_ok(&server, &["switch", "-q", "main"]);
        Bench { sandbox, base }
    }

    fn copy(&self, name: &str, case: &Case) -> PathBuf {
        let folder = self.sandbox.path(name);
        for old in [&folder, &folder.with_extension("beside")] {
            drop(std::fs::remove_dir_all(old));
        }
        copy_tree(&self.base, &folder);
        let id = read(&folder, ".git/refs/heads/work");
        case.refs.iter().for_each(|name| write(&folder.join(".git"), name, &id));
        if let Some(branch) = case.beside {
            let beside = folder.with_extension("beside");
            let branch = branch.trim_start_matches("refs/heads/");
            git_ok(&folder, &["worktree", "add", "-q", beside.to_str().unwrap(), branch]);
        }
        let settings = read(&folder, ".git/config") + &case.settings;
        std::fs::write(folder.join(".git/config"), settings).unwrap();
        folder
    }
}

fn lines(folder: &Path, args: &[&str]) -> Vec<String> {
    git_ok(folder, args).lines().map(String::from).collect()
}

fn references(folder: &Path) -> Vec<String> {
    lines(folder, &["for-each-ref", "--format=%(refname) %(symref) %(objectname:short)"])
}

/// Each branch with its upstream, as Git shows it, and as the engine does.
fn upstreams(folder: &Path) -> [BTreeMap<String, String>; 2] {
    let listed = lines(folder, &["for-each-ref", "--format=%(refname:lstrip=2) %(upstream:short)", "refs/heads"]);
    let theirs = listed.iter().filter_map(|line| line.split_once(' ')).filter(|(_, upstream)| !upstream.is_empty());
    let details = native().read_branch_details(&location(folder), &Cancel::new()).unwrap();
    [
        theirs.map(|(branch, upstream)| (branch.to_string(), upstream.to_string())).collect(),
        details.tracking.into_iter().map(|(branch, tracking)| (branch, tracking.upstream)).collect(),
    ]
}

/// What differs, for one case.
fn differences(bench: &Bench, seed: u64) -> Vec<String> {
    let case = made(seed);
    let mut found = Vec::new();
    let [theirs, ours] = ["git", "native"].map(|who| bench.copy(who, &case));
    let [git, native_ones] = upstreams(&theirs);
    if git != native_ones {
        found.push(format!("upstreams {native_ones:?}, in Git {git:?}"));
    }

    // a new branch, in a worktree of its own
    let follows = |folder: &Path| {
        let settings = git_try(folder, &["config", "--file", ".git/config", "--get-regexp", "^branch\\.new\\."]);
        (settings.stdout, git_try(folder, &["rev-parse", "-q", "--verify", "refs/heads/new"]).stdout)
    };
    let place = |folder: &Path| folder.with_extension("new");
    for folder in [&theirs, &ours] {
        drop(std::fs::remove_dir_all(place(folder)));
    }
    let start = case.start.trim_start_matches("refs/remotes/");
    let out = git_try(&theirs, &["worktree", "add", "-q", "-b", "new", place(&theirs).to_str().unwrap(), start]);
    let made = native().add_worktree(&location(&ours), &place(&ours), "new", Some(start), None, &Cancel::new());
    if out.ok() != made.is_ok() {
        found.push(format!("a new branch from {start}: {made:?}, in Git {}", out.text()));
    } else if follows(&ours) != follows(&theirs) {
        found.push(format!("a new branch from {start} follows {:?}, in Git {:?}", follows(&ours), follows(&theirs)));
    }

    // the fetch, with and without the prune
    for prune in [false, true] {
        let [theirs, ours] = ["git", "native"].map(|who| bench.copy(who, &case));
        if !prune {
            for folder in [&theirs, &ours] {
                let settings = read(folder, ".git/config").replace("prune = true", "prune = false");
                std::fs::write(folder.join(".git/config"), settings).unwrap();
            }
        }
        let before = references(&ours);
        // (the engine's fetch is all or nothing)
        let out = git_try(&theirs, &["fetch", "-q", "--atomic"]);
        let done = native().fetch(&location(&ours), &Cancel::new(), None);
        let what = if prune { "fetch and prune" } else { "fetch" };
        let (git, native_ones) = (references(&theirs), references(&ours));
        let lost = |after: &[String]| -> Vec<String> {
            let names = |list: &[String]| -> Vec<String> {
                list.iter().map(|line| line.split(' ').next().unwrap().to_string()).collect()
            };
            let after = names(after);
            names(&before).into_iter().filter(|name| !after.contains(name)).collect()
        };
        for name in lost(&native_ones) {
            if !lost(&git).contains(&name) {
                found.push(format!("{what}: LOST {name}, which Git keeps"));
            }
        }
        if out.ok() != done.is_ok() {
            found.push(format!("{what}: {done:?}, in Git {}", out.text()));
        } else if git != native_ones {
            let only = |a: &[String], b: &[String]| -> Vec<String> {
                a.iter().filter(|line| !b.contains(line)).cloned().collect()
            };
            found.push(format!("{what}: ours {:?}, Git {:?}", only(&native_ones, &git), only(&git, &native_ones)));
        } else if out.ok() && read(&ours, ".git/FETCH_HEAD") != read(&theirs, ".git/FETCH_HEAD") {
            let [ours, theirs] = [&ours, &theirs].map(|folder| read(folder, ".git/FETCH_HEAD"));
            found.push(format!("{what}: FETCH_HEAD {ours:?}, in Git {theirs:?}"));
        }
    }
    if !found.is_empty() {
        let (refs, beside) = (case.refs.join(" "), case.beside);
        found.insert(0, format!("seed {seed}, with {refs}, beside {beside:?}\n{}", case.settings));
    }
    found
}

fn number(name: &str, otherwise: u64) -> u64 {
    std::env::var(name).ok().and_then(|text| text.parse().ok()).unwrap_or(otherwise)
}

fn compare(name: &str, from: u64) {
    let bench = Bench::new(name);
    let (from, count) = (number("SGD_RULES_FROM", from), number("SGD_RULES_COUNT", 60));
    let found: Vec<String> = (from..from + count)
        .map(|seed| differences(&bench, seed).join("\n  "))
        .filter(|text| !text.is_empty())
        .collect();
    assert!(found.is_empty(), "{} of {count} differ from Git:\n{}", found.len(), found.join("\n\n"));
}

#[test]
fn rules_made_at_random_do_as_git_does() {
    compare("rules_generated_a", 1);
}

#[test]
fn more_rules_made_at_random_do_as_git_does() {
    compare("rules_generated_b", 1001);
}

#[test]
fn still_more_rules_made_at_random_do_as_git_does() {
    compare("rules_generated_c", 2001);
}
