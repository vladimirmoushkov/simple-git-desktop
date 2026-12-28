//! `refs/replace/*` for objects that this repository does not have, as a fetch from a repository with more history leaves
//! them: Git shows the same as without them, and the built-in engine reads the repository. As soon as one of those objects
//! is there, the reads are refused by name, as before: libgit2 does not follow replacements.

mod common;

use common::{Sandbox, native, run};
use sgd_core::{DiffKind, DiffRequest, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

/// Every read the app makes of a repository, as text; a refusal is its message.
fn reads(git: &Git, at: &RepositoryLocation) -> Vec<(&'static str, Result<String, String>)> {
    fn text<T: std::fmt::Debug>(read: anyhow::Result<T>) -> Result<String, String> {
        read.map(|found| format!("{found:?}")).map_err(|error| format!("{error:#}"))
    }
    let request = |path: &str, kind, commit: Option<&str>| DiffRequest {
        directory: at.command_directory().to_path_buf(),
        path: path.into(),
        old_path: None,
        kind,
        commit: commit.map(str::to_string),
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    };
    let head = run(at.command_directory(), &["rev-parse", "HEAD"]).trim().to_string();
    vec![
        (
            "status",
            git.status(at)
                .map_err(|e| format!("{e:#}"))
                .map(|s| format!("{:?} {:?} {:?}", s.head, s.branch, s.changes)),
        ),
        ("history", text(git.history_page(at, "HEAD", 0, 50).map(|page| page.items))),
        ("history of a branch", text(git.history_page(at, "side", 0, 50).map(|page| page.items))),
        ("commit files", text(git.commit_files(at, &head, None))),
        ("branches", text(git.branches(at))),
        (
            "stashes",
            text(git.stashes(at).map(|list| {
                list.into_iter().map(|stash| (stash.id, stash.subject, stash.created)).collect::<Vec<_>>()
            })),
        ),
        ("messages", text(git.read_messages(at, std::slice::from_ref(&head), &sgd_core::Cancel::new()))),
        ("a commit's patch", text(git.patch(at, &request("a.txt", DiffKind::Commit, Some(&head))))),
        ("an unstaged patch", text(git.patch(at, &request("a.txt", DiffKind::Worktree, None)))),
    ]
}

/// What [`reads`] gives, read by Git alone.
fn reads_of_git(repo: &Path) -> Vec<(&'static str, String)> {
    use common::oracle;
    let head = oracle::id(repo, "HEAD").expect("a commit");
    let status = oracle::workspace_status(repo).expect("status");
    let patch = |kind, commit: Option<&str>| {
        let request = DiffRequest {
            directory: repo.to_path_buf(),
            path: "a.txt".into(),
            old_path: None,
            kind,
            commit: commit.map(str::to_string),
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let lines = oracle::patch(&request).expect("a patch");
        assert!(!lines.is_empty(), "Git shows a patch");
        format!("{lines:?}")
    };
    let history = |branch| format!("{:?}", oracle::log(repo, &["--max-count=50", branch]).expect("log"));
    let messages = oracle::messages(repo, std::slice::from_ref(&head)).expect("the message");
    vec![
        ("status", format!("{:?} {:?} {:?}", status.head, status.branch, status.changes)),
        ("history", history("HEAD")),
        ("history of a branch", history("side")),
        ("commit files", format!("{:?}", oracle::commit_files(repo, &head, None).expect("the files"))),
        ("branches", format!("{:?}", oracle::branches(repo))),
        ("stashes", format!("{:?}", oracle::stashes(repo))),
        ("messages", format!("{messages:?}")),
        ("a commit's patch", patch(DiffKind::Commit, Some(&head))),
        ("an unstaged patch", patch(DiffKind::Worktree, None)),
    ]
}

/// `main` with two commits and `side` with one of its own, a stash, and an unstaged change.
fn repository(sandbox: &Sandbox, options: &[&str]) -> PathBuf {
    let repo = sandbox.path(&["repo"]);
    let mut args = vec!["init", "--quiet", "--initial-branch=main"];
    args.extend(options);
    args.push(repo.to_str().unwrap());
    run(&sandbox.root, &args);
    for (key, value) in [("user.name", "A"), ("user.email", "a@example.com"), ("core.autocrlf", "false")] {
        run(&repo, &["config", key, value]);
    }
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    run(&repo, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(&repo, "b.txt", "side\n");
    sandbox.commit(&repo, "beside");
    run(&repo, &["switch", "--quiet", "main"]);
    sandbox.write(&repo, "a.txt", "two\n");
    sandbox.commit(&repo, "second");
    sandbox.write(&repo, "a.txt", "stashed\n");
    run(&repo, &["stash", "push", "--quiet"]);
    sandbox.write(&repo, "a.txt", "changed\n");
    repo
}

/// `count` replacements of objects that are not there, by HEAD's commit.
fn replace_absent(repo: &Path, count: usize) {
    let head = run(repo, &["rev-parse", "HEAD"]).trim().to_string();
    let width = head.len();
    let lines: String = (1..=count).map(|number| format!("create refs/replace/{number:0width$x} {head}\n")).collect();
    common::run_input(repo, &lines, &["update-ref", "--stdin"]);
}

fn all_as_git(label: &str, repo: &Path) {
    let wanted = reads_of_git(repo);
    let engine = native([]);
    let found = reads(&engine, &engine.open(repo).unwrap());
    assert_eq!(wanted.len(), found.len(), "{label}");
    for ((name, wanted), (_, found)) in wanted.iter().zip(&found) {
        assert_eq!(Ok(wanted), found.as_ref(), "{label}: {name}");
    }
    assert!(engine.cli_attempts().is_empty(), "{label}: {:?}", engine.cli_attempts());
}

/// The reads that go through replaced objects in Git are refused, and say why.
fn all_refused(label: &str, repo: &Path) {
    let engine = native([]);
    for (name, found) in reads(&engine, &engine.open(repo).unwrap()) {
        if name == "branches" {
            continue; // (a list of names and ids)
        }
        let said = found.expect_err(&format!("{label}: {name}"));
        assert!(said.contains("replace"), "{label}: {name}: {said}");
    }
}

const FORMATS: [&[&str]; 3] = [&[], &["--object-format=sha256"], &["--ref-format=reftable"]];

#[test]
fn replacements_of_objects_that_are_not_here_change_no_read() {
    for options in FORMATS {
        let sandbox = Sandbox::new("replaced_absent");
        let repo = repository(&sandbox, options);
        all_as_git(&format!("{options:?}, none"), &repo);
        replace_absent(&repo, 3);
        assert_eq!(run(&repo, &["replace", "--list"]).lines().count(), 3);
        all_as_git(&format!("{options:?}, three"), &repo);
        run(&repo, &["pack-refs", "--all"]);
        all_as_git(&format!("{options:?}, three packed"), &repo);
    }
}

#[test]
fn a_replacement_of_an_object_that_is_here_is_refused() {
    for options in FORMATS {
        for packed in [false, true] {
            let label = format!("{options:?}, packed {packed}");
            let sandbox = Sandbox::new("replaced_here");
            let repo = repository(&sandbox, options);
            replace_absent(&repo, 3);
            run(&repo, &["replace", "side", "HEAD"]);
            if packed {
                run(&repo, &["repack", "-adq"]);
                run(&repo, &["pack-refs", "--all"]);
            }
            all_refused(&label, &repo);
            run(&repo, &["replace", "-d", "side"]);
            all_as_git(&label, &repo);
        }
        // what Git knows without having it
        let sandbox = Sandbox::new("replaced_empty");
        let repo = repository(&sandbox, options);
        let empty = common::run_input(&repo, "", &["hash-object", "-t", "tree", "--stdin"]);
        run(&repo, &["update-ref", &format!("refs/replace/{}", empty.trim()), "HEAD^{tree}"]);
        all_refused(&format!("{options:?}, the empty tree"), &repo);
    }
}

/// The engine keeps its handle: an object that arrives later, in a pack too, is seen by the next read.
#[test]
fn an_object_that_arrives_later_is_found_by_the_same_engine() {
    for in_a_pack in [false, true] {
        let sandbox = Sandbox::new("replaced_later");
        let repo = repository(&sandbox, &[]);
        let id = common::run_input(&repo, "later\n", &["hash-object", "--stdin"]).trim().to_string();
        run(&repo, &["update-ref", &format!("refs/replace/{id}"), &format!("{}:a.txt", "HEAD")]);
        let engine = native([]);
        let at = engine.open(&repo).unwrap();
        engine.status(&at).expect("not here yet");
        engine.history_page(&at, "HEAD", 0, 50).expect("not here yet");
        common::run_input(&repo, "later\n", &["hash-object", "-w", "--stdin"]);
        if in_a_pack {
            common::run_input(&repo, &format!("{id}\n"), &["pack-objects", "-q", ".git/objects/pack/pack"]);
            run(&repo, &["prune-packed", "-q"]);
        }
        for said in [
            format!("{:#}", engine.status(&at).expect_err("here now")),
            format!("{:#}", engine.history_page(&at, "HEAD", 0, 50).expect_err("here now")),
        ] {
            assert!(said.contains("replace"), "in a pack {in_a_pack}: {said}");
        }
    }
}

/// A missing commit that the history goes through is there for Git, by its replacement. The engine says that it cannot
/// read it, and does not show a history that ends early.
#[test]
fn a_missing_parent_with_a_replacement_is_an_error_and_no_shorter_history() {
    let sandbox = Sandbox::new("replaced_parent");
    let repo = repository(&sandbox, &[]);
    let (head, first) = (run(&repo, &["rev-parse", "HEAD"]), run(&repo, &["rev-parse", "HEAD~1"]));
    let tree = run(&repo, &["rev-parse", "HEAD^{tree}"]);
    let missing = "12345678".repeat(5);
    run(&repo, &["update-ref", &format!("refs/replace/{missing}"), first.trim()]);
    let text = format!(
        "tree {}\nparent {missing}\nauthor A <a@example.com> 1700000000 +0000\ncommitter A <a@example.com> 1700000000 +0000\n\n\
         on a missing one\n",
        tree.trim()
    );
    let id = common::run_input(&repo, &text, &["hash-object", "-t", "commit", "-w", "--stdin", "--literally"]);
    run(&repo, &["update-ref", "refs/heads/main", id.trim(), head.trim()]);
    assert_eq!(common::oracle::log(&repo, &["HEAD"]).unwrap().len(), 2);
    let engine = native([]);
    let at = engine.open(&repo).unwrap();
    let found = engine.history_page(&at, "HEAD", 0, 50);
    assert!(found.is_err(), "{found:?}");
    let found = engine.commit_files(&at, id.trim(), None);
    assert!(found.is_err(), "{found:?}");
}

/// Up to a thousand entries are looked up.
#[test]
fn more_than_a_thousand_replacements_are_refused_without_looking() {
    let sandbox = Sandbox::new("replaced_many");
    let repo = repository(&sandbox, &[]);
    replace_absent(&repo, 1000);
    run(&repo, &["pack-refs", "--all"]);
    all_as_git("1000", &repo);
    run(&repo, &["update-ref", &format!("refs/replace/{}", "f".repeat(40)), "HEAD"]);
    all_refused("1001", &repo);
}
