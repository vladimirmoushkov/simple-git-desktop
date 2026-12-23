//! One clone in a process of its own, for `tools/nogit/clone-files.py`, which measures it from outside (time, processor time,
//! peak memory) beside Git's. Not a check: it runs only when it is asked for with `--ignored`, and does nothing without the
//! two variables. `SIMPLE_GIT_DESKTOP_CLONE_CHECKOUT` chooses who writes the files, as in the app.

mod common;

use sgd_core::{Cancel, Progress};
use std::cell::Cell;
use std::path::PathBuf;
use std::time::Instant;

#[test]
#[ignore = "one clone for tools/nogit/clone-files.py"]
fn one_clone() {
    let (Some(from), Some(to)) = (std::env::var_os("SGD_CLONE_FROM"), std::env::var_os("SGD_CLONE_TO")) else {
        println!("nothing was asked for");
        return;
    };
    let engine = common::native(Vec::new());
    let from = from.into_string().unwrap();
    let begun = Instant::now();
    // The files begin after the last word about anything else: what comes before the first file belongs to them.
    let before = Cell::new(begun.elapsed());
    let progress = |progress: Progress| {
        if progress.phase != "Updating files" {
            before.set(begun.elapsed());
        }
    };
    let result = engine.clone_repository_noticing(&from, &PathBuf::from(to), Some(&progress), &Cancel::new(), None);
    let all = begun.elapsed();
    let (_, notes) = result.unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    println!("CLONE all {:.4} files {:.4}", all.as_secs_f64(), (all - before.get()).as_secs_f64());
}
