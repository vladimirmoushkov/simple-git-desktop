//! An index whose cache of trees (its `TREE` extension) does not fit its entries: another program wrote it, or the file is
//! damaged. Git believes it and commits old content without a word. This engine must do what Git does with a cache that is
//! right: each case has Git's copy with Git's own cache, and ours with a wrong one.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, CherryPickOptions, Git};
use std::path::Path;
use support::*;

/// Puts the cache `tree` (the content of the extension) into the index in the place of its own; an empty one takes it out.
fn put_cache(dir: &Path, tree: &[u8]) {
    put_cache_in(&git_dir(dir).join("index"), tree);
}

fn put_cache_in(index: &Path, tree: &[u8]) {
    put_bytes_in(index, &if tree.is_empty() { Vec::new() } else { extension(tree) });
}

fn extension(tree: &[u8]) -> Vec<u8> {
    [b"TREE", &(tree.len() as u32).to_be_bytes()[..], tree].concat()
}

/// Puts `extensions`, whole ones, in the place of the last `TREE` extension (at the end without one), with a right checksum.
fn put_bytes_in(index: &Path, extensions: &[u8]) {
    use sha1::Digest;
    let bytes = std::fs::read(index).unwrap();
    let id_len = common::id_digits() / 2;
    let end = bytes.len() - id_len;
    let at = bytes[..end].windows(4).rposition(|name| name == b"TREE");
    let (before, after) = match at {
        Some(at) => {
            let len = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            (&bytes[..at], &bytes[at + 8 + len..end])
        }
        None => (&bytes[..end], &[][..]),
    };
    let mut new = [before, extensions, after].concat();
    let sum = if id_len == 32 { sha2::Sha256::digest(&new).to_vec() } else { sha1::Sha1::digest(&new).to_vec() };
    new.extend(sum);
    std::fs::write(index, new).unwrap();
}

/// One node: `id` names the tree it claims (`None`: marked as not valid).
fn node(dir: &Path, name: &str, entries: usize, id: Option<&str>, below: &[Vec<u8>]) -> Vec<u8> {
    let count = if id.is_some() { entries as i64 } else { -1 };
    let mut out = format!("{name}\0{count} {}\n", below.len()).into_bytes();
    if let Some(id) = id {
        let id = git_ok(dir, &["rev-parse", id]);
        out.extend((0..id.trim().len() / 2).map(|at| u8::from_str_radix(&id[2 * at..2 * at + 2], 16).unwrap()));
    }
    out.extend(below.concat());
    out
}

/// The caches that are wrong, made from the trees of the first commit (`old`), in which `dir/b.txt` was OLD.
const WRONG: [&str; 5] =
    ["an older state", "the root alone", "a subfolder alone", "a wrong count", "a folder that is gone"];

fn wrong_cache(d: &Path, kind: &str) -> Vec<u8> {
    let sub = || node(d, "sub", 1, Some("old:dir/sub"), &[]);
    let other = || node(d, "other", 1, Some("old:other"), &[]);
    let gone = || node(d, "gone", 1, Some("old:other"), &[]);
    let dir = |id: Option<&str>| node(d, "dir", 2, id, &[sub()]);
    match kind {
        "an older state" => node(d, "", 4, Some("old^{tree}"), &[dir(Some("old:dir")), other()]),
        "the root alone" => node(d, "", 4, Some("old^{tree}"), &[]),
        "a subfolder alone" => node(d, "", 4, None, &[dir(Some("old:dir")), other()]),
        "a wrong count" => node(d, "", 3, Some("old^{tree}"), &[node(d, "dir", 3, Some("old:dir"), &[])]),
        "a folder that is gone" => node(d, "", 4, Some("old^{tree}"), &[dir(None), gone(), other()]),
        _ => unreachable!(),
    }
}

/// `main` is at `new`, one commit after `old`, which changed `dir/b.txt` and `a.txt`. `side` left `old` and has another
/// `other/d.txt`; `clash` left it too and has another `a.txt`. With `staged`, `main` is at `old` and the change of
/// `dir/b.txt` is staged.
fn build(d: &Path, staged: bool) {
    let commit = |time: i64, message: &str| {
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + time, &["commit", "-q", "-m", message]);
    };
    for (name, text) in [("a.txt", "a\n"), ("dir/b.txt", "OLD\n"), ("dir/sub/c.txt", "c\n"), ("other/d.txt", "d\n")] {
        write(d, name, text);
    }
    commit(0, "old");
    git_ok(d, &["tag", "old"]);
    git_ok(d, &["switch", "-q", "-c", "side"]);
    write(d, "other/d.txt", "side\n");
    commit(10, "side");
    git_ok(d, &["switch", "-q", "-c", "clash", "old"]);
    write(d, "a.txt", "clash\n");
    commit(20, "clash");
    git_ok(d, &["switch", "-q", "main"]);
    write(d, "dir/b.txt", "NEW\n");
    if staged {
        git_ok(d, &["add", "dir/b.txt"]);
    } else {
        write(d, "a.txt", "main\n");
        commit(30, "new");
    }
}

/// What Git does in its copy, and what the engine does in ours.
struct Act {
    name: &'static str,
    staged: bool,
    git: fn(&Path),
    ours: fn(&Git, &Path),
}

const LATER: i64 = T0 + 100;

fn dated_git(d: &Path, args: &[&str]) {
    let _ = git_dated_try(d, LATER, args);
}

fn commit(git: &Git, d: &Path) {
    // (one with nothing to commit is an answer too)
    let _ = git.commit(&location(d), "made", None, None, &Cancel::new());
}

fn stage(git: &Git, d: &Path, path: &str) {
    let at = location(d);
    let changes = git.status(&at).unwrap().changes;
    let change = changes.into_iter().find(|change| change.path == path).unwrap();
    git.stage(&at, &[change]).unwrap();
}

fn merge(git: &Git, d: &Path, source: &str) {
    let _ = git.merge_branch(&location(d), "main", &head_id(d), source, None, &Cancel::new());
}

fn pick(git: &Git, d: &Path, source: &str) {
    let id = git_ok(d, &["rev-parse", source]).trim().to_string();
    let options = CherryPickOptions { record_origin: false, ..Default::default() };
    let _ = git.cherry_pick(&location(d), &[id], &options, None, &Cancel::new());
}

const ACTS: &[Act] = &[
    Act {
        name: "commit what is staged",
        staged: true,
        git: |d| dated_git(d, &["commit", "-q", "-m", "made"]),
        ours: commit,
    },
    Act { name: "commit nothing", staged: false, git: |d| dated_git(d, &["commit", "-q", "-m", "made"]), ours: commit },
    Act {
        name: "stage another file",
        staged: true,
        git: |d| {
            write(d, "a.txt", "changed\n");
            git_ok(d, &["add", "a.txt"]);
        },
        ours: |git, d| {
            write(d, "a.txt", "changed\n");
            stage(git, d, "a.txt");
        },
    },
    Act {
        name: "stage another file and commit",
        staged: false,
        git: |d| {
            write(d, "a.txt", "changed\n");
            git_ok(d, &["add", "a.txt"]);
            dated_git(d, &["commit", "-q", "-m", "made"]);
        },
        ours: |git, d| {
            write(d, "a.txt", "changed\n");
            stage(git, d, "a.txt");
            commit(git, d);
        },
    },
    Act {
        name: "stash what is staged",
        staged: true,
        git: |d| dated_git(d, &["stash", "push", "-q"]),
        ours: |git, d| drop(git.stash(&location(d), None, false, &Cancel::new())),
    },
    Act {
        name: "stash another file",
        staged: false,
        git: |d| {
            write(d, "other/d.txt", "changed\n");
            dated_git(d, &["stash", "push", "-q"]);
        },
        ours: |git, d| {
            write(d, "other/d.txt", "changed\n");
            drop(git.stash(&location(d), None, false, &Cancel::new()));
        },
    },
    Act {
        name: "merge",
        staged: false,
        git: |d| dated_git(d, &["merge", "-q", "--no-edit", "side"]),
        ours: |git, d| merge(git, d, "side"),
    },
    Act {
        name: "merge with a conflict, resolve, commit",
        staged: false,
        git: |d| {
            dated_git(d, &["merge", "-q", "--no-edit", "clash"]);
            write(d, "a.txt", "resolved\n");
            git_ok(d, &["add", "a.txt"]);
            dated_git(d, &["commit", "-q", "-m", "made"]);
        },
        ours: |git, d| {
            merge(git, d, "clash");
            write(d, "a.txt", "resolved\n");
            stage(git, d, "a.txt");
            commit(git, d);
        },
    },
    Act {
        name: "cherry-pick",
        staged: false,
        git: |d| dated_git(d, &["cherry-pick", "side"]),
        ours: |git, d| pick(git, d, "side"),
    },
    Act {
        name: "cherry-pick with a conflict, resolve, go on",
        staged: false,
        git: |d| {
            dated_git(d, &["cherry-pick", "clash"]);
            write(d, "a.txt", "resolved\n");
            git_ok(d, &["add", "a.txt"]);
            dated_git(d, &["-c", "core.editor=true", "cherry-pick", "--continue"]);
        },
        ours: |git, d| {
            pick(git, d, "clash");
            write(d, "a.txt", "resolved\n");
            stage(git, d, "a.txt");
            let _ = git.continue_cherry_pick(&location(d), None, &Cancel::new());
        },
    },
    Act {
        name: "cherry-pick with a conflict, end it",
        staged: false,
        git: |d| {
            dated_git(d, &["cherry-pick", "clash"]);
            dated_git(d, &["cherry-pick", "--abort"]);
        },
        ours: |git, d| {
            pick(git, d, "clash");
            let _ = git.abort_cherry_pick(&location(d), None, &Cancel::new());
        },
    },
    // (here the wrong cache says that the index is HEAD's tree)
    Act {
        name: "merge with a staged file",
        staged: true,
        git: |d| dated_git(d, &["merge", "-q", "--no-edit", "side"]),
        ours: |git, d| merge(git, d, "side"),
    },
    Act {
        name: "pick with a staged file",
        staged: true,
        git: |d| dated_git(d, &["cherry-pick", "side"]),
        ours: |git, d| pick(git, d, "side"),
    },
    // (no command of Git does these two: the engine in a copy whose cache is right says what is right)
    Act { name: "undo a commit", staged: false, git: |d| undo(&native_dated(LATER), d), ours: undo },
    Act { name: "undo a commit with a staged file", staged: true, git: |d| undo(&native_dated(LATER), d), ours: undo },
    Act { name: "squash", staged: false, git: |d| squash(&native_dated(LATER), d), ours: squash },
];

fn undo(git: &Git, d: &Path) {
    git.undo_commit(&location(d), "main", &head_id(d)).unwrap();
}

fn squash(git: &Git, d: &Path) {
    write(d, "other/d.txt", "staged\n");
    stage(git, d, "other/d.txt");
    let commits = [head_id(d), git_ok(d, &["rev-parse", "HEAD~1"]).trim().to_string()];
    git.squash_commits(&location(d), "main", &head_id(d), &commits, "one", None).unwrap();
}

/// The trees that Git makes of the index and of its folder `dir`, with the cache that is in it.
fn trees(d: &Path) -> String {
    ["--prefix=", "--prefix=dir/"].map(|prefix| git_try(d, &["write-tree", prefix]).text()).join("; ")
}

fn differences(acts: impl Iterator<Item = &'static Act>) -> Vec<String> {
    let mut wrong = Vec::new();
    for act in acts {
        for kind in WRONG {
            let sandbox = Sandbox::new("wrong_cache");
            let pair = Pair::empty(&sandbox);
            pair.both(|d| build(d, act.staged));
            put_cache(&pair.native, &wrong_cache(&pair.native, kind));
            (act.git)(&pair.git);
            (act.ours)(&native_dated(LATER), &pair.native);
            let [git, ours] = [&pair.git, &pair.native].map(|d| {
                // (what Git makes of the index afterwards is asked first: `status` may write it)
                let trees = if act.name == "undo a commit with a staged file" {
                    // (an undo that keeps what is staged does not write the index, so nothing is put right in it)
                    put_cache(d, b"");
                    String::new()
                } else {
                    trees(d)
                };
                let stash = git_try(d, &["ls-tree", "-r", "stash@{0}"]).stdout;
                let commit = git_try(d, &["ls-tree", "-r", "HEAD"]).stdout;
                format!("{}\n-- the index's trees\n{trees}\n-- commit\n{commit}-- stash\n{stash}", snapshot(d))
            });
            if git != ours {
                let lines = |text: &str| text.lines().map(str::to_string).collect::<std::collections::BTreeSet<_>>();
                let (git, ours) = (lines(&git), lines(&ours));
                wrong.push(format!(
                    "{}, {kind}:\n  right {:?}\n  ours  {:?}",
                    act.name,
                    git.difference(&ours).collect::<Vec<_>>(),
                    ours.difference(&git).collect::<Vec<_>>()
                ));
            }
        }
    }
    wrong
}

macro_rules! twins {
    ($($test:ident: $names:expr;)*) => {$(
        #[test]
        fn $test() {
            let names: &[&str] = &$names;
            let found = ACTS.iter().filter(|act| names.contains(&act.name));
            assert_eq!(found.clone().count(), names.len(), "a name that is no act");
            let wrong = differences(found);
            assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        }
    )*};
}

twins! {
    a_commit_holds_what_is_staged: ["commit what is staged", "commit nothing", "stage another file and commit"];
    the_next_write_of_the_index_throws_a_wrong_cache_away: ["stage another file"];
    a_stash_holds_what_is_staged: ["stash what is staged", "stash another file"];
    a_merge_keeps_what_was_committed: ["merge", "merge with a conflict, resolve, commit"];
    a_pick_keeps_what_was_committed: [
        "cherry-pick",
        "cherry-pick with a conflict, resolve, go on",
        "cherry-pick with a conflict, end it"
    ];
    undo_and_squash_see_what_is_staged: ["undo a commit", "undo a commit with a staged file", "squash"];
}

/// The status that is shown may skip a folder whose tree the index remembers, as Git's does. So with a wrong one it can say that
/// nothing is staged, but only where Git says so too. The status that decides about a write sees what is staged, and the commit holds it.
#[test]
fn a_shown_status_believes_no_more_than_git_and_the_commit_holds_what_is_staged() {
    const TRUTH: &str = "M. dir/b.txt";
    // (what Git 2.56.1 shows, and what is shown here)
    let shown = |kind: &str| match kind {
        "an older state" | "a subfolder alone" => ("", ""),
        "a wrong count" => ("D. other/d.txt", TRUTH),
        "the root alone" | "a folder that is gone" => (TRUTH, TRUTH),
        _ => unreachable!(),
    };
    let rows = |status: sgd_core::RepositoryStatus| {
        assert!(status.unread.is_empty(), "{:?}", status.unread);
        let rows = status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path));
        rows.collect::<Vec<_>>().join(", ")
    };
    for kind in WRONG {
        let sandbox = Sandbox::new("wrong_cache_shown");
        let d = sandbox.path("repo");
        std::fs::create_dir_all(&d).unwrap();
        git_ok(&d, &["init", "-q", "--initial-branch=main"]);
        for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
            git_ok(&d, &["config", key, value]);
        }
        build(&d, true);
        put_cache(&d, &wrong_cache(&d, kind));
        let git = git_ok(&d, &["--no-optional-locks", "status", "--porcelain=v2"]);
        let git: Vec<_> =
            git.lines().map(|line| (line.split(' ').nth(1).unwrap(), line.rsplit(' ').next().unwrap())).collect();
        let git = git.iter().map(|(codes, path)| format!("{codes} {path}")).collect::<Vec<_>>().join(", ");
        let (engine, at) = (native_dated(LATER), location(&d));
        let ours = rows(engine.status_or_refusal(&at).unwrap());
        assert_eq!((git.as_str(), ours.as_str()), shown(kind), "{kind}");
        assert_eq!(rows(engine.status(&at).unwrap()), TRUTH, "{kind}: what a write goes by");
        engine.commit(&at, "made", None, None, &Cancel::new()).unwrap();
        assert_eq!(git_ok(&d, &["show", "HEAD:dir/b.txt"]), "NEW\n", "{kind}: the commit");
        assert_eq!(git_ok(&d, &["diff", "--name-only", "old", "HEAD"]), "dir/b.txt\n", "{kind}: the commit");
    }
}

/// Remembered trees that do not add up count as none, and are no error.
#[test]
fn remembered_trees_that_do_not_add_up_are_not_used() {
    let sandbox = Sandbox::new("wrong_cache_bytes");
    let d = sandbox.path("repo");
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(&d, &["config", key, value]);
    }
    build(&d, true);
    let older = wrong_cache(&d, "an older state");
    let last = node(&d, "other", 1, Some("old:other"), &[]).len();
    let dir = || node(&d, "dir", 2, Some("old:dir"), &[node(&d, "sub", 1, Some("old:dir/sub"), &[])]);
    const TRUTH: &str = "M. dir/b.txt";
    let cases = [
        ("whole", extension(&older), ""),
        ("without the last byte", extension(&older[..older.len() - 1]), TRUTH),
        ("without its last folder", extension(&older[..older.len() - last]), TRUTH),
        ("only its first bytes", extension(&older[..3]), TRUTH),
        ("a text", extension(b"no trees at all"), TRUTH),
        // (Git 2.56.1 believes the trees in front of them)
        ("bytes behind it", extension(&[&older, &b"rest"[..]].concat()), TRUTH),
        // (it ends with an internal error)
        ("a folder twice", extension(&node(&d, "", 4, None, &[dir(), dir()])), TRUTH),
        // (it takes the last one)
        ("two extensions", [extension(&older), extension(&older)].concat(), TRUTH),
    ];
    for (what, bytes, expected) in cases {
        put_bytes_in(&git_dir(&d).join("index"), &bytes);
        let status = native_dated(LATER).status_or_refusal(&location(&d)).unwrap();
        assert!(status.refused.is_none() && status.unread.is_empty(), "{what}: {status:?}");
        let rows = status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path));
        assert_eq!(rows.collect::<Vec<_>>().join(", "), expected, "{what}");
    }
}

/// What a write or a removal goes by compares every folder. With "an older state" and with "a subfolder alone" Git 2.56.1 removes
/// the worktree without `--force`, and the staged change with it. (Not asked with SHA-256: no worktree is removed there yet.)
#[test]
fn what_decides_about_a_worktree_a_stash_and_a_switch_sees_what_is_staged() {
    for kind in WRONG {
        let is_believed = ["an older state", "a subfolder alone"].contains(&kind);
        let sandbox = Sandbox::new("wrong_cache_decides");
        let (d, tree) = (sandbox.path("repo"), sandbox.path("tree"));
        std::fs::create_dir_all(&d).unwrap();
        git_ok(&d, &["init", "-q", "--initial-branch=main"]);
        for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
            git_ok(&d, &["config", key, value]);
        }
        build(&d, true);
        git_ok(&d, &["worktree", "add", "-q", "--detach", tree.to_str().unwrap(), "old"]);
        write(&tree, "dir/b.txt", "NEW\n");
        git_ok(&tree, &["add", "dir/b.txt"]);
        let index = git_ok(&tree, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
        put_cache_in(Path::new(index.trim()), &wrong_cache(&tree, kind));

        let (engine, at) = (native_dated(LATER), location(&d));
        let shown = engine.status_or_refusal(&location(&tree)).unwrap();
        assert_eq!(shown.changes.is_empty(), is_believed, "{kind}: what is shown");
        let row = engine.worktrees(&at).unwrap().remove(1);
        let refused = engine.remove_worktree(&at, &row).expect_err(kind).to_string();
        assert!(refused.contains("contains modified or untracked files"), "{kind}: {refused}");
        assert_eq!(read(&tree, "dir/b.txt"), "NEW\n", "{kind}: the file");
        assert_eq!(git_ok(&tree, &["show", ":dir/b.txt"]), "NEW\n", "{kind}: what is staged");

        // the app asks nothing before a switch when it shows no change: the staged file comes along
        put_cache(&d, &wrong_cache(&d, kind));
        engine.switch(&at, "side", None, &Cancel::new()).unwrap();
        let kept = [read(&d, "dir/b.txt"), git_ok(&d, &["show", ":dir/b.txt"]), read(&d, "other/d.txt")];
        assert_eq!(kept, ["NEW\n", "NEW\n", "side\n"], "{kind}: after a switch");
        git_ok(&d, &["switch", "-q", "main"]);

        put_cache(&d, &wrong_cache(&d, kind));
        assert!(engine.stash(&at, None, false, &Cancel::new()).unwrap().created, "{kind}: the stash");
        assert_eq!(git_ok(&d, &["show", "refs/stash:dir/b.txt"]), "NEW\n", "{kind}: what the stash holds");
        assert_eq!(read(&d, "dir/b.txt"), "OLD\n", "{kind}: after the stash");
    }
}

#[test]
fn with_sha256_names() {
    common::these_with_sha256_names(
        &[
            "a_commit_holds",
            "a_shown_status_believes",
            "that_do_not_add_up",
            "the_next_write",
            "a_missing",
            "a_switch_leaves",
            "a_merge_a_pick",
            "in_the_place_of_our_own",
            "made_anew",
        ],
        &[],
    );
}

/// Deletes the object that `name` names.
fn lose(d: &Path, name: &str) -> String {
    let id = git_ok(d, &["rev-parse", name]).trim().to_string();
    let file = git_dir(d).join("objects").join(&id[..2]).join(&id[2..]);
    // (read-only, which Windows does not delete)
    let mut permissions = std::fs::metadata(&file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&file, permissions).unwrap();
    std::fs::remove_file(file).unwrap();
    id
}

/// An object that is missing, in both copies: whether the commit is made, what HEAD's tree then is, and whether the object is
/// there again. (Not here: the old tree of a folder that the commit changes. Git reads it for its comparison and ends; the
/// engine does not need it, and its commit is whole.)
#[test]
fn a_missing_object_ends_the_commit_when_git_ends_it() {
    type Change = fn(&Path);
    let stage_a: Change = |d| {
        write(d, "a.txt", "changed\n");
        git_ok(d, &["add", "a.txt"]);
    };
    let stage_c: Change = |d| {
        write(d, "dir/sub/c.txt", "changed\n");
        git_ok(d, &["add", "dir/sub/c.txt"]);
    };
    // (the entry is what it was, but the nodes above it are no longer valid)
    let restage_d: Change = |d| {
        for text in ["changed\n", "d\n"] {
            write(d, "other/d.txt", text);
            git_ok(d, &["add", "other/d.txt"]);
        }
        write(d, "a.txt", "changed\n");
        git_ok(d, &["add", "a.txt"]);
    };
    let nothing: Change = |_| {};
    let cases: [(&str, &str, Change, &str); 6] = [
        ("a folder's tree, its node valid", "HEAD:other", stage_a, ""),
        ("a folder's tree, its node not valid", "HEAD:other", restage_d, ""),
        ("HEAD's tree, nothing staged", "HEAD^{tree}", nothing, "nothing to commit"),
        ("HEAD's tree, a file staged", "HEAD^{tree}", stage_a, "error: bad tree object HEAD"),
        ("a file of a folder whose node is valid", "HEAD:other/d.txt", stage_a, ""),
        ("a file of a folder whose node is not valid", "HEAD:dir/b.txt", stage_c, "invalid object"),
    ];
    let mut wrong = Vec::new();
    for (name, object, change, said) in cases {
        let sandbox = Sandbox::new("missing_object");
        let pair = Pair::empty(&sandbox);
        pair.both(|d| build(d, false));
        let lost = [&pair.git, &pair.native].map(|d| {
            let id = lose(d, object);
            change(d);
            id
        });
        let by_git = git_dated_try(&pair.git, LATER, &["commit", "-m", "made"]);
        let ours = native_dated(LATER).commit(&location(&pair.native), "made", None, None, &Cancel::new());
        let state = |d: &Path, id: &str| {
            format!(
                "HEAD {}, tree {}, the object {}, index {}",
                head_id(d),
                git_try(d, &["rev-parse", "HEAD^{tree}"]).stdout.trim(),
                if git_try(d, &["cat-file", "-e", id]).ok() { "there" } else { "missing" },
                git_ok(d, &["ls-files", "-s"])
            )
        };
        let (git, own) = (state(&pair.git, &lost[0]), state(&pair.native, &lost[1]));
        let error = ours.as_ref().err().map(|error| format!("{error:#}")).unwrap_or_default();
        if by_git.ok() != ours.is_ok() || git != own || !by_git.text().contains(said) || !error.contains(said) {
            wrong.push(format!("{name}:\n  Git  {} {git}\n  ours {error:?} {own}", by_git.text()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn commit_next(d: &Path) -> Result<(), String> {
    let done = native_dated(LATER).commit(&location(d), "next", None, None, &Cancel::new());
    done.map_err(|error| format!("{error:#}"))
}

/// A switch in both copies of what `build` and `edit` make, then a commit: the index knows the trees that Git's knows, and the
/// commit has the tree of its entries.
fn switch_and_commit(name: &str, edit: impl Fn(&Path), branch: &str) {
    let sandbox = Sandbox::new("switch_then_commit");
    let pair = Pair::empty(&sandbox);
    pair.both(|d| edit(d));
    let git = git_try(&pair.git, &["switch", "-q", branch]);
    assert!(git.ok(), "{name}: {}", git.text());
    let ours = native_dated(LATER).switch(&location(&pair.native), branch, None, &Cancel::new());
    ours.unwrap_or_else(|error| panic!("{name}: {error:#}"));
    assert_knows_what_git_does(&pair, name);
    let entries = |d: &Path| git_ok(d, &["ls-files", "-s", "-v"]);
    assert_eq!(entries(&pair.native), entries(&pair.git), "{name}");
    common::cache_tree::assert_next_commit(&pair.native, commit_next);
}

/// The other writes that move the working folder to a tree: a fast-forward, a real merge, a pick, one that is not committed, and a
/// pull. They remember fewer trees than Git (docs/ARCHITECTURE.md), and none that is wrong: the next commit has the tree of its
/// entries, also after a merge or a pick that stopped at a conflict, once that is resolved.
#[test]
fn a_commit_after_a_merge_a_pick_and_a_pull_has_the_tree_of_its_entries() {
    fn merge_ahead(git: &Git, d: &Path) {
        merge(git, d, "ahead");
    }
    fn pick_only(git: &Git, d: &Path) {
        let id = git_ok(d, &["rev-parse", "side"]).trim().to_string();
        let options = CherryPickOptions { record_origin: false, no_commit: true, ..Default::default() };
        git.cherry_pick(&location(d), &[id], &options, None, &Cancel::new()).unwrap();
    }
    fn pull(git: &Git, d: &Path) {
        git.pull(&location(d), None).unwrap();
    }
    type Row = (&'static str, fn(&Path), fn(&Git, &Path), bool);
    let rows: [Row; 7] = [
        ("fast-forward", |d| dated_git(d, &["merge", "-q", "--ff-only", "ahead"]), merge_ahead, true),
        ("merge", |d| dated_git(d, &["merge", "-q", "--no-edit", "side"]), |git, d| merge(git, d, "side"), false),
        ("pick", |d| dated_git(d, &["cherry-pick", "side"]), |git, d| pick(git, d, "side"), false),
        ("pick, not committed", |d| dated_git(d, &["cherry-pick", "--no-commit", "side"]), pick_only, true),
        ("pull", |d| dated_git(d, &["pull", "-q", "--ff-only"]), pull, true),
        ("merge with a conflict", |d| dated_git(d, &["merge", "-q", "clash"]), |git, d| merge(git, d, "clash"), false),
        ("pick with a conflict", |d| dated_git(d, &["cherry-pick", "clash"]), |git, d| pick(git, d, "clash"), false),
    ];
    let nothing: fn(&Path) = |_| {};
    let changed: fn(&Path) = |d| write(d, "dir/sub/c.txt", "changed\n");
    let staged: fn(&Path) = |d| {
        write(d, "dir/sub/c.txt", "staged\n");
        git_ok(d, &["add", "."]);
    };
    for (name, git, ours, may_be_staged) in rows {
        for (work, prepare) in [("nothing", nothing), ("a change", changed), ("something staged", staged)] {
            if work == "something staged" && !may_be_staged {
                continue;
            }
            let what = format!("{name}, {work} under way");
            let sandbox = Sandbox::new("trees_after_other_writes");
            let pair = Pair::empty(&sandbox);
            pair.both(|d| {
                build(d, false);
                git_ok(d, &["switch", "-q", "-c", "ahead"]);
                write(d, "other/d.txt", "ahead\n");
                write(d, "new/file", "ahead\n");
                git_ok(d, &["add", "."]);
                git_dated_ok(d, T0 + 40, &["commit", "-q", "-m", "ahead"]);
                git_ok(d, &["switch", "-q", "main"]);
                let far = d.with_file_name(format!("{}-far", d.file_name().unwrap().to_string_lossy()));
                git_ok(d, &["clone", "-q", "--bare", ".", &far.to_string_lossy()]);
                git_ok(&far, &["update-ref", "refs/heads/main", "refs/heads/ahead"]);
                git_ok(d, &["remote", "add", "origin", &far.to_string_lossy()]);
                git_ok(d, &["fetch", "-q"]);
                git_ok(d, &["branch", "-q", "--set-upstream-to=origin/main"]);
                prepare(d);
            });
            let before = head_id(&pair.native);
            git(&pair.git);
            ours(&native_dated(LATER), &pair.native);
            let entries = |d: &Path| git_ok(d, &["ls-files", "-s"]);
            assert_eq!(entries(&pair.native), entries(&pair.git), "{what}");
            let is_stopped = name.ends_with("with a conflict");
            let moves = !is_stopped && !name.ends_with("not committed");
            assert_eq!(head_id(&pair.native) != before, moves, "{what}");
            common::cache_tree::assert_next_commit(&pair.native, commit_next);
        }
    }
}

/// What a person has under way when they switch.
#[test]
fn a_commit_after_a_switch_with_work_under_way_has_what_is_staged() {
    type Edit = fn(&Path);
    let edits: [(&str, Edit); 9] = [
        ("nothing", |_| {}),
        ("staged", |d| {
            write(d, "dir/sub/c.txt", "staged\n");
            git_ok(d, &["add", "."]);
        }),
        ("staged and changed again", |d| {
            write(d, "dir/sub/c.txt", "staged\n");
            git_ok(d, &["add", "."]);
            write(d, "dir/sub/c.txt", "again\n");
        }),
        ("changed", |d| write(d, "dir/sub/c.txt", "changed\n")),
        ("added with -N in a folder that changes", |d| {
            write(d, "other/later.txt", "later\n");
            git_ok(d, &["add", "-N", "other/later.txt"]);
        }),
        ("added with -N, and a staged file", |d| {
            write(d, "dir/later.txt", "later\n");
            git_ok(d, &["add", "-N", "dir/later.txt"]);
            write(d, "dir/sub/new.txt", "new\n");
            git_ok(d, &["add", "dir/sub/new.txt"]);
        }),
        ("deleted in the index", |d| {
            git_ok(d, &["rm", "-q", "--cached", "dir/sub/c.txt"]);
        }),
        ("deleted", |d| {
            git_ok(d, &["rm", "-q", "dir/sub/c.txt"]);
        }),
        ("marked", |d| {
            git_ok(d, &["update-index", "--skip-worktree", "dir/sub/c.txt"]);
            git_ok(d, &["update-index", "--assume-unchanged", "other/d.txt"]);
        }),
    ];
    for (name, edit) in edits {
        for forgotten in [false, true] {
            let prepare = |d: &Path| {
                build(d, false);
                edit(d);
                if forgotten {
                    put_cache(d, b"");
                }
            };
            switch_and_commit(&format!("{name}, trees forgotten: {forgotten}"), prepare, "side");
        }
    }
}

/// Branches whose folders and files take each other's place, names that differ only in capitals or in how an accent is
/// written, a mode, a link and a submodule. (Put into the commits without files, so that every system can have them.)
#[test]
fn a_commit_after_a_switch_between_unlike_trees_has_what_is_staged() {
    // (`ignorecase` is what a case-insensitive system has; there two such names can't both be files, so each branch has one)
    // (files with their texts)
    type Files = [(&'static str, &'static str)];
    let cases: [(&str, &Files, &Files); 9] = [
        ("a folder becomes a file", &[("x/a", "1"), ("x/b", "2")], &[("x", "3")]),
        ("a file becomes a folder", &[("x", "3")], &[("x/a", "1"), ("x/y/b", "2")]),
        ("names beside a folder", &[("x/a", "1"), ("x.b", "2")], &[("x-a", "1"), ("x/a", "2"), ("x0", "3")]),
        (
            "a folder in other capitals",
            &[("Folder/a", "1"), ("Folder/b", "2")],
            &[("folder/a", "1"), ("folder/b", "2")],
        ),
        ("a file in other capitals", &[("f/Name", "1")], &[("f/name", "1")]),
        ("a folder with another accent", &[("caf\u{e9}/a", "1")], &[("cafe\u{301}/a", "1"), ("cafe\u{301}/b", "2")]),
        ("a folder that goes", &[("x/a", "1")], &[]),
        ("nothing in common", &[("a/b/c/d", "1")], &[("e/f/g", "2"), ("e/h", "3")]),
        ("a folder of the same files elsewhere", &[("one/a", "1"), ("one/b", "2")], &[("two/a", "1"), ("two/b", "2")]),
    ];
    for (name, from, to) in cases {
        // (macOS has one folder for both spellings, and Git takes the files in it for untracked ones and does not switch)
        if cfg!(target_os = "macos") && name == "a folder with another accent" {
            continue;
        }
        for staged in [false, true] {
            let prepare = |d: &Path| {
                let commit = |branch: &str, files: &[(&str, &str)]| {
                    for (file, text) in files.iter().chain([&("keep/file", "keep")]) {
                        write(d, file, text);
                    }
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0, &["commit", "-q", "-m", branch]);
                };
                git_ok(d, &["config", "core.precomposeUnicode", "false"]);
                commit("main", from);
                git_ok(d, &["switch", "-q", "--orphan", "side"]);
                commit("side", to);
                git_ok(d, &["switch", "-q", "main"]);
                if staged {
                    write(d, "keep/staged", "staged");
                    git_ok(d, &["add", "keep/staged"]);
                }
            };
            switch_and_commit(&format!("{name}, staged: {staged}"), prepare, "side");
        }
    }
}

/// Both branches record a submodule that is not checked out, at two commits; one has a file in its place.
#[test]
fn a_commit_after_a_switch_keeps_what_is_recorded_for_a_submodule() {
    for staged in [false, true] {
        let prepare = |d: &Path| {
            let record =
                |id: &str| git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},lib/sub")]);
            let digits = common::id_digits();
            write(d, "lib/file", "1");
            write(d, "a", "1");
            git_ok(d, &["add", "."]);
            record(&"1".repeat(digits));
            git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
            std::fs::create_dir_all(d.join("lib/sub")).unwrap();
            git_ok(d, &["switch", "-q", "-c", "side"]);
            record(&"2".repeat(digits));
            write(d, "lib/file", "2");
            git_ok(d, &["add", "lib/file"]);
            git_dated_ok(d, T0, &["commit", "-q", "-m", "two"]);
            git_ok(d, &["switch", "-q", "main"]);
            if staged {
                write(d, "a", "2");
                git_ok(d, &["add", "a"]);
            }
        };
        switch_and_commit(&format!("a submodule, staged: {staged}"), prepare, "side");
    }
}

/// The tree of a folder that is the same in both branches is not in the store, or cannot be read. A switch does not need it, and
/// it does not fail over it. A missing one is made again by the commit; the index never names one that was not read.
#[test]
fn a_switch_does_not_need_the_tree_of_a_folder_that_stays() {
    for damaged in [false, true] {
        for folder in ["dir", "dir/sub"] {
            for forgotten in [false, true] {
                let what = format!("{folder}, damaged: {damaged}, trees forgotten: {forgotten}");
                let sandbox = Sandbox::new("switch_without_a_tree");
                let pair = Pair::empty(&sandbox);
                let d = pair.native.clone();
                build(&d, false);
                // (`main` and `near` have the same `dir`)
                git_ok(&d, &["switch", "-q", "-c", "near"]);
                write(&d, "other/d.txt", "near\n");
                git_dated_ok(&d, T0 + 50, &["commit", "-q", "-am", "near"]);
                git_ok(&d, &["switch", "-q", "main"]);
                write(&d, "other/staged.txt", "staged\n");
                git_ok(&d, &["add", "."]);
                // (it puts all trees into the index)
                git_ok(&d, &["write-tree"]);
                let id = lose(&d, &format!("main:{folder}"));
                if damaged {
                    write(&git_dir(&d), &format!("objects/{}/{}", &id[..2], &id[2..]), "not an object");
                }
                if forgotten {
                    put_cache(&d, b"");
                } else {
                    assert_eq!(remembered(&d).len(), 4);
                }
                let done = native_dated(LATER).switch(&location(&d), "near", None, &Cancel::new());
                done.unwrap_or_else(|error| panic!("{what}: {error:#}"));
                let named = remembered(&d).values().any(|(_, named)| *named == id);
                assert_eq!(named, !forgotten, "{what}: whether the index names it");
                if !damaged {
                    common::cache_tree::assert_next_commit(&d, commit_next);
                }
            }
        }
    }
}

/// The blob of a file that the switch did not write is missing. In a damaged repository Git's commit after such a switch ends,
/// as it looks at every file again (in a partial clone it does not); ours takes the folder as the branch's own commit has it.
#[test]
fn a_commit_after_a_switch_takes_unchanged_folders_as_the_branch_has_them() {
    let sandbox = Sandbox::new("switch_without_a_blob");
    let d = Pair::empty(&sandbox).native.clone();
    build(&d, false);
    put_cache(&d, b"");
    lose(&d, "main:dir/sub/c.txt");
    native_dated(LATER).switch(&location(&d), "side", None, &Cancel::new()).unwrap();
    write(&d, "other/staged.txt", "staged\n");
    git_ok(&d, &["add", "other/staged.txt"]);
    common::cache_tree::assert_next_commit(&d, commit_next);
    commit_next(&d).unwrap();
    assert_eq!(git_ok(&d, &["rev-parse", "HEAD:dir"]), git_ok(&d, &["rev-parse", "HEAD~1:dir"]));
}

/// `main` is one commit with trees as an early Git made them.
fn early(d: &Path) {
    let repo = git2::Repository::open(d).unwrap();
    // (written as it is given: neither Git nor libgit2 would make a tree with such a mode)
    let tree = |lines: &[(&str, &str, git2::Oid)]| {
        let line = |(mode, name, id): &(&str, &str, git2::Oid)| {
            [format!("{mode} {name}\0").as_bytes(), id.as_bytes()].concat()
        };
        let bytes: Vec<u8> = lines.iter().flat_map(line).collect();
        repo.odb().unwrap().write(git2::ObjectType::Tree, &bytes).unwrap()
    };
    let blob = |text: &str| repo.blob(text.as_bytes()).unwrap();
    let sub = tree(&[("100664", "older", blob("older\n")), ("100775", "run", blob("run\n"))]);
    let dir = tree(&[("100644", "new", blob("new\n")), ("100664", "old", blob("old\n")), ("40000", "sub", sub)]);
    let root = tree(&[("40000", "dir", dir), ("100644", "f", blob("f\n"))]);
    let id = git_dated_ok(d, T0, &["commit-tree", "-m", "early", &root.to_string()]);
    git_ok(d, &["update-ref", "refs/heads/main", id.trim()]);
    git_ok(d, &["reset", "-q", "--hard"]);
    assert_eq!(git_ok(d, &["write-tree"]).trim(), root.to_string(), "Git's cache names the early trees");
}

/// A switch to such a commit does not leave its trees in the index, so the next commit makes them as Git makes trees now.
#[test]
fn a_commit_after_a_switch_to_the_trees_of_an_early_git_is_gits() {
    let sandbox = Sandbox::new("early_switch");
    let pair = Pair::empty(&sandbox);
    pair.both(|d| {
        early(d);
        git_ok(d, &["switch", "-q", "-c", "later"]);
        for name in ["dir/new", "dir/sub/run", "f"] {
            write(d, name, "later\n");
        }
        put_cache(d, b"");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "later"]);
    });
    git_ok(&pair.git, &["switch", "-q", "main"]);
    native_dated(LATER).switch(&location(&pair.native), "main", None, &Cancel::new()).unwrap();
    assert_eq!([remembered(&pair.native), remembered(&pair.git)].map(|trees| trees.len()), [0, 0]);
    pair.both(|d| write(d, "f", "changed\n"));
    git_ok(&pair.git, &["add", "f"]);
    stage(&native_dated(LATER), &pair.native, "f");
    dated_git(&pair.git, &["commit", "-q", "-m", "made"]);
    commit(&native_dated(LATER), &pair.native);
    assert_eq!(head_id(&pair.native), head_id(&pair.git));
}

/// The trees of an early Git say 100664 where the index says 100644. Git's own cache names those trees, and they stay as
/// they are where nothing below them changes: they are no wrong nodes.
#[test]
fn the_trees_of_an_early_git_stay_where_nothing_changes() {
    for (change, stash) in [("", false), ("f", false), ("dir/old", false), ("dir/sub/older", false), ("f", true)] {
        let sandbox = Sandbox::new("early_modes");
        let pair = Pair::empty(&sandbox);
        pair.both(|d| {
            early(d);
            if !change.is_empty() {
                write(d, change, "changed\n");
            }
        });
        if stash {
            dated_git(&pair.git, &["stash", "push", "-q"]);
            native_dated(LATER).stash(&location(&pair.native), None, false, &Cancel::new()).unwrap();
        } else {
            if !change.is_empty() {
                git_ok(&pair.git, &["add", change]);
                stage(&native_dated(LATER), &pair.native, change);
            }
            dated_git(&pair.git, &["commit", "-q", "-m", "made"]);
            commit(&native_dated(LATER), &pair.native);
        }
        // (the snapshot's own look at the cache knows no early trees: what the cache says is compared first, then it goes)
        let state = |d: &Path| {
            let cache = trees(d);
            put_cache(d, b"");
            format!("{cache}{}", snapshot(d))
        };
        assert_eq!(state(&pair.git), state(&pair.native), "'{change}' changed, stash {stash}");
    }
}

/// The valid nodes of the index's cache: the folder, how many entries it has, and its tree.
fn remembered(d: &Path) -> std::collections::BTreeMap<String, (usize, String)> {
    fn below(
        rest: &mut &[u8],
        above: &str,
        id_len: usize,
        found: &mut std::collections::BTreeMap<String, (usize, String)>,
    ) {
        let nul = rest.iter().position(|byte| *byte == 0).unwrap();
        let folder = format!("{above}{}/", std::str::from_utf8(&rest[..nul]).unwrap());
        let end = rest.iter().position(|byte| *byte == b'\n').unwrap();
        let (count, folders) = std::str::from_utf8(&rest[nul + 1..end]).unwrap().split_once(' ').unwrap();
        *rest = &rest[end + 1..];
        if let Ok(count) = count.parse() {
            let id: String = rest[..id_len].iter().map(|byte| format!("{byte:02x}")).collect();
            *rest = &rest[id_len..];
            found.insert(folder.clone(), (count, id));
        }
        (0..folders.parse::<usize>().unwrap()).for_each(|_| below(rest, &folder, id_len, found));
    }
    let bytes = std::fs::read(git_dir(d).join("index")).unwrap();
    let mut found = std::collections::BTreeMap::new();
    if let Some(at) = bytes.windows(4).rposition(|name| name == b"TREE") {
        let len = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let mut rest = &bytes[at + 8..at + 8 + len];
        below(&mut rest, "", common::id_digits() / 2, &mut found);
        assert!(rest.is_empty());
    }
    found
}

/// Fails when the index of Git's copy has a tree that ours lacks. (Ours may have more: with something staged, Git's knows the
/// trees up to the first folder, in the order of the paths, whose new tree is not in the store.)
#[track_caller]
fn assert_knows_what_git_does(pair: &Pair, what: &str) {
    let (git, ours) = (remembered(&pair.git), remembered(&pair.native));
    assert!(git.iter().all(|(folder, tree)| ours.get(folder) == Some(tree)), "{what}: Git's {git:?}, ours {ours:?}");
}

/// After a switch Git's index names the trees of folders that are as the branch has them, so the next commit makes none of
/// them again. So does ours, also when its cache was wrong before.
#[test]
fn a_switch_leaves_the_trees_in_the_index_that_git_does() {
    type Edit = fn(&Path);
    fn stage_one(d: &Path, name: &str) {
        write(d, name, "staged\n");
        git_ok(d, &["add", name]);
    }
    let edits: [(&str, Edit, usize); 6] = [
        ("nothing", |_| {}, 4),
        ("a change that is not staged", |d| write(d, "dir/sub/c.txt", "edited\n"), 4),
        ("a staged change", |d| stage_one(d, "dir/sub/c.txt"), 1),
        ("a staged file in a new folder", |d| stage_one(d, "new/file"), 3),
        ("a staged file at the top", |d| stage_one(d, "z.txt"), 3),
        (
            "a staged folder that is gone",
            |d| {
                git_ok(d, &["rm", "-q", "-r", "dir/sub"]);
            },
            1,
        ),
    ];
    for (name, edit, known) in edits {
        for kind in [None].into_iter().chain(WRONG.map(Some)) {
            let sandbox = Sandbox::new("trees_after_a_switch");
            let pair = Pair::empty(&sandbox);
            pair.both(|d| {
                build(d, false);
                edit(d);
            });
            if let Some(kind) = kind {
                put_cache(&pair.native, &wrong_cache(&pair.native, kind));
            }
            git_ok(&pair.git, &["switch", "-q", "side"]);
            native_dated(LATER).switch(&location(&pair.native), "side", None, &Cancel::new()).unwrap();
            assert_knows_what_git_does(&pair, &format!("{name}, the cache before: {kind:?}"));
            assert_eq!(remembered(&pair.native).len(), known, "{name}, the cache before: {kind:?}");
            assert_eq!(trees(&pair.native), trees(&pair.git), "{name}, the cache before: {kind:?}");
            common::cache_tree::assert_next_commit(&pair.native, commit_next);
        }
    }
}

/// The commit takes the tree it made under the lock only when the index is still that file: `pre-commit` may stage more, or
/// take back what was staged.
#[test]
fn what_the_pre_commit_hook_stages_is_committed() {
    let git = common::git_in_sh();
    for script in ["echo hooked > a.txt\nGIT add a.txt", "GIT reset -q -- dir/b.txt", "exit 0"] {
        let sandbox = Sandbox::new("staging_hook");
        let pair = Pair::empty(&sandbox);
        pair.both(|d| {
            build(d, true);
            write(d, "other/d.txt", "changed\n");
            git_ok(d, &["add", "other/d.txt"]);
            let text = format!("#!/bin/sh\n{}\n", script.replace("GIT", &git));
            common::write_hook(git_dir(d).join("hooks/pre-commit"), &text).unwrap();
        });
        dated_git(&pair.git, &["commit", "-q", "-m", "made"]);
        native_dated(LATER).commit(&location(&pair.native), "made", None, None, &Cancel::new()).unwrap();
        let state = |d: &Path| format!("{}{}{}", trees(d), git_ok(d, &["ls-tree", "-r", "HEAD"]), snapshot(d));
        assert_eq!(state(&pair.git), state(&pair.native), "{script}");
    }
}

/// Another program writes an index with a wrong cache between two picks of one call, after the first has moved the branch: the
/// index that the first pick left is not taken for it.
#[test]
fn a_wrong_cache_written_between_two_picks_is_not_believed() {
    for kind in WRONG {
        let sb = Sandbox::new(&format!("wrong_cache_between_{}", kind.replace(' ', "_")));
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            build(d, false);
            git_ok(d, &["switch", "-q", "side"]);
            write(d, "dir/sub/c.txt", "side c\n");
            git_dated_ok(d, T0 + 40, &["commit", "-q", "-am", "side again"]);
            git_ok(d, &["switch", "-q", "main"]);
        });
        dated_git(&pair.git, &["cherry-pick", "side~1", "side"]);
        let d = pair.native.clone();
        let ids = ["side~1", "side"].map(|name| git_ok(&d, &["rev-parse", name]).trim().to_string());
        let wrong = wrong_cache(&d, kind);
        let tip = |d: &Path| std::fs::read(git_dir(d).join("refs").join("heads").join("main")).ok();
        let (start, at) = (tip(&d), d.clone());
        let put = std::rc::Rc::new(std::cell::Cell::new(false));
        let done = put.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |_| {
            if !done.get() && tip(&at) != start {
                put_cache(&at, &wrong);
                done.set(true);
            }
            None
        })));
        let options = CherryPickOptions { record_origin: false, ..Default::default() };
        let answer = native_dated(LATER).cherry_pick(&location(&d), &ids, &options, None, &Cancel::new());
        sgd_core::native_write::set_failpoint(None);
        assert!(put.get(), "{kind}: no step came after the first pick");
        assert!(answer.is_ok_and(|result| result.completed()), "{kind}");
        assert_eq!(head_id(&d), head_id(&pair.git), "{kind}: the commits differ");
        assert_eq!(trees(&d), trees(&pair.git), "{kind}: the index has a wrong tree");
        assert_eq!(git_ok(&d, &["status", "--porcelain"]), "", "{kind}");
    }
}

/// The commit of `a.txt` with this text, as both make it.
fn commit_a(pair: &Pair, time: i64, text: &str) -> [bool; 2] {
    pair.both(|d| {
        write(d, "a.txt", text);
        git_ok(d, &["add", "a.txt"]);
    });
    let git = git_dated_try(&pair.git, time, &["commit", "-q", "-m", text]).ok();
    let ours = native_dated(time).commit(&location(&pair.native), text, None, None, &Cancel::new()).is_ok();
    [git, ours]
}

/// Another program puts a wrong cache into the index that our own write just left, with the same entries: the trees that were
/// right then do not count for it. Also with `index.skipHash`, where both files end with the same zeros, and when our write is
/// a stage and a commit follows it.
#[test]
fn a_wrong_cache_in_the_place_of_our_own_is_not_believed() {
    for skip_hash in [false, true] {
        for kind in WRONG {
            let what = format!("{kind}, index.skipHash {skip_hash}");
            let sandbox = Sandbox::new("wrong_cache_after_ours");
            let pair = Pair::empty(&sandbox);
            pair.both(|d| {
                build(d, false);
                git_ok(d, &["config", "index.skipHash", &skip_hash.to_string()]);
            });
            // (twice, so that the second finds the index of the first)
            for (time, text) in [(LATER, "one\n"), (LATER + 1, "two\n")] {
                assert_eq!(commit_a(&pair, time, text), [true; 2], "{what}");
            }
            for act in ["commit", "stage"] {
                let d = &pair.native;
                pair.both(|d| write(d, "other/d.txt", act));
                git_ok(&pair.git, &["add", "other/d.txt"]);
                stage(&native_dated(LATER), d, "other/d.txt");
                put_cache(d, &wrong_cache(d, kind));
                if skip_hash {
                    let index = git_dir(d).join("index");
                    let mut bytes = std::fs::read(&index).unwrap();
                    let end = bytes.len() - common::id_digits() / 2;
                    bytes[end..].fill(0);
                    std::fs::write(&index, bytes).unwrap();
                }
                if act == "stage" {
                    pair.both(|d| write(d, "dir/sub/c.txt", "more\n"));
                    git_ok(&pair.git, &["add", "dir/sub/c.txt"]);
                    stage(&native_dated(LATER), d, "dir/sub/c.txt");
                    assert_eq!(trees(d), trees(&pair.git), "{what}: the index has a wrong tree after a stage");
                }
                git_dated_ok(&pair.git, LATER + 2, &["commit", "-q", "-m", "next"]);
                commit_next_at(d, LATER + 2).unwrap_or_else(|error| panic!("{what}, {act}: {error}"));
                assert_eq!(head_id(d), head_id(&pair.git), "{what}, {act}: the commits differ");
                assert_eq!(trees(d), trees(&pair.git), "{what}, {act}: the index has a wrong tree");
            }
        }
    }
}

fn commit_next_at(d: &Path, time: i64) -> Result<(), String> {
    let done = native_dated(time).commit(&location(d), "next", None, None, &Cancel::new());
    done.map(|_| ()).map_err(|error| format!("{error:#}"))
}

/// The repository is deleted and made anew at the same place, and the same index file is put into it: its trees are right, and
/// not in the store. A commit stores them, as Git's does, and it is refused where the files' objects are missing too.
#[test]
fn the_index_of_a_repository_that_was_made_anew_has_its_trees_stored() {
    for has_files in [true, false] {
        let sandbox = Sandbox::new("made_anew");
        let pair = Pair::empty(&sandbox);
        pair.both(|d| build(d, false));
        assert_eq!(commit_a(&pair, LATER, "one\n"), [true; 2]);
        pair.both(|d| {
            let index = index_bytes(d);
            remove_repository(d);
            git_ok(d, &["init", "-q", "--initial-branch=main"]);
            for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
                git_ok(d, &["config", key, value]);
            }
            if has_files {
                git_ok(d, &["hash-object", "-w", "a.txt", "dir/b.txt", "dir/sub/c.txt", "other/d.txt"]);
            }
            std::fs::write(git_dir(d).join("index"), index).unwrap();
        });
        let git = git_dated_try(&pair.git, LATER + 1, &["commit", "-q", "-m", "next"]);
        let ours = commit_next_at(&pair.native, LATER + 1);
        assert_eq!(ours.is_ok(), git.ok(), "files {has_files}: ours {ours:?}, Git {}", git.text());
        assert_eq!(git.ok(), has_files, "{}", git.text());
        if has_files {
            assert_eq!(head_id(&pair.native), head_id(&pair.git));
            let found = git_try(&pair.native, &["fsck", "--full", "--strict"]);
            assert!(found.ok() && !found.text().contains("missing"), "{}", found.text());
        }
    }
}

/// Deletes the repository of `d`, and leaves its files.
fn remove_repository(d: &Path) {
    fn writable(folder: &Path) {
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() {
                writable(&entry.path());
            } else {
                // (objects are read-only, which Windows does not delete)
                let mut permissions = entry.metadata().unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                std::fs::set_permissions(entry.path(), permissions).unwrap();
            }
        }
    }
    let folder = git_dir(d);
    assert!(folder.starts_with(d) && folder.ends_with(".git"), "{}", folder.display());
    writable(&folder);
    std::fs::remove_dir_all(folder).unwrap();
}
