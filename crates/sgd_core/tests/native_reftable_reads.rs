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

// ----------------------------------------------------------------------------------------------- locks left behind

#[test]
fn a_lock_left_in_a_store_is_reported() {
    let fixture = formats::make(Kind::ReftableSha1, "locks");
    let at = location(&fixture.side);
    let since = std::time::SystemTime::now();
    assert!(sgd_core::operations::lock_residue(&at, since).is_empty());
    let mut locks = Vec::new();
    for store in [at.common_directory.join("reftable"), at.git_directory.join("reftable")] {
        for name in ["tables.list.lock", "0x000000000001-0x000000000002-0a0b0c0d.ref.lock"] {
            std::fs::write(store.join(name), "").unwrap();
            locks.push(store.join(name));
        }
    }
    let mut found = sgd_core::operations::lock_residue(&at, since);
    found.sort();
    locks.sort();
    assert_eq!(found, locks);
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

/// Git merges tables after a write and deletes the old ones, also between our reading of the list and our opening of the
/// tables it names. Then the list is read again: no read fails, and none misses a branch.
#[test]
fn reads_are_right_while_git_replaces_the_tables() {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let fixture = formats::make(Kind::ReftableSha1, "while_writing");
    let at = location(&fixture.repo);
    let id = |name: &str| run(&fixture.repo, &["rev-parse", name]).trim().to_string();
    let (main, ids) = (id("main"), [id("main~1"), id("main~2")]);
    run(&fixture.repo, &["update-ref", "refs/heads/moving", &ids[0]]);
    let names = |found: &sgd_core::RepositoryInventory| -> Vec<String> {
        found.branches.iter().map(|branch| branch.name.clone()).collect()
    };
    let expected = names(&common::native([]).read_inventory(&at, None).unwrap());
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
            assert_eq!(names(&found), expected, "round {round}");
            let status = git.status(&at).unwrap_or_else(|error| panic!("status, {round}: {error:#}"));
            assert_eq!((status.head.as_deref(), status.branch.as_deref()), (Some(main.as_str()), Some("main")));
            let page = git.history_page(&at, "moving", 0, 2).unwrap_or_else(|e| panic!("history, {round}: {e:#}"));
            assert!(ids.contains(&page.items[0].id), "round {round}");
            assert_eq!(git.stashes(&at).unwrap_or_else(|e| panic!("stashes, {round}: {e:#}")).len(), 2);
            rounds.fetch_add(1, Ordering::Relaxed);
        }
    };
    std::thread::scope(|scope| {
        // one Git, a transaction (and mostly a merging of tables) for each move
        let writer = scope.spawn(|| {
            let mut child = common::command()
                .current_dir(&fixture.repo)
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
                seen.insert(std::fs::read(at.git_directory.join("reftable").join("tables.list")).unwrap());
                lists.store(seen.len(), Ordering::Relaxed);
            }
            drop(input);
            assert!(child.wait().unwrap().success());
        });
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
