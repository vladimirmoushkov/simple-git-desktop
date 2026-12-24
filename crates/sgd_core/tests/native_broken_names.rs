//! Names that no reference can have, in `packed-refs` and as files below `refs/`: a program that does not check names wrote
//! them. Git warns, leaves them out of its lists and goes on; so do the branch list, the tips, the upstream details and the
//! commits that no remote has. A delete or a rename beside them leaves the lines as they are, a known difference: Git 2.56.1 writes
//! zeros for their ids, and what they pointed to is lost.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::Path;
use support::*;

const BROKEN: [&str; 2] = ["x.lock", "sp ace"];

/// Two commits, `origin/main` at the first, `main` (which follows it) at the second, `side` and a tag; and the broken names
/// below heads, remotes/origin and tags, all at the second commit.
fn repository(sandbox: &Sandbox, name: &str, packed: bool) -> std::path::PathBuf {
    let d = sandbox.path(name);
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in
        [("remote.origin.url", "../nowhere"), ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")]
    {
        git_ok(&d, &["config", key, value]);
    }
    for (n, text) in ["one", "two"].iter().enumerate() {
        write(&d, "f.txt", text);
        git_ok(&d, &["add", "."]);
        git_dated_ok(&d, T0 + n as i64 * 60, &["commit", "-q", "-m", text]);
    }
    git_ok(&d, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
    git_ok(&d, &["branch", "-q", "--set-upstream-to=origin/main", "main"]);
    git_ok(&d, &["branch", "-q", "side", "HEAD~1"]);
    git_ok(&d, &["branch", "-q", "zz", "HEAD~1"]);
    git_ok(&d, &["tag", "v1", "HEAD~1"]);
    git_ok(&d, &["pack-refs", "--all"]);
    let tip = head_id(&d);
    let folders = ["refs/heads", "refs/remotes/origin", "refs/tags"];
    let names = folders.iter().flat_map(|folder| BROKEN.map(|name| format!("{folder}/{name}")));
    if packed {
        let file = d.join(".git/packed-refs");
        let text = std::fs::read_to_string(&file).unwrap();
        let (head, lines) = text.split_once('\n').unwrap();
        let mut lines: Vec<String> =
            lines.lines().map(String::from).chain(names.map(|name| format!("{tip} {name}"))).collect();
        lines.sort_by(|a, b| a.split_once(' ').unwrap().1.cmp(b.split_once(' ').unwrap().1));
        std::fs::write(&file, format!("{head}\n{}\n", lines.join("\n"))).unwrap();
    } else {
        for name in names {
            let file = d.join(".git").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!("{tip}\n")).unwrap();
        }
    }
    d
}

fn gits(d: &Path, format: &str, folders: &[&str]) -> Vec<String> {
    let format = format!("--format={format}");
    let args: Vec<&str> =
        ["for-each-ref", "--sort=refname", &format].into_iter().chain(folders.iter().copied()).collect();
    git_ok(d, &args).lines().map(String::from).collect()
}

fn lists_are_gits(d: &Path, what: &str) {
    let git = native();
    let place = location(d);
    let inventory = git.read_inventory(&place, None).unwrap_or_else(|error| panic!("{what}: {error:#}"));
    let branches: Vec<String> = inventory.branches.iter().map(|branch| branch.name.clone()).collect();
    assert_eq!(branches, gits(d, "%(refname:lstrip=2)", &["refs/heads/"]), "{what}: the branches");

    let tips: Vec<String> =
        git.list_branch_tips(&place).unwrap().iter().map(|tip| format!("{} {}", tip.reference, tip.tip)).collect();
    assert_eq!(tips, gits(d, "%(refname) %(objectname)", &["refs/heads/", "refs/remotes/"]), "{what}: the tips");

    let details = git.read_branch_details(&place, &Cancel::new()).unwrap();
    assert_eq!(
        details.remote_branches,
        gits(d, "%(refname:lstrip=2)", &["refs/remotes/"]),
        "{what}: the remote branches"
    );
    let mut tracking: Vec<String> = details
        .tracking
        .iter()
        .map(|(name, of)| format!("{name} {} {:?} {:?}", of.upstream, of.ahead, of.behind))
        .collect();
    tracking.sort();
    let ahead = git_ok(d, &["rev-list", "--count", "origin/main..HEAD"]);
    assert_eq!(tracking, [format!("main origin/main Some({}) Some(0)", ahead.trim())], "{what}: ahead and behind");
}

#[test]
fn the_lists_leave_out_names_that_no_reference_can_have() {
    let sandbox = Sandbox::new("broken_names");
    for packed in [true, false] {
        let d = repository(&sandbox, &format!("lists{packed}"), packed);
        let what = if packed { "packed" } else { "files" };
        assert_eq!(gits(&d, "%(refname:lstrip=2)", &["refs/heads/"]), ["main", "side", "zz"], "fixture: {what}");
        lists_are_gits(&d, what);
    }
}

#[test]
fn a_delete_and_a_rename_leave_the_lines_beside_them_alone() {
    let sandbox = Sandbox::new("broken_names_writes");
    let (ours, theirs) = (repository(&sandbox, "ours", true), repository(&sandbox, "theirs", true));
    let packed = |d: &Path| read(d, ".git/packed-refs");
    // (the lines with a name that can be, and those with one that cannot)
    let parts = |d: &Path| -> (Vec<String>, Vec<String>) {
        packed(d).lines().map(String::from).partition(|line| !BROKEN.iter().any(|name| line.ends_with(name)))
    };
    let broken = parts(&ours).1;
    assert_eq!(broken.len(), 6, "fixture");
    assert_eq!(packed(&ours), packed(&theirs), "fixture");

    git_ok(&theirs, &["branch", "-q", "-D", "side"]);
    sgd_core::native_write::delete_branch(&native(), &location(&ours), "side", true, &Cancel::new()).unwrap();
    assert_eq!(parts(&ours).0, parts(&theirs).0, "deleted");
    assert_eq!(parts(&ours).1, broken, "deleted");

    git_ok(&theirs, &["branch", "-m", "zz", "yy"]);
    sgd_core::native_write::rename_branch(&native(), &location(&ours), "zz", "yy", &Cancel::new()).unwrap();
    assert_eq!(parts(&ours).0, parts(&theirs).0, "renamed");
    assert_eq!(parts(&ours).1, broken, "renamed");
    lists_are_gits(&ours, "after the writes");
}

/// A file with zeros for an id, alone and over a packed reference of its name.
#[test]
fn the_lists_leave_out_a_file_with_zeros() {
    let sandbox = Sandbox::new("zeros");
    let d = repository(&sandbox, "repo", true);
    std::fs::create_dir_all(d.join(".git/refs/heads")).unwrap();
    for name in ["new", "side"] {
        std::fs::write(d.join(".git/refs/heads").join(name), format!("{}\n", "0".repeat(40))).unwrap();
    }
    assert_eq!(gits(&d, "%(refname:lstrip=2)", &["refs/heads/"]), ["main", "zz"], "fixture");
    lists_are_gits(&d, "zeros");
}

/// A name that is a folder: Git ends there, and there is no list here either.
#[test]
fn a_name_that_is_not_safe_stops_the_list_as_in_git() {
    let sandbox = Sandbox::new("unsafe_name");
    let d = repository(&sandbox, "repo", true);
    let file = d.join(".git/packed-refs");
    let text = std::fs::read_to_string(&file).unwrap();
    let line = format!("{} refs/heads/tr/\n", head_id(&d));
    let at = text.find(&format!("{} refs/heads/x.lock", head_id(&d))).unwrap();
    std::fs::write(&file, format!("{}{line}{}", &text[..at], &text[at..])).unwrap();
    assert!(!git_try(&d, &["for-each-ref", "refs/heads/"]).ok());
    let git = native();
    assert!(git.read_inventory(&location(&d), None).is_err());
    assert!(git.list_branch_tips(&location(&d)).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap().matches("refs/heads/tr/").count(), 1, "nothing was written");
}
