//! The disk becomes full while large files are copied from the folder of a remote or into it. Nothing half-made has the name
//! of an object, and no branch moves. The full disk is a limit on the length of files, as in `native_no_space`: it is this
//! process's, which runs one test.
#![cfg(unix)]

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

fn with_a_limit<T>(limit: u64, act: impl FnOnce() -> T) -> T {
    let mut before = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: only this process has the limit, which runs one test; a write that goes past it fails instead of ending it
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut before), 0);
        let limited = libc::rlimit { rlim_cur: limit as libc::rlim_t, rlim_max: before.rlim_max };
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limited), 0);
    }
    let result = act();
    // SAFETY: as above
    unsafe { assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &before), 0) };
    result
}

/// The files below `folder`.
fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        match entry.path() {
            path if path.is_dir() => found.extend(files(&path)),
            path => found.push(path),
        }
    }
    found
}

const LARGE: usize = 3_000_000;

#[test]
fn a_full_disk_leaves_no_half_made_object_in_either_folder() {
    let sandbox = Sandbox::new("lfs_no_space");
    let git: Git = common::native([]);
    let remote = sandbox.path(&["remote.git"]);
    let address = remote.to_str().unwrap();
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", address]);
    let work = sandbox.init("work");
    run(&work, &["remote", "add", "origin", address]);
    sandbox.write(&work, ".gitattributes", "*.bin filter=lfs -text\n");
    let content = |seed: u8| (0..LARGE).map(|at| (at as u8).wrapping_mul(31).wrapping_add(seed)).collect::<Vec<u8>>();
    sandbox.write_bytes(&work, "a.bin", &content(1));
    sandbox.write_bytes(&work, "b.bin", &content(2));
    let at = git.open(&work).unwrap();
    git.stage(&at, &git.status(&at).unwrap().changes).unwrap();
    run(&work, &["commit", "--quiet", "-m", "large files"]);
    let push = || git.push(&at, "main", Some("origin"), None);

    // (at the first bytes, in the middle, and when only the last ones are left)
    for limit in [10_000, 1_000_000, LARGE as u64 - 1] {
        let said = format!("{:#}", with_a_limit(limit, push).expect_err("the disk is full"));
        // (both go at a time: either can be the one that meets it first)
        let names_one = said.contains("a.bin (it could not") || said.contains("b.bin (it could not");
        assert!(names_one && said.contains("Nothing was pushed"), "{limit}: {said}");
        assert_eq!(files(&remote.join("lfs")), [] as [PathBuf; 0], "{limit}");
        assert_eq!(run(&remote, &["for-each-ref"]), "", "{limit}");
    }
    push().unwrap();
    assert_eq!(files(&remote.join("lfs/objects")).len(), 2);

    let clone = sandbox.path(&["clone"]);
    let (at, _) = git.clone_repository_noticing(address, &clone, None, &Cancel::new(), None).unwrap();
    let own = clone.join(".git/lfs");
    let pointer = std::fs::read(clone.join("a.bin")).unwrap();
    let there = files(&remote);
    for limit in [10_000, 1_000_000, LARGE as u64 - 1] {
        let done = with_a_limit(limit, || git.download_large_files(&at, None, &Cancel::new()));
        let said = format!("{:#}", done.expect_err("the disk is full"));
        assert!(said.contains("could not be stored"), "{limit}: {said}");
        assert_eq!(files(&own), [] as [PathBuf; 0], "{limit}");
        assert!(std::fs::read(clone.join("a.bin")).unwrap() == pointer, "{limit}");
    }
    assert_eq!(files(&remote), there, "it is only read");
    assert_eq!(git.download_large_files(&at, None, &Cancel::new()).unwrap().written, ["a.bin", "b.bin"]);
    assert!(std::fs::read(clone.join("a.bin")).unwrap() == content(1));
}
