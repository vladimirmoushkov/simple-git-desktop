//! What the engine keeps of an index it has read, beside the real Git: after another write the status, the comparison and the
//! stash go by the new index, also when it has the length and the write time of the one before.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, DiffKind, DiffRequest, Git, RepositoryLocation};
use std::path::Path;

/// `a.txt` and `b.txt`, both changed in the folder.
fn repo(sandbox: &Sandbox, name: &str) -> std::path::PathBuf {
    let repo = sandbox.init(name);
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.write(&repo, "b.txt", "b\n");
    sandbox.commit(&repo, "one");
    sandbox.write(&repo, "a.txt", "changed\n");
    sandbox.write(&repo, "b.txt", "changed\n");
    repo
}

fn rows(git: &Git, location: &RepositoryLocation) -> Vec<String> {
    let status = git.status(location).unwrap();
    status
        .changes
        .iter()
        .map(|change| format!("{}{} {}", change.index_code, change.worktree_code, change.path))
        .collect()
}

/// `M  a.txt` as the engine's codes have it: `M. a.txt`.
fn rows_of_git(repo: &Path) -> Vec<String> {
    let said = run(repo, &["status", "--porcelain", "--untracked-files=all", "-z"]);
    let rows = said.split('\0').filter(|row| !row.is_empty());
    rows.map(|row| format!("{}{}", row[..2].replace(' ', "."), &row[2..])).collect()
}

/// Another program writes the index: `b.txt` is staged in place of `a.txt`. The file gets the length and the write time of the
/// index before.
fn write_alike(repo: &Path, options: &[&str]) {
    let index = repo.join(".git/index");
    let before = std::fs::metadata(&index).unwrap();
    let git = |args: &[&str]| run(repo, &[options, args].concat());
    git(&["reset", "-q", "--", "a.txt"]);
    git(&["add", "b.txt"]);
    let file = std::fs::File::options().write(true).open(&index).unwrap();
    file.set_modified(before.modified().unwrap()).unwrap();
    drop(file);
    assert_eq!(std::fs::metadata(&index).unwrap().len(), before.len(), "the fixture");
}

fn request(repo: &Path, path: &str, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: repo.into(),
        path: path.into(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

fn comparison(git: &Git, location: &RepositoryLocation, repo: &Path, path: &str, kind: DiffKind) -> String {
    format!("{:?}", git.patch(location, &request(repo, path, kind)).unwrap())
}

#[test]
fn an_index_of_the_same_length_and_time_is_read_again() {
    let sandbox = Sandbox::new("index_kept");
    for (name, options) in [("checksum", &[][..]), ("none", &["-c", "index.skipHash=true"])] {
        let repo = repo(&sandbox, name);
        run(&repo, &[options, &["add", "a.txt"]].concat());
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        assert_eq!(rows(&git, &location), ["M. a.txt", ".M b.txt"], "{name}");
        write_alike(&repo, options);
        let expected = rows_of_git(&repo);
        assert_eq!(expected, [".M a.txt", "M. b.txt"], "{name}: Git");
        assert_eq!(rows(&git, &location), expected, "{name}: the status");
        assert_eq!(comparison(&git, &location, &repo, "a.txt", DiffKind::Index), "[]", "{name}: a.txt is not staged");
        let theirs = common::oracle::patch(&request(&repo, "b.txt", DiffKind::Index)).unwrap();
        let theirs = format!("{theirs:?}");
        assert!(theirs.contains("changed"), "{theirs}");
        assert_eq!(comparison(&git, &location, &repo, "b.txt", DiffKind::Index), theirs, "{name}: b.txt is staged");
    }
}

/// With `index.skipHash` every index ends with the same zeros. Nothing is alike here but that.
#[test]
fn an_index_without_a_checksum_is_read_again() {
    let sandbox = Sandbox::new("index_kept_zeros");
    let repo = repo(&sandbox, "repo");
    run(&repo, &["config", "index.skipHash", "true"]);
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    for args in [
        &["add", "a.txt"][..],
        &["add", "b.txt"],
        &["reset", "-q", "--", "a.txt"],
        &["rm", "-q", "--cached", "b.txt"],
        &["reset", "-q"],
        &["add", "-A"],
    ] {
        run(&repo, args);
        assert_eq!(rows(&git, &location), rows_of_git(&repo), "after git {args:?}");
    }
}

/// The stash saves what the status names.
#[test]
fn a_stash_saves_what_the_new_index_has() {
    let sandbox = Sandbox::new("index_kept_stash");
    for (name, options) in [("checksum", &[][..]), ("none", &["-c", "index.skipHash=true"])] {
        let copies = ["ours", "git"].map(|who| {
            let repo = repo(&sandbox, &format!("{name}_{who}"));
            run(&repo, &[options, &["add", "a.txt"]].concat());
            repo
        });
        let git = common::native([]);
        let location = git.open(&copies[0]).unwrap();
        rows(&git, &location);
        for repo in &copies {
            write_alike(repo, options);
            // b.txt goes back to what is committed: it differs from HEAD in the index alone
            sandbox.write(repo, "b.txt", "b\n");
        }
        git.stash(&location, None, false, &Cancel::new()).unwrap();
        run(&copies[1], &["stash", "-q"]);
        for what in ["stash@{0}^{tree}", "stash@{0}^2^{tree}"] {
            let [ours, theirs] = copies.each_ref().map(|repo| run(repo, &["rev-parse", what]));
            assert_eq!(ours, theirs, "{name}: {what}");
        }
        let [ours, theirs] = copies.each_ref().map(|repo| rows_of_git(repo));
        assert_eq!(ours, theirs, "{name}: what is left");
    }
}

/// As it comes: writes one after the other, a status after each, by the engine that wrote and by another one that read before.
#[test]
fn a_status_after_each_of_many_quick_writes_is_the_new_one() {
    let sandbox = Sandbox::new("index_kept_quick");
    let repo = repo(&sandbox, "repo");
    let (git, other) = (common::native([]), common::native([]));
    let location = git.open(&repo).unwrap();
    let there = other.open(&repo).unwrap();
    for round in 0..150 {
        for staged in [true, false] {
            let row = git.status(&location).unwrap().changes.into_iter().find(|change| change.path == "a.txt").unwrap();
            if staged {
                git.stage(&location, &[row]).unwrap();
            } else {
                git.unstage(&location, &[row]).unwrap();
            }
            let expected = [if staged { "M. a.txt" } else { ".M a.txt" }, ".M b.txt"];
            assert_eq!(rows(&git, &location), expected, "round {round}: the engine that wrote");
            assert_eq!(rows(&other, &there), expected, "round {round}: another engine");
        }
    }
}

/// `Repository::read_index` answers with the file as it is now, whatever the repository read before and however alike the two
/// files are; what asks the repository for its index afterwards gets the same one.
#[test]
fn the_index_that_is_read_anew_is_the_repositorys_from_then_on() {
    let sandbox = Sandbox::new("index_kept_anew");
    for (name, options) in [("checksum", &[][..]), ("none", &["-c", "index.skipHash=true"])] {
        let folder = repo(&sandbox, name);
        run(&folder, &["config", "core.ignorecase", "true"]);
        run(&folder, &[options, &["add", "a.txt"]].concat());
        let repo = git2::Repository::open(&folder).unwrap();
        let head = repo.head().unwrap().peel_to_tree().unwrap();
        let staged = |index: &git2::Index| -> Vec<String> {
            let diff = repo.diff_tree_to_index(Some(&head), Some(index), None).unwrap();
            diff.deltas().map(|delta| delta.new_file().path().unwrap().display().to_string()).collect()
        };
        let before = repo.index().unwrap();
        assert_eq!(staged(&before), ["a.txt"], "{name}");
        write_alike(&folder, options);
        let now = repo.read_index().unwrap();
        assert_eq!(staged(&now), ["b.txt"], "{name}: read anew");
        assert_eq!(staged(&repo.index().unwrap()), ["b.txt"], "{name}: the repository's");
        assert_eq!(staged(&before), ["a.txt"], "{name}: what was handed out before");
        // the settings of the repository count for it, as for the one that `index` reads
        assert!(now.get_path(Path::new("A.TXT"), 0).is_some(), "{name}: core.ignorecase");
        std::fs::remove_file(folder.join(".git/index")).unwrap();
        assert_eq!(repo.read_index().unwrap().len(), 0, "{name}: no file");
        std::fs::write(folder.join(".git/index"), "not an index").unwrap();
        assert!(repo.read_index().is_err(), "{name}: a damaged file");
        assert!(repo.index().is_err(), "{name}: a damaged file is not forgotten");
    }
}
