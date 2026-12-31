//! Removing a submodule by the built-in engine against `git submodule deinit --force` and `git rm`: the same files, index
//! and settings afterwards, the submodule's repository kept with everything in it, and after a refusal or a step that
//! fails every byte as it was.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git, HalfMadeKind, HalfMadeRefusal, LostWithSubmodule, half_made_refusal};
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

/// Deletes `folder`. On a network disk a file that somebody has open stays in it under another name (`.nfs...`) until it is
/// closed, and each Git that another test starts at that moment has this program's open files for an instant.
fn clear(folder: &Path) {
    let begun = std::time::Instant::now();
    while let Err(error) = std::fs::remove_dir_all(folder) {
        let is_held = error.kind() == std::io::ErrorKind::DirectoryNotEmpty;
        assert!(is_held && begun.elapsed().as_secs() < 10, "{}: {error}", folder.display());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Written once: a write empties the file first, and a Git of another test that reads it then would tidy its repository
/// in the background.
fn settings() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::fs::write(&environment().global, SETTINGS).unwrap());
}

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
    settings();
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
    common::cache_tree::assert_right(dir);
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
    let lost = git.lost_with_submodule(&location(dir), path)?;
    git.remove_submodule(&location(dir), path, &lost)
}

/// All that is lost in the submodule at `path` now, as a person confirms it. (Nothing where it cannot be told.)
fn all_of(dir: &Path, path: &str) -> LostWithSubmodule {
    native().lost_with_submodule(&location(dir), path).unwrap_or_default()
}

fn nothing() -> LostWithSubmodule {
    LostWithSubmodule::default()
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
        refused(&t.ours, label, word, || native().remove_submodule(&location(&t.ours), PATH, &all_of(&t.ours, PATH)));
    }
    for lock in [".git/config.lock", ".gitmodules.lock", ".git/modules/first/config.lock"] {
        let t = twins("sub_remove_locked", |_| {});
        std::fs::write(t.ours.join(lock), "").unwrap();
        refused(&t.ours, lock, ".lock", || native().remove_submodule(&location(&t.ours), PATH, &all_of(&t.ours, PATH)));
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

/// Git was told not to look at these files (assume-unchanged, skip-worktree), so its status is silent about an edit in
/// them, and `git submodule deinit`, `git rm` and `git worktree remove` delete it. Here it counts: the number that the person
/// confirms is true.
#[test]
fn an_edit_that_git_was_told_not_to_look_at_counts_as_lost() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let t = twins(&format!("sub_remove{}", flag.replace('-', "_")), |d| {
            let sub = d.join(PATH);
            for (name, text) in
                [("same.txt", "one\n"), ("touched.txt", "t\n"), ("gone.txt", "g\n"), ("crlf.txt", "a\nb\n")]
            {
                write(&sub, name, text);
            }
            write(&sub, ".gitattributes", "crlf.txt text eol=crlf\n");
            git_ok(&sub, &["add", "-A"]);
            git_dated_ok(&sub, T0 + 10, &["commit", "-q", "-m", "more"]);
            std::fs::remove_file(sub.join("crlf.txt")).unwrap();
            git_ok(&sub, &["checkout", "-q", "--", "crlf.txt"]);
            git_ok(d, &["add", PATH]);
            git_dated_ok(d, T0 + 11, &["commit", "-q", "-m", "more"]);
        });
        let (engine, at, sub) = (native(), location(&t.ours), t.ours.join(PATH));
        let count = || engine.count_lost_with_submodule(&at, PATH).unwrap();
        assert_eq!(count(), 0, "{flag}: the premise");
        for d in [&t.git, &t.ours] {
            let sub = d.join(PATH);
            let files = ["update-index", flag, "o.txt", "same.txt", "touched.txt", "gone.txt", "crlf.txt"];
            git_ok(&sub, &files);
            git_ok(&sub.join("deep/inner"), &["update-index", flag, "i.txt"]);
        }
        // unchanged ones do not count, whatever their times and line ends say, and no file is lost with one that is gone
        write(&sub, "touched.txt", "t\n");
        write(&sub, "crlf.txt", "a\r\nb\r\n");
        std::fs::remove_file(sub.join("gone.txt")).unwrap();
        assert_eq!(count(), 0, "{flag}: nothing is edited");
        for d in [&t.git, &t.ours] {
            write(&d.join(PATH), "o.txt", "edited, longer\n");
            write(&d.join(PATH), "same.txt", "two\n");
            write(&d.join(PATH).join("deep/inner"), "i.txt", "edited\n");
            assert_eq!(git_ok(&d.join(PATH), &["status", "--porcelain"]), "", "{flag}: Git does not see it");
        }
        assert_eq!(count(), 3, "{flag}: two of its own and one of the submodule inside");
        // staged and edited once more: one file
        git_ok(&sub, &["update-index", &flag.replacen("--", "--no-", 1), "o.txt"]);
        git_ok(&sub, &["add", "o.txt"]);
        git_ok(&sub, &["update-index", flag, "o.txt"]);
        assert_eq!(count(), 3, "{flag}: a staged one is counted once");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(sub.join("touched.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(count(), 4, "{flag}: the executable bit");
            std::fs::set_permissions(sub.join("touched.txt"), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let word = "without your consent: ";
        refused(&t.ours, flag, word, || engine.remove_submodule(&at, PATH, &nothing()));
        engine.remove_submodule(&at, PATH, &all_of(&t.ours, PATH)).unwrap();
        assert!(!sub.exists());
        // Git lets them go without a word
        git_ok(&t.git, &["rm", "-q", PATH]);
        assert!(
            !t.git.join(PATH).exists(),
            "{flag}: Git has become careful, too: the note in ARCHITECTURE is out of date"
        );
    }
}

/// The same for files that a sparse checkout left out and that are there again, and for a submodule in the submodule that
/// has the flag.
#[test]
fn what_is_there_beside_a_sparse_checkout_is_counted_by_its_content() {
    let t = twins("sub_remove_flag_sparse", |_| {});
    let (engine, at, sub) = (native(), location(&t.ours), t.ours.join(PATH));
    let count = || engine.count_lost_with_submodule(&at, PATH).unwrap();
    git_ok(&sub, &["update-index", "--skip-worktree", "deep/inner"]);
    write(&sub.join("deep/inner"), "i.txt", "edited\n");
    assert_eq!(count(), 1, "in a submodule with the flag");
    write(&sub.join("deep/inner"), "i.txt", "inner\n");
    assert_eq!(count(), 0);
    // (Git leaves a file in place while the index has other times for it)
    git_ok(&sub, &["update-index", "--refresh"]);
    git_ok(&sub, &["sparse-checkout", "set", "--no-cone", "/.gitignore", "/.gitmodules", "/deep/"]);
    assert!(!sub.join("o.txt").exists(), "the premise");
    assert_eq!(count(), 0, "it is not there");
    write(&sub, "o.txt", "one\n");
    assert_eq!(count(), 0, "it is there as it was");
    write(&sub, "o.txt", "two\n");
    assert_eq!(count(), 1);
}

/// Adding refuses what is outside the sparse checkout by name, with every byte as it was. `git sparse-checkout set` puts the
/// setting into the worktree's own file. After `disable` it works everywhere, with `core.sparseCheckoutCone` still on too.
/// (native_sparse_writes compares what is added inside with Git's.)
#[test]
fn in_a_sparse_checkout_adding_outside_is_refused() {
    let t = twins("sub_remove_sparse", |_| {});
    let inner = address(&t.sb.path("inner"));
    let add = |path: &str| {
        let git = native();
        git.add_submodule(&location(&t.ours), &inner, path, None, None, &Cancel::new())
    };
    git_ok(&t.ours, &["sparse-checkout", "set", "--cone", "libs"]);
    refused(&t.ours, "adding outside", "'fresh' is outside the sparse checkout", || add("fresh"));
    add("libs/fresh").expect("added inside");

    git_ok(&t.ours, &["sparse-checkout", "disable"]);
    git_ok(&t.ours, &["config", "--worktree", "core.sparseCheckoutCone", "true"]);
    remove(&native(), &t.ours, PATH).expect("removed");
    add("fresh").expect("added");
}

/// A submodule outside the sparse checkout is removed whole, as Git does with `rm --sparse`; without it Git empties the folder
/// and then refuses.
#[test]
fn in_a_sparse_checkout_a_removed_submodule_leaves_what_git_leaves() {
    type Step = fn(&Path);
    let cone = |dir: &Path, folder: &str| drop(git_ok(dir, &["sparse-checkout", "set", "--cone", folder]));
    let cases: [(&str, &str, bool, Step); 9] = [
        ("inside", PATH, true, |_| {}),
        ("at the top of a cone", "other", true, |_| {}),
        ("outside", PATH, false, |_| {}),
        ("outside, edited, untracked and with new commits", PATH, false, |dir| {
            let sub = dir.join(PATH);
            write(&sub, "new.txt", "new\n");
            commit_all(&sub, T0 + 9);
            write(&sub, "o.txt", "edited\n");
            write(&sub.join("deep/inner"), "untracked.txt", "x\n");
        }),
        ("outside, not checked out", PATH, false, |dir| {
            git_ok(dir, &["submodule", "--quiet", "deinit", "--force", PATH]);
        }),
        ("outside, its folder gone", PATH, false, |dir| std::fs::remove_dir_all(dir.join("libs")).unwrap()),
        ("outside, with its own sparse checkout", PATH, false, |dir| {
            git_ok(&dir.join(PATH), &["sparse-checkout", "set", "--no-cone", "/.gitignore", "/.gitmodules", "/deep/"]);
        }),
        ("outside by lines", PATH, false, |dir| {
            git_ok(dir, &["sparse-checkout", "set", "--no-cone", "/*", "!/libs/"]);
        }),
        ("another file outside is there and edited", PATH, true, |dir| {
            git_ok(dir, &["sparse-checkout", "set", "--no-cone", "/libs/", "/other", "/.gitmodules"]);
            write(dir, "a.txt", "mine\n");
        }),
    ];
    for (label, path, inside, before) in cases {
        let t = twins("sub_remove_in_sparse", |dir| {
            cone(dir, if inside { "libs" } else { "elsewhere" });
            before(dir);
        });
        git_ok(&t.git, &["submodule", "--quiet", "deinit", "--force", "--", path]);
        let plain = git_try(&t.git, &["rm", "--quiet", "--", path]);
        if !plain.ok() {
            assert!(plain.text().contains("outside of your sparse-checkout"), "{label}: {}", plain.text());
            git_ok(&t.git, &["rm", "--quiet", "--sparse", "--", path]);
        }
        println!("{label}: git rm {}", if plain.ok() { "does it" } else { "wants --sparse" });
        let notes = remove(&native(), &t.ours, path).unwrap_or_else(|error| panic!("{label}: {error:#}"));
        assert_eq!(notes, Vec::<String>::new(), "{label}");
        assert_lines(&state(&t.ours, &t.ours.join(".git")), &state(&t.git, &t.git.join(".git")), label);
        let flags = |dir: &Path| git_ok(dir, &["ls-files", "-t"]);
        assert_eq!(flags(&t.ours), flags(&t.git), "{label}");
        git_ok(&t.ours, &["fsck", "--strict"]);
    }
}

/// The section could not be taken out of a `.gitmodules` that is outside. Git empties the folder first and then refuses.
#[test]
fn with_gitmodules_outside_nothing_is_removed() {
    for left_out in [false, true] {
        let t = twins("sub_remove_modules_outside", |dir| {
            git_ok(dir, &["sparse-checkout", "set", "--no-cone", "/libs/"]);
        });
        assert!(!t.ours.join(".gitmodules").exists(), "the premise");
        if !left_out {
            let text = git_ok(&t.ours, &["show", "HEAD:.gitmodules"]);
            std::fs::write(t.ours.join(".gitmodules"), text).unwrap();
        }
        refused(&t.ours, "outside", ".gitmodules is outside the sparse checkout", || {
            native().remove_submodule(&location(&t.ours), PATH, &all_of(&t.ours, PATH))
        });
    }
}

/// What was confirmed counts outside as inside, in a submodule of the submodule too.
#[test]
fn more_changes_than_were_confirmed_stop_the_removal_outside_too() {
    let t = twins("sub_remove_count_outside", |_| {});
    git_ok(&t.ours, &["sparse-checkout", "set", "--cone", "elsewhere"]);
    write(&t.ours.join(PATH), "o.txt", "edited\n");
    let first = all_of(&t.ours, PATH);
    write(&t.ours.join(PATH).join("deep/inner"), "i.txt", "edited\n");
    let remove = |confirmed: &LostWithSubmodule| native().remove_submodule(&location(&t.ours), PATH, confirmed);
    refused(&t.ours, "one more, deep inside", "consent: deep/inner/i.txt.", || remove(&first));
    remove(&all_of(&t.ours, PATH)).unwrap();
    assert!(!t.ours.join(PATH).exists());
}

/// A commit and a stash of its own in the submodule at `sub`.
fn work_in(sub: &Path) -> String {
    git_ok(sub, &["config", "user.name", COMMITTER.0]);
    git_ok(sub, &["config", "user.email", COMMITTER.1]);
    write(sub, "mine.txt", "mine\n");
    commit_all(sub, T0 + 9);
    write(sub, "mine.txt", "stashed\n");
    git_dated_ok(sub, T0 + 10, &["stash", "push", "-q"]);
    head_id(sub)
}

/// The submodule's own repository goes with its folder: refused, and the way out that needs no Git keeps all of it.
#[test]
fn a_repository_in_the_submodules_own_folder_is_never_deleted() {
    let t = twins("sub_remove_own_folder", |_| {});
    let sub = t.ours.join(PATH);
    let id = work_in(&sub);
    std::fs::remove_file(sub.join(".git")).unwrap();
    copy(&t.ours.join(".git/modules/first"), &sub.join(".git"));
    git_ok(&sub.join(".git"), &["config", "--file", "config", "--unset", "core.worktree"]);
    clear(&t.ours.join(".git/modules/first"));
    let holds_all = |sub: &Path| {
        assert_eq!(git_ok(sub, &["rev-parse", "HEAD"]).trim(), id);
        assert_eq!(git_ok(sub, &["show", "stash@{0}:mine.txt"]), "stashed\n");
        assert_eq!(git_ok(sub, &["show", "HEAD:mine.txt"]), "mine\n");
    };
    let word = "Move the folder libs/one to a place outside this repository";
    refused(&t.ours, "removing", word, || native().remove_submodule(&location(&t.ours), PATH, &all_of(&t.ours, PATH)));
    let asked = native().stays_with_submodule(&location(&t.ours), PATH, 10, &Cancel::new()).unwrap_err();
    assert!(format!("{asked:#}").contains(word), "{asked:#}");
    holds_all(&sub);
    let moved = t.sb.path("moved");
    std::fs::rename(&sub, &moved).unwrap();
    native().remove_submodule(&location(&t.ours), PATH, &nothing()).unwrap();
    holds_all(&moved);
    assert_eq!(git_ok(&moved, &["status", "--porcelain", "--ignore-submodules=all"]), "");
    let staged = git_ok(&t.ours, &["diff", "--cached", "--name-status"]);
    assert_eq!(staged, "M\t.gitmodules\nD\tlibs/one\n");
}

/// `told` is the folder `is`, and written as a person writes it.
fn is_told(told: &Path, is: &Path) {
    assert!(!told.to_string_lossy().starts_with(r"\\?\"), "{told:?}");
    assert_eq!(told.canonicalize().unwrap(), is.canonicalize().unwrap());
}

/// Where the commits stay, and how many are on no remote branch: checked out, not checked out, with the folder gone, inside and
/// outside a sparse checkout, for a submodule of the submodule too.
#[test]
fn what_stays_of_a_submodule_is_told_with_its_place() {
    type Step = fn(&Path);
    let cases: [(&str, Step); 5] = [
        ("checked out", |_| {}),
        ("not checked out", |dir| {
            git_ok(dir, &["submodule", "--quiet", "deinit", "--force", PATH]);
        }),
        ("its folder gone", |dir| std::fs::remove_dir_all(dir.join("libs")).unwrap()),
        ("outside a sparse checkout", |dir| {
            git_ok(dir, &["sparse-checkout", "set", "--cone", "elsewhere"]);
        }),
        ("outside, its folder and .gitmodules gone", |dir| {
            // (Git leaves a file in place while the index has other times for it)
            git_ok(dir, &["update-index", "-q", "--refresh", "--ignore-submodules"]);
            git_ok(dir, &["sparse-checkout", "set", "--no-cone", "/other"]);
            assert!(!dir.join(".gitmodules").exists(), "the premise");
            std::fs::remove_dir_all(dir.join("libs")).unwrap();
        }),
    ];
    for (label, change) in cases {
        let t = twins("sub_stays", |_| {});
        let (at, first) = (location(&t.ours), t.ours.join(".git/modules/first"));
        let told = |limit| native().stays_with_submodule(&at, PATH, limit, &Cancel::new()).unwrap();
        let inner = first.join("modules/deep/inner");
        let numbers = |limit| -> Vec<(usize, bool, usize)> {
            let told = told(limit).repositories;
            assert_eq!(told.len(), 2, "{label}");
            is_told(&told[0].directory, &first);
            is_told(&told[1].directory, &inner);
            let of = |one: &sgd_core::StayingRepository| {
                let kept = one.kept.as_ref().unwrap_or_else(|why| panic!("{label}: {why}"));
                (kept.commits.number, kept.commits.more, kept.stashes.number)
            };
            told.iter().map(of).collect()
        };
        assert_eq!(numbers(10), [(0, false, 0), (0, false, 0)], "{label}: nothing yet");
        work_in(&t.ours.join(PATH));
        work_in(&t.ours.join(PATH).join("deep/inner"));
        write(&t.ours.join(PATH).join("deep/inner"), "more.txt", "more\n");
        commit_all(&t.ours.join(PATH).join("deep/inner"), T0 + 12);
        change(&t.ours);
        let before = bytes(&t.ours);
        assert_eq!(numbers(10), [(1, false, 1), (2, false, 1)], "{label}");
        assert_eq!(numbers(1), [(1, false, 1), (1, true, 1)], "{label}, with a limit");
        assert!(!told(1).until_the_worktree_is_removed);
        assert_lines(&bytes(&t.ours), &before, label);
        // what cannot be counted has its own answer, and its place
        std::fs::write(first.join("HEAD"), "nonsense\n").unwrap();
        let first_told = native().stays_with_submodule(&at, PATH, 1, &Cancel::new());
        if let Ok(told) = first_told {
            let why = told.repositories[0].kept.as_ref().unwrap_err();
            assert!(why.contains("could not be counted"), "{label}: {why}");
        }
    }
    let t = twins("sub_stays_never", |_| {});
    std::fs::remove_dir_all(t.ours.join(PATH)).unwrap();
    clear(&t.ours.join(".git/modules/first"));
    let told = native().stays_with_submodule(&location(&t.ours), PATH, 1, &Cancel::new()).unwrap();
    assert!(told.repositories.is_empty(), "{told:?}");
}

/// In a linked worktree the repository stays only as long as the worktree does.
#[test]
fn what_stays_in_a_linked_worktree_stays_until_it_is_removed() {
    let t = twins("sub_stays_linked", |_| {});
    let place = t.ours.join("linked");
    git_ok(&t.ours, &["worktree", "add", "-q", "-b", "side", place.to_str().unwrap()]);
    git_ok(&place, &["submodule", "--quiet", "update", "--init", PATH]);
    work_in(&place.join(PATH));
    git_ok(&place, &["add", PATH]);
    git_dated_ok(&place, T0 + 20, &["commit", "-q", "-m", "recorded"]);
    let engine = native();
    let told = || engine.stays_with_submodule(&location(&place), PATH, 10, &Cancel::new()).unwrap();
    let repository = t.ours.join(".git/worktrees/linked/modules/first");
    assert!(told().until_the_worktree_is_removed);
    is_told(&told().repositories[0].directory, &repository);
    assert_eq!(told().repositories[0].kept.as_ref().unwrap().commits.number, 1);
    remove(&engine, &place, PATH).unwrap();
    assert_eq!(git_ok(&repository, &["show", "HEAD:mine.txt"]), "mine\n");
    assert_eq!(git_ok(&repository, &["show", "stash@{0}:mine.txt"]), "stashed\n");
}

#[cfg(unix)]
#[test]
fn a_link_on_the_way_is_not_followed() {
    let t = twins("sub_remove_link", |_| {});
    let away = t.sb.path("away-libs");
    std::fs::rename(t.ours.join("libs"), &away).unwrap();
    std::os::unix::fs::symlink(&away, t.ours.join("libs")).unwrap();
    let there = bytes(&away);
    refused(&t.ours, "a link", "symbolic link", || {
        native().remove_submodule(&location(&t.ours), PATH, &all_of(&t.ours, PATH))
    });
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
    let before = all_of(&t.ours, PATH);
    write(&sub.join("deep/inner"), "more.txt", "x\n");
    let word = "changed since you confirmed, and this would be lost without your consent: ";
    refused(&t.ours, "one more, deep inside", word, || engine.remove_submodule(&at, PATH, &before));
    engine.remove_submodule(&at, PATH, &all_of(&t.ours, PATH)).unwrap();
    assert!(!sub.exists());
    // files in the folder of one that is not checked out
    git_ok(&t.ours, &["submodule", "--quiet", "deinit", "--force", "other"]);
    write(&t.ours, "other/mine/file.txt", "mine\n");
    git_dated_ok(&t.ours, T0 + 20, &["commit", "-q", "-m", "one is gone"]);
    refused(&t.ours, "not checked out", word, || engine.remove_submodule(&at, "other", &nothing()));
    engine.remove_submodule(&at, "other", &all_of(&t.ours, "other")).unwrap();
}

/// The person agreed to a list of files as they were. Another file is not on it, however many there are, and neither is one of
/// them that was written once more.
#[test]
fn what_was_confirmed_is_a_list_and_no_number() {
    let t = twins("sub_remove_list", |_| {});
    let (engine, at, sub) = (native(), location(&t.ours), t.ours.join(PATH));
    let word = "changed since you confirmed, and this would be lost without your consent: ";
    write(&sub, "o.txt", "mine\n");
    let first = all_of(&t.ours, PATH);
    git_ok(&sub, &["checkout", "-q", "--", "o.txt"]);
    write(&sub, "same.txt", "another\n");
    let told = format!("{word}same.txt.");
    refused(&t.ours, "another file", &told, || engine.remove_submodule(&at, PATH, &first));
    // the same length, some moments later
    let (second, before) = (all_of(&t.ours, PATH), sub.join("same.txt").metadata().unwrap().modified().unwrap());
    while sub.join("same.txt").metadata().unwrap().modified().unwrap() == before {
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(&sub, "same.txt", "written\n");
    }
    let told = format!("{word}same.txt (written again).");
    refused(&t.ours, "written again", &told, || engine.remove_submodule(&at, PATH, &second));
    // while it is set aside
    let error = remove_while(&t.ours, 1, "index", |sub| write(sub, "same.txt", "once more\n")).unwrap_err();
    assert!(format!("{error:#}").contains("consent: same.txt (written again)."), "{error:#}");
    // what was agreed to and is gone again is no reason to stop
    write(&sub, "o.txt", "mine\n");
    let both = all_of(&t.ours, PATH);
    git_ok(&sub, &["checkout", "-q", "--", "o.txt"]);
    engine.remove_submodule(&at, PATH, &both).unwrap();
    assert!(!sub.exists());
}

/// A file or a link in the place of the submodule inside is on the list like any other: setting the whole folder aside is no
/// other write to it.
#[test]
fn what_stands_in_the_place_of_the_submodule_inside_goes_once_it_is_confirmed() {
    type Make = fn(&Path);
    let place = |t: &Twins| t.ours.join(PATH).join("deep/inner");
    let kinds: &[(&str, Make)] = &[
        ("a file", |at| std::fs::write(at, "mine\n").unwrap()),
        #[cfg(unix)]
        ("a link", |at| std::os::unix::fs::symlink("nowhere", at).unwrap()),
    ];
    for (what, make) in kinds {
        let t = twins("sub_remove_place", |_| {});
        clear(&place(&t));
        make(&place(&t));
        let none = &Default::default();
        refused(&t.ours, what, "without your consent: deep/inner", || {
            native().remove_submodule(&location(&t.ours), PATH, none)
        });
        native().remove_submodule(&location(&t.ours), PATH, &all_of(&t.ours, PATH)).unwrap();
        assert!(!t.ours.join(PATH).exists() && set_aside_in(&t.ours).is_empty(), "{what}");
    }
}

/// Each step that fails: everything is put back, byte for byte, and Git still works in the submodule and the one in it.
#[test]
fn a_step_that_fails_puts_everything_back() {
    for step in ["aside", "edit-0", "edit-1", "edit-2", "index"] {
        let t = twins("sub_remove_steps", |dir| write(&dir.join(PATH), "mine.txt", "mine\n"));
        let status = |dir: &Path| git_ok(dir, &["status", "--porcelain=v2"]);
        let hit = std::rc::Rc::new(std::cell::Cell::new(false));
        let (seen, name) = (hit.clone(), format!("submodule-remove:{step}"));
        let lost = all_of(&t.ours, PATH);
        refused(&t.ours, step, "not", || {
            set_failpoint(Some(Box::new(move |at| (at == name).then(|| seen.set(true)).map(|()| false))));
            let outcome = native().remove_submodule(&location(&t.ours), PATH, &lost);
            set_failpoint(None);
            outcome
        });
        assert!(hit.get(), "{step}: the step was not reached");
        assert_eq!(status(&t.ours.join(PATH)), "? mine.txt\n", "{step}");
        assert_eq!(status(&t.ours.join(PATH).join("deep/inner")), "", "{step}");
    }
}

/// Where the submodule's folder is while it is set aside.
fn set_aside_in(dir: &Path) -> Vec<PathBuf> {
    let found = std::fs::read_dir(dir.join(".git")).unwrap().map(|entry| entry.unwrap().path());
    found.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("sgd-removed-")).collect()
}

/// Removes `PATH`, of which all that is lost was confirmed (`confirmed` files, some of which may be gone again), while `meanwhile` runs at the step. It gets the folder
/// where it is at that moment.
fn remove_while(dir: &Path, confirmed: usize, step: &str, meanwhile: fn(&Path)) -> anyhow::Result<Vec<String>> {
    let gone_again = |n: &usize| dir.join(PATH).join(format!("gone-again-{n}.txt"));
    let others: Vec<PathBuf> =
        (all_of(dir, PATH).count()..confirmed).collect::<Vec<_>>().iter().map(gone_again).collect();
    others.iter().for_each(|file| std::fs::write(file, "x\n").unwrap());
    let lost = all_of(dir, PATH);
    assert_eq!(lost.count(), confirmed, "the premise");
    others.iter().for_each(|file| std::fs::remove_file(file).unwrap());
    let hit = std::rc::Rc::new(std::cell::Cell::new(false));
    let (seen, name, at) = (hit.clone(), format!("submodule-remove:{step}"), dir.to_path_buf());
    set_failpoint(Some(Box::new(move |now| {
        if now == name {
            seen.set(true);
            meanwhile(&set_aside_in(&at).pop().unwrap_or_else(|| at.join(PATH)));
        }
        None
    })));
    let outcome = native().remove_submodule(&location(dir), PATH, &lost);
    set_failpoint(None);
    assert!(hit.get(), "{step}: the step was not reached");
    outcome
}

/// A program that has a file open, or works in the folder, writes on after the folder was counted and set aside. Git 2.56.1
/// deletes such an edit without a word. Here the folder is counted again before the index is written: everything is put
/// back, and the answer names what is new.
#[test]
fn what_changes_while_the_folder_is_set_aside_is_named_and_kept() {
    type Edit = fn(&Path);
    let edits: [(&str, usize, &str, Edit); 9] = [
        ("a tracked file", 1, "consent: o.txt.", |sub| write(sub, "o.txt", "EDIT\n")),
        ("a new file", 1, "consent: folder/new.txt.", |sub| write(sub, "folder/new.txt", "EDIT\n")),
        ("another file than the confirmed one", 1, "consent: o.txt.", |sub| {
            std::fs::remove_file(sub.join("mine.txt")).unwrap();
            write(sub, "o.txt", "EDIT\n");
        }),
        ("fewer than were confirmed", 4, "consent: o.txt.", |sub| write(sub, "o.txt", "EDIT\n")),
        ("a file of the submodule inside", 1, "consent: deep/inner/i.txt.", |sub| {
            write(sub, "deep/inner/i.txt", "EDIT\n")
        }),
        ("a new file there", 1, "consent: deep/inner/new.txt.", |sub| write(sub, "deep/inner/new.txt", "EDIT\n")),
        ("a file in the place of the submodule inside", 1, "consent: deep/inner.", |sub| {
            std::fs::remove_dir_all(sub.join("deep/inner")).unwrap();
            write(sub, "deep/inner", "EDIT\n");
        }),
        ("a deleted file that is there again", 2, "consent: gone.txt.", |sub| write(sub, "gone.txt", "EDIT\n")),
        ("seven files", 1, "a4.txt, 2 more.", |sub| (0..7).for_each(|n| write(sub, &format!("a{n}.txt"), "EDIT\n"))),
    ];
    let mut failures = Vec::new();
    for (label, confirmed, word, edit) in edits {
        for step in ["aside", "edit-0", "edit-2", "index"] {
            let run = || {
                let t = twins("sub_remove_again", |dir| {
                    let sub = dir.join(PATH);
                    if label.starts_with("a deleted file") {
                        write(&sub, "gone.txt", "gone\n");
                        commit_all(&sub, T0 + 9);
                        std::fs::remove_file(sub.join("gone.txt")).unwrap();
                        git_ok(dir, &["add", PATH]);
                        git_dated_ok(dir, T0 + 10, &["commit", "-q", "-m", "more"]);
                    }
                    write(&sub, "mine.txt", "mine\n");
                });
                // (what a removal that changes nothing but the edit leaves)
                copy(&t.ours, &t.sb.path("right"));
                edit(&t.sb.path("right").join(PATH));
                let error = remove_while(&t.ours, confirmed, step, edit).expect_err("it was removed");
                let after = bytes(&t.ours);
                let right = bytes(&t.sb.path("right"));
                let is_new = |line: &&String| right.contains(line) || !line.starts_with(".git/objects/");
                assert_lines(&after.iter().filter(is_new).cloned().collect::<Vec<_>>(), &right, "not put back");
                let error = format!("{error:#}");
                assert!(error.contains(word) && error.contains("Nothing was changed"), "{error}");
                git_ok(&t.ours.join(PATH), &["status"]);
            };
            if let Err(cause) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                let why = cause.downcast_ref::<String>().cloned().unwrap_or_default();
                failures.push(format!("{label}, {step}: {}", why.chars().take(600).collect::<String>()));
            }
        }
    }
    assert!(failures.is_empty(), "{} cases failed:\n{}", failures.len(), failures.join("\n=====\n"));
}

/// The second count sees what the first one saw, whatever the folder holds: nothing is taken for new because its repository
/// says that the folder is elsewhere.
#[test]
fn a_folder_that_did_not_change_is_removed_whatever_it_holds() {
    type Step = fn(&Path);
    let cases: [(&str, Step); 8] = [
        ("edits in both, staged, deleted, untracked and ignored files", |sub| {
            write(sub, "o.txt", "edited\n");
            write(sub, "staged.txt", "staged\n");
            git_ok(sub, &["add", "staged.txt"]);
            write(sub, "folder/new.txt", "x\n");
            write(sub, "build.log", "x\n");
            std::fs::remove_file(sub.join("deep/inner/i.txt")).unwrap();
            write(sub, "deep/inner/new.txt", "x\n");
        }),
        ("another commit in the submodule inside", |sub| {
            write(sub, "deep/inner/new.txt", "x\n");
            commit_all(&sub.join("deep/inner"), T0 + 9);
        }),
        ("the submodule inside out of the index, its folder there", |sub| {
            git_ok(sub, &["rm", "-q", "--cached", "deep/inner"]);
        }),
        ("the submodule inside not checked out", |sub| {
            git_ok(sub, &["submodule", "--quiet", "deinit", "--force", "deep/inner"]);
            write(sub, "deep/inner/mine.txt", "x\n");
        }),
        ("the folder of the submodule inside gone", |sub| std::fs::remove_dir_all(sub.join("deep/inner")).unwrap()),
        ("a file that Git was told not to look at", |sub| {
            git_ok(sub, &["update-index", "--assume-unchanged", "o.txt"]);
            write(sub, "o.txt", "edited\n");
        }),
        ("rules in the repository and attributes in the folder", |sub| {
            let git_dir = PathBuf::from(git_ok(sub, &["rev-parse", "--absolute-git-dir"]).trim());
            write(&git_dir, "info/exclude", "*.tmp\n");
            write(sub, "a.tmp", "x\n");
            write(sub, ".gitattributes", "*.txt text eol=crlf\n");
            write(sub, "o.txt", "one\r\n");
        }),
        ("not checked out, with files in it", |sub| {
            let dir = sub.parent().unwrap().parent().unwrap();
            git_ok(dir, &["submodule", "--quiet", "deinit", "--force", PATH]);
            write(sub, "folder/mine.txt", "x\n");
        }),
    ];
    let mut failures = Vec::new();
    for (label, before) in cases {
        let t = twins("sub_remove_same", |dir| before(&dir.join(PATH)));
        match remove(&native(), &t.ours, PATH) {
            Ok(notes) if notes.is_empty() && !t.ours.join(PATH).exists() && set_aside_in(&t.ours).is_empty() => {}
            other => failures.push(format!("{label}: {other:?}")),
        }
    }
    assert!(failures.is_empty(), "{} cases failed:\n{}", failures.len(), failures.join("\n"));
}

/// An editor that saves by writing a new file and renaming it works with the path, so its file comes to the old place after
/// the folder was set aside. (Git 2.56.1 leaves such a file too, and its `git rm` then refuses with the rest gone.)
#[test]
fn what_is_put_at_the_old_path_meanwhile_is_never_deleted() {
    fn save(dir: &Path) {
        write(dir, "libs/one/o.txt.new", "EDIT\n");
        std::fs::rename(dir.join("libs/one/o.txt.new"), dir.join("libs/one/o.txt")).unwrap();
    }
    fn a_file(dir: &Path) {
        write(dir, PATH, "EDIT\n");
    }
    // the folder from the `.git/sgd-removed-...` that a step is given
    fn checkout(aside: &Path) -> &Path {
        aside.parent().unwrap().parent().unwrap()
    }
    type Edit = fn(&Path);
    let places: [(&str, &str, Edit, Edit); 2] = [
        (
            "a folder",
            "libs/one/o.txt",
            |aside| save(checkout(aside)),
            |aside| {
                save(checkout(aside));
                write(aside, "o.txt", "OPEN\n");
            },
        ),
        (
            "a file",
            PATH,
            |aside| a_file(checkout(aside)),
            |aside| {
                a_file(checkout(aside));
                write(aside, "o.txt", "OPEN\n");
            },
        ),
    ];
    for (label, file, alone, with_an_edit) in places {
        for step in ["edit-0", "index"] {
            // nothing else is new: the removal is done, and the file stays
            let t = twins("sub_remove_saved", |_| {});
            let notes = remove_while(&t.ours, 0, step, alone).unwrap();
            assert!(notes.len() == 1 && notes[0].contains("at libs/one again"), "{label}, {step}: {notes:?}");
            assert_eq!(std::fs::read_to_string(t.ours.join(file)).unwrap(), "EDIT\n", "{label}, {step}");
            assert!(set_aside_in(&t.ours).is_empty(), "{label}, {step}");
            assert_eq!(git_ok(&t.ours, &["ls-files", PATH]), "", "{label}, {step}");

            // the folder has an edit of its own, and cannot go back: both are whole, and the answer says where it is
            let t = twins("sub_remove_saved_both", |_| {});
            let index = git_ok(&t.ours, &["ls-files", "--stage"]);
            let settings = |dir: &Path| {
                [".git/config", ".gitmodules", ".git/modules/first/config"]
                    .map(|file| std::fs::read(dir.join(file)).unwrap())
            };
            let before = settings(&t.ours);
            let error = format!("{:#}", remove_while(&t.ours, 0, step, with_an_edit).unwrap_err());
            let aside = set_aside_in(&t.ours);
            assert_eq!(aside.len(), 1, "{label}, {step}: {error}");
            assert!(error.contains(aside[0].file_name().unwrap().to_str().unwrap()), "{label}, {step}: {error}");
            assert!(
                error.contains("consent: o.txt.") && error.contains("has put something"),
                "{label}, {step}: {error}"
            );
            assert!(!error.contains("Nothing was changed"), "{label}, {step}: {error}");
            assert_eq!(std::fs::read_to_string(t.ours.join(file)).unwrap(), "EDIT\n", "{label}, {step}");
            assert_eq!(std::fs::read_to_string(aside[0].join("o.txt")).unwrap(), "OPEN\n", "{label}, {step}");
            assert!(aside[0].join("deep/inner/i.txt").exists(), "{label}, {step}");
            assert_eq!(git_ok(&t.ours, &["ls-files", "--stage"]), index, "{label}, {step}");
            assert!(settings(&t.ours) == before, "{label}, {step}: the settings are not as they were");
        }
    }

    // an empty folder there is in nobody's way
    let t = twins("sub_remove_empty", |_| {});
    let error = remove_while(&t.ours, 0, "index", |aside| {
        std::fs::create_dir(checkout(aside).join(PATH)).unwrap();
        write(aside, "o.txt", "OPEN\n");
    });
    assert!(format!("{:#}", error.unwrap_err()).contains("Nothing was changed"));
    assert_eq!(std::fs::read_to_string(t.ours.join("libs/one/o.txt")).unwrap(), "OPEN\n");
    assert!(set_aside_in(&t.ours).is_empty());
}

/// What cannot be deleted at the end is a notice: the removal is done, and the next one deletes what is still there.
#[test]
fn a_folder_that_cannot_be_deleted_is_named_and_the_removal_is_done() {
    let t = twins("sub_remove_left", |_| {});
    by_git(&t.git, PATH);
    set_failpoint(Some(Box::new(|at| at.starts_with("remove-untracked:sgd-gone-submodule-").then_some(false))));
    let notes = native().remove_submodule(&location(&t.ours), PATH, &nothing());
    set_failpoint(None);
    let notes = notes.unwrap();
    assert!(notes.len() == 1 && !notes[0].contains("shows as untracked"), "{notes:?}");
    assert_eq!(git_ok(&t.ours, &["ls-files", "--stage"]), git_ok(&t.git, &["ls-files", "--stage"]));
    let left = std::fs::read_dir(t.ours.join(".git")).unwrap().map(|entry| entry.unwrap().path());
    let left: Vec<_> = left.filter(|path| path.to_string_lossy().contains("sgd-")).collect();
    assert_eq!(left.len(), 1);
    assert!(left[0].join("o.txt").exists() && notes[0].contains(left[0].file_name().unwrap().to_str().unwrap()));
    git_dated_ok(&t.ours, T0 + 20, &["commit", "-q", "-m", "one is gone"]);
    let next = native().remove_submodule(&location(&t.ours), "other", &nothing()).unwrap();
    assert_eq!((next, left[0].exists()), (Vec::new(), false));
}

/// The folder could not get the name that says that it is of no use, and could not be deleted either: the notice says that it
/// stays, and the next removal names it.
#[test]
fn a_folder_that_keeps_its_first_name_is_left_to_the_person() {
    for renames in [true, false] {
        let t = twins("sub_remove_no_name", |_| {});
        let steps = ["submodule-remove:gone", "remove-untracked:sgd-"];
        set_failpoint(Some(Box::new(move |at| {
            steps[usize::from(renames)..].iter().any(|step| at.starts_with(step)).then_some(false)
        })));
        let notes = native().remove_submodule(&location(&t.ours), PATH, &nothing());
        set_failpoint(None);
        let notes = notes.unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].contains("The next removal tries again"), renames, "{notes:?}");
        assert_eq!(notes[0].contains("the next removal only names it"), !renames, "{notes:?}");
        git_dated_ok(&t.ours, T0 + 20, &["commit", "-q", "-m", "one is gone"]);
        let next = native().remove_submodule(&location(&t.ours), "other", &nothing()).unwrap();
        assert_eq!(next.len(), usize::from(!renames), "{next:?}");
        let name = |path: &Path| path.file_name().unwrap().to_string_lossy().starts_with("sgd-");
        let left =
            std::fs::read_dir(t.ours.join(".git")).unwrap().filter(|entry| name(&entry.as_ref().unwrap().path()));
        assert_eq!(left.count(), usize::from(!renames));
    }
}

/// A program that dies in the last steps of a removal. Until the folder has the name that says that it is of no use it is only
/// named, by the next removal and by the list; after that both delete it.
#[test]
fn what_a_removal_that_died_at_its_end_leaves_is_deleted_only_when_it_was_final() {
    for (step, is_final) in [
        ("submodule-remove:index", false),
        ("submodule-remove:gone", false),
        ("remove-untracked:sgd-gone-submodule-", true),
        ("remove-untracked:entry:", true),
    ] {
        for by_the_list in [false, true] {
            let t = twins("sub_remove_died", |_| {});
            let at = location(&t.ours);
            set_failpoint(Some(Box::new(move |now| now.starts_with(step).then_some(true))));
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                native().remove_submodule(&at, PATH, &nothing()).map(|notes| assert!(notes.is_empty(), "{notes:?}"))
            }));
            set_failpoint(None);
            // (a deletion catches it, and says that it was not complete)
            assert!(outcome.is_err() || !matches!(outcome, Ok(Ok(()))), "{step}: it did not stop");
            let _ = std::fs::remove_file(t.ours.join(".git/index.lock"));
            let left = native().half_made_worktrees(&at).unwrap();
            let kind = if is_final { HalfMadeKind::Leftover } else { HalfMadeKind::Unproven };
            assert_eq!(left.iter().map(|left| left.kind).collect::<Vec<_>>(), [kind], "{step}");
            let folder = left[0].folder.clone().unwrap();
            // (a path can have the short name of a folder on Windows)
            let real = |path: &Path| std::fs::canonicalize(path).unwrap();
            assert_eq!(real(folder.parent().unwrap()), real(&t.ours.join(".git")), "{step}");
            if by_the_list {
                let done = native().remove_half_made_worktree(&at, &left[0].id, &Default::default(), true);
                match done {
                    Ok(notes) => assert!(is_final && notes.is_empty(), "{step}: {notes:?}"),
                    Err(error) => {
                        let is_it =
                            |why: &HalfMadeRefusal| matches!(why, HalfMadeRefusal::Unproven(at) if *at == folder);
                        assert!(!is_final && half_made_refusal(&error).is_some_and(is_it), "{step}: {error:#}");
                    }
                }
            } else {
                git_dated_ok(&t.ours, T0 + 20, &["commit", "-q", "--allow-empty", "-m", "one is gone"]);
                let Ok(notes) = native().remove_submodule(&at, "other", &nothing()) else {
                    // (stopped before the index: `.gitmodules` is changed, and Git asks for that first)
                    assert_eq!(step, "submodule-remove:index");
                    continue;
                };
                assert_eq!(notes.len(), usize::from(!is_final), "{step}: {notes:?}");
                assert!(
                    is_final || notes[0].contains(folder.file_name().unwrap().to_str().unwrap()),
                    "{step}: {notes:?}"
                );
            }
            assert_eq!(folder.exists(), !is_final, "{step}");
            assert!(is_final || folder.join("o.txt").exists(), "{step}");
        }
    }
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
    settings();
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
            clear(to);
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
            let outcome = native().remove_submodule(&location(&work), PATH, &nothing());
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
    let notes = native().remove_submodule(&location(&work), PATH, &nothing());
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
    clear(&place.0);
}

/// The digest of "hello\n", and the pointer to it.
const HELLO: &str = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";

fn hello_pointer() -> String {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{HELLO}\nsize 6\n")
}

/// A Git LFS file that nobody changed, whose content is in no store: Git and git-lfs call it clean, and it goes with the
/// folder. It counts as lost. One that the submodule's repository has, or that is only its pointer, does not.
#[test]
fn the_only_copy_of_a_git_lfs_content_counts_as_lost() {
    let t = twins("sub_remove_lfs", |_| {});
    let (engine, at, sub) = (native(), location(&t.ours), t.ours.join(PATH));
    let inner = sub.join("deep/inner");
    let clean = format!("filter.lfs.clean=printf '{}'", hello_pointer().replace('\n', "\\n"));
    for folder in [&inner, &sub] {
        write(folder, ".gitattributes", "*.bin filter=lfs -text\n");
        write(folder, "a.bin", &hello_pointer());
        write(folder, "pointer.bin", &hello_pointer());
        git_ok(folder, &["add", "."]);
        git_dated_ok(folder, T0 + 10, &["commit", "-q", "-m", "large"]);
        write(folder, "a.bin", "hello\n");
        // (as git-lfs leaves the index: the entry has the size of the content)
        git_ok(folder, &["-c", &clean, "add", "a.bin"]);
    }
    git_ok(&t.ours, &["add", "."]);
    git_dated_ok(&t.ours, T0 + 11, &["commit", "-q", "-m", "large"]);
    for folder in [&inner, &sub] {
        git_ok(folder, &["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
        let changes = engine.status(&location(folder)).unwrap().changes;
        assert!(changes.is_empty(), "the premise: nothing is changed: {changes:?}");
    }
    let count = || engine.count_lost_with_submodule(&at, PATH).unwrap();
    assert_eq!(count(), 2, "the submodule's own and the one inside");
    refused(&t.ours, "not confirmed", "consent: ", || engine.remove_submodule(&at, PATH, &nothing()));
    let object = |folder: &Path| {
        let git_dir = PathBuf::from(git_ok(folder, &["rev-parse", "--absolute-git-dir"]).trim());
        git_dir.join("lfs/objects").join(&HELLO[..2]).join(&HELLO[2..4]).join(HELLO)
    };
    // the same size, another content: that is none
    let own = object(&sub);
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "hullo\n").unwrap();
    assert_eq!(count(), 2);
    std::fs::write(&own, "hello\n").unwrap();
    assert_eq!(count(), 1);
    // a changed one is counted once
    write(&inner, "a.bin", "hallo\n");
    assert_eq!(count(), 1);
    write(&inner, "a.bin", "hello\n");
    // another store, which is not looked into: it cannot be told
    git_ok(&sub, &["config", "lfs.storage", "elsewhere"]);
    let error = format!("{:#}", engine.count_lost_with_submodule(&at, PATH).expect_err("not known"));
    assert!(error.contains("lfs.storage") && error.contains("a.bin"), "{error}");
    refused(&t.ours, "another store", "lfs.storage", || engine.remove_submodule(&at, PATH, &all_of(&t.ours, PATH)));
    git_ok(&sub, &["config", "--unset", "lfs.storage"]);
    engine.remove_submodule(&at, PATH, &all_of(&t.ours, PATH)).unwrap();
    assert!(!sub.exists());
    assert_eq!(std::fs::read_to_string(&own).unwrap(), "hello\n");
}

/// The rule that made the pointers can be gone while the files are still what it wrote: Git calls them unchanged, as it
/// compares their stat only. They count all the same, wherever they stand among many files.
#[test]
fn an_only_copy_counts_without_its_rule_and_among_many_files() {
    let t = twins("sub_remove_lfs_many", |_| {});
    let sub = t.ours.join(PATH);
    for file in 0..2_100 {
        write(&sub, &format!("many/{file:04}.txt"), &format!("{file}\n"));
    }
    let clean = format!("filter.lfs.clean=printf '{}'", hello_pointer().replace('\n', "\\n"));
    write(&sub, ".gitattributes", "*.bin filter=lfs -text\n");
    for name in ["a.bin", "many/1050.bin", "z.bin"] {
        write(&sub, name, "hello\n");
        // (older than the index: Git would read it again otherwise)
        let file = std::fs::File::options().write(true).open(sub.join(name)).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(T0 as u64)).unwrap();
    }
    git_ok(&sub, &["-c", &clean, "add", "."]);
    git_dated_ok(&sub, T0 + 10, &["commit", "-q", "-m", "large"]);
    git_ok(&sub, &["rm", "-q", ".gitattributes"]);
    git_dated_ok(&sub, T0 + 11, &["commit", "-q", "-m", "no rule"]);
    assert_eq!(git_ok(&sub, &["show", ":z.bin"]), hello_pointer(), "the premise");
    assert_eq!(git_ok(&sub, &["status", "--porcelain"]), "", "the premise: Git calls them unchanged");
    let lost = native().lost_with_submodule(&location(&t.ours), PATH).unwrap();
    assert_eq!((lost.changed, lost.large), (0, ["a.bin", "many/1050.bin", "z.bin"].map(String::from).to_vec()));
}

/// The size in a pointer is that of the object, which an extension of git-lfs (or a person who writes a pointer by hand)
/// makes another one than the file's. The file counts all the same, unless the store has the object whole. A file that is
/// the pointer does not, also with other line ends.
#[test]
fn an_only_copy_counts_whatever_size_its_pointer_names() {
    let t = twins("sub_remove_lfs_extension", |_| {});
    let (engine, at, sub) = (native(), location(&t.ours), t.ours.join(PATH));
    let object = b"what the extension made of it";
    // (the digest of `object`)
    let oid = "6a15fb2a2c52f47ab6e830f3661816e2102796a8829b6bb1f580ce7ff197b64b";
    let extension = format!("version https://git-lfs.github.com/spec/v1\next-0-zip sha256:{HELLO}\n");
    let extended = format!("{extension}oid sha256:{oid}\nsize {}\n", object.len());
    let wrong = hello_pointer().replace("size 6", "size 7");
    write(&sub, ".gitattributes", "*.bin filter=lfs -text\n*.crlf text eol=crlf\n");
    for (name, content, pointer) in
        [("extended.bin", "hello\n", &extended), ("wrong.bin", "hello\n", &wrong), ("p.crlf", "", &extended)]
    {
        let content = if content.is_empty() { pointer.replace('\n', "\r\n") } else { content.to_string() };
        write(&sub, name, &content);
        // (older than the index: Git would read it again otherwise)
        let file = std::fs::File::options().write(true).open(sub.join(name)).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(T0 as u64)).unwrap();
        let clean = format!("filter.lfs.clean=printf '{}'", pointer.replace('\n', "\\n"));
        git_ok(&sub, &["-c", &clean, "add", ".gitattributes", name]);
        assert_eq!(git_ok(&sub, &["show", &format!(":{name}")]), *pointer, "the premise");
    }
    git_dated_ok(&sub, T0 + 10, &["commit", "-q", "-m", "large"]);
    git_ok(&sub, &["rm", "-q", ".gitattributes"]);
    git_dated_ok(&sub, T0 + 11, &["commit", "-q", "-m", "no rule"]);
    assert_eq!(git_ok(&sub, &["status", "--porcelain"]), "", "the premise: Git calls them unchanged");
    let lost = || engine.lost_with_submodule(&at, PATH).unwrap().large;
    assert_eq!(lost(), ["extended.bin", "wrong.bin"]);
    refused(&t.ours, "not confirmed", "consent: extended.bin, wrong.bin.", || {
        engine.remove_submodule(&at, PATH, &nothing())
    });
    let git_dir = PathBuf::from(git_ok(&sub, &["rev-parse", "--absolute-git-dir"]).trim());
    let stored = git_dir.join("lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(oid);
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    std::fs::write(&stored, &object[1..]).unwrap();
    assert_eq!(lost(), ["extended.bin", "wrong.bin"], "an object that is cut off is none");
    std::fs::write(&stored, object).unwrap();
    assert_eq!(lost(), ["wrong.bin"]);
}

/// An LFS file with an extension cannot be compared here, and Git was told not to look at it: it is named, and counts once.
#[test]
fn a_file_that_is_named_as_lost_is_not_counted_as_unread_too() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let t = twins(&format!("sub_remove_lfs_once{}", flag.replace('-', "_")), |_| {});
        let sub = t.ours.join(PATH);
        let pointer = hello_pointer().replace("oid", &format!("ext-0-zip sha256:{}\noid", "1".repeat(64)));
        let clean = format!("filter.lfs.clean=printf '{}'", pointer.replace('\n', "\\n"));
        write(&sub, ".gitattributes", "*.bin filter=lfs -text\n");
        write(&sub, "a.bin", "hello\n");
        git_ok(&sub, &["-c", &clean, "add", "."]);
        git_dated_ok(&sub, T0 + 10, &["commit", "-q", "-m", "large"]);
        git_ok(&sub, &["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
        git_ok(&sub, &["config", "lfs.extension.zip.clean", "gzip -nc"]);
        git_ok(&sub, &["config", "lfs.extension.zip.smudge", "gzip -dc"]);
        git_ok(&sub, &["config", "lfs.extension.zip.priority", "0"]);
        git_ok(&sub, &["update-index", flag, "a.bin"]);
        let lost = || native().lost_with_submodule(&location(&t.ours), PATH).unwrap();
        assert_eq!((lost().changed, lost().large), (0, vec!["a.bin".to_string()]), "{flag}");
        write(&sub, "a.bin", "edited, longer\n");
        assert_eq!(lost().count(), 1, "{flag}: edited");
    }
}

/// An object of the store that is a link into the folder goes with the folder, and so does one of a store whose folder is
/// such a link: the content counts. In a submodule inside it is the outer folder that goes. A link to another place is a
/// store like any other.
#[cfg(unix)]
#[test]
fn a_store_that_leads_into_the_folder_has_nothing() {
    use std::os::unix::fs::symlink;
    let t = twins("sub_remove_lfs_links", |_| {});
    let sub = t.ours.join(PATH);
    let inner = sub.join("deep/inner");
    let clean = format!("filter.lfs.clean=printf '{}'", hello_pointer().replace('\n', "\\n"));
    write(&inner, ".gitattributes", "*.bin filter=lfs -text\n");
    write(&inner, "a.bin", "hello\n");
    git_ok(&inner, &["-c", &clean, "add", "."]);
    git_dated_ok(&inner, T0 + 10, &["commit", "-q", "-m", "large"]);
    git_ok(&inner, &["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
    let git_dir = PathBuf::from(git_ok(&inner, &["rev-parse", "--absolute-git-dir"]).trim());
    let store = git_dir.join("lfs/objects");
    let name = format!("{}/{}/{HELLO}", &HELLO[..2], &HELLO[2..4]);
    let lost = || native().lost_with_submodule(&location(&t.ours), PATH).unwrap().large;
    let named = ["deep/inner/a.bin"];
    assert_eq!(lost(), named, "no object");
    let object = store.join(&name);
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    // (`kept.log`: ignored, so that it does not count itself)
    write(&sub, "kept.log", "hello\n");
    for goes in [inner.join("a.bin"), sub.join("kept.log")] {
        symlink(&goes, &object).unwrap();
        assert_eq!(lost(), named, "a linked object");
        std::fs::remove_file(&object).unwrap();
    }
    std::fs::remove_dir_all(&store).unwrap();
    let (inside, away) = (sub.join("store.log"), t.sb.path("store"));
    for place in [&inside, &away] {
        write(place, &name, "hello\n");
        symlink(place, &store).unwrap();
        if place == &inside {
            assert_eq!(lost(), named, "a linked store");
        } else {
            assert_eq!(lost(), [""; 0], "a store at another place");
        }
        std::fs::remove_file(&store).unwrap();
    }
}

/// The question names them.
#[test]
fn what_is_lost_is_named() {
    let t = twins("sub_remove_lfs_named", |_| {});
    let inner = t.ours.join(PATH).join("deep/inner");
    write(&inner, ".gitattributes", "*.bin filter=lfs -text\n");
    write(&inner, "a.bin", &hello_pointer());
    git_ok(&inner, &["add", "."]);
    git_dated_ok(&inner, T0 + 10, &["commit", "-q", "-m", "large"]);
    write(&inner, "a.bin", "hello\n");
    let clean = format!("filter.lfs.clean=printf '{}'", hello_pointer().replace('\n', "\\n"));
    git_ok(&inner, &["-c", &clean, "add", "a.bin"]);
    git_ok(&inner, &["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
    write(&inner, "i.txt", "edited\n");
    let lost = native().lost_with_submodule(&location(&t.ours), PATH).unwrap();
    assert_eq!(lost.large, ["deep/inner/a.bin"]);
    // (`i.txt`, and the submodule that is at another commit)
    assert_eq!((lost.changed, lost.count()), (2, 3));
}

/// An edit made in the same step of the clock in which the file was recorded, of the same size: every number that the index
/// has of the file is the edited file's. Set by hand here, so that no clock decides. Git's status and ours show nothing; the
/// removal reads the files, because it deletes them.
#[test]
fn an_edit_that_no_time_tells_is_counted_and_kept() {
    let step = |file: &Path, index: &Path, content: &dyn Fn(&Path), old: bool| {
        content(file);
        if old {
            let time = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
            std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
        }
        // (an index without its repository is written as it is: no file is compared)
        let mut opened = git2::Index::open(index).unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        let mut entry = opened.get_path(Path::new(name), 0).unwrap();
        let meta = std::fs::symlink_metadata(file).unwrap();
        fn time(time: std::time::SystemTime) -> git2::IndexTime {
            let since = time.duration_since(std::time::UNIX_EPOCH).unwrap();
            git2::IndexTime::new(since.as_secs() as i32, since.subsec_nanos())
        }
        entry.mtime = time(meta.modified().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            entry.ctime = git2::IndexTime::new(meta.ctime() as i32, meta.ctime_nsec() as u32);
            (entry.dev, entry.ino) = (meta.dev() as u32, meta.ino() as u32);
            (entry.uid, entry.gid) = (meta.uid(), meta.gid());
        }
        #[cfg(windows)]
        {
            entry.ctime = time(meta.created().unwrap());
        }
        entry.file_size = meta.len() as u32;
        opened.add(&entry).unwrap();
        opened.write().unwrap();
        // (as some seconds later: an index of the same second is not trusted anyway)
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(index).unwrap().set_modified(later).unwrap();
    };
    let edit = |text: &'static str| move |file: &Path| std::fs::write(file, text).unwrap();
    for (name, folder, file, old) in [
        ("with its old time set again", PATH, "o.txt", true),
        ("with the time of the edit", PATH, "o.txt", false),
        ("in the submodule's own submodule", "libs/one/deep/inner", "i.txt", true),
    ] {
        let t = twins("sub_remove_step", |_| {});
        let (sub, engine, at) = (t.ours.join(folder), native(), location(&t.ours));
        let index = PathBuf::from(git_ok(&sub, &["rev-parse", "--absolute-git-dir"]).trim()).join("index");
        let text = if file == "o.txt" { "ONE\n" } else { "INNER\n" };
        step(&sub.join(file), &index, &edit(text), old);
        assert_eq!(git_ok(&sub, &["--no-optional-locks", "status", "--porcelain"]), "", "{name}: the premise, Git");
        assert!(engine.status(&location(&sub)).unwrap().changes.is_empty(), "{name}: the premise, ours");
        assert_eq!(engine.count_lost_with_submodule(&at, PATH).unwrap(), 1, "{name}");
        let word = format!("consent: {}.", Path::new(folder).strip_prefix(PATH).unwrap().join(file).display());
        refused(&t.ours, name, &word.replace('\\', "/"), || engine.remove_submodule(&at, PATH, &nothing()));
        assert_eq!(std::fs::read_to_string(sub.join(file)).unwrap(), text, "{name}");
        engine.remove_submodule(&at, PATH, &all_of(&t.ours, PATH)).unwrap();
        assert!(!sub.exists(), "{name}: confirmed");
    }

    // a file of Git LFS whose object is in the store
    let t = twins("sub_remove_step_lfs", |_| {});
    let (sub, engine, at) = (t.ours.join(PATH), native(), location(&t.ours));
    write(&sub, "a.bin", "hello\n");
    let clean = format!("filter.lfs.clean=printf '{}'", hello_pointer().replace('\n', "\\n"));
    write(&sub, ".gitattributes", "*.bin filter=lfs -text\n");
    git_ok(&sub, &["-c", &clean, "add", "."]);
    git_dated_ok(&sub, T0 + 10, &["commit", "-q", "-m", "large"]);
    let git_dir = PathBuf::from(git_ok(&sub, &["rev-parse", "--absolute-git-dir"]).trim());
    let stored = git_dir.join("lfs/objects").join(&HELLO[..2]).join(&HELLO[2..4]);
    std::fs::create_dir_all(&stored).unwrap();
    std::fs::write(stored.join(HELLO), "hello\n").unwrap();
    git_ok(&t.ours, &["add", PATH]);
    git_dated_ok(&t.ours, T0 + 11, &["commit", "-q", "-m", "large"]);
    assert_eq!(engine.count_lost_with_submodule(&at, PATH).unwrap(), 0, "Git LFS: the content is in the store");
    step(&sub.join("a.bin"), &git_dir.join("index"), &edit("HELLO\n"), true);
    assert!(engine.status(&location(&sub)).unwrap().changes.is_empty(), "Git LFS: the premise");
    assert_eq!(engine.count_lost_with_submodule(&at, PATH).unwrap(), 1, "Git LFS");
    refused(&t.ours, "Git LFS", "consent: a.bin.", || engine.remove_submodule(&at, PATH, &nothing()));
    // and one that is edited while the folder is set aside
    write(&sub, "a.bin", "hello\n");
    let error = remove_while(&t.ours, 0, "index", |sub| write(sub, "a.bin", "HELLO\n")).unwrap_err();
    assert!(format!("{error:#}").contains("consent: a.bin."), "Git LFS: {error:#}");
    assert_eq!(std::fs::read_to_string(sub.join("a.bin")).unwrap(), "HELLO\n", "Git LFS");
    write(&sub, "a.bin", "hello\n");
    assert_eq!(engine.remove_submodule(&at, PATH, &nothing()).unwrap(), Vec::<String>::new(), "Git LFS");
}

/// On Windows the listing of a folder learns late of a change that was made through another name of the file (a hard link), or by
/// a program that still has it open, and the status with it. The removal reads the files, so it counts both, and keeps them until
/// they are confirmed. (The status itself: `native_refresh.rs`.)
#[test]
fn a_change_that_the_listing_learns_late_is_counted_and_kept() {
    use std::io::Write as _;
    for (name, is_open) in [("through a hard link", false), ("by a program that has it open", true)] {
        let t = twins("sub_remove_late", |_| {});
        let (sub, engine, at) = (t.ours.join(PATH), native(), location(&t.ours));
        let (file, other_name) = (sub.join("o.txt"), t.ours.join("..").join("other-name"));
        std::fs::hard_link(&file, &other_name).unwrap();
        git_try(&sub, &["status"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let mut open = None;
        if is_open {
            let opened = open.insert(std::fs::File::options().write(true).open(&file).unwrap());
            opened.write_all(b"one, and more\n").unwrap();
        } else {
            std::fs::write(&other_name, "one, and more\n").unwrap();
        }
        // (first of all, before anything opens the file by its own name)
        assert_eq!(engine.count_lost_with_submodule(&at, PATH).unwrap(), 1, "{name}");
        refused(&t.ours, name, "consent: o.txt.", || engine.remove_submodule(&at, PATH, &nothing()));
        drop(open);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one, and more\n", "{name}");
        engine.remove_submodule(&at, PATH, &all_of(&t.ours, PATH)).unwrap();
        assert!(!sub.exists(), "{name}: confirmed");
        std::fs::remove_file(&other_name).unwrap();
    }
}
