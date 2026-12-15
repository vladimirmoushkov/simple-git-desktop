//! The index reader against `git ls-files --stage`. Port of `IndexFileTests` in `IndexAndHandleTests.cs`; inside the
//! crate because the reader is crate-private. It uses the integration tests' harness (`tests/common`).

#[path = "../tests/common/mod.rs"]
pub(crate) mod common;

use crate::index::{read_index, read_index_header};
use common::{Sandbox, run};

fn entries_match_ls_files(version: u32) {
    let sandbox = Sandbox::new(&format!("entries_match_ls_files_{version}"));
    let repo = sandbox.init("repo");
    for index in 0..300 {
        sandbox.write(&repo, &format!("dir{}/sub {}/file-{index:04}.txt", index % 7, index % 3), &format!("{index}\n"));
    }
    sandbox.write(&repo, "Ünïcødé/ファイル.txt", "u\n");
    sandbox.write(&repo, "a-very-long-directory-name-to-exercise-prefix-compression/and-a-long-file-name.txt", "l\n");
    sandbox.commit(&repo, "files");
    run(&repo, &["update-index", "--chmod=+x", "dir0/sub 0/file-0000.txt"]);
    if version >= 3 {
        sandbox.write(&repo, "intent.txt", "i\n");
        run(&repo, &["add", "--intent-to-add", "intent.txt"]);
        run(&repo, &["update-index", "--skip-worktree", "dir1/sub 1/file-0001.txt"]);
    }
    run(&repo, &["update-index", "--index-version", &version.to_string()]);

    let path = repo.join(".git").join("index");
    let parsed = read_index(&path).expect("the index parses");
    assert_eq!(parsed.version, version);
    let expected: Vec<String> =
        run(&repo, &["ls-files", "--stage", "-z"]).split('\0').filter(|e| !e.is_empty()).map(String::from).collect();
    let actual: Vec<String> = parsed
        .entries
        .iter()
        .map(|entry| {
            let id: String = entry.id.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("{:o} {id} {}\t{}", entry.mode, entry.stage, entry.path)
        })
        .collect();
    assert_eq!(expected, actual);
    if version >= 3 {
        assert!(parsed.entries.iter().find(|e| e.path == "intent.txt").unwrap().intent_to_add);
        assert!(parsed.entries.iter().find(|e| e.path == "dir1/sub 1/file-0001.txt").unwrap().skip_worktree);
    }
    let executable = parsed.find("dir0/sub 0/file-0000.txt").expect("found");
    assert_eq!(executable.path, "dir0/sub 0/file-0000.txt");
    assert_eq!(executable.mode, 0o100755);
    assert!(parsed.find("dir0/missing.txt").is_none());
    assert_eq!(read_index_header(&path).map(|(_, count)| count), Some(parsed.entries.len()));
}

#[test]
fn entries_match_ls_files_for_index_version_2() {
    entries_match_ls_files(2);
}

#[test]
fn entries_match_ls_files_for_index_version_3() {
    entries_match_ls_files(3);
}

#[test]
fn entries_match_ls_files_for_index_version_4() {
    entries_match_ls_files(4);
}

#[test]
fn conflict_stages_are_reported_and_have_no_stage_zero_entry() {
    let sandbox = Sandbox::new("conflict_stages_are_reported");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "c.txt", "base\n");
    sandbox.commit(&repo, "base");
    run(&repo, &["checkout", "--quiet", "-b", "other"]);
    sandbox.write(&repo, "c.txt", "other\n");
    sandbox.commit(&repo, "other");
    run(&repo, &["checkout", "--quiet", "main"]);
    sandbox.write(&repo, "c.txt", "main\n");
    sandbox.commit(&repo, "main");
    let merge = std::process::Command::new(common::git_executable())
        .current_dir(&repo)
        .args(["merge", "--quiet", "other"])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge conflicts");
    let parsed = read_index(&repo.join(".git").join("index")).unwrap();
    let stages: Vec<u8> = parsed.entries.iter().filter(|e| e.path == "c.txt").map(|e| e.stage).collect();
    assert_eq!(stages, [1, 2, 3]);
    assert!(parsed.find("c.txt").is_none());
}
