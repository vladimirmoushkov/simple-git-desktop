//! The libgit2 1.9.8 security release, seen through the built-in engine: crafted trees and addresses from a remote must
//! never make a clone, a new worktree or a switch write outside the working folder. Each test makes the crafted data
//! with the test's Git (`hash-object --literally` writes a tree Git itself would never make) in a disposable repository,
//! runs the engine's own operation, and then looks at a folder next to the working folder that nothing may touch.
//!
//! What changed in libgit2 1.9.8, and what each test shows:
//! - a tree with two entries of one name (a symbolic link `a` and a folder `a`, GHSA-9346-3g96-rxw8 and
//!   GHSA-7jgv-6j49-7xhr) is refused when it is read ("duplicate entries"). 1.9.7 read it and checked it out; it writes
//!   links after files, so a fresh clone stayed inside, and these tests fail on 1.9.7 at the refusal, not at the folder
//!   outside. Git 2.56 clones such a tree too (its fsck reports `duplicateEntries`);
//! - an address whose user name, password or host holds a control character once decoded (`%0d%0a`, GHSA-crh9-r6x9-3h4c)
//!   is refused before anything is sent. In the app the engine already refuses user information in an address, and
//!   1.9.7 refused such a host as malformed, so this test passes with both versions; it keeps the refusal in place.
//!
//! The switch test covers our own writer (a switch does not use libgit2's checkout): a branch that has a folder where the
//! current branch has a link to a folder outside is written inside, as Git writes it.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, network_refused};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Writes `bytes` as an object of `kind` with the test's Git, without Git's checks; returns its id.
fn object(repo: &Path, kind: &str, bytes: &[u8]) -> String {
    let mut child = common::command()
        .args(["-C", &text(repo), "hash-object", "-t", kind, "--literally", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start Git");
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "hash-object: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn raw_id(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
}

/// One tree entry in Git's binary form.
fn entry(mode: &str, name: &str, id: &str) -> Vec<u8> {
    let mut bytes = format!("{mode} {name}\0").into_bytes();
    bytes.extend(raw_id(id));
    bytes
}

/// The names in `folder` (empty when it does not exist).
fn names(folder: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    found.sort();
    found
}

/// A repository whose `main` is one commit with the tree `top` (made by `make_tree` in the repository), and an empty
/// folder `outside` next to it that nothing may write into.
struct Crafted {
    sandbox: Sandbox,
    server: PathBuf,
    outside: PathBuf,
}

fn crafted(name: &str, make_tree: impl Fn(&Path) -> Vec<u8>) -> Crafted {
    let sandbox = Sandbox::new(name);
    let server = sandbox.init("server");
    // links are made as links where the repository allows them (Windows: only with `core.symlinks` set)
    run(&server, &["config", "core.symlinks", "true"]);
    let outside = sandbox.path(&["outside"]);
    std::fs::create_dir_all(&outside).unwrap();
    let top = object(&server, "tree", &make_tree(&server));
    let commit = run(&server, &["commit-tree", &top, "-m", "crafted"]).trim().to_string();
    run(&server, &["update-ref", "refs/heads/main", &commit]);
    Crafted { sandbox, server, outside }
}

/// The tree of GHSA-9346-3g96-rxw8: a link `a` to `../outside` (from a working folder in the sandbox, the folder next to
/// it) and a folder `a` with a file `x`.
fn link_and_folder(repo: &Path) -> Vec<u8> {
    let link = object(repo, "blob", b"../outside");
    let x = object(repo, "blob", b"written through the link\n");
    let folder = object(repo, "tree", &entry("100644", "x", &x));
    let mut tree = entry("120000", "a", &link);
    tree.extend(entry("40000", "a", &folder));
    tree
}

#[test]
fn a_clone_of_a_link_and_a_folder_of_one_name_writes_nothing_outside() {
    let case = crafted("libgit2_198_clone", link_and_folder);
    let target = case.sandbox.path(&["clone"]);
    let result = native().clone_repository(&text(&case.server), &target, &Cancel::new(), None);
    assert_eq!(names(&case.outside), Vec::<String>::new(), "the clone wrote outside its folder: {result:?}");
    // libgit2 1.9.8 refuses to read the tree (1.9.7 read it and checked out the link)
    let error = result.expect_err("the crafted tree is refused").to_string();
    // in the person's words, not libgit2's ("failed to parse tree: duplicate entries - a")
    assert!(error.contains("lists the name \"a\" twice"), "{error}");
    assert!(!error.contains("failed to parse tree"), "{error}");
    assert!(!target.join("a").exists(), "nothing of the crafted tree is written: {:?}", names(&target));
}

#[test]
fn a_new_worktree_of_a_link_and_a_folder_of_one_name_writes_nothing_outside() {
    let case = crafted("libgit2_198_worktree", link_and_folder);
    // the repository's own checkout is on another branch with an ordinary commit; the worktree is made for the crafted one
    let repo = &case.server;
    run(repo, &["symbolic-ref", "HEAD", "refs/heads/plain"]);
    std::fs::write(repo.join("plain.txt"), "plain\n").unwrap();
    run(repo, &["add", "plain.txt"]);
    run(repo, &["commit", "--quiet", "-m", "plain"]);
    let git = native();
    let location = git.open(repo).unwrap();
    let folder = case.sandbox.path(&["worktree"]);
    let result = git.add_worktree(&location, &folder, "main", None, None, &Cancel::new());
    assert_eq!(names(&case.outside), Vec::<String>::new(), "the worktree wrote outside its folder: {result:?}");
    let error = result.expect_err("the crafted tree is refused").to_string();
    // in the person's words, not libgit2's ("failed to parse tree: duplicate entries - a")
    assert!(error.contains("lists the name \"a\" twice"), "{error}");
    assert!(!error.contains("failed to parse tree"), "{error}");
    assert!(!folder.join("a").exists(), "nothing of the crafted tree is written: {:?}", names(&folder));
}

#[test]
fn a_switch_from_a_link_to_a_folder_of_one_name_writes_inside_as_git_does() {
    // two ordinary commits (Git makes both): `link` has `a` -> ../outside, `folder` has `a/x`
    let sandbox = Sandbox::new("libgit2_198_switch");
    let make = |name: &str| {
        let repo = sandbox.init(name);
        run(&repo, &["config", "core.symlinks", "true"]);
        std::fs::create_dir_all(repo.join("a")).unwrap();
        std::fs::write(repo.join("a").join("x"), "inside\n").unwrap();
        sandbox.commit(&repo, "folder");
        run(&repo, &["branch", "folder"]);
        run(&repo, &["switch", "--quiet", "--orphan", "link"]);
        let link = object(&repo, "blob", b"../outside");
        let tree = object(&repo, "tree", &entry("120000", "a", &link));
        let commit = run(&repo, &["commit-tree", &tree, "-m", "link"]).trim().to_string();
        run(&repo, &["reset", "--quiet", "--hard", &commit]);
        repo
    };
    let outside = sandbox.path(&["outside"]);
    std::fs::create_dir_all(&outside).unwrap();
    let (theirs, ours) = (make("git"), make("ours"));
    let is_link = |repo: &Path| std::fs::symlink_metadata(repo.join("a")).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link(&theirs) {
        eprintln!("skipped: this machine does not let Git make symbolic links");
        return;
    }
    assert!(is_link(&ours));

    run(&theirs, &["switch", "--quiet", "folder"]);
    let git = native();
    let location = git.open(&ours).unwrap();
    let result = git.switch(&location, "folder", None, &Cancel::new());
    assert_eq!(names(&outside), Vec::<String>::new(), "the switch wrote outside the working folder: {result:?}");
    result.unwrap();
    for repo in [&theirs, &ours] {
        let meta = std::fs::symlink_metadata(repo.join("a")).unwrap();
        assert!(meta.is_dir() && !meta.file_type().is_symlink(), "{}: `a` is a folder again", repo.display());
        assert_eq!(std::fs::read_to_string(repo.join("a").join("x")).unwrap().replace("\r\n", "\n"), "inside\n");
    }
    assert_eq!(run(&ours, &["status", "--porcelain"]), run(&theirs, &["status", "--porcelain"]));
}

#[test]
fn an_address_with_a_line_break_is_refused_before_anything_is_sent() {
    let sandbox = Sandbox::new("libgit2_198_address");
    // port 9 (discard) on this machine: nothing answers, so a refusal that came from a connection attempt would say so.
    // The user name is refused by the engine itself (no user information in an address), the host by libgit2 (1.9.8:
    // "contains control characters"; 1.9.7 already refused this host as malformed). Neither reaches the network.
    for (n, address) in [
        "http://user%0d%0aX-Injected:%20yes@127.0.0.1:9/repo.git",
        "http://127.0.0.1%0d%0aX-Injected:%20yes:9/repo.git",
    ]
    .iter()
    .enumerate()
    {
        let target = sandbox.path(&[&format!("clone{n}")]);
        let error = native().clone_repository(address, &target, &Cancel::new(), None).expect_err("refused").to_string();
        assert!(!error.contains("failed to connect") && !error.contains("timed out"), "{address}: {error}");
        assert!(!target.join(".git").exists(), "{address}: nothing is made");
    }
}

/// A remote whose address has `%00` as its user name (an old way to ask for "no user"): libgit2 1.9.8 refuses it before
/// connecting, where Git drops the empty name and connects. The person reads why, in plain words, and nothing is sent.
#[test]
fn a_remote_whose_address_has_a_control_character_is_refused_in_plain_words() {
    let sandbox = Sandbox::new("libgit2_198_remote_address");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "first");
    run(&repo, &["remote", "add", "origin", "http://%00:%00@127.0.0.1:9/a.git"]);
    let git = native();
    let location = git.open(&repo).unwrap();
    let error = git.fetch(&location, &Cancel::new(), None).expect_err("refused");
    let refusal = network_refused(&error).unwrap_or_else(|| panic!("not a plain refusal: {error:#}"));
    assert!(refusal.message.contains("control character") && refusal.message.contains("user name"), "{refusal:?}");
    assert!(!refusal.message.contains("%00:%00"), "the address is shown without its user part: {refusal:?}");
    let text = format!("{error:#}");
    assert!(!text.contains("failed to connect") && !text.contains("invalid url"), "{text}");
}
