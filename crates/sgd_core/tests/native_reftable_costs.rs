//! What reading a repository with a reftable costs, beside the same repository with files and beside Git: opening, the
//! status, the branch list and the first page of the history, with 1 branch and with 20,000. A measurement, never run by the
//! functional commands:
//!
//! `cargo test -p sgd_core --profile dev-opt --test native_reftable_costs -- --ignored --nocapture`
//!
//! Each round runs every reader once, in an order that turns, `SGD_ROUNDS` (31) times; the medians are printed. Ours
//! is a new `Git` value for each read, in this process; Git's is one program, its start included.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{Sandbox, run, run_input};
use formats::Kind;
use std::path::Path;
use std::time::{Duration, Instant};

fn median(times: &mut [Duration]) -> f64 {
    times.sort();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

fn by_git(repo: &Path, args: &[&str]) -> usize {
    let output = common::command().current_dir(repo).env("GIT_OPTIONAL_LOCKS", "0").args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}");
    output.stdout.iter().filter(|byte| **byte == b'\n').count()
}

/// The Git command and our call for one read; both return how many lines or rows they gave.
type Read = (&'static str, &'static [&'static str], fn(&Path) -> usize);

const READS: [Read; 4] = [
    ("open", &["rev-parse", "--show-toplevel", "--absolute-git-dir", "--git-common-dir"], |repo| {
        common::native([]).open(repo).map(|_| 3).unwrap()
    }),
    ("status", &["status", "--porcelain=v2", "--branch", "--untracked-files=all"], |repo| {
        let git = common::native([]);
        git.status(&git.open(repo).unwrap()).unwrap().changes.len() + 2
    }),
    ("branches", &["for-each-ref", "--sort=refname", "--format=%(refname)%00%(worktreepath)", "refs/heads/"], |repo| {
        let git = common::native([]);
        git.read_inventory(&git.open(repo).unwrap(), None).unwrap().branches.len()
    }),
    ("history", &["log", "-100", "--decorate=no", "--format=%H%x00%P%x00%an%x00%at%x00%s", "main"], |repo| {
        let git = common::native([]);
        git.history_page(&git.open(repo).unwrap(), "main", 0, 100).unwrap().items.len()
    }),
];

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn reads_with_one_and_with_many_references() {
    let rounds: usize = std::env::var("SGD_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(31);
    let sandbox = Sandbox::new("reftable_costs");
    for count in [1, 20_000] {
        let repositories = [Kind::FilesSha1, Kind::ReftableSha1].map(|kind| {
            let repo = sandbox.path(&[&format!("{kind:?}_{count}")]);
            formats::init(kind, &repo, &[]);
            let mut stream = String::new();
            for n in 1..=300 {
                let time = 1_600_000_000 + n;
                stream.push_str(&format!("commit refs/heads/main\ncommitter A <a@example.com> {time} +0000\n"));
                stream.push_str(&format!("data 2\nc\nM 100644 inline f{}.txt\ndata 5\n{n:05}\n", n % 50));
            }
            run_input(&repo, &stream, &["fast-import", "--quiet"]);
            run(&repo, &["reset", "--quiet", "--hard", "main"]);
            let tip = run(&repo, &["rev-parse", "main"]);
            let made: String = (1..count).map(|n| format!("create refs/heads/topic/{n:05} {}\n", tip.trim())).collect();
            run_input(&repo, &made, &["update-ref", "--stdin"]);
            run(&repo, &["pack-refs", "--all"]);
            (kind, repo)
        });
        for (what, args, ours) in READS {
            let mut times = [const { Vec::new() }; 4];
            for round in 0..rounds {
                for turn in 0..4 {
                    let which = (round + turn) % 4;
                    let repo = &repositories[which / 2].1;
                    let start = Instant::now();
                    let rows = if which % 2 == 0 { by_git(repo, args) } else { ours(repo) };
                    times[which].push(start.elapsed());
                    let expected = [3, 2, count, 100][READS.iter().position(|read| read.0 == what).unwrap()];
                    assert_eq!(rows, expected, "{what}, {which}");
                }
            }
            let [a, b, c, d] = [0, 1, 2, 3].map(|which| median(&mut times[which]));
            println!(
                "EVIDENCE|reftable {what}, {count} branches, {rounds} rounds, ms: files Git {a:.2} ours {b:.2}, \
                 reftable Git {c:.2} ours {d:.2}"
            );
        }
    }
}
