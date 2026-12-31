//! A measurement, not a check: a switch of this engine against `git switch`, interleaved. Run it with
//! `--ignored --nocapture`; `SGD_SPEED_FILES=500,2000` picks the sizes and `SGD_SPEED_ROUNDS` the rounds.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;
use std::time::Instant;

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[values.len() / 2]
}

#[test]
#[ignore = "a measurement"]
fn a_switch_against_git_switch_interleaved() {
    let sizes: Vec<usize> = std::env::var("SGD_SPEED_FILES")
        .ok()
        .map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![500, 2_000, 6_000]);
    let rounds: usize = std::env::var("SGD_SPEED_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
    for files in sizes {
        for (what, changed) in [("small change (10 files)", 10usize), ("large change (all files)", files)] {
            let sb = Sandbox::new(&format!("g2fix9_speed_{files}_{changed}"));
            let pair = Pair::empty(&sb);
            let body = |i: usize, version: &str| format!("file {i} {version}\n{}\n", "line of text\n".repeat(40));
            pair.both(|d| {
                git_ok(d, &["config", "gc.auto", "0"]);
                for i in 0..files {
                    write(d, &format!("dir{}/sub{}/f{i}.txt", i % 20, i % 7), &body(i, "base"));
                }
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
                git_ok(d, &["switch", "-q", "-c", "b"]);
                for i in 0..changed {
                    write(d, &format!("dir{}/sub{}/f{i}.txt", i % 20, i % 7), &body(i, "changed"));
                }
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "changed"]);
                git_ok(d, &["switch", "-q", "main"]);
                git_ok(d, &["gc", "-q"]);
                git_ok(d, &["status", "-s"]);
            });
            let git = native();
            let location = pair.location();
            let (mut git_ms, mut engine_ms) = (Vec::new(), Vec::new());
            for _ in 0..rounds {
                for target in ["b", "main"] {
                    let start = Instant::now();
                    git_timed_ok(&pair.git, &[], &["switch", "-q", target]);
                    git_ms.push(start.elapsed().as_secs_f64() * 1000.0);
                    let start = Instant::now();
                    switch_branch(&git, &location, target, &Cancel::new()).expect("the switch");
                    engine_ms.push(start.elapsed().as_secs_f64() * 1000.0);
                }
            }
            let (g, e) = (median(git_ms), median(engine_ms));
            println!("SWITCH|files {files}|{what}|git switch {g:.0} ms|engine {e:.0} ms|ratio {:.2}", e / g);
        }
    }
}
