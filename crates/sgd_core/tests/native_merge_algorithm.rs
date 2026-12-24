//! Which diff a content merge is made with. Git's merge, cherry-pick and stash apply take the histogram diff, or the one
//! `diff.algorithm` names; libgit2 takes Myers' unless it is told. Near repeated lines the two differ: in how a conflict is
//! laid out, in whether there is one, and in the text of a merge both call clean.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::merge_compute::{Route, compute_by};
use std::path::Path;
use support::*;

const ALGORITHMS: [Option<&str>; 6] =
    [None, Some("histogram"), Some("myers"), Some("default"), Some("minimal"), Some("Patience")];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Merge,
    Pick,
    Stash,
}

/// A version where the file is not there.
const ABSENT: &str = "(absent)";

/// One file in its three versions: the base, ours, theirs.
type Versions = [String; 3];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn line(&mut self) -> String {
        const REPEATED: [&str; 8] = ["}", "", "    return x;", "if (a) {", "} else {", "foo();", "bar();", "int i;"];
        match self.below(10) {
            0..7 => format!("{}\n", REPEATED[self.below(REPEATED.len())]),
            _ => format!("line {}\n", self.below(90)),
        }
    }

    fn edited(&mut self, base: &[String]) -> Vec<String> {
        let mut lines = base.to_vec();
        for _ in 0..1 + self.below(3) {
            let at = self.below(lines.len() + 1);
            let end = (at + 1 + self.below(3)).min(lines.len());
            match self.below(3) {
                0 => {
                    let new: Vec<String> = (0..1 + self.below(3)).map(|_| self.line()).collect();
                    lines.splice(at..at, new);
                }
                1 => drop(lines.drain(at..end)),
                _ => {
                    let moved: Vec<String> = lines.drain(at..end).collect();
                    let to = self.below(lines.len() + 1);
                    lines.splice(to..to, moved);
                }
            }
        }
        lines
    }

    /// One file in twenty is long: the histogram diff gives up on lines that come more than 64 times. Some files have
    /// CRLF, some versions no line end at their end.
    fn versions(&mut self) -> Versions {
        let long = self.below(20) == 0;
        let base: Vec<String> =
            (0..if long { 200 + self.below(600) } else { 5 + self.below(11) }).map(|_| self.line()).collect();
        let (mut ours, mut theirs) = (self.edited(&base), self.edited(&base));
        for _ in 0..if long { 6 } else { 0 } {
            (ours, theirs) = (self.edited(&ours), self.edited(&theirs));
        }
        let crlf = self.below(12) == 0;
        [base, ours, theirs].map(|lines| {
            let text = if crlf { lines.concat().replace('\n', "\r\n") } else { lines.concat() };
            match self.below(12) {
                0 => text.trim_end_matches(['\r', '\n']).to_string(),
                _ => text,
            }
        })
    }
}

fn random_files() -> Vec<Versions> {
    let number = |name: &str, other: u64| std::env::var(name).ok().and_then(|text| text.parse().ok()).unwrap_or(other);
    let mut rng = Rng(number("SGD_ALGORITHM_SEED", 20_261_222) * 2 + 1);
    (0..number("SGD_ALGORITHM_FILES", 200)).map(|_| rng.versions()).collect()
}

fn write_all(d: &Path, files: &[Versions], version: usize) {
    for (n, texts) in files.iter().enumerate() {
        let name = format!("f{n:05}.txt");
        match texts[version].as_str() {
            ABSENT => drop(std::fs::remove_file(d.join(name))),
            text => write(d, &name, text),
        }
    }
}

fn commit(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "--allow-empty", "-m", message]);
}

/// `main` and `side` with the files' two versions, one merge base.
fn history(d: &Path, files: &[Versions]) {
    write_all(d, files, 0);
    commit(d, T0, "base");
    git_ok(d, &["switch", "-q", "-c", "side"]);
    write_all(d, files, 2);
    commit(d, T0 + 60, "side");
    git_ok(d, &["switch", "-q", "main"]);
    write_all(d, files, 1);
    commit(d, T0 + 120, "main");
}

/// The action on both copies; the names of what differs. `None`: the engine refused by name.
fn differing_in(pair: &Pair, action: Action, count: usize) -> Option<Vec<String>> {
    let time = T0 + 600;
    let args: &[&str] = match action {
        Action::Merge => &["merge", "--no-edit", "refs/heads/side"],
        Action::Pick => &["cherry-pick", "side"],
        Action::Stash => &["stash", "apply"],
    };
    let by_git = git_dated_try(&pair.git, time, args);
    let git = native_dated(time);
    let at = git.open(&pair.native).unwrap();
    let cancel = sgd_core::Cancel::new();
    let result = match action {
        Action::Merge => {
            sgd_core::native_write::merge_branch(&git, &at, "main", &head_id(&pair.native), "side", None, &cancel)
                .map(|_| true)
        }
        Action::Pick => {
            let side = git_ok(&pair.native, &["rev-parse", "side"]).trim().to_string();
            git.cherry_pick(&at, &[side], &sgd_core::CherryPickOptions::default(), None, &cancel)
                .map(|picked| picked.completed())
        }
        Action::Stash => {
            let stash = git.stashes(&at).unwrap().remove(0);
            git.apply_stash(&at, &stash, false, &cancel).map(|_| true)
        }
    };
    if let Err(error) = &result
        && sgd_core::unsupported(error).is_some()
    {
        println!("{action:?} refused: {error:#}");
        return None;
    }
    let mut out = Vec::new();
    if by_git.ok() != result.as_ref().is_ok_and(|completed| *completed) {
        out.push(format!("the outcome: Git {}, the engine {result:?}", by_git.text()));
    }
    let mut compare = |name: &str, git: String, ours: String| {
        if git != ours {
            out.push(format!("{name}:\n--- Git\n{git}--- the engine\n{ours}"));
        }
    };
    for n in 0..count {
        let name = format!("f{n:05}.txt");
        compare(&name, read(&pair.git, &name), read(&pair.native, &name));
    }
    for args in [&["ls-files", "-s"][..], &["status", "--porcelain"][..]] {
        compare(args[0], git_ok(&pair.git, args), git_ok(&pair.native, args));
    }
    Some(out)
}

fn differing(action: Action, algorithm: Option<&str>, files: &[Versions]) -> Option<Vec<String>> {
    let settings: Vec<(&str, &str)> = algorithm.map(|name| ("diff.algorithm", name)).into_iter().collect();
    differing_with(action, &settings, files)
}

fn differing_with(action: Action, settings: &[(&str, &str)], files: &[Versions]) -> Option<Vec<String>> {
    let sb = Sandbox::new("merge_algorithm");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        if action == Action::Stash {
            write_all(d, files, 0);
            commit(d, T0, "base");
            write_all(d, files, 2);
            git_dated_ok(d, T0 + 60, &["stash", "push", "-q"]);
            write_all(d, files, 1);
            commit(d, T0 + 120, "main");
        } else {
            history(d, files);
        }
        for (key, value) in settings {
            git_ok(d, &["config", key, value]);
        }
    });
    differing_in(&pair, action, files.len())
}

fn lines(text: &[&str]) -> String {
    text.iter().map(|line| format!("{line}\n")).collect()
}

/// A file both algorithms merge without a conflict; Myers' leaves one `}` fewer than Git's histogram does.
fn clean_and_different() -> Versions {
    let head = ["}", "} else {", "u12", "u25", "foo();", "u25", "int i;"];
    [
        lines(&[&head[..], &["u29", "", "}", "}", "}"]].concat()),
        lines(&[&head[..], &["u29", "", "}", "}"]].concat()),
        lines(&[&head[..], &["n25", "", "}", "u29", "", "}", "}"]].concat()),
    ]
}

#[test]
fn a_clean_merge_has_gits_text_where_the_algorithms_differ() {
    let file = [clean_and_different()];
    let mut wrong = Vec::new();
    for action in [Action::Merge, Action::Pick, Action::Stash] {
        for algorithm in ALGORITHMS {
            let differs = differing(action, algorithm, &file).expect("the engine does this merge");
            wrong.extend(differs.into_iter().map(|what| format!("{action:?}, {algorithm:?}: {what}")));
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// Two merge bases: they are merged into one first, by the same algorithm. One side holds what Myers' makes of that, the
/// other what the histogram makes, so the base decides which of the two texts is the change.
#[test]
fn a_criss_cross_merge_merges_its_bases_with_the_same_algorithm() {
    let file = [clean_and_different()];
    let head = ["}", "} else {", "u12", "u25", "foo();", "u25", "int i;", "n25", "", "}", "u29", ""];
    let by_myers = lines(&[&head[..], &["}"]].concat());
    let by_histogram = lines(&[&head[..], &["}", "}"]].concat());
    let mut wrong = Vec::new();
    for (main_holds, side_holds) in [(&by_myers, &by_histogram), (&by_histogram, &by_myers)] {
        for algorithm in ALGORITHMS {
            let sb = Sandbox::new("merge_algorithm_cross");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                history(d, &file);
                let tips = ["main", "side"].map(|name| git_ok(d, &["rev-parse", name]).trim().to_string());
                for (name, other, holds, time) in
                    [("main", &tips[1], main_holds, T0 + 180), ("side", &tips[0], side_holds, T0 + 240)]
                {
                    git_ok(d, &["switch", "-q", name]);
                    git_dated_ok(d, time, &["merge", "-q", "--no-commit", "-s", "ours", other]);
                    write(d, "f00000.txt", holds);
                    commit(d, time, &format!("{name} merges the other"));
                }
                git_ok(d, &["switch", "-q", "main"]);
                assert_eq!(git_ok(d, &["merge-base", "--all", "main", "side"]).lines().count(), 2, "fixture");
                if let Some(algorithm) = algorithm {
                    git_ok(d, &["config", "diff.algorithm", algorithm]);
                }
            });
            let differs = differing_in(&pair, Action::Merge, 1).expect("the engine does this merge");
            wrong.extend(differs.into_iter().map(|what| format!("{algorithm:?}: {what}")));
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// Many files of repeated lines in one merge: each has Git's text, the conflicts and their layout included.
/// `SGD_ALGORITHM_FILES` (200) and `SGD_ALGORITHM_SEED` choose them.
#[test]
fn files_of_repeated_lines_merge_as_git_merges_them() {
    let files = random_files();
    let mut wrong = Vec::new();
    for (action, algorithms) in [(Action::Merge, &ALGORITHMS[..]), (Action::Pick, &[None, Some("myers")][..])] {
        for &algorithm in algorithms {
            let differs = differing(action, algorithm, &files).expect("the engine does this merge");
            println!("{action:?}, {algorithm:?}: {} of {} differ", differs.len(), files.len() + 2);
            wrong.extend(differs.into_iter().take(2).map(|what| format!("{action:?}, {algorithm:?}: {what}")));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.iter().take(4).cloned().collect::<Vec<_>>().join("\n"));
}

/// Both ways the engine computes a merge (from the changed folders, and by libgit2 from the whole trees) against
/// `git merge-tree`, on the same files: the entries, the conflicts and the merged blobs.
#[test]
fn both_routes_merge_repeated_lines_as_git_does() {
    let files = random_files();
    let sb = Sandbox::new("merge_algorithm_routes");
    let d = Pair::empty(&sb).native;
    history(&d, &files);
    let repo = git2::Repository::open(&d).unwrap();
    let [ours, theirs] = ["main", "side"].map(|name| repo.revparse_single(name).unwrap().id());
    let told = git_try(&d, &["merge-tree", "--write-tree", "--no-messages", "main", "side"]);
    let mut told = told.stdout.lines();
    let tree = told.next().unwrap().to_string();
    let conflicted: Vec<String> = told.filter(|line| !line.is_empty()).map(str::to_string).collect();
    let merged: Vec<String> = git_ok(&d, &["ls-tree", "-r", &tree]).lines().map(str::to_string).collect();
    let in_conflict = |line: &str| conflicted.iter().any(|c| c.split('\t').nth(1) == line.split('\t').nth(1));
    let mut git: Vec<String> = merged.into_iter().filter(|line| !in_conflict(line)).collect();
    git.extend(conflicted.iter().cloned());
    git.sort();
    for route in [Route::Changed, Route::Whole] {
        let computed = compute_by(&repo, None, ours, theirs, route).unwrap().expect("not refused");
        assert_eq!(computed.from_changes, route == Route::Changed, "the route asked for");
        let mut entries: Vec<String> = computed
            .entries
            .iter()
            .map(|e| match (e.stage, String::from_utf8_lossy(&e.path)) {
                (0, path) => format!("{:06o} blob {}\t{path}", e.mode, e.id),
                (stage, path) => format!("{:06o} {} {stage}\t{path}", e.mode, e.id),
            })
            .collect();
        entries.sort();
        let differ = git.iter().filter(|line| !entries.contains(line)).count();
        assert_eq!(entries, git, "{route:?}: {differ} of Git's entries are not there");
    }
}

/// A name that is no algorithm: Git stops, the engine declines by name, and changes nothing.
#[test]
fn an_algorithm_git_does_not_know_is_declined_by_name() {
    let file = [[lines(&["a", "b", "c"]), lines(&["A", "b", "c"]), lines(&["a", "b", "C"])]];
    for action in [Action::Merge, Action::Pick, Action::Stash] {
        assert!(differing(action, Some("nonsense"), &file).is_none(), "{action:?}");
    }
}

/// The labels of a conflict stay when a side, or the base, is an empty file or was not there (libgit2 left them out).
#[test]
fn a_conflict_with_an_empty_file_keeps_its_labels() {
    let of = |texts: [&str; 3]| texts.map(str::to_string);
    let files = [
        of(["a\n", "", "b\n"]),
        of(["a\n", "b\n", ""]),
        of(["", "a\n", "b\n"]),
        of([ABSENT, "a\n", "b\n"]),
        of([ABSENT, "", "b\n"]),
        of([ABSENT, "a\n", ""]),
    ];
    let mut wrong = Vec::new();
    for action in [Action::Merge, Action::Pick] {
        for style in ["merge", "diff3", "zdiff3"] {
            let differs = differing_with(action, &[("merge.conflictStyle", style)], &files).expect("done here");
            wrong.extend(differs.into_iter().map(|what| format!("{action:?}, {style}: {what}")));
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
