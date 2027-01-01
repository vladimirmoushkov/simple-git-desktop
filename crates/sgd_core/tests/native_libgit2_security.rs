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

/// The bytes of an index of `version` 2 or 4 with these paths, in this order and with this one mode; its checksum is left out
/// (zeros), as `index.skipHash` does. `prefix` says how many bytes of the path before a path of version 4 takes.
fn index_of(paths: &[&[u8]], version: u32, prefix: impl Fn(&[u8], &[u8]) -> usize) -> Vec<u8> {
    let mut out = b"DIRC".to_vec();
    out.extend(version.to_be_bytes());
    out.extend((paths.len() as u32).to_be_bytes());
    let mut last: &[u8] = b"";
    for path in paths {
        let start = out.len();
        out.extend([0; 24]);
        out.extend(0o100644u32.to_be_bytes());
        out.extend([0; 12]);
        out.extend([7; 20]);
        out.extend((path.len() as u16).to_be_bytes());
        if version == 4 {
            let kept = prefix(last, path);
            assert!(path.starts_with(&last[..kept]) && last.len() - kept < 128);
            out.push((last.len() - kept) as u8);
            out.extend(&path[kept..]);
            out.push(0);
        } else {
            out.extend(*path);
            out.resize(start + (out.len() - start) / 8 * 8 + 8, 0);
        }
        last = path;
    }
    out.extend([0; 20]);
    out
}

fn common_prefix(last: &[u8], path: &[u8]) -> usize {
    last.iter().zip(path).take_while(|(a, b)| a == b).count()
}

/// Which spellings of `.git` an index may not hold depends on `core.protectHFS` and `core.protectNTFS`: a repository says so.
fn protected(name: &str, hfs: bool, ntfs: bool) -> (PathBuf, git2::Repository) {
    let folder = std::env::temp_dir().join(format!("sgd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let repo = git2::Repository::init(&folder).unwrap();
    let mut config = repo.config().unwrap();
    config.set_bool("core.protectHFS", hfs).unwrap();
    config.set_bool("core.protectNTFS", ntfs).unwrap();
    drop(config);
    drop(repo);
    let repo = git2::Repository::open(&folder).unwrap();
    (folder, repo)
}

/// The repository's own index, whose settings decide what it may hold.
fn index_file(repo: &git2::Repository) -> git2::Index {
    std::fs::write(repo.path().join("index"), index_of(&[], 2, common_prefix)).unwrap();
    let mut index = git2::Index::open(&repo.path().join("index")).unwrap();
    repo.set_index(&mut index).unwrap();
    index
}

/// Whether an index file of these bytes is read.
fn is_read(index: &mut git2::Index, bytes: &[u8]) -> bool {
    std::fs::write(index.path().unwrap(), bytes).unwrap();
    index.read(true).is_ok()
}

/// A path is looked at from the first folder on that it does not share with the path before it. An index is refused exactly
/// when one of its paths is refused alone: in order, out of order, repeated, in version 4 with a longer or a shorter prefix.
#[test]
fn an_index_is_refused_exactly_when_one_of_its_paths_is() {
    const PARTS: [&str; 20] = [
        "a",
        "a.",
        "aa",
        "b",
        ".",
        "..",
        "...",
        ".g",
        ".gi",
        ".git",
        ".GIT",
        ".git.",
        ".git ",
        ".gitx",
        ".git:x",
        "git~1",
        "GIT~1",
        "git~2",
        ".g\u{200c}it",
        "",
    ];
    for (hfs, ntfs) in [(true, true), (false, true), (true, false), (false, false)] {
        let (folder, repo) = protected(&format!("index-paths-{hfs}-{ntfs}"), hfs, ntfs);
        let mut index = index_file(&repo);
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let (mut alone, mut counts) = (std::collections::HashMap::new(), [0, 0]);
        for round in 0..1500 {
            // (mostly good names, so that a bad one stands behind good ones and beside them)
            let mut paths: Vec<Vec<u8>> = Vec::new();
            for _ in 0..2 + random(5) {
                let mut part = || if random(12) > 0 { PARTS[random(4)] } else { PARTS[random(PARTS.len())] };
                let parts: Vec<&str> = (0..4).map(|_| part()).collect();
                let path = parts[..1 + random(4)].join("/");
                if !path.is_empty() {
                    paths.push(path.into_bytes());
                }
            }
            if random(5) > 0 {
                paths.sort();
            }
            let paths: Vec<&[u8]> = paths.iter().map(Vec::as_slice).collect();
            let expected = paths.iter().all(|path| {
                *alone.entry(path.to_vec()).or_insert_with(|| is_read(&mut index, &index_of(&[path], 2, common_prefix)))
            });
            counts[usize::from(expected)] += 1;
            let label = || {
                format!(
                    "{hfs} {ntfs} {round}: {:?}",
                    paths.iter().map(|p| p.escape_ascii().to_string()).collect::<Vec<_>>()
                )
            };
            assert_eq!(is_read(&mut index, &index_of(&paths, 2, common_prefix)), expected, "version 2, {}", label());
            assert_eq!(is_read(&mut index, &index_of(&paths, 4, common_prefix)), expected, "version 4, {}", label());
            // (another program may give fewer bytes from the path before than it could)
            let fewer = |last: &[u8], path: &[u8]| common_prefix(last, path) / 2;
            assert_eq!(is_read(&mut index, &index_of(&paths, 4, fewer)), expected, "a short prefix, {}", label());
        }
        assert!(counts[0] > 100 && counts[1] > 100, "refused and read: {counts:?}");
        drop((index, repo));
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// The places where the shorter look could go wrong, one by one.
#[test]
fn a_dot_git_beside_or_below_a_name_that_was_looked_at_is_refused() {
    let (folder, repo) = protected("index-paths-named", true, true);
    let mut index = index_file(&repo);
    let cases: [(&[&str], bool); 17] = [
        (&["a/b", "a//b"], false),
        (&["a/b", "a/"], false),
        (&["a//b"], false),
        (&[""], false),
        (&["", "a"], false),
        (&["a/.gi", "a/.git"], false),
        (&["a/.gi", "a/.gitx"], true),
        (&["a/.g", "a/.git/config"], false),
        (&["a", "a/.git"], false),
        (&["a/b/c", "a/b/c/.git/x"], false),
        (&["a/b", "a/bc/../x"], false),
        (&["a/.", "a/b"], false),
        (&["a/b/c", "a/b/d", "a/b/e"], true),
        (&["b/c", "a/.git/c"], false),
        (&["a/b", "a/b", "a/b"], true),
        (&["a/git~", "a/git~1"], false),
        (&["a/.g", "a/.g\u{200c}it"], false),
    ];
    for (paths, read) in cases {
        let bytes: Vec<&[u8]> = paths.iter().map(|path| path.as_bytes()).collect();
        for version in [2, 4] {
            assert_eq!(
                is_read(&mut index, &index_of(&bytes, version, common_prefix)),
                read,
                "version {version}: {paths:?}"
            );
        }
    }
    drop((index, repo));
    let _ = std::fs::remove_dir_all(folder);
}

/// A name that a tree has twice is found wherever the two stand, in Git's order (where a folder comes as if its name
/// ended with a slash, so a file `a`, `a.b` and a folder `a` are in order) and out of it: every row of up to four
/// entries with these names.
/// (libgit2 patch 98 collects the names only from where the order doesn't rule it out.) The entries read are those written.
#[test]
fn a_name_that_a_tree_has_twice_is_found_wherever_it_stands() {
    const NAMES: [&str; 9] = ["a", "a-", "a.b", "a/", "a0", "aa", "ab", "b", "\u{e9}"];
    const MODES: [&str; 4] = ["100644", "40000", "120000", "160000"];
    let sandbox = Sandbox::new("names_twice");
    let repo = git2::Repository::open(sandbox.init("repo")).unwrap();
    let id = "1".repeat(40);
    let (mut sound, mut refused) = (0, 0);
    for (length, modes) in [(1, 4), (2, 4), (3, 4), (4, 2)] {
        let kinds = NAMES.len() * modes;
        let odb = git2::Odb::new().unwrap();
        let memory = odb.add_new_mempack_backend(1000).unwrap();
        repo.set_odb(&odb).unwrap();
        for number in 0..kinds.pow(length) {
            let row: Vec<(&str, &str)> = (0..length)
                .map(|place| number / kinds.pow(place) % kinds)
                .map(|kind| (MODES[kind / NAMES.len()], NAMES[kind % NAMES.len()]))
                .collect();
            let tree: Vec<u8> = row.iter().flat_map(|(mode, name)| entry(mode, name, &id)).collect();
            let written = odb.write(git2::ObjectType::Tree, &tree).unwrap();
            let twice = (1..row.len()).any(|at| row[..at].iter().any(|(_, name)| *name == row[at].1));
            match repo.find_tree(written) {
                Ok(tree) => {
                    assert!(!twice, "{row:?} was read");
                    let read: Vec<(String, Vec<u8>)> = tree
                        .iter()
                        .map(|entry| (format!("{:o}", entry.filemode_raw()), entry.name_bytes().to_vec()))
                        .collect();
                    let whole: Vec<(String, Vec<u8>)> =
                        row.iter().map(|(mode, name)| (mode.to_string(), name.as_bytes().to_vec())).collect();
                    assert_eq!(read, whole);
                    sound += 1;
                }
                Err(error) => {
                    assert!(twice && error.message().contains("duplicate entries"), "{row:?}: {error}");
                    refused += 1;
                }
            }
            if number % 10_000 == 9_999 {
                memory.reset().unwrap();
            }
        }
    }
    println!("EVIDENCE|{sound} trees were read, {refused} have a name twice");
    assert!(sound > 80_000 && refused > 40_000, "{sound} {refused}");
}

/// The mode of an entry is read as before: up to six octal digits and a space, and longer ones that begin with zeros.
#[test]
fn a_mode_of_a_tree_is_read_or_refused() {
    let sandbox = Sandbox::new("tree_modes");
    let repo = git2::Repository::open(sandbox.init("repo")).unwrap();
    let odb = repo.odb().unwrap();
    for (mode, read) in [
        ("100644", Some(0o100644)),
        ("040000", Some(0o40000)),
        ("40000", Some(0o40000)),
        ("0100644", Some(0o100644)),
        ("0000100644", Some(0o100644)),
        ("177777", Some(0o177777)),
        ("0", Some(0)),
        ("200000", None),
        ("777777", None),
        ("1006440", None),
        ("100648", None),
        ("10064x", None),
        ("", None),
        (" 100644", None),
        ("-1", None),
    ] {
        let bytes = entry(mode, "a", &"1".repeat(40));
        let id = odb.write(git2::ObjectType::Tree, &bytes).unwrap();
        let found = repo.find_tree(id).ok().map(|tree| tree.get(0).unwrap().filemode_raw());
        assert_eq!(found, read, "{mode:?}");
    }
    for bytes in [&b"1"[..], b"100644", b"100644 ", b"100644 a", b"100644 a\0", b"100644 a\x0012345", b"100644 \x00"] {
        let id = odb.write(git2::ObjectType::Tree, bytes).unwrap();
        assert!(repo.find_tree(id).is_err(), "{bytes:?}");
    }
}
