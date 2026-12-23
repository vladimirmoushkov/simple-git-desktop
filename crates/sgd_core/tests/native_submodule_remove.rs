//! Removing a submodule by the built-in engine against `git submodule deinit --force` and `git rm`: the same files, index
//! and settings afterwards, the submodule's repository kept with everything in it, and after a refusal or a step that
//! fails every byte as it was.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Git;
use sgd_core::native_write::set_failpoint;
use std::path::{Path, PathBuf};
use support::*;

fn commit_all(dir: &Path, time: i64) {
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, time, &["commit", "-q", "-m", "c"]);
}

fn repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
}

fn address(of: &Path) -> String {
    of.to_str().unwrap().replace('\\', "/")
}

/// Two copies of one repository with the submodules `libs/one` (which has `deep/inner` as its own) and `other`, all
/// checked out. The copies are byte for byte the same.
struct Twins {
    sb: Sandbox,
    git: PathBuf,
    ours: PathBuf,
}

const PATH: &str = "libs/one";

/// (without Git's maintenance in the background, whose lock file would be in one listing of the files and not in the next)
const SETTINGS: &str = "[protocol \"file\"]\n\tallow = always\n[maintenance]\n\tauto = false\n";

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let target = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy(&entry.path(), &target),
            false => {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
}

fn twins(name: &str, before: impl Fn(&Path)) -> Twins {
    std::fs::write(&environment().global, SETTINGS).unwrap();
    let sb = Sandbox::new(name);
    let (inner, one, seed) = (sb.path("inner"), sb.path("one"), sb.path("seed"));
    repository(&inner);
    write(&inner, "i.txt", "inner\n");
    commit_all(&inner, T0);
    repository(&one);
    write(&one, "o.txt", "one\n");
    write(&one, ".gitignore", "*.log\n");
    git_ok(&one, &["submodule", "--quiet", "add", &address(&inner), "deep/inner"]);
    commit_all(&one, T0 + 1);
    repository(&seed);
    write(&seed, "a.txt", "a\n");
    git_ok(&seed, &["submodule", "--quiet", "add", "--name", "first", &address(&one), PATH]);
    git_ok(&seed, &["submodule", "--quiet", "add", &address(&inner), "other"]);
    let modules = std::fs::read_to_string(seed.join(".gitmodules")).unwrap();
    std::fs::write(seed.join(".gitmodules"), format!("# ours\n{modules}")).unwrap();
    commit_all(&seed, T0 + 2);
    git_ok(&seed, &["submodule", "--quiet", "update", "--init", "--recursive"]);
    before(&seed);
    let (git, ours) = (sb.path("git"), sb.path("ours"));
    copy(&seed, &git);
    copy(&seed, &ours);
    // (a copy has other times: the index learns them, on both sides)
    for dir in [&git, &ours] {
        git_try(dir, &["status"]);
    }
    Twins { sb, git, ours }
}

/// Every name and byte below `dir`, the Git folder too.
fn bytes(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, at: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap().map(Result::unwrap) {
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if kind.is_symlink() {
                out.push(format!("{name} -> {}", std::fs::read_link(&path).unwrap().display()));
            } else if kind.is_dir() {
                out.push(format!("{name}/"));
                walk(base, &path, out);
            } else {
                out.push(format!("{name}: {}", std::fs::read(&path).unwrap().escape_ascii()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// What Git and the engine must agree on: every file but the index (compared by its entries) and Git's own notes.
fn state(dir: &Path, git_dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = bytes(dir).into_iter().filter(|line| !line.starts_with(".git/index:")).collect();
    if git_dir != dir.join(".git") {
        let own = bytes(git_dir).into_iter().filter(|line| !line.starts_with("index:"));
        out.extend(own.map(|line| format!("own {line}")));
    }
    out.push(git_ok(dir, &["ls-files", "--stage"]));
    out.push(git_ok(dir, &["status", "--porcelain=v2"]));
    out
}

fn assert_lines(ours: &[String], right: &[String], label: &str) {
    let missing: Vec<_> = right.iter().filter(|line| !ours.contains(line)).collect();
    let more: Vec<_> = ours.iter().filter(|line| !right.contains(line)).collect();
    assert!(missing.is_empty() && more.is_empty(), "{label}\nmissing: {missing:#?}\nmore: {more:#?}");
}

fn remove(git: &Git, dir: &Path, path: &str) -> anyhow::Result<Vec<String>> {
    let lost = git.count_lost_with_submodule(&location(dir), path)?;
    git.remove_submodule(&location(dir), path, lost)
}

fn by_git(dir: &Path, path: &str) {
    git_ok(dir, &["submodule", "--quiet", "deinit", "--force", "--", path]);
    git_ok(dir, &["rm", "--quiet", "--", path]);
}

#[test]
fn a_removed_submodule_leaves_what_git_leaves() {
    type Step = fn(&Path);
    let cases: [(&str, &str, Step); 9] = [
        ("with a submodule of its own, and a name that is not its path", PATH, |_| {}),
        ("the other one", "other", |_| {}),
        ("not checked out", PATH, |dir| {
            git_ok(dir, &["submodule", "--quiet", "deinit", "--force", PATH]);
        }),
        ("its folder gone", PATH, |dir| std::fs::remove_dir_all(dir.join(PATH)).unwrap()),
        ("edited, staged, untracked and ignored files, and new commits", PATH, |dir| {
            let sub = dir.join(PATH);
            write(&sub, "new.txt", "new\n");
            commit_all(&sub, T0 + 9);
            write(&sub, "o.txt", "edited\n");
            write(&sub, "staged.txt", "staged\n");
            git_ok(&sub, &["add", "staged.txt"]);
            write(&sub, "folder/untracked.txt", "x\n");
            write(&sub, "build.log", "x\n");
        }),
        ("a configuration in Latin-1", PATH, |dir| {
            for file in [".git/config", ".gitmodules"] {
                let mut bytes = std::fs::read(dir.join(file)).unwrap();
                bytes.extend_from_slice(b"[user]\n\tname = J\xf6rg # \xe9\n");
                std::fs::write(dir.join(file), bytes).unwrap();
            }
            git_ok(dir, &["add", ".gitmodules"]);
        }),
        ("no .gitmodules", PATH, |dir| std::fs::remove_file(dir.join(".gitmodules")).unwrap()),
        ("settings that are only in .gitmodules", PATH, |dir| {
            git_ok(dir, &["config", "--remove-section", "submodule.first"]);
        }),
        ("a staged change of another file", PATH, |dir| {
            write(dir, "a.txt", "changed\n");
            git_ok(dir, &["add", "a.txt"]);
        }),
    ];
    let mut failures = Vec::new();
    for (label, path, before) in cases {
        let run = || {
            let t = twins("sub_remove", before);
            if label == "no .gitmodules" {
                // (Git's deinit has no section to go by, and its rm wants the folder unchanged)
                git_ok(&t.git, &["rm", "--quiet", "--", path]);
            } else {
                by_git(&t.git, path);
            }
            let engine = native();
            let notes = remove(&engine, &t.ours, path).unwrap_or_else(|error| panic!("{label}: {error:#}"));
            assert_eq!(notes.len(), usize::from(label == "no .gitmodules"), "{label}: {notes:?}");
            assert_eq!(engine.processes_started(), 0, "{label}: a Git program was started");
            assert_lines(&state(&t.ours, &t.ours.join(".git")), &state(&t.git, &t.git.join(".git")), label);
            git_ok(&t.ours, &["fsck", "--strict"]);
        };
        if let Err(cause) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            failures.push(cause.downcast_ref::<String>().cloned().unwrap_or_else(|| label.to_string()));
        }
    }
    assert!(failures.is_empty(), "{} cases failed:\n{}", failures.len(), failures.join("\n=====\n"));
}

/// A linked worktree has the submodule's repository in its own Git folder.
#[test]
fn a_submodule_is_removed_from_a_linked_worktree_as_by_git() {
    let t = twins("sub_remove_linked", |_| {});
    let linked = |dir: &Path| {
        let place = dir.join("linked");
        git_ok(dir, &["worktree", "add", "-q", "-b", "side", place.to_str().unwrap()]);
        git_ok(&place, &["submodule", "--quiet", "update", "--init", "--recursive"]);
        place
    };
    let (theirs, ours) = (linked(&t.git), linked(&t.ours));
    by_git(&theirs, PATH);
    let kept = bytes(&t.ours.join(".git/worktrees/linked/modules/first/objects"));
    assert_eq!(remove(&native(), &ours, PATH).unwrap(), Vec::<String>::new());
    assert_eq!(bytes(&t.ours.join(".git/worktrees/linked/modules/first/objects")), kept);
    let of = |dir: &Path, main: &Path| {
        let own = main.join(".git/worktrees/linked/modules/first/config");
        // (the two sides are in folders with other names)
        let plain = |text: String| text.replace(&address(main), "<main>");
        let files = bytes(dir).into_iter().filter(|line| !line.contains("/.git:") && !line.starts_with(".git:"));
        let mut out: Vec<String> = files.collect();
        out.push(plain(git_ok(dir, &["ls-files", "--stage"])));
        out.push(plain(git_ok(dir, &["status", "--porcelain=v2"])));
        out.push(plain(std::fs::read_to_string(own).unwrap()));
        out.push(plain(std::fs::read_to_string(main.join(".git/config")).unwrap()));
        out
    };
    assert_lines(&of(&ours, &t.ours), &of(&theirs, &t.git), "a linked worktree");
    assert!(t.ours.join(PATH).join("o.txt").exists(), "the main working folder keeps its files");
}

/// The dialog says that the commits stay: those of a detached HEAD, a stash, every branch and reflog.
#[test]
fn the_repository_of_a_removed_submodule_keeps_its_commits_and_stashes() {
    let t = twins("sub_remove_commits", |dir| {
        let sub = dir.join(PATH);
        git_ok(&sub, &["config", "user.name", COMMITTER.0]);
        git_ok(&sub, &["config", "user.email", COMMITTER.1]);
        git_ok(&sub, &["checkout", "-q", "--detach"]);
        write(&sub, "loose.txt", "loose\n");
        commit_all(&sub, T0 + 9);
        write(&sub, "o.txt", "stashed\n");
        git_dated_ok(&sub, T0 + 10, &["stash", "push", "-q"]);
    });
    let repository = t.ours.join(".git/modules/first");
    let loose = head_id(&t.ours.join(PATH));
    let without_config =
        |dir: &Path| bytes(dir).into_iter().filter(|line| !line.starts_with("config:")).collect::<Vec<String>>();
    let before = without_config(&repository);
    remove(&native(), &t.ours, PATH).unwrap();
    assert_lines(&without_config(&repository), &before, "the repository");
    assert_eq!(git_ok(&repository, &["rev-parse", "HEAD"]).trim(), loose);
    assert_eq!(git_ok(&repository, &["show", "HEAD:loose.txt"]), "loose\n");
    assert_eq!(git_ok(&repository, &["show", "stash@{0}:o.txt"]), "stashed\n");
}

/// `run` ends with an error that has `word` in it, and every byte is as it was.
fn refused(dir: &Path, label: &str, word: &str, run: impl FnOnce() -> anyhow::Result<Vec<String>>) {
    let before = bytes(dir);
    let outcome = run();
    // (the text of the new `.gitmodules` is stored before the index is written: nothing refers to it, as after Git's add)
    let after = bytes(dir).into_iter().filter(|line| before.contains(line) || !line.starts_with(".git/objects/"));
    assert_lines(&after.collect::<Vec<String>>(), &before, label);
    let error = format!("{:#}", outcome.expect_err(label));
    assert!(error.contains(word), "{label}: {error}");
    assert!(error.to_lowercase().contains("nothing was changed"), "{label}: {error}");
}

#[test]
fn what_cannot_be_removed_is_refused_before_anything_changes() {
    type Step = fn(&Path);
    let cases: [(&str, &str, Step); 9] = [
        ("a changed .gitmodules", "stage your changes to .gitmodules", |dir| {
            let text = std::fs::read_to_string(dir.join(".gitmodules")).unwrap();
            std::fs::write(dir.join(".gitmodules"), format!("{text}# more\n")).unwrap();
        }),
        ("another commit staged", "staged change that is not committed", |dir| {
            let sub = dir.join(PATH);
            write(&sub, "new.txt", "new\n");
            commit_all(&sub, T0 + 9);
            git_ok(dir, &["add", PATH]);
        }),
        ("its repository in its own folder", "absorbgitdirs", |dir| {
            let sub = dir.join(PATH);
            std::fs::remove_file(sub.join(".git")).unwrap();
            copy(&dir.join(".git/modules/first"), &sub.join(".git"));
            git_ok(&sub.join(".git"), &["config", "--file", "config", "--unset", "core.worktree"]);
        }),
        ("another repository inside, ignored", "a repository of its own", |dir| {
            let mine = dir.join(PATH).join("mine.log");
            repository(&mine);
            write(&mine, "m.txt", "m\n");
            commit_all(&mine, T0 + 9);
        }),
        ("a bare repository inside", "a repository of its own", |dir| {
            git_ok(&dir.join(PATH), &["init", "-q", "--bare", "bare.log"]);
        }),
        ("a repository in a folder that is not checked out", "a repository of its own", |dir| {
            git_ok(dir, &["submodule", "--quiet", "deinit", "--force", PATH]);
            repository(&dir.join(PATH).join("mine"));
        }),
        ("a file in its place", "a file is in the place", |dir| {
            std::fs::remove_dir_all(dir.join(PATH)).unwrap();
            write(dir, PATH, "file\n");
        }),
        ("a repository elsewhere", "does not lead to a repository", |dir| {
            let away = dir.parent().unwrap().join("away");
            copy(&dir.join(".git/modules/first"), &away);
            std::fs::write(dir.join(PATH).join(".git"), format!("gitdir: {}\n", address(&away))).unwrap();
            let worktree = address(&dir.join(PATH));
            git_ok(dir, &["config", "--file", away.join("config").to_str().unwrap(), "core.worktree", &worktree]);
        }),
        ("a locked index", "index.lock", |dir| std::fs::write(dir.join(".git/index.lock"), "").unwrap()),
    ];
    for (label, word, before) in cases {
        let t = twins("sub_remove_refused", |_| {});
        before(&t.ours);
        refused(&t.ours, label, word, || native().remove_submodule(&location(&t.ours), PATH, 100));
    }
    for lock in [".git/config.lock", ".gitmodules.lock", ".git/modules/first/config.lock"] {
        let t = twins("sub_remove_locked", |_| {});
        std::fs::write(t.ours.join(lock), "").unwrap();
        refused(&t.ours, lock, ".lock", || native().remove_submodule(&location(&t.ours), PATH, 100));
    }
}

/// A submodule that was added and never committed: Git empties its folder and then refuses.
#[test]
fn a_submodule_that_was_just_added_is_refused_whole() {
    let t = twins("sub_remove_added", |_| {});
    let inner = address(&t.sb.path("inner"));
    for dir in [&t.git, &t.ours] {
        git_ok(dir, &["submodule", "--quiet", "add", &inner, "fresh"]);
    }
    git_ok(&t.git, &["submodule", "--quiet", "deinit", "--force", "--", "fresh"]);
    assert!(!git_try(&t.git, &["rm", "--quiet", "--", "fresh"]).ok(), "Git refuses it too");
    refused(&t.ours, "just added", "it was just added", || remove(&native(), &t.ours, "fresh"));
}

#[cfg(unix)]
#[test]
fn a_link_on_the_way_is_not_followed() {
    let t = twins("sub_remove_link", |_| {});
    let away = t.sb.path("away-libs");
    std::fs::rename(t.ours.join("libs"), &away).unwrap();
    std::os::unix::fs::symlink(&away, t.ours.join("libs")).unwrap();
    let there = bytes(&away);
    refused(&t.ours, "a link", "symbolic link", || native().remove_submodule(&location(&t.ours), PATH, 100));
    assert_eq!(bytes(&away), there);
}

#[test]
fn more_changes_than_were_confirmed_stop_the_removal() {
    let t = twins("sub_remove_count", |_| {});
    let (engine, at, sub) = (native(), location(&t.ours), t.ours.join(PATH));
    let count = || engine.count_lost_with_submodule(&at, PATH).unwrap();
    assert_eq!(count(), 0);
    write(&sub, "o.txt", "edited\n");
    write(&sub, "folder/1.txt", "x\n");
    write(&sub, "folder/2.txt", "x\n");
    write(&sub, "ignored.log", "x\n");
    assert_eq!(count(), 3, "each untracked file, and no ignored one");
    write(&sub.join("deep/inner"), "i.txt", "edited\n");
    assert_eq!(count(), 4, "a file of the submodule inside");
    write(&sub.join("deep/inner"), "more.txt", "x\n");
    let word = "changed since you confirmed";
    refused(&t.ours, "one more, deep inside", word, || engine.remove_submodule(&at, PATH, 4));
    engine.remove_submodule(&at, PATH, 5).unwrap();
    assert!(!sub.exists());
    // files in the folder of one that is not checked out
    git_ok(&t.ours, &["submodule", "--quiet", "deinit", "--force", "other"]);
    write(&t.ours, "other/mine/file.txt", "mine\n");
    git_dated_ok(&t.ours, T0 + 20, &["commit", "-q", "-m", "one is gone"]);
    refused(&t.ours, "not checked out", word, || engine.remove_submodule(&at, "other", 0));
    engine.remove_submodule(&at, "other", 1).unwrap();
}

/// Each step that fails: everything is put back, byte for byte, and Git still works in the submodule and the one in it.
#[test]
fn a_step_that_fails_puts_everything_back() {
    for step in ["aside", "edit-0", "edit-1", "edit-2", "index"] {
        let t = twins("sub_remove_steps", |dir| write(&dir.join(PATH), "mine.txt", "mine\n"));
        let status = |dir: &Path| git_ok(dir, &["status", "--porcelain=v2"]);
        let hit = std::rc::Rc::new(std::cell::Cell::new(false));
        let (seen, name) = (hit.clone(), format!("submodule-remove:{step}"));
        refused(&t.ours, step, "not", || {
            set_failpoint(Some(Box::new(move |at| (at == name).then(|| seen.set(true)).map(|()| false))));
            let outcome = native().remove_submodule(&location(&t.ours), PATH, 1);
            set_failpoint(None);
            outcome
        });
        assert!(hit.get(), "{step}: the step was not reached");
        assert_eq!(status(&t.ours.join(PATH)), "? mine.txt\n", "{step}");
        assert_eq!(status(&t.ours.join(PATH).join("deep/inner")), "", "{step}");
    }
}

/// What cannot be deleted at the end is a notice: the removal is done, and the next one names what is still there.
#[test]
fn a_folder_that_cannot_be_deleted_is_named_and_the_removal_is_done() {
    let t = twins("sub_remove_left", |_| {});
    by_git(&t.git, PATH);
    set_failpoint(Some(Box::new(|at| at.starts_with("remove-untracked:sgd-removed-").then_some(false))));
    let notes = native().remove_submodule(&location(&t.ours), PATH, 0);
    set_failpoint(None);
    let notes = notes.unwrap();
    assert!(notes.len() == 1 && !notes[0].contains("shows as untracked"), "{notes:?}");
    assert_eq!(git_ok(&t.ours, &["ls-files", "--stage"]), git_ok(&t.git, &["ls-files", "--stage"]));
    let left = std::fs::read_dir(t.ours.join(".git")).unwrap().map(|entry| entry.unwrap().path());
    let left: Vec<_> = left.filter(|path| path.to_string_lossy().contains("sgd-removed-")).collect();
    assert_eq!(left.len(), 1);
    assert!(left[0].join("o.txt").exists() && notes[0].contains(left[0].file_name().unwrap().to_str().unwrap()));
    git_dated_ok(&t.ours, T0 + 20, &["commit", "-q", "-m", "one is gone"]);
    let next = native().remove_submodule(&location(&t.ours), "other", 0).unwrap();
    assert!(next.len() == 1 && next[0].contains("earlier removal did not finish"), "{next:?}");
    assert!(left[0].join("o.txt").exists(), "it is not deleted unasked");
}

/// The working folder on another volume than the Git folder (`git init --separate-git-dir`): the submodule's folder is set
/// aside beside itself. Git and the engine run at the same two paths, each on the same bytes. The second volume is the
/// one of this source tree (its ignored `target` folder), or the folder in `SGD_OTHER_VOLUME`.
#[cfg(unix)]
#[test]
fn a_git_folder_on_another_volume_changes_nothing_about_the_removal() {
    use std::os::unix::fs::MetadataExt;
    struct Gone(PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    std::fs::write(&environment().global, SETTINGS).unwrap();
    let sb = Sandbox::new("sub_remove_volume");
    let place = std::env::var_os("SGD_OTHER_VOLUME").map(PathBuf::from);
    let place = place.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    std::fs::create_dir_all(&place).unwrap();
    let place = Gone(place.canonicalize().unwrap().join(format!("sgd-volume-test-{}", std::process::id())));
    std::fs::create_dir_all(&place.0).unwrap();
    let device = |path: &Path| std::fs::metadata(path).unwrap().dev();
    if device(&place.0) == device(&sb.path("")) {
        println!("SKIPPED: not run, both folders are on one volume; SGD_OTHER_VOLUME names a folder on another one");
        return;
    }
    let (inner, one, work, git_dir) = (sb.path("inner"), sb.path("one"), place.0.join("work"), sb.path("work.git"));
    repository(&inner);
    write(&inner, "i.txt", "inner\n");
    commit_all(&inner, T0);
    repository(&one);
    write(&one, "o.txt", "one\n");
    git_ok(&one, &["submodule", "--quiet", "add", &address(&inner), "deep/inner"]);
    commit_all(&one, T0 + 1);
    std::fs::create_dir(&work).unwrap();
    git_ok(&work, &["init", "-q", "--initial-branch=main", "--separate-git-dir", &address(&git_dir)]);
    assert!(work.join(".git").is_file());
    write(&work, "libs/kept.txt", "kept\n");
    git_ok(&work, &["submodule", "--quiet", "add", "--name", "first", &address(&one), PATH]);
    git_ok(&work, &["submodule", "--quiet", "add", &address(&inner), "other"]);
    commit_all(&work, T0 + 2);
    git_ok(&work, &["submodule", "--quiet", "update", "--init", "--recursive"]);
    let (saved_work, saved_git) = (place.0.join("saved"), sb.path("saved.git"));
    copy(&work, &saved_work);
    copy(&git_dir, &saved_git);
    let again = || {
        for (from, to) in [(&saved_work, &work), (&saved_git, &git_dir)] {
            std::fs::remove_dir_all(to).unwrap();
            copy(from, to);
        }
        git_ok(&work, &["status"]);
    };
    let aside = |folder: &Path| -> Vec<PathBuf> {
        let found = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
        found.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("sgd-removed-")).collect()
    };

    again();
    by_git(&work, PATH);
    let right = state(&work, &git_dir);
    let staged = git_ok(&work, &["ls-files", "--stage"]);

    // done: what Git leaves, `git status` included
    again();
    assert_eq!(remove(&native(), &work, PATH).unwrap(), Vec::<String>::new());
    assert_lines(&state(&work, &git_dir), &right, "removed");

    // a failure after the folder was set aside: beside itself, seen from the step, and back afterwards
    for step in ["edit-0", "edit-2", "index"] {
        again();
        let before = bytes(&git_dir);
        let seen = std::rc::Rc::new(std::cell::Cell::new(0));
        let (count, name, libs) = (seen.clone(), format!("submodule-remove:{step}"), work.join("libs"));
        refused(&work, step, "not", || {
            set_failpoint(Some(Box::new(move |at| {
                (at == name).then(|| {
                    count.set(aside(&libs).len());
                    false
                })
            })));
            let outcome = native().remove_submodule(&location(&work), PATH, 0);
            set_failpoint(None);
            outcome
        });
        assert_eq!(seen.get(), 1, "{step}: the folder was not beside itself");
        // (the text of the new `.gitmodules`, as in `refused`)
        let after = bytes(&git_dir).into_iter().filter(|line| before.contains(line) || !line.starts_with("objects/"));
        assert_lines(&after.collect::<Vec<String>>(), &before, step);
        assert!(aside(&work.join("libs")).is_empty() && aside(&git_dir).is_empty(), "{step}");
        assert_eq!(git_ok(&work.join(PATH).join("deep/inner"), &["status", "--porcelain=v2"]), "", "{step}");
    }

    // a deletion that fails: done, the notice names the folder beside itself, and it is not in the index
    again();
    set_failpoint(Some(Box::new(|at| at.starts_with("remove-untracked:sgd-removed-").then_some(false))));
    let notes = native().remove_submodule(&location(&work), PATH, 0);
    set_failpoint(None);
    let notes = notes.unwrap();
    let left = aside(&work.join("libs"));
    assert_eq!((left.len(), aside(&git_dir).len(), notes.len()), (1, 0, 1), "{notes:?}");
    assert!(notes[0].contains(left[0].to_str().unwrap()) && left[0].join("o.txt").exists(), "{notes:?}");
    assert!(notes[0].contains("shows as untracked until you delete it"), "{notes:?}");
    assert!(git_ok(&work, &["status", "--porcelain"]).contains("?? libs/sgd-removed-"));
    assert_eq!(git_ok(&work, &["ls-files", "--stage"]), staged);
    std::fs::remove_dir_all(&left[0]).unwrap();
    assert_lines(&state(&work, &git_dir), &right, "after the folder that was left is deleted");
}
