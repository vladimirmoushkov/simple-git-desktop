//! An index or a commit that has a name with an empty part (Git writes none) is refused by name: whoever reads it says so, and
//! nothing is changed.

mod common;

use common::{Sandbox, run};
use sgd_core::{
    BlameAt, BlameIgnored, BlameRequest, Cancel, Change, DiscardList, FileText, GrepPlace, GrepRequest, PatternKind,
    RepositoryLocation,
};
use sha1::Digest;
use std::path::{Path, PathBuf};

/// A repository with a commit, a change to stage and a second worktree, whose index has the same files.
fn repository(sandbox: &Sandbox, name: &str, format: &str) -> (PathBuf, PathBuf) {
    let (repo, linked) = (sandbox.path(&[name]), sandbox.path(&[&format!("{name}-linked")]));
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
    for name in ["a-/b", "c", "d"] {
        sandbox.write(&repo, name, name);
    }
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-qm", "first"]);
    run(&repo, &["worktree", "add", "-q", "-b", "side", linked.to_str().unwrap()]);
    sandbox.write(&repo, "c", "to stage");
    (repo, linked)
}

/// The index at `path`, in `version`, with `a//b` for `a-/b` and the checksum that belongs to it.
fn spoil(folder: &Path, path: &Path, version: u32) -> Vec<u8> {
    run(folder, &["update-index", "--index-version", &version.to_string()]);
    let mut bytes = std::fs::read(path).unwrap();
    let ids = if run(folder, &["rev-parse", "--show-object-format"]).trim() == "sha1" { 20 } else { 32 };
    bytes.truncate(bytes.len() - ids);
    let at = bytes.windows(4).position(|part| part == b"a-/b").expect("the name");
    bytes[at + 1] = b'/';
    let sum = if ids == 20 { sha1::Sha1::digest(&bytes).to_vec() } else { sha2::Sha256::digest(&bytes).to_vec() };
    bytes.extend(sum);
    std::fs::write(path, &bytes).unwrap();
    bytes
}

#[test]
fn an_index_with_an_invalid_name_is_refused_by_whoever_reads_it() {
    let sandbox = Sandbox::new("invalid_name_index");
    for (format, version) in [("sha1", 2), ("sha1", 4), ("sha256", 2), ("sha256", 4)] {
        let (repo, linked) = repository(&sandbox, &format!("{format}-{version}"), format);
        let cancel = Cancel::new();
        // (one that has read the index before, and holds what it has read)
        let engine = common::native([]);
        let here = engine.open(&repo).unwrap();
        let there = engine.open(&linked).unwrap();
        let changes = engine.status(&here).unwrap().changes;
        assert_eq!(changes.iter().map(|change| &change.path[..]).collect::<Vec<_>>(), ["c"]);
        assert!(engine.status(&there).unwrap().changes.is_empty());
        let handle = git2::Repository::open(&repo).unwrap();
        let mut held = handle.index().unwrap();
        assert_eq!(held.len(), 3);

        let other = linked.join("d");
        std::fs::write(&other, "changed there").unwrap();
        for (folder, location) in [(&repo, &here), (&linked, &there)] {
            let what = format!("{format}, version {version}, {}", folder.display());
            let index = location.git_directory.join("index");
            let bytes = spoil(folder, &index, version);
            let refused = |way: &str, answer: anyhow::Result<()>| {
                let said = answer.expect_err(&format!("{what}: {way}")).to_string();
                assert!(said.contains("invalid name"), "{what}: {way}: {said}");
                assert_eq!(std::fs::read(&index).unwrap(), bytes, "{what}: {way}: the index is as it was");
                assert!(!location.git_directory.join("index.lock").exists(), "{what}: {way}");
            };
            refused("the status", engine.status(location).map(drop));
            refused("the status of another program", common::native([]).status(location).map(drop));
            let changed = Change { path: if folder == &repo { "c" } else { "d" }.into(), ..changes[0].clone() };
            let changed = std::slice::from_ref(&changed);
            refused("stage", engine.stage(location, changed));
            refused("unstage", engine.unstage(location, changed));
            refused("stash", engine.stash(location, None, false, &cancel).map(drop));
            refused("discard", engine.discard_preview(location, changed, DiscardList::Unstaged).map(drop));
            let branch = if folder == &repo { "new" } else { "other" };
            run(&repo, &["branch", branch]);
            refused("switch", engine.switch_noticing(location, branch, None, &cancel).map(drop));
            let found = engine.grep(location, &search(), &cancel, &mut |_| ());
            found.expect_err(&format!("{what}: the search"));
            // what the refusal says helps
            std::fs::remove_file(&index).unwrap();
            run(folder, &["reset", "-q"]);
            assert_eq!(names(&engine, location), [changed[0].path.clone()], "{what}");
        }
        // libgit2's reader, in a handle that had read the index before
        spoil(&repo, &here.git_directory.join("index"), version);
        assert!(held.read(true).is_err(), "{format}, version {version}");
    }
}

fn search() -> GrepRequest {
    GrepRequest {
        pattern: "a".into(),
        kind: PatternKind::Plain,
        ignore_case: false,
        whole_words: false,
        place: GrepPlace::Checkout { new_files: false },
        paths: Vec::new(),
        limits: Default::default(),
    }
}

fn names(engine: &sgd_core::Git, location: &RepositoryLocation) -> Vec<String> {
    engine.status(location).unwrap().changes.into_iter().map(|change| change.path).collect()
}

/// A commit on top of HEAD, which has `name` and `c`, both with the content of HEAD's `c`.
fn commit_with(name: &str, sandbox: &Sandbox, repo: &Path) -> String {
    let id = run(repo, &["rev-parse", "HEAD:c"]);
    let raw: Vec<u8> =
        (0..id.trim().len() / 2).map(|at| u8::from_str_radix(&id[2 * at..2 * at + 2], 16).unwrap()).collect();
    let file = sandbox.path(&["tree"]);
    std::fs::write(&file, [format!("100644 {name}\0").as_bytes(), &raw, b"100644 c\0", &raw].concat()).unwrap();
    let tree = run(repo, &["hash-object", "-t", "tree", "-w", "--literally", file.to_str().unwrap()]);
    run(repo, &["commit-tree", tree.trim(), "-p", "HEAD", "-m", "second"]).trim().to_string()
}

/// A name that only HEAD has is refused as well.
#[test]
fn a_last_commit_with_an_invalid_name_is_refused_with_the_name() {
    let sandbox = Sandbox::new("invalid_name_commit");
    for format in ["sha1", "sha256"] {
        let (repo, _) = repository(&sandbox, format, format);
        let commit = commit_with("a//b", &sandbox, &repo);
        // (one that compared the index with the commit before)
        let engine = common::native([]);
        let location = engine.open(&repo).unwrap();
        assert_eq!(names(&engine, &location), ["c"]);
        run(&repo, &["update-ref", "HEAD", &commit]);
        let index = std::fs::read(repo.join(".git/index")).unwrap();
        for engine in [&engine, &common::native([])] {
            let status = engine.status(&location).expect_err(format).to_string();
            let stash = engine.stash(&location, None, false, &Cancel::new()).expect_err(format).to_string();
            for said in [status, stash] {
                assert!(said.contains("the last commit has a file with an invalid name, 'a//b'"), "{format}: {said}");
            }
        }
        assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index, "{format}: the index is as it was");
        assert!(!repo.join(".git/index.lock").exists(), "{format}");
        assert_eq!(std::fs::read_to_string(repo.join("c")).unwrap(), "to stage", "{format}");
        assert!(run(&repo, &["stash", "list"]).is_empty(), "{format}");
    }
}

/// What only Windows can't have as a file is shown there, too, when a commit has it: nothing is looked for on the disk.
#[test]
fn a_commit_shows_its_file_whatever_the_system_says_to_its_name() {
    let sandbox = Sandbox::new("invalid_name_shown");
    let (repo, _) = repository(&sandbox, "shown", "sha1");
    let engine = common::native([]);
    let location = engine.open(&repo).unwrap();
    for name in ["C:", "a\\b"] {
        let commit = commit_with(name, &sandbox, &repo);
        let text = engine.file_text(&location, name, Some(&commit), &Cancel::new()).unwrap();
        assert_eq!(text, FileText::Text(b"c".to_vec()), "{name}");
        let request = BlameRequest {
            path: name.into(),
            at: BlameAt::Commit(commit),
            ignore_whitespace: false,
            lines: None,
            ignored: BlameIgnored::AsGit,
        };
        assert_eq!(engine.blame(&location, &request, &mut |_| (), &Cancel::new()).unwrap().text, b"c", "{name}");
    }
}

/// What is put into the index has to be read again: an undo that would bring the name back is refused before HEAD moves.
#[test]
fn an_undo_to_a_commit_with_an_invalid_name_changes_nothing() {
    let sandbox = Sandbox::new("invalid_name_undo");
    for format in ["sha1", "sha256"] {
        let (repo, _) = repository(&sandbox, format, format);
        let first = commit_with("a//b", &sandbox, &repo);
        let second = run(&repo, &["commit-tree", "HEAD^{tree}", "-p", &first, "-m", "third"]);
        run(&repo, &["update-ref", "HEAD", second.trim()]);
        let engine = common::native([]);
        let location = engine.open(&repo).unwrap();
        assert_eq!(names(&engine, &location), ["c"], "{format}");
        let index = std::fs::read(repo.join(".git/index")).unwrap();
        let said = engine.undo_commit(&location, "main", second.trim()).expect_err(format).to_string();
        assert!(said.contains("invalid path: 'a//b'"), "{format}: {said}");
        assert_eq!(run(&repo, &["rev-parse", "HEAD"]), second, "{format}");
        assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index, "{format}: the index is as it was");
        assert!(!repo.join(".git/index.lock").exists(), "{format}");
        assert_eq!(names(&engine, &location), ["c"], "{format}");
    }
}
