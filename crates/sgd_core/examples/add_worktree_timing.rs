//! A timing tool, not product code: one `add_worktree` of the built-in engine, run as a process of its own so that a
//! script can put it next to `git worktree add -b` (see `artifacts/nogit/boundary/bench-add.py`). Prints the time in
//! milliseconds, and on stderr the time at each named step of the build.
//!
//! `add_worktree_timing <repository> <new folder> <new branch> [start point]`

use sgd_core::{Cancel, Git};
use std::path::Path;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (repository, folder, branch) = (&args[1], &args[2], &args[3]);
    let start = args.get(4).map(String::as_str).unwrap_or("main");
    let git = Git::native(Vec::new());
    let location = git.open(Path::new(repository)).expect("open the repository");
    let started = Instant::now();
    // the steps of the build, with the time at each (stderr)
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        eprintln!("# {name} at {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
        None
    })));
    git.add_worktree(&location, Path::new(folder), branch, Some(start), None, &Cancel::new())
        .expect("add the worktree");
    println!("{:.1}", started.elapsed().as_secs_f64() * 1000.0);
}
