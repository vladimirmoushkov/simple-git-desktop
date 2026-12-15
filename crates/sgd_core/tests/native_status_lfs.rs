//! Part 2 of the G2 fix round: Git LFS files in the built-in status are compared with their pointer in-process (size
//! first, then a streamed SHA-256) and must equal what `git status` answers through the real `git-lfs` clean filter;
//! one scan per checkout runs at a time and concurrent requests share the waiting one. The oracle needs `git-lfs` on
//! the PATH (Git for Windows ships it): a machine without it fails these tests rather than skipping them.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    Git::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!("{:?}|{:?}|{}", status.head, status.branch, status.unread.len());
    for change in &status.changes {
        text.push_str(&format!("\n{} {}{} {}", change.index_code, change.worktree_code, change.is_untracked, change.path));
    }
    text
}

fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got = built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe(&want), describe(&got), "{what}");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

fn big(seed: u8, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

fn lfs_repository(sandbox: &Sandbox) -> PathBuf {
    let version = std::process::Command::new(common::git_executable()).args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let path = sandbox.init("repo");
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("filter.lfs.required", "true"),
    ] {
        run(&path, &["config", key, value]);
    }
    sandbox.write(&path, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_000));
    sandbox.write_bytes(&path, "assets/small.bin", &big(2, 100));
    sandbox.write_bytes(&path, "assets/other.bin", &big(3, 5_000));
    sandbox.write(&path, "notes.txt", "notes\n");
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "assets"]);
    path
}

/// The pointer text the index holds for a file (what the clean filter wrote).
fn pointer_of(path: &Path, name: &str) -> Vec<u8> {
    let id = run(path, &["rev-parse", &format!("HEAD:{name}")]).trim().to_string();
    run(path, &["cat-file", "blob", &id]).into_bytes()
}

/// LFS files are compared with their pointers: a rewrite with the same bytes is clean, a changed byte (same size) or a
/// new size is modified, an emptied file is modified and the pointer text itself is as Git answers.
#[test]
fn lfs_files_are_compared_with_their_pointer_as_git_compares_them() {
    let sandbox = Sandbox::new("g2_lfs");
    let path = lfs_repository(&sandbox);
    assert_same(&path, "a fresh commit");
    std::thread::sleep(std::time::Duration::from_millis(60));
    // The same bytes written again: the modification time moves, the content does not.
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_000));
    sandbox.write_bytes(&path, "assets/small.bin", &big(2, 100));
    let got = assert_same(&path, "the same bytes again");
    assert!(got.changes.is_empty() && got.unread.is_empty(), "{got:?}");
    // One byte changed, the size kept.
    let mut changed = big(1, 200_000);
    changed[777] ^= 1;
    sandbox.write_bytes(&path, "assets/big.bin", &changed);
    let got = assert_same(&path, "one byte changed");
    assert!(got.changes.iter().any(|c| c.path == "assets/big.bin" && c.worktree_code == 'M'), "{got:?}");
    // Another size.
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_001));
    assert_same(&path, "another size");
    // Back to the committed bytes.
    sandbox.write_bytes(&path, "assets/big.bin", &big(1, 200_000));
    let got = assert_same(&path, "restored");
    assert!(got.changes.is_empty(), "{got:?}");
    // A small file changed, and one emptied.
    sandbox.write_bytes(&path, "assets/small.bin", &big(9, 100));
    sandbox.write_bytes(&path, "assets/other.bin", b"");
    assert_same(&path, "a small file changed and one emptied");
    // The pointer text itself in the working folder (what a checkout without smudging leaves).
    sandbox.write_bytes(&path, "assets/other.bin", &pointer_of(&path, "assets/other.bin"));
    sandbox.write_bytes(&path, "assets/small.bin", &big(2, 100));
    assert_same(&path, "the pointer text of the file itself");
    // Another file's pointer in it.
    sandbox.write_bytes(&path, "assets/other.bin", &pointer_of(&path, "assets/big.bin"));
    assert_same(&path, "another file's pointer text");
    // Deleted, and an ordinary file changed beside them.
    std::fs::remove_file(path.join("assets/big.bin")).unwrap();
    sandbox.write(&path, "notes.txt", "edited\n");
    assert_same(&path, "a deleted LFS file and an edited ordinary file");
    // An empty LFS file is committed as an empty blob: clean while empty, modified when written to.
    sandbox.write_bytes(&path, "assets/empty.bin", b"");
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "empty"]);
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write_bytes(&path, "assets/empty.bin", b"");
    assert_same(&path, "an empty LFS file, rewritten");
    sandbox.write_bytes(&path, "assets/empty.bin", &big(4, 300));
    assert_same(&path, "an empty LFS file with content");
}

/// An `lfs.extension.*` changes what the clean filter writes: those files are named, not compared.
#[test]
fn an_lfs_extension_refuses_the_lfs_files_only() {
    let sandbox = Sandbox::new("g2_lfs_extension");
    let path = lfs_repository(&sandbox);
    run(&path, &["config", "lfs.extension.demo.clean", "demo clean %f"]);
    run(&path, &["config", "lfs.extension.demo.smudge", "demo smudge %f"]);
    run(&path, &["config", "lfs.extension.demo.priority", "0"]);
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write_bytes(&path, "assets/big.bin", &big(5, 200_000));
    sandbox.write(&path, "notes.txt", "edited\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let got = built_in.status(&location).expect("status");
    let named: Vec<&str> = got.unread.iter().map(|u| u.path.as_str()).collect();
    assert_eq!(named, ["assets/big.bin"], "{got:?}");
    assert!(got.changes.iter().any(|c| c.path == "notes.txt"), "{got:?}");
    assert!(built_in.cli_attempts().is_empty());
}

/// Many requests for one checkout at once: every caller gets Git's answer, from at most one running and one waiting
/// scan.
#[test]
fn concurrent_status_reads_of_one_checkout_all_answer_as_git_does() {
    let sandbox = Sandbox::new("g2_scan_gate");
    let path = lfs_repository(&sandbox);
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write_bytes(&path, "assets/other.bin", &big(7, 5_000));
    sandbox.write(&path, "untracked.txt", "u\n");
    let want = {
        let oracle = common::git();
        let location = oracle.open(&path).expect("open (oracle)");
        describe(&oracle.status_recursive(&location).expect("git status"))
    };
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let answers: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| describe(&built_in.status(&location).expect("status"))))
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    for answer in &answers {
        assert_eq!(&want, answer);
    }
    assert!(built_in.cli_attempts().is_empty());
}
