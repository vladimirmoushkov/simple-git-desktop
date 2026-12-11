//! `has_changes_inside` and `count_changes_inside` stream Git's status and stop Git at the first entry, or once
//! `limit` entries arrived (C#: `StreamAsync` with an early `break`). The answers are those of a full read; Git
//! itself is observed through the process observer: a status whose output is far larger than the pipe between the two
//! processes is still writing when the reader stops, so the stopped Git exits with a failure code, while a full read
//! ends with 0. Nothing here depends on how fast Git is.
//!
//! This is the only test of its binary: the process observer is global to the process.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, SUBMODULE_STATUS_ARGUMENTS, observer};
use std::sync::{Arc, Mutex};

/// Untracked files in the submodule: their `? <path>` records (about 130 bytes each) are far more than a pipe holds.
const UNTRACKED: usize = 6000;

#[test]
fn git_is_stopped_once_the_answer_is_known_and_the_answers_are_unchanged() {
    let sandbox = Sandbox::new("git_is_stopped_once_the_answer_is_known_and_the_answers_are_unchanged");
    let sup = sandbox.init("super");
    sandbox.write(&sup, "README.md", "super\n");
    let library = sup.join("libs").join("big");
    std::fs::create_dir_all(&library).unwrap();
    run(&library, &["init", "--quiet", "--initial-branch=main"]);
    sandbox.write(&library, "one.txt", "one\n");
    sandbox.commit(&library, "Import big");
    sandbox.write(&sup, ".gitmodules", "[submodule \"libs/big\"]\n\tpath = libs/big\n\turl = ../big.git\n");
    sandbox.commit(&sup, "Add the library");
    let padding = "n".repeat(100);
    for index in 0..UNTRACKED {
        sandbox.write(&library, &format!("untracked-{padding}-{index:05}.txt"), "u\n");
    }

    let git = common::git();
    let location = git.open(&sup).unwrap();
    let submodules = git.list_submodule_checkouts(&location).unwrap();
    assert_eq!(submodules.len(), 1);
    let big = &submodules[0];
    let cancel = Cancel::new();

    // Every read of the status inside the submodule: the exit code it ended with.
    let exits: Arc<Mutex<Vec<i32>>> = Arc::default();
    let status: Vec<String> = SUBMODULE_STATUS_ARGUMENTS.iter().map(|argument| argument.to_string()).collect();
    {
        let exits = exits.clone();
        observer::set_completed(Some(Box::new(move |args, _, code| {
            if args == status.as_slice() {
                exits.lock().unwrap().push(code);
            }
        })));
    }
    let taken = || std::mem::take(&mut *exits.lock().unwrap());

    // The yes-or-no answer stops Git at the first entry.
    assert!(git.has_changes_inside(big, &cancel).unwrap());
    let stopped = taken();
    assert_eq!(stopped.len(), 1);
    assert_ne!(stopped[0], 0, "Git was still writing when it was stopped");

    // So does a count that reaches its limit, which is the limit.
    assert_eq!(git.count_changes_inside(big, 3, &cancel).unwrap(), 3);
    let stopped = taken();
    assert_eq!(stopped.len(), 1);
    assert_ne!(stopped[0], 0);

    // A limit above the number of entries reads to the end: the full count, and Git exits normally.
    assert_eq!(git.count_changes_inside(big, UNTRACKED + 100, &cancel).unwrap(), UNTRACKED);
    assert_eq!(taken(), [0]);

    observer::set_completed(None);
}
