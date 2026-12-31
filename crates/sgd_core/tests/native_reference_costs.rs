//! What a clone, a fetch of one commit and a push of one commit cost beside many branches or many annotated tags, next to
//! Git: from a folder (`file://`) and over the fixtures' http server. A measurement, not a check: `#[ignore]`, run
//! through the build slot with `SGD_MEASURE=1 SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` and `--ignored --nocapture`.
//!
//! `SGD_COST_BITMAP=0`: the server's pack has no bitmap. `SGD_COST_CLONE_ONLY=1`: no fetch and no push. `SGD_COST_REFS`
//! (1,000 branches, 20,000 tags) references; `SGD_COST_ROUNDS` (11) rounds, in which every variant runs once, in a
//! rotated order. Each result is an `EVIDENCE|` line with the median and the quartiles in milliseconds. The parts of our
//! clone and fetch are the times between the first words of each phase of the progress. At the end both sides have the
//! same references.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, init, oracle_command, run_git, serial, timed_command};
use sgd_core::{Cancel, Git, Progress};
use std::cell::RefCell;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::Instant;

fn number(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|text| text.parse().ok()).unwrap_or(default)
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg").unwrap_or_else(|_| "unknown".into()).trim().to_string()
}

fn timed(what: impl FnOnce()) -> f64 {
    let start = Instant::now();
    what();
    start.elapsed().as_secs_f64() * 1000.0
}

/// The value at `part` (0 to 1) of the sorted times.
fn at(times: &[f64], part: f64) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[((sorted.len() - 1) as f64 * part).round() as usize]
}

/// A name, and what runs once and says how long it took.
type Variant<'a> = (&'a str, Box<dyn FnMut() -> f64 + 'a>);

/// Runs each variant once a round, a different one first each time, and says what they took. `prepare` runs before each
/// round and is not counted.
fn turns(what: &str, rounds: usize, prepare: &mut dyn FnMut(), variants: &mut [Variant<'_>]) {
    println!("EVIDENCE|{what}: load before {}", load());
    let mut times = vec![Vec::new(); variants.len()];
    for round in 0..=rounds {
        prepare();
        for step in 0..variants.len() {
            let which = (round + step) % variants.len();
            let took = variants[which].1();
            // (the first round fills the caches)
            if round > 0 {
                times[which].push(took);
            }
        }
    }
    println!("EVIDENCE|{what}: load after {}", load());
    let git = at(&times[0], 0.5);
    for ((name, _), times) in variants.iter().zip(&times) {
        let (low, middle, high) = (at(times, 0.25), at(times, 0.5), at(times, 0.75));
        println!("EVIDENCE|{what}: {name}: {middle:.1} ms ({low:.1} to {high:.1}), {:.2} of Git", middle / git);
    }
}

fn git(folder: &Path, arguments: &[&str]) {
    let output = timed_command(folder).args(arguments).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

/// The time from the first word of each phase to the first word of the next, one row for each run.
#[derive(Default)]
struct Parts(RefCell<Vec<Vec<(String, f64)>>>);

impl Parts {
    /// Runs `what`, which gives its progress to the function it gets, and says how long it took.
    fn of(&self, what: impl FnOnce(&dyn Fn(Progress))) -> f64 {
        let begun = Instant::now();
        let seen = RefCell::new(vec![("begin".to_string(), 0.0)]);
        let note = |progress: Progress| {
            let name = if progress.is_remote { format!("server: {}", progress.phase) } else { progress.phase };
            let mut seen = seen.borrow_mut();
            if !name.is_empty() && seen.iter().all(|(known, _)| *known != name) {
                seen.push((name, begun.elapsed().as_secs_f64() * 1000.0));
            }
        };
        what(&note);
        let all = begun.elapsed().as_secs_f64() * 1000.0;
        let seen = seen.into_inner();
        let ends = seen.iter().skip(1).map(|(_, at)| *at).chain([all]);
        self.0.borrow_mut().push(seen.iter().zip(ends).map(|((name, from), to)| (name.clone(), to - from)).collect());
        all
    }

    fn print(&self, what: &str) {
        let rows = self.0.borrow();
        let rows = &rows[1.min(rows.len() - 1)..];
        for (name, _) in &rows[0] {
            let times: Vec<f64> = rows
                .iter()
                .filter_map(|row| row.iter().find(|(known, _)| known == name))
                .map(|(_, took)| *took)
                .collect();
            println!("EVIDENCE|{what}: part \"{name}\": {:.1} ms", at(&times, 0.5));
        }
    }
}

/// Fills the server's repository. `annotated`: a history of 500 commits with `references` tag objects spread over it;
/// else 10,700 commits (32,000 objects) with as many branches. All is packed.
fn fill(bare: &Path, references: usize, annotated: bool) {
    let mut import =
        oracle_command(bare).args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().expect("fast-import");
    let commits = if annotated { 500 } else { 10_700 };
    let mut input = Vec::new();
    for commit in 1..=commits {
        write!(
            input,
            "commit refs/heads/main\nmark :{commit}\ncommitter T <t@example.com> {} +0000\ndata 2\nm\nM 100644 inline f{}\n\
             data 6\n{commit:06}\n",
            1_700_000_000 + commit,
            commit % 50
        )
        .unwrap();
    }
    for number in 0..references {
        let on = number * 7 % commits + 1;
        if annotated {
            write!(
                input,
                "tag v{number:06}\nfrom :{on}\ntagger T <t@example.com> 1700000000 +0000\ndata 7\n{number:06}\n\n"
            )
            .unwrap();
        } else {
            write!(input, "reset refs/heads/topic/{number:06}\nfrom :{on}\n\n").unwrap();
        }
    }
    import.stdin.take().unwrap().write_all(&input).unwrap();
    assert!(import.wait().unwrap().success());
    run_git(bare, &["pack-refs", "--all"]);
    // (a bare repository gets a bitmap with it, which spares Git the walk; one with files gets none)
    let bitmaps = format!("repack.writeBitmaps={}", number("SGD_COST_BITMAP", 1) == 1);
    run_git(bare, &["-c", &bitmaps, "repack", "-adq"]);
}

fn costs(name: &str, references: usize, annotated: bool) {
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let _serial = serial();
    let rounds = number("SGD_COST_ROUNDS", 11);
    let scratch = Scratch::new(&format!("reference_costs_{name}"));
    let server = &init().servers.http;
    let bare = server.bare(name);
    fill(&bare, references, annotated);
    let slashes = bare.to_str().unwrap().replace('\\', "/");
    let folder = format!("file:///{}", slashes.trim_start_matches('/'));
    let http = format!("http://127.0.0.1:{}/{name}.git", server.port);
    let engine = Git::native(engine_variables());
    let listed = |folder: &Path| run_git(folder, &["for-each-ref", "--format=%(refname) %(objectname) %(*objectname)"]);
    for (way, address) in [("path", &slashes), ("folder", &folder), ("http", &http)] {
        let what = format!("clone, {references} {name}, {way}");
        let (git_clone, engine_clone) = (scratch.path("git_clone"), scratch.path("engine_clone"));
        let parts = Parts::default();
        turns(
            &what,
            rounds,
            &mut || {
                for folder in [&git_clone, &engine_clone] {
                    let _ = std::fs::remove_dir_all(folder);
                }
            },
            &mut [
                (
                    "Git",
                    Box::new(|| {
                        timed(|| git(&scratch.dir, &["clone", "--quiet", address, git_clone.to_str().unwrap()]))
                    }),
                ),
                (
                    "the engine",
                    Box::new(|| {
                        parts.of(|note| {
                            engine
                                .clone_repository_noticing(address, &engine_clone, Some(note), &Cancel::new(), None)
                                .map(|_| ())
                                .unwrap()
                        })
                    }),
                ),
            ],
        );
        parts.print(&what);
        assert!(listed(&git_clone) == listed(&engine_clone), "both have the same references");
        // (of a path without `file://` Git's clone links the packs; all else is as with it)
        if way == "path" || number("SGD_COST_CLONE_ONLY", 0) == 1 {
            continue;
        }

        for (folder, own) in [(&git_clone, "theirs"), (&engine_clone, "ours")] {
            run_git(folder, &["switch", "--quiet", "-c", own]);
        }
        let location = engine.open(&engine_clone).unwrap();
        let what = format!("fetch of one new commit, {references} {name}, {way}");
        let parts = Parts::default();
        turns(
            &what,
            rounds,
            &mut || {
                let next = run_git(&bare, &["commit-tree", "-p", "main", "-m", "next", "main^{tree}"]);
                run_git(&bare, &["update-ref", "refs/heads/main", next.trim()]);
            },
            &mut [
                (
                    "Git",
                    Box::new(|| {
                        timed(|| git(&git_clone, &["-c", "maintenance.auto=false", "fetch", "--quiet", "origin"]))
                    }),
                ),
                (
                    "the engine",
                    Box::new(|| {
                        parts
                            .of(|note| engine.fetch_with_progress(&location, Some(note), &Cancel::new(), None).unwrap())
                    }),
                ),
            ],
        );
        parts.print(&what);
        assert_eq!(
            run_git(&git_clone, &["rev-parse", "origin/main"]),
            run_git(&engine_clone, &["rev-parse", "origin/main"])
        );

        let commit = |folder: &Path| {
            run_git(folder, &["commit", "--quiet", "--allow-empty", "-m", "one more"]);
        };
        turns(
            &format!("push of one commit, {references} {name}, {way}"),
            rounds,
            &mut || {},
            &mut [
                (
                    "Git",
                    Box::new(|| {
                        commit(&git_clone);
                        timed(|| git(&git_clone, &["push", "--quiet", "origin", "theirs"]))
                    }),
                ),
                (
                    "the engine",
                    Box::new(|| {
                        commit(&engine_clone);
                        timed(|| engine.push(&location, "ours", Some("origin"), None).unwrap())
                    }),
                ),
            ],
        );
        for (folder, own) in [(&git_clone, "theirs"), (&engine_clone, "ours")] {
            assert_eq!(run_git(folder, &["rev-parse", own]), run_git(&bare, &["rev-parse", own]), "{own} arrived");
            run_git(&bare, &["update-ref", "-d", &format!("refs/heads/{own}")]);
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn beside_many_branches() {
    costs("branches", number("SGD_COST_REFS", 1_000), false);
}

#[test]
#[ignore = "a measurement"]
fn beside_many_annotated_tags() {
    costs("tags", number("SGD_COST_REFS", 20_000), true);
}
