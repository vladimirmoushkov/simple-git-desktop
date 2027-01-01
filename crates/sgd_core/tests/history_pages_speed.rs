//! How long the pages of History take in a repository of 10,000 commits, 200 commits to a page as in the app, and the lists
//! of commits that are not on both sides of the upstream. Nothing is written.
//!
//! - history-page: `git log --skip=<n> --max-count=201` against `Git::history_page`, the first page and the 40th;
//! - history-search: `git log -i --grep=<word> --max-count=201` against `Git::history_search_page`: a word that one commit in
//!   a hundred has, and one that none has, for which every message is read. (The app's search also finds a word with one
//!   typing mistake; Git's does not.)
//! - history-search with `reads=<n>`: a search that ends just behind the place where the engine opens the packs, so that it has
//!   paid for that and gets little for it;
//! - both with `stored=loose`: the last page and the searches where every object is a file of its own, as in a repository that
//!   was never cleaned up;
//! - both with `stored=differences` (a test of its own, for a look, not for a release): one commit in ten is stored as a
//!   difference from another one, as `git gc` leaves it where messages resemble each other;
//! - unpushed: `git rev-list --max-count=2001 @{upstream}..HEAD` against `Git::list_unpushed_commits`;
//! - outgoing, incoming: `git log` of the same range and of the other direction against `Git::list_outgoing_commits` and
//!   `Git::list_incoming_commits`. The window shows six and says how many there are, so Git lists all of them.
//!
//! Timed: the one Git process against the one engine call. Not timed: building the repository and comparing the commits. See
//! `cells_speed/mod.rs` for the pairs and the variables. `SGD_SPEED_FILES` is the number of commits here.
//!
//! Run with `cargo test --test history_pages_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed history-page|...` and those of the other reads.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "cells_speed/reading.rs"]
mod reading;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use reading::*;
use sgd_core::{Commit, Git, RepositoryLocation, SYNC_COMMIT_LIMIT, UNPUSHED_COMMIT_LIMIT};
use std::io::Write;
use std::path::Path;
use support::*;

const PAGE: usize = 200;
const FORMAT: &str = "--format=%H%x00%P%x00%an%x00%aI%x00%s";

#[derive(Clone, Copy, PartialEq)]
enum Stored {
    /// All in one pack, no commit as a difference.
    Packed,
    /// Every object is a file of its own.
    Loose,
    /// Every tenth message has a long text that the others of these have, too, and Git has packed all anew.
    Differences,
    /// As `git gc` leaves it: one pack, a commit-graph.
    TidiedUp,
}

/// `commits` commits on `main`, each of one file and with a message of three lines; every hundredth names `needle`. The
/// remote-tracking branch of `main` leaves it before the last `ahead` commits and has `behind` of its own.
fn build(dir: &Path, commits: usize, ahead: usize, behind: usize, stored: Stored) {
    const FILES: usize = 100;
    empty_repository(dir);
    if stored == Stored::Loose {
        git_ok(dir, &["config", "fastimport.unpackLimit", "1000000"]);
    }
    fast_import_stream(dir, |stream| {
        let first: String = (0..FILES).map(|file| inline(&path_of(file), &text_of(file, 0))).collect();
        record(stream, T0, &first);
        let one = |stream: &mut dyn Write, branch: &str, from: &str, n: usize| {
            let word = if n.is_multiple_of(100) { " needle" } else { "" };
            let mut message = format!("Change number {n}{word}\n\nIt changes file {} of this repository.\n", n % FILES);
            if stored == Stored::Differences && n % 10 == 5 {
                let part = |part| format!("- part {part} of the same long text that many commits of a project have\n");
                message.extend((0..12).map(part));
            }
            write!(
                stream,
                "commit {branch}\ncommitter Fixture Committer <committer@example.com> {} +0000\ndata {}\n{message}\n{from}{}\n",
                T0 + n as i64,
                message.len(),
                inline(&path_of(n % FILES), &text_of(n % FILES, n))
            )
            .expect("write to fast-import");
        };
        for n in 1..commits - ahead {
            one(stream, "refs/heads/main", "", n);
        }
        for n in 0..behind {
            let from = if n == 0 { "from refs/heads/main\n" } else { "" };
            one(stream, "refs/remotes/origin/main", from, commits + n);
        }
        if behind == 0 {
            write!(stream, "reset refs/remotes/origin/main\nfrom refs/heads/main\n\n").expect("write to fast-import");
        }
        for n in commits - ahead..commits {
            one(stream, "refs/heads/main", "", n);
        }
    });
    let has_pack = std::fs::read_dir(dir.join(".git/objects/pack")).is_ok_and(|mut files| files.next().is_some());
    assert_eq!(has_pack, stored != Stored::Loose);
    if stored == Stored::Differences {
        git_ok(dir, &["repack", "-adfq", "--window=10", "--depth=50"]);
    }
    if stored == Stored::TidiedUp {
        tidied_up(dir, &format!("history commits={commits} ahead={ahead} behind={behind}"));
    }
    git_ok(dir, &["checkout", "-q", "-f", "main"]);
    settle(dir);
    for (name, value) in [
        ("remote.origin.url", "https://example.invalid/repo.git"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/main"),
    ] {
        git_ok(dir, &["config", name, value]);
    }
}

/// The commits of `git log -z` with [`FORMAT`], one more than `most` left out.
fn printed_commits(printed: &str, most: usize) -> String {
    let fields: Vec<&str> = printed.trim_end_matches('\0').split('\0').collect();
    fields.chunks(5).take(most).map(|commit| format!("{} {} {}\n", commit[0], commit[1], commit[4])).collect()
}

fn told_commits(commits: &[Commit]) -> String {
    commits.iter().map(|commit| format!("{} {} {}\n", commit.id, commit.parents.join(" "), commit.subject)).collect()
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn reading_pages_of_the_history_against_git() {
    let mut ratios = Vec::new();
    let (commits, _) = sizes(&[(10_000, 10_000)])[0];
    for stored in [Stored::Packed, Stored::TidiedUp, Stored::Loose] {
        reading_pages(commits, stored, &mut ratios);
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn reading_pages_where_some_commits_are_differences_against_git() {
    let mut ratios = Vec::new();
    let (commits, _) = sizes(&[(10_000, 10_000)])[0];
    reading_pages(commits, Stored::Differences, &mut ratios);
    verdict(&ratios);
}

fn reading_pages(commits: usize, how: Stored, ratios: &mut Vec<f64>) {
    let stored = match how {
        Stored::Packed => "",
        Stored::Loose => " stored=loose",
        Stored::Differences => " stored=differences",
        Stored::TidiedUp => " stored=gc",
    };
    let sandbox = Sandbox::new("cell_pages");
    let repo = sandbox.path("repo");
    build(&repo, commits, 1, 0, how);
    let tip = head_id(&repo);
    let rows = |printed: &str| printed_commits(printed, PAGE);
    for page in [0, (commits / PAGE).clamp(1, 40) - 1]
        .into_iter()
        .skip(usize::from(!matches!(how, Stored::Packed | Stored::TidiedUp)))
    {
        let skip = format!("--skip={}", page * PAGE);
        let args = ["log", "-z", FORMAT, "--max-count=201", &skip, &tip];
        let read = |git: &Git, at: &RepositoryLocation| -> Text {
            let found = git.history_page(at, &tip, page, PAGE).expect("the page");
            Box::new(move || told_commits(&found.items))
        };
        let detail = format!("commits={commits}{stored} page={}", page + 1);
        ratios.push(measure("history-page", &detail, &mut Reading::new(&repo, &args, &rows, &read)));
    }
    for (what, word) in [("some", "needle"), ("none", "nowhere")] {
        let grep = format!("--grep={word}");
        // (an answer of nothing gets one line on both sides)
        let rows = |printed: &str| format!("found\n{}", if printed.is_empty() { String::new() } else { rows(printed) });
        let args = ["log", "-z", FORMAT, "--max-count=201", "-i", &grep, &tip];
        let read = |git: &Git, at: &RepositoryLocation| -> Text {
            let found = git.history_search_page(at, &tip, word, 0, PAGE).expect("the search");
            Box::new(move || format!("found\n{}", told_commits(&found.items)))
        };
        let detail = format!("commits={commits}{stored} hits={what}");
        ratios.push(measure("history-search", &detail, &mut Reading::new(&repo, &args, &rows, &read)));
    }
    if how == Stored::Loose {
        return;
    }
    // (the border of `reading_on::worth_it`. Every hundredth commit has the word: a page that is full just behind the border)
    let counted = git_ok(&repo, &["count-objects", "-v"]);
    let objects = counted.lines().find_map(|line| line.strip_prefix("in-pack: ")).expect("packed").trim().to_string();
    let border = 2_000 + objects.parse::<usize>().expect("a number") / 50;
    let hits = border / 100;
    let reads = (hits + 1) * 100;
    if reads > commits {
        return;
    }
    let most = format!("--max-count={}", hits + 1);
    let args = ["log", "-z", FORMAT, &most, "-i", "--grep=needle", &tip];
    let rows = |printed: &str| printed_commits(printed, hits);
    let read = |git: &Git, at: &RepositoryLocation| -> Text {
        let before = sgd_core::pack_commits_read_for_tests();
        let found = git.history_search_page(at, &tip, "needle", 0, hits).expect("the search");
        let after = sgd_core::pack_commits_read_for_tests();
        Box::new(move || {
            println!("PACKS commits read out of packs by the engine: {}", after - before);
            told_commits(&found.items)
        })
    };
    let detail = format!("commits={commits}{stored} hits=some reads={reads}");
    ratios.push(measure("history-search", &detail, &mut Reading::new(&repo, &args, &rows, &read)));
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn listing_what_is_not_on_both_sides_against_git() {
    let mut ratios = Vec::new();
    let (commits, _) = sizes(&[(10_000, 10_000)])[0];
    for (apart, how) in
        [(10, Stored::Packed), (10, Stored::TidiedUp), (1_000, Stored::Packed), (1_000, Stored::TidiedUp)]
    {
        let apart = apart.min(commits / 2);
        let sandbox = Sandbox::new("cell_apart");
        let repo = sandbox.path("repo");
        build(&repo, commits, apart, apart, how);
        let stored = if how == Stored::TidiedUp { " stored=gc" } else { "" };
        let detail = format!("commits={commits}{stored} ahead={apart} behind={apart}");

        let args = ["rev-list", "--max-count=2001", "@{upstream}..HEAD"];
        let ids = |printed: &str| printed.to_string();
        let read = |git: &Git, at: &RepositoryLocation| -> Text {
            let found = git.list_unpushed_commits(at, UNPUSHED_COMMIT_LIMIT).expect("the commits");
            Box::new(move || found.ids.iter().map(|id| format!("{id}\n")).collect())
        };
        ratios.push(measure("unpushed", &detail, &mut Reading::new(&repo, &args, &ids, &read)));

        let rows = |printed: &str| printed_commits(printed, SYNC_COMMIT_LIMIT);
        for (name, range) in [("outgoing", "@{upstream}..HEAD"), ("incoming", "HEAD..@{upstream}")] {
            let args = ["log", "-z", FORMAT, range];
            let read = |git: &Git, at: &RepositoryLocation| -> Text {
                let found = match name {
                    "outgoing" => git.list_outgoing_commits(at, SYNC_COMMIT_LIMIT),
                    _ => git.list_incoming_commits(at, SYNC_COMMIT_LIMIT),
                }
                .expect("the commits");
                assert_eq!(found.count, apart);
                Box::new(move || told_commits(&found.commits))
            };
            ratios.push(measure(name, &detail, &mut Reading::new(&repo, &args, &rows, &read)));
        }
    }
    verdict(&ratios);
}
