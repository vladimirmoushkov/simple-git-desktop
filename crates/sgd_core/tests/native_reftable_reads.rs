//! What the engine reads in a repository that keeps its references in a reftable, against Git's answer. (The reads that
//! are the same for every format are in `native_sha256_reads`; every write is refused, `sha256_write_guard`.)

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::run;
use formats::{Fixture, Kind};
use sgd_core::native_write::guards::{UsesOf, used_branches};
use sgd_core::{Cancel, Git, RepositoryLocation, Worktree};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// (Files too: the same questions, so that a wrong comparison is found.)
const KINDS: [Kind; 3] = [Kind::FilesSha1, Kind::ReftableSha1, Kind::ReftableSha256];

fn location(checkout: &Path) -> RepositoryLocation {
    common::native([]).open(checkout).unwrap()
}

fn admin(fixture: &Fixture, worktree: &Path) -> PathBuf {
    fixture.repo.join(".git").join("worktrees").join(worktree.file_name().unwrap())
}

/// The tables of the store in this Git folder are no tables any more.
fn damage(git_folder: &Path) {
    let mut damaged = 0;
    for entry in std::fs::read_dir(git_folder.join("reftable")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "ref") {
            // (another file in its place: the old one can be open)
            let other = path.with_extension("damaged");
            std::fs::write(&other, "no table\n").unwrap();
            std::fs::rename(&other, &path).unwrap();
            damaged += 1;
        }
    }
    assert!(damaged > 0, "{}", git_folder.display());
}

// ----------------------------------------------------------------------------------------------- HEAD of each worktree

/// What both say of each worktree, by its path: HEAD, branch, detached or not, the lock's reason.
type Shown = BTreeMap<String, (String, Option<String>, bool, Option<String>)>;

fn by_git(checkout: &Path) -> Shown {
    let mut shown = Shown::new();
    for record in run(checkout, &["worktree", "list", "--porcelain"]).split("\n\n").filter(|r| !r.trim().is_empty()) {
        let value = |key: &str| record.lines().find_map(|line| line.strip_prefix(key)).map(str::to_string);
        let branch = value("branch ").map(|name| name.strip_prefix("refs/heads/").unwrap().to_string());
        let detached = record.lines().any(|line| line == "detached");
        shown.insert(value("worktree ").unwrap(), (value("HEAD ").unwrap(), branch, detached, value("locked ")));
    }
    shown
}

fn by_us(git: &Git, checkout: &Path) -> Shown {
    let shown = |worktree: Worktree| {
        let path = worktree.path.to_str().unwrap().replace('\\', "/");
        (path, (worktree.head.unwrap(), worktree.branch, worktree.is_detached, worktree.lock_reason))
    };
    git.worktrees(&location(checkout)).unwrap().into_iter().map(shown).collect()
}

fn branches_in_use(checkout: &Path) -> anyhow::Result<Vec<String>> {
    let repo = git2::Repository::open(checkout)?;
    let mut names: Vec<String> = used_branches(&repo, true, UsesOf::Head)?
        .names()
        .map(|name| String::from_utf8(name.to_vec()).unwrap())
        .collect();
    names.sort();
    Ok(names)
}

#[test]
fn the_head_of_every_worktree_is_what_git_says() {
    for kind in KINDS {
        let fixture = formats::make(kind, "heads");
        let git = common::native([]);
        // beside a branch, a stopped cherry-pick and a locked detached one: a branch without a commit, a missing folder
        let (born, gone) = (fixture.sandbox.path(&["born"]), fixture.sandbox.path(&["gone"]));
        run(&fixture.repo, &["worktree", "add", "--quiet", "--orphan", "-b", "unborn", born.to_str().unwrap()]);
        run(&fixture.repo, &["worktree", "add", "--quiet", gone.to_str().unwrap(), "feature/größe"]);
        std::fs::remove_dir_all(&gone).unwrap();
        let check = |when: &str, count: usize| {
            for checkout in [&fixture.repo, &fixture.side, &fixture.detached] {
                let theirs = by_git(checkout);
                assert_eq!(theirs.len(), count, "{kind:?}, {when}");
                assert_eq!(by_us(&git, checkout), theirs, "{kind:?}, {when}, from {}", checkout.display());
                let mut used: Vec<String> = theirs.into_values().filter_map(|(_, branch, ..)| branch).collect();
                used.sort();
                assert_eq!(branches_in_use(checkout).unwrap(), used, "{kind:?}, {when}");
            }
        };
        check("at first", 6);
        // the same value answers again after Git moved each kind of HEAD
        run(&fixture.repo, &["switch", "--quiet", "--create", "moved"]);
        run(&fixture.side, &["switch", "--quiet", "--detach", "main~1"]);
        run(&fixture.detached, &["switch", "--quiet", "side"]);
        run(&fixture.side, &["pack-refs", "--all"]);
        check("after switches", 6);
    }
}

/// A table that cannot be read is said, and is never "no branch": the main worktree's stops the list, a linked one's is a
/// row that offers nothing; no question about the use of a branch is answered.
#[test]
fn a_head_that_cannot_be_read_is_never_none() {
    for kind in [Kind::ReftableSha1, Kind::ReftableSha256] {
        let fixture = formats::make(kind, "damaged_heads");
        let git = common::native([]);
        damage(&admin(&fixture, &fixture.side));
        let rows = git.worktrees(&location(&fixture.repo)).unwrap();
        let row = rows.iter().find(|row| row.path.file_name() == fixture.side.file_name()).unwrap();
        assert_eq!((&row.branch, row.is_locked), (&None, true), "{row:?}");
        assert!(row.lock_reason.as_deref().is_some_and(|why| why.contains("HEAD cannot be read")), "{row:?}");
        let error = branches_in_use(&fixture.repo).expect_err("side's branch is not known").to_string();
        assert!(error.contains("/side'") && error.contains("reference table"), "{error}");

        let fixture = formats::make(kind, "damaged_main");
        damage(&fixture.repo.join(".git"));
        let error = common::native([]).worktrees(&location_of(&fixture)).expect_err("nothing can be listed");
        assert!(!error.to_string().is_empty());
    }
}

/// Git itself cannot answer in a repository whose main store is damaged.
fn location_of(fixture: &Fixture) -> RepositoryLocation {
    let folder = fixture.repo.join(".git");
    RepositoryLocation {
        common_directory: folder.clone(),
        git_directory: folder,
        worktree_path: Some(fixture.repo.clone()),
        is_bare: false,
    }
}

/// Everything that asks which branches are in use, while the HEAD of the worktree `side` cannot be read: refused with the
/// folder and the way out, and nothing changes. (Git 2.56 does all six.)
#[test]
fn no_branch_is_touched_while_the_head_of_a_worktree_cannot_be_read() {
    type Act = fn(&Git, &RepositoryLocation, &Fixture) -> anyhow::Result<()>;
    let acts: [(&str, Act); 6] = [
        ("delete", |git, at, _| {
            // (by force: `side` is not merged, which would be another refusal)
            sgd_core::native_write::branches::delete_branch(git, at, "side", true, &Cancel::new()).map(drop)
        }),
        ("switch", |git, at, _| git.switch(at, "side", None, &Cancel::new())),
        ("rename", |git, at, _| {
            sgd_core::native_write::branches::rename_branch(git, at, "side", "other", &Cancel::new())
        }),
        ("worktree add", |git, at, fixture| {
            git.add_worktree(at, &fixture.sandbox.path(&["added"]), "side", None, None, &Cancel::new())
        }),
        ("fetch into", |git, at, _| git.fetch(at, &Cancel::new(), None)),
        ("push into", |git, _, fixture| {
            // (into a repository with its own working tree nothing is pushed at all)
            run(&fixture.repo, &["config", "core.bare", "true"]);
            let far = git.open(&fixture.sandbox.path(&["far"]))?;
            git.push(&far, "side", None, None)
        }),
    ];
    // a file no one can read (on every system), and one that says nothing
    type Damage = fn(&Path);
    let damages: [(&str, Damage); 3] = [
        ("unreadable", |head| {
            std::fs::remove_file(head).unwrap();
            std::fs::create_dir(head).unwrap();
        }),
        ("nonsense", |head| std::fs::write(head, "junk\n").unwrap()),
        ("empty", |head| std::fs::write(head, "").unwrap()),
    ];
    for (what, damage) in damages {
        for (name, act) in acts {
            let fixture = formats::make(Kind::FilesSha1, "unread_head");
            let far = fixture.sandbox.path(&["far"]);
            let folder = |path: &Path| path.to_str().unwrap().replace('\\', "/");
            run(&fixture.repo, &["reset", "--quiet", "--hard"]);
            run(&fixture.repo, &["branch", "--quiet", "--force", "moved", "side"]);
            run(
                &fixture.sandbox.root,
                &["clone", "--quiet", "--branch", "side", &folder(&fixture.repo), &folder(&far)],
            );
            run(&far, &["commit", "--quiet", "--allow-empty", "-m", "far"]);
            run(&fixture.repo, &["remote", "set-url", "origin", &folder(&far)]);
            run(&fixture.repo, &["config", "remote.origin.fetch", "+refs/heads/side:refs/heads/side"]);
            let git = common::native([]);
            let location = git.open(&fixture.repo).unwrap();
            let refs = run(&fixture.repo, &["for-each-ref"]);
            let head = admin(&fixture, &fixture.side).join("HEAD");
            // with a HEAD that can be read they say that the branch is in use (a rename takes that HEAD along)
            if name != "rename" {
                let error = act(&git, &location, &fixture).expect_err(name).to_string();
                assert!(!error.contains("cannot be read"), "{name}: {error}");
            }
            damage(&head);
            let error = act(&git, &location, &fixture).expect_err(name).to_string();
            for words in ["cannot be read", "git worktree prune", &folder(&fixture.side)] {
                assert!(error.contains(words), "{what}, {name}: {error}");
            }
            assert_eq!(run(&fixture.repo, &["for-each-ref"]), refs, "{what}, {name}");
            assert!(!fixture.sandbox.path(&["added"]).exists(), "{what}, {name}");
            // the way out: afterwards the branch is free
            std::fs::remove_dir_all(&fixture.side).unwrap();
            run(&fixture.repo, &["worktree", "prune"]);
            act(&git, &location, &fixture).unwrap_or_else(|error| panic!("{what}, {name}, after the prune: {error:#}"));
        }
    }
}

/// HEAD as a symbolic link (`core.preferSymlinkRefs`): Git reads the link's text as the name and does not follow it. In a
/// linked worktree the link leads nowhere, in the main one only if the branch is packed.
#[cfg(unix)]
#[test]
fn a_head_that_is_a_link_names_its_branch() {
    use sgd_core::native_write::branches::{delete_branch, rename_branch};
    let git = common::native([]);
    let cancel = Cancel::new();
    for (branch, packed) in [("main", false), ("main", true), ("side", false), ("side", true)] {
        let what = format!("{branch}, packed: {packed}");
        let make = |name: &str| {
            let fixture = formats::make(Kind::FilesSha1, name);
            let folder = fixture.repo.join(".git");
            run(&fixture.repo, &["pack-refs", "--all"]);
            if !packed {
                let tip = run(&fixture.repo, &["rev-parse", branch]);
                std::fs::write(folder.join("refs").join("heads").join(branch), tip).unwrap();
            }
            let head = if branch == "main" { folder } else { admin(&fixture, &fixture.side) }.join("HEAD");
            std::fs::remove_file(&head).unwrap();
            std::os::unix::fs::symlink(format!("refs/heads/{branch}"), &head).unwrap();
            (fixture, head)
        };
        let ((ours, our_head), (theirs, their_head)) = (make("link_ours"), make("link_theirs"));
        let state = |fixture: &Fixture, head: &Path| {
            let head = match std::fs::read_link(head) {
                Ok(target) => format!("link to {}", target.display()),
                Err(_) => std::fs::read_to_string(head).unwrap(),
            };
            // (from a checkout that has an ordinary HEAD)
            (head, run(&fixture.stopped, &["for-each-ref"]))
        };
        let at = location(&ours.stopped);
        // libgit2 finds no repository in a main folder whose HEAD leads nowhere: the list is refused, not wrong
        if branch == "main" && packed {
            assert!(git.worktrees(&at).is_err(), "{what}");
        } else {
            assert_eq!(by_us(&git, &ours.stopped), by_git(&ours.stopped), "{what}");
        }
        let before = state(&ours, &our_head);
        let error = delete_branch(&git, &at, branch, true, &cancel).expect_err("in use").to_string();
        let output = common::command().current_dir(&theirs.stopped).args(["branch", "-D", branch]).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "Git refuses it");
        assert!(error.contains("used by worktree"), "{what}: {error}");
        assert_eq!(state(&ours, &our_head), before, "{what}");
        rename_branch(&git, &at, branch, "renamed", &cancel).unwrap();
        run(&theirs.stopped, &["branch", "-m", branch, "renamed"]);
        assert_eq!(state(&ours, &our_head), state(&theirs, &their_head), "{what}");
    }
}

/// A folder of worktrees that cannot be listed is not "no worktrees".
#[test]
fn a_worktrees_folder_that_cannot_be_read_is_never_none() {
    let fixture = formats::make(Kind::FilesSha1, "unread_worktrees");
    let folder = fixture.repo.join(".git").join("worktrees");
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::write(&folder, "").unwrap();
    let git = common::native([]);
    let at = git.open(&fixture.repo).unwrap();
    let refs = run(&fixture.repo, &["for-each-ref"]);
    let error = sgd_core::native_write::branches::delete_branch(&git, &at, "side", true, &Cancel::new())
        .expect_err("not known")
        .to_string();
    assert!(error.contains("the branches in use are not known"), "{error}");
    assert_eq!(run(&fixture.repo, &["for-each-ref"]), refs);
}

/// A branch whose name is not UTF-8 counts as in use. (Not on Windows and macOS: no file there has such a name.)
#[cfg(target_os = "linux")]
#[test]
fn a_branch_whose_name_is_not_utf8_is_in_use() {
    use std::os::unix::ffi::OsStrExt;
    let fixture = formats::make(Kind::FilesSha1, "odd_branch");
    let name = b"refs/heads/gr\xf6sse";
    let id = run(&fixture.repo, &["rev-parse", "main"]);
    let git_folder = fixture.repo.join(".git");
    std::fs::write(git_folder.join(std::ffi::OsStr::from_bytes(name)), id).unwrap();
    let head = [b"ref: ", name.as_slice(), b"\n"].concat();
    std::fs::write(admin(&fixture, &fixture.side).join("HEAD"), head).unwrap();
    let repo = git2::Repository::open(&fixture.repo).unwrap();
    let used = used_branches(&repo, true, UsesOf::Head).unwrap();
    assert!(used.names().any(|name| name == b"gr\xf6sse"), "{:?}", used.names().collect::<Vec<_>>());
}

// ----------------------------------------------------------------------------------------------- operation in progress

/// What Git says is going on: its own words in `git status`.
fn operation_by_git(checkout: &Path) -> Option<&'static str> {
    let text = run(checkout, &["status"]);
    let says = [
        ("rebase in progress", "Rebase or patch application in progress"),
        ("You are currently cherry-picking", "Cherry-pick in progress"),
        ("Cherry-pick currently in progress", "Cherry-pick in progress"),
        ("You are currently reverting", "Revert in progress"),
        ("Revert currently in progress", "Revert in progress"),
        ("to abort the merge", "Merge in progress"),
    ];
    says.into_iter().find(|(words, _)| text.contains(words)).map(|(_, name)| name)
}

/// Runs a command that stops on a conflict.
fn stops(checkout: &Path, args: &[&str]) {
    let output = common::command().current_dir(checkout).args(args).output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn the_operation_in_progress_is_what_git_says() {
    for kind in KINDS {
        let fixture = formats::make(kind, "operations");
        run(&fixture.repo, &["reset", "--quiet", "--hard"]);
        run(&fixture.repo, &["clean", "--quiet", "-fd"]);
        run(&fixture.stopped, &["cherry-pick", "--abort"]);
        let git = common::native([]);
        // in the main worktree and in a linked one, both at the commit that conflicts with `side~1`
        for checkout in [&fixture.repo, &fixture.stopped] {
            let at = location(checkout);
            let mut seen = Vec::new();
            let mut check = |when: &str| {
                let theirs = operation_by_git(checkout);
                let ours = git.status(&at).unwrap().operation;
                assert_eq!(ours.as_deref(), theirs, "{kind:?}, {when}, {}", checkout.display());
                let pick = git.read_cherry_pick_state(&at).unwrap();
                let id = (theirs == Some("Cherry-pick in progress"))
                    .then(|| run(checkout, &["rev-parse", "CHERRY_PICK_HEAD"]).trim().to_string());
                assert_eq!(pick.as_ref().and_then(|pick| pick.pick_head.clone()), id, "{kind:?}, {when}");
                seen.push(theirs.unwrap_or("nothing"));
                pick.map_or(0, |pick| pick.remaining.len())
            };
            check("at first");
            stops(checkout, &["cherry-pick", "side~1"]);
            check("one pick");
            run(checkout, &["cherry-pick", "--abort"]);
            stops(checkout, &["cherry-pick", "side~1", "side"]);
            assert_eq!(check("two picks"), 1);
            run(checkout, &["cherry-pick", "--abort"]);
            stops(checkout, &["merge", "side"]);
            check("a merge");
            run(checkout, &["merge", "--abort"]);
            stops(checkout, &["rebase", "side"]);
            check("a rebase");
            run(checkout, &["rebase", "--abort"]);
            // the commit that put the line into `main` is undone under a later change of the same line
            fixture.sandbox.write(checkout, "shared.txt", "a\n");
            run(checkout, &["commit", "--quiet", "-am", "a"]);
            fixture.sandbox.write(checkout, "shared.txt", "b\n");
            run(checkout, &["commit", "--quiet", "-am", "b"]);
            stops(checkout, &["revert", "--no-edit", "HEAD~1"]);
            check("a revert");
            run(checkout, &["revert", "--abort"]);
            check("at the end");
            assert_eq!(
                seen,
                [
                    "nothing",
                    "Cherry-pick in progress",
                    "Cherry-pick in progress",
                    "Merge in progress",
                    "Rebase or patch application in progress",
                    "Revert in progress",
                    "nothing"
                ]
            );
        }
    }
}

/// What cannot be read is said, never "nothing is in progress".
#[test]
fn an_operation_that_cannot_be_read_is_never_none() {
    let fixture = formats::make(Kind::ReftableSha1, "damaged_operation");
    let git = common::native([]);
    let at = location(&fixture.stopped);
    damage(&admin(&fixture, &fixture.stopped));
    let error = git.read_cherry_pick_state(&at).expect_err("a pick is in progress").to_string();
    assert!(error.contains("CHERRY_PICK_HEAD cannot be read"), "{error}");
    match git.status(&at) {
        Err(_) => {}
        Ok(status) => assert!(status.operation.is_some(), "{status:?}"),
    }
    // with files: a list of picks no one can read
    let fixture = formats::make(Kind::FilesSha1, "unread_todo");
    let at = git.open(&fixture.repo).unwrap();
    std::fs::create_dir_all(at.git_directory.join("sequencer").join("todo")).unwrap();
    let error = git.stash(&at, None, false, &Cancel::new()).expect_err("not known").to_string();
    assert!(error.contains("sequencer/todo cannot be read"), "{error}");
    assert!(git.read_cherry_pick_state(&at).is_err());
}

// ------------------------------------------------------------------------------------------------- the refresh stamp

/// Every change of a reference moves the fingerprints, however fast the changes follow each other: the list of the
/// tables keeps its size, and here its time is set back to what it was.
#[test]
fn a_reference_that_moves_moves_the_stamp() {
    use sgd_core::RepositoryChanges as Changes;
    let fixture = formats::make(Kind::ReftableSha1, "stamp");
    let git = common::native([]);
    let (main, side) = (location(&fixture.repo), location(&fixture.side));
    let own = |at: &RepositoryLocation| at.git_directory.join("reftable").join("tables.list");
    let steps: [(&str, &Path, &[&str]); 8] = [
        ("a branch", &fixture.repo, &["branch", "fresh"]),
        ("a branch moves", &fixture.repo, &["branch", "--force", "fresh", "side"]),
        ("a branch goes", &fixture.repo, &["branch", "-D", "fresh"]),
        ("a tag", &fixture.repo, &["tag", "fresh-tag"]),
        ("HEAD", &fixture.repo, &["symbolic-ref", "HEAD", "refs/heads/unborn"]),
        ("the stash", &fixture.repo, &["stash", "drop", "--quiet"]),
        ("a linked worktree's HEAD", &fixture.side, &["checkout", "--quiet", "--detach"]),
        ("a linked worktree's own reference", &fixture.side, &["update-ref", "refs/worktree/mine", "HEAD"]),
    ];
    for (what, checkout, args) in steps {
        let before = [&main, &side].map(|at| git.read_repository_stamp(at));
        assert_eq!(before, [&main, &side].map(|at| git.read_repository_stamp(at)), "{what}: nothing changed");
        let stash = git.read_stash_stamp(&main);
        let lists = [own(&main), own(&side)];
        let times = [&main, &side].map(|at| std::fs::metadata(own(at)).unwrap().modified().unwrap());
        run(checkout, args);
        for (list, time) in lists.iter().zip(times) {
            std::fs::File::options().write(true).open(list).unwrap().set_modified(time).unwrap();
        }
        let from_main = git.read_repository_stamp(&main).compare_to(Some(&before[0]));
        let from_side = git.read_repository_stamp(&side).compare_to(Some(&before[1]));
        if checkout == fixture.repo {
            for (seen, moved) in [("main", from_main), ("side", from_side)] {
                assert!(moved.has(Changes::REFERENCES), "{what}, from {seen}: {moved:?}");
                assert!(moved.has(Changes::WORKTREES), "{what}, from {seen}: {moved:?}");
            }
            assert!(from_main.has(Changes::HEAD), "{what}: {from_main:?}");
            assert_ne!(git.read_stash_stamp(&main), stash, "{what}");
        } else {
            // a linked worktree has its HEAD in a store of its own
            assert!(from_main.has(Changes::WORKTREES), "{what}: {from_main:?}");
            assert!(from_side.has(Changes::HEAD) && from_side.has(Changes::REFERENCES), "{what}: {from_side:?}");
        }
    }
}

/// A kept handle has the settings of the branch it was opened on: another branch, another handle.
#[test]
fn an_onbranch_include_follows_a_switch() {
    for kind in KINDS {
        let fixture = formats::make(kind, "onbranch");
        let git = common::native([]);
        for checkout in [&fixture.repo, &fixture.side] {
            let at = location(checkout);
            run(checkout, &["config", "includeIf.onbranch:elsewhere.path", "elsewhere.cfg"]);
            std::fs::write(at.common_directory.join("elsewhere.cfg"), "[user]\n\tname = Elsewhere\n").unwrap();
            let before = run(checkout, &["symbolic-ref", "HEAD"]);
            for branch in [before.trim(), "refs/heads/elsewhere", before.trim()] {
                run(checkout, &["symbolic-ref", "HEAD", branch]);
                let theirs = run(checkout, &["config", "user.name"]);
                let ours = git.configured_author(Some(&at)).unwrap().identity.name;
                assert_eq!(ours, theirs.trim(), "{kind:?}, {branch}, {}", checkout.display());
            }
        }
    }
}

/// The checkout of a submodule with a reftable: its commit and branch, and a stamp that follows each change of them.
#[test]
fn the_head_of_a_submodule_is_what_git_says() {
    for kind in KINDS {
        let fixture = formats::make(kind, "submodule_head");
        let inner = fixture.repo.join("library");
        run(&fixture.repo, &["clone", "--quiet", "--no-hardlinks", ".", "library"]);
        if kind.is_reftable() {
            run(&inner, &["refs", "migrate", "--ref-format=reftable"]);
        }
        run(&fixture.repo, &["add", "--force", "library"]);
        fixture.sandbox.write(&fixture.repo, ".gitmodules", "[submodule \"library\"]\n\tpath = library\n\turl = .\n");
        let git = common::native([]);
        let entry = || git.list_submodules(&location(&fixture.repo)).unwrap().remove(0);
        let check = |what: &str, args: &[&str], branch: Option<&str>, born: bool| {
            let before = entry();
            let list = inner.join(".git").join("reftable").join("tables.list");
            let time = kind.is_reftable().then(|| std::fs::metadata(&list).unwrap().modified().unwrap());
            if !args.is_empty() {
                run(&inner, args);
                if let Some(time) = time {
                    std::fs::File::options().write(true).open(&list).unwrap().set_modified(time).unwrap();
                }
            }
            let after = entry();
            let head = born.then(|| run(&inner, &["rev-parse", "HEAD"]).trim().to_string());
            assert_eq!((after.head, after.branch.as_deref()), (head, branch), "{kind:?}, {what}");
            assert_eq!(before.stamp == after.stamp, args.is_empty(), "{kind:?}, {what}: the stamp");
        };
        check("as cloned", &[], Some("main"), true);
        check("a commit", &["commit", "--quiet", "--allow-empty", "-m", "inside"], Some("main"), true);
        check("the branch moves", &["update-ref", "refs/heads/main", "HEAD~1"], Some("main"), true);
        check("another branch", &["switch", "--quiet", "-c", "größe"], Some("größe"), true);
        check("detached", &["switch", "--quiet", "--detach"], None, true);
        check("unborn", &["symbolic-ref", "HEAD", "refs/heads/unborn"], Some("unborn"), false);
        // damaged tables: not known, which is not the same as a branch without a commit
        if kind.is_reftable() {
            damage(&inner.join(".git"));
            let entry = entry();
            assert_eq!((entry.head, entry.branch), (None, None), "{kind:?}");
        }
    }
}

// ------------------------------------------------------------------------------------------------------ the stash list

/// `git stash list`, with every field the list shows.
fn stashes_by_git(checkout: &Path) -> Vec<(String, String, i64, Vec<String>)> {
    let entry = |line: &str| {
        let [id, subject, time, parents] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let parents = parents.split(' ').map(str::to_string).collect();
        (id.to_string(), subject.to_string(), time.parse().unwrap(), parents)
    };
    run(checkout, &["stash", "list", "--format=%H%x09%gs%x09%ct%x09%P"]).lines().map(entry).collect()
}

#[test]
fn the_stash_list_is_what_git_says() {
    for kind in KINDS {
        let fixture = formats::make(kind, "stashes");
        let git = common::native([]);
        // (a linked worktree has the same list)
        let check = |when: &str, count: usize| {
            for checkout in [&fixture.repo, &fixture.side] {
                let ours = git.stashes(&location(checkout)).unwrap();
                assert!(ours.iter().enumerate().all(|(index, stash)| stash.index == index), "{ours:?}");
                let ours: Vec<_> =
                    ours.into_iter().map(|stash| (stash.id, stash.subject, stash.created, stash.parents)).collect();
                assert_eq!(ours, stashes_by_git(checkout), "{kind:?}, {when}, {}", checkout.display());
                assert_eq!(ours.len(), count, "{kind:?}, {when}");
            }
        };
        check("two", 2);
        fixture.sandbox.write(&fixture.repo, "notes.txt", "größer\n");
        run(&fixture.repo, &["stash", "push", "--quiet", "-m", "größer: a  b"]);
        check("three", 3);
        run(&fixture.repo, &["stash", "drop", "--quiet", "stash@{1}"]);
        check("one in the middle dropped", 2);
        run(&fixture.repo, &["stash", "clear"]);
        check("cleared", 0);
    }
}

/// What cannot be read, or is not followed, is said: never an empty list.
#[test]
fn a_stash_list_that_cannot_be_read_is_never_empty() {
    for kind in [Kind::ReftableSha1, Kind::ReftableSha256] {
        let fixture = formats::make(kind, "unread_stashes");
        let git = common::native([]);
        let at = location(&fixture.repo);
        run(&fixture.repo, &["replace", "side", "side~1"]);
        let error = git.stashes(&at).expect_err("a replaced commit").to_string();
        assert!(error.contains("replaced commits"), "{error}");
        run(&fixture.repo, &["replace", "-d", "side"]);
        assert_eq!(git.stashes(&at).unwrap().len(), 2);
        damage(&at.common_directory);
        let error = git.stashes(&at).expect_err("damaged tables").to_string();
        assert!(error.contains("the stash list cannot be read"), "{error}");
    }
}

// --------------------------------------------------------------------------------------------- while Git writes

/// All that the inventory says, without the ids of the branches (one of them moves).
fn shown(found: &sgd_core::RepositoryInventory) -> (Option<String>, Vec<String>, Vec<Worktree>, Vec<String>) {
    let names = found.branches.iter().map(|branch| branch.name.clone()).collect();
    (found.current.clone(), names, found.worktrees.to_vec(), found.remotes.to_vec())
}

/// One Git moves `refs/heads/moving` from the one id to the other until `stop`, with a transaction (and mostly a merging of
/// tables) for each move. `lists`: how many lists of tables it has written, as far as they were seen.
fn moves_by_git(repo: &Path, folder: &Path, ids: &[String; 2], stop: &AtomicBool, lists: &AtomicUsize) {
    use std::io::Write;
    let mut child = common::command()
        .current_dir(repo)
        .args(["update-ref", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut seen = std::collections::BTreeSet::new();
    let mut turn = 0;
    while !stop.load(Ordering::Relaxed) {
        turn += 1;
        writeln!(input, "start\nupdate refs/heads/moving {}\nprepare\ncommit", ids[turn % 2]).unwrap();
        // (a system can refuse the list for a moment: then the next one is counted)
        seen.extend(std::fs::read(folder.join("tables.list")));
        lists.store(seen.len(), Ordering::Relaxed);
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}

/// Git merges tables after a write and deletes the old ones, also between our reading of the list and our opening of the
/// tables it names. Then the list is read again: no read fails, and none misses a branch.
#[test]
fn reads_are_right_while_git_replaces_the_tables() {
    let fixture = formats::make(Kind::ReftableSha1, "while_writing");
    let at = location(&fixture.repo);
    let id = |name: &str| run(&fixture.repo, &["rev-parse", name]).trim().to_string();
    let (main, ids) = (id("main"), [id("main~1"), id("main~2")]);
    run(&fixture.repo, &["update-ref", "refs/heads/moving", &ids[0]]);
    let expected = shown(&common::native([]).read_inventory(&at, None).unwrap());
    // The reads go on until Git has written this many lists, however slow the computer is.
    const LISTS: usize = 50;
    let (stop, rounds, lists) = (AtomicBool::new(false), AtomicUsize::new(0), AtomicUsize::new(0));
    let begun = std::time::Instant::now();
    let reader = |fresh: bool| {
        let kept = common::native([]);
        for round in 0.. {
            if round >= 150 && lists.load(Ordering::Relaxed) > LISTS {
                break;
            }
            assert!(begun.elapsed().as_secs() < 300, "Git wrote {} lists in 5 minutes", lists.load(Ordering::Relaxed));
            let new = common::native([]);
            let git = if fresh { &new } else { &kept };
            let opened = git.open(&fixture.repo).unwrap_or_else(|error| panic!("open, {round}: {error:#}"));
            assert_eq!(opened, at);
            let found = git.read_inventory(&at, None).unwrap_or_else(|e| panic!("branches, {round}: {e:#}"));
            assert_eq!(shown(&found), expected, "round {round}");
            let status = git.status(&at).unwrap_or_else(|error| panic!("status, {round}: {error:#}"));
            assert_eq!((status.head.as_deref(), status.branch.as_deref()), (Some(main.as_str()), Some("main")));
            let page = git.history_page(&at, "moving", 0, 2).unwrap_or_else(|e| panic!("history, {round}: {e:#}"));
            assert!(ids.contains(&page.items[0].id), "round {round}");
            assert_eq!(git.stashes(&at).unwrap_or_else(|e| panic!("stashes, {round}: {e:#}")).len(), 2);
            rounds.fetch_add(1, Ordering::Relaxed);
        }
    };
    let folder = at.git_directory.join("reftable");
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| moves_by_git(&fixture.repo, &folder, &ids, &stop, &lists));
        let reader = &reader;
        let readers = [true, false].map(|fresh| scope.spawn(move || reader(fresh)));
        let results = readers.map(|reader| reader.join());
        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        for result in results {
            result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        }
    });
    println!("{} rounds, at least {} lists of tables", rounds.load(Ordering::Relaxed), lists.load(Ordering::Relaxed));
}

/// A store with one table, for a test that plays the writer.
#[cfg(unix)]
struct OneTable {
    fixture: Fixture,
    at: RepositoryLocation,
    folder: PathBuf,
    /// The name of the table without its last part, which is another one for each table.
    name: String,
    bytes: Vec<u8>,
}

#[cfg(unix)]
impl OneTable {
    fn new(name: &str) -> OneTable {
        let fixture = formats::make(Kind::ReftableSha1, name);
        run(&fixture.repo, &["pack-refs", "--all"]);
        let at = location(&fixture.repo);
        let folder = at.common_directory.join("reftable");
        let list = std::fs::read_to_string(folder.join("tables.list")).unwrap();
        let table = list.strip_suffix('\n').filter(|name| !name.contains('\n')).expect("one table");
        let (name, bytes) = (table.rsplit_once('-').unwrap().0.to_string(), std::fs::read(folder.join(table)).unwrap());
        OneTable { fixture, at, folder, name, bytes }
    }

    /// Puts a new list in the place of the old one.
    fn list(&self, by: usize, names: &[String]) {
        let new = self.folder.join(format!("tables.list.{by}"));
        std::fs::write(&new, names.iter().map(|name| format!("{name}\n")).collect::<String>()).unwrap();
        std::fs::rename(new, self.folder.join("tables.list")).unwrap();
    }

    fn name_of(&self, turn: usize) -> String {
        format!("{}-{turn:08x}.ref", self.name)
    }

    /// One more table with the same references.
    fn table(&self, turn: usize) {
        std::fs::write(self.folder.join(self.name_of(turn)), &self.bytes).unwrap();
    }

    fn read(&self) -> Result<Option<git2::RefValue>, git2::Error> {
        git2::reftable_read(&self.at.common_directory, git2::ObjectFormat::Sha1, b"refs/heads/side")
    }
}

/// Reads the store and with the engine while `writes` puts one list after the other there, by its turn from 1 on. No read
/// may fail or say anything else. `is_late` tells whether somebody who reads just now meets what the row is about.
#[cfg(unix)]
fn reads_go_on(store: &OneTable, writes: impl Fn(usize) + Sync, is_late: impl Fn() -> bool + Sync) {
    let stop = AtomicBool::new(false);
    let git = common::native([]);
    let expected = shown(&git.read_inventory(&store.at, None).unwrap());
    let begun = std::time::Instant::now();
    let late = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for turn in 1.. {
                writes(turn);
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
        });
        let late = scope.spawn(|| {
            let mut late = 0;
            while late < 50 && begun.elapsed().as_secs() < 60 {
                late += usize::from(is_late());
            }
            late
        });
        let reads = scope.spawn(|| -> Result<(), String> {
            let kept = git2::Repository::open(&store.at.common_directory).unwrap();
            for round in 0..2_000 {
                store.read().map_err(|error| format!("the store, round {round}: {error}"))?;
                kept.find_reference("refs/heads/side").map_err(|error| format!("kept, round {round}: {error}"))?;
            }
            for round in 0..100 {
                let failed = |what: &str, error: anyhow::Error| format!("{what}, round {round}: {error:#}");
                let found = git.read_inventory(&store.at, None).map_err(|error| failed("branches", error))?;
                assert_eq!(shown(&found), expected, "round {round}");
                git.status(&store.at).map_err(|error| failed("status", error))?;
                git.history_page(&store.at, "side", 0, 2).map_err(|error| failed("history", error))?;
                let stashes = git.stashes(&store.at).map_err(|error| failed("stashes", error))?;
                assert_eq!(stashes.len(), 2, "round {round}");
            }
            Ok(())
        });
        let (late, reads) = (late.join(), reads.join());
        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        reads.unwrap().unwrap();
        late.unwrap()
    });
    assert_eq!(late, 50, "too seldom late to show anything");
}

/// On Windows a table that Git has deleted can be refused as long as somebody has it open, and is not simply gone. The
/// list no longer names it then, as Git deletes the old tables after it has replaced the list. So the list counts, not
/// the refusal.
#[cfg(unix)]
#[test]
fn an_old_table_that_is_refused_is_let_go() {
    use std::os::unix::fs::PermissionsExt;
    let store = OneTable::new("refused");
    let shut = |table: &Path| std::fs::set_permissions(table, std::fs::Permissions::from_mode(0o000)).unwrap();
    let probe = store.folder.join("shut");
    std::fs::write(&probe, "").unwrap();
    shut(&probe);
    if std::fs::File::open(&probe).is_ok() {
        return; // (as root, who is refused nothing)
    }
    let writes = |turn: usize| {
        store.table(turn);
        store.list(0, &[store.name_of(turn)]);
        if turn > 1 {
            shut(&store.folder.join(store.name_of(turn - 1)));
        }
        if turn > 2 {
            std::fs::remove_file(store.folder.join(store.name_of(turn - 2))).unwrap();
        }
    };
    let is_late = || {
        let list = std::fs::read_to_string(store.folder.join("tables.list")).unwrap();
        let there = std::fs::File::open(store.folder.join(list.trim_end()));
        there.is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
    };
    reads_go_on(&store, writes, is_late);
}

/// On Windows the list itself is missing for a moment while Git puts the new one in its place. Tables without a list are
/// then no lost store, and no damaged one either for somebody who has read them before.
#[cfg(unix)]
#[test]
fn a_list_that_is_away_for_a_moment_is_waited_for() {
    let store = OneTable::new("away");
    let list = store.folder.join("tables.list");
    let writes = |turn: usize| {
        store.table(turn);
        std::fs::rename(&list, store.folder.join("tables.list.old")).unwrap();
        std::thread::sleep(std::time::Duration::from_micros([0, 200, 1_000, 3_000][turn % 4]));
        store.list(0, &[store.name_of(turn)]);
        std::thread::sleep(std::time::Duration::from_millis(1));
        if turn > 1 {
            std::fs::remove_file(store.folder.join(store.name_of(turn - 1))).unwrap();
        }
    };
    reads_go_on(&store, writes, || !list.exists());
}

/// A list that is another one at each look, and always with a table that cannot be read: after three seconds the read says that
/// somebody is writing. It never answers without having read a table.
///
/// No race decides whether a look meets another list, however slow the writer is. The last table of each list is a named pipe:
/// opening it waits for somebody who writes there, and the writer comes only when the next list is in place. (A pipe has no
/// length, and a table that cannot be read counts as one that is gone.)
#[cfg(unix)]
#[test]
fn a_list_that_changes_at_every_look_is_said() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::FileTypeExt;
    use std::time::{Duration, Instant};
    let store = OneTable::new("changing");
    let there = std::fs::read_to_string(store.folder.join("tables.list")).unwrap().trim_end().to_string();
    let git = common::native([]);
    assert!(git.read_inventory(&store.at, None).is_ok());
    let put = |turn: usize| -> PathBuf {
        let pipe = store.folder.join(store.name_of(turn));
        let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: a path that ends with a NUL.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0, "{}", std::io::Error::last_os_error());
        store.list(0, &[there.clone(), store.name_of(turn)]);
        pipe
    };
    let mut last = put(1); // (before the first read)
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (folder, stop, put) = (&store.folder, &stop, &put);
        scope.spawn(move || {
            // (for reading too: this way the opening never waits)
            let let_go = |pipe: &Path| std::fs::File::options().read(true).write(true).open(pipe);
            let begun = Instant::now();
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Whoever opens the pipe of an old list goes on at once: it stays open for a second, and then it is gone.
                let mut old = std::collections::VecDeque::new();
                // (a read that would go on for ever meets the same list twice in the end, and says something else)
                for turn in (2..).take_while(|_| !stop.load(Ordering::Relaxed) && begun.elapsed().as_secs() < 60) {
                    let pipe = std::mem::replace(&mut last, put(turn));
                    old.push_back((let_go(&pipe).unwrap(), pipe));
                    if old.len() > 20 {
                        let (open, pipe) = old.pop_front().unwrap();
                        std::fs::remove_file(pipe).unwrap();
                        drop(open);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }));
            // Whatever ended it: from here on no read waits at a pipe.
            let is_pipe = |entry: &std::fs::DirEntry| entry.file_type().is_ok_and(|kind| kind.is_fifo());
            let there = std::fs::read_dir(folder).into_iter().flatten().flatten();
            let _open: Vec<_> = there.filter(is_pipe).filter_map(|entry| let_go(&entry.path()).ok()).collect();
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            ended.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        });
        let is_said = |what: &str, read: &dyn Fn() -> Result<String, String>| {
            let begun = Instant::now();
            let error = read().map(|found| panic!("{what}: an answer without tables, {found}")).unwrap_err();
            let after = begun.elapsed();
            assert!(error.contains("another program is changing them; try again in a moment"), "{what}: {error}");
            // (three seconds by a clock of whole milliseconds)
            assert!(after >= Duration::from_millis(2_990), "{what}: after {after:?}");
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            is_said("the store", &|| match store.read() {
                Ok(found) => Ok(format!("is there: {}", found.is_some())),
                Err(error) => Err(error.to_string()),
            });
            is_said("the engine", &|| match git.read_inventory(&store.at, None) {
                Ok(found) => Ok(format!("{} branches", found.branches.len())),
                Err(error) => Err(format!("{error:#}")),
            });
        }));
        stop.store(true, Ordering::Relaxed);
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    });
    drop(store.fixture);
}

/// What the reads say of a store that cannot be read, and how long each of them took.
#[cfg(unix)]
fn answers_of_every_read(store: &OneTable, commits: &[String; 2]) -> Vec<(&'static str, String, std::time::Duration)> {
    let (git, at, none) = (common::native([]), &store.at, Cancel::new());
    let side = RepositoryLocation {
        git_directory: admin(&store.fixture, &store.fixture.side),
        worktree_path: Some(store.fixture.side.clone()),
        ..at.clone()
    };
    let all = sgd_core::BranchParts { details: true, tips: true };
    let [one, two] = commits;
    type Read<'a> = Box<dyn Fn() -> anyhow::Result<()> + 'a>;
    let reads: Vec<(&'static str, Read)> = vec![
        ("branches", Box::new(|| git.read_inventory(at, None).map(drop))),
        ("worktrees", Box::new(|| git.worktrees(at).map(drop))),
        ("branches with all parts", Box::new(|| git.read_branches(at, all, &none).map(drop))),
        ("details", Box::new(|| git.read_branch_details(at, &none).map(drop))),
        ("tips", Box::new(|| git.list_branch_tips(at).map(drop))),
        ("HEAD", Box::new(|| git.resolve_tip(at).map(drop))),
        ("status", Box::new(|| git.status(at).map(drop))),
        ("status of a linked worktree", Box::new(|| git.status(&side).map(drop))),
        ("history of a branch", Box::new(|| git.history_page(at, "side", 0, 2).map(drop))),
        ("history of HEAD", Box::new(|| git.history_page(at, "HEAD", 0, 2).map(drop))),
        ("history of a commit", Box::new(|| git.history_page(at, one, 0, 2).map(drop))),
        ("search", Box::new(|| git.history_search_page(at, one, "words", 0, 2).map(drop))),
        ("files of a commit", Box::new(|| git.commit_files(at, one, None).map(drop))),
        ("two commits compared", Box::new(|| git.compare_commits(at, one, two, &none).map(drop))),
        ("stashes", Box::new(|| git.stashes(at).map(drop))),
    ];
    let asked = |(what, read): (&'static str, Read)| {
        let begun = std::time::Instant::now();
        let said = read().map_or_else(|error| format!("{error:#}"), |()| "an answer".to_string());
        (what, said, begun.elapsed())
    };
    reads.into_iter().map(asked).collect()
}

/// A table that is named and cannot be opened: every read says so. None shows a worktree as locked, or a stash list as
/// empty.
#[cfg(unix)]
#[test]
fn a_table_that_cannot_be_opened_is_the_answer_of_every_read() {
    use std::os::unix::fs::PermissionsExt;
    let store = OneTable::new("shut");
    let commits = ["main~1", "main~2"].map(|name| run(&store.fixture.repo, &["rev-parse", name]).trim().to_string());
    let list = std::fs::read_to_string(store.folder.join("tables.list")).unwrap();
    let table = store.folder.join(list.trim_end());
    std::fs::set_permissions(&table, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&table).is_ok() {
        return; // (as root)
    }
    let answers = answers_of_every_read(&store, &commits);
    let wrong: Vec<_> = answers.iter().filter(|(_, said, _)| !said.contains("loading the reference tables")).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A list that stays away is waited for only half a second, and then every read says it. So does a repository that was open
/// before; that one said that a table is damaged.
#[cfg(unix)]
#[test]
fn a_list_that_is_gone_is_the_answer_of_every_read() {
    let store = OneTable::new("gone");
    let commits = ["main~1", "main~2"].map(|name| run(&store.fixture.repo, &["rev-parse", name]).trim().to_string());
    let kept = git2::Repository::open(&store.at.common_directory).unwrap();
    assert!(kept.find_reference("refs/heads/side").is_ok());
    std::fs::remove_file(store.folder.join("tables.list")).unwrap();
    let mut answers = answers_of_every_read(&store, &commits);
    let begun = std::time::Instant::now();
    let said = kept.find_reference("refs/heads/side").err().map_or("an answer".to_string(), |error| error.to_string());
    answers.push(("a repository that was open", said, begun.elapsed()));
    for (what, _, took) in &answers {
        println!("{what}: {} ms", took.as_millis());
    }
    let is_said = |said: &str| said.contains("reftable/' has tables, but no list of them");
    let wrong: Vec<_> = answers.iter().filter(|(_, said, _)| !is_said(said)).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Not a test, a measurement for a system where a file can be refused for a moment (`TABLE_SECONDS`): what is answered
/// for the list and for the tables that it names while Git replaces them, for how long, and what the reads of the store
/// say then.
#[test]
#[ignore = "a measurement"]
fn what_is_answered_while_git_replaces_the_tables() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    let seconds = std::env::var("TABLE_SECONDS").ok().and_then(|text| text.parse().ok()).unwrap_or(5);
    let fixture = formats::make(Kind::ReftableSha1, "answers");
    let at = location(&fixture.repo);
    let id = |name: &str| run(&fixture.repo, &["rev-parse", name]).trim().to_string();
    let ids = [id("main~1"), id("main~2")];
    run(&fixture.repo, &["update-ref", "refs/heads/moving", &ids[0]]);
    let folder = at.common_directory.join("reftable");
    let (stop, lists) = (AtomicBool::new(false), AtomicUsize::new(0));
    // what was answered: how often, the longest time until something else was, and what that was
    let answers: Mutex<BTreeMap<String, (usize, Duration, String)>> = Mutex::default();
    let note = |what: String, long: Duration, then: String| {
        let mut answers = answers.lock().unwrap();
        let entry = answers.entry(what).or_default();
        entry.0 += 1;
        if long >= entry.1 {
            (entry.1, entry.2) = (long, then);
        }
    };
    let words = |error: &std::io::Error| format!("{:?} ({:?})", error.raw_os_error(), error.kind());
    // asks until the answer is another one
    let until_other = |path: &Path, code: Option<i32>| {
        let begun = Instant::now();
        loop {
            let now = std::fs::File::open(path);
            let is_same = now.as_ref().is_err_and(|error| error.raw_os_error() == code);
            let is_gone = now.as_ref().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
            if !is_same || is_gone || begun.elapsed() > Duration::from_secs(2) {
                return (begun.elapsed(), now.map_or_else(|error| words(&error), |_| "opened".to_string()));
            }
        }
    };
    let going = || !stop.load(Ordering::Relaxed);
    let count = |rounds: usize, what: &str| println!("EVIDENCE|{rounds} rounds|{what}");
    let system = || {
        let (list, mut rounds) = (folder.join("tables.list"), 0);
        while going() {
            rounds += 1;
            let text = match std::fs::read_to_string(&list) {
                Ok(text) => text,
                Err(error) => {
                    let (long, then) = until_other(&list, error.raw_os_error());
                    note(format!("tables.list: {}", words(&error)), long, then);
                    continue;
                }
            };
            if text.is_empty() || !text.ends_with('\n') {
                note(
                    format!("tables.list: {} bytes, without its last line end", text.len()),
                    Duration::ZERO,
                    String::new(),
                );
            }
            for name in text.lines() {
                let table = folder.join(name);
                let Err(error) = std::fs::File::open(&table) else { continue };
                let is_named = std::fs::read_to_string(&list).map(|text| text.lines().any(|line| line == name));
                let (long, then) = until_other(&table, error.raw_os_error());
                let named = is_named.map_or_else(|error| words(&error), |named| named.to_string());
                note(format!("a table: {}, still named: {named}", words(&error)), long, then);
                break;
            }
        }
        count(rounds, "the system");
    };
    // for how long the list is away each time, and whether its lock file is there then
    let away = || {
        let (list, lock) = (folder.join("tables.list"), folder.join("tables.list.lock"));
        let is_away = || std::fs::File::open(&list).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let (mut times, mut locked) = (Vec::new(), 0);
        while going() {
            if !is_away() {
                continue;
            }
            let begun = Instant::now();
            locked += usize::from(lock.exists());
            while is_away() && begun.elapsed() < Duration::from_secs(30) {}
            times.push(begun.elapsed().as_secs_f64() * 1e3);
        }
        times.sort_by(f64::total_cmp);
        let at = |part: f64| times.get((times.len() as f64 * part) as usize).or(times.last()).copied().unwrap_or(0.0);
        let [half, most, nearly_all, longest] = [0.5, 0.99, 0.999, 1.0].map(at);
        println!(
            "EVIDENCE|the list was away {} times, {locked} of them beside its lock|ms: half of them up to {half:.2}, 99 % \
             {most:.2}, 99.9 % {nearly_all:.2}, longest {longest:.2}, more than 20 ms {} times",
            times.len(),
            times.iter().filter(|time| **time > 20.0).count(),
        );
    };
    // Git's own reads of the same store
    let by_git = || {
        let (mut rounds, mut failed) = (0, 0);
        while going() {
            rounds += 1;
            let output = common::command().current_dir(&fixture.repo).args(["for-each-ref"]).output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            if !output.status.success() || !text.contains("refs/heads/moving") {
                failed += 1;
                if failed <= 5 {
                    let (status, error) = (output.status, String::from_utf8_lossy(&output.stderr).into_owned());
                    println!(
                        "EVIDENCE|git for-each-ref, round {rounds}: {status}, {} lines, {error:?}",
                        text.lines().count()
                    );
                }
            }
        }
        println!("EVIDENCE|{rounds} rounds|git for-each-ref, {failed} of them failed or without the branch");
    };
    // what lies in the folder just after a read failed: each file, its bytes, and whether the list names it
    let told = AtomicUsize::new(0);
    let tell_the_folder = |what: &str| {
        if told.fetch_add(1, Ordering::Relaxed) >= 20 {
            return;
        }
        let list = std::fs::read_to_string(folder.join("tables.list")).map_err(|error| words(&error));
        let files = std::fs::read_dir(&folder).map(|entries| {
            let shown = |entry: std::io::Result<std::fs::DirEntry>| {
                let Ok(entry) = entry else { return "?".to_string() };
                let name = entry.file_name().into_string().unwrap();
                let bytes = entry.metadata().map_or_else(|error| words(&error), |meta| meta.len().to_string());
                let is_named = list.as_ref().is_ok_and(|list| list.lines().any(|line| line == name));
                format!("{name}: {bytes} bytes{}", if is_named { ", named" } else { "" })
            };
            entries.map(shown).collect::<Vec<_>>()
        });
        println!("EVIDENCE|just after \"{what}\"|the list: {list:?}|the folder: {files:?}");
    };
    let store = |kept: bool| {
        let (mut repo, mut rounds) = (git2::Repository::open(&at.common_directory).unwrap(), 0);
        while going() {
            rounds += 1;
            if !kept {
                repo = git2::Repository::open(&at.common_directory).unwrap();
            }
            let begun = Instant::now();
            let found = repo.find_reference("refs/heads/moving").map(|found| found.target().unwrap().to_string());
            let what = match found {
                Ok(found) if ids.contains(&found) => continue,
                Ok(found) => format!("another id, {found}"),
                Err(error) => format!("{:?}, {}", error.code(), error.message()),
            };
            let took = begun.elapsed();
            tell_the_folder(&what);
            note(format!("a read of the store (kept: {kept}): {what}"), took, String::new());
        }
        count(rounds, if kept { "the store, a kept repository" } else { "the store, a new repository each time" });
    };
    std::thread::scope(|scope| {
        scope.spawn(|| moves_by_git(&fixture.repo, &folder, &ids, &stop, &lists));
        let (system, store) = (&system, &store);
        scope.spawn(system);
        scope.spawn(away);
        scope.spawn(by_git);
        scope.spawn(move || store(true));
        scope.spawn(move || store(false));
        std::thread::sleep(Duration::from_secs(seconds));
        stop.store(true, Ordering::Relaxed);
    });
    #[cfg(windows)]
    {
        #[link(name = "ws2_32")]
        unsafe extern "system" {
            fn WSAPoll(sockets: *mut std::ffi::c_void, count: u32, timeout: i32) -> i32;
        }
        let begun = Instant::now();
        // SAFETY: no socket is passed, and their number is 0
        let answer = unsafe { WSAPoll(std::ptr::null_mut(), 0, 50) };
        println!("EVIDENCE|WSAPoll without a socket, 50 ms wanted: {answer} after {:?}", begun.elapsed());
    }
    println!("EVIDENCE|{seconds} s, {} lists of tables by Git", lists.load(Ordering::Relaxed));
    for (what, (times, long, then)) in answers.into_inner().unwrap() {
        println!("EVIDENCE|{what}|{times} times|at most {:.1} ms, then: {then}", long.as_secs_f64() * 1e3);
    }
}

/// An engine that stays open after a read holds nothing that keeps Git from deleting the tables it has merged.
#[test]
fn git_leaves_no_old_table_beside_an_open_engine() {
    for kind in [Kind::ReftableSha1, Kind::ReftableSha256] {
        let fixture = formats::make(kind, "open_engine");
        let (git, at) = (common::native([]), location(&fixture.repo));
        let folder = at.common_directory.join("reftable");
        let read = || {
            git.read_inventory(&at, None).unwrap();
            git.status(&at).unwrap();
            assert!(!git.history_page(&at, "main", 0, 5).unwrap().items.is_empty());
            assert_eq!(git.stashes(&at).unwrap().len(), 2);
        };
        let by_git = |args: &[&str]| {
            let answer = formats::git_output(&fixture.repo, 99, None, args);
            assert!(answer.status.success(), "{kind:?} {args:?}: {answer:?}");
            assert_eq!(String::from_utf8_lossy(&answer.stderr), "", "{kind:?} {args:?}");
        };
        let compare = |after: &str| {
            let list = std::fs::read_to_string(folder.join("tables.list")).unwrap();
            let mut named: Vec<String> = list.lines().map(str::to_string).collect();
            let mut there: Vec<String> = std::fs::read_dir(&folder)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name != "tables.list")
                .collect();
            named.sort();
            there.sort();
            assert_eq!(there, named, "{kind:?}, after {after}: the files and the list");
            named
        };
        let mut lists = std::collections::BTreeSet::new();
        for round in 0..12 {
            read();
            by_git(&["update-ref", &format!("refs/heads/round-{round}"), "main"]);
            lists.insert(compare("update-ref"));
        }
        assert!(lists.len() > 10, "Git replaced no tables: {lists:?}");
        for args in [&["pack-refs", "--all"][..], &["gc", "--quiet"]] {
            read();
            by_git(&["update-ref", "refs/heads/moving", "main"]);
            read();
            by_git(args);
            compare(args[0]);
        }
        read();
    }
}
