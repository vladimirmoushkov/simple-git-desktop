//! The questions about history without a commit-graph: the number of commits, the ones an upstream lacks (by id, in Git's
//! order), how far a branch and its upstream are apart. Generated histories with merges, with dates that go backwards, loose and
//! packed, with SHA-1 and SHA-256, shallow, with a commit-graph of a part. The right answer is computed here from the parents
//! alone; Git's can have commits too many where dates are out of order. Damaged and missing commits are named. The
//! behaviour is described in artifacts/nogit/design/commit-walk-behaviour.md.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run};
use histories::{Random, checkout, damage, history};
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

/// What the parents alone say, as Git reads them (a shallow boundary has none).
struct Truth(HashMap<String, Vec<String>>);

impl Truth {
    fn read(folder: &Path, tips: &[&str]) -> Truth {
        let list = run(folder, &[&["rev-list", "--parents"], tips].concat());
        let line = |line: &str| {
            let mut ids = line.split(' ').map(str::to_string);
            (ids.next().unwrap(), ids.collect())
        };
        Truth(list.lines().map(line).collect())
    }

    fn reached(&self, tip: &str) -> HashSet<&str> {
        let tip = self.0.get_key_value(tip).unwrap().0.as_str();
        let (mut seen, mut open) = (HashSet::from([tip]), vec![tip]);
        while let Some(id) = open.pop() {
            open.extend(self.0[id].iter().map(String::as_str).filter(|parent| seen.insert(*parent)));
        }
        seen
    }

    /// What `one` has and `two` lacks.
    fn only(&self, one: &str, two: &str) -> HashSet<&str> {
        let two = self.reached(two);
        self.reached(one).into_iter().filter(|id| !two.contains(id)).collect()
    }
}

/// Every answer of the engine is the one the parents give; where Git's list is right, too, the order is Git's. The third number
/// says how many of Git's three answers have commits too many.
fn compare(folder: &Path, what: &str) -> (usize, usize, usize) {
    let git = native();
    let location: RepositoryLocation = git.open(folder).unwrap();
    let id = |name: &str| run(folder, &["rev-parse", name]).trim().to_string();
    let (head, up) = (id("HEAD"), id("origin/up"));
    let truth = Truth::read(folder, &["HEAD", "--remotes"]);
    let (ahead, behind) = (truth.only(&head, &up), truth.only(&up, &head));
    assert_eq!(git.count_commits(&location, &head).unwrap() as usize, truth.reached(&head).len(), "{what}");
    let ours = git.list_unpushed_commits(&location, 100_000).unwrap();
    assert_eq!(ours.ids.iter().map(String::as_str).collect::<HashSet<_>>(), ahead, "{what}: unpushed");
    assert_eq!(ours.ids.len(), ahead.len(), "{what}: one is there twice");
    let theirs = run(folder, &["rev-list", "origin/up..HEAD"]);
    let theirs: Vec<&str> = theirs.lines().collect();
    if theirs.len() == ahead.len() {
        assert_eq!(ours.ids, theirs, "{what}: the order");
    }
    let outgoing = git.list_outgoing_commits(&location, 3).unwrap();
    assert_eq!(outgoing.count, ahead.len(), "{what}: outgoing");
    let incoming = git.list_incoming_commits(&location, 3).unwrap();
    assert_eq!(incoming.count, behind.len(), "{what}: incoming");
    let remotes = run(folder, &["for-each-ref", "--format=%(objectname)", "refs/remotes"]);
    let remotes: HashSet<&str> = remotes.lines().flat_map(|tip| truth.reached(tip)).collect();
    let on_none = truth.reached(&head).difference(&remotes).count();
    assert_eq!(git.list_unpublished_commits(&location, 3).unwrap().count, on_none, "{what}: unpublished");
    let status = git.status(&location).unwrap();
    assert_eq!(
        (status.ahead as usize, status.behind as usize),
        (ahead.len(), behind.len()),
        "{what}: ahead and behind"
    );
    let number = |args: &[&str]| run(folder, args).trim().parse::<usize>().unwrap();
    let apart = run(folder, &["rev-list", "--left-right", "--count", "HEAD...origin/up"]);
    let too_many = usize::from(theirs.len() != ahead.len())
        + usize::from(number(&["rev-list", "--count", "HEAD..origin/up"]) != behind.len())
        + usize::from(apart.trim() != format!("{}\t{}", ahead.len(), behind.len()));
    (ahead.len(), behind.len(), too_many)
}

#[test]
fn generated_histories_are_counted_right() {
    let sandbox = Sandbox::new("walks");
    let (mut ahead, mut behind, mut gits) = (0, 0, 0);
    for seed in 1..=24u64 {
        let (skewed, sha256, large) = (seed % 2 == 0, seed % 3 == 0, seed % 4 == 1);
        let folder = checkout(&sandbox, &format!("r{seed}"), sha256);
        // (a walk of more than 2,000 commits reads them another way)
        history(&folder, seed, if large { 5_000 } else { 300 }, skewed);
        let what = format!("history {seed}, skewed {skewed}, SHA-256 {sha256}, large {large}");
        let (one, two, wrong) = compare(&folder, &what);
        assert!(skewed || wrong == 0, "{what}: Git counts too many with dates in order");
        gits += wrong;
        ahead += usize::from(one > 0);
        behind += usize::from(two > 0);
        if seed % 6 == 1 {
            run(&folder, &["repack", "-adq"]);
            compare(&folder, &format!("{what}, packed"));
        }
    }
    println!("{gits} answers of Git with dates out of order have commits too many");
    assert!(ahead > 12 && behind > 8, "the histories have two sides: {ahead} {behind}");
}

/// A line of common commits that are all dated far too early, and every so often a commit with a right date beside it, which HEAD
/// has as a parent of its own. Each of those is counted for HEAD first and turns out common when the walk has come to its place
/// in the line. The pieces between them are short; together they are longer than what the engine looks at beyond the dates.
#[test]
fn short_lines_of_early_dates_one_after_another_end_no_walk() {
    let sandbox = Sandbox::new("walks_lines");
    for (piece, pieces) in [(250, 2), (150, 6), (390, 4)] {
        let folder = checkout(&sandbox, &format!("r{piece}"), false);
        let (mut commits, mut beside) = (Vec::new(), Vec::new());
        let mut line = None;
        for number in 0..pieces {
            beside.push(commits.len());
            commits.push((number, Vec::new()));
            for step in 0..piece {
                let mut parents = Vec::from_iter(line);
                if step == 0 {
                    parents.push(beside[number]);
                }
                line = Some(commits.len());
                commits.push((number * piece + step, parents));
            }
        }
        // (the commits beside the line are younger than all of it)
        for commit in &beside {
            commits[*commit].0 += 50_000_000;
        }
        let (line, up) = (line.unwrap(), commits.len());
        commits.push((100_000_000, vec![line]));
        commits.push((100_000_000, [&[line], &beside[..]].concat()));
        drawn(&folder, &commits, up + 1, up);
        let (ahead, behind, gits) = compare(&folder, &format!("{pieces} pieces of {piece}"));
        assert_eq!((ahead, behind), (1, 1));
        println!("{pieces} pieces of {piece}: {gits} answers of Git have commits too many");
    }
}

/// Makes the commits (their date and their parents, by number) in `folder`; `main` and `origin/up` are two of them.
fn drawn(folder: &Path, commits: &[(usize, Vec<usize>)], main: usize, up: usize) {
    let mut text = String::new();
    for (number, (date, parents)) in commits.iter().enumerate() {
        // (after a reset without a commit the next one has no parents but those it names)
        write!(text, "reset refs/tmp/x\n\ncommit refs/tmp/x\nmark :{}\n", number + 1).unwrap();
        write!(text, "committer P <p@example.com> {} +0000\ndata 2\nm\n\n", 1_600_000_000 + date).unwrap();
        for (index, parent) in parents.iter().enumerate() {
            writeln!(text, "{} :{}", if index == 0 { "from" } else { "merge" }, parent + 1).unwrap();
        }
        text.push('\n');
    }
    for (name, tip) in [("refs/heads/main", main), ("refs/remotes/origin/up", up)] {
        write!(text, "reset {name}\nfrom :{}\n\n", tip + 1).unwrap();
    }
    common::run_input(folder, &text, &["fast-import", "--quiet", "--force"]);
    run(folder, &["read-tree", "HEAD"]);
    for (key, value) in [
        ("remote.origin.url", "nowhere"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/up"),
        ("core.commitGraph", "false"),
    ] {
        run(folder, &["config", key, value]);
    }
}

/// Two histories in which a commit is counted for one side and is common by a way whose dates are all wrong. In the first the way
/// is a line of 601 commits with one later date in it; in the second it is short and old, beside a long line that is younger.
/// Git 2.56.1 counts one commit too many in both.
#[test]
fn a_way_with_wrong_dates_to_a_counted_commit_is_found() {
    // X, the line from its old end to its new one, and the two tips
    let mut line = vec![(1_000, Vec::new())];
    for number in 1..=601 {
        line.push((if number == 302 { 2_000 } else { 500 }, vec![number - 1]));
    }
    line.extend([(3_000, vec![0, 601]), (3_000, vec![601])]);
    // X; the short way; the long line; where they part, and the two tips
    let mut beside = vec![(1_000, Vec::new()), (10, vec![0]), (10, vec![1])];
    for number in 0..500 {
        beside.push((500 + number, if number == 0 { Vec::new() } else { vec![number + 2] }));
    }
    beside.extend([(1_100, vec![502, 2]), (3_000, vec![0, 503]), (3_000, vec![503])]);
    let sandbox = Sandbox::new("walks_wrong_way");
    for (what, commits) in [("line", line), ("beside", beside)] {
        let (left, right) = (commits.len() - 2, commits.len() - 1);
        for (side, main, up) in [("ahead", left, right), ("behind", right, left)] {
            let folder = checkout(&sandbox, &format!("{what}_{side}"), false);
            drawn(&folder, &commits, main, up);
            let (ahead, behind, gits) = compare(&folder, &format!("{what}, {side}"));
            assert_eq!((ahead, behind), (1, 1));
            println!("{what}, {side}: {gits} answers of Git have commits too many");
        }
    }
}

/// How far many pairs of commits are apart in histories with dates out of order: what the parents alone say, without and with a
/// commit-graph. Git's own numbers can be too high there; those are counted and printed.
#[test]
fn many_branches_are_as_far_from_their_upstream_as_the_parents_say() {
    let sandbox = Sandbox::new("walks_pairs");
    let histories = std::env::var("SGD_WALK_HISTORIES").map_or(6, |count| count.parse().unwrap());
    let (mut wrong, mut too_many, mut pairs, mut from_none) = (Vec::new(), [0, 0], 0, 0);
    for seed in 1..=histories {
        let folder = checkout(&sandbox, &format!("r{seed}"), false);
        history(&folder, seed + 100, 200, true);
        let parents = Truth::read(&folder, &["main", "origin/up"]);
        let mut ids: Vec<&str> = parents.0.keys().map(String::as_str).collect();
        ids.sort_unstable();
        let (mut random, mut refs, mut settings) = (Random(seed * 31 + 7), String::new(), String::new());
        let mut truth = HashMap::new();
        for number in 0..150 {
            let mut pick = || ids[random.below(ids.len() as u64) as usize];
            let (one, two) = (pick(), pick());
            writeln!(refs, "create refs/heads/b{number} {one}\ncreate refs/remotes/origin/b{number} {two}").unwrap();
            writeln!(settings, "[branch \"b{number}\"]\n\tremote = origin\n\tmerge = refs/heads/b{number}").unwrap();
            let apart = (parents.only(one, two).len() as i64, parents.only(two, one).len() as i64);
            truth.insert(format!("b{number}"), apart);
        }
        common::run_input(&folder, &refs, &["update-ref", "--stdin"]);
        let config = folder.join(".git/config");
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + &settings).unwrap();
        let graph = seed % 3 == 0;
        if graph {
            run(&folder, &["config", "core.commitGraph", "true"]);
            run(&folder, &["commit-graph", "write", "--reachable"]);
            assert!(folder.join(".git/objects/info/commit-graph").exists());
        }
        let git = native();
        let details = git.read_branch_details(&git.open(&folder).unwrap(), &Cancel::new()).unwrap();
        for (name, truth) in &truth {
            let range = format!("refs/heads/{name}...refs/remotes/origin/{name}");
            let theirs = run(&folder, &["rev-list", "--left-right", "--count", &range]);
            let mut theirs = theirs.split_whitespace().map(|count| count.parse::<i64>().unwrap());
            let theirs = (theirs.next().unwrap(), theirs.next().unwrap());
            assert!(theirs.0 >= truth.0 && theirs.1 >= truth.1, "Git counts too few: {theirs:?}, {truth:?}");
            pairs += 1;
            too_many[usize::from(graph)] += usize::from(theirs != *truth);
            let ours = &details.tracking[name];
            let ours = (ours.ahead.unwrap(), ours.behind.unwrap());
            from_none += usize::from((truth.0 == 0 && ours.0 > 0) || (truth.1 == 0 && ours.1 > 0));
            if ours != *truth {
                wrong.push(format!("history {seed}, graph {graph}, {name}: ours {ours:?}, the parents {truth:?}"));
            }
        }
    }
    println!(
        "{pairs} pairs; Git counts too many in {} without a commit-graph and in {} with one",
        too_many[0], too_many[1]
    );
    println!("the engine is wrong in {}, in {from_none} it has some where there are none", wrong.len());
    assert!(pairs >= 900 && wrong.is_empty(), "{} of {pairs}: {:#?}", wrong.len(), &wrong[..wrong.len().min(8)]);
}

#[test]
fn a_shallow_history_and_a_commit_graph_of_a_part_are_counted_right() {
    let sandbox = Sandbox::new("walks_partial");
    let server = checkout(&sandbox, "server", false);
    history(&server, 5, 3_000, false);
    run(&server, &["branch", "up", "origin/up"]);
    for depth in ["1", "20", "200"] {
        let clone = sandbox.path(&[&format!("depth{depth}")]);
        let address = format!("file://{}", server.to_str().unwrap().replace('\\', "/"));
        run(
            &sandbox.root,
            &["clone", "--quiet", "--no-single-branch", "--depth", depth, &address, clone.to_str().unwrap()],
        );
        run(&clone, &["config", "branch.main.merge", "refs/heads/up"]);
        assert!(clone.join(".git/shallow").is_file());
        compare(&clone, &format!("depth {depth}"));
    }
    run(&server, &["config", "core.commitGraph", "true"]);
    let old = run(&server, &["rev-list", "--skip=400", "--max-count=1", "HEAD"]);
    common::run_input(&server, &old, &["-c", "core.commitGraph=true", "commit-graph", "write", "--stdin-commits"]);
    assert!(server.join(".git/objects/info/commit-graph").is_file());
    compare(&server, "a commit-graph of a part");
}

/// A commit in the middle that is damaged or missing: no number, and its name in the message. The branch and its
/// upstream above it are still compared.
#[test]
fn a_damaged_or_missing_commit_is_named() {
    let sandbox = Sandbox::new("walks_damaged");
    for (name, commits) in [("few", 60), ("many", 9_000)] {
        for how in ["missing", "damaged"] {
            let folder = checkout(&sandbox, &format!("{name}_{how}"), false);
            history(&folder, 11, commits, false);
            run(&folder, &["update-ref", "refs/remotes/origin/up", &format!("HEAD~{}", commits / 60 + 4)]);
            let list = run(&folder, &["rev-list", "HEAD"]);
            let reached = list.lines().count();
            assert!(commits < 1_000 || reached > 3_000, "{reached}");
            let id = list.lines().nth(reached * 3 / 4).unwrap();
            let tip = |name: &str| run(&folder, &["rev-parse", name]).trim().to_string();
            let before = Truth::read(&folder, &["HEAD", "--remotes"]).only(&tip("HEAD"), &tip("origin/up")).len();
            damage(&sandbox, &folder, id, how == "missing");
            let git = native();
            let location = git.open(&folder).unwrap();
            let error = git.count_commits(&location, list.lines().next().unwrap()).unwrap_err().to_string();
            assert!(error.contains(id), "{name}, {how}: {error}");
            // Git stops at a damaged one that it did not need; the engine may say the number from before, or name the commit
            let theirs = common::command()
                .current_dir(&folder)
                .args(["rev-list", "--count", "origin/up..HEAD"])
                .output()
                .unwrap();
            let ours = git.list_outgoing_commits(&location, 3);
            if theirs.status.success() {
                let theirs = String::from_utf8(theirs.stdout).unwrap();
                assert_eq!(ours.unwrap().count.to_string(), theirs.trim(), "{name}, {how}");
            } else {
                match ours {
                    Ok(ours) => assert_eq!(ours.count, before, "{name}, {how}"),
                    Err(error) => assert!(error.to_string().contains(id), "{name}, {how}: {error}"),
                }
            }
        }
    }
}

/// Where a commit is replaced or grafted, Git counts another history. The engine counts it too or says that it cannot; it
/// never gives the number of the history as it was written.
#[test]
fn a_replaced_or_grafted_commit_gives_no_other_number_than_gits() {
    let sandbox = Sandbox::new("walks_replaced");
    for how in ["replace", "graft"] {
        let folder = checkout(&sandbox, how, false);
        history(&folder, 11, 300, false);
        run(&folder, &["update-ref", "refs/remotes/origin/up", "HEAD~3"]);
        let head = run(&folder, &["rev-parse", "HEAD"]).trim().to_string();
        let (cut, root) =
            (run(&folder, &["rev-parse", "HEAD~9"]), run(&folder, &["rev-list", "--max-parents=0", "HEAD"]));
        let whole = run(&folder, &["rev-list", "--count", "HEAD"]);
        if how == "replace" {
            run(&folder, &["replace", cut.trim(), root.trim()]);
        } else {
            std::fs::create_dir_all(folder.join(".git/info")).unwrap();
            std::fs::write(folder.join(".git/info/grafts"), &cut).unwrap();
        }
        let theirs = run(&folder, &["rev-list", "--count", "HEAD"]);
        assert_ne!(theirs, whole, "{how}: Git counts another history");
        let git = native();
        let location = git.open(&folder).unwrap();
        let answers = [
            git.count_commits(&location, &head).map(|count| (count.to_string(), theirs.trim().to_string())),
            git.list_outgoing_commits(&location, 3).map(|range| {
                (range.count.to_string(), run(&folder, &["rev-list", "--count", "origin/up..HEAD"]).trim().to_string())
            }),
        ];
        for answer in answers {
            match answer {
                Ok((ours, theirs)) => assert_eq!(ours, theirs, "{how}"),
                Err(error) => assert!(sgd_core::unsupported(&error).is_some(), "{how}: {error:#}"),
            }
        }
    }
}
