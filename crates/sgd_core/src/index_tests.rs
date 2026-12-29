//! The index reader against `git ls-files --stage`. Port of `IndexFileTests` in `IndexAndHandleTests.cs`; inside the
//! crate because the reader is crate-private. It uses the integration tests' harness (`tests/common`).

#[path = "../tests/common/mod.rs"]
pub(crate) mod common;

use crate::index::{BYTES_FOR_A_THREAD, IndexCache, read_index, read_index_header, read_index_unless};
use crate::object_id::Format;
use common::{Sandbox, run};

fn entries_match_ls_files(version: u32) {
    entries_match_ls_files_in(version, Format::Sha1);
    entries_match_ls_files_in(version, Format::Sha256);
}

fn entries_match_ls_files_in(version: u32, ids: Format) {
    let sandbox = Sandbox::new(&format!("entries_match_ls_files_{version}_{ids:?}"));
    let repo = match ids {
        Format::Sha1 => sandbox.init("repo"),
        Format::Sha256 => {
            let repo = sandbox.path(&["repo"]);
            std::fs::create_dir_all(&repo).unwrap();
            run(&repo, &["init", "--quiet", "--initial-branch=main", "--object-format=sha256"]);
            run(&repo, &["config", "core.autocrlf", "false"]);
            repo
        }
    };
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
    let parsed = read_index(&path, ids).expect("the index parses");
    assert_eq!(parsed.version, version);
    let expected: Vec<String> =
        run(&repo, &["ls-files", "--stage", "-z"]).split('\0').filter(|e| !e.is_empty()).map(String::from).collect();
    let actual: Vec<String> = parsed
        .entries
        .iter()
        .map(|entry| {
            let id = parsed.oid(entry).unwrap();
            format!("{:o} {id} {}\t{}", entry.mode, entry.stage, entry.path)
        })
        .collect();
    assert_eq!(expected, actual);
    let other = if ids == Format::Sha1 { Format::Sha256 } else { Format::Sha1 };
    assert!(read_index(&path, other).is_none(), "an index is not read with the ids of the other format");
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
    let merge =
        common::command().current_dir(&repo).args(["merge", "--quiet", "other"]).env("LC_ALL", "C").output().unwrap();
    assert!(!merge.status.success(), "the merge conflicts");
    let parsed = read_index(&repo.join(".git").join("index"), Format::Sha1).unwrap();
    let stages: Vec<u8> = parsed.entries.iter().filter(|e| e.path == "c.txt").map(|e| e.stage).collect();
    assert_eq!(stages, [1, 2, 3]);
    assert!(parsed.find("c.txt").is_none());
}

/// A Git started by hand (`common::command`) reads the test's own configuration and nothing of the machine's: the
/// system file of Git for Windows has `core.autocrlf=true`, which turned a line-ending case of the parity tests into
/// a different case on every machine that has it.
#[test]
fn a_hand_started_git_reads_only_the_private_configuration() {
    let sandbox = Sandbox::new("hand_started_git_configuration");
    let repo = sandbox.init("repo");
    let output = common::command()
        .current_dir(&repo)
        .args(["config", "--show-origin", "--list"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let root = sandbox.root.to_string_lossy().replace('\\', "/").to_lowercase();
    let temp_root = root.rsplit_once('/').map_or(root.clone(), |(parent, _)| parent.to_string());
    for line in text.lines() {
        let origin = line.split('\t').next().unwrap_or("").replace('\\', "/").to_lowercase();
        // (the repository's own file is named relative to the folder Git runs in)
        let inside = origin.starts_with("command line:")
            || origin.starts_with("file:.git/")
            || origin.contains(&temp_root)
            || origin.contains("simplegit-core-tests-");
        assert!(inside, "a setting from outside the test's own files reaches a hand-started Git: {line}");
    }
    assert!(!text.contains("core.autocrlf=true"), "{text}");
}

/// Whoever reads a large index can be told to stop at any of its steps, and nothing half read is kept.
#[test]
fn a_reading_stops_when_it_is_told_to() {
    const ENTRIES: usize = 10_000;
    let sandbox = Sandbox::new("a_reading_stops");
    let repo = sandbox.init("repo");
    let mut lines = String::new();
    for at in 0..ENTRIES {
        lines += &format!("100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391\tfolder/file-{at:06}\n");
    }
    common::run_input(&repo, &lines, &["update-index", "--index-info"]);
    let path = repo.join(".git").join("index");
    // (with one thread the questions are as many each time; with two: `side_by_side_tests` in index.rs)
    assert!(std::fs::metadata(&path).unwrap().len() < BYTES_FOR_A_THREAD as u64, "the fixture");
    let asked = std::cell::Cell::new(0);
    let stops_at = |last: usize| {
        asked.set(0);
        let stops = || {
            asked.set(asked.get() + 1);
            asked.get() == last
        };
        read_index_unless(&path, Format::Sha1, &stops).map(|index| index.entries.len())
    };
    assert_eq!(stops_at(usize::MAX), Some(ENTRIES));
    let all = asked.get();
    assert!(all > ENTRIES / 4096 + 1, "{all}: the entries, and the checksum");
    for last in 1..=all {
        assert_eq!(stops_at(last), None, "{last} of {all}");
        assert_eq!(asked.get(), last, "nothing more is read");
    }
    let cache = IndexCache::default();
    assert!(cache.read_unless(&path, Format::Sha1, &|| true).is_none());
    assert_eq!(cache.read(&path, Format::Sha1).map(|index| index.entries.len()), Some(ENTRIES));
}

/// Who asks about the ignore rules again gets the places of the left-out `.gitignore` files that were found the first time.
#[test]
fn the_left_out_ignore_files_are_looked_for_once() {
    let sandbox = Sandbox::new("left_out_rules");
    let repo = sandbox.init("repo");
    for name in [".gitignore", "a.gitignore", "out/.gitignore", "out/deep/.gitignore", "out/x.gitignore", "out/z"] {
        sandbox.write(&repo, name, "x\n");
    }
    run(&repo, &["add", "."]);
    run(&repo, &["update-index", "--skip-worktree", "a.gitignore", "out/.gitignore", "out/x.gitignore", "out/z"]);
    let cache = IndexCache::default();
    let path = repo.join(".git/index");
    let first = cache.read(&path, Format::Sha1).unwrap();
    let found: Vec<&str> = first.left_out_ignore_files().iter().map(|at| first.entries[*at].path.as_str()).collect();
    assert_eq!(found, ["out/.gitignore"]);
    let again = cache.read(&path, Format::Sha1).unwrap();
    assert!(std::ptr::eq(first.left_out_ignore_files(), again.left_out_ignore_files()));
}
