//! The number at the end of the index file: the engine writes the one Git writes, and an index whose number does not fit is
//! refused.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const FORMATS: [&str; 2] = ["sha1", "sha256"];

fn repo(sandbox: &Sandbox, format: &str, name: &str) -> PathBuf {
    let repo = sandbox.path(&[&format!("{format}-{name}")]);
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
    repo
}

/// A file old enough that no index is as new as it.
fn write_old(sandbox: &Sandbox, repo: &Path, path: &str, text: &str) {
    let file = std::fs::File::options().write(true).open(sandbox.write(repo, path, text)).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
}

fn stage_all(git: &Git, location: &RepositoryLocation) -> anyhow::Result<()> {
    let changes: Vec<_> = git.status(location)?.changes.into_iter().filter(|change| change.is_unstaged()).collect();
    assert!(!changes.is_empty(), "the fixture");
    git.stage(location, &changes)
}

/// Git reads the engine's index and writes it again: every byte is the same. The lengths differ, so that the number is made
/// from full and from cut blocks and in one and in several pieces.
#[test]
fn git_writes_the_same_index_again() {
    let sandbox = Sandbox::new("index_checksum");
    for format in FORMATS {
        for count in [1, 2, 3, 4, 5, 60, 700, 3000] {
            let repo = repo(&sandbox, format, &count.to_string());
            for number in 0..count {
                write_old(&sandbox, &repo, &format!("d{}/{number}", number % 7), "text\n");
            }
            let git = common::native([]);
            stage_all(&git, &git.open(&repo).unwrap()).unwrap();
            let index = repo.join(".git/index");
            let ours = std::fs::read(&index).unwrap();
            assert!(ours[ours.len() - 20..].iter().any(|byte| *byte != 0), "{format}, {count}: a number");
            run(&repo, &["update-index", "--force-write-index"]);
            assert_eq!(ours, std::fs::read(&index).unwrap(), "{format}, {count} files");
        }
    }
}

#[test]
fn an_index_with_a_wrong_checksum_is_refused() {
    let sandbox = Sandbox::new("index_checksum_wrong");
    for format in FORMATS {
        // (from the end: the number's last byte, its first one, and from the start: a byte of the first entry's id)
        let number = if format == "sha1" { 20 } else { 32 };
        for (what, at) in [("last", Err(1)), ("first", Err(number)), ("id", Ok(12 + 40 + 3))] {
            let repo = repo(&sandbox, format, what);
            write_old(&sandbox, &repo, "a", "a\n");
            write_old(&sandbox, &repo, "b", "b\n");
            run(&repo, &["add", "a"]);
            let git = common::native([]);
            let location = git.open(&repo).unwrap();
            let changes: Vec<_> =
                git.status(&location).unwrap().changes.into_iter().filter(|change| change.path == "b").collect();
            assert_eq!(changes.len(), 1, "the fixture");
            let index = repo.join(".git/index");
            let mut bytes = std::fs::read(&index).unwrap();
            let at = at.unwrap_or_else(|from_the_end| bytes.len() - from_the_end);
            bytes[at] ^= 1;
            std::fs::write(&index, &bytes).unwrap();
            let error = git.stage(&location, &changes).expect_err("a damaged index").to_string();
            assert!(error.contains("calculated checksum does not match expected"), "{format}, {what}: {error}");
            assert_eq!(std::fs::read(&index).unwrap(), bytes, "{format}, {what}: the index is as it was");
            assert!(!repo.join(".git/index.lock").exists(), "{format}, {what}");
        }
    }
}
