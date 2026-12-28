//! What the page "Compare branches" asks the engine, against Git: the counts of `rev-list --left-right --count`, the merge
//! base `git diff a...b` takes, the commits of `git log a..b` and the files of `git diff --name-status -M`. Every pair is
//! asked in both directions.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run};
use histories::{Random, checkout, damage, history};
use sgd_core::{
    BranchComparison, Cancel, Commit, CommitFile, CommonCommit, DiffKind, DiffRequest, Git, RepositoryLocation,
    is_cancelled,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn open(folder: &Path) -> (Git, RepositoryLocation) {
    let git = native();
    let location = git.open(folder).unwrap();
    (git, location)
}

// ---- repositories ----

/// Commits without files: the committer date and the parents (earlier numbers) of each; `c<number>` is a branch at each.
fn draw(folder: &Path, commits: &[(i64, Vec<usize>)]) {
    let mut text = String::new();
    for (number, (date, parents)) in commits.iter().enumerate() {
        let who = format!("P <p@example.com> {date} +0000");
        let message = format!("commit {number}\n");
        writeln!(text, "commit refs/heads/c{number}\nmark :{}", number + 1).unwrap();
        write!(text, "author {who}\ncommitter {who}\ndata {}\n{message}", message.len()).unwrap();
        for (index, parent) in parents.iter().enumerate() {
            writeln!(text, "{} :{}", if index == 0 { "from" } else { "merge" }, parent + 1).unwrap();
        }
        text.push('\n');
    }
    common::run_input(folder, &text, &["fast-import", "--quiet"]);
}

fn ids(folder: &Path, count: usize) -> Vec<String> {
    let refs = run(folder, &["for-each-ref", "--format=%(refname:short) %(objectname)", "refs/heads"]);
    let refs: HashMap<&str, &str> = refs.lines().filter_map(|line| line.split_once(' ')).collect();
    (0..count).map(|number| refs[format!("c{number}").as_str()].to_string()).collect()
}

const DAY: i64 = 1_000_000_000;

/// A repository and the pairs of commits that are asked in it.
struct Shape {
    name: String,
    folder: PathBuf,
    pairs: Vec<(String, String)>,
}

fn drawn(
    sandbox: &Sandbox,
    name: &str,
    sha256: bool,
    commits: &[(i64, Vec<usize>)],
    pairs: &[(usize, usize)],
) -> Shape {
    let folder = checkout(sandbox, name, sha256);
    draw(&folder, commits);
    let ids = ids(&folder, commits.len());
    let pairs = pairs.iter().map(|(one, two)| (ids[*one].clone(), ids[*two].clone())).collect();
    Shape { name: name.to_string(), folder, pairs }
}

fn line(dates_and_parents: &[(i64, &[usize])]) -> Vec<(i64, Vec<usize>)> {
    dates_and_parents.iter().map(|(date, parents)| (DAY + date, parents.to_vec())).collect()
}

/// Two merges of the same two commits, dated `first` and `second`, and a commit on each.
fn crossed(sandbox: &Sandbox, name: &str, sha256: bool, first: i64, second: i64) -> Shape {
    let commits =
        line(&[(0, &[]), (first, &[0]), (second, &[0]), (300, &[1, 2]), (400, &[2, 1]), (500, &[3]), (600, &[4])]);
    drawn(sandbox, name, sha256, &commits, &[(5, 6), (3, 4), (5, 4), (3, 6)])
}

/// Linear, merged, crossed and unrelated histories.
fn shapes(sandbox: &Sandbox, sha256: bool) -> Vec<Shape> {
    let linear = line(&[(0, &[]), (1, &[0]), (2, &[1]), (3, &[2]), (4, &[3])]);
    let merged = line(&[(0, &[]), (1, &[0]), (2, &[0]), (3, &[1]), (4, &[2]), (5, &[3, 2]), (6, &[4]), (7, &[5])]);
    let apart = line(&[(0, &[]), (1, &[0]), (2, &[]), (3, &[2]), (4, &[1])]);
    vec![
        drawn(sandbox, "linear", sha256, &linear, &[(4, 1), (2, 2), (0, 4), (3, 4)]),
        drawn(sandbox, "merged", sha256, &merged, &[(7, 6), (5, 4), (7, 2), (3, 6)]),
        crossed(sandbox, "crossed", sha256, 100, 200),
        crossed(sandbox, "crossed_back", sha256, 200, 100),
        crossed(sandbox, "one_date", sha256, 100, 100),
        drawn(sandbox, "unrelated", sha256, &apart, &[(4, 3), (0, 2)]),
    ]
}

fn generated(sandbox: &Sandbox, seeds: std::ops::Range<u64>, commits: usize) -> Vec<Shape> {
    seeds
        .map(|seed| {
            let folder = checkout(sandbox, &format!("g{seed}"), seed % 9 == 4);
            history(&folder, seed, commits, seed % 2 == 0);
            let all = run(&folder, &["rev-list", "--all"]);
            let all: Vec<&str> = all.lines().collect();
            let id = |name: &str| run(&folder, &["rev-parse", name]).trim().to_string();
            let mut random = Random(seed * 31 + 7);
            let mut pick = || all[random.below(all.len() as u64) as usize].to_string();
            let mut pairs = vec![(id("main"), id("origin/up"))];
            pairs.extend((0..4).map(|_| (pick(), pick())));
            Shape { name: format!("generated {seed}"), folder, pairs }
        })
        .collect()
}

// ---- Git's answers ----

fn git_says(folder: &Path, args: &[&str]) -> std::process::Output {
    common::command().current_dir(folder).args(args).output().unwrap()
}

/// `git merge-base --all one two`, in its order; empty when there is none.
fn gits_bases(folder: &Path, one: &str, two: &str) -> Vec<String> {
    let output = git_says(folder, &["merge-base", "--all", one, two]);
    assert!(matches!(output.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().lines().map(str::to_string).collect()
}

/// The merge base `git diff one...two` takes: the one its warning names when there are several.
fn gits_base(folder: &Path, one: &str, two: &str) -> Option<String> {
    let output = git_says(folder, &["diff", "--name-status", &format!("{one}...{two}")]);
    let said = String::from_utf8(output.stderr).unwrap();
    if output.status.code() == Some(128) {
        assert!(said.contains("no merge base"), "{said}");
        return None;
    }
    assert!(output.status.success(), "{said}");
    if let Some((_, used)) = said.split_once("multiple merge bases, using ") {
        return Some(used.trim().to_string());
    }
    let bases = gits_bases(folder, one, two);
    assert_eq!(bases.len(), 1, "{said}");
    bases.into_iter().next()
}

/// What the parents alone say; Git can count too many where dates are out of order.
struct Parents(HashMap<String, Vec<String>>);

impl Parents {
    fn read(folder: &Path) -> Parents {
        let list = run(folder, &["rev-list", "--parents", "--all"]);
        let line = |line: &str| {
            let mut ids = line.split(' ').map(str::to_string);
            (ids.next().unwrap(), ids.collect())
        };
        Parents(list.lines().map(line).collect())
    }

    fn reached<'a>(&'a self, tip: &'a str) -> HashSet<&'a str> {
        let (mut seen, mut open) = (HashSet::from([tip]), vec![tip]);
        while let Some(id) = open.pop() {
            open.extend(self.0[id].iter().map(String::as_str).filter(|parent| seen.insert(*parent)));
        }
        seen
    }

    fn counts(&self, one: &str, two: &str) -> (usize, usize) {
        let (one, two) = (self.reached(one), self.reached(two));
        (one.difference(&two).count(), two.difference(&one).count())
    }
}

fn counts_of_git(folder: &Path, one: &str, two: &str) -> (usize, usize) {
    let text = run(folder, &["rev-list", "--left-right", "--count", &format!("{one}...{two}")]);
    let (left, right) = text.trim().split_once('\t').unwrap();
    (left.parse().unwrap(), right.parse().unwrap())
}

fn log_of_git(folder: &Path, without: &str, tip: &str) -> Vec<Commit> {
    let range = format!("{without}..{tip}");
    let text = run(folder, &["log", "-z", "--format=%H%x00%P%x00%an%x00%aI%x00%s", &range, "--"]);
    let fields: Vec<&str> = text.split('\0').collect();
    fields
        .as_chunks::<5>()
        .0
        .iter()
        .map(|fields| Commit {
            id: fields[0].to_string(),
            parents: fields[1].split(' ').filter(|parent| !parent.is_empty()).map(str::to_string).collect(),
            author: fields[2].to_string(),
            date: fields[3].to_string(),
            subject: fields[4].to_string(),
        })
        .collect()
}

fn date_of(folder: &Path, id: &str) -> String {
    run(folder, &["log", "--max-count=1", "--format=%ct", id]).trim().to_string()
}

/// Compares the counts and the base of one pair; returns our answer.
fn check(git: &Git, location: &RepositoryLocation, shape: &Shape, one: &str, two: &str) -> BranchComparison {
    let (folder, what) = (&shape.folder, format!("{}: {one} and {two}", shape.name));
    let found = git.compare_commits(location, one, two, &Cancel::new()).unwrap();
    assert_eq!((found.one.as_str(), found.two.as_str()), (one, two), "{what}");
    let truth = Parents::read(folder).counts(one, two);
    assert_eq!((found.ahead, found.behind), truth, "{what}: counts");
    let gits = counts_of_git(folder, one, two);
    assert!(gits == truth || shape.name.starts_with("generated"), "{what}: Git counts {gits:?}");
    let bases = gits_bases(folder, one, two);
    let (forth, back) = (gits_base(folder, one, two), gits_base(folder, two, one));
    match &found.base {
        CommonCommit::None => assert!(bases.is_empty(), "{what}: Git has {bases:?}"),
        CommonCommit::One(id) if one == two => assert_eq!(id, one, "{what}"),
        CommonCommit::One(id) => {
            assert_eq!(bases.len(), 1, "{what}: several bases {bases:?}");
            assert_eq!((forth.as_ref(), back.as_ref()), (Some(id), Some(id)), "{what}");
        }
        CommonCommit::Newest(id) => {
            assert!(bases.len() > 1, "{what}: one base {bases:?}");
            assert_eq!((forth.as_ref(), back.as_ref()), (Some(id), Some(id)), "{what}");
        }
        CommonCommit::Uncertain => {
            let dates: HashSet<String> = bases.iter().map(|id| date_of(folder, id)).collect();
            assert!(dates.len() < bases.len(), "{what}: uncertain although the dates differ: {bases:?}");
        }
    }
    found
}

/// Counts and base in both directions, and the two answers are each other's mirror.
fn check_both(git: &Git, location: &RepositoryLocation, shape: &Shape, one: &str, two: &str) -> BranchComparison {
    let forth = check(git, location, shape, one, two);
    let back = check(git, location, shape, two, one);
    assert_eq!((forth.ahead, forth.behind), (back.behind, back.ahead), "{}", shape.name);
    forth
}

fn all_commits(
    git: &Git,
    location: &RepositoryLocation,
    tip: &str,
    without: &str,
    size: usize,
    total: usize,
) -> Vec<Commit> {
    let mut commits = Vec::new();
    for page in 0.. {
        let found = git.list_commits_without(location, tip, without, page, size, total, &Cancel::new()).unwrap();
        assert_eq!(found.number, page);
        assert_eq!(found.has_next, (page + 1) * size < total);
        commits.extend(found.items);
        if !found.has_next {
            break;
        }
    }
    commits
}

/// The commits of both sides of a pair, where Git's own list has the commits the parents give.
fn check_lists(git: &Git, location: &RepositoryLocation, shape: &Shape, one: &str, two: &str) {
    let found = git.compare_commits(location, one, two, &Cancel::new()).unwrap();
    for (tip, without, total) in [(one, two, found.ahead), (two, one, found.behind)] {
        let what = format!("{}: {without}..{tip}", shape.name);
        // Small pages, so that every list here is read in several: together they are the count, each commit once.
        let ours = all_commits(git, location, tip, without, 7, total);
        assert_eq!(ours.len(), total, "{what}");
        assert_eq!(ours.iter().map(|commit| commit.id.as_str()).collect::<HashSet<_>>().len(), total, "{what}");
        let theirs = log_of_git(&shape.folder, without, tip);
        if theirs.len() == total {
            assert_eq!(ours, theirs, "{what}");
        } else {
            assert!(shape.name.starts_with("generated"), "{what}: Git lists {}", theirs.len());
        }
    }
}

fn check_shape(shape: &Shape) -> Vec<BranchComparison> {
    let (git, location) = open(&shape.folder);
    shape
        .pairs
        .iter()
        .map(|(one, two)| {
            check_lists(&git, &location, shape, one, two);
            check_both(&git, &location, shape, one, two)
        })
        .collect()
}

// ---- counts, base, commits ----

#[test]
fn the_counts_are_those_of_left_right() {
    let sandbox = Sandbox::new("compare_counts");
    for shape in shapes(&sandbox, false) {
        check_shape(&shape);
    }
}

#[test]
fn generated_histories_are_counted_and_listed_as_git_does() {
    let sandbox = Sandbox::new("compare_generated");
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for shape in generated(&sandbox, 1..41, 120) {
        for found in check_shape(&shape) {
            let kind = match found.base {
                CommonCommit::None => "none",
                CommonCommit::One(_) => "one",
                CommonCommit::Newest(_) => "newest",
                CommonCommit::Uncertain => "uncertain",
            };
            *kinds.entry(kind).or_default() += 1;
        }
    }
    println!("bases: {kinds:?}");
    assert!(kinds.get("newest").is_some_and(|count| *count > 0), "no pair with several bases: {kinds:?}");
}

#[test]
fn the_commits_only_on_one_side_come_in_gits_order() {
    let sandbox = Sandbox::new("compare_order");
    let folder = checkout(&sandbox, "r", false);
    // authors, zones, subjects of several lines, and dates that do not rise along the line
    let mut text = String::new();
    let commits: [(&str, i64, &str, &str, Option<usize>); 7] = [
        ("Ann Author", 0, "+0000", "base\n", None),
        ("Bea Author", 50, "+0530", "a subject\non two lines\n\nand a body\n", Some(1)),
        ("Cem Author", 20, "-0700", "an older child\n", Some(2)),
        ("Dee Author", 40, "+0000", "side one\n", Some(1)),
        ("Eve Author", 90, "+1400", "  spaces first\n", Some(4)),
        ("Ann Author", 60, "+0000", "after\n", Some(3)),
        ("Bea Author", 30, "-0030", "side three\n", Some(5)),
    ];
    for (number, (name, date, zone, message, parent)) in commits.iter().enumerate() {
        let who = format!("{name} <a@example.com> {} {zone}", DAY + date);
        writeln!(text, "commit refs/heads/c{number}\nmark :{}", number + 1).unwrap();
        write!(text, "author {who}\ncommitter {who}\ndata {}\n{message}", message.len()).unwrap();
        if let Some(parent) = parent {
            writeln!(text, "from :{parent}").unwrap();
        }
        text.push('\n');
    }
    common::run_input(&folder, &text, &["fast-import", "--quiet"]);
    let ids = ids(&folder, commits.len());
    let pairs = vec![(ids[5].clone(), ids[6].clone()), (ids[5].clone(), ids[0].clone())];
    let shape = Shape { name: "order".to_string(), folder, pairs };
    check_shape(&shape);
}

#[test]
fn the_pages_together_are_the_whole_range() {
    let sandbox = Sandbox::new("compare_pages");
    let mut commits = line(&[(0, &[]), (1, &[0])]);
    for number in 2..452 {
        commits.push((DAY + number as i64, vec![if number == 2 { 0 } else { number - 1 }]));
    }
    let shape = drawn(&sandbox, "long", false, &commits, &[(451, 1)]);
    let (git, location) = open(&shape.folder);
    let (one, two) = &shape.pairs[0];
    let found = check_both(&git, &location, &shape, one, two);
    assert_eq!(found.ahead, 450);
    let first = git.list_commits_without(&location, one, two, 0, 200, 450, &Cancel::new()).unwrap();
    assert_eq!((first.items.len(), first.has_next), (200, true));
    let last = git.list_commits_without(&location, one, two, 2, 200, 450, &Cancel::new()).unwrap();
    assert_eq!((last.items.len(), last.has_next), (50, false));
    let all = all_commits(&git, &location, one, two, 200, 450);
    assert_eq!(all, log_of_git(&shape.folder, two, one));
    assert_eq!(all.iter().map(|commit| commit.id.as_str()).collect::<HashSet<_>>().len(), 450);
}

#[test]
fn where_dates_are_out_of_order_the_commits_the_parents_give_are_counted() {
    let sandbox = Sandbox::new("compare_dates");
    let commits: Vec<(i64, Vec<usize>)> = [
        (1000, vec![]),
        (1844, vec![0]),
        (1020, vec![1]),
        (89, vec![2, 0]),
        (1462, vec![3]),
        (1050, vec![4]),
        (1060, vec![3]),
        (1090, vec![5, 6]),
        (1100, vec![7]),
        (1995, vec![8, 1]),
    ]
    .into_iter()
    .map(|(date, parents)| (DAY + date, parents))
    .collect();
    let shape = drawn(&sandbox, "r", false, &commits, &[(9, 8)]);
    let (git, location) = open(&shape.folder);
    let (one, two) = &shape.pairs[0];
    // `one` is a child of `two`, and its other parent is in `two`'s history too: it has one commit that `two` lacks.
    // Git 2.56.1 stops its walk early here and says two.
    assert_eq!(counts_of_git(&shape.folder, one, two), (2, 0));
    let found = git.compare_commits(&location, one, two, &Cancel::new()).unwrap();
    assert_eq!((found.ahead, found.behind), (1, 0));
    let listed = all_commits(&git, &location, one, two, 1, found.ahead);
    assert_eq!(listed.iter().map(|commit| &commit.id).collect::<Vec<_>>(), [one]);
}

#[test]
fn the_base_is_the_commit_git_takes() {
    let sandbox = Sandbox::new("compare_base");
    for (name, first, second, newer) in [("later_second", 100, 200, 2), ("later_first", 200, 100, 1)] {
        let shape = crossed(&sandbox, name, false, first, second);
        let (git, location) = open(&shape.folder);
        let ids = ids(&shape.folder, 7);
        let found = check_both(&git, &location, &shape, &ids[5], &ids[6]);
        assert_eq!(found.base, CommonCommit::Newest(ids[newer].clone()), "{name}");
    }
}

#[test]
fn bases_of_one_date_are_gits_or_uncertain() {
    let sandbox = Sandbox::new("compare_one_date");
    let shape = crossed(&sandbox, "r", false, 100, 100);
    check_shape(&shape);
    // three merges of three commits of one date, in every order of parents
    let commits = line(&[
        (0, &[]),
        (100, &[0]),
        (100, &[0]),
        (100, &[0]),
        (200, &[1, 2, 3]),
        (200, &[3, 2, 1]),
        (200, &[2, 1, 3]),
    ]);
    check_shape(&drawn(&sandbox, "three", false, &commits, &[(4, 5), (4, 6), (5, 6)]));
}

#[test]
fn unrelated_histories_have_no_base() {
    let sandbox = Sandbox::new("compare_unrelated");
    let commits = line(&[(0, &[]), (1, &[0]), (2, &[]), (3, &[2])]);
    let shape = drawn(&sandbox, "r", false, &commits, &[(1, 3)]);
    let (git, location) = open(&shape.folder);
    let (one, two) = &shape.pairs[0];
    let found = check_both(&git, &location, &shape, one, two);
    assert_eq!((found.base, found.ahead, found.behind), (CommonCommit::None, 2, 2));
    assert_eq!(gits_base(&shape.folder, one, two), None);
}

#[test]
fn a_commit_graph_changes_nothing() {
    let sandbox = Sandbox::new("compare_graph");
    let mut all = shapes(&sandbox, false);
    all.extend(generated(&sandbox, 41..53, 120));
    for shape in &all {
        run(&shape.folder, &["config", "core.commitGraph", "true"]);
        run(&shape.folder, &["commit-graph", "write", "--reachable"]);
        check_shape(shape);
    }
}

#[test]
fn sha256_repositories_compare_alike() {
    let sandbox = Sandbox::new("compare_sha256");
    for shape in shapes(&sandbox, true) {
        for found in check_shape(&shape) {
            assert_eq!(found.one.len(), 64);
        }
    }
    let folder = worked(&sandbox, "files", true, 3);
    check_views(&folder, "...");
    check_views(&folder, "..");
}

#[test]
fn a_shallow_clone_compares_what_it_has() {
    let sandbox = Sandbox::new("compare_shallow");
    // two sides of three commits above a common one, which has two below it
    let commits = line(&[(0, &[]), (1, &[0]), (2, &[1]), (3, &[2]), (4, &[3]), (5, &[2]), (6, &[5]), (7, &[6])]);
    let source = drawn(&sandbox, "source", false, &commits, &[]);
    let ids = ids(&source.folder, commits.len());
    run(&source.folder, &["branch", "-f", "main", "c4"]);
    // (a branch at every commit would make every depth the whole history)
    for number in [0, 1, 2, 3, 5, 6] {
        run(&source.folder, &["branch", "-q", "-D", &format!("c{number}")]);
    }
    for (depth, name) in [(2, "cut"), (4, "whole_base")] {
        let folder = sandbox.path(&[name]);
        let url = format!("file://{}", source.folder.to_str().unwrap().replace('\\', "/"));
        let depth = format!("--depth={depth}");
        run(&sandbox.root, &["clone", "--quiet", &depth, "--no-single-branch", &url, folder.to_str().unwrap()]);
        let id = |name: &str| run(&folder, &["rev-parse", &format!("origin/{name}")]).trim().to_string();
        let shape = Shape { name: name.to_string(), pairs: vec![(id("c4"), id("c7"))], folder };
        let found = check_shape(&shape);
        assert!(found[0].is_shallow, "{name}");
        assert_eq!(found[0].base == CommonCommit::None, name == "cut", "{name}: {:?}", found[0].base);
        let (git, location) = open(&shape.folder);
        let (one, two) = &shape.pairs[0];
        same_files(&git, &location, &shape.folder, one, two, &format!("{one}..{two}"));
    }
    let (git, location) = open(&source.folder);
    assert!(!git.compare_commits(&location, &ids[4], &ids[7], &Cancel::new()).unwrap().is_shallow);
}

// ---- failures ----

#[test]
fn a_missing_commit_tree_or_blob_is_named() {
    let sandbox = Sandbox::new("compare_damage");
    for (name, missing) in [("missing", true), ("spoiled", false)] {
        let commits = line(&[(0, &[]), (1, &[0]), (2, &[1]), (3, &[2]), (4, &[1])]);
        let shape = drawn(&sandbox, name, false, &commits, &[]);
        let ids = ids(&shape.folder, commits.len());
        damage(&sandbox, &shape.folder, &ids[2], missing);
        let (git, location) = open(&shape.folder);
        let cancel = Cancel::new();
        let error = git.compare_commits(&location, &ids[3], &ids[4], &cancel).unwrap_err().to_string();
        assert!(error.contains(&ids[2]), "{name}: {error}");
        let error = git.list_commits_without(&location, &ids[3], &ids[4], 0, 10, 2, &cancel).unwrap_err().to_string();
        assert!(error.contains(&ids[2]), "{name}: {error}");
    }
    // the tree of a folder, and the content of a file that has to be read to pair a rename
    let text = |last: &str| (0..20).map(|line| format!("line {line}\n")).collect::<String>() + last;
    for (name, missing, object) in [
        ("tree_missing", true, "new:folder"),
        ("tree_spoiled", false, "new:folder"),
        ("blob_missing", true, "old:moved_from"),
        ("blob_spoiled", false, "new:moved_to"),
    ] {
        let mut import = Import::new(checkout(&sandbox, name, false));
        import.commit("old", &[], &[file("folder/x", "one\n"), file("moved_from", &text(""))]);
        import.commit("new", &["old"], &[file("folder/x", "two\n"), file("moved_to", &text("more\n"))]);
        let folder = import.done();
        let id = run(&folder, &["rev-parse", object]).trim().to_string();
        let (old, new) = (head_of(&folder, "old"), head_of(&folder, "new"));
        damage(&sandbox, &folder, &id, missing);
        let (git, location) = open(&folder);
        let error = git.list_changed_files(&location, &old, &new, &Cancel::new()).unwrap_err().to_string();
        assert!(error.contains(&id), "{name}: {error}");
    }
}

#[test]
fn replaced_and_grafted_commits_are_refused_by_name() {
    let sandbox = Sandbox::new("compare_replaced");
    let commits = line(&[(0, &[]), (1, &[0]), (2, &[1]), (3, &[0])]);
    for (name, reason) in [("replaced", "replaced objects"), ("grafted", "grafted commits")] {
        let shape = drawn(&sandbox, name, false, &commits, &[]);
        let ids = ids(&shape.folder, commits.len());
        if name == "replaced" {
            run(&shape.folder, &["replace", &ids[1], &ids[3]]);
        } else {
            let info = shape.folder.join(".git/info");
            std::fs::create_dir_all(&info).unwrap();
            std::fs::write(info.join("grafts"), format!("{} {}\n", ids[2], ids[0])).unwrap();
        }
        let (git, location) = open(&shape.folder);
        let cancel = Cancel::new();
        for error in [
            git.compare_commits(&location, &ids[2], &ids[3], &cancel).unwrap_err(),
            git.list_commits_without(&location, &ids[2], &ids[3], 0, 10, 2, &cancel).unwrap_err(),
            git.list_changed_files(&location, &ids[2], &ids[3], &cancel).unwrap_err(),
        ] {
            assert!(error.to_string().contains(reason), "{name}: {error}");
        }
    }
}

#[test]
fn a_cancelled_read_ends_and_says_so() {
    let sandbox = Sandbox::new("compare_cancel");
    let shape = drawn(&sandbox, "r", false, &line(&[(0, &[]), (1, &[0]), (2, &[0])]), &[(1, 2)]);
    let (git, location) = open(&shape.folder);
    let (one, two) = &shape.pairs[0];
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(is_cancelled(&git.compare_commits(&location, one, two, &cancel).unwrap_err()));
    assert!(is_cancelled(&git.list_commits_without(&location, one, two, 0, 10, 1, &cancel).unwrap_err()));
    assert!(is_cancelled(&git.list_changed_files(&location, one, two, &cancel).unwrap_err()));
}

/// Every file of the Git directory with its size and time.
fn listing(folder: &Path) -> BTreeMap<PathBuf, (u64, std::time::SystemTime)> {
    let mut files = BTreeMap::new();
    let mut open = vec![folder.join(".git")];
    while let Some(directory) = open.pop() {
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            // (not `entry.metadata()`: on Windows a listing can have an older time of a folder than the folder itself)
            let file = std::fs::symlink_metadata(entry.path()).unwrap();
            if file.is_dir() {
                open.push(entry.path());
            }
            files.insert(entry.path(), (if file.is_dir() { 0 } else { file.len() }, file.modified().unwrap()));
        }
    }
    files
}

#[test]
fn nothing_is_written() {
    let sandbox = Sandbox::new("compare_written");
    let shape = crossed(&sandbox, "r", false, 100, 200);
    let ids = ids(&shape.folder, 7);
    let (git, location) = open(&shape.folder);
    let before = listing(&shape.folder);
    let cancel = Cancel::new();
    let found = git.compare_commits(&location, &ids[5], &ids[6], &cancel).unwrap();
    git.list_commits_without(&location, &ids[5], &ids[6], 0, 10, found.ahead, &cancel).unwrap();
    git.list_changed_files(&location, &ids[5], &ids[6], &cancel).unwrap();
    assert_eq!(listing(&shape.folder), before);
}

// ---- files ----

/// A file of a made-up commit: its path as fast-import takes it (quoted when it is not text), its mode and content.
type Entry<'a> = (&'a str, &'a str, String);

/// Commits with files: each names its branch, its parents' branches and all the files it has.
struct Import {
    folder: PathBuf,
    text: String,
    mark: usize,
    marks: HashMap<String, usize>,
}

impl Import {
    fn new(folder: PathBuf) -> Import {
        Import { folder, text: String::new(), mark: 0, marks: HashMap::new() }
    }

    fn commit(&mut self, branch: &str, parents: &[&str], files: &[Entry]) {
        self.mark += 1;
        let who = format!("P <p@example.com> {} +0000", DAY + self.mark as i64);
        writeln!(self.text, "commit refs/heads/{branch}\nmark :{}", self.mark).unwrap();
        write!(self.text, "author {who}\ncommitter {who}\ndata 2\nm\n").unwrap();
        for (index, parent) in parents.iter().enumerate() {
            let parent = self.marks[*parent];
            writeln!(self.text, "{} :{parent}", if index == 0 { "from" } else { "merge" }).unwrap();
        }
        self.text.push_str("deleteall\n");
        for (path, mode, content) in files {
            if *mode == "160000" {
                writeln!(self.text, "M {mode} {content} {path}").unwrap();
            } else {
                writeln!(self.text, "M {mode} inline {path}\ndata {}\n{content}", content.len()).unwrap();
            }
        }
        self.text.push('\n');
        self.marks.insert(branch.to_string(), self.mark);
    }

    fn done(self) -> PathBuf {
        common::run_input(&self.folder, &self.text, &["fast-import", "--quiet"]);
        self.folder
    }
}

fn head_of(folder: &Path, name: &str) -> String {
    run(folder, &["rev-parse", &format!("refs/heads/{name}")]).trim().to_string()
}

/// `git diff --name-status -z -M <range>`, in Git's order.
fn diff_of_git(folder: &Path, range: &str) -> Vec<CommitFile> {
    let output = git_says(folder, &["diff", "--name-status", "-z", "-M", range, "--"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let mut fields = output.stdout.split(|byte| *byte == 0).map(|field| String::from_utf8_lossy(field).into_owned());
    let mut files = Vec::new();
    while let Some(status) = fields.next().filter(|status| !status.is_empty()) {
        let code = status.chars().next().unwrap();
        let first = fields.next().unwrap();
        let (path, old_path) = if code == 'R' { (fields.next().unwrap(), Some(first)) } else { (first, None) };
        files.push(CommitFile { path, old_path, code });
    }
    files
}

/// Ours from `from` to `to` against Git's `diff` of `range`.
fn same_files(
    git: &Git,
    location: &RepositoryLocation,
    folder: &Path,
    from: &str,
    to: &str,
    range: &str,
) -> Vec<CommitFile> {
    let ours = git.list_changed_files(location, from, to, &Cancel::new()).unwrap();
    assert_eq!(ours, diff_of_git(folder, range), "{}: {range}", folder.display());
    ours
}

/// Files that are added, changed, deleted, renamed and moved between folders, on two branches that merge each other.
fn worked(sandbox: &Sandbox, name: &str, sha256: bool, seed: u64) -> PathBuf {
    let mut random = Random(seed * 101 + 3);
    let mut import = Import::new(checkout(sandbox, name, sha256));
    let text = |number: u64| (0..30).map(|line| format!("file {number} line {line}\n")).collect::<String>();
    let mut next = 0;
    let mut path = |random: &mut Random| {
        next += 1;
        format!("{}file{next}.txt", ["", "a/", "a/b/", "c/"][random.below(4) as usize])
    };
    let mut branches: Vec<(&str, BTreeMap<String, String>)> = Vec::new();
    let base: BTreeMap<String, String> = (0..12).map(|number| (path(&mut random), text(number))).collect();
    branches.push(("main", base));
    let commit = |import: &mut Import, name: &str, parents: &[&str], files: &BTreeMap<String, String>| {
        let files: Vec<Entry> = files.iter().map(|(path, text)| (path.as_str(), "100644", text.clone())).collect();
        import.commit(name, parents, &files);
    };
    commit(&mut import, "main", &[], &branches[0].1);
    for name in ["one", "two"] {
        let files = branches[0].1.clone();
        commit(&mut import, name, &["main"], &files);
        branches.push((name, files));
    }
    for _ in 0..30 {
        let at = random.below(3) as usize;
        let mut files = branches[at].1.clone();
        let mut parents = vec![branches[at].0];
        if random.below(6) == 0 {
            let other = (at + 1 + random.below(2) as usize) % 3;
            parents.push(branches[other].0);
            for (path, text) in &branches[other].1 {
                if random.below(2) == 0 {
                    files.insert(path.clone(), text.clone());
                }
            }
        }
        for _ in 0..1 + random.below(3) {
            let Some(old) = files.keys().nth(random.below(files.len().max(1) as u64) as usize).cloned() else { break };
            match random.below(5) {
                0 => _ = files.insert(path(&mut random), text(100 + random.below(1000))),
                1 => _ = files.remove(&old),
                2 => *files.get_mut(&old).unwrap() += &format!("more {}\n", random.below(1000)),
                _ => {
                    let mut moved = files.remove(&old).unwrap();
                    if random.below(2) == 0 {
                        moved += &format!("edited {}\n", random.below(1000));
                    }
                    files.insert(path(&mut random), moved);
                }
            }
        }
        commit(&mut import, branches[at].0, &parents, &files);
        branches[at].1 = files;
    }
    import.done()
}

/// The three views of every pair of the branches of `folder`.
fn check_views(folder: &Path, range_of_dots: &str) {
    let (git, location) = open(folder);
    let names = ["main", "one", "two"];
    for (first, second) in [(0, 1), (1, 0), (0, 2), (2, 0), (1, 2), (2, 1)] {
        let (one, two) = (head_of(folder, names[first]), head_of(folder, names[second]));
        if range_of_dots == ".." {
            same_files(&git, &location, folder, &two, &one, &format!("{two}..{one}"));
            continue;
        }
        let found = git.compare_commits(&location, &one, &two, &Cancel::new()).unwrap();
        let (CommonCommit::One(base) | CommonCommit::Newest(base)) = found.base else {
            continue;
        };
        same_files(&git, &location, folder, &base, &one, &format!("{two}...{one}"));
        same_files(&git, &location, folder, &base, &two, &format!("{one}...{two}"));
    }
}

#[test]
fn the_files_since_the_split_are_those_of_three_dots() {
    let sandbox = Sandbox::new("compare_dots3");
    for seed in 1..=8 {
        check_views(&worked(&sandbox, &format!("r{seed}"), false, seed), "...");
    }
}

#[test]
fn the_files_between_the_tips_are_those_of_two_dots() {
    let sandbox = Sandbox::new("compare_dots2");
    for seed in 1..=8 {
        check_views(&worked(&sandbox, &format!("r{seed}"), false, seed), "..");
    }
}

/// `count` numbered lines; the lines in `changed` read otherwise, the lines in `spaced` differ in white space only.
fn lines_of(name: &str, count: usize, changed: &[usize], spaced: &[usize]) -> String {
    (1..=count)
        .map(|line| match (changed.contains(&line), spaced.contains(&line)) {
            (true, _) => format!("{name} line {line}, changed\n"),
            (_, true) => format!("{name}   line {line}  \n"),
            _ => format!("{name} line {line}\n"),
        })
        .collect()
}

/// The comparison the page shows of a listed file. The old side is the base, or the other branch's tip, and no parent of
/// the new one; History's request with a real parent of a merge stays as it was.
#[test]
fn a_file_is_shown_between_any_two_commits_as_git_shows_it() {
    let sandbox = Sandbox::new("compare_patch");
    let mut import = Import::new(checkout(&sandbox, "r", false));
    let pointer = |digit: char| digit.to_string().repeat(40);
    let start = [
        file("a.txt", &lines_of("a", 40, &[], &[])),
        file("moved.txt", &lines_of("moved", 40, &[], &[])),
        file("gone.txt", &lines_of("gone", 8, &[], &[])),
        file("space.txt", &lines_of("space", 30, &[], &[])),
        entry("sub", "160000", &pointer('1')),
    ];
    import.commit("main", &[], &start);
    import.commit(
        "one",
        &["main"],
        &[
            file("a.txt", &lines_of("a", 40, &[20], &[])),
            file("renamed.txt", &lines_of("moved", 40, &[3], &[])),
            file("new.txt", "new\n"),
            file("space.txt", &lines_of("space", 30, &[25], &[4])),
            entry("sub", "160000", &pointer('2')),
        ],
    );
    let mut other = start.to_vec();
    other[0] = file("a.txt", &lines_of("a", 40, &[35], &[]));
    import.commit("two", &["main"], &other);
    import.commit("merged", &["two", "one"], &[file("a.txt", &lines_of("a", 40, &[20, 35], &[]))]);
    import.commit("lone", &[], &[file("a.txt", &lines_of("a", 12, &[2], &[])), file("lone.txt", "alone\n")]);
    let folder = import.done();

    let (git, location) = open(&folder);
    let [main, one, two, merged, lone] = ["main", "one", "two", "merged", "lone"].map(|name| head_of(&folder, name));
    // since the split, tip against tip, without a common commit, and a merge against each of its parents
    let pairs = [(&main, &one), (&two, &one), (&lone, &one), (&two, &merged), (&one, &merged)];
    let mut seen = HashSet::new();
    for (from, to) in pairs {
        for listed in git.list_changed_files(&location, from, to, &Cancel::new()).unwrap() {
            seen.insert(listed.code);
            seen.extend((listed.path == "sub").then_some('S'));
            for (ignore_whitespace, full_context) in [(false, false), (true, false), (false, true)] {
                let what = format!("{}: {from}..{to}, -w {ignore_whitespace}, full {full_context}", listed.path);
                let request = DiffRequest {
                    directory: folder.clone(),
                    path: listed.path.clone(),
                    old_path: listed.old_path.clone(),
                    kind: DiffKind::Commit,
                    commit: Some(to.clone()),
                    parent: Some(from.clone()),
                    ignore_whitespace,
                    full_context,
                };
                let ours = git.patch(&location, &request).unwrap_or_else(|error| panic!("{what}: {error:#}"));
                let gits = common::oracle::patch(&request).unwrap();
                assert!(!gits.is_empty() || ignore_whitespace, "{what}: nothing to compare");
                assert_eq!(ours, gits, "{what}");
                // and the saved patch against Git's plain `diff`, with no option given
                if !ignore_whitespace && !full_context {
                    let mut written = Vec::new();
                    git.export_patch(&location, &request, &mut written, None).unwrap();
                    let mut args = vec!["diff", from.as_str(), to.as_str(), "--"];
                    args.extend(listed.old_path.as_deref());
                    args.push(&listed.path);
                    let plain = git_says(&folder, &args).stdout;
                    assert_eq!(String::from_utf8_lossy(&written), String::from_utf8_lossy(&plain), "{what}");
                }
            }
        }
    }
    assert!(['A', 'D', 'M', 'R', 'S'].iter().all(|code| seen.contains(code)), "{seen:?}");

    // With a rule that hides the submodule it has no row, and the patches of all rows together are Git's text.
    assert!(git_says(&folder, &["config", "diff.ignoreSubmodules", "all"]).status.success());
    let listed = git.list_changed_files(&location, &main, &one, &Cancel::new()).unwrap();
    assert!(listed.iter().all(|file| file.path != "sub"), "{listed:?}");
    let mut together = Vec::new();
    for file in listed {
        let request = DiffRequest {
            directory: folder.clone(),
            path: file.path,
            old_path: file.old_path,
            kind: DiffKind::Commit,
            commit: Some(one.clone()),
            parent: Some(main.clone()),
            ignore_whitespace: false,
            full_context: false,
        };
        git.export_patch(&location, &request, &mut together, None).unwrap();
    }
    let plain = git_says(&folder, &["diff", "-M", &main, &one]).stdout;
    assert_eq!(String::from_utf8_lossy(&together), String::from_utf8_lossy(&plain));

    // A word that Git does not know is named with the setting.
    assert!(git_says(&folder, &["config", "diff.ignoreSubmodules", "sometimes"]).status.success());
    let error = git.list_changed_files(&location, &main, &one, &Cancel::new()).unwrap_err().to_string();
    let error = error.to_lowercase();
    assert!(error.contains("sometimes") && error.contains("diff.ignoresubmodules"), "{error}");
}

fn file(path: &str, content: &str) -> Entry<'static> {
    let path: &'static str = Box::leak(path.to_string().into_boxed_str());
    (path, "100644", content.to_string())
}

fn entry(path: &'static str, mode: &'static str, content: &str) -> Entry<'static> {
    (path, mode, content.to_string())
}

const LINK_ONE: &str = "1111111111111111111111111111111111111111";
const LINK_TWO: &str = "2222222222222222222222222222222222222222";

/// Both directions of `diff old..new`, for the branches `old` and `new`.
fn check_two_tips(folder: &Path) -> Vec<CommitFile> {
    let (git, location) = open(folder);
    let (old, new) = (head_of(folder, "old"), head_of(folder, "new"));
    same_files(&git, &location, folder, &new, &old, &format!("{new}..{old}"));
    same_files(&git, &location, folder, &old, &new, &format!("{old}..{new}"))
}

#[test]
fn every_kind_of_change_between_two_tips() {
    let sandbox = Sandbox::new("compare_kinds");
    let long = |name: &str| (0..20).map(|line| format!("{name} line {line}\n")).collect::<String>();
    let mut import = Import::new(checkout(&sandbox, "r", false));
    import.commit(
        "old",
        &[],
        &[
            file("changed", "one\n"),
            file("deleted", "gone\n"),
            file("to_link", "target"),
            file("to_module", "a file\n"),
            file("renamed_from", &long("renamed")),
            file("script.sh", "#!/bin/sh\n"),
            entry("link", "120000", "somewhere"),
            entry("module", "160000", LINK_ONE),
            entry("gone_module", "160000", LINK_TWO),
            file("turns/into/a/file", "inside\n"),
            file("becomes_folder", "a file for now\n"),
            file("\"caf\\351.txt\"", "not text\n"),
            file("deep/er/still/x", "x\n"),
        ],
    );
    import.commit(
        "new",
        &["old"],
        &[
            file("changed", "two\n"),
            file("added", "new\n"),
            entry("to_link", "120000", "target"),
            entry("to_module", "160000", LINK_ONE),
            file("renamed_to", &(long("renamed") + "and more\n")),
            entry("script.sh", "100755", "#!/bin/sh\n"),
            entry("link", "120000", "elsewhere"),
            entry("module", "160000", LINK_TWO),
            file("turns", "a file now\n"),
            file("becomes_folder/inner", "inside now\n"),
            file("\"caf\\351.txt\"", "still not text\n"),
            file("deep/er/still/x", "x\n"),
        ],
    );
    let folder = import.done();
    let files = check_two_tips(&folder);
    let codes: HashSet<char> = files.iter().map(|file| file.code).collect();
    assert_eq!(codes, HashSet::from(['A', 'M', 'D', 'T', 'R']));
}

/// `old` and `new` with `count` files on each side that have no name or content in common, each pair alike in most lines.
fn renamed(sandbox: &Sandbox, name: &str, count: usize) -> PathBuf {
    let text = |number: usize| (0..8).map(|line| format!("content {number} line {line}\n")).collect::<String>();
    let mut import = Import::new(checkout(sandbox, name, false));
    let old: Vec<Entry> = (0..count).map(|number| file(&format!("old_{number}.txt"), &text(number))).collect();
    let new: Vec<Entry> =
        (0..count).map(|number| file(&format!("new_{number}.txt"), &(text(number) + "more\n"))).collect();
    import.commit("old", &[], &old);
    import.commit("new", &["old"], &new);
    import.done()
}

#[test]
fn the_rename_limit_is_the_repositorys_own() {
    let sandbox = Sandbox::new("compare_limit");
    let few = renamed(&sandbox, "few", 2);
    for (limit, renames) in [(None, 2), (Some("1"), 0), (Some("0"), 2), (Some("-1"), 2), (Some("2k"), 2)] {
        if let Some(limit) = limit {
            run(&few, &["config", "diff.renameLimit", limit]);
        }
        let files = check_two_tips(&few);
        assert_eq!(files.iter().filter(|file| file.code == 'R').count(), renames, "{limit:?}");
    }
    // more than the 1,000 that count when nothing is set
    let many = renamed(&sandbox, "many", 1_001);
    assert_eq!(check_two_tips(&many).len(), 2_002);
    run(&many, &["config", "diff.renameLimit", "0"]);
    assert_eq!(check_two_tips(&many).len(), 1_001);
    for value in ["many", ""] {
        run(&few, &["config", "diff.renameLimit", value]);
        let (git, location) = open(&few);
        let (old, new) = (head_of(&few, "old"), head_of(&few, "new"));
        let theirs = git_says(&few, &["diff", "--name-status", "-M", &old, &new]);
        assert_eq!(theirs.status.code(), Some(128), "{value}");
        let error = git.list_changed_files(&location, &old, &new, &Cancel::new()).unwrap_err().to_string();
        assert!(error.contains("diff.renameLimit is not a number"), "{value}: {error}");
    }
}

#[test]
fn diff_renames_does_not_matter() {
    let sandbox = Sandbox::new("compare_renames");
    let folder = renamed(&sandbox, "r", 3);
    for value in ["false", "copies", "true"] {
        run(&folder, &["config", "diff.renames", value]);
        assert_eq!(check_two_tips(&folder).len(), 3, "{value}");
    }
}

#[test]
fn a_submodule_with_ignore_all_has_no_row() {
    let sandbox = Sandbox::new("compare_ignore");
    let mut import = Import::new(checkout(&sandbox, "r", false));
    let text = |name: &str| (0..6).map(|line| format!("{name} {line}\n")).collect::<String>();
    import.commit(
        "old",
        &[],
        &[
            entry("changed", "160000", LINK_ONE),
            entry("deleted", "160000", LINK_ONE),
            entry("moved", "160000", LINK_TWO),
            entry("to_file", "160000", LINK_ONE),
            file("from_file", &text("from")),
            file("plain", "one\n"),
        ],
    );
    import.commit(
        "new",
        &["old"],
        &[
            entry("changed", "160000", LINK_TWO),
            entry("added", "160000", LINK_ONE),
            entry("moved_to", "160000", LINK_TWO),
            file("to_file", &text("to")),
            entry("from_file", "160000", LINK_ONE),
            file("plain", "two\n"),
        ],
    );
    let folder = import.done();
    run(&folder, &["symbolic-ref", "HEAD", "refs/heads/old"]);
    run(&folder, &["reset", "--quiet", "--hard"]);
    let modules = folder.join(".gitmodules");
    let paths = ["changed", "added", "deleted", "moved", "moved_to", "to_file", "from_file"];
    let rules = |paths: &[&str], word: &str| {
        let section = |path: &&str| format!("[submodule \"n{path}\"]\n\tpath = {path}\n\tignore = {word}\n");
        paths.iter().map(section).collect::<String>()
    };
    let mut shown = HashMap::new();
    for word in ["all", "dirty", "untracked", "none", "ALL", "bogus"] {
        std::fs::write(&modules, rules(&paths, word)).unwrap();
        shown.insert(word, check_two_tips(&folder).len());
    }
    assert!(shown["all"] < shown["none"], "{shown:?}");
    for some in [&["moved"][..], &["moved_to"], &["changed", "added"]] {
        std::fs::write(&modules, rules(some, "all")).unwrap();
        check_two_tips(&folder);
    }
    // of two sections for one path, and two values in one section, the later counts
    for text in [
        rules(&["changed"], "all") + "[submodule \"other\"]\n\tpath = changed\n",
        "[submodule \"other\"]\n\tpath = changed\n".to_string() + &rules(&["changed"], "all"),
        rules(&["changed"], "all") + "\tignore = none\n",
        rules(&["changed"], "all") + "\tignore = bogus\n",
    ] {
        std::fs::write(&modules, text).unwrap();
        check_two_tips(&folder);
    }
    // what stops Git stops this read
    let (git, location) = open(&folder);
    let (old, new) = (head_of(&folder, "old"), head_of(&folder, "new"));
    for text in [
        rules(&["changed"], "all") + "\tupdate = !x\n",
        rules(&["changed"], "all") + "[submodule \"x\n",
        "[submodule \"nchanged\"]\n\tpath = changed\n\tignore\n".to_string(),
    ] {
        std::fs::write(&modules, &text).unwrap();
        assert_eq!(git_says(&folder, &["diff", "--name-status", &old, &new]).status.code(), Some(128), "{text}");
        git.list_changed_files(&location, &old, &new, &Cancel::new()).unwrap_err();
    }
    // only in the index, only in HEAD, nowhere
    let all = rules(&paths, "all");
    std::fs::write(&modules, &all).unwrap();
    run(&folder, &["add", ".gitmodules"]);
    std::fs::remove_file(&modules).unwrap();
    assert_eq!(check_two_tips(&folder).len(), shown["all"], "only in the index");
    run(&folder, &["checkout", "--quiet", "--detach"]);
    run(&folder, &["commit", "--quiet", "-m", "rules"]);
    run(&folder, &["rm", "--quiet", "--cached", ".gitmodules"]);
    assert_eq!(check_two_tips(&folder).len(), shown["all"], "only in HEAD");
    std::fs::write(&modules, rules(&paths, "none")).unwrap();
    assert_eq!(check_two_tips(&folder).len(), shown["none"], "the working folder wins");
    // a linked worktree has its own file, index and HEAD
    let linked = sandbox.path(&["linked"]);
    run(&folder, &["worktree", "add", "--quiet", "--detach", linked.to_str().unwrap(), "old"]);
    let (git, location) = open(&linked);
    for word in ["all", "none"] {
        std::fs::write(linked.join(".gitmodules"), rules(&paths, word)).unwrap();
        let ours = same_files(&git, &location, &linked, &old, &new, &format!("{old}..{new}"));
        assert_eq!(ours.len(), shown[word], "linked, {word}");
    }
    // in conflict nothing is read
    std::fs::write(&modules, &all).unwrap();
    let id = run(&folder, &["hash-object", "-w", ".gitmodules"]).trim().to_string();
    let stages = format!("0 {}\t.gitmodules\n100644 {id} 1\t.gitmodules\n100644 {id} 2\t.gitmodules\n", "0".repeat(40));
    common::run_input(&folder, &stages, &["update-index", "--index-info"]);
    assert_eq!(check_two_tips(&folder).len(), shown["none"], "in conflict");
    // and none in a bare repository
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", folder.to_str().unwrap(), bare.to_str().unwrap()]);
    let (git, location) = open(&bare);
    let ours = same_files(&git, &location, &bare, &old, &new, &format!("{old}..{new}"));
    assert_eq!(ours.len(), shown["none"], "bare");
}

#[test]
fn the_sparse_checkout_and_the_index_do_not_matter() {
    let sandbox = Sandbox::new("compare_sparse");
    let folder = worked(&sandbox, "r", false, 5);
    run(&folder, &["reset", "--quiet", "--hard"]);
    let (git, location) = open(&folder);
    let (one, two) = (head_of(&folder, "one"), head_of(&folder, "two"));
    let before = git.list_changed_files(&location, &one, &two, &Cancel::new()).unwrap();
    run(&folder, &["sparse-checkout", "set", "--cone", "c"]);
    sandbox.write(&folder, "c/staged.txt", "staged\n");
    run(&folder, &["add", "c/staged.txt"]);
    sandbox.write(&folder, "c/staged.txt", "and changed\n");
    let (git, location) = open(&folder);
    let after = same_files(&git, &location, &folder, &one, &two, &format!("{one}..{two}"));
    assert_eq!(after, before);
}
