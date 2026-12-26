//! What a new branch follows, and what a negative fetch rule (`^refs/heads/side`) leaves out: at a switch, for a new branch
//! at HEAD, for a new worktree, in the upstream that is shown, in a fetch and in a prune.
//!
//! The ids (n02, m4, a10, u3, r1 …) are the lines of `artifacts/nogit/design/negative-rules-behaviour.md` and
//! `auto-setup-merge-behaviour.md`. Each test holds Git to the recorded line first, and then the engine to Git.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, Git};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use support::*;

/// The server (`main`, `side`, `secret-1`, `other`) and a repository with its commits, HEAD on `main`, and no settings.
/// Every case works on copies.
struct Bench {
    sandbox: Sandbox,
    base: PathBuf,
    side: String,
    copies: std::cell::Cell<usize>,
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

impl Bench {
    fn new(name: &str) -> Bench {
        let sandbox = Sandbox::new(name);
        let (server, base) = (sandbox.path("server"), sandbox.path("base"));
        for folder in [&server, &base] {
            std::fs::create_dir_all(folder).unwrap();
            git_ok(folder, &["init", "-q", "--initial-branch=main"]);
        }
        write(&server, "a.txt", "a\n");
        git_ok(&server, &["add", "."]);
        git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
        git_ok(&server, &["switch", "-q", "-c", "side"]);
        write(&server, "a.txt", "b\n");
        git_dated_ok(&server, T0, &["commit", "-q", "-a", "-m", "two"]);
        git_ok(&server, &["branch", "secret-1"]);
        git_ok(&server, &["branch", "other"]);
        git_ok(&server, &["switch", "-q", "main"]);
        git_ok(&base, &["fetch", "-q", "../server", "side"]);
        let side = git_ok(&base, &["rev-parse", "FETCH_HEAD"]).trim().to_string();
        git_ok(&base, &["reset", "-q", "--hard", &format!("{side}~1")]);
        std::fs::remove_file(base.join(".git/FETCH_HEAD")).unwrap();
        Bench { sandbox, base, side, copies: Default::default() }
    }

    /// Two copies in the same state, for Git and for the engine: the references `refs` at the server's `side`, and `config`
    /// at the end of the settings.
    fn pair(&self, refs: &[&str], config: &str) -> [PathBuf; 2] {
        self.copies.set(self.copies.get() + 1);
        ["git", "native"].map(|who| {
            let folder = self.sandbox.path(&format!("{who}-{}", self.copies.get()));
            copy_tree(&self.base, &folder);
            for reference in refs {
                write(&folder.join(".git"), reference, &format!("{}\n", self.side));
            }
            let settings = read(&folder, ".git/config") + config;
            std::fs::write(folder.join(".git/config"), settings).unwrap();
            folder
        })
    }
}

fn remote(name: &str, rules: &[&str]) -> String {
    let rules: String = rules.iter().map(|rule| format!("\tfetch = {rule}\n")).collect();
    format!("[remote \"{name}\"]\n\turl = ../server\n{rules}")
}

fn setup_merge(mode: &str) -> String {
    format!("[branch]\n\tautoSetupMerge{mode}\n")
}

#[derive(Clone, Copy)]
enum Act {
    /// `git switch side`
    Switch,
    /// `git switch -c new`
    Create,
    /// `git worktree add -b <branch> <folder> <start>`
    Worktree(&'static str, &'static str),
}
use Act::*;

/// What was recorded for a new branch.
#[derive(Clone, Copy)]
enum Record {
    /// Made, and follows this branch of this remote.
    Follows(&'static str, &'static str),
    /// The same, with `branch.<name>.rebase` set to true.
    Rebases(&'static str, &'static str),
    /// Made, and neither `branch.<name>.remote` nor `.merge` was written.
    Nothing,
    /// Refused with this in the message, and no branch was made.
    Refused(&'static str),
}
use Record::*;

const SIDE: Record = Follows("refs/heads/side", "two");

/// The settings, HEAD and the branches. (Read from the files: with a setting that it can't read, Git lists no branches.)
fn state(folder: &Path) -> [String; 3] {
    fn branches(folder: &Path, name: &str, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let name = format!("{name}/{}", entry.file_name().to_string_lossy());
            match entry.file_type().unwrap().is_dir() {
                true => branches(&entry.path(), &name, found),
                false => found.push(format!("{name} {}", std::fs::read_to_string(entry.path()).unwrap())),
            }
        }
    }
    let mut found = Vec::new();
    branches(&folder.join(".git/refs/heads"), "refs/heads", &mut found);
    found.sort();
    [read(folder, ".git/config"), read(folder, ".git/HEAD"), found.concat()]
}

fn followed(folder: &Path, branch: &str) -> [String; 3] {
    ["merge", "remote", "rebase"].map(|key| {
        let key = format!("branch.{branch}.{key}");
        git_try(folder, &["config", "--file", ".git/config", "--get", &key]).stdout.trim().to_string()
    })
}

/// Differences between the engine and Git, all of a test together.
#[derive(Default)]
struct Differences(Vec<String>);

impl Differences {
    fn add(&mut self, case: &str, what: impl std::fmt::Display) {
        self.0.push(format!("{case}: {what}"));
    }

    fn none(self) {
        assert!(self.0.is_empty(), "{} differ from Git:\n{}", self.0.len(), self.0.join("\n"));
    }

    /// One new branch, by Git and by the engine.
    fn branch(&mut self, bench: &Bench, case: &str, refs: &[&str], config: &str, act: Act, record: Record) {
        let [theirs, ours] = bench.pair(refs, config);
        let before = state(&ours);
        let beside = |folder: &Path| folder.with_extension("worktree");
        let (name, out) = match act {
            Switch => ("side", git_try(&theirs, &["switch", "side"])),
            Create => ("new", git_try(&theirs, &["switch", "-c", "new"])),
            Worktree(name, start) => {
                (name, git_try(&theirs, &["worktree", "add", "-b", name, beside(&theirs).to_str().unwrap(), start]))
            }
        };
        let recorded = match record {
            Follows(merge, remote) => Some([merge, remote, ""]),
            Rebases(merge, remote) => Some([merge, remote, "true"]),
            Nothing => Some(["", "", ""]),
            Refused(words) => {
                assert!(!out.ok() && out.text().contains(words), "{case}: Git: {}", out.text());
                assert_eq!(state(&theirs), before, "{case}: Git");
                None
            }
        };
        if let Some(recorded) = recorded {
            assert!(out.ok(), "{case}: Git: {}", out.text());
            assert_eq!(followed(&theirs, name), recorded, "{case}: Git");
        }

        let (git, at, cancel) = (native(), location(&ours), Cancel::new());
        let result = match act {
            Switch => git.switch(&at, "side", None, &cancel),
            Create => git.create_branch(&at, "new"),
            Worktree(name, start) => git.add_worktree(&at, &beside(&ours), name, Some(start), None, &cancel),
        };
        match (result, record) {
            (Ok(()), Refused(words)) => self.add(case, format!("done, where Git says {words:?}")),
            (Err(error), Refused(words)) => {
                let error = format!("{error:#}");
                if !error.to_lowercase().contains(&words.to_lowercase()) {
                    self.add(case, format!("refused, but not with {words:?}: {error}"));
                }
                if state(&ours) != before || beside(&ours).exists() {
                    self.add(case, "refused, and something changed");
                }
            }
            (Err(error), _) => self.add(case, format!("refused, where Git does it: {error:#}")),
            (Ok(()), _) => {
                if state(&ours) != state(&theirs) {
                    let (ours, theirs) = (followed(&ours, name), followed(&theirs, name));
                    self.add(case, format!("follows {ours:?}, in Git {theirs:?}"));
                }
            }
        }
    }
}

const ALL: &str = "+refs/heads/*:refs/remotes/two/*";
const OWN: &str = "+refs/heads/side:refs/remotes/two/side";
const OUT: &str = "^refs/heads/side";
const ID: &str = "^1111111111111111111111111111111111111111";
const OLD: [&str; 3] = ["refs/remotes/two/side", "refs/remotes/two/moved", "refs/remotes/two/x/side"];

const N01: &[&str] = &[ALL];
const N02: &[&str] = &[ALL, OUT];
const N03: &[&str] = &[OUT, ALL];
const N04: &[&str] = &[ALL, "^refs/heads/s*"];
const N05: &[&str] = &[ALL, "^refs/heads/*"];
const N06: &[&str] = &[ALL, "^refs/heads/other"];
const N07: &[&str] = &[ALL, "^side"];
const N08: &[&str] = &[ALL, "^refs/remotes/two/side"];
const N09: &[&str] = &[OWN, OUT];
const N10: &[&str] = &[OWN, "^refs/heads/s*"];
const N11: &[&str] = &[ALL, OWN, OUT];
const N12: &[&str] = &["+refs/heads/side:refs/remotes/two/moved", OUT];
const N13: &[&str] = &["+refs/heads/*:refs/remotes/two/x/*", OUT];
const N14: &[&str] = &["+refs/heads/*:refs/heads/*", OUT];
const N15: &[&str] = &["refs/heads/side", ALL, OUT];
const N16: &[&str] = &[ALL, "^refs/heads/s*e"];
const N17: &[&str] = &[OUT];
const N18: &[&str] = &[ALL, "^refs/heads/side:refs/remotes/two/side"];
const N19: &[&str] = &[ALL, "^+refs/heads/side"];
const N20: &[&str] = &[ALL, "^"];
const N21: &[&str] = &[ALL, ID];

const UNKNOWN: Record = Refused("invalid reference: side");

#[test]
fn a_switch_beside_a_negative_rule() {
    let bench = Bench::new("tracking_switch");
    let mut differences = Differences::default();
    for (case, rules, record) in [
        ("n01", N01, SIDE),
        ("n02", N02, Nothing),
        ("n03", N03, Nothing),
        ("n04", N04, Nothing),
        ("n05", N05, Nothing),
        ("n06", N06, SIDE),
        ("n07", N07, SIDE),
        ("n08", N08, SIDE),
        ("n09", N09, UNKNOWN),
        ("n10", N10, UNKNOWN),
        ("n11", N11, UNKNOWN),
        ("n12", N12, UNKNOWN),
        ("n13", N13, Nothing),
        ("n14", N14, UNKNOWN),
        ("n15", N15, UNKNOWN),
        ("n16", N16, Nothing),
        ("n17", N17, UNKNOWN),
        ("n19", N19, SIDE),
    ] {
        differences.branch(&bench, case, &OLD, &remote("two", rules), Switch, record);
    }
    differences.none();
}

/// The sheet has no column for this: rule 4 of its list, and what Git did here.
#[test]
fn a_new_worktree_beside_a_negative_rule() {
    let bench = Bench::new("tracking_worktree");
    let mut differences = Differences::default();
    for (case, rules, record) in [
        ("n01", N01, SIDE),
        ("n02", N02, Nothing),
        ("n03", N03, Nothing),
        ("n04", N04, Nothing),
        ("n05", N05, Nothing),
        ("n06", N06, SIDE),
        ("n07", N07, SIDE),
        ("n08", N08, SIDE),
        ("n09", N09, SIDE),
        ("n10", N10, SIDE),
        ("n11", N11, Nothing),
        ("n12", N12, Nothing),
        ("n13", N13, Nothing),
        ("n14", N14, Nothing),
        ("n15", N15, Nothing),
        ("n16", N16, Nothing),
        ("n17", N17, Nothing),
        ("n19", N19, SIDE),
    ] {
        differences.branch(&bench, case, &OLD, &remote("two", rules), Worktree("new", "two/side"), record);
    }
    differences.none();
}

/// n18, n20, n21: with such a rule no command runs that reads the rules.
#[test]
fn a_negative_rule_that_is_no_rule_stops_a_new_branch() {
    let bench = Bench::new("tracking_no_rule");
    let mut differences = Differences::default();
    for (case, rules) in [("n18", N18), ("n20", N20), ("n21", N21)] {
        let record = Refused(rules[1]);
        differences.branch(&bench, &format!("{case}, switch"), &OLD, &remote("two", rules), Switch, record);
        let act = Worktree("new", "two/side");
        differences.branch(&bench, &format!("{case}, worktree"), &OLD, &remote("two", rules), act, record);
    }
    differences.none();
}

#[test]
fn a_negative_rule_of_one_of_two_remotes() {
    let bench = Bench::new("tracking_two_remotes");
    let mut differences = Differences::default();
    let place = "+refs/heads/*:refs/remotes/origin/*";
    let (origin, origin_out) = (remote("origin", &[place]), remote("origin", &[place, OUT]));
    let apart: &[&str] = &["refs/remotes/origin/side", "refs/remotes/two/side"];
    let (one, two) = (Follows("refs/heads/side", "origin"), Refused("'side' matched multiple (2)"));
    let prefers = "[checkout]\n\tdefaultRemote = two\n";
    let worktree = Worktree("new", "origin/side");
    for (case, refs, config, switch, new) in [
        ("m1", apart, origin.clone() + &remote("two", N02), two, Some(one)),
        ("m2", apart, origin.clone() + &remote("two", N11), one, Some(one)),
        ("m3", apart, origin.clone() + &remote("two", N11) + prefers, one, Some(one)),
        ("m4", &apart[..1], origin.clone() + &remote("two", &[place, OUT]), two, Some(one)),
        // (Git leaves a branch behind when it refuses this new worktree; the engine refuses before: native_odd_remotes)
        ("m5", &apart[..1], origin + &remote("two", &[place]), two, None),
        ("m6", &apart[..1], origin_out + &remote("two", &[place, OUT]), two, Some(Nothing)),
    ] {
        differences.branch(&bench, &format!("{case}, switch"), refs, &config, Switch, switch);
        if let Some(new) = new {
            differences.branch(&bench, &format!("{case}, worktree"), refs, &config, worktree, new);
        }
    }
    differences.none();
}

/// The upstream of `main`, which follows `side` of `two`, in the three places that show it: beside the branch that is checked
/// out, in the list of branches, and as the commit a sync compares with.
fn compare_upstreams(bench: &Bench, cases: &[(&str, &[&str], &str)]) {
    let mut differences = Differences::default();
    let follows = "[branch \"main\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    for &(case, rules, record) in cases {
        let [theirs, ours] = bench.pair(&OLD, &(remote("two", rules) + follows));
        let asked = git_try(&theirs, &["rev-parse", "--abbrev-ref", "main@{upstream}"]);
        // (Git may repeat the question when there is none)
        let answer = if asked.ok() { asked.stdout.trim() } else { "" };
        assert_eq!((asked.ok(), answer), (!record.is_empty(), record), "{case}: {}", asked.text());
        let status = git_ok(&theirs, &["status", "--porcelain=v2", "--branch"]);
        let line = status.lines().find_map(|line| line.strip_prefix("# branch.upstream ")).unwrap_or_default();
        assert_eq!(line, record, "{case}: git status");
        let listed = git_ok(&theirs, &["for-each-ref", "--format=%(upstream:short)", "refs/heads/main"]);
        assert_eq!(listed.trim(), record, "{case}: git for-each-ref");

        let (git, at) = (native(), location(&ours));
        let shown = git.status(&at).map(|status| (status.upstream.unwrap_or_default(), status.behind));
        match shown {
            Ok(shown) if shown == (record.to_string(), u32::from(!record.is_empty())) => (),
            shown => differences.add(case, format!("beside the branch {shown:?}, in Git {record:?}")),
        }
        let details = git.read_branch_details(&at, &Cancel::new()).unwrap();
        let listed = details.tracking.get("main").map(|tracking| tracking.upstream.as_str()).unwrap_or_default();
        if listed != record {
            differences.add(case, format!("in the list {listed:?}, in Git {record:?}"));
        }
        let tip = git.read_sync_tips(&at).map(|tips| tips.upstream);
        match tip {
            Ok(tip) if tip == (!record.is_empty()).then(|| bench.side.clone()) => (),
            tip => differences.add(case, format!("for a sync {tip:?}, in Git {record:?}")),
        }
    }
    differences.none();
}

#[test]
fn the_upstream_shown_beside_a_negative_rule_for_another_branch() {
    let bench = Bench::new("tracking_upstream");
    compare_upstreams(
        &bench,
        &[
            ("n01", N01, "two/side"),
            ("n06", N06, "two/side"),
            ("n07", N07, "two/side"),
            ("n08", N08, "two/side"),
            ("n19", N19, "two/side"),
        ],
    );
}

#[test]
fn the_upstream_shown_beside_a_negative_rule_for_the_followed_branch() {
    let bench = Bench::new("tracking_upstream_left_out");
    compare_upstreams(
        &bench,
        &[
            ("n02", N02, "two/side"),
            ("n03", N03, "two/side"),
            ("n04", N04, "two/side"),
            ("n05", N05, "two/side"),
            ("n09", N09, ""),
            ("n10", N10, ""),
            ("n11", N11, ""),
            ("n12", N12, ""),
            ("n13", N13, "two/x/side"),
            ("n14", N14, ""),
            ("n15", N15, ""),
            ("n16", N16, "two/side"),
            ("n17", N17, ""),
        ],
    );
}

/// n18, n20, n21: Git stops here. The app may show the rest, but no upstream as if the rules were in order.
#[test]
fn no_upstream_is_shown_beside_a_negative_rule_that_is_no_rule() {
    let bench = Bench::new("tracking_upstream_no_rule");
    let mut differences = Differences::default();
    let follows = "[branch \"main\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    for (case, rules) in [("n18", N18), ("n20", N20), ("n21", N21)] {
        let [theirs, ours] = bench.pair(&OLD, &(remote("two", rules) + follows));
        for asked in [
            git_try(&theirs, &["rev-parse", "--abbrev-ref", "main@{upstream}"]),
            git_try(&theirs, &["status", "--porcelain=v2", "--branch"]),
        ] {
            assert!(asked.text().contains(&format!("fatal: invalid refspec '{}'", rules[1])), "{}", asked.text());
        }
        let (git, at) = (native(), location(&ours));
        if let Ok(Some(shown)) = git.status(&at).map(|status| status.upstream) {
            differences.add(case, format!("beside the branch {shown:?}"));
        }
        if let Some(listed) = git.read_branch_details(&at, &Cancel::new()).unwrap().tracking.get("main") {
            differences.add(case, format!("in the list {:?}", listed.upstream));
        }
        if let Ok(Some(tip)) = git.read_sync_tips(&at).map(|tips| tips.upstream) {
            differences.add(case, format!("for a sync {tip:?}"));
        }
    }
    differences.none();
}

/// The status shows everything else, and says which rule it is; an address in it loses its password.
#[test]
fn a_status_names_the_rule_that_is_no_rule() {
    let bench = Bench::new("tracking_status_names_the_rule");
    let follows = "[branch \"main\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    for (rule, shown) in [("^", "'^'"), ("^https://me:secret@host.invalid/a", "host.invalid/a")] {
        let [_, ours] = bench.pair(&OLD, &(remote("two", &[ALL, rule]) + follows));
        write(&ours, "new.txt", "new\n");
        let status = native().status(&location(&ours)).unwrap();
        assert_eq!((status.branch.as_deref(), status.upstream, status.refused), (Some("main"), None, None));
        assert!(status.changes.iter().any(|change| change.path == "new.txt"), "{:?}", status.changes);
        let notes = status.notes.join("\n");
        assert!(notes.contains(shown) && notes.contains("two") && !notes.contains("secret"), "{notes}");
    }
}

/// It can't be said then whether the branch is merged into its upstream: it stays, as with Git.
#[test]
fn a_branch_beside_a_rule_that_is_no_rule_is_not_deleted() {
    let bench = Bench::new("tracking_delete");
    let follows = "[branch \"local\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    let [theirs, ours] = bench.pair(&STARTS, &(remote("two", &[ALL, "^"]) + follows));
    let before = state(&ours);
    let out = git_try(&theirs, &["branch", "-d", "local"]);
    assert!(!out.ok() && out.text().contains("invalid refspec '^'"), "{}", out.text());
    let error = native().delete_branch(&location(&ours), "local").unwrap_err();
    assert!(error.to_string().contains("invalid refspec '^'"), "{error:#}");
    assert_eq!((state(&theirs), state(&ours)), (before.clone(), before));
}

/// An upstream that cannot be read is not "no upstream": Git compares the branch with HEAD then and deletes it, here it stays.
#[test]
fn a_branch_whose_upstream_cannot_be_read_is_not_deleted() {
    let bench = Bench::new("tracking_delete_unreadable");
    let follows = "[branch \"local\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    for damage in ["", "junk\n"] {
        let [_, ours] = bench.pair(&["refs/heads/local"], &(remote("two", &[ALL]) + follows));
        git_ok(&ours, &["reset", "-q", "--hard", &bench.side]);
        write(&ours, ".git/refs/remotes/two/side", damage);
        let before = state(&ours);
        let error = native().delete_branch(&location(&ours), "local").unwrap_err();
        assert!(format!("{error:#}").contains("refs/remotes/two/side"), "{error:#}");
        assert_eq!(state(&ours), before);
    }
}

/// `merge` without `remote`, a remote that is not there, and a `merge` that no rule takes: Git names no upstream and shows the
/// rest.
#[test]
fn a_followed_branch_that_no_rule_stores_is_no_upstream() {
    let bench = Bench::new("tracking_no_upstream");
    let mut differences = Differences::default();
    for (case, settings) in [
        ("no remote", "\tmerge = refs/heads/side\n"),
        ("remote gone", "\tremote = gone\n\tmerge = refs/heads/side\n"),
        ("short name", "\tremote = two\n\tmerge = side\n"),
        ("a tag", "\tremote = two\n\tmerge = refs/tags/v1\n"),
    ] {
        let [theirs, ours] = bench.pair(&OLD, &(remote("two", N01) + "[branch \"main\"]\n" + settings));
        let status = git_ok(&theirs, &["status", "--porcelain=v2", "--branch"]);
        assert!(!status.contains("branch.upstream"), "{case}: {status}");
        match native().status(&location(&ours)) {
            Ok(status) if status.upstream.is_none() && status.refused.is_none() && status.notes.is_empty() => (),
            shown => differences.add(case, format!("{shown:?}")),
        }
    }
    differences.none();
}

/// The references that are not local branches, without `refs/remotes/`.
fn tracked(folder: &Path) -> Vec<String> {
    let all = git_ok(folder, &["for-each-ref", "--format=%(refname)", "refs/remotes"]);
    all.lines().map(|name| name.trim_start_matches("refs/remotes/").to_string()).collect()
}

/// All references with what they hold, and what the fetch noted for a merge.
fn fetched(folder: &Path) -> [String; 2] {
    let format = "--format=%(refname) %(symref) %(objectname)";
    [git_ok(folder, &["for-each-ref", format]), read(folder, ".git/FETCH_HEAD")]
}

fn fetch(git: &Git, folder: &Path) -> Result<(), String> {
    git.fetch(&location(folder), &Cancel::new(), None).map_err(|error| format!("{error:#}"))
}

const FETCHES: &str = "[branch \"main\"]\n\tremote = two\n\tmerge = refs/heads/main\n";

fn compare_fetches(bench: &Bench, cases: &[(&str, &[&str], &str)]) {
    let mut differences = Differences::default();
    for &(case, rules, record) in cases {
        let [theirs, ours] = bench.pair(&[], &(remote("two", rules) + FETCHES));
        git_ok(&theirs, &["fetch", "-q"]);
        assert_eq!(tracked(&theirs).join(" "), record, "{case}: Git");
        match fetch(&native(), &ours) {
            Err(error) => differences.add(case, format!("refused, where Git does it: {error}")),
            Ok(()) if fetched(&ours) != fetched(&theirs) => {
                differences.add(case, format!("{:#?}\nin Git {:#?}", fetched(&ours), fetched(&theirs)));
            }
            Ok(()) => (),
        }
    }
    differences.none();
}

#[test]
fn a_fetch_beside_a_negative_rule() {
    let bench = Bench::new("tracking_fetch_beside_a_negative_rule");
    compare_fetches(
        &bench,
        &[
            ("n01", N01, "two/HEAD two/main two/other two/secret-1 two/side"),
            ("n02", N02, "two/HEAD two/main two/other two/secret-1"),
            ("n03", N03, "two/HEAD two/main two/other two/secret-1"),
            ("n04", N04, "two/HEAD two/main two/other"),
            ("n05", N05, ""),
            ("n06", N06, "two/HEAD two/main two/secret-1 two/side"),
            ("n07", N07, "two/HEAD two/main two/other two/secret-1 two/side"),
            ("n08", N08, "two/HEAD two/main two/other two/secret-1 two/side"),
            ("n16", N16, "two/HEAD two/main two/other two/secret-1"),
            ("n17", N17, ""),
            ("n19", N19, "two/HEAD two/main two/other two/secret-1 two/side"),
        ],
    );
}

#[test]
fn a_fetch_beside_a_negative_rule_and_one_that_names_the_branch() {
    let bench = Bench::new("tracking_fetch_beside_a_negative_rule_and_one_that_names_the_branch");
    compare_fetches(
        &bench,
        &[
            ("n09", N09, ""),
            ("n10", N10, ""),
            ("n11", N11, "two/HEAD two/main two/other two/secret-1"),
            ("n12", N12, ""),
            ("n15", N15, "two/HEAD two/main two/other two/secret-1"),
        ],
    );
}

#[test]
fn a_fetch_into_a_folder_below_the_remote_s_writes_no_head() {
    let bench = Bench::new("tracking_fetch_into_a_folder_below_the_remote_s_writes_no_head");
    compare_fetches(
        &bench,
        &[
            ("n13", N13, "two/x/main two/x/other two/x/secret-1"),
            (
                "no negative rule",
                &["+refs/heads/*:refs/remotes/two/x/*"],
                "two/x/main two/x/other two/x/secret-1 two/x/side",
            ),
        ],
    );
}

/// Whether `refs/remotes/two/HEAD` is written: when a rule or the followed branch asks for the server's HEAD branch and `refs/remotes/two/main` is
/// there, whoever wrote it.
#[test]
fn the_head_of_a_remote_leads_to_a_reference_that_is_there() {
    let bench = Bench::new("tracking_head");
    let mut differences = Differences::default();
    let main = "refs/remotes/two/main";
    for (case, rules, old, written) in [
        ("another folder", &["+refs/heads/*:refs/remotes/x/*"][..], None, false),
        ("below, with an old main", &["+refs/heads/*:refs/remotes/two/x/*"], Some(main), true),
        ("another name", &["+refs/heads/main:refs/remotes/two/moved"], None, false),
        ("another name, with an old main", &["+refs/heads/main:refs/remotes/two/moved"], Some(main), true),
        ("another branch", &["+refs/heads/side:refs/remotes/two/side"], Some(main), false),
        ("another branch, main followed", &["+refs/heads/side:refs/remotes/two/side"], Some(main), true),
        ("left out", &[ALL, "^refs/heads/main"], None, false),
        ("left out, with an old main", &[ALL, "^refs/heads/main"], Some(main), true),
        ("another branch as main", &["+refs/heads/other:refs/remotes/two/main"], None, false),
    ] {
        let refs: Vec<&str> = old.into_iter().collect();
        let follows = if case.ends_with("followed") { FETCHES } else { "[branch \"main\"]\n\tremote = two\n" };
        let [theirs, ours] = bench.pair(&refs, &(remote("two", rules) + follows));
        git_ok(&theirs, &["fetch", "-q"]);
        assert_eq!(tracked(&theirs).contains(&"two/HEAD".to_string()), written, "{case}: Git");
        match fetch(&native(), &ours) {
            Err(error) => differences.add(case, format!("refused: {error}")),
            Ok(()) if fetched(&ours)[0] != fetched(&theirs)[0] => {
                differences.add(case, format!("{:#?}\nin Git {:#?}", fetched(&ours)[0], fetched(&theirs)[0]));
            }
            Ok(()) => (),
        }
    }
    differences.none();
}

fn compare_prunes(bench: &Bench, cases: &[(&str, &[&str], &str)]) {
    let mut differences = Differences::default();
    let refs = [OLD.as_slice(), &["refs/remotes/two/gone"]].concat();
    for &(case, rules, record) in cases {
        let [theirs, ours] = bench.pair(&refs, &(remote("two", rules) + "\tprune = true\n" + FETCHES));
        let before = tracked(&theirs);
        git_ok(&theirs, &["fetch", "-q"]);
        let deleted = |folder: &Path| {
            let after = tracked(folder);
            before.iter().filter(|name| !after.contains(name)).cloned().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(deleted(&theirs), record, "{case}: Git");
        match fetch(&native(), &ours) {
            Err(error) => differences.add(case, format!("refused, where Git does it: {error}")),
            Ok(()) if deleted(&ours) != record => {
                differences.add(case, format!("deleted {:?}, Git {record:?}", deleted(&ours)));
            }
            Ok(()) if fetched(&ours) != fetched(&theirs) => {
                differences.add(case, format!("{:#?}\nin Git {:#?}", fetched(&ours), fetched(&theirs)));
            }
            Ok(()) => (),
        }
    }
    differences.none();
}

#[test]
fn a_prune_beside_a_negative_rule() {
    let bench = Bench::new("tracking_prune_beside_a_negative_rule");
    let others = "two/gone two/moved two/x/side";
    compare_prunes(
        &bench,
        &[
            ("n01", N01, others),
            ("n02", N02, others),
            ("n03", N03, others),
            ("n04", N04, others),
            ("n05", N05, ""),
            ("n06", N06, others),
            ("n07", N07, others),
            ("n08", N08, others),
            ("n16", N16, others),
            ("n17", N17, ""),
            ("n19", N19, others),
        ],
    );
}

#[test]
fn a_prune_beside_a_negative_rule_and_one_that_names_the_branch() {
    let bench = Bench::new("tracking_prune_beside_a_negative_rule_and_one_that_names_the_branch");
    let others = "two/gone two/moved two/x/side";
    compare_prunes(
        &bench,
        &[
            ("n09", N09, "two/side"),
            ("n10", N10, "two/side"),
            ("n11", N11, others),
            ("n12", N12, "two/moved"),
            ("n15", N15, others),
        ],
    );
}

#[test]
fn a_prune_into_a_folder_below_the_remote_s_writes_no_head() {
    let bench = Bench::new("tracking_prune_into_a_folder_below_the_remote_s_writes_no_head");
    compare_prunes(&bench, &[("n13", N13, "")]);
}

const SAME: &str = "+refs/heads/side:refs/heads/side";
const LOCAL: [&str; 5] =
    ["refs/heads/side", "refs/heads/copy", "refs/heads/s1", "refs/heads/gone", "refs/remotes/two/side"];

/// A negative rule keeps a prune from a local branch that has the name another rule fetches, wherever that rule writes, and
/// from what a pattern writes from a branch that is left out. The local branches a prune deletes, by the rules.
#[test]
fn a_prune_leaves_the_local_branches_that_git_leaves() {
    let bench = Bench::new("tracking_prune_local");
    let mut differences = Differences::default();
    let to_copy = "+refs/heads/side:refs/heads/copy";
    let below = "+refs/heads/s*:refs/heads/s*";
    let across = "+refs/heads/copy/*:refs/heads/s*";
    for (case, rules, record) in [
        ("s1", &[SAME, OUT][..], ""),
        ("s2", &[SAME, "^refs/heads/s*"], ""),
        ("s3", &[OUT, SAME], ""),
        ("s4", &[SAME, "^refs/heads/copy"], ""),
        ("s5", &[below, OUT], "refs/heads/s1"),
        ("s6", &[below, "^refs/heads/s*"], ""),
        ("s7", &[below], "refs/heads/s1"),
        ("s8", &["+refs/heads/*:refs/heads/*", "^refs/heads/*"], ""),
        ("s9", &[to_copy, OUT], "refs/heads/copy"),
        ("s10", &[to_copy, "^refs/heads/copy", OUT], "refs/heads/copy"),
        ("s11", &[across, OUT], "refs/heads/s1 refs/heads/side"),
        ("s12", &[across, to_copy, OUT], "refs/heads/copy refs/heads/s1"),
        ("s13", &[across, OWN, OUT], "refs/heads/s1 refs/remotes/two/side"),
        ("s14", &[across], "refs/heads/s1 refs/heads/side"),
    ] {
        for beside in [false, true] {
            let config = remote("two", rules) + "\tprune = true\n[branch \"main\"]\n\tremote = two\n";
            let folders = bench.pair(&LOCAL, &config);
            if beside {
                for folder in &folders {
                    let place = folder.with_extension("beside");
                    git_ok(folder, &["worktree", "add", "-q", place.to_str().unwrap(), "side"]);
                }
            }
            let [theirs, ours] = folders;
            let names = |folder: &Path| -> Vec<String> {
                git_ok(folder, &["for-each-ref", "--format=%(refname)"]).lines().map(String::from).collect()
            };
            let before = names(&theirs);
            let out = git_try(&theirs, &["fetch", "-q"]);
            let deleted = |folder: &Path| {
                let after = names(folder);
                before.iter().filter(|name| !after.contains(name)).cloned().collect::<Vec<_>>().join(" ")
            };
            // (a branch that is checked out beside: some of these fetches would write it, and are refused)
            if out.ok() {
                assert_eq!(deleted(&theirs), record, "{case}, checked out beside {beside}: Git");
            }
            let done = fetch(&native(), &ours);
            if done.is_ok() != out.ok() {
                differences.add(case, format!("beside {beside}: {done:?}, in Git {}", out.text()));
            }
            if deleted(&ours) != deleted(&theirs) {
                differences.add(case, format!("deleted {:?}, Git {:?}", deleted(&ours), deleted(&theirs)));
            }
        }
    }
    differences.none();
}

/// No fetch, and nothing is written or deleted.
fn compare_stopped_fetches(bench: &Bench, cases: &[(&str, &[&str], &str)]) {
    let mut differences = Differences::default();
    for &(case, rules, words) in cases {
        for prune in ["", "\tprune = true\n"] {
            let [theirs, ours] = bench.pair(&OLD, &(remote("two", rules) + prune + FETCHES));
            let before = fetched(&ours)[0].clone();
            let out = git_try(&theirs, &["fetch", "-q"]);
            assert!(!out.ok() && out.text().contains(words), "{case}: Git: {}", out.text());
            assert_eq!(fetched(&theirs)[0], before, "{case}: Git");
            match fetch(&native(), &ours) {
                Ok(()) => differences.add(case, format!("done, where Git says {:?}", out.text())),
                Err(error) if !error.contains(words) => differences.add(case, format!("does not name it: {error}")),
                Err(_) => (),
            }
            if fetched(&ours)[0] != before {
                differences.add(case, "something changed");
            }
        }
    }
    differences.none();
}

/// n14: a mirror writes to the branch that is checked out.
#[test]
fn a_mirror_beside_a_negative_rule_is_not_fetched() {
    compare_stopped_fetches(&Bench::new("tracking_fetch_mirror"), &[("n14", N14, "refs/heads/main")]);
}

#[test]
fn a_negative_rule_that_is_no_rule_stops_a_fetch() {
    let bench = Bench::new("tracking_fetch_stops");
    compare_stopped_fetches(&bench, &[("n18", N18, N18[1]), ("n20", N20, N20[1]), ("n21", N21, N21[1])]);
}

/// A server of its own on 127.0.0.1, for the repositories below a folder. It ends with the value.
struct Served {
    process: Child,
    port: u16,
    log: PathBuf,
}

impl Served {
    fn new(root: &Path) -> Served {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native_transport/http_backend_server.py");
        let python = std::env::var("SGD_TEST_PYTHON")
            .unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
        let log = root.join("requests.log");
        let mut process = Command::new(python)
            .arg("-I")
            .arg(script)
            .arg("--git")
            .arg(common::git_executable())
            .arg("--root")
            .arg(root)
            .arg("--log")
            .arg(&log)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the HTTP server (needs Python 3)");
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port = line.trim().strip_prefix("READY ").and_then(|port| port.parse().ok()).expect("the port");
        Served { process, port, log }
    }

    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/server/.git", self.port)
    }

    /// How often the list of references and how often objects were asked for, so far.
    fn requests(&self) -> [usize; 2] {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        ["GET ", "POST "].map(|method| log.lines().filter(|line| line.starts_with(method)).count())
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// The names of all objects that are there.
fn objects(folder: &Path) -> Vec<String> {
    let all = git_ok(folder, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
    all.lines().map(String::from).collect()
}

/// The server's HEAD leads to `big`, which has objects that are nowhere else, a tag at its tip, and before it a plain and an
/// annotated one.
fn with_a_big_branch(name: &str) -> Bench {
    let bench = Bench::new(name);
    let server = bench.sandbox.path("server");
    git_ok(&server, &["switch", "-q", "-c", "big"]);
    for tag in ["before-big", "on-big"] {
        for number in 0..20 {
            write(&server, &format!("{tag}-{number}.txt"), &format!("{tag} {number}\n"));
        }
        git_ok(&server, &["add", "."]);
        git_dated_ok(&server, T0, &["commit", "-q", "-m", tag]);
        git_ok(&server, &["tag", tag]);
    }
    git_dated_ok(&server, T0, &["tag", "-a", "-m", "noted", "noted", "before-big"]);
    git_ok(&server, &["tag", "on-side", "side"]);
    bench
}

const BIG: &str = "refs/heads/big";
const NOT_BIG: &str = "^refs/heads/big";

/// What arrives from `address` beside a negative rule, down to the objects.
fn compare_arrivals(bench: &Bench, address: &str) {
    let mut differences = Differences::default();
    let mut empty = 0;
    let noted = git_ok(&bench.sandbox.path("server"), &["rev-parse", "noted"]).trim().to_string();
    for rules in [
        &[BIG, NOT_BIG][..],
        &[BIG, "^refs/heads/*"],
        &["HEAD", "^HEAD"],
        &["^refs/heads/*"],
        &[NOT_BIG],
        &["+refs/heads/big:refs/remotes/two/big", NOT_BIG],
        &[ALL, NOT_BIG],
        &[ALL, "^refs/heads/*"],
        &[ALL, "^refs/heads/b*", "^refs/tags/on-big"],
        &[ALL, NOT_BIG, "^refs/tags/*"],
        &[ALL, "^refs/tags/on-side"],
        &[ALL, "^refs/heads/gone"],
        &[BIG, "+refs/heads/main:refs/remotes/two/main", NOT_BIG],
        &[BIG],
        &[ALL],
    ] {
        for tags in ["", "\ttagOpt = --tags\n", "\ttagOpt = --no-tags\n"] {
            for merge in ["", "\tmerge = refs/heads/big\n", "\tmerge = refs/heads/main\n"] {
                let case = format!("{rules:?} {tags:?} {merge:?}");
                let config = format!("{}{tags}[branch \"main\"]\n\tremote = two\n{merge}", remote("two", rules));
                let folders = bench.pair(&[], &config);
                for folder in &folders {
                    git_ok(folder, &["config", "remote.two.url", address]);
                }
                let [theirs, ours] = folders;
                let before = objects(&ours).len();
                git_ok(&theirs, &["fetch", "-q"]);
                if let Err(error) = fetch(&native(), &ours) {
                    differences.add(&case, format!("refused, where Git does it: {error}"));
                    continue;
                }
                let shown = |folder: &Path| {
                    let [references, noted] = fetched(folder);
                    // (which one is for a merge when no branch is followed is not this test's subject)
                    let noted = if merge.is_empty() { noted.replace("\tnot-for-merge\t", "\t\t") } else { noted };
                    [references, noted]
                };
                if shown(&ours) != shown(&theirs) {
                    differences.add(&case, format!("{:#?}\nin Git {:#?}", shown(&ours), shown(&theirs)));
                }
                let [new, git] = [&ours, &theirs].map(|folder| objects(folder).len() - before);
                empty += usize::from(git == 0);
                // (libgit2 always lets the server add the annotated tags of what it sends; where no tag is followed that is
                // one object which nothing leads to)
                let follows = !tags.contains("no-tags") && rules.iter().any(|rule| rule.contains(':'));
                let theirs = objects(&theirs);
                let extra = |id: &String| !follows && *id == noted && !theirs.contains(id);
                if objects(&ours).into_iter().filter(|id| !extra(id)).collect::<Vec<_>>() != theirs {
                    differences.add(&case, format!("{new} new objects, in Git {git}"));
                }
            }
        }
    }
    assert!(empty > 30, "only {empty} of the cases bring nothing");
    differences.none();
}

#[test]
fn a_fetch_over_http_brings_what_git_s_brings_beside_a_negative_rule() {
    let bench = with_a_big_branch("tracking_objects_http");
    let served = Served::new(&bench.sandbox.root);
    compare_arrivals(&bench, &served.address());
}

/// The list of references is asked for once, however the objects are chosen, and nothing where nothing is wanted.
#[test]
fn a_fetch_beside_a_negative_rule_connects_once() {
    let bench = with_a_big_branch("tracking_connections");
    let served = Served::new(&bench.sandbox.root);
    for (rules, lists, objects) in [
        (&[ALL][..], 1, 1),
        (&[ALL, OUT, "^refs/tags/*"], 1, 1),
        // (the other branches are there already)
        (&[ALL, NOT_BIG, "^refs/tags/*"], 1, 0),
        (&[ALL, "^refs/heads/*", "^refs/tags/*"], 1, 0),
        (&[NOT_BIG], 1, 0),
        (&[ALL, NOT_BIG], 1, 1),
    ] {
        let [_, ours] = bench.pair(&[], &(remote("two", rules) + FETCHES));
        git_ok(&ours, &["config", "remote.two.url", &served.address()]);
        let before = served.requests();
        fetch(&native(), &ours).unwrap();
        let after = served.requests();
        assert_eq!([after[0] - before[0], after[1] - before[1]], [lists, objects], "{rules:?}");
        // (nothing is new the second time)
        fetch(&native(), &ours).unwrap();
        assert_eq!(served.requests()[0] - after[0], 1, "{rules:?}, again");
    }
    // an annotated tag on a commit that is there: without a negative rule it takes a connection of its own
    for (number, (rules, lists)) in [(&[ALL][..], 2), (&[ALL, NOT_BIG], 1)].into_iter().enumerate() {
        let [_, ours] = bench.pair(&[], &(remote("two", rules) + FETCHES));
        git_ok(&ours, &["config", "remote.two.url", &served.address()]);
        fetch(&native(), &ours).unwrap();
        let late = format!("late-{number}");
        git_dated_ok(&bench.sandbox.path("server"), T0, &["tag", "-a", "-m", "late", &late, "before-big"]);
        let before = served.requests();
        fetch(&native(), &ours).unwrap();
        let after = served.requests();
        assert_eq!([after[0] - before[0], after[1] - before[1]], [lists, 1], "{rules:?}, a later tag");
        git_ok(&ours, &["cat-file", "-e", &format!("{late}^{{tag}}")]);
    }
}

/// The same from a folder: only what is wanted is packed.
#[test]
fn a_fetch_from_a_folder_brings_what_git_s_brings_beside_a_negative_rule() {
    compare_arrivals(&with_a_big_branch("tracking_objects_folder"), "../server");
}

fn packs(folder: &Path) -> usize {
    std::fs::read_dir(folder.join(".git/objects/pack")).map_or(0, |entries| entries.count())
}

/// Annotated tags on a fetched commit, on one before it, on a tag, on a commit that is here already, on one of a branch that
/// is not fetched, and on a file: what comes from `address` the first time, and that nothing comes the second time.
fn compare_tags(bench: &Bench, address: &str) {
    let server = bench.sandbox.path("server");
    let noted = |name: &str, on: &str| drop(git_dated_ok(&server, T0, &["tag", "-a", "-m", "x", name, on]));
    noted("a-here", "main");
    noted("a-below", "big~1");
    noted("a-nested", "a-below");
    noted("a-tip", "big");
    git_ok(&server, &["switch", "-q", "other"]);
    write(&server, "left.txt", "left\n");
    git_ok(&server, &["add", "."]);
    git_dated_ok(&server, T0, &["commit", "-q", "-m", "left"]);
    noted("a-left", "other");
    git_ok(&server, &["tag", "l-left", "other"]);
    noted("a-file", "HEAD:left.txt");
    let mut differences = Differences::default();
    for rules in [
        &["+refs/heads/big:refs/remotes/two/big"][..],
        &[BIG],
        &["+refs/heads/main:refs/remotes/two/main"],
        &[ALL],
        &[ALL, "^refs/heads/other"],
        &[ALL, "^refs/heads/other", "^refs/tags/*-left"],
        // (the tags on its tip come with the history behind them)
        &[ALL, NOT_BIG],
        &[ALL, NOT_BIG, "^refs/tags/*g"],
    ] {
        for tags in ["", "\ttagOpt = --tags\n", "\ttagOpt = --no-tags\n"] {
            let case = format!("{rules:?} {tags:?}");
            let folders = bench.pair(&[], &(remote("two", rules) + tags + FETCHES));
            for folder in &folders {
                git_ok(folder, &["config", "remote.two.url", address]);
            }
            let [theirs, ours] = folders;
            for time in ["first", "second"] {
                let before = packs(&ours);
                git_ok(&theirs, &["fetch", "-q"]);
                if let Err(error) = fetch(&native(), &ours) {
                    differences.add(&case, format!("{time}: refused, where Git does it: {error}"));
                    continue;
                }
                if fetched(&ours) != fetched(&theirs) {
                    differences.add(&case, format!("{time}: {:#?}\nin Git {:#?}", fetched(&ours), fetched(&theirs)));
                }
                // (over HTTP libgit2 lets the server add annotated tags that nobody follows)
                let kinds = |folder: &Path| -> Vec<String> {
                    let theirs = objects(folder);
                    theirs.into_iter().filter(|id| !address.starts_with("http") || !is_tag(&server, id)).collect()
                };
                if kinds(&ours) != kinds(&theirs) {
                    differences.add(&case, format!("{time}: other objects"));
                }
                if time == "second" && packs(&ours) != before {
                    differences.add(&case, "second: a pack, and nothing was new");
                }
            }
        }
    }
    differences.none();
}

fn is_tag(folder: &Path, id: &str) -> bool {
    git_ok(folder, &["cat-file", "-t", id]).trim() == "tag"
}

#[test]
fn a_fetch_from_a_folder_brings_the_tags_that_git_s_brings() {
    compare_tags(&with_a_big_branch("tracking_tags_folder"), "../server");
}

#[test]
fn a_fetch_over_http_brings_the_tags_that_git_s_brings() {
    let bench = with_a_big_branch("tracking_tags_http");
    let served = Served::new(&bench.sandbox.root);
    compare_tags(&bench, &served.address());
}

/// libgit2's fetch with an id in place of a name, which the engine doesn't use itself: a commit below a branch, a tag object
/// and a file, with and without a reference to write. What the id leads to arrives, and nothing else.
#[test]
fn an_id_as_the_rule_brings_what_it_leads_to_from_a_folder() {
    let bench = with_a_big_branch("tracking_ids");
    let server = bench.sandbox.path("server");
    let id_of = |name: &str| git_ok(&server, &["rev-parse", name]).trim().to_string();
    for (case, name) in [("commit", "big~1"), ("tag", "noted"), ("file", "big:on-big-0.txt")] {
        for to in ["", ":refs/heads/taken"] {
            let what = format!("{case}{to}");
            let id = id_of(name);
            let folder = bench.sandbox.path(&format!("ids-{}", what.replace([':', '/'], "-")));
            let receiver = git2::Repository::init(&folder).unwrap();
            let mut remote = receiver.remote_anonymous(server.to_str().unwrap()).unwrap();
            let mut options = git2::FetchOptions::new();
            options.download_tags(git2::AutotagOption::None);
            remote
                .download(&[format!("{id}{to}")], Some(&mut options))
                .unwrap_or_else(|error| panic!("{what}: {error}"));
            let listed = git_ok(&server, &["rev-list", "--objects", &id]);
            let mut expected: Vec<&str> = listed.lines().filter_map(|line| line.split(' ').next()).collect();
            expected.sort_unstable();
            let all = git_ok(&folder, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
            assert_eq!(all.lines().collect::<Vec<_>>(), expected, "{what}");
        }
    }
}

/// A receiver with a cut-off history, beside a branch that is left out.
#[test]
fn a_shallow_receiver_beside_a_negative_rule() {
    let bench = with_a_big_branch("tracking_shallow");
    let server = bench.sandbox.path("server");
    let config = remote("two", &[ALL, NOT_BIG]) + FETCHES;
    let [theirs, ours] = bench.pair(&[], &config);
    for folder in [&theirs, &ours] {
        git_ok(folder, &["fetch", "-q", "--depth=1", &format!("file://{}", server.display()), "side"]);
        assert!(folder.join(".git/shallow").exists());
    }
    git_ok(&theirs, &["fetch", "-q"]);
    fetch(&native(), &ours).unwrap();
    assert_eq!(fetched(&ours), fetched(&theirs));
    let whole = git_try(&ours, &["fsck", "--connectivity-only", "--no-dangling"]);
    assert!(whole.ok(), "{}", whole.text());
}

/// Before anything is changed, and without the password an address among the rules may have.
#[test]
fn a_rule_that_is_no_rule_stops_a_pull() {
    let bench = Bench::new("tracking_pull_stops");
    let rules = [ALL, "^https://me:secret@host.invalid/a"];
    let [theirs, ours] = bench.pair(&["refs/remotes/two/main"], &(remote("two", &rules) + FETCHES));
    let look = |folder: &Path| (state(folder), fetched(folder), snapshot(folder), objects(folder));
    let before = look(&ours);
    let out = git_try(&theirs, &["pull", "-q", "--ff-only"]);
    assert!(!out.ok() && out.text().contains("invalid refspec"), "{}", out.text());
    let error = format!("{:#}", native().pull(&location(&ours), None).unwrap_err());
    assert!(error.contains("invalid refspec") && error.contains("host.invalid/a"), "{error}");
    assert!(!error.contains("secret"), "{error}");
    assert_eq!(look(&ours), before);
}

const STARTS: [&str; 5] =
    ["refs/remotes/two/main", "refs/remotes/two/side", "refs/heads/local", "refs/remotes/stray/side", "refs/tags/v1"];

/// `branch.autoSetupMerge` and the starting points that a new worktree can have in the app: a branch of a remote, a local
/// branch, HEAD, and a reference below `refs/remotes/` that no rule writes.
fn compare_worktrees(bench: &Bench, cases: &[(&str, Option<&str>)], of_a_remote: bool) {
    let mut differences = Differences::default();
    let two = remote("two", N01);
    let local = "[branch \"local\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    for &(case, mode) in cases {
        let config = two.clone() + &mode.map(setup_merge).unwrap_or_default();
        let always = case == "a10";
        let on = matches!(case, "a01" | "a02" | "a04" | "a05" | "a06" | "a10");
        let when = |yes: bool, record: Record| if yes { record } else { Nothing };
        for (branch, start, more, record) in [
            ("new", "two/side", "", when(on, SIDE)),
            ("side", "two/side", "", when(on || case == "a11", SIDE)),
            ("new", "local", "", when(always, Follows("refs/heads/local", "."))),
            ("new", "local", local, if case == "a12" { SIDE } else { when(always, Follows("refs/heads/local", ".")) }),
            ("new", "HEAD", "", when(always, Follows("refs/heads/main", "."))),
            ("new", "main", "", when(always, Follows("refs/heads/main", "."))),
            ("new", "stray/side", "", Nothing),
        ] {
            if of_a_remote != start.contains('/') {
                continue;
            }
            let what =
                format!("{case}, {branch} from {start}{}", if more.is_empty() { "" } else { " (it follows two)" });
            let config = config.clone() + more;
            differences.branch(bench, &what, &STARTS, &config, Worktree(branch, start), record);
        }
    }
    differences.none();
}

const LIKE_TRUE_OR_FALSE: [(&str, Option<&str>); 7] = [
    ("a01", None),
    ("a04", Some(" = true")),
    ("a05", Some(" = yes")),
    ("a06", Some(" = 1")),
    ("a07", Some(" = false")),
    ("a08", Some(" = no")),
    ("a09", Some(" = 0")),
];
const NO_VALUE: (&str, Option<&str>) = ("a02", Some(""));
const EMPTY: (&str, Option<&str>) = ("a03", Some(" ="));
const ALWAYS: (&str, Option<&str>) = ("a10", Some(" = always"));
const SIMPLE: (&str, Option<&str>) = ("a11", Some(" = simple"));
const INHERIT: (&str, Option<&str>) = ("a12", Some(" = inherit"));

#[test]
fn a_new_worktree_honours_auto_setup_merge() {
    let bench = Bench::new("tracking_merge_worktree");
    compare_worktrees(&bench, &LIKE_TRUE_OR_FALSE, true);
    compare_worktrees(&bench, &LIKE_TRUE_OR_FALSE, false);
    compare_worktrees(&bench, &[EMPTY, SIMPLE], false);
}

#[test]
fn a_new_worktree_from_a_remote_s_branch_honours_every_auto_setup_merge() {
    let bench = Bench::new("tracking_merge_worktree_remote");
    compare_worktrees(&bench, &[EMPTY, ALWAYS, SIMPLE, INHERIT], true);
}

#[test]
fn a_new_worktree_from_a_local_branch_honours_every_auto_setup_merge() {
    let bench = Bench::new("tracking_merge_worktree_local");
    compare_worktrees(&bench, &[ALWAYS, INHERIT], false);
}

#[test]
fn a_new_worktree_takes_auto_setup_merge_without_a_value_as_true() {
    let bench = Bench::new("tracking_merge_worktree_no_value");
    compare_worktrees(&bench, &[NO_VALUE], true);
    compare_worktrees(&bench, &[NO_VALUE], false);
}

/// a13: the words count in lower case only, and any other word stops the command.
fn compare_unknown_words(bench: &Bench, acts: &[(&str, Act)]) {
    let mut differences = Differences::default();
    for word in ["ALWAYS", "Simple", "Inherit", "perhaps"] {
        let config = remote("two", N01) + &setup_merge(&format!(" = {word}"));
        for &(what, act) in acts {
            let record = Refused(Box::leak(format!("bad boolean config value '{word}'").into_boxed_str()));
            differences.branch(bench, &format!("a13, {word}, {what}"), &STARTS, &config, act, record);
        }
    }
    differences.none();
}

#[test]
fn a_word_auto_setup_merge_does_not_know_stops_a_switch() {
    compare_unknown_words(&Bench::new("tracking_merge_word"), &[("switch", Switch)]);
}

#[test]
fn a_word_auto_setup_merge_does_not_know_stops_a_new_branch() {
    let bench = Bench::new("tracking_merge_word_new");
    let acts = [
        ("create", Create),
        ("two/side", Worktree("new", "two/side")),
        ("local", Worktree("new", "local")),
        ("HEAD", Worktree("new", "HEAD")),
        ("stray/side", Worktree("new", "stray/side")),
    ];
    compare_unknown_words(&bench, &acts);
}

/// The settings of a switch and of a new branch at HEAD that have no twin elsewhere.
#[test]
fn a_new_branch_honours_every_value_of_auto_setup_merge() {
    let bench = Bench::new("tracking_merge_create");
    let mut differences = Differences::default();
    let two = remote("two", N01);
    for (case, mode) in [("a05", " = yes"), ("a06", " = 1"), ("a08", " = no")] {
        let record = if case == "a08" { Nothing } else { SIDE };
        differences.branch(&bench, case, &STARTS, &(two.clone() + &setup_merge(mode)), Switch, record);
    }
    differences.branch(&bench, "a01, create", &STARTS, &two, Create, Nothing);
    for mode in ["", " =", " = true", " = yes", " = 1", " = false", " = no", " = 0", " = simple"] {
        let what = format!("create{mode}");
        differences.branch(&bench, &what, &STARTS, &(two.clone() + &setup_merge(mode)), Create, Nothing);
    }
    differences.none();
}

#[derive(Clone, Copy)]
enum Group {
    /// A switch and a new worktree, without a setting.
    NotSet,
    /// A new worktree from a reference below `refs/heads/`, without a setting.
    BelowHeads,
    /// A new worktree with `always`, and with `simple`.
    AlwaysAndSimple,
}
use Group::*;

/// u1 to u9: which branch of which remote belongs to the reference, and what `simple` compares the new name with.
fn compare_rules(bench: &Bench, group: Group) {
    let mut differences = Differences::default();
    let x = "+refs/heads/*:refs/remotes/x/*";
    let place = "refs/remotes/x/side";
    let other = Follows("refs/heads/other", "two");
    let (pull, tag) = (Follows("refs/pull/side", "two"), Follows("refs/tags/side", "two"));
    let without_rules = "[remote \"one\"]\n\turl = ../server\n".to_string();
    // the reference, its short name, a switch, a new worktree, and with `simple` one whose branch is named `side`
    for (case, config, reference, start, switch, new, simple) in [
        ("u2", remote("two", &[x, "+refs/heads/side:refs/remotes/x/side"]), place, "x/side", SIDE, SIDE, SIDE),
        (
            "u3",
            remote("two", &["+refs/heads/other:refs/remotes/x/side", "+refs/heads/side:refs/remotes/x/side"]),
            place,
            "x/side",
            other,
            other,
            Nothing,
        ),
        (
            "u4",
            remote("two", &["+refs/heads/side:refs/remotes/x/renamed"]),
            "refs/remotes/x/renamed",
            "x/renamed",
            SIDE,
            SIDE,
            SIDE,
        ),
        ("u5", remote("two", &["+refs/heads/*:refs/heads/two/*"]), "refs/heads/two/side", "two/side", SIDE, SIDE, SIDE),
        (
            "u6",
            remote("two", &["+refs/heads/main:refs/remotes/two/main"]),
            "refs/remotes/two/side",
            "two/side",
            UNKNOWN,
            Nothing,
            Nothing,
        ),
        ("u7", without_rules + &remote("two", &[x]), place, "x/side", SIDE, SIDE, SIDE),
        ("u8", remote("two", &["+refs/pull/*:refs/remotes/x/*"]), place, "x/side", UNKNOWN, pull, Nothing),
        ("u9", remote("two", &["+refs/tags/*:refs/remotes/x/*"]), place, "x/side", UNKNOWN, tag, Nothing),
    ] {
        let refs = [reference];
        let with = |mode: &str| config.clone() + &setup_merge(mode);
        let below_heads = reference.starts_with("refs/heads/");
        match group {
            NotSet => {
                differences.branch(bench, &format!("{case}, switch"), &refs, &config, Switch, switch);
                if !below_heads {
                    differences.branch(
                        bench,
                        &format!("{case}, worktree"),
                        &refs,
                        &config,
                        Worktree("new", start),
                        new,
                    );
                }
            }
            BelowHeads if below_heads => {
                differences.branch(bench, &format!("{case}, worktree"), &refs, &config, Worktree("new", start), new);
            }
            BelowHeads => (),
            AlwaysAndSimple => {
                let (always, same_name) = (with(" = always"), with(" = simple"));
                differences.branch(bench, &format!("{case}, always"), &refs, &always, Worktree("new", start), new);
                let act = Worktree("side", start);
                differences.branch(bench, &format!("{case}, simple"), &refs, &same_name, act, simple);
            }
        }
    }
    differences.none();
}

#[test]
fn a_new_branch_follows_the_rule_that_writes_the_reference() {
    compare_rules(&Bench::new("tracking_rules"), NotSet);
}

#[test]
fn a_new_worktree_follows_a_rule_that_writes_below_refs_heads() {
    compare_rules(&Bench::new("tracking_rules_heads"), BelowHeads);
}

#[test]
fn a_new_worktree_compares_with_the_rule_that_writes_the_reference() {
    compare_rules(&Bench::new("tracking_rules_modes"), AlwaysAndSimple);
}

#[test]
fn a_switch_is_refused_where_two_remotes_write_one_reference() {
    let bench = Bench::new("tracking_rules_two");
    let mut differences = Differences::default();
    let x = "+refs/heads/*:refs/remotes/x/*";
    let both = remote("one", &[x]) + &remote("two", &[x]);
    let record = Refused("'side' matched multiple (2)");
    differences.branch(&bench, "u1, switch", &["refs/remotes/x/side"], &both, Switch, record);
    differences.none();
}

/// A branch that follows two branches, also with leftover settings of the new branch's name, and a branch that a mirror's rule
/// writes. (With `autoSetupRebase` Git refuses the first and leaves the branch behind; the engine refuses before.)
#[test]
fn a_new_branch_inherits_every_branch_that_is_followed() {
    let bench = Bench::new("tracking_inherits_two");
    let mut differences = Differences::default();
    let two = "\tremote = two\n\tmerge = refs/heads/side\n\tmerge = refs/heads/other\n";
    let settings =
        remote("two", N01) + &setup_merge(" = inherit") + &format!("[branch \"local\"]\n{two}[branch \"main\"]\n{two}");
    let leftover = "[branch \"new\"]\n\tremote = old\n\tmerge = refs/heads/old\n";
    for (what, more) in [("two", ""), ("two, and a leftover", leftover)] {
        let settings = settings.clone() + more;
        // (`git config --get` shows the last value; the whole settings are compared with Git's)
        let record = Follows("refs/heads/other", "two");
        differences.branch(&bench, &format!("{what}, worktree"), &STARTS, &settings, Worktree("new", "local"), record);
        differences.branch(&bench, &format!("{what}, create"), &STARTS, &settings, Create, record);
    }
    let mirror = remote("two", &["+refs/heads/*:refs/heads/*"]);
    differences.branch(&bench, "mirror", &STARTS, &mirror, Create, Follows("refs/heads/main", "two"));
    let out = remote("two", &["+refs/heads/*:refs/heads/*", "^refs/heads/main"]);
    differences.branch(&bench, "mirror, left out", &STARTS, &out, Create, Nothing);
    differences.none();
}

/// r1 to r5: `branch.autoSetupRebase` writes `branch.<name>.rebase` beside what the new branch follows.
fn compare_rebases(bench: &Bench, known: bool) {
    let mut differences = Differences::default();
    let bad = Refused("branch.autosetuprebase");
    let (local, main) = ("refs/heads/local", "refs/heads/main");
    let side = Rebases("refs/heads/side", "two");
    for (case, word, of_a_remote, from_local, from_head) in [
        ("r1", "always", side, Rebases(local, "."), Rebases(main, ".")),
        ("r2", "remote", side, Follows(local, "."), Follows(main, ".")),
        ("r3", "local", SIDE, Rebases(local, "."), Rebases(main, ".")),
        ("r4", "never", SIDE, Follows(local, "."), Follows(main, ".")),
        ("r5", "perhaps", bad, bad, bad),
    ] {
        let config = remote("two", N01) + &format!("[branch]\n\tautoSetupRebase = {word}\n");
        let always = config.clone() + "\tautoSetupMerge = always\n";
        for (what, config, act, record) in [
            ("switch", &config, Switch, of_a_remote),
            ("worktree", &config, Worktree("new", "two/side"), of_a_remote),
            ("worktree from local", &always, Worktree("new", "local"), from_local),
            ("create", &always, Create, from_head),
        ] {
            let differs = what == "worktree from local" || matches!(case, "r1" | "r2" | "r3");
            if differs != known {
                continue;
            }
            differences.branch(bench, &format!("{case}, {what}"), &STARTS, config, act, record);
        }
    }
    differences.none();
}

#[test]
fn a_new_branch_honours_auto_setup_rebase() {
    compare_rebases(&Bench::new("tracking_rebase"), false);
}

#[test]
fn a_new_branch_is_set_to_rebase() {
    compare_rebases(&Bench::new("tracking_rebase_set"), true);
}

/// g2: which branch FETCH_HEAD marks for a merge when the branch that is checked out follows none, and so what a pull merges:
/// the one the first rule names, of the remote the pull fetches from.
#[test]
fn a_pull_without_a_followed_branch_merges_what_the_first_rule_names() {
    let bench = Bench::new("tracking_first_rule");
    let third = bench.sandbox.path("third");
    copy_tree(&bench.sandbox.path("server"), &third);
    git_ok(&third, &["switch", "-q", "side"]);
    git_dated_ok(&third, T0, &["commit", "-q", "--allow-empty", "-m", "third"]);
    let three = |name: &str, rules: &[&str]| remote(name, rules).replace("../server", "../third");
    let all_three = "+refs/heads/*:refs/remotes/three/*";
    let on = |remote: &str| format!("[branch \"main\"]\n\tremote = {remote}\n");
    let to_s = "+refs/heads/side:refs/remotes/two/s";
    let to_main = "+refs/heads/main:refs/remotes/two/main";
    let mut differences = Differences::default();
    for (case, rules, more, goes) in [
        ("one remote", &[to_s][..], String::new(), true),
        ("one remote, named", &[to_s], on("two"), true),
        ("two remotes, none named", &[to_s], three("three", &[all_three]), false),
        ("two remotes, this one", &[to_s], three("three", &[all_three]) + &on("two"), true),
        ("two remotes, the other, a pattern", &[to_s], three("three", &[all_three]) + &on("three"), false),
        ("two remotes, the other, a name", &[to_s], three("three", &["refs/heads/side"]) + &on("three"), true),
        ("two remotes, one is origin", &[to_s], three("origin", &["refs/heads/side"]), true),
        ("left out", &[to_s, OUT], String::new(), false),
        ("left out by a pattern", &[to_s, "^refs/heads/s*"], on("two"), false),
        ("left out, and one that is not", &[to_s, OUT, to_main], String::new(), false),
        ("a negative rule is the first", &["^refs/heads/main", to_s], String::new(), false),
        ("no right side", &["refs/heads/side"], String::new(), true),
        ("an empty right side", &["refs/heads/side:"], String::new(), true),
        ("a pattern after it", &[to_s, ALL], String::new(), true),
        ("a pattern before it", &[ALL, to_s], String::new(), false),
        ("the same twice", &[ALL, ALL], String::new(), false),
        ("followed", &[to_s, ALL], FETCHES.to_string(), false),
        ("merge without a remote", &[to_s], "[branch \"main\"]\n\tmerge = refs/heads/main\n".to_string(), true),
        ("no rule", &[], String::new(), false),
    ] {
        let [theirs, ours] = bench.pair(&[], &(remote("two", rules) + &more));
        let before = head_id(&theirs);
        let out = git_try(&theirs, &["pull", "-q", "--ff-only", "--no-rebase"]);
        assert_eq!(head_id(&theirs) != before, goes, "{case}: Git: {}", out.text());
        let done = native().pull(&location(&ours), None);
        if done.is_ok() != out.ok() || head_id(&ours) != head_id(&theirs) {
            differences.add(case, format!("{done:?}, at {}; Git {} {}", head_id(&ours), head_id(&theirs), out.text()));
        }
        let [mut ours, mut theirs] = [ours, theirs].map(|folder| fetched(&folder));
        if out.ok() || !theirs[1].is_empty() {
            let _ = [&mut ours, &mut theirs]
                .map(|both| both[0] = both[0].lines().filter(|line| !line.starts_with("refs/heads/")).collect());
            if ours != theirs {
                differences.add(case, format!("{ours:#?}\nin Git {theirs:#?}"));
            }
        }
    }
    differences.none();
}

/// Two branches of the remote that would be stored in one reference: refused before anything is written.
#[test]
fn two_branches_for_one_reference_are_not_fetched() {
    let bench = Bench::new("tracking_two_for_one");
    let words = "Cannot fetch both";
    let main = "+refs/heads/main:refs/remotes/two/side";
    compare_stopped_fetches(
        &bench,
        &[
            ("two names", &[OWN, main], words),
            ("a pattern and a name", &[ALL, "refs/heads/other:refs/remotes/two/side"], words),
            (
                "two patterns",
                &["+refs/heads/s*:refs/remotes/two/*", "+refs/heads/o*:refs/remotes/two/*", ALL, main],
                words,
            ),
        ],
    );
    // (not when one of them is left out)
    compare_fetches(&bench, &[("one is left out", &[OWN, main, OUT], "two/side")]);
}

/// g1: `pruneTags` is a rule for the tags: it fetches them with every `tagOpt`, and removes some only with `prune`.
#[test]
fn prune_tags_fetches_the_tags_too() {
    let bench = Bench::new("tracking_prune_tags");
    let server = bench.sandbox.path("server");
    git_ok(&server, &["tag", "on-side", "side"]);
    git_dated_ok(&server, T0, &["tag", "-a", "-m", "x", "noted", "main"]);
    let mut differences = Differences::default();
    let main = "+refs/heads/main:refs/remotes/two/main";
    for rules in [&[main][..], &["refs/heads/main"], &[], &[ALL, "^refs/tags/*"], &["refs/tags/*:refs/tags/*", main]] {
        for tags in ["", "\ttagOpt = --no-tags\n", "\ttagOpt = --tags\n"] {
            for prune in ["", "\tprune = true\n"] {
                let case = format!("{rules:?} {tags:?} {prune:?}");
                let config = remote("two", rules) + tags + prune + "\tpruneTags = true\n" + FETCHES;
                let [theirs, ours] = bench.pair(&["refs/tags/old"], &config);
                git_ok(&theirs, &["fetch", "-q"]);
                let done = fetch(&native(), &ours);
                let git = fetched(&theirs);
                let has = |name: &str| git[0].contains(&format!("refs/tags/{name} "));
                let left_out = rules.contains(&"^refs/tags/*");
                assert_eq!(has("old"), prune.is_empty() || left_out, "{case}: Git");
                if !left_out {
                    assert!(has("on-side") && has("noted"), "{case}: Git");
                }
                if done.is_err() || fetched(&ours) != git {
                    differences.add(&case, format!("{done:?} {:#?}\nin Git {git:#?}", fetched(&ours)));
                }
            }
        }
    }
    differences.none();
}

/// A push of a branch that a negative fetch rule leaves out: what is on the server, the reference that follows it, the
/// upstream, and whether a rewrite may go when the reference is where the server is.
#[test]
fn a_push_beside_a_negative_rule() {
    let bench = Bench::new("tracking_push");
    let mut differences = Differences::default();
    let moved = "+refs/heads/side:refs/remotes/two/moved";
    let to_x = "+refs/heads/*:refs/remotes/x/*";
    let follows = "[branch \"side\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    for (case, rules, stored) in [
        ("p01", &[ALL][..], Some("two/side")),
        ("p02", &[ALL, OUT], Some("two/side")),
        ("p03", &[OUT, ALL], Some("two/side")),
        ("p04", &[ALL, "^refs/heads/s*"], Some("two/side")),
        ("p05", &[OWN, OUT], None),
        ("p06", &[ALL, OWN, OUT], None),
        ("p07", &[to_x, OUT], Some("x/side")),
        ("p08", &[moved, OUT], None),
        ("p09", &[OUT], None),
        ("p10", &[ALL, to_x], Some("two/side")),
        ("p11", &["refs/heads/side", ALL], Some("two/side")),
        ("p12", &["refs/heads/side", ALL, OUT], None),
        ("p13", &[moved, ALL], Some("two/moved")),
        ("p14", &[ALL, "^"], None),
    ] {
        for (way, there) in
            [("first", false), ("first", true), ("followed", true), ("rewrite", true), ("rewrite", false)]
        {
            let case = format!("{case} {way}, reference there: {there}");
            let refs = ["refs/remotes/two/side", "refs/remotes/two/moved", "refs/remotes/x/side"];
            let config = remote("two", rules) + if way == "first" { "" } else { follows };
            let folders = bench.pair(if there { &refs } else { &[] }, &config);
            for folder in &folders {
                // (this engine pushes to a bare repository only)
                let server = folder.with_extension("server");
                copy_tree(&bench.sandbox.path("server").join(".git"), &server);
                git_ok(&server, &["config", "core.bare", "true"]);
                let own = format!("../{}.server", folder.file_name().unwrap().to_str().unwrap());
                git_ok(folder, &["config", "remote.two.url", &own]);
                git_ok(folder, &["update-ref", "refs/heads/side", &bench.side]);
                git_ok(folder, &["symbolic-ref", "HEAD", "refs/heads/side"]);
                git_ok(folder, &["reset", "-q", "--hard"]);
                let change = if way == "rewrite" { ["--amend", "-m"] } else { ["--allow-empty", "-m"] };
                git_dated_ok(folder, T0 + 60, &[&["commit", "-q"][..], &change, &["new"]].concat());
            }
            let [theirs, ours] = folders;
            let (git, at, cancel) = (native(), location(&ours), Cancel::new());
            let (out, done) = match way {
                "first" => {
                    (git_try(&theirs, &["push", "-q", "-u", "two", "side"]), git.push(&at, "side", Some("two"), None))
                }
                "followed" => (git_try(&theirs, &["push", "-q", "two", "side"]), git.push(&at, "side", None, None)),
                _ => (
                    git_try(&theirs, &["push", "-q", "--force-with-lease", "two", "side"]),
                    git.prepare_remote_rewrite(&at, "side", &head_id(&ours), &cancel)
                        .and_then(|rewrite| git.rewrite_remote(&at, &rewrite, None, &cancel, None)),
                ),
            };
            let is_rule = !rules.contains(&"^");
            let goes = is_rule && (way != "rewrite" || (there && stored.is_some()));
            assert_eq!(out.ok(), goes, "{case}: Git: {}", out.text());
            if done.is_ok() != goes {
                differences.add(&case, format!("{done:?}, in Git {}", out.text()));
            }
            let after = |folder: &Path| {
                let server = git_ok(&folder.with_extension("server"), &["for-each-ref"]);
                [server, git_ok(folder, &["for-each-ref"]), followed(folder, "side").join(" ")]
            };
            let (theirs, ours) = (after(&theirs), after(&ours));
            if goes && let Some(stored) = stored {
                assert!(theirs[1].contains(&format!("refs/remotes/{stored}\n")), "{case}: Git: {}", theirs[1]);
            }
            if ours != theirs {
                differences.add(&case, format!("{ours:#?}\nin Git {theirs:#?}"));
            }
        }
    }
    differences.none();
}

/// h1: a fetch or push rule that is none, of any remote, stops everything that looks at the remotes, also for a branch that
/// follows nothing. The status goes on without an upstream and names the rule.
#[test]
fn a_rule_that_is_no_rule_stops_beside_another_remote() {
    let bench = Bench::new("tracking_other_remote");
    let mut differences = Differences::default();
    let cancel = Cancel::new();
    let on_main = "[branch \"main\"]\n\tremote = two\n\tmerge = refs/heads/side\n";
    for (key, value, shown) in [
        ("fetch", "^", "'^'"),
        ("push", "^", "'^'"),
        ("push", "side:", "'side:'"),
        ("push", "+", "'+'"),
        ("push", "a:b c", "'a:b c'"),
        ("push", "side:https://me:secret@host.invalid/a b", "host.invalid/a b"),
    ] {
        for (which, follows) in [("follows", on_main), ("follows nothing", "")] {
            let case = format!("{key} = {value}, {which}");
            let other = format!("[remote \"three\"]\n\turl = ../server\n\t{key} = {value}\n");
            let [theirs, ours] = bench.pair(&STARTS, &(remote("two", &[ALL]) + follows + &other));
            let before = (state(&ours), fetched(&ours));
            let (git, at) = (native(), location(&ours));
            for args in [
                &["rev-parse", "@{upstream}"][..],
                &["status", "-sb"],
                &["branch", "-d", "local"],
                &["fetch", "two"],
                &["pull", "--ff-only"],
                &["push", "two", "local:refs/heads/new"],
            ] {
                let out = git_try(&theirs, args);
                assert!(!out.ok() && out.text().contains("invalid refspec"), "{case}: Git {args:?}: {}", out.text());
            }
            let mut stopped = |what: &str, done: Result<(), String>| match done {
                Ok(()) => differences.add(&case, format!("{what} was done")),
                Err(error)
                    if !error.contains("invalid refspec") || !error.contains(shown) || error.contains("secret") =>
                {
                    differences.add(&case, format!("{what}: {error}"));
                }
                Err(_) => (),
            };
            let said = |error: anyhow::Error| format!("{error:#}");
            stopped("deleting a branch", git.delete_branch(&at, "local").map_err(said));
            stopped("a new branch", git.create_branch(&at, "new").map_err(said));
            stopped("a fetch", fetch(&git, &ours));
            stopped("a pull", git.pull(&at, None).map_err(said));
            stopped("a push", git.push(&at, "local", Some("two"), None).map_err(said));
            if (state(&ours), fetched(&ours)) != before {
                differences.add(&case, "something changed");
            }
            let status = git.status(&at).unwrap();
            let notes = status.notes.join("\n");
            assert_eq!((status.branch.as_deref(), status.upstream), (Some("main"), None), "{case}");
            assert_eq!(notes.contains("three") && notes.contains(shown), which == "follows", "{case}: {notes}");
            assert!(!notes.contains("secret"), "{notes}");
            assert!(git.read_branch_details(&at, &cancel).unwrap().tracking.is_empty(), "{case}");
            // (Git moves HEAD, and then stops at the rule: here that is a switch)
            let out = git_try(&theirs, &["switch", "local"]);
            assert!(!out.ok() && out.text().contains("invalid refspec"), "{case}: Git: {}", out.text());
            git.switch(&at, "local", None, &cancel).unwrap();
            for folder in [&theirs, &ours] {
                assert_eq!(git_ok(folder, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/local", "{case}");
            }
        }
    }
    // (a new branch that is to follow nothing does not ask)
    let other = "[remote \"three\"]\n\turl = ../server\n\tfetch = ^\n";
    let [theirs, ours] = bench.pair(&[], &(remote("two", &[ALL]) + &setup_merge(" = false") + other));
    git_ok(&theirs, &["branch", "new"]);
    native().create_branch(&location(&ours), "new").unwrap();
    differences.none();
}

/// The values of `remote.<name>.push` that Git takes and those that stop it.
#[test]
fn a_push_rule_is_checked_as_git_checks_it() {
    let bench = Bench::new("tracking_push_rules");
    let mut differences = Differences::default();
    let ids = ["1", "a"].map(|digit| digit.repeat(40));
    for value in [
        "^",
        ":",
        "+:",
        "+",
        "",
        "side",
        "HEAD",
        "@",
        "HEAD~1:refs/heads/x",
        "x:",
        "x:y",
        ":x",
        "refs/heads/*",
        "refs/heads/*:refs/heads/*",
        "refs/heads/*:refs/x",
        "a*b*:c*d*",
        "a b:c",
        "a:b c",
        "a:b..c",
        "a..b:c",
        "^refs/heads/x",
        "^refs/heads/*",
        "^a:b",
        "x:@",
        "@:x",
        "x.lock",
        "x:y.lock",
        "x:refs/heads/",
        "x:y:z",
        "+x:y",
        "a~1:b",
        "a~1",
        "/x",
        "x:/y",
        "-x",
        "tag v1",
        "a?:b",
        &format!("^{}", ids[0]),
        &format!("{}:x", ids[1]),
    ] {
        let config = remote("two", &[ALL])
            + &format!("\tpush = {value}\n[branch \"main\"]\n\tremote = two\n\tmerge = refs/heads/side\n");
        let [theirs, ours] = bench.pair(&OLD, &config);
        let takes = git_try(&theirs, &["rev-parse", "@{upstream}"]).ok();
        let status = native().status(&location(&ours)).unwrap();
        if status.upstream.is_some() != takes {
            differences
                .add(value, format!("upstream {:?}, notes {:?}; Git takes it: {takes}", status.upstream, status.notes));
        }
    }
    differences.none();
}

/// h2: `refs/heads/side:` is the answer for `side`, before a pattern that would store it.
#[test]
fn a_rule_with_an_empty_right_side_stores_nothing() {
    let bench = Bench::new("tracking_empty_side");
    let empty = "refs/heads/side:";
    compare_upstreams(
        &bench,
        &[("empty first", &[empty, ALL], ""), ("empty last", &[ALL, empty], "two/side"), ("empty alone", &[empty], "")],
    );
    let mut differences = Differences::default();
    let refs = ["refs/remotes/two/side"];
    differences.branch(&bench, "a switch", &refs, &remote("two", &[empty, ALL]), Switch, UNKNOWN);
    differences.branch(&bench, "a switch, empty last", &refs, &remote("two", &[ALL, empty]), Switch, SIDE);
    differences.none();
}

/// h3: with `.` a `merge` can be short.
#[test]
fn a_short_name_of_a_branch_of_this_repository_is_an_upstream() {
    let bench = Bench::new("tracking_dot");
    let mut differences = Differences::default();
    let refs = ["refs/remotes/two/main", "refs/tags/v1", "refs/heads/both", "refs/tags/both"];
    for (merge, record) in [
        ("main", "main"),
        ("heads/main", "main"),
        ("refs/heads/main", "main"),
        ("v1", "v1"),
        ("refs/tags/v1", "v1"),
        ("two/main", "two/main"),
        ("remotes/two/main", "two/main"),
        ("gone", "gone"),
        ("refs/heads/gone", "gone"),
        ("both", "both"),
    ] {
        let config = remote("two", &[ALL]) + &format!("[branch \"local\"]\n\tremote = .\n\tmerge = {merge}\n");
        let [theirs, ours] = bench.pair(&[&refs[..], &["refs/heads/local"]].concat(), &config);
        let format = "--format=%(upstream:lstrip=2)|%(upstream)|%(upstream:track)";
        let shown = git_ok(&theirs, &["for-each-ref", format, "refs/heads/local"]);
        let details = native().read_branch_details(&location(&ours), &Cancel::new()).unwrap();
        let tracking = details.tracking.get("local");
        let gone = shown.contains("[gone]");
        if tracking.is_none_or(|tracking| tracking.upstream != record || tracking.is_gone() != gone) {
            differences.add(merge, format!("{tracking:?}, in Git {shown}"));
        }
        for folder in [&theirs, &ours] {
            git_ok(folder, &["symbolic-ref", "HEAD", "refs/heads/local"]);
        }
        let line = git_ok(&theirs, &["status", "-sb"]).lines().next().unwrap().to_string();
        let status = native().status(&location(&ours)).unwrap();
        let ours = status.upstream.unwrap_or_default();
        if !line.starts_with(&format!("## local...{ours}")) || ours.is_empty() {
            differences.add(merge, format!("the status shows {ours:?}, Git {line:?}"));
        }
    }
    differences.none();
}

/// h4: `@` is HEAD on the left side of a rule and no name on the right one. A rule without a left side names no branch to
/// follow: Git writes an empty `merge`, and here it is a refusal.
#[test]
fn a_rule_for_head_can_be_written_with_an_at_sign() {
    let bench = Bench::new("tracking_at");
    let mut differences = Differences::default();
    let refs = ["refs/remotes/two/x"];
    let start = Worktree("new", "two/x");
    for (rule, record) in [
        ("@:refs/remotes/two/x", Follows("HEAD", "two")),
        ("+@:refs/remotes/two/x", Follows("HEAD", "two")),
        ("HEAD:refs/remotes/two/x", Follows("HEAD", "two")),
        ("refs/heads/x:@", Refused("invalid refspec")),
        ("^@", Nothing),
    ] {
        // (beside a failed worktree Git leaves the branch)
        if !matches!(record, Refused(_)) {
            differences.branch(&bench, rule, &refs, &remote("two", &[rule]), start, record);
        }
        let [theirs, ours] = bench.pair(&refs, &remote("two", &[rule]));
        // (`HEAD:` without `+` moves nothing back: refused, and this engine's fetch is the atomic one)
        let out = git_try(&theirs, &["fetch", "-q", "--atomic"]);
        let done = fetch(&native(), &ours);
        if done.is_ok() != out.ok() || fetched(&ours) != fetched(&theirs) {
            differences
                .add(rule, format!("{done:?} {:#?}\nin Git {} {:#?}", fetched(&ours), out.text(), fetched(&theirs)));
        }
    }
    let [_, ours] = bench.pair(&refs, &remote("two", &[":refs/remotes/two/x"]));
    let before = state(&ours);
    let place = ours.with_extension("worktree");
    let refused = native().add_worktree(&location(&ours), &place, "new", Some("two/x"), None, &Cancel::new());
    let error = format!("{:#}", refused.unwrap_err());
    assert!(error.contains("names no branch") && error.contains(":refs/remotes/two/x"), "{error}");
    assert!(state(&ours) == before && !place.exists());
    differences.none();
}

/// h5: a remote without a fetch rule stores nothing, so no `refs/remotes/two/HEAD` is made beside an old `two/main` either.
#[test]
fn a_remote_without_a_fetch_rule_gets_no_head() {
    let bench = Bench::new("tracking_no_rule");
    for (rules, made) in [(&[][..], false), (&["refs/heads/main"], true), (&[ALL], true)] {
        let [theirs, ours] = bench.pair(&["refs/remotes/two/main"], &(remote("two", rules) + FETCHES));
        git_ok(&theirs, &["fetch", "-q"]);
        fetch(&native(), &ours).unwrap();
        assert_eq!(fetched(&theirs)[0].contains("refs/remotes/two/HEAD"), made, "{rules:?}: Git");
        assert_eq!(fetched(&ours), fetched(&theirs), "{rules:?}");
    }
    // (a known difference: Git takes the beginning of the server's branch for the branch)
    git_ok(&bench.sandbox.path("server"), &["branch", "mai"]);
    let config = remote("two", &["+refs/heads/mai:refs/remotes/two/mai"]) + &FETCHES.replace("heads/main", "heads/mai");
    let [theirs, ours] = bench.pair(&["refs/remotes/two/main"], &config);
    git_ok(&theirs, &["fetch", "-q"]);
    fetch(&native(), &ours).unwrap();
    let made = [&theirs, &ours].map(|folder| fetched(folder)[0].contains("refs/remotes/two/HEAD"));
    assert_eq!(made, [true, false]);
}

/// The list of 2,000 branches, each beside what `for-each-ref` says of it: the upstream, ahead and behind, and gone.
#[test]
fn a_long_list_of_branches_shows_what_git_shows() {
    let bench = Bench::new("tracking_long_list");
    let rules = [ALL, OUT, "+refs/tags/*:refs/tags/*", "refs/heads/odd:"];
    let [folder, _] = bench.pair(&[], &remote("two", &rules));
    let mut commits = vec![head_id(&folder)];
    for number in 0..12 {
        // (two lines of history from the same commit)
        if number == 6 {
            git_ok(&folder, &["switch", "-q", "--detach", &commits[2]]);
        }
        git_dated_ok(&folder, T0 + number, &["commit", "-q", "--allow-empty", "-m", &format!("{number}")]);
        commits.push(head_id(&folder));
    }
    let (mut refs, mut settings) = (String::new(), read(&folder, ".git/config"));
    for number in 0..2000_usize {
        refs += &format!("create refs/heads/b{number} {}\n", commits[number % commits.len()]);
        if number % 7 != 3 {
            refs += &format!("create refs/remotes/two/b{number} {}\n", commits[number / 3 % commits.len()]);
        }
        let (from, merge) = match number % 11 {
            0 => continue,
            1 => (".", format!("refs/heads/b{}", number - 1)),
            2 => (".", format!("b{}", number / 2)),
            3 => ("two", "refs/heads/side".to_string()),
            4 => ("two", "refs/heads/odd".to_string()),
            5 => ("gone", format!("refs/heads/b{number}")),
            6 => ("two", "refs/tags/v1".to_string()),
            _ => ("two", format!("refs/heads/b{number}")),
        };
        settings += &format!("[branch \"b{number}\"]\n\tremote = {from}\n\tmerge = {merge}\n");
    }
    refs += &format!("create refs/tags/v1 {}\n", commits[4]);
    std::fs::write(folder.join(".git/config"), settings).unwrap();
    std::fs::write(folder.join("refs.txt"), refs).unwrap();
    let mut command = common::command();
    let input = std::fs::File::open(folder.join("refs.txt")).unwrap();
    assert!(command.current_dir(&folder).args(["update-ref", "--stdin"]).stdin(input).status().unwrap().success());
    git_ok(&folder, &["pack-refs", "--all"]);

    let details = native().read_branch_details(&location(&folder), &Cancel::new()).unwrap();
    let format = "--format=%(refname:lstrip=2)|%(upstream:short)|%(upstream:track,nobracket)";
    let listed = git_ok(&folder, &["for-each-ref", format, "refs/heads"]);
    let (mut differences, mut kinds) = (Differences::default(), std::collections::BTreeMap::new());
    for line in listed.lines() {
        let (branch, git) = line.split_once('|').unwrap();
        let shown = match details.tracking.get(branch) {
            None => "|".to_string(),
            Some(tracking) => {
                let counts = match (tracking.ahead, tracking.behind) {
                    (Some(0), Some(0)) => String::new(),
                    (Some(ahead), Some(0)) => format!("ahead {ahead}"),
                    (Some(0), Some(behind)) => format!("behind {behind}"),
                    (Some(ahead), Some(behind)) => format!("ahead {ahead}, behind {behind}"),
                    _ => "gone".to_string(),
                };
                format!("{}|{counts}", tracking.upstream)
            }
        };
        if shown != git {
            differences.add(branch, format!("{shown}, in Git {git}"));
        }
        let kind: String = git.split('|').nth(1).unwrap().chars().filter(|c| !c.is_ascii_digit()).collect();
        *kinds.entry(if git == "|" { "none".to_string() } else { kind }).or_insert(0) += 1;
    }
    println!("EVIDENCE|{kinds:?}");
    assert!(listed.lines().count() >= 2000 && kinds.len() == 6 && kinds.values().all(|count| *count > 20), "{kinds:?}");
    differences.none();
}
