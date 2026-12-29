//! Times the comparison read of one file, cold (a new engine and new caches for every sample) and warm (one engine, after
//! its first read). Prints one line per series with the sample count, the median, the 95th percentile (nearest rank: for
//! fewer than 20 samples the maximum) and the minimum, in milliseconds.
//!
//! `patch_timing <checkout> <kind> <path> [--samples N] [--commit ID] [--parent ID] [--limit-kib N]`
//! `--limit-kib` sets the largest side the engine reads (the default is the app's). `kind`: staged, unstaged, untracked,
//! conflict or commit. Read-only: it never writes to the checkout. Run it with `GIT_CONFIG_GLOBAL` and
//! `GIT_CONFIG_NOSYSTEM=1` set, and `HOME` away from a real profile.

use sgd_core::{DiffKind, DiffRequest, Git, ReadOptions};
use std::path::PathBuf;
use std::time::Instant;

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let rank = ((fraction * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

fn report(label: &str, mut samples: Vec<f64>) {
    if samples.is_empty() {
        return;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    println!(
        "{label}: n={} median={:.2} p95={:.2} min={:.2} max={:.2} ms",
        samples.len(),
        percentile(&samples, 0.5),
        percentile(&samples, 0.95),
        samples[0],
        samples[samples.len() - 1]
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!(
            "usage: patch_timing <checkout> <kind> <path> [--samples N] [--commit ID] [--parent ID] [--limit-kib N]"
        );
        std::process::exit(2);
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let samples: usize = value("--samples").and_then(|v| v.parse().ok()).unwrap_or(20);
    let options = ReadOptions {
        native_patch_byte_limit: value("--limit-kib")
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(ReadOptions::default().native_patch_byte_limit, |kib| kib * 1024),
        ..ReadOptions::default()
    };
    let kind = match args[1].as_str() {
        "staged" => DiffKind::Index,
        "unstaged" => DiffKind::Worktree,
        "untracked" => DiffKind::Untracked,
        "conflict" => DiffKind::Conflict,
        "commit" => DiffKind::Commit,
        other => {
            eprintln!("unknown kind {other}");
            std::process::exit(2);
        }
    };
    let checkout = PathBuf::from(&args[0]);
    let request = DiffRequest {
        directory: checkout.clone(),
        path: args[2].clone(),
        old_path: None,
        kind,
        commit: value("--commit"),
        parent: value("--parent"),
        ignore_whitespace: false,
        full_context: false,
    };

    // Cold: a new engine each time (handles, index parse, abbreviation scan, configuration).
    let mut cold = Vec::new();
    for _ in 0..samples {
        let git = Git::native(Vec::new());
        git.set_read_options(options);
        let started = Instant::now();
        let location = git.open(&checkout).expect("open");
        git.patch(&location, &request).unwrap_or_else(|error| panic!("{error:#}"));
        cold.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    report("cold (open and read)", cold);

    // Warm: one engine, the first read not counted.
    let git = Git::native(Vec::new());
    git.set_read_options(options);
    let location = git.open(&checkout).expect("open");
    git.patch(&location, &request).expect("the first read");
    let mut warm = Vec::new();
    for _ in 0..samples {
        let started = Instant::now();
        git.patch(&location, &request).expect("read");
        warm.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    report("warm", warm);
}
