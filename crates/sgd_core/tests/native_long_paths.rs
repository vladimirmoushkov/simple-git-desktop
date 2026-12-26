//! Paths of any length in the index. libgit2 wrote no entry that is longer than its buffer of 8,192 bytes, and gave no
//! reason; Git has no such limit.

mod common;

use common::Sandbox;
use std::path::Path;

/// A path of so many bytes, in folders of fifty letters.
fn path(length: usize) -> String {
    let mut path = format!("{}/", "p".repeat(50)).repeat(length / 51);
    path.truncate(length.saturating_sub(2));
    while path.len() < length {
        path.push('z');
    }
    path
}

fn add(folder: &Path, paths: &[String]) {
    let blob = common::run_input(folder, "one\n", &["hash-object", "-w", "--stdin"]);
    let lines: String = paths.iter().map(|path| format!("100644 {} 0\t{path}\n", blob.trim())).collect();
    common::run_input(folder, &lines, &["update-index", "--index-info"]);
}

fn stage_new(folder: &Path) -> anyhow::Result<()> {
    let engine = common::native(Vec::new());
    let place = engine.open(folder)?;
    let mut changes = engine.status(&place)?.changes;
    changes.retain(|change| change.path == "new");
    assert_eq!(changes.len(), 1);
    engine.stage(&place, &changes)
}

/// The lengths around libgit2's buffer, and far beyond it.
#[test]
fn an_index_entry_can_be_as_long_as_git_writes_it() {
    let mut cases = 0;
    let far: &[&[usize]] = &[&[8_000], &[8_110, 8_120, 8_130, 8_140, 8_180, 8_192], &[16_000], &[40_000, 70, 9_000]];
    for (version, all) in [("2", far), ("4", &[&[4_000, 4_095, 300]])] {
        for lengths in all {
            let sandbox = Sandbox::new("long_paths");
            let folder = with_paths(&sandbox, version, lengths);
            stage_new(&folder).unwrap_or_else(|error| panic!("version {version}, {lengths:?}: {error:#}"));
            let ours = common::run(&folder, &["ls-files", "--stage", "--debug"]);
            let index = std::fs::read(folder.join(".git/index")).unwrap();
            assert_eq!(index[7].to_string(), version);
            assert_eq!(ours.matches("\tnew").count(), 1);
            // Git writes the same entries to the same index
            common::run(&folder, &["rm", "--cached", "--quiet", "new"]);
            common::run(&folder, &["add", "new"]);
            assert_eq!(ours, common::run(&folder, &["ls-files", "--stage", "--debug"]), "{version}, {lengths:?}");
            common::run(&folder, &["fsck"]);
            cases += 1;
        }
    }
    println!("EVIDENCE|long paths|{cases} cases");
    assert_eq!(cases, 5);
}

/// Version 4 writes a path as what differs from the one before, so a small file can hold very long ones: libgit2 takes none
/// that is longer than 4,095 bytes there. Git does. It is refused with nothing changed, and what the message says helps.
#[test]
fn a_longer_path_in_a_version_4_index_is_refused() {
    let sandbox = Sandbox::new("long_paths_4");
    let folder = with_paths(&sandbox, "4", &[4_096]);
    let index = std::fs::read(folder.join(".git/index")).unwrap();
    let error = stage_new(&folder).unwrap_err();
    let said = format!("{error:#}");
    println!("EVIDENCE|{said}");
    assert!(said.contains("4,095 bytes") && said.contains("version 4") && !said.contains("damaged"), "{said}");
    assert!(said.contains("`git update-index --index-version 2`"), "{said}");
    assert_eq!(index, std::fs::read(folder.join(".git/index")).unwrap());
    assert!(!folder.join(".git/index.lock").exists());
    let entries = common::run(&folder, &["ls-files", "--stage"]);
    common::run(&folder, &["update-index", "--index-version", "2"]);
    assert_eq!(entries, common::run(&folder, &["ls-files", "--stage"]));
    stage_new(&folder).unwrap();
    assert!(common::run(&folder, &["ls-files", "--stage"]).contains("\tnew"));
}

/// A repository with these paths in the index, and a file `new` that is not in it.
fn with_paths(sandbox: &Sandbox, version: &str, lengths: &[usize]) -> std::path::PathBuf {
    let folder = sandbox.init("work");
    common::run(&folder, &["config", "index.version", version]);
    let paths: Vec<String> = lengths.iter().map(|length| path(*length)).collect();
    assert!(paths.iter().zip(lengths).all(|(path, length)| path.len() == *length));
    add(&folder, &paths);
    sandbox.write(&folder, "new", "new\n");
    folder
}
