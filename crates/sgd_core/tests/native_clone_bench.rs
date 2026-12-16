//! Clone speed over the local HTTP server: the engine's clone (an empty repository and the engine's fetch), the same clone
//! through libgit2's own clone (what the engine did before), and `git clone`, interleaved, at two sizes. Not a test of
//! behaviour: `#[ignore]`, run by hand with `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1 cargo test --test native_clone_bench --
//! --ignored --nocapture`. The "old" rounds read SGD_BENCH_OLD_CLONE, which only a build with a temporary switch in
//! `native_clone` (libgit2's `clone_to_stage` instead of `clone_by_fetch`) reads: in a normal build they measure the same
//! clone as "new".
#![cfg(windows)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, init, oracle_command, run_git, serial};
use sgd_core::{Cancel, Git};
use std::io::Write;
use std::process::Stdio;
use std::time::Instant;

fn build(bare: &std::path::Path, files: usize) {
    let mut child =
        oracle_command(bare).args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().expect("start fast-import");
    let mut input = Vec::new();
    let message = "many files";
    write!(
        input,
        "commit refs/heads/main\ncommitter T <t@example.com> 1700000000 +0000\ndata {}\n{message}\n",
        message.len()
    )
    .unwrap();
    for number in 0..files {
        let body = format!("file number {number}\n{}\n", "x".repeat(60 + number % 90));
        write!(
            input,
            "M 100644 inline d{:03}/s{:02}/f{number}.txt\ndata {}\n{body}\n",
            number % 100,
            number % 7,
            body.len()
        )
        .unwrap();
    }
    child.stdin.take().unwrap().write_all(&input).unwrap();
    assert!(child.wait().unwrap().success());
}

fn seconds(since: Instant) -> f64 {
    since.elapsed().as_secs_f64()
}

#[test]
#[ignore]
fn clone_speed() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("clone_bench");
    let engine = Git::native(harness::engine_variables());
    for files in [6000usize, 20000] {
        let name = format!("bench{files}");
        let server = harness::backend(&name, &[]);
        let bare = server.bare(&name);
        build(&bare, files);
        run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let address = format!("http://127.0.0.1:{}/{name}.git", server.port);
        let (mut fresh, mut old, mut git) = (Vec::new(), Vec::new(), Vec::new());
        for round in 0..4 {
            for which in ["new", "old", "git"] {
                let target = scratch.path(&format!("c{files}-{round}-{which}"));
                let started = Instant::now();
                match which {
                    "git" => {
                        let status = oracle_command(&scratch.path(""))
                            .args(["clone", "--quiet", &address, target.to_str().unwrap()])
                            .status()
                            .unwrap();
                        assert!(status.success());
                    }
                    other => {
                        // SAFETY: the bench takes turns with itself and runs no other test.
                        unsafe {
                            if other == "old" {
                                std::env::set_var("SGD_BENCH_OLD_CLONE", "1");
                            } else {
                                std::env::remove_var("SGD_BENCH_OLD_CLONE");
                            }
                        }
                        engine
                            .clone_repository(&address, &target, &Cancel::new(), None)
                            .unwrap_or_else(|error| panic!("{other}: {error:#}"));
                    }
                }
                let took = seconds(started);
                match which {
                    "new" => fresh.push(took),
                    "old" => old.push(took),
                    _ => git.push(took),
                }
                println!("BENCH files={files} round={round} {which} {took:.2}s");
                let _ = std::fs::remove_dir_all(&target);
            }
        }
        // the first round of each size warms the server's and the disk's caches: it is shown but not counted
        let median = |values: &[f64]| {
            let mut rest: Vec<f64> = values[1..].to_vec();
            rest.sort_by(|a, b| a.partial_cmp(b).unwrap());
            rest[rest.len() / 2]
        };
        println!(
            "BENCH-SUMMARY files={files} median(rounds 1-3): new {:.2}s, old {:.2}s, git {:.2}s, new/git {:.2}, old/git {:.2}",
            median(&fresh),
            median(&old),
            median(&git),
            median(&fresh) / median(&git),
            median(&old) / median(&git)
        );
    }
}

/// Where the time of one engine clone goes: when each phase the progress callback names starts.
#[test]
#[ignore]
fn clone_phases() {
    if !harness::enabled() {
        return;
    }
    let _serial = serial();
    init();
    let scratch = Scratch::new("clone_phases");
    let engine = Git::native(harness::engine_variables());
    let files = 20000;
    let name = "phases20000";
    let server = harness::backend(name, &[]);
    let bare = server.bare(name);
    build(&bare, files);
    run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let address = format!("http://127.0.0.1:{}/{name}.git", server.port);
    for which in ["new", "old"] {
        unsafe {
            if which == "old" {
                std::env::set_var("SGD_BENCH_OLD_CLONE", "1");
            } else {
                std::env::remove_var("SGD_BENCH_OLD_CLONE");
            }
        }
        let target = scratch.path(&format!("p-{which}"));
        let started = Instant::now();
        let last = std::cell::RefCell::new(String::new());
        let marks = std::cell::RefCell::new(Vec::<(String, f64)>::new());
        let report = |progress: sgd_core::Progress| {
            let mut last = last.borrow_mut();
            if *last != progress.phase {
                *last = progress.phase.clone();
                marks.borrow_mut().push((progress.phase, started.elapsed().as_secs_f64()));
            }
        };
        engine.clone_repository_noticing(&address, &target, Some(&report), &Cancel::new(), None).unwrap();
        println!("PHASES {which}: total {:.2}s", started.elapsed().as_secs_f64());
        for (phase, at) in marks.borrow().iter() {
            println!("PHASES   {at:7.2}s  {phase}");
        }
        let _ = std::fs::remove_dir_all(&target);
    }
}
