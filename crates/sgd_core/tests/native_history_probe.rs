//! A measurement of the first commit's file list on a large repository (read-only): run with
//! `SGD_PROBE_REPO=<path> cargo test --test native_history_probe -- --ignored --nocapture`.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::path::PathBuf;
use std::time::Instant;
use support::*;

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn probe_the_first_commit_of_a_large_repository() {
    let Some(dir) = std::env::var_os("SGD_PROBE_REPO").map(PathBuf::from) else { return };
    let git = native();
    let t = Instant::now();
    let location = git.open(&dir).expect("open");
    eprintln!("PROBE open {:?}", t.elapsed());
    let t = Instant::now();
    let page = git.history_page(&location, "HEAD", 0, 100).expect("page");
    eprintln!("PROBE history_page {:?} ({} commits)", t.elapsed(), page.items.len());
    let first = page.items[0].id.clone();
    for turn in 0..3 {
        let t = Instant::now();
        let files = git.commit_files(&location, &first, None).expect("files");
        eprintln!("PROBE commit_files turn {turn} {:?} ({} files)", t.elapsed(), files.len());
    }
}
