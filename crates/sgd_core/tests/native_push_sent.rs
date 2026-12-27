//! Which commits a push into a folder sends when the folder has many branches: what is new, and never one too few. Beside
//! Git's push, for generated histories with merges and with dates that go backwards, and for damaged, shallow, grafted and
//! replaced ones.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run, run_input};
use histories::{Random, checkout, damage, history};
use sgd_core::Git;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

/// The same history with files: each commit writes one or two of 30 in folders, often with a content there was before.
fn add_files(work: &Path, seed: u64) {
    let mut random = Random(seed + 9);
    let (mut input, mut is_after_message) = (String::new(), false);
    for line in run(work, &["fast-export", "--all"]).lines() {
        if line.is_empty() && is_after_message {
            for _ in 0..1 + random.below(2) {
                let name = format!("d{}/e{}/f{}", random.below(3), random.below(2), random.below(5));
                input += &format!("M 100644 inline {name}\ndata 3\n{:02}\n\n", random.below(40));
            }
        }
        // (the message is one line, then come the parents)
        is_after_message = line == "m" || is_after_message && (line.starts_with("from ") || line.starts_with("merge "));
        input += line;
        input.push('\n');
    }
    run_input(work, &input, &["fast-import", "--quiet", "--force"]);
    run(work, &["read-tree", "HEAD"]);
}

/// A repository with a history on `main`, and two folders alike that have a part of it on many branches.
struct World {
    work: PathBuf,
    /// For Git and for the engine.
    folders: [PathBuf; 2],
}

impl World {
    fn new(sandbox: &Sandbox, name: &str, seed: u64, commits: usize, skewed: bool, branches: usize) -> World {
        let work = checkout(sandbox, name, seed.is_multiple_of(7));
        history(&work, seed, commits, skewed);
        add_files(&work, seed);
        // (`main` goes to a new branch of the folder, not to an upstream)
        run(&work, &["config", "--remove-section", "branch.main"]);
        let list = run(&work, &["rev-list", "main"]);
        let list: Vec<&str> = list.lines().collect();
        let mut random = Random(seed + 5);
        let format = run(&work, &["rev-parse", "--show-object-format"]);
        let first = sandbox.path(&[&format!("{name}_git.git")]);
        let format = format!("--object-format={}", format.trim());
        run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &format, first.to_str().unwrap()]);
        // (what arrives stays a pack, so that it can be counted; the engine's push always leaves one, and it refuses a
        // folder with settings for what is received)
        run(&first, &["config", "receive.unpackLimit", "1"]);
        run(&first, &["config", "gc.auto", "0"]);
        // (none of the newest: they are what is sent)
        let new = 3 + random.below(12);
        let specs: Vec<String> = (0..branches)
            .map(|number| {
                let at = new + random.below(list.len() as u64 - new);
                format!("{}:refs/heads/topic/{number}", list[at as usize])
            })
            .chain(["refs/remotes/origin/up:refs/heads/up".to_string()])
            .collect();
        let mut push = vec!["push", "--quiet", first.to_str().unwrap()];
        push.extend(specs.iter().map(String::as_str));
        run(&work, &push);
        let second = sandbox.path(&[&format!("{name}_ours.git")]);
        run(&sandbox.root, &["clone", "--quiet", "--mirror", first.to_str().unwrap(), second.to_str().unwrap()]);
        run(&second, &["config", "gc.auto", "0"]);
        World { work, folders: [first, second] }
    }

    /// Pushes `main` with Git and with the engine: whether it went, and what arrived in each folder.
    ///
    /// Whatever `main` needs and the push left out must have had a name in the folder before the push. An object that only
    /// lies there can be cleaned away at any moment, and the pushed branch would be broken.
    fn push(&self) -> [Pushed; 2] {
        [0, 1].map(|side| {
            let (folder, before) = (&self.folders[side], packs(&self.folders[side]));
            let state = references(folder);
            run(&self.work, &["config", "remote.origin.url", folder.to_str().unwrap()]);
            let went = if side == 0 {
                // (a thin pack gets objects of the folder added there, which were not sent)
                let arguments = ["push", "--quiet", "--no-thin", "origin", "main:refs/heads/main"];
                common::command().current_dir(&self.work).args(arguments).output().unwrap().status.success()
            } else {
                let git = native();
                let answer = git.open(&self.work).and_then(|at| git.push(&at, "main", Some("origin"), None));
                if let Err(error) = &answer {
                    println!("the engine: {error:#}");
                }
                answer.is_ok()
            };
            let mut pushed = Pushed { went, commits: BTreeSet::new(), all: BTreeSet::new() };
            for pack in packs(folder).difference(&before) {
                for (id, kind) in objects_in(folder, pack) {
                    if kind == "commit" {
                        pushed.commits.insert(id.clone());
                    }
                    pushed.all.insert(id);
                }
            }
            if went {
                let named: Vec<&str> = state.lines().filter_map(|line| line.split(' ').nth(1)).collect();
                let (named, needed) = (reached(folder, &named), reached(folder, &["refs/heads/main"]));
                let left_out: Vec<&String> = needed.difference(&pushed.all).collect();
                let unsafe_ones: Vec<_> = left_out.iter().filter(|id| !named.contains(**id)).collect();
                assert!(unsafe_ones.is_empty(), "{}: left out and without a name: {unsafe_ones:?}", folder.display());
            } else {
                assert_eq!(references(folder), state, "side {side}: refused, and a branch moved");
            }
            pushed
        })
    }
}

struct Pushed {
    went: bool,
    commits: BTreeSet<String>,
    /// With the folders and files.
    all: BTreeSet<String>,
}

/// Everything that is reached from `tips` (in a shallow repository down to where its history ends).
fn reached(folder: &Path, tips: &[&str]) -> BTreeSet<String> {
    run(folder, &[&["rev-list", "--objects", "--no-object-names"][..], tips].concat())
        .lines()
        .map(str::to_string)
        .collect()
}

fn references(folder: &Path) -> String {
    run(folder, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn packs(folder: &Path) -> BTreeSet<PathBuf> {
    let files = std::fs::read_dir(folder.join("objects/pack")).unwrap().map(|file| file.unwrap().path());
    files.filter(|file| file.extension().is_some_and(|end| end == "idx")).collect()
}

/// The objects of a pack and their kinds.
fn objects_in(folder: &Path, index: &Path) -> Vec<(String, String)> {
    let list = run(folder, &["verify-pack", "-v", index.to_str().unwrap()]);
    list.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (id, kind) = (words.next()?, words.next()?);
            ["commit", "tree", "blob", "tag"].contains(&kind).then(|| (id.to_string(), kind.to_string()))
        })
        .collect()
}

/// What `main` has and no branch of the folder, from two whole lists. Do not ask `rev-list main ^topic` for it: where dates
/// go backwards Git ends that walk early, and names commits as new that the topic has.
fn new_in(world: &World) -> BTreeSet<String> {
    let list =
        |at: &Path, of: &str| -> BTreeSet<String> { run(at, &["rev-list", of]).lines().map(str::to_string).collect() };
    let there = list(&world.folders[0], "--all");
    list(&world.work, "main").difference(&there).cloned().collect()
}

/// The folder is whole: every object in it is read, and all that `main` reaches there is walked and looked up. Answers how
/// many objects that are.
fn assert_whole(folder: &Path, what: &str) -> usize {
    run(folder, &["fsck", "--full", "--strict", "--no-dangling"]);
    let reached = run(folder, &["rev-list", "--objects", "refs/heads/main"]);
    let ids: String = reached.lines().map(|line| format!("{}\n", line.split(' ').next().unwrap())).collect();
    let found = run_input(folder, &ids, &["cat-file", "--batch-check=%(objecttype)"]);
    assert_eq!(found.lines().count(), ids.lines().count(), "{what}");
    for kind in ["commit", "tree", "blob"] {
        assert!(found.lines().any(|line| line == kind), "fixture: {what} has no {kind}");
    }
    assert!(!found.contains("missing"), "{what}: something is missing");
    found.lines().count()
}

/// With dates in order exactly the new commits are sent. With dates out of order one that is there already can be among
/// them, as with Git, but none is missing.
#[test]
fn beside_many_branches_the_new_commits_are_sent() {
    let sandbox = Sandbox::new("push_sent");
    let (mut sent, mut too_many, mut gits) = (0, 0, 0);
    for seed in 1..=24 {
        let skewed = seed % 2 == 0;
        let world = World::new(&sandbox, &format!("h{seed}"), seed, 120, skewed, 40);
        let new = new_in(&world);
        let [git, ours] = world.push();
        assert!(git.went && ours.went, "history {seed}");
        let arrived = &ours.commits;
        assert!(arrived.is_superset(&new), "history {seed}: a new commit was not sent, {:?}", new.difference(arrived));
        if !skewed {
            assert_eq!(*arrived, new, "history {seed}");
        }
        for folder in &world.folders {
            assert_whole(folder, &format!("history {seed}"));
        }
        assert_eq!(reached(&world.folders[1], &["main"]), reached(&world.work, &["main"]), "history {seed}");
        assert!(ours.all.is_subset(&git.all), "history {seed}: more than Git sends");
        assert_eq!(references(&world.folders[0]), references(&world.folders[1]), "history {seed}");
        sent += arrived.len();
        too_many += arrived.len() - new.len();
        gits += git.commits.len().saturating_sub(new.len());
    }
    println!("EVIDENCE|commits sent beside 41 branches|{sent}|{too_many} of them were there already, {gits} with Git");
    assert!(sent > 100, "{sent}");
}

/// A commit that can't be read, in the old part that the folder has or in the new part that is sent. What Git pushes is
/// pushed, and what it refuses is refused; damage in what is sent stops the push before a branch moves. The folder has its
/// own good copy of the old part, so after every push it is whole for all that the branch reaches.
#[test]
fn a_damaged_commit_stops_a_push_where_it_stops_gits() {
    let sandbox = Sandbox::new("push_sent_damaged");
    let (mut wrong, mut went) = (Vec::new(), 0);
    for missing in [true, false] {
        for part in ["old", "a branch of the folder", "sent"] {
            for seed in [11, 13, 16] {
                let what = format!("{part}, {}, history {seed}", if missing { "missing" } else { "damaged" });
                let world = World::new(&sandbox, &what.replace([' ', ','], "_"), seed, 120, seed == 16, 40);
                let new = new_in(&world);
                let id = match part {
                    "old" => run(&world.work, &["rev-list", "--max-parents=0", "main"]),
                    "sent" => run(&world.work, &["rev-list", "--max-count=1", "--skip=1", "--first-parent", "main"]),
                    _ => run(&world.folders[0], &["rev-parse", "refs/heads/topic/3"]),
                };
                let id = id.lines().next().unwrap();
                assert_eq!(new.contains(id), part == "sent", "fixture: {what}");
                damage(&sandbox, &world.work, id, missing);
                let [git_went, ours_went] = world.push().map(|pushed| pushed.went);
                if git_went != ours_went {
                    wrong.push(format!("{what}: pushed by Git {git_went}, by the engine {ours_went}"));
                }
                assert!(part != "sent" || !ours_went, "{what}");
                // (the damage is on this side: the folder is whole after a push, and unchanged after a refused one)
                if ours_went {
                    assert_whole(&world.folders[1], &what);
                    went += 1;
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    println!("EVIDENCE|pushes beside a damaged commit|{went} of 18 went, as with Git");
}

/// The history here ends early (shallow), has other parents (a graft) or another commit in the place of one (a replacement):
/// what is pushed leaves the folder whole, and what Git refuses is refused.
#[test]
fn from_a_cut_or_changed_history_nothing_is_missing_in_the_folder() {
    let sandbox = Sandbox::new("push_sent_cut");
    let mut went = [0; 2];
    for how in ["shallow", "graft", "replace", "shallow there"] {
        for seed in [3, 4, 8, 9] {
            let what = format!("{}_{seed}", how.replace(' ', "_"));
            let world = World::new(&sandbox, &what, seed, 120, seed % 2 == 0, 40);
            let cut = run(&world.work, &["rev-list", "--max-count=1", "--skip=60", "main"]);
            let root = run(&world.work, &["rev-list", "--max-parents=0", "main"]);
            match how {
                "shallow" => std::fs::write(world.work.join(".git/shallow"), &cut).unwrap(),
                "graft" => {
                    std::fs::create_dir_all(world.work.join(".git/info")).unwrap();
                    std::fs::write(world.work.join(".git/info/grafts"), &cut).unwrap();
                }
                "shallow there" => {
                    let there = reached(&world.folders[0], &["--all"]);
                    let cut = run(&world.work, &["rev-list", "main"]);
                    let cut = cut.lines().skip(60).find(|id| there.contains(*id)).unwrap();
                    world.folders.iter().for_each(|at| std::fs::write(at.join("shallow"), format!("{cut}\n")).unwrap());
                }
                _ => drop(run(&world.work, &["replace", cut.trim(), root.lines().next().unwrap()])),
            }
            let pushed = world.push();
            for (side, pushed) in pushed.iter().enumerate() {
                went[side] += usize::from(pushed.went);
                if pushed.went {
                    assert_whole(&world.folders[side], &what);
                }
            }
            assert!(pushed[0].went || !pushed[1].went, "{what}: Git refuses it");
        }
    }
    println!(
        "EVIDENCE|pushes from a cut or changed history|{} of 16 went with Git, {} with the engine",
        went[0], went[1]
    );
    assert!(went[1] > 0);
}

/// An object that lies in the folder without a name is sent all the same: a file, a folder, and a commit with all it has.
#[test]
fn an_object_without_a_name_in_the_folder_is_sent() {
    let sandbox = Sandbox::new("push_sent_unnamed");
    for kind in ["blob", "tree", "commit"] {
        for seed in [21, 22] {
            let what = format!("{kind}_{seed}");
            let world = World::new(&sandbox, &what, seed, 60, false, 20);
            std::fs::create_dir_all(world.work.join("new")).unwrap();
            std::fs::write(world.work.join("new/file"), format!("unnamed {seed}\n")).unwrap();
            run(&world.work, &["add", "new/file"]);
            run(&world.work, &["commit", "--quiet", "-m", "m"]);
            let id = |name: &str| run(&world.work, &["rev-parse", name]).trim().to_string();
            let ids: Vec<String> = ["main:new/file", "main:new", "main:", "main"].map(id).to_vec();
            let few = match kind {
                "blob" => &ids[..1],
                "tree" => &ids[..2],
                _ => &ids[..],
            };
            for folder in &world.folders {
                for id in few {
                    let to = folder.join("objects").join(&id[..2]);
                    std::fs::create_dir_all(&to).unwrap();
                    std::fs::copy(world.work.join(".git/objects").join(&id[..2]).join(&id[2..]), to.join(&id[2..]))
                        .unwrap();
                    run(folder, &["cat-file", "-e", id]);
                }
            }
            for pushed in world.push() {
                assert!(pushed.went, "{what}");
                assert!(ids.iter().all(|id| pushed.all.contains(id)), "{what}: one was not sent");
            }
            for folder in &world.folders {
                run(folder, &["prune", "--expire=now"]);
                assert_whole(folder, &what);
            }
        }
    }
}
