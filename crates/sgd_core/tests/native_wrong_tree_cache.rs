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
    use sha1::Digest;
    let index = git_dir(dir).join("index");
    let bytes = std::fs::read(&index).unwrap();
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
    let mut new = match tree.is_empty() {
        true => [before, after].concat(),
        false => [before, b"TREE", &(tree.len() as u32).to_be_bytes(), tree, after].concat(),
    };
    let sum = if id_len == 32 { sha2::Sha256::digest(&new).to_vec() } else { sha1::Sha1::digest(&new).to_vec() };
    new.extend(sum);
    std::fs::write(&index, new).unwrap();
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

#[test]
fn with_sha256_names() {
    common::these_with_sha256_names(&["a_commit_holds", "the_next_write", "a_missing"], &[]);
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

/// The trees of an early Git say 100664 where the index says 100644. Git's own cache names those trees, and they stay as
/// they are where nothing below them changes: they are no wrong nodes.
#[test]
fn the_trees_of_an_early_git_stay_where_nothing_changes() {
    for (change, stash) in [("", false), ("f", false), ("dir/old", false), ("dir/sub/older", false), ("f", true)] {
        let sandbox = Sandbox::new("early_modes");
        let pair = Pair::empty(&sandbox);
        pair.both(|d| {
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
            let dir =
                tree(&[("100644", "new", blob("new\n")), ("100664", "old", blob("old\n")), ("40000", "sub", sub)]);
            let root = tree(&[("40000", "dir", dir), ("100644", "f", blob("f\n"))]);
            let id = git_dated_ok(d, T0, &["commit-tree", "-m", "early", &root.to_string()]);
            git_ok(d, &["update-ref", "refs/heads/main", id.trim()]);
            git_ok(d, &["reset", "-q", "--hard"]);
            assert_eq!(git_ok(d, &["write-tree"]).trim(), root.to_string(), "Git's cache names the early trees");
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
