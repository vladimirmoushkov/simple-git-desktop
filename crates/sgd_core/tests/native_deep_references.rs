//! A branch in very many folders: libgit2's walk over the files of references ended at the hundredth folder, and the list
//! was short without a word, so that `main` beside it was missing, too. The list is whole now, or an error that names the
//! folder that cannot be opened. (Git leaves out what is in such a folder and says nothing.) Not on Windows, where Git takes
//! no path that is long enough for the last one.
#![cfg(unix)]

mod common;

use common::{Sandbox, run};
use sgd_core::kept_commits::count_kept_commits;
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

/// How many folders are around the branch: below, at and above the old limit, and as many as fit (macOS takes shorter
/// paths).
const DEPTHS: [usize; 5] = [98, 99, 100, 101, if cfg!(target_os = "macos") { 380 } else { 1_859 }];

struct Fixture {
    bench: Sandbox,
    work: PathBuf,
    /// The deep branch, which is at a commit of its own.
    name: String,
    what: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // (the standard library's way opens all the folders at once)
        let (mut folders, mut at) = (vec![self.bench.root.clone()], 0);
        while let Some(folder) = folders.get(at).cloned() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                    _ => drop(std::fs::remove_file(entry.path())),
                }
            }
            at += 1;
        }
        folders.iter().skip(1).rev().for_each(|folder| drop(std::fs::remove_dir(folder)));
    }
}

/// `main` and `other`, on the remote as well; and below `folder` the reference in `depth` folders, at a commit that only it
/// has.
fn fixture(folder: &str, depth: usize, packed: bool) -> Fixture {
    let bench = Sandbox::new("deep_references");
    let work = bench.init("work");
    bench.write(&work, "a", "one");
    bench.commit(&work, "one");
    run(&work, &["branch", "other"]);
    let remote = bench.path(&["remote.git"]);
    run(&work, &["clone", "--quiet", "--bare", ".", remote.to_str().unwrap()]);
    run(&work, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&work, &["fetch", "--quiet", "origin"]);
    let id = run(&work, &["commit-tree", "-p", "HEAD", "-m", "only here", "HEAD^{tree}"]);
    let name = format!("{folder}/{}x", "d/".repeat(depth));
    let file = work.join(".git").join(&name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &id).unwrap();
    if packed {
        run(&work, &["pack-refs", "--all"]);
        assert!(!file.exists(), "Git packed it");
    }
    let what = format!("{depth} folders, {}", if packed { "packed" } else { "a file" });
    Fixture { bench, work, name, what }
}

/// Every depth, as a file and packed.
fn each(folder: &str, mut row: impl FnMut(&Fixture)) {
    for depth in DEPTHS {
        for packed in [false, true] {
            row(&fixture(folder, depth, packed));
        }
    }
}

fn engine(work: &Path) -> (Git, RepositoryLocation) {
    let engine = common::native(Vec::new());
    let place = engine.open(work).unwrap();
    (engine, place)
}

fn names(work: &Path) -> Vec<String> {
    run(work, &["for-each-ref", "--format=%(refname)"]).lines().map(str::to_string).collect()
}

/// (Not the long name in a message.)
fn short(text: &str) -> String {
    text.replace(&"d/".repeat(90), "")
}

/// The number that a removal shows to the person: the commit that only the deep branch has counts.
#[test]
fn a_commit_that_only_the_deep_branch_has_is_counted_before_a_removal() {
    each("refs/heads", |f| {
        let kept = count_kept_commits(&f.work.join(".git"), 100, &Cancel::new()).unwrap();
        let git = run(&f.work, &["rev-list", "--count", "--branches", "--not", "--remotes"]);
        println!("EVIDENCE|{}|{} commits, Git {}", f.what, kept.commits.number, git.trim());
        assert_eq!(kept.commits.number.to_string(), git.trim(), "{}", f.what);
        // (one that no reference can have is an error, however long it is: nobody knows what it stands for)
        if f.work.join(".git").join(&f.name).exists() {
            std::fs::write(
                f.work.join(".git").join(&f.name).with_file_name("a..b"),
                run(&f.work, &["rev-parse", "HEAD"]),
            )
            .unwrap();
            let error = count_kept_commits(&f.work.join(".git"), 100, &Cancel::new()).unwrap_err();
            assert!(format!("{error:#}").contains("a..b"), "{}: {}", f.what, short(&format!("{error:#}")));
        }
    });
}

/// libgit2's own list, and the list of branches.
#[test]
fn every_reference_is_listed_as_git_lists_it() {
    each("refs/heads", |f| {
        let repo = git2::Repository::open(&f.work).unwrap();
        let list = |all: git2::References<'_>| {
            let mut all: Vec<String> = all.map(|one| one.unwrap().name().unwrap().to_string()).collect();
            all.sort();
            all
        };
        let git = names(&f.work);
        let ours = list(repo.references().unwrap());
        println!("EVIDENCE|{}|{} of {}", f.what, ours.len(), git.len());
        assert!(ours == git, "{}: {:?}", f.what, ours.iter().map(|name| short(name)).collect::<Vec<_>>());
        let below = list(repo.references_glob("refs/heads/*").unwrap());
        assert!(below == git.iter().filter(|name| name.starts_with("refs/heads/")).cloned().collect::<Vec<_>>());
        let (engine, place) = engine(&f.work);
        let mut branches: Vec<String> = engine.branches(&place).unwrap().into_iter().map(|one| one.name).collect();
        branches.sort();
        let git: Vec<&str> = git.iter().filter_map(|name| name.strip_prefix("refs/heads/")).collect();
        assert!(branches == git && git.contains(&"main") && git.len() == 3, "{}", f.what);
    });
}

/// The work with the other branches goes on.
#[test]
fn a_repository_with_a_deep_branch_can_be_worked_in() {
    each("refs/heads", |f| {
        let (engine, place) = engine(&f.work);
        let step = |step: &str, result: anyhow::Result<()>| {
            result.unwrap_or_else(|error| panic!("{}, {step}: {}", f.what, short(&format!("{error:#}"))));
        };
        f.bench.write(&f.work, "a", "two");
        let status = engine.status(&place).unwrap();
        assert_eq!(status.changes.len(), 1, "{}", f.what);
        step("stage", engine.stage(&place, &status.changes));
        step("commit", engine.commit(&place, "two", None, None, &Cancel::new()));
        assert_eq!(run(&f.work, &["show", "-s", "--format=%s"]).trim(), "two", "{}", f.what);
        step("push", engine.push(&place, "main", Some("origin"), None));
        assert_eq!(run(&f.work, &["rev-parse", "origin/main"]), run(&f.work, &["rev-parse", "main"]));
        step("switch", engine.switch(&place, "other", None, &Cancel::new()));
        step("create", engine.create_branch(&place, "made"));
        step("switch back", engine.switch(&place, "main", None, &Cancel::new()));
        step("delete", engine.delete_branch(&place, "other"));
        assert!(names(&f.work).contains(&f.name), "{}", f.what);
        assert!(!names(&f.work).contains(&"refs/heads/other".to_string()), "{}", f.what);
        run(&f.work, &["fsck"]);
    });
}

/// What needs that very branch is done as Git does it, or refused with its name (libgit2 opens no name of 1,024 bytes).
#[test]
fn a_deep_branch_is_deleted_or_named() {
    each("refs/heads", |f| {
        let before = names(&f.work);
        let (engine, place) = engine(&f.work);
        let branch = &f.name["refs/heads/".len()..];
        // (it is not merged: a merge first, so that Git deletes it as well)
        run(&f.work, &["reset", "--quiet", "--hard", &f.name]);
        let result = engine.delete_branch(&place, branch).map_err(|error| format!("{error:#}"));
        println!("EVIDENCE|{}|{:?}", f.what, result.as_ref().map_err(|text| short(text)));
        let after = names(&f.work);
        match result {
            Ok(()) => assert!(!after.contains(&f.name), "{}", f.what),
            Err(text) => {
                assert!(f.name.len() >= 1_024 && text.contains(branch), "{}: {}", f.what, short(&text));
                assert!(before == after, "{}", f.what);
            }
        }
    });
}

/// A branch of the remote that is gone there: with `fetch.prune` its deep tracking branch goes, and no other.
#[test]
fn a_fetch_that_prunes_takes_the_deep_branch_as_git_does() {
    each("refs/remotes/origin", |f| {
        run(&f.work, &["config", "fetch.prune", "true"]);
        let before = names(&f.work);
        let (engine, place) = engine(&f.work);
        let result = engine.fetch(&place, &Cancel::new(), None).map_err(|error| format!("{error:#}"));
        println!("EVIDENCE|{}|{:?}", f.what, result.as_ref().map_err(|text| short(text)));
        let after = names(&f.work);
        match result {
            Ok(()) => {
                let git: Vec<String> = before.iter().filter(|name| **name != f.name).cloned().collect();
                assert!(after == git, "{}: {:?}", f.what, after.iter().map(|name| short(name)).collect::<Vec<_>>());
            }
            Err(text) => {
                assert!(f.name.len() >= 1_024 && text.contains(&f.name), "{}: {}", f.what, short(&text));
                assert!(before == after, "{}", f.what);
            }
        }
    });
}

/// What the engine writes into the app's log.
struct Log;

static WRITTEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        WRITTEN.lock().unwrap().push(record.args().to_string());
    }
    fn flush(&self) {}
}

fn listen() {
    // (another test may have been the first)
    let _ = log::set_logger(&Log);
    log::set_max_level(log::LevelFilter::Warn);
}

fn told(of: &str) -> usize {
    WRITTEN.lock().unwrap().iter().filter(|line| line.contains(of)).count()
}

/// A broken reference is left out of a list, also beside a folder that cannot be opened, and the log says so once. (Git
/// warns of it.)
#[test]
fn a_broken_reference_is_left_out_of_a_list_and_the_log_says_so() {
    use std::os::unix::fs::PermissionsExt;
    listen();
    let f = fixture("refs/heads", 3, false);
    run(&f.work, &["branch", "covered/in"]);
    let file = |name: &str| f.work.join(".git/refs/heads").join(name);
    std::fs::write(file("no-id"), "").unwrap();
    std::fs::copy(file("main"), file("no-rights")).unwrap();
    let mode = |name: &str, mode| {
        std::fs::set_permissions(file(name), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode("no-rights", 0);
    mode("covered", 0);
    if std::fs::read(file("no-rights")).is_ok() {
        mode("covered", 0o700);
        return common::not_run("this account opens every file");
    }
    let (engine, place) = engine(&f.work);
    let shown = [1, 2].map(|_| engine.branches(&place).unwrap());
    let details = engine.read_branch_details(&place, &Cancel::new()).unwrap();
    let git = run(&f.work, &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"]);
    mode("covered", 0o700);
    for shown in shown {
        assert_eq!(shown.into_iter().map(|one| one.name).collect::<Vec<_>>(), git.lines().collect::<Vec<_>>());
    }
    assert_eq!(git.lines().count(), 3);
    assert!(!details.remote_branches.is_empty());
    assert_eq!(["heads/no-id", "heads/no-rights", "heads/covered"].map(told), [1, 1, 1]);
}

/// What is in the folder cannot be known. A list that is only shown goes on without it, as Git's does, and the log says so.
/// Whoever deletes something, or says what would be lost, names the folder and stops, where Git goes on.
#[test]
fn a_folder_that_cannot_be_opened_is_left_out_of_a_list_and_stops_a_decision() {
    use std::os::unix::fs::PermissionsExt;
    listen();
    let f = fixture("refs/remotes/origin", 3, false);
    run(&f.work, &["config", "fetch.prune", "true"]);
    run(&f.work, &["branch", "shut/in", &f.name]);
    let mode = |folder: &Path, mode| {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let folder = f.work.join(".git/refs/heads/shut");
    let before = names(&f.work);
    mode(&folder, 0);
    if std::fs::read_dir(&folder).is_ok() {
        mode(&folder, 0o700);
        return common::not_run("this account opens every folder");
    }
    let (engine, place) = engine(&f.work);
    let repo = git2::Repository::open(&f.work).unwrap();
    let text = |error: anyhow::Error| format!("{error:#}");
    let library = |error: git2::Error| error.message().to_string();
    let mut decided = vec![
        ("the library", repo.references().map(drop).map_err(library)),
        ("the folder itself", repo.references_glob("refs/heads/shut/*").map(drop).map_err(library)),
        ("before a removal", count_kept_commits(&f.work.join(".git"), 9, &Cancel::new()).map(drop).map_err(text)),
        ("a fetch that prunes", engine.fetch(&place, &Cancel::new(), None).map_err(text)),
    ];
    let beside = repo.references_glob("refs/tags/*").is_ok();

    let shown: Vec<String> = engine.branches(&place).unwrap().into_iter().map(|branch| branch.name).collect();
    let details = engine.read_branch_details(&place, &Cancel::new()).unwrap();
    let tips = engine.list_branch_tips(&place).unwrap().len();
    let git = run(&f.work, &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"]);
    let git_remotes = run(&f.work, &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/remotes"]);
    f.bench.write(&f.work, "a", "two");
    let status = engine.status(&place).unwrap();
    engine.stage(&place, &status.changes).unwrap();
    engine.commit(&place, "two", None, None, &Cancel::new()).unwrap();
    engine.push(&place, "main", Some("origin"), None).unwrap();
    engine.switch(&place, "other", None, &Cancel::new()).unwrap();
    mode(&folder, 0o700);

    // the same in the folder that a new branch is pushed to, and below the branches of the remote
    let remote = f.bench.path(&["remote.git"]);
    assert_eq!(run(&remote, &["log", "-1", "--format=%s", "main"]).trim(), "two", "the push went on, as Git's does");
    run(&remote, &["branch", "shut/there", "main"]);
    run(&f.work, &["branch", "fresh", "main"]);
    run(&f.work, &["reset", "--quiet", "--hard", "main"]);
    f.bench.write(&f.work, "a", "three");
    f.bench.commit(&f.work, "three");
    run(&f.work, &["branch", "--force", "fresh"]);
    let there = names(&remote);
    let folder = remote.join("refs/heads/shut");
    mode(&folder, 0);
    // (what the other side has is asked for to send less, and nothing is lost with a list that is short)
    engine.push(&place, "fresh", Some("origin"), None).unwrap();
    run(&f.work, &["push", "--quiet", "origin", "fresh:fresh-git"]);
    mode(&folder, 0o700);
    assert_eq!(names(&remote).len(), there.len() + 2);
    assert_eq!(run(&remote, &["rev-parse", "fresh"]), run(&remote, &["rev-parse", "fresh-git"]));
    run(&f.work, &["branch", "--delete", "--force", "fresh"]);
    let folder = f.work.join(".git/refs/remotes/origin/d");
    mode(&folder, 0);
    let list = engine.list_unpublished_commits(&place, 9);
    decided.push(("the commits that are only here", list.map(drop).map_err(text)));
    engine.push(&place, "other", Some("origin"), None).unwrap();
    assert_eq!(run(&remote, &["rev-parse", "other"]), run(&f.work, &["rev-parse", "other"]), "a push beside it");
    mode(&folder, 0o700);

    // tags that go along: Git leaves the one at home that it cannot see
    run(&f.work, &["config", "push.followTags", "true"]);
    for tag in ["open", "shut/tag"] {
        run(&f.work, &["tag", "--annotate", "--message", "x", tag, "main"]);
    }
    let folder = f.work.join(".git/refs/tags/shut");
    mode(&folder, 0);
    engine.push(&place, "main", Some("origin"), None).unwrap();
    let ours = names(&remote);
    run(&remote, &["tag", "--delete", "open"]);
    run(&f.work, &["push", "--quiet", "origin", "main"]);
    mode(&folder, 0o700);
    assert_eq!(names(&remote), ours);
    assert!(
        ours.contains(&"refs/tags/open".to_string()) && !ours.contains(&"refs/tags/shut/tag".to_string()),
        "{ours:?}"
    );
    run(&f.work, &["tag", "--delete", "open", "shut/tag"]);
    for pushed in ["fresh", "fresh-git"] {
        run(&f.work, &["update-ref", "-d", &format!("refs/remotes/origin/{pushed}")]);
    }

    for (who, said) in decided {
        println!("EVIDENCE|{who}|{said:?}");
        let named = ["refs/heads/shut", "refs/remotes/origin/d"];
        let is_named =
            |text: &String| named.iter().any(|name| text.contains(name)) && !text.contains("unable to access");
        assert!(said.as_ref().is_err_and(is_named), "{who}: {said:?}");
    }
    assert!(beside, "the other folders are not affected");
    assert_eq!(shown, git.lines().collect::<Vec<_>>());
    assert_eq!(shown, ["main", "other"]);
    let remotes: Vec<&str> = git_remotes.lines().filter(|name| *name != "origin/HEAD").collect();
    assert_eq!(details.remote_branches, remotes);
    assert_eq!(tips, shown.len() + remotes.len());
    assert_eq!(told("heads/shut"), 1);
    assert_eq!(names(&f.work), before);
    assert_eq!(run(&f.work, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/other");
}

/// A link that leads nowhere is left out, and the names after it are not (`git for-each-ref` does the same).
#[test]
fn a_link_that_leads_nowhere_does_not_end_the_list() {
    let f = fixture("refs/heads", 3, false);
    std::os::unix::fs::symlink("nowhere", f.work.join(".git/refs/heads/a-link")).unwrap();
    let repo = git2::Repository::open(&f.work).unwrap();
    let mut ours: Vec<String> =
        repo.references().unwrap().map(|one| one.unwrap().name().unwrap().to_string()).collect();
    ours.sort();
    assert_eq!(ours, names(&f.work));
}

/// A fetch from a folder whose history is cut off leaves out a branch that leads to the end of it. What this repository has
/// decides that, so with a folder of references that cannot be opened the fetch is refused, by name; and it goes on when no
/// branch would be left out.
#[test]
fn a_fetch_that_would_leave_out_a_branch_needs_every_reference() {
    use std::os::unix::fs::PermissionsExt;
    for is_cut in [true, false] {
        let bench = Sandbox::new("deep_references_cut");
        let source = bench.init("source");
        let commit = |name: &str| {
            bench.write(&source, name, name);
            bench.commit(&source, name);
        };
        commit("one");
        run(&bench.root, &["clone", "--quiet", source.to_str().unwrap(), "work"]);
        let work = bench.path(&["work"]);
        run(&work, &["branch", "shut/in"]);
        run(&source, &["branch", "fine"]);
        commit("two");
        if is_cut {
            std::fs::write(source.join(".git/shallow"), run(&source, &["rev-parse", "HEAD"])).unwrap();
        }
        commit("three");
        run(&source, &["switch", "--quiet", "fine"]);
        commit("four");
        let before = names(&work);
        let folder = work.join(".git/refs/heads/shut");
        let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        let (engine, place) = engine(&work);
        mode(0);
        let is_shut = std::fs::read_dir(&folder).is_err();
        let done = engine.fetch(&place, &Cancel::new(), None).map_err(|error| format!("{error:#}"));
        mode(0o700);
        if !is_shut {
            return common::not_run("this account opens every folder");
        }
        println!("EVIDENCE|cut off: {is_cut}|{done:?}");
        if is_cut {
            assert!(done.is_err_and(|text| text.contains("refs/heads/shut") && !text.contains("unable to access")));
            assert_eq!(names(&work), before);
            engine.fetch(&place, &Cancel::new(), None).unwrap();
            assert_ne!(run(&work, &["rev-parse", "origin/main"]), run(&source, &["rev-parse", "main"]), "left out");
        } else {
            done.unwrap();
            assert_eq!(run(&work, &["rev-parse", "origin/main"]), run(&source, &["rev-parse", "main"]));
        }
        assert_eq!(run(&work, &["rev-parse", "origin/fine"]), run(&source, &["rev-parse", "fine"]));
    }
}
