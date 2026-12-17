//! What a clone leaves in its repository besides the files, compared with the installed Git's own clone: the reflogs (which
//! references have one, and what each says), an empty server repository, and a server whose HEAD names no branch. The
//! server is a local repository; no network.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 1] = [("GIT_CONFIG_NOSYSTEM", "1")];

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Every reflog file of a repository, as `name: message of each entry (old and new id)`; who wrote it is left out.
fn reflogs(clone: &Path) -> Vec<String> {
    let logs = clone.join(".git").join("logs");
    let mut found = Vec::new();
    let mut stack = vec![logs.clone()];
    while let Some(folder) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = text(path.strip_prefix(&logs).unwrap());
            let body = std::fs::read_to_string(&path).unwrap();
            let entries: Vec<String> = body
                .lines()
                .map(|line| {
                    let (head, message) = line.split_once('\t').unwrap_or((line, ""));
                    let ids: Vec<&str> = head.split(' ').take(2).collect();
                    format!("{} {} {message}", ids[0], ids[1])
                })
                .collect();
            found.push(format!("{name}: {}", entries.join(" | ")));
        }
    }
    found.sort();
    found
}

fn serve(sandbox: &Sandbox) -> PathBuf {
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    run(&server, &["tag", "-a", "v1", "-m", "annotated"]);
    run(&server, &["branch", "topic"]);
    server
}

fn both(sandbox: &Sandbox, server: &Path, tag: &str) -> (PathBuf, PathBuf) {
    let oracle = sandbox.path(&[&format!("oracle-{tag}")]);
    run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(server), &text(&oracle)]);
    let ours = sandbox.path(&[&format!("ours-{tag}")]);
    native().clone_repository(&text(server), &ours, &Cancel::new(), None).unwrap();
    (oracle, ours)
}

#[test]
fn the_reflogs_of_a_clone_are_gits() {
    let sandbox = Sandbox::new("clone_shape_logs");
    let server = serve(&sandbox);
    let (oracle, ours) = both(&sandbox, &server, "logs");
    let (theirs, mine) = (reflogs(&oracle), reflogs(&ours));
    // the same files with the same messages, and the same ids (both write the same commit)
    let url_free = |lines: &[String]| -> Vec<String> {
        lines.iter().map(|line| line.split("clone: from").next().unwrap().to_string() + "clone: from").collect()
    };
    assert_eq!(url_free(&theirs), url_free(&mine), "Git: {theirs:#?}\nours: {mine:#?}");
    assert!(mine.iter().any(|line| line.starts_with("HEAD:") && line.contains("clone: from")), "{mine:#?}");
    assert!(mine.iter().any(|line| line.starts_with("refs/remotes/origin/HEAD:")), "{mine:#?}");
    assert!(!mine.iter().any(|line| line.contains("storing head") || line.contains("storing tag")), "{mine:#?}");
}

#[test]
fn an_empty_server_repository_gives_an_unborn_branch_with_its_settings_and_git_s_notice() {
    let sandbox = Sandbox::new("clone_shape_empty");
    let server = sandbox.init("server");
    let oracle = sandbox.path(&["oracle"]);
    run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(&oracle)]);
    let ours = sandbox.path(&["ours"]);
    let (_, notes) = native().clone_repository_noticing(&text(&server), &ours, None, &Cancel::new(), None).unwrap();
    for key in ["branch.main.remote", "branch.main.merge"] {
        assert_eq!(run(&ours, &["config", "--get", key]), run(&oracle, &["config", "--get", key]), "{key}");
    }
    assert_eq!(run(&ours, &["symbolic-ref", "HEAD"]), run(&oracle, &["symbolic-ref", "HEAD"]));
    assert!(notes.iter().any(|note| note.contains("You appear to have cloned an empty repository")), "{notes:?}");
    assert!(reflogs(&ours).is_empty(), "{:?}", reflogs(&ours));
}

/// A server whose HEAD names a branch that is not there. Git with protocol 0 (the engine's) takes the branch of the default
/// name if the server has it (checked out, with its settings, no `origin/HEAD`), else it checks nothing out, keeps its unborn
/// default branch, gives that the settings and warns. The clone's HEAD, branch settings, files, remote-tracking references
/// and reflogs are Git's in both cases.
#[test]
fn a_server_head_that_names_no_branch_is_guessed_as_git_with_protocol_0_guesses() {
    // (the server's only branch, whether the default branch `main` is there)
    for (name, branch) in [("clone_shape_nohead_main", "main"), ("clone_shape_nohead_other", "dev")] {
        let sandbox = Sandbox::new(name);
        let server = serve(&sandbox);
        if branch != "main" {
            run(&server, &["branch", "-m", "main", branch]);
        }
        run(&server, &["symbolic-ref", "HEAD", "refs/heads/gone"]);
        let oracle = sandbox.path(&["oracle"]);
        let output = run_with(
            &NO_SYSTEM,
            &sandbox.root,
            &["-c", "protocol.version=0", "clone", "--quiet", "--no-hardlinks", &text(&server), &text(&oracle)],
        );
        drop(output);
        let ours = sandbox.path(&["ours"]);
        let (_, notes) = native().clone_repository_noticing(&text(&server), &ours, None, &Cancel::new(), None).unwrap();
        let git = |clone: &Path, args: &[&str]| {
            let mut all = vec!["-c", "core.quotepath=off"];
            all.extend_from_slice(args);
            run_with(&NO_SYSTEM, clone, &all)
        };
        let state = |clone: &Path| {
            (
                git(clone, &["symbolic-ref", "HEAD"]),
                git(clone, &["config", "--get-regexp", "^branch\\."]),
                git(clone, &["ls-files"]),
                git(clone, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]),
                clone.join("a.txt").exists(),
                reflogs(clone),
            )
        };
        let (mine, theirs) = (state(&ours), state(&oracle));
        assert_eq!(mine, theirs, "{name}");
        assert_eq!(
            notes.iter().any(|note| note.contains("remote HEAD refers to nonexistent ref")),
            branch != "main",
            "{name}: {notes:?}"
        );
        assert_eq!(mine.4, branch == "main", "{name}");
        assert!(
            run(&ours, &["for-each-ref", "refs/remotes/origin"]).contains(&format!("refs/remotes/origin/{branch}"))
        );
    }
}
