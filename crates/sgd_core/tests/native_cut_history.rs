//! Writes in a clone whose history was cut off (`git clone --depth`), beside Git. The commit at the cut names a parent, but
//! neither Git nor libgit2 shows one: it must not be taken for the first commit of the repository, because a branch that is
//! moved or rebuilt on that ground has nothing in common with the server's any more.
//!
//! What fetch, pull and push do with the list of such commits (`shallow`) is in `native_shallow.rs`.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::oracle;
use sgd_core::{Cancel, CherryPickOptions, CommonCommit, Git};
use std::path::Path;
use support::*;

const T0: i64 = 1_700_000_000;
const NOW: i64 = T0 + 9_000;

/// `main` with the commits 1 to 4, `side` with two of its own on 2, `old` at 3, and copies of it with `--depth`. (With 2, `main`
/// has three commits there: the last one is the second of `old`.)
struct Server {
    sb: Sandbox,
}

impl Server {
    fn new(name: &str) -> Server {
        allow_folders();
        let sb = Sandbox::new(name);
        let d = sb.path("server");
        std::fs::create_dir_all(&d).unwrap();
        git_ok(&d, &["init", "-q", "--initial-branch=main"]);
        let commit = |name: &str, time: i64| {
            write(&d, "a.txt", &format!("{name}\n"));
            write(&d, &format!("{name}.txt"), "x\n");
            git_ok(&d, &["add", "."]);
            git_dated_ok(&d, T0 + time, &["commit", "-q", "-m", name]);
        };
        commit("one", 0);
        commit("two", 60);
        git_ok(&d, &["branch", "side"]);
        commit("three", 120);
        git_ok(&d, &["branch", "old"]);
        commit("four", 180);
        git_ok(&d, &["switch", "-q", "side"]);
        for (name, time) in [("s-one", 200), ("s-two", 260)] {
            write(&d, "s.txt", &format!("{name}\n"));
            git_ok(&d, &["add", "."]);
            git_dated_ok(&d, T0 + time, &["commit", "-q", "-m", name]);
        }
        git_ok(&d, &["switch", "-q", "main"]);
        Server { sb }
    }

    fn address(&self) -> String {
        let path = self.sb.path("server").to_string_lossy().replace('\\', "/");
        format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" })
    }

    /// Two copies in a folder `name`, each with local branches `side` and `old`.
    fn clones(&self, name: &str, options: &[&str]) -> Pair {
        let root = self.sb.path(name);
        std::fs::create_dir_all(&root).unwrap();
        let pair = Pair { git: root.join("git"), native: root.join("native") };
        pair.both(|d| {
            let (address, to) = (self.address(), d.to_str().unwrap());
            git_ok(&root, &[&["clone", "-q", "--no-single-branch"], options, &[&address, to]].concat());
            git_ok(d, &["config", "user.name", COMMITTER.0]);
            git_ok(d, &["config", "user.email", COMMITTER.1]);
            for branch in ["side", "old"] {
                git_ok(d, &["branch", "-q", branch, &format!("origin/{branch}")]);
            }
        });
        pair
    }
}

/// With what each commit names as its parents, which `git log` does not show at the cut, and the list itself.
fn all_of(d: &Path) -> String {
    let named = |id: &str| git_ok(d, &["cat-file", "-p", id]);
    let tips = git_ok(d, &["for-each-ref", "--format=%(objectname)"]);
    let tips: Vec<String> = tips.lines().map(named).collect();
    let orig = read(&git_dir(d), "ORIG_HEAD");
    format!(
        "{}-- shallow\n{}-- ORIG_HEAD\n{orig}-- commits\n{}",
        snapshot(d),
        read(&git_dir(d), "shallow"),
        tips.join("\n")
    )
}

fn undo(git: &Git, d: &Path) -> anyhow::Result<()> {
    git.undo_commit(&location(d), "main", &head_id(d)).map(drop)
}

/// Makes the newest `count` commits one.
fn squash(git: &Git, d: &Path, count: usize) -> anyhow::Result<()> {
    let ids = git_ok(d, &["rev-list", "--first-parent", "--max-count", &count.to_string(), "HEAD"]);
    let ids: Vec<String> = ids.lines().map(str::to_string).collect();
    assert_eq!(ids.len(), count, "the scene has them");
    git.squash_commits(&location(d), "main", &ids[0], &ids, "squashed", None)
}

/// Refused, with the reason and the way to the rest, and nothing is changed.
fn refused_at_the_cut(what: &str, d: &Path, ours: impl Fn(&Git, &Path) -> anyhow::Result<()>) {
    let before = all_of(d);
    let error = ours(&native_dated(NOW), d).expect_err(what).to_string();
    for part in
        ["history of this clone was cut off", "(a clone with --depth)", "othing was changed", "`git fetch --unshallow`"]
    {
        assert!(error.contains(part), "{what}: {part:?} is missing in {error}");
    }
    assert_eq!(all_of(d), before, "{what}: something was changed");
}

/// Git has no commit before the one at the cut either.
fn git_has_none_before(what: &str, d: &Path, name: &str) {
    let said = git_try(d, &["reset", "--soft", name]);
    assert!(!said.ok() && said.text().contains("unknown revision"), "{what}: {}", said.text());
}

#[test]
fn undo_stops_where_the_history_was_cut_off() {
    let server = Server::new("cut-undo");
    for (depth, undone) in [("1", 0), ("2", 2)] {
        let pair = server.clones(&format!("undo-{depth}"), &["--depth", depth]);
        for at in 0..undone {
            git_dated_ok(&pair.git, NOW, &["reset", "-q", "HEAD~1"]);
            undo(&native_dated(NOW), &pair.native).unwrap();
            assert_eq!(head_id(&pair.git), head_id(&pair.native), "depth {depth}, undo {at}");
            let status = ["status", "--porcelain", "--untracked-files=all"];
            assert_eq!(git_ok(&pair.git, &status), git_ok(&pair.native, &status), "depth {depth}, undo {at}");
        }
        git_has_none_before(depth, &pair.git, "HEAD~1");
        refused_at_the_cut(&format!("depth {depth}"), &pair.native, undo);
    }
}

#[test]
fn a_squash_stops_where_the_history_was_cut_off() {
    let server = Server::new("cut-squash");
    // (all the commits that there are, and one less)
    for (depth, count, is_all) in [("2", 3, true), ("2", 2, false)] {
        let what = format!("{count} commits, depth {depth}");
        let pair = server.clones(&format!("squash-{depth}-{count}"), &["--depth", depth]);
        let before = format!("HEAD~{count}");
        if is_all {
            git_has_none_before(&what, &pair.git, &before);
            refused_at_the_cut(&what, &pair.native, |git, d| squash(git, d, count));
            continue;
        }
        let ids = [&pair.git, &pair.native].map(|d| git_ok(d, &["rev-parse", &before, "HEAD^{tree}"]));
        squash(&native_dated(NOW), &pair.native, count).unwrap();
        assert_eq!(ids[0], ids[1], "{what}");
        assert_eq!(git_ok(&pair.native, &["rev-parse", "HEAD~1", "HEAD^{tree}"]), ids[1], "{what}");
    }
    // below others: the commits that follow would be made again on it
    let pair = server.clones("squash-below", &["--depth", "2"]);
    refused_at_the_cut("the two oldest of three", &pair.native, |git, d| {
        let ids = git_ok(d, &["rev-list", "HEAD"]);
        let ids: Vec<String> = ids.lines().map(str::to_string).collect();
        git.squash_commits(&location(d), "main", &ids[0], &ids[1..], "squashed", None)
    });
}

#[test]
fn a_cut_elsewhere_stops_nothing_and_a_first_commit_is_one() {
    let server = Server::new("cut-elsewhere");
    // only `side` is cut off: `main` has everything
    let pair = server.clones("other", &[]);
    pair.both(|d| {
        git_ok(d, &["branch", "-q", "-D", "side"]);
        git_ok(d, &["fetch", "-q", "--depth", "1", "origin", "side:side"]);
        assert_ne!(read(&git_dir(d), "shallow"), "", "the scene has a cut");
    });
    git_dated_ok(&pair.git, NOW, &["reset", "-q", "HEAD~1"]);
    undo(&native_dated(NOW), &pair.native).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    squash(&native_dated(NOW), &pair.native, 2).unwrap();
    assert_eq!(git_ok(&pair.native, &["rev-list", "--count", "HEAD"]).trim(), "2");

    // the parent is here, and yet the history ends before it
    let pair = server.clones("parent-is-here", &[]);
    pair.both(|d| {
        write(&git_dir(d), "shallow", &format!("{}\n", head_id(d)));
        git_ok(d, &["cat-file", "-e", &git_ok(d, &["rev-parse", "old"])[..40]]);
    });
    git_has_none_before("the parent is here", &pair.git, "HEAD~1");
    refused_at_the_cut("the parent is here", &pair.native, undo);

    // a first commit in a clone that has a cut, and one in a list of cuts: it names no parent
    for listed in [false, true] {
        let pair = server.clones(&format!("first-{listed}"), &["--depth", "1"]);
        pair.both(|d| {
            git_ok(d, &["branch", "-q", "-m", "main", "cut"]);
            git_ok(d, &["switch", "-q", "--orphan", "main"]);
            for name in ["first", "second"] {
                write(d, "new.txt", name);
                git_ok(d, &["add", "new.txt"]);
                git_dated_ok(d, T0 + 400, &["commit", "-q", "-m", name]);
            }
            if listed {
                let first = git_ok(d, &["rev-parse", "HEAD~1"]);
                write(&git_dir(d), "shallow", &format!("{}{first}", read(&git_dir(d), "shallow")));
            }
        });
        let git = native_dated(NOW);
        squash(&git, &pair.native, 2).unwrap();
        assert_eq!(git_ok(&pair.native, &["rev-list", "--count", "HEAD"]).trim(), "1", "listed {listed}");
        undo(&git, &pair.native).unwrap();
        assert!(
            !git_try(&pair.native, &["rev-parse", "--verify", "-q", "HEAD"]).ok(),
            "listed {listed}: no commit is left"
        );
        assert_eq!(read(&pair.native, "new.txt"), "second");
    }
}

/// A list of cuts that says nothing, or cannot be read, is no reason to call a commit the first one.
#[test]
fn a_list_of_cuts_that_cannot_be_read_makes_no_first_commit() {
    let server = Server::new("cut-unreadable");
    type Spoil = (&'static str, fn(&Path));
    let spoil: [Spoil; 4] = [
        ("gone", |list| std::fs::remove_file(list).unwrap()),
        ("empty", |list| std::fs::write(list, "").unwrap()),
        ("no id", |list| std::fs::write(list, "nothing of the kind\n").unwrap()),
        ("a folder", |list| {
            std::fs::remove_file(list).unwrap();
            std::fs::create_dir(list).unwrap();
        }),
    ];
    for (what, spoil) in spoil {
        for name in ["undo", "squash"] {
            let pair = server.clones(&format!("unreadable-{}-{name}", what.replace(' ', "-")), &["--depth", "2"]);
            let d = &pair.native;
            let ids: Vec<String> = git_ok(d, &["rev-list", "HEAD"]).lines().map(str::to_string).collect();
            assert_eq!(ids.len(), 3, "the scene has them");
            if name == "undo" {
                git_ok(d, &["reset", "-q", "--hard", "HEAD~2"]);
            }
            let (head, place) = (head_id(d), location(d));
            let refs =
                || (read(&git_dir(d), "HEAD"), read(&git_dir(d), "refs/heads/main"), index_bytes(d), worktree_files(d));
            spoil(&git_dir(d).join("shallow"));
            let before = refs();
            let git = native_dated(NOW);
            let done = match name {
                "undo" => git.undo_commit(&place, "main", &head).map(drop),
                _ => git.squash_commits(&place, "main", &head, &ids, "squashed", None),
            };
            evidence("a list of cuts", format!("{what}, {name}: {done:?}"));
            assert!(done.is_err(), "{what}, {name}");
            assert_eq!(refs(), before, "{what}, {name}: something was changed");
        }
    }
}

/// What else asks for the commits before one. "Nothing in common" and "everything is new" must not become a decision that Git
/// does not make.
#[test]
fn the_other_writes_do_as_git_in_a_cut_off_history() {
    type Ours = fn(&Git, &Path) -> anyhow::Result<()>;
    type Row = (&'static str, fn(&Path), &'static [&'static str], Ours);
    let edited: fn(&Path) = |d| {
        write(d, "a.txt", "edited\n");
        write(d, "own.txt", "own\n");
    };
    let nothing: fn(&Path) = |_| {};
    let rows: [Row; 12] = [
        ("merge side", nothing, &["merge", "-q", "--no-edit", "side"], |git, d| {
            git.merge_branch(&location(d), "main", &head_id(d), "side", None, &Cancel::new())
        }),
        ("merge old", nothing, &["merge", "-q", "--no-edit", "old"], |git, d| {
            git.merge_branch(&location(d), "main", &head_id(d), "old", None, &Cancel::new())
        }),
        (
            "merge what is ahead",
            |d| {
                git_ok(d, &["branch", "-q", "ahead"]);
                git_ok(d, &["reset", "-q", "--hard", "origin/old"]);
            },
            &["merge", "-q", "--no-edit", "ahead"],
            |git, d| git.merge_branch(&location(d), "main", &head_id(d), "ahead", None, &Cancel::new()),
        ),
        ("delete side", nothing, &["branch", "-q", "-d", "side"], |git, d| git.delete_branch(&location(d), "side")),
        (
            "delete old without its upstream",
            |d| {
                git_ok(d, &["branch", "--unset-upstream", "old"]);
            },
            &["branch", "-q", "-d", "old"],
            |git, d| git.delete_branch(&location(d), "old"),
        ),
        (
            "delete side without its upstream",
            |d| {
                git_ok(d, &["branch", "--unset-upstream", "side"]);
            },
            &["branch", "-q", "-d", "side"],
            |git, d| git.delete_branch(&location(d), "side"),
        ),
        ("switch to side", nothing, &["switch", "-q", "side"], |git, d| {
            git.switch(&location(d), "side", None, &Cancel::new())
        }),
        ("pull with nothing new", nothing, &["pull", "--ff-only", "--no-rebase"], |git, d| {
            git.pull(&location(d), None)
        }),
        (
            "pull after going back",
            |d| {
                if git_try(d, &["rev-parse", "-q", "--verify", "HEAD~1"]).ok() {
                    git_ok(d, &["reset", "-q", "--hard", "HEAD~1"]);
                }
            },
            &["pull", "--ff-only", "--no-rebase"],
            |git, d| git.pull(&location(d), None),
        ),
        (
            "pull beside a commit of its own",
            |d| {
                git_ok(d, &["reset", "-q", "--hard", "origin/old"]);
                write(d, "own.txt", "own\n");
                git_ok(d, &["add", "."]);
                git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "own"]);
            },
            &["pull", "--ff-only", "--no-rebase"],
            |git, d| git.pull(&location(d), None),
        ),
        ("stash", edited, &["stash", "push", "-q", "--include-untracked", "-m", "kept"], |git, d| {
            git.stash(&location(d), Some("kept"), true, &Cancel::new()).map(drop)
        }),
        (
            "apply a stash",
            |d| {
                write(d, "a.txt", "edited\n");
                write(d, "own.txt", "own\n");
                git_dated_ok(d, T0 + 500, &["stash", "push", "-q", "--include-untracked", "-m", "kept"]);
            },
            &["stash", "apply", "-q", "--index"],
            |git, d| {
                let list = git.stashes(&location(d))?;
                git.apply_stash(&location(d), &list[0], false, &Cancel::new()).map(drop)
            },
        ),
    ];
    let server = Server::new("cut-others");
    let (mut wrong, mut compared) = (Vec::new(), 0);
    for depth in ["1", "2", "3", "4"] {
        for (at, (name, before, by_git, ours)) in rows.iter().enumerate() {
            let what = format!("{name}, depth {depth}");
            let pair = server.clones(&format!("others-{depth}-{at}"), &["--depth", depth]);
            pair.both(before);
            let git = git_dated_try(&pair.git, NOW, by_git);
            let said = ours(&native_dated(NOW), &pair.native);
            compared += 1;
            evidence("beside Git", format!("{what}: Git {} {:?}, ours {said:?}", git.ok(), git.text().lines().next()));
            // (the logs name the folder the clone came from, the same for both)
            let [one, two] = [&pair.git, &pair.native].map(|d| all_of(d));
            if git.ok() != said.is_ok() || one != two {
                wrong.push(format!("{what}\n--- Git: {}\n{one}\n--- ours: {said:?}\n{two}", git.text()));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {compared} are not as Git's:\n{}", wrong.len(), wrong.join("\n\n"));
    assert_eq!(compared, 48);
}

/// A push that would throw the server's commits away is refused also when the history here does not tell that they are there.
#[test]
fn a_push_after_a_cut_moves_the_server_only_forward() {
    for depth in ["1", "2"] {
        // what this side has: a commit on the server's newest one, one on an older one, one without the server's history
        type Own = (&'static str, fn(&Path));
        let own: [Own; 3] = [
            ("on the newest", |_| {}),
            ("on an older one", |d| drop(git_ok(d, &["reset", "-q", "--hard", "origin/old"]))),
            ("without the history", |d| {
                git_ok(d, &["branch", "-q", "-m", "main", "cut"]);
                git_ok(d, &["switch", "-q", "--orphan", "main"]);
                git_ok(d, &["config", "branch.main.remote", "origin"]);
                git_ok(d, &["config", "branch.main.merge", "refs/heads/main"]);
            }),
        ];
        for (name, before) in own {
            let what = format!("{name}, depth {depth}");
            // (a server for each: what arrives is compared too)
            let arrived = [true, false].map(|is_git| {
                let server = Server::new("cut-push");
                git_ok(&server.sb.path("server"), &["config", "core.bare", "true"]);
                let pair = server.clones("push", &["--depth", depth]);
                let d = if is_git { &pair.git } else { &pair.native };
                if name == "without the history" {
                    git_ok(d, &["switch", "-q", "main"]);
                }
                before(d);
                write(d, "own.txt", "own\n");
                git_ok(d, &["add", "."]);
                git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "own"]);
                let done = if is_git {
                    git_dated_try(d, NOW, &["push", "-q", "origin", "main:main"]).ok()
                } else {
                    let done = native_dated(NOW).push(&location(d), "main", None, None);
                    evidence("push", format!("{what}: {done:?}"));
                    done.is_ok()
                };
                let there = server.sb.path("server");
                (done, git_ok(&there, &["log", "--all", "--format=%H %P %s %D"]), git_ok(&there, &["fsck", "--strict"]))
            });
            assert_eq!(arrived[0], arrived[1], "{what}");
            assert_eq!(arrived[0].0, name == "on the newest", "{what}: the scene is not what it says");
        }
    }
}

/// What is only shown: ahead and behind, the commits to push and to pull, and "Compare branches".
#[test]
fn what_is_counted_in_a_cut_off_history_is_what_git_counts() {
    let server = Server::new("cut-counts");
    for depth in ["1", "2", "3", "4"] {
        let pair = server.clones(&format!("counts-{depth}"), &["--depth", depth]);
        let (d, git) = (&pair.native, native());
        let place = location(d);
        for upstream in ["origin/main", "origin/side", "origin/old"] {
            let what = format!("depth {depth}, main beside {upstream}");
            git_ok(d, &["branch", "-q", &format!("--set-upstream-to={upstream}")]);
            let status = git.status(&place).unwrap();
            let (mine, theirs) = (head_id(d), git_ok(d, &["rev-parse", upstream]).trim().to_string());
            let (ahead, behind) = oracle::distance(d, &theirs, &mine).unwrap();
            assert_eq!((status.ahead as usize, status.behind as usize), (ahead, behind), "{what}");
            assert_eq!(git.list_outgoing_commits(&place, 9).unwrap(), oracle::outgoing(d, 9), "{what}");
            assert_eq!(*git.list_unpushed_commits(&place, 9).unwrap(), oracle::unpushed(d, 9), "{what}");
            let found = git.compare_commits(&place, &mine, &theirs, &Cancel::new()).unwrap();
            let is_cut = git_ok(d, &["rev-parse", "--is-shallow-repository"]).trim() == "true";
            assert_eq!((found.ahead, found.behind, found.is_shallow), (ahead, behind, is_cut), "{what}");
            let base = git_try(d, &["merge-base", &mine, &theirs]);
            let base = if base.ok() { CommonCommit::One(base.stdout.trim().to_string()) } else { CommonCommit::None };
            assert_eq!(found.base, base, "{what}");
        }
    }
}

/// A pick needs the change that a commit made, and at the cut nobody knows it. Git takes every file of it as new and stops
/// with conflicts: a known difference (`docs/REFUSALS.md`).
#[test]
fn a_pick_of_the_commit_at_the_cut_is_refused_with_the_reason() {
    let server = Server::new("cut-pick");
    let pick = |git: &Git, d: &Path, names: &[&str]| {
        let ids: Vec<String> = names.iter().map(|name| git_ok(d, &["rev-parse", name]).trim().to_string()).collect();
        git.cherry_pick(&location(d), &ids, &CherryPickOptions::default(), None, &Cancel::new()).map(drop)
    };
    let pair = server.clones("one", &["--depth", "1"]);
    let said = git_dated_try(&pair.git, NOW, &["cherry-pick", "side"]);
    assert!(!said.ok() && said.text().contains("CONFLICT (add/add)"), "{}", said.text());
    refused_at_the_cut("one", &pair.native, |git, d| pick(git, d, &["side"]));
    let pair = server.clones("two", &["--depth", "2"]);
    refused_at_the_cut("two", &pair.native, |git, d| pick(git, d, &["side~1", "side"]));
    pick(&native_dated(NOW), &pair.native, &["side"]).unwrap();
}
