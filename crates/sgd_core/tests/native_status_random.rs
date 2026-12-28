//! Speed-up twins T1 and T2 (artifacts design note "speedup-native", section 7): random edits of a checkout, and after
//! each one the incremental status (`Git::status_since`, given the paths the step touched, as a watch reports them)
//! compared with a full scan of ours (T1), and that with Git's own (`git status --porcelain=v2`, parsed as the command
//! route reads it; T2).
//!
//! `SGD_STATUS_SEEDS` (comma-separated) and `SGD_STATUS_STEPS` choose the seeds and the number of steps (the defaults
//! are a short functional run; the design's T1 and T2 runs are 2,000 steps). A failure names the seed and the step,
//! with every step before it, so it can be replayed.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, ReadOptions, ReadRoute, RepositoryStatus, WatchJournal};
use std::path::{Path, PathBuf};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count.max(1) as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() { None } else { Some(&items[self.below(items.len())]) }
    }
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}",
        status.head, status.branch, status.upstream, status.ahead, status.behind, status.operation
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

fn native_git() -> Git {
    let git = common::native([]);
    git.set_read_options(ReadOptions { status: ReadRoute::Native, ..ReadOptions::default() });
    git
}

/// The files of the checkout outside `.git` (and outside nested repositories), as paths relative to it with `/`.
fn files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, folder: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    if !path.join(".git").exists() {
                        walk(root, &path, out);
                    }
                }
                Ok(kind) if kind.is_file() => {
                    out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn folders(root: &Path) -> Vec<String> {
    let mut out: Vec<String> =
        files(root).iter().filter_map(|file| file.rsplit_once('/').map(|(folder, _)| folder.to_string())).collect();
    out.sort();
    out.dedup();
    out
}

/// A rule file (`name`) of the top folder, of a fixed folder below it, or of any folder there is.
fn rule_file(rng: &mut Rng, places: &[String], name: &str) -> String {
    match rng.below(4) {
        0 => name.to_string(),
        1 => format!("a/{name}"),
        2 => format!("c/d/{name}"),
        _ => match rng.pick(places) {
            Some(folder) => format!("{folder}/{name}"),
            None => name.to_string(),
        },
    }
}

/// The nested repositories of the checkout (folders with a `.git` of their own).
fn places_with_repositories(root: &Path) -> Vec<String> {
    fn walk(root: &Path, folder: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name() == ".git" || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if path.join(".git").exists() {
                out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            } else {
                walk(root, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

const IGNORE_RULES: [&str; 6] = ["*.log", "build/", "!keep.log", "tmp*", "/top-only.txt", "deep/**/x.bin"];

/// A checkout with some 60 files in nested folders, an ignore file and a few ignored files, committed.
fn fixture(sandbox: &Sandbox) -> PathBuf {
    let repo = sandbox.init("repo");
    for n in 0..60 {
        let folder = ["", "a/", "a/b/", "c/", "c/d/e/", "Mixed Case/"][n % 6];
        sandbox.write(&repo, &format!("{folder}f{n}.txt"), &format!("file {n}\n"));
    }
    sandbox.write(&repo, ".gitignore", &format!("{}\n", IGNORE_RULES[..3].join("\n")));
    sandbox.commit(&repo, "base");
    sandbox.write(&repo, "build/out.o", "ignored\n");
    sandbox.write(&repo, "a/run.log", "ignored\n");
    repo
}

/// One random step on the checkout; returns what it did, in words, and the paths a watch of the working folder reports
/// for it (the fewest it reports: a removed or renamed folder is its own name only, as for a rename).
fn step(rng: &mut Rng, repo: &Path, n: usize, held: &mut Vec<std::fs::File>) -> (String, Vec<String>) {
    let existing = files(repo);
    let tracked_like: Vec<String> =
        existing.iter().filter(|f| !f.ends_with(".gitignore") && !f.ends_with(".gitattributes")).cloned().collect();
    let places = folders(repo);
    let write = |relative: &str, content: &str| {
        let full = repo.join(relative);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    };
    let nothing = |what: &str| (what.to_string(), Vec::new());
    match rng.below(16) {
        0 => {
            let folder = rng.pick(&places).cloned().unwrap_or_default();
            let name = if folder.is_empty() { format!("new{n}.txt") } else { format!("{folder}/new{n}.txt") };
            write(&name, &format!("created at {n}\n"));
            (format!("create {name}"), vec![name])
        }
        1 | 2 => match rng.pick(&tracked_like) {
            Some(file) => {
                write(file, &format!("modified at {n}\n"));
                (format!("modify {file}"), vec![file.clone()])
            }
            None => nothing("nothing to modify"),
        },
        3 => match rng.pick(&tracked_like) {
            Some(file) => {
                std::fs::remove_file(repo.join(file)).unwrap();
                (format!("delete {file}"), vec![file.clone()])
            }
            None => nothing("nothing to delete"),
        },
        4 => match rng.pick(&tracked_like) {
            Some(file) => {
                let to = match file.rsplit_once('/') {
                    Some((folder, _)) => format!("{folder}/moved{n}.txt"),
                    None => format!("moved{n}.txt"),
                };
                std::fs::rename(repo.join(file), repo.join(&to)).unwrap();
                (format!("rename {file} to {to}"), vec![file.clone(), to])
            }
            None => nothing("nothing to rename"),
        },
        5 => match rng.pick(&tracked_like) {
            // a rename that changes only capitals (on a disk that tells capitals apart, a plain rename)
            Some(file) => {
                let (folder, name) = file.rsplit_once('/').map_or(("", file.as_str()), |(f, n)| (f, n));
                let upper = name.to_ascii_uppercase();
                let to = if folder.is_empty() { upper } else { format!("{folder}/{upper}") };
                if to != *file {
                    std::fs::rename(repo.join(file), repo.join(&to)).unwrap();
                }
                (format!("rename {file} to {to} (capitals)"), vec![file.clone(), to])
            }
            None => nothing("nothing to rename"),
        },
        6 => {
            let folder = format!("{}fresh{n}", rng.pick(&places).map(|p| format!("{p}/")).unwrap_or_default());
            let mut touched = vec![folder.clone()];
            for k in 0..(1 + rng.below(4)) {
                write(&format!("{folder}/g{k}.txt"), "fresh\n");
                touched.push(format!("{folder}/g{k}.txt"));
            }
            write(&format!("{folder}/note.log"), "ignored by *.log\n");
            touched.push(format!("{folder}/note.log"));
            (format!("new folder {folder}"), touched)
        }
        7 => match rng.pick(&places) {
            Some(folder) => {
                std::fs::remove_dir_all(repo.join(folder)).unwrap();
                (format!("remove folder {folder}"), vec![folder.clone()])
            }
            None => nothing("no folder to remove"),
        },
        8 => {
            // rules of the top folder (a full scan) or of a folder below it, new or changed
            let count = 1 + rng.below(IGNORE_RULES.len());
            let mut rules: Vec<&str> = IGNORE_RULES.to_vec();
            let start = rng.below(rules.len());
            rules.rotate_left(start);
            rules.truncate(count);
            let file = rule_file(rng, &places, ".gitignore");
            write(&file, &format!("{}\n", rules.join("\n")));
            (format!("ignore rules {rules:?} in {file}"), vec![file])
        }
        14 => {
            // attributes that change how the files below are compared: text or not, and the line endings
            let lines =
                ["*.txt text eol=crlf", "*.txt -text", "*.txt text", "*.log text eol=lf", "f1*.txt text eol=crlf"];
            let count = 1 + rng.below(2);
            let chosen: Vec<&str> = (0..count).map(|_| *rng.pick(&lines).unwrap()).collect();
            let file = rule_file(rng, &places, ".gitattributes");
            write(&file, &format!("{}\n", chosen.join("\n")));
            (format!("attributes {chosen:?} in {file}"), vec![file])
        }
        15 => {
            // a rule file removed (of ignore rules or attributes)
            let rules: Vec<&String> =
                existing.iter().filter(|f| f.ends_with(".gitignore") || f.ends_with(".gitattributes")).collect();
            match rng.pick(&rules) {
                Some(file) => {
                    std::fs::remove_file(repo.join(file)).unwrap();
                    (format!("remove {file}"), vec![file.to_string()])
                }
                None => nothing("no rule file to remove"),
            }
        }
        9 => {
            let folder = format!("{}nested{n}", rng.pick(&places).map(|p| format!("{p}/")).unwrap_or_default());
            write(&format!("{folder}/inside.txt"), "a repository of its own\n");
            run(&repo.join(&folder), &["init", "--quiet", "--initial-branch=main"]);
            let touched = vec![folder.clone(), format!("{folder}/inside.txt"), format!("{folder}/.git/HEAD")];
            (format!("nested repository {folder}"), touched)
        }
        10 => match rng.pick(&existing) {
            // the index changes (a full scan); the working folder does not
            Some(file) => {
                run(repo, &["add", "--force", "--", file]);
                (format!("stage {file}"), vec![".git/index".to_string()])
            }
            None => nothing("nothing to stage"),
        },
        13 => {
            // inside a nested repository: Git shows the folder, never what is in it
            let nested: Vec<String> = places_with_repositories(repo);
            match rng.pick(&nested) {
                Some(folder) => {
                    let name = format!("{folder}/inner{n}.txt");
                    write(&name, "inside a nested repository\n");
                    (format!("write {name}"), vec![name])
                }
                None => nothing("no nested repository"),
            }
        }
        11 => match rng.pick(&tracked_like) {
            // written with the same size and contents as before: the time changes, the file does not
            Some(file) => {
                let contents = std::fs::read(repo.join(file)).unwrap();
                std::fs::write(repo.join(file), contents).unwrap();
                (format!("rewrite {file} unchanged"), vec![file.clone()])
            }
            None => nothing("nothing to rewrite"),
        },
        _ => match rng.pick(&tracked_like) {
            // written, and kept open by "another program" (sharing everything, as editors do) until a few steps on
            Some(file) => {
                write(file, &format!("held at {n}\n"));
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    if let Ok(handle) = std::fs::OpenOptions::new().read(true).share_mode(7).open(repo.join(file)) {
                        held.push(handle);
                    }
                }
                #[cfg(not(windows))]
                if let Ok(handle) = std::fs::File::open(repo.join(file)) {
                    held.push(handle);
                }
                if held.len() > 3 {
                    held.remove(0);
                }
                (format!("write and hold {file}"), vec![file.clone()])
            }
            None => nothing("nothing to hold"),
        },
    }
}

fn seeds() -> Vec<u64> {
    std::env::var("SGD_STATUS_SEEDS")
        .ok()
        .map(|text| text.split(',').filter_map(|seed| seed.trim().parse().ok()).collect())
        .filter(|seeds: &Vec<u64>| !seeds.is_empty())
        .unwrap_or_else(|| vec![0x5eed_0001, 0x5eed_0002])
}

fn steps() -> usize {
    std::env::var("SGD_STATUS_STEPS").ok().and_then(|text| text.parse().ok()).unwrap_or(60)
}

/// T1 and T2: after every random step, the incremental status (given the paths the step touched) equals a full scan of
/// ours, and that equals Git's.
#[test]
fn random_edits_give_the_full_scans_and_gits_status_after_every_step() {
    let steps = steps();
    for seed in seeds() {
        let sandbox = Sandbox::new(&format!("status_random_{seed:x}"));
        let repo = fixture(&sandbox);
        let git = native_git();
        let location = git.open(&repo).expect("open");
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut done: Vec<String> = Vec::new();
        let mut held: Vec<std::fs::File> = Vec::new();
        let (mut incremental, mut native) = (0, 0);
        // the first read has no journal: a full scan, kept at position 0
        git.status_since(&location, &WatchJournal { since: u64::MAX, now: 0, paths: None }).expect("status");
        for n in 0..steps {
            // one to three steps between two statuses; now and then the watch lost events (a full scan)
            let mut touched = Vec::new();
            for k in 0..1 + rng.below(3) {
                let (what, paths) = step(&mut rng, &repo, n * 4 + k, &mut held);
                done.push(format!("{n}: {what} {paths:?}"));
                touched.extend(paths);
            }
            let lost = rng.below(25) == 0;
            if lost {
                done.push(format!("{n}: the watch lost events"));
            }
            let journal =
                WatchJournal { since: n as u64, now: n as u64 + 1, paths: if lost { None } else { Some(touched) } };
            let ours = git.status_since(&location, &journal).expect("incremental status");
            if git.last_route("status") == Some("incremental") {
                incremental += 1;
            }
            let full = git.status(&location).expect("status");
            if git.last_route("status") == Some("native") {
                native += 1;
            }
            let history = || done.join("\n");
            assert_eq!(full, ours, "seed {seed:#x}, step {n}: incremental against full; the steps:\n{}", history());
            let theirs = common::oracle::workspace_status(&repo).expect("git status");
            assert_eq!(
                describe(&theirs),
                describe(&full),
                "seed {seed:#x}, step {n}: ours against Git's:\n{}",
                history()
            );
        }
        drop(held);
        eprintln!(
            "EVIDENCE|status random|seed {seed:#x}: {steps} steps; incremental {incremental} times, the full scan in \
             process {native} times; every incremental status equal to the full scan, every full scan to Git's"
        );
        assert!(native * 2 >= steps, "seed {seed:#x}: the built-in status declined too often ({native})");
        assert!(incremental * 3 >= steps, "seed {seed:#x}: too few incremental statuses ({incremental})");
    }
}
