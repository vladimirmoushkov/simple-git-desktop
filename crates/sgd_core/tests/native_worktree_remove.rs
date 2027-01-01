//! `git worktree remove` without Git (`Git::remove_worktree_with`) against Git as the oracle: two copies of one
//! disposable repository, the same calls in each, and after every call the whole Git folder and every working folder
//! compared. Where this engine deliberately does better than Git (it never follows a junction, a folder that was
//! deleted only in part keeps its registration) the test says so and checks the safe answer instead.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "native_local_writes/support.rs"]
mod support;

use dump::dump;
use sgd_core::{GitError, Worktree, unsupported};
use std::path::{Path, PathBuf};
use support::*;

#[derive(Debug, PartialEq, Eq, Clone)]
enum Outcome {
    Done,
    Failed(i32, String),
    Refused(String),
    Partial(String),
}

struct Sides {
    _sb: Sandbox,
    git: PathBuf,
    native: PathBuf,
    git_root: PathBuf,
    native_root: PathBuf,
}

fn recipe(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, "a.txt", "a\n");
    write(dir, "sub/deep/b.txt", "b\n");
    write(dir, "sp ace/ü.txt", "u\n");
    write(dir, ".gitignore", "ign/\n*.log\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
}

/// Two copies of one repository with the worktrees `folders` (each on a branch of its own), made by Git on both sides.
fn sides(name: &str, folders: &[&str]) -> Sides {
    let sb = Sandbox::new(name);
    let git_root = sb.path("git");
    let native_root = sb.path("native");
    let (git, native) = (git_root.join("repo"), native_root.join("repo"));
    recipe(&git);
    recipe(&native);
    for (repo, root) in [(&git, &git_root), (&native, &native_root)] {
        for (n, folder) in folders.iter().enumerate() {
            let path = root.join(folder).display().to_string();
            git_ok(repo, &["worktree", "add", "-q", "-b", &format!("br{n}"), "--", &path]);
        }
    }
    Sides { _sb: sb, git, native, git_root, native_root }
}

/// The same change to both sides' folders.
fn both(s: &Sides, change: impl Fn(&Path)) {
    change(&s.git_root);
    change(&s.native_root);
}

fn strip_noise(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|l| !(l.starts_with("hint:") || l.starts_with("warning:") || l.starts_with("Preparing")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn git_side(s: &Sides, folder: &str, force: u8) -> Outcome {
    let path = s.git_root.join(folder).display().to_string();
    let mut args = vec!["worktree", "remove"];
    args.extend(std::iter::repeat_n("--force", force as usize));
    args.push("--");
    args.push(&path);
    let out = git_try(&s.git, &args);
    if out.ok() {
        Outcome::Done
    } else {
        Outcome::Failed(out.code, dump::normalise(&strip_noise(&out.stderr), &s.git_root).replace('\\', "/"))
    }
}

fn worktree_of(git: &sgd_core::Git, repo: &Path, path: &Path) -> Worktree {
    let location = location(repo);
    let wanted = comparable(path);
    git.worktrees(&location).unwrap().into_iter().find(|w| comparable(&w.path) == wanted).unwrap_or_else(|| Worktree {
        path: path.to_path_buf(),
        head: None,
        branch: None,
        is_main: false,
        is_bare: false,
        is_detached: false,
        is_locked: false,
        lock_reason: None,
        is_prunable: false,
        prune_reason: None,
        removal_pending: false,
    })
}

fn comparable(path: &Path) -> String {
    let resolved = match (path.parent().and_then(|parent| parent.canonicalize().ok()), path.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    };
    let text = resolved.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/").to_lowercase()
}

fn native_side(s: &Sides, folder: &str, force: u8) -> Outcome {
    let git = native();
    let location = location(&s.native);
    let worktree = worktree_of(&git, &s.native, &s.native_root.join(folder));
    outcome_of(git.remove_worktree_with(&location, &worktree, force), s)
}

fn outcome_of(result: anyhow::Result<()>, s: &Sides) -> Outcome {
    match result {
        Ok(()) => Outcome::Done,
        Err(error) => {
            if let Some(refusal) = unsupported(&error) {
                return Outcome::Refused(format!("{refusal:?}"));
            }
            if let Some(partial) = sgd_core::native_write::partial_write(&error) {
                return Outcome::Partial(partial.to_string());
            }
            match error.downcast_ref::<GitError>() {
                Some(e) => Outcome::Failed(
                    e.exit_code,
                    dump::normalise(&strip_noise(&e.message), &s.native_root).replace('\\', "/"),
                ),
                None => panic!("an error that is neither Git's nor a refusal: {error:#}"),
            }
        }
    }
}

fn compare_folders(s: &Sides, context: &str) {
    let (g, n) = (dump(&s.git, &s.git_root), dump(&s.native, &s.native_root));
    if g != n {
        let g_lines: Vec<&str> = g.lines().collect();
        let n_lines: Vec<&str> = n.lines().collect();
        let first =
            g_lines.iter().zip(n_lines.iter()).position(|(a, b)| a != b).unwrap_or(g_lines.len().min(n_lines.len()));
        let from = first.saturating_sub(3);
        panic!(
            "folders differ after {context}\n--- git (from line {from})\n{}\n--- native\n{}",
            g_lines[from..(first + 12).min(g_lines.len())].join("\n"),
            n_lines[from..(first + 12).min(n_lines.len())].join("\n")
        );
    }
}

/// The same removal in both, then outcomes and folders compared.
fn remove_both(s: &Sides, folder: &str, force: u8, label: &str) -> Outcome {
    let expected = git_side(s, folder, force);
    let actual = native_side(s, folder, force);
    let context = format!("{label}: remove {folder} (force {force})");
    // Git 2.56 numbers a folder where the `.git` file should be 10 (earlier Git: 2); this engine says 10, the newest
    let older = |outcome: &Outcome| match outcome {
        Outcome::Failed(128, text) => {
            Outcome::Failed(128, text.replace("is not a .git file, error code 10", "is not a .git file, error code 2"))
        }
        other => other.clone(),
    };
    if folder.ends_with("isdir") {
        assert!(
            matches!(&actual, Outcome::Failed(128, text) if text.contains("error code 10")),
            "{context}: {actual:?}"
        );
    }
    // To Git's sentence about changes ours adds one: a person has to know that nothing is gone.
    let wanted = match older(&expected) {
        Outcome::Failed(128, text)
            if text.ends_with("contains modified or untracked files, use --force to delete it") =>
        {
            Outcome::Failed(128, format!("{text}\nNothing was deleted."))
        }
        other => other,
    };
    assert_eq!(older(&actual), wanted, "outcome of {context}");
    compare_folders(s, &context);
    actual
}

fn append(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    let mut old = std::fs::read_to_string(&path).unwrap_or_default();
    old.push_str(text);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, old).unwrap();
}

// ---------------------------------------------------------------------------------------------------- the basics

#[test]
fn a_clean_worktree_is_removed_as_git_removes_it() {
    let s = sides("rm_clean", &["wts/one", "wts/two", "wts/three"]);
    assert_eq!(remove_both(&s, "wts/one", 0, "clean"), Outcome::Done);
    // the folder the worktrees were in stays, as with Git; the second and third go too, and `.git/worktrees` with them
    assert_eq!(remove_both(&s, "wts/two", 0, "second"), Outcome::Done);
    assert_eq!(remove_both(&s, "wts/three", 0, "last"), Outcome::Done);
    assert!(!s.native.join(".git").join("worktrees").exists());
}

#[test]
fn ignored_files_empty_folders_and_deleted_folders_go_with_a_clean_worktree() {
    let s = sides("rm_ignored", &["wts/one"]);
    both(&s, |root| {
        append(root, "wts/one/ign/deep/f.txt", "ignored\n");
        append(root, "wts/one/k.log", "log\n");
        append(root, "wts/one/sub/deep/also.log", "log\n");
        std::fs::create_dir_all(root.join("wts/one/empty/inner")).unwrap();
    });
    assert_eq!(remove_both(&s, "wts/one", 0, "ignored"), Outcome::Done);
}

/// A `.gitignore` outside the sparse checkout still says which files are ignored, so whether a removal without force
/// may delete them: an ignored one goes with the worktree, and one that it takes back from the top `.gitignore`
/// (`!keep.log`) or does not name stops the removal.
#[test]
fn the_rules_outside_a_sparse_checkout_say_what_a_removal_may_delete() {
    let folders = ["wts/ignored", "wts/kept", "wts/new", "wts/nofolder"];
    let sb = Sandbox::new("rm_sparse");
    let (git_root, native_root) = (sb.path("git"), sb.path("native"));
    let (git, native) = (git_root.join("repo"), native_root.join("repo"));
    for (repo, root) in [(&git, &git_root), (&native, &native_root)] {
        recipe(repo);
        write(repo, "w/.gitignore", "*.key\n!keep.log\n");
        write(repo, "w/f.txt", "f\n");
        git_ok(repo, &["add", "."]);
        git_dated_ok(repo, T0 + 1, &["commit", "-q", "-m", "rules"]);
        for (n, folder) in folders.iter().enumerate() {
            let path = root.join(folder);
            git_ok(repo, &["worktree", "add", "-q", "-b", &format!("br{n}"), "--", &path.display().to_string()]);
            git_ok(&path, &["sparse-checkout", "set", "--no-cone", "/*", "!/w/"]);
            assert!(!path.join("w").exists(), "the fixture leaves the folder out");
        }
    }
    let s = Sides { _sb: sb, git, native, git_root, native_root };
    both(&s, |root| {
        append(root, "wts/ignored/w/secret.key", "ignored\n");
        append(root, "wts/kept/w/keep.log", "not ignored\n");
        append(root, "wts/new/w/new.txt", "not ignored\n");
    });
    assert_eq!(remove_both(&s, "wts/nofolder", 0, "nothing there"), Outcome::Done);
    assert_eq!(remove_both(&s, "wts/ignored", 0, "ignored"), Outcome::Done);
    for (folder, file) in [("wts/kept", "w/keep.log"), ("wts/new", "w/new.txt")] {
        let outcome = remove_both(&s, folder, 0, "not ignored");
        assert!(matches!(&outcome, Outcome::Failed(128, _)), "{outcome:?}");
        assert!(s.native_root.join(folder).join(file).exists(), "{file} is still there");
        assert_eq!(remove_both(&s, folder, 1, "forced"), Outcome::Done);
    }
}

#[test]
fn a_worktree_with_changes_is_refused_and_forced_away_as_git_does() {
    let s = sides("rm_dirty", &["wts/untracked", "wts/modified", "wts/staged", "wts/deleted", "wts/typechange"]);
    both(&s, |root| {
        append(root, "wts/untracked/u.txt", "u\n");
        append(root, "wts/modified/a.txt", "more\n");
        append(root, "wts/staged/new.txt", "n\n");
        std::fs::remove_file(root.join("wts/deleted/a.txt")).unwrap();
        append(root, "wts/typechange/ign/x.log", "ignored only\n");
    });
    git_ok(&s.git_root.join("wts/staged"), &["add", "new.txt"]);
    git_ok(&s.native_root.join("wts/staged"), &["add", "new.txt"]);
    for folder in ["wts/untracked", "wts/modified", "wts/staged", "wts/deleted"] {
        let outcome = remove_both(&s, folder, 0, "refused");
        assert!(
            matches!(&outcome, Outcome::Failed(128, text) if text.contains("contains modified or untracked files, use --force to delete it")),
            "{outcome:?}"
        );
        assert!(s.native_root.join(folder).exists());
    }
    // only an ignored file: clean
    assert_eq!(remove_both(&s, "wts/typechange", 0, "ignored only"), Outcome::Done);
    // forced, once: everything goes
    for folder in ["wts/untracked", "wts/modified", "wts/staged", "wts/deleted"] {
        assert_eq!(remove_both(&s, folder, 1, "forced"), Outcome::Done);
    }
}

#[test]
fn a_merge_in_progress_is_unclean() {
    let s = sides("rm_merge", &["wts/conflict"]);
    // a conflict in the worktree: both sides, the same branches
    for (repo, root) in [(&s.git, &s.git_root), (&s.native, &s.native_root)] {
        let wt = root.join("wts/conflict");
        write(&wt, "a.txt", "side one\n");
        git_dated_ok(&wt, T0 + 1, &["commit", "-qam", "side one"]);
        write(repo, "a.txt", "side two\n");
        git_dated_ok(repo, T0 + 2, &["commit", "-qam", "side two"]);
        let _ = git_try(&wt, &["merge", "main"]);
    }
    let outcome = remove_both(&s, "wts/conflict", 0, "conflict");
    assert!(matches!(outcome, Outcome::Failed(128, _)), "{outcome:?}");
    assert_eq!(remove_both(&s, "wts/conflict", 1, "conflict forced"), Outcome::Done);
}

#[test]
fn a_main_a_missing_and_a_locked_worktree_are_refused_as_git_refuses_them() {
    let s = sides("rm_refusals", &["wts/locked", "wts/reason", "wts/gone", "wts/lockedgone", "wts/away"]);
    // not a worktree, and the main one (named as a linked one: the app never does, the engine still answers as Git)
    let outcome = remove_both(&s, "nowhere", 0, "not a worktree");
    assert!(matches!(&outcome, Outcome::Failed(128, text) if text.contains("is not a working tree")), "{outcome:?}");
    let (expected, actual) = {
        let path = s.git.display().to_string();
        let out = git_try(&s.git, &["worktree", "remove", "--", &path]);
        let git = native();
        let mut tree = worktree_of(&git, &s.native, &s.native);
        tree.is_main = false;
        let result = git.remove_worktree_with(&location(&s.native), &tree, 0);
        (
            Outcome::Failed(out.code, dump::normalise(&strip_noise(&out.stderr), &s.git_root).replace('\\', "/")),
            outcome_of(result, &s),
        )
    };
    assert_eq!(actual, expected, "the main worktree");
    compare_folders(&s, "main");
    // locked, with and without a reason: refused by 0 and by 1, removed by 2
    for (repo, root) in [(&s.git, &s.git_root), (&s.native, &s.native_root)] {
        git_ok(repo, &["worktree", "lock", "--", &root.join("wts/locked").display().to_string()]);
        git_ok(
            repo,
            &["worktree", "lock", "--reason", "because", "--", &root.join("wts/reason").display().to_string()],
        );
    }
    for force in [0, 1] {
        for folder in ["wts/locked", "wts/reason"] {
            let outcome = remove_both(&s, folder, force, "locked");
            assert!(
                matches!(&outcome, Outcome::Failed(128, text) if text.contains("cannot remove a locked working tree")),
                "{outcome:?}"
            );
        }
    }
    for folder in ["wts/locked", "wts/reason"] {
        assert_eq!(remove_both(&s, folder, 2, "locked, forced twice"), Outcome::Done);
    }
    // a folder that is gone: the registration goes (and a locked one is refused like any locked one), and that of another
    // worktree whose folder is not there now, say on a drive that is not connected, stays
    both(&s, |root| {
        for folder in ["wts/gone", "wts/lockedgone", "wts/away"] {
            std::fs::remove_dir_all(root.join(folder)).unwrap();
        }
    });
    for (repo, root) in [(&s.git, &s.git_root), (&s.native, &s.native_root)] {
        git_ok(repo, &["worktree", "lock", "--", &root.join("wts/lockedgone").display().to_string()]);
    }
    assert_eq!(remove_both(&s, "wts/gone", 0, "missing folder"), Outcome::Done);
    let outcome = remove_both(&s, "wts/lockedgone", 0, "locked and missing");
    assert!(matches!(outcome, Outcome::Failed(128, _)), "{outcome:?}");
    assert_eq!(remove_both(&s, "wts/lockedgone", 2, "locked and missing, forced twice"), Outcome::Done);
    assert!(s.native.join(".git/worktrees/away/HEAD").exists(), "the worktree that is away was dropped");
}

#[test]
fn a_worktree_whose_git_file_is_not_what_it_says_is_not_removed() {
    let s = sides("rm_validation", &["wts/nofile", "wts/isdir", "wts/garbage", "wts/other", "wts/target"]);
    both(&s, |root| {
        std::fs::remove_file(root.join("wts/nofile/.git")).unwrap();
        std::fs::remove_file(root.join("wts/isdir/.git")).unwrap();
        std::fs::create_dir(root.join("wts/isdir/.git")).unwrap();
        std::fs::write(root.join("wts/garbage/.git"), "garbage\n").unwrap();
        // points at another worktree's registration
        let other = root.join("repo/.git/worktrees/target").display().to_string().replace('\\', "/");
        std::fs::write(root.join("wts/other/.git"), format!("gitdir: {other}\n")).unwrap();
    });
    for folder in ["wts/nofile", "wts/isdir", "wts/garbage", "wts/other"] {
        for force in [0, 1] {
            let outcome = remove_both(&s, folder, force, "validation");
            assert!(
                matches!(&outcome, Outcome::Failed(128, text) if text.contains("validation failed, cannot remove working tree")),
                "{folder}: {outcome:?}"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------------- submodules

fn add_submodule(repo: &Path, source: &Path) {
    git_ok(
        repo,
        &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &source.display().to_string(), "libs/s"],
    );
    git_dated_ok(repo, T0 + 1, &["commit", "-q", "-m", "add the submodule"]);
}

fn make_source(sb: &Sandbox) -> PathBuf {
    let source = sb.path("subsrc");
    recipe(&source);
    source
}

#[test]
fn a_worktree_with_a_checked_out_submodule_needs_force_and_one_without_does_not() {
    let sb = Sandbox::new("rm_submodule");
    let source = make_source(&sb);
    let git_root = sb.path("git");
    let native_root = sb.path("native");
    let (git, native) = (git_root.join("repo"), native_root.join("repo"));
    recipe(&git);
    recipe(&native);
    add_submodule(&git, &source);
    add_submodule(&native, &source);
    for (repo, root) in [(&git, &git_root), (&native, &native_root)] {
        for folder in ["wts/plain", "wts/populated", "wts/populated2"] {
            let path = root.join(folder).display().to_string();
            git_ok(repo, &["worktree", "add", "-q", "--detach", "--", &path]);
        }
        for folder in ["wts/populated", "wts/populated2"] {
            git_ok(&root.join(folder), &["-c", "protocol.file.allow=always", "submodule", "update", "-q", "--init"]);
        }
    }
    let s = Sides { _sb: sb, git, native, git_root, native_root };
    // the submodule is not checked out: as for any clean worktree
    assert_eq!(remove_both(&s, "wts/plain", 0, "uninitialised submodule"), Outcome::Done);
    // checked out: refused with and without changes; one forced away
    let outcome = remove_both(&s, "wts/populated", 0, "populated submodule");
    assert!(
        matches!(&outcome, Outcome::Failed(128, text) if text.contains("working trees containing submodules cannot be moved or removed")),
        "{outcome:?}"
    );
    assert_eq!(remove_both(&s, "wts/populated", 1, "populated submodule, forced"), Outcome::Done);
    // and the kept `modules` of a worktree that was deinitialised
    both(&s, |root| {
        std::fs::remove_dir_all(root.join("wts/populated2/libs/s")).unwrap();
        std::fs::create_dir(root.join("wts/populated2/libs/s")).unwrap();
    });
    let outcome = remove_both(&s, "wts/populated2", 0, "modules kept");
    assert!(matches!(outcome, Outcome::Failed(128, _)), "{outcome:?}");
}

// ---------------------------------------------------------------------------------------------------- links

#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link.display().to_string().replace('/', "\\"),
            &target.display().to_string().replace('/', "\\"),
        ])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

/// A junction inside a worktree. Git for Windows follows it and deletes what it points to; this engine removes the
/// junction and never follows it, with and without `--force`, so the folder the junction pointed to is whole.
#[cfg(windows)]
#[test]
fn a_junction_inside_a_worktree_is_removed_as_a_link_and_what_it_points_to_is_kept() {
    let s = sides("rm_junction", &["wts/ignored", "wts/forced"]);
    let outside = s._sb.path("outside");
    std::fs::create_dir_all(outside.join("deep")).unwrap();
    std::fs::write(outside.join("keep.txt"), "keep\n").unwrap();
    std::fs::write(outside.join("deep/keep2.txt"), "keep\n").unwrap();
    // an ignored junction (`ign/` in the rules): the status of this engine does not read through it, and a removal
    // without force takes it out as a link, never followed. A junction that holds `node_modules` must not block the
    // removal for ever.
    junction(&s.native_root.join("wts/ignored/ign"), &outside);
    junction(&s.native_root.join("wts/forced/jn"), &outside);
    assert_eq!(native_side(&s, "wts/ignored", 0), Outcome::Done);
    assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap(), "keep\n");
    assert!(outside.join("deep/keep2.txt").exists());
    assert!(!s.native_root.join("wts/ignored").exists());
    // untracked: refused without force (Git refuses too), removed with it
    let outcome = native_side(&s, "wts/forced", 0);
    assert!(
        matches!(&outcome, Outcome::Failed(128, text) if text.contains("contains modified or untracked files") )
            || matches!(outcome, Outcome::Refused(_)),
        "{outcome:?}"
    );
    assert_eq!(native_side(&s, "wts/forced", 1), Outcome::Done);
    assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap(), "keep\n");
    assert!(outside.join("deep/keep2.txt").exists());
    assert!(!s.native_root.join("wts/forced").exists());
}

/// The folder of the worktree reached through a junction in its path: removed (it is a real folder), and a junction
/// as the worktree's own folder is refused, with nothing changed.
#[cfg(windows)]
#[test]
fn a_worktree_reached_through_a_junction_is_removed_and_one_that_is_a_junction_is_refused() {
    let s = sides("rm_junction_parent", &["real/one", "real/two"]);
    let link = s._sb.path("native/linked");
    junction(&link, &s.native_root.join("real"));
    // the worktree is registered under its real path; asking by the path through the junction finds it
    let git = native();
    let location = location(&s.native);
    let mut tree = worktree_of(&git, &s.native, &s.native_root.join("real/one"));
    tree.path = link.join("one");
    git.remove_worktree_with(&location, &tree, 0).expect("removed through the junction");
    assert!(!s.native_root.join("real/one").exists());

    // the worktree's own folder replaced by a junction to a folder with a copy of its files
    let copy = s._sb.path("copy");
    std::fs::rename(s.native_root.join("real/two"), &copy).unwrap();
    junction(&s.native_root.join("real/two"), &copy);
    let tree = worktree_of(&git, &s.native, &s.native_root.join("real/two"));
    let error = git.remove_worktree_with(&location, &tree, 1).expect_err("a junction as the worktree's folder");
    assert!(unsupported(&error).is_some(), "{error:#}");
    assert!(copy.join("a.txt").exists(), "what the junction points to was touched");
    assert!(s.native.join(".git/worktrees/two").exists(), "the registration is gone");
}

// ---------------------------------------------------------------------------------------------------- stops

/// Every step where a removal can stop, and what must hold afterwards: whatever is gone from the folder was committed,
/// what the person added is still there, the worktree is registered whenever its folder is (never a folder with tracked
/// files and no registration), and a second removal finishes.
fn steps(force: u8) -> Vec<&'static str> {
    if force == 0 {
        vec![
            "worktree-remove:checked",
            "worktree-remove:guarded",
            "worktree-remove:proved",
            "worktree-remove:ignored-gone",
            "worktree:removals",
            "worktree:writes",
            "worktree-remove:files-gone",
            "worktree-remove:leftovers-gone",
            "worktree-remove:folder-gone",
            "worktree-remove:registration",
        ]
    } else {
        vec![
            "worktree-remove:checked",
            "worktree-remove:contents",
            "worktree-remove:contents-gone",
            "worktree-remove:folder-gone",
            "worktree-remove:registration",
        ]
    }
}

fn committed() -> Vec<(&'static str, &'static str)> {
    vec![("a.txt", "a\n"), ("sub/deep/b.txt", "b\n"), ("sp ace/ü.txt", "u\n"), (".gitignore", "ign/\n*.log\n")]
}

fn nothing_lost(s: &Sides, folder: &str, step: &str, how: &str, kept: &[(&str, &str)]) {
    let wt = s.native_root.join(folder);
    let admin_exists = s.native.join(".git/worktrees").exists()
        && std::fs::read_dir(s.native.join(".git/worktrees")).map(|mut e| e.next().is_some()).unwrap_or(false);
    if wt.exists() {
        assert!(admin_exists, "{how} at {step}: the folder is there without a registration");
        for (path, text) in committed() {
            if let Ok(now) = std::fs::read_to_string(wt.join(path)) {
                assert_eq!(now, text, "{how} at {step}: {path} changed");
            }
        }
    }
    for (path, text) in kept {
        assert_eq!(
            std::fs::read_to_string(wt.join(path)).unwrap_or_default(),
            *text,
            "{how} at {step}: {path} of the person is lost"
        );
    }
}

fn stop_test(force: u8, died: bool) {
    let how = if died { "death" } else { "failure" };
    for step in steps(force) {
        let s = sides(&format!("rm_stop_{force}_{how}_{}", step.replace([':', '-'], "_")), &["wts/one"]);
        // what the person has in the folder: an ignored file always; with force also a change and an untracked file
        both(&s, |root| append(root, "wts/one/ign/f.txt", "ignored\n"));
        let mut kept: Vec<(&str, &str)> = Vec::new();
        if force > 0 {
            both(&s, |root| {
                append(root, "wts/one/mine.txt", "mine\n");
            });
        }
        let name = step.to_string();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |at| if at == name { Some(died) } else { None })));
        let git = native();
        let location = location(&s.native);
        let worktree = worktree_of(&git, &s.native, &s.native_root.join("wts/one"));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            git.remove_worktree_with(&location, &worktree, force)
        }));
        sgd_core::native_write::set_failpoint(None);
        match result {
            Ok(Err(_)) if !died => {}
            Err(_) if died => {}
            other => panic!("{how} at {step}: {:?}", other.map(|r| r.map_err(|e| format!("{e:#}")))),
        }
        // with force, the person's untracked file is gone only when the whole contents went (the step after it)
        if force > 0 && matches!(step, "worktree-remove:checked" | "worktree-remove:contents") {
            kept.push(("mine.txt", "mine\n"));
        }
        nothing_lost(&s, "wts/one", step, how, &kept);
        // a second removal finishes
        let again = git.remove_worktree_with(&location, &worktree, force);
        assert!(again.is_ok(), "{how} at {step}: the second removal: {:?}", again.map_err(|e| format!("{e:#}")));
        assert!(!s.native_root.join("wts/one").exists(), "{how} at {step}: the folder is still there");
        assert!(!s.native.join(".git/worktrees").exists(), "{how} at {step}: the registration is still there");
    }
}

#[test]
fn a_removal_that_fails_at_any_step_loses_nothing_and_can_be_finished() {
    stop_test(0, false);
    stop_test(1, false);
}

#[test]
fn a_removal_that_dies_at_any_step_loses_nothing_and_can_be_finished() {
    stop_test(0, true);
    stop_test(1, true);
}

/// A file the person writes after the checks and before the files go: a change to a tracked file is kept (the
/// writer's proof refuses), and a new file that no rule ignores is kept and named; the worktree stays registered.
#[test]
fn what_the_person_writes_during_the_removal_is_never_deleted() {
    // after the checks: a tracked file changes, and a new file appears
    let s = sides("rm_race_before", &["wts/one"]);
    let root = s.native_root.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree-remove:checked" {
            append(&root, "wts/one/a.txt", "changed in between\n");
            append(&root, "wts/one/late.txt", "late\n");
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(matches!(outcome, Outcome::Failed(..) | Outcome::Refused(_)), "{outcome:?}");
    let wt = s.native_root.join("wts/one");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\nchanged in between\n");
    assert_eq!(std::fs::read_to_string(wt.join("late.txt")).unwrap(), "late\n");
    assert!(s.native.join(".git/worktrees/one").exists());

    // after the committed files are gone: a new file that is not ignored stays, with the worktree registered
    let s = sides("rm_race_after", &["wts/one"]);
    both(&s, |root| append(root, "wts/one/ign/f.txt", "ignored\n"));
    let root = s.native_root.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree-remove:files-gone" {
            append(&root, "wts/one/late/new.txt", "late\n");
            append(&root, "wts/one/late.txt", "late\n");
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    let Outcome::Partial(text) = &outcome else { panic!("{outcome:?}") };
    assert!(text.contains("late.txt") && text.contains("not ignored"), "{text}");
    let wt = s.native_root.join("wts/one");
    assert_eq!(std::fs::read_to_string(wt.join("late.txt")).unwrap(), "late\n");
    assert_eq!(std::fs::read_to_string(wt.join("late/new.txt")).unwrap(), "late\n");
    assert!(s.native.join(".git/worktrees/one").exists(), "the registration went while the folder has files");
    assert!(!wt.join("a.txt").exists(), "the committed files are gone");
    // the person looks at them, deletes them, and the removal finishes
    std::fs::remove_dir_all(wt.join("late")).unwrap();
    std::fs::remove_file(wt.join("late.txt")).unwrap();
    assert_eq!(native_side(&s, "wts/one", 0), Outcome::Done);
    assert!(!wt.exists());
}

/// The checks have seen every file, and the first one is about to go: what another program does to a committed file now
/// is not deleted. Its folder can also have become a link to another one, with a file of this name and of the same content in it.
#[test]
fn a_committed_file_that_another_program_changes_during_the_deletes_stays() {
    let relative = "sub/deep/b.txt";
    let same_time = |path: &Path, change: &dyn Fn()| {
        let before = std::fs::metadata(path).unwrap().modified().unwrap();
        change();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(before).unwrap();
    };
    for row in ["edited", "edited with its size and time as before", "its folder is a link", "gone", "held open"] {
        if row == "held open" && !cfg!(windows) {
            continue;
        }
        let s = sides(&format!("rm_during_{}", row.replace(' ', "_")), &["wts/one"]);
        let wt = s.native_root.join("wts/one");
        let content = std::fs::read(wt.join(relative)).unwrap();
        let (outside, moved) = (s._sb.path("outside"), s._sb.path("moved"));
        std::fs::create_dir_all(&outside).unwrap();
        same_time(&wt.join(relative), &|| {});
        std::fs::write(outside.join("b.txt"), &content).unwrap();
        let time = std::fs::metadata(wt.join(relative)).unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(outside.join("b.txt")).unwrap().set_modified(time).unwrap();
        let other: Vec<u8> = content.iter().map(|byte| byte.to_ascii_uppercase()).collect();
        assert_ne!(other, content, "fixture: the text has a letter to change");
        let is_open = std::rc::Rc::new(std::cell::RefCell::new(None::<std::fs::File>));
        let (file, to, away, new, hold) =
            (wt.join(relative), outside.clone(), moved.clone(), other.clone(), is_open.clone());
        sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
            if at == "worktree:removals" {
                let folder = file.parent().unwrap();
                match row {
                    "edited" => std::fs::write(&file, "a longer text that somebody writes\n").unwrap(),
                    "gone" => std::fs::remove_file(&file).unwrap(),
                    "its folder is a link" => {
                        std::fs::rename(folder, &away).unwrap();
                        link_to_folder(folder, &to);
                    }
                    "held open" => *hold.borrow_mut() = Some(without_sharing(&file)),
                    _ => same_time(&file, &|| std::fs::write(&file, &new).unwrap()),
                }
            }
            None
        })));
        let outcome = native_side(&s, "wts/one", 0);
        sgd_core::native_write::set_failpoint(None);
        drop(is_open.take());
        assert_eq!(std::fs::read(outside.join("b.txt")).unwrap(), content, "{row}: {outcome:?}");
        if row == "gone" {
            assert_eq!(outcome, Outcome::Done, "{row}");
            continue;
        }
        let Outcome::Partial(told) = &outcome else { panic!("{row}: {outcome:?}") };
        let (there, expected) = match row {
            "edited" => (wt.join(relative), b"a longer text that somebody writes\n".to_vec()),
            "its folder is a link" => (moved.join("b.txt"), content),
            "held open" => (wt.join(relative), content),
            _ => (wt.join(relative), other),
        };
        assert_eq!(std::fs::read(there).unwrap(), expected, "{row}: {told}");
        assert!(told.contains("sub/deep"), "{row}: {told}");
        assert!(!wt.join("a.txt").exists(), "{row}: the other files are gone");
        assert!(s.native.join(".git/worktrees/one").exists(), "{row}: it stays registered");
    }
}

/// A folder whose files are being deleted cannot be exchanged for another one, nor can one above it.
#[cfg(windows)]
#[test]
fn a_folder_cannot_be_moved_while_its_committed_files_are_deleted() {
    let s = sides("rm_folder_held", &["wts/one"]);
    let wt = s.native_root.join("wts/one");
    let refused = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (root, answers, moved) = (wt.clone(), refused.clone(), s._sb.path("moved"));
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree:folder-held" {
            // (the worktree's own folder is held for its first file, and so is each one below for its files)
            let below = std::fs::rename(root.join("sub/deep"), &moved).map_err(|error| error.raw_os_error());
            if below.is_ok() {
                std::fs::rename(&moved, root.join("sub/deep")).unwrap();
            }
            let itself = std::fs::rename(&root, &moved).map_err(|error| error.raw_os_error());
            answers.borrow_mut().push((below.is_err(), itself.is_err()));
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    assert_eq!(outcome, Outcome::Done);
    let answers = refused.borrow();
    assert!(answers.len() > 1 && answers.iter().all(|(_, itself)| *itself), "{answers:?}");
    assert!(answers.iter().any(|(below, _)| *below), "{answers:?}");
}

/// While the folder is opened, a link stands above it, and when it is looked at, the real one is back: what was opened is a
/// folder outside, with a file of the same name, size and time in it. That file stays, and the committed one goes.
#[cfg(windows)]
#[test]
fn a_folder_that_was_opened_through_a_link_is_not_the_one_whose_files_are_deleted() {
    let s = sides("rm_opened_through_link", &["wts/one"]);
    let wt = s.native_root.join("wts/one");
    let (outside, moved) = (s._sb.path("outside"), s._sb.path("moved"));
    let content = std::fs::read(wt.join("sub/deep/b.txt")).unwrap();
    let time = std::fs::metadata(wt.join("sub/deep/b.txt")).unwrap().modified().unwrap();
    std::fs::create_dir_all(outside.join("deep")).unwrap();
    std::fs::write(outside.join("deep/b.txt"), &content).unwrap();
    std::fs::File::options().write(true).open(outside.join("deep/b.txt")).unwrap().set_modified(time).unwrap();
    let exchanged = std::rc::Rc::new(std::cell::Cell::new(false));
    let (sub, to, is_exchanged) = (wt.join("sub"), outside.clone(), exchanged.clone());
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree:removals" {
            std::fs::rename(&sub, &moved).unwrap();
            junction(&sub, &to);
        }
        // (the first folder that is opened below the link)
        if at == "worktree:folder-opened" && moved.exists() && std::fs::rename(&to, to.with_extension("free")).is_err()
        {
            std::fs::remove_dir(&sub).unwrap();
            std::fs::rename(&moved, &sub).unwrap();
            is_exchanged.set(true);
        } else if to.with_extension("free").exists() {
            std::fs::rename(to.with_extension("free"), &to).unwrap();
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(exchanged.get(), "a folder was opened through the link: {outcome:?}");
    assert_eq!(std::fs::read(outside.join("deep/b.txt")).unwrap(), content);
    assert_eq!(outcome, Outcome::Done);
    assert!(!wt.exists());
}

#[cfg(unix)]
fn link_to_folder(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn link_to_folder(link: &Path, target: &Path) {
    junction(link, target);
}

/// Open as programs open a file that nobody else may read or delete meanwhile.
fn without_sharing(path: &Path) -> std::fs::File {
    let mut options = std::fs::File::options();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    options.read(true).open(path).unwrap()
}

/// Git was told not to look at these files, so its status is silent about an edit in them: the removal looks itself.
#[test]
fn an_edit_in_a_file_git_does_not_look_at_stops_the_removal() {
    for mark in ["--assume-unchanged", "--skip-worktree"] {
        let s = sides(&format!("rm_marked_{}", &mark[2..8]), &["wts/one"]);
        let wt = s.native_root.join("wts/one");
        git_ok(&wt, &["update-index", mark, "a.txt"]);
        append(&wt, "a.txt", "mine\n");
        let outcome = native_side(&s, "wts/one", 0);
        assert!(matches!(outcome, Outcome::Failed(..) | Outcome::Refused(_)), "{mark}: {outcome:?}");
        assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\nmine\n", "{mark}");
        assert!(wt.join("sub/deep/b.txt").exists() && s.native.join(".git/worktrees/one").exists(), "{mark}");
    }
}

/// A tracked file or a folder that cannot be read may hold anything: nothing is deleted. With `--force` the file goes.
#[cfg(unix)]
#[test]
fn a_file_or_a_folder_that_cannot_be_read_stops_the_removal_before_anything_is_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    for (name, open) in [("a.txt", 0o644), ("sub/deep", 0o755)] {
        let s = sides(&format!("rm_unreadable_{}", name.len()), &["wts/one"]);
        let wt = s.native_root.join("wts/one");
        append(&wt, "ign/f.txt", "ignored\n");
        mode(&wt.join(name), 0);
        if std::fs::File::open(wt.join(name)).is_ok() {
            return; // (an account that reads everything)
        }
        let git = native();
        let result = git.remove_worktree_with(&location(&s.native), &worktree_of(&git, &s.native, &wt), 0);
        mode(&wt.join(name), open);
        assert!(result.is_err(), "{name}: the worktree was removed");
        for (path, text) in committed().into_iter().chain([("ign/f.txt", "ignored\n")]) {
            assert_eq!(std::fs::read_to_string(wt.join(path)).unwrap(), text, "{name}: {path}");
        }
    }
    let s = sides("rm_unreadable_force", &["wts/one"]);
    both(&s, |root| mode(&root.join("wts/one/a.txt"), 0));
    assert_eq!(remove_both(&s, "wts/one", 1, "unreadable"), Outcome::Done);
}

/// Runs the removal of `wts/one` with an ignored `ign/f.txt` and `x.log` in it, and `change` made once the look at the
/// folder is done and nothing is deleted yet.
fn changed_after_the_plan(name: &str, change: fn(&Path)) -> (Sides, PathBuf, Outcome) {
    let s = sides(name, &["wts/one"]);
    let wt = s.native_root.join("wts/one");
    append(&wt, "ign/f.txt", "ignored\n");
    append(&wt, "x.log", "a log\n");
    let at_wt = wt.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree-remove:proved" {
            change(&at_wt);
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(s.native.join(".git/worktrees/one").exists(), "{name}: the registration is gone ({outcome:?})");
    (s, wt, outcome)
}

fn told(outcome: &Outcome) -> String {
    format!("{outcome:?}")
}

#[test]
fn an_ignored_file_that_appears_after_the_look_at_the_folder_is_kept_and_named() {
    let (_s, wt, outcome) = changed_after_the_plan("rm_late_ignored", |wt| append(wt, "late.log", "late\n"));
    assert!(told(&outcome).contains("late.log"), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(wt.join("late.log")).unwrap(), "late\n");
}

#[test]
fn an_untracked_file_that_appears_after_the_look_at_the_folder_is_kept_and_named() {
    let (_s, wt, outcome) = changed_after_the_plan("rm_late_untracked", |wt| {
        append(wt, "late.txt", "late\n");
        append(wt, "sub/deep/late.txt", "late\n");
    });
    assert!(told(&outcome).contains("late.txt"), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(wt.join("late.txt")).unwrap(), "late\n");
    assert_eq!(std::fs::read_to_string(wt.join("sub/deep/late.txt")).unwrap(), "late\n");
}

/// The rule goes from a tracked `.gitignore`, and from `info/exclude`, which no proof of a tracked file sees.
#[test]
fn a_file_whose_rule_goes_after_the_look_at_the_folder_is_kept_and_named() {
    let (_s, wt, outcome) =
        changed_after_the_plan("rm_late_rule", |wt| std::fs::write(wt.join(".gitignore"), "ign/\n").unwrap());
    assert!(told(&outcome).contains("x.log"), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(wt.join("x.log")).unwrap(), "a log\n");
    assert_eq!(std::fs::read_to_string(wt.join("ign/f.txt")).unwrap(), "ignored\n", "nothing was deleted");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\n", "nothing was deleted");

    let s = sides("rm_late_exclude", &["wts/one"]);
    let wt = s.native_root.join("wts/one");
    let exclude = s.native.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "*.tmp\n").unwrap();
    append(&wt, "y.tmp", "mine\n");
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree-remove:proved" {
            std::fs::write(&exclude, "").unwrap();
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(told(&outcome).contains("y.tmp"), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(wt.join("y.tmp")).unwrap(), "mine\n");
}

#[test]
fn a_file_that_becomes_a_folder_after_the_look_at_the_folder_is_kept_and_named() {
    // an ignored file
    let (_s, wt, outcome) = changed_after_the_plan("rm_late_folder", |wt| {
        std::fs::remove_file(wt.join("x.log")).unwrap();
        append(wt, "x.log/mine.txt", "mine\n");
    });
    assert!(told(&outcome).contains("x.log"), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(wt.join("x.log/mine.txt")).unwrap(), "mine\n");
    // a tracked file
    let (_s, wt, outcome) = changed_after_the_plan("rm_late_tracked_folder", |wt| {
        std::fs::remove_file(wt.join("a.txt")).unwrap();
        append(wt, "a.txt/mine.txt", "mine\n");
    });
    assert!(told(&outcome).contains("a.txt"), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt/mine.txt")).unwrap(), "mine\n");
}

/// Git does not look for untracked files when `status.showUntrackedFiles` is `no`, and deletes them. This engine looks
/// at every file of the folder itself: it refuses when there is one that no rule ignores (nothing changed), and
/// removes a worktree that has none, whatever the setting.
#[test]
fn hidden_untracked_files_are_not_deleted_silently_and_a_clean_worktree_is_still_removed() {
    let s = sides("rm_show_no", &["wts/one", "wts/clean"]);
    both(&s, |root| append(root, "wts/one/u.txt", "untracked\n"));
    git_ok(&s.native, &["config", "status.showUntrackedFiles", "no"]);
    let outcome = native_side(&s, "wts/one", 0);
    let Outcome::Failed(128, text) = &outcome else { panic!("{outcome:?}") };
    assert!(text.contains("contains modified or untracked files"), "{text}");
    assert_eq!(std::fs::read_to_string(s.native_root.join("wts/one/u.txt")).unwrap(), "untracked\n");
    assert!(s.native.join(".git/worktrees/one").exists());
    assert!(s.native_root.join("wts/one/a.txt").exists(), "nothing was changed");
    // a clean worktree, and one with only ignored files, go
    both(&s, |root| append(root, "wts/clean/ign/f.txt", "ignored\n"));
    assert_eq!(native_side(&s, "wts/clean", 0), Outcome::Done);
    assert!(!s.native_root.join("wts/clean").exists());
}

#[cfg(windows)]
#[test]
fn a_file_held_open_by_another_program_stops_the_removal_before_anything_is_deleted() {
    use std::os::windows::fs::OpenOptionsExt;
    let s = sides("rm_held", &["wts/one"]);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(s.native_root.join("wts/one/sub/deep/b.txt"))
        .unwrap();
    let outcome = native_side(&s, "wts/one", 0);
    assert!(!matches!(outcome, Outcome::Done), "{outcome:?}");
    drop(held);
    for (path, text) in committed() {
        assert_eq!(std::fs::read_to_string(s.native_root.join("wts/one").join(path)).unwrap(), text, "{path}");
    }
    assert!(s.native.join(".git/worktrees/one").exists());
    assert_eq!(native_side(&s, "wts/one", 0), Outcome::Done);
}

#[cfg(windows)]
#[test]
fn a_read_only_file_goes_with_the_worktree() {
    let s = sides("rm_readonly", &["wts/one", "wts/ignoredro"]);
    both(&s, |root| {
        for file in ["wts/one/a.txt", "wts/one/sub/deep/b.txt"] {
            let mut permissions = std::fs::metadata(root.join(file)).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(root.join(file), permissions).unwrap();
        }
        append(root, "wts/ignoredro/ign/f.txt", "x\n");
        let mut permissions = std::fs::metadata(root.join("wts/ignoredro/ign/f.txt")).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(root.join("wts/ignoredro/ign/f.txt"), permissions).unwrap();
    });
    assert_eq!(remove_both(&s, "wts/one", 0, "read-only tracked files"), Outcome::Done);
    assert_eq!(remove_both(&s, "wts/ignoredro", 0, "read-only ignored file"), Outcome::Done);
}

// ------------------------------------------------------------------------------- after a stop (review R1)

/// What Git says about `folder` of the git side, and what this engine says about `folder` of the native side, for the
/// two worktrees in the same state; and that nothing the person made is gone.
#[cfg(windows)]
fn same_refusal(s: &Sides, folder: &str, label: &str, kept: &[&str]) {
    let expected = git_side(s, folder, 0);
    let actual = native_side(s, folder, 0);
    let Outcome::Failed(128, git_text) = &expected else { panic!("{label}: Git did not refuse: {expected:?}") };
    let Outcome::Failed(128, our_text) = &actual else { panic!("{label}: this engine did not refuse: {actual:?}") };
    assert!(
        git_text.contains("contains modified or untracked files")
            && our_text.contains("contains modified or untracked files"),
        "{label}: {git_text} | {our_text}"
    );
    for path in kept {
        assert!(s.native_root.join(folder).join(path).exists(), "{label}: {path} of the person was deleted");
    }
    assert!(
        s.native.join(".git/worktrees").join(Path::new(folder).file_name().unwrap()).exists(),
        "{label}: registration gone"
    );
}

/// An ignored build file held open by another program stops the removal in its first part (the ignored files). The
/// committed files are all still there, so nothing is left behind that would excuse a later removal from its checks.
#[cfg(windows)]
fn stop_on_a_held_ignored_file(s: &Sides, folder: &str) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(s.native_root.join(folder).join("ign/out.bin"))
        .unwrap();
    let outcome = native_side(s, folder, 0);
    assert!(matches!(outcome, Outcome::Partial(_)), "the first removal must stop on the held file: {outcome:?}");
    held
}

/// R1 of the review, the three cases it ran: a removal that stopped for an ordinary reason must not excuse the next
/// one from Git's checks. After the stop the person restores their files and goes on working in the worktree.
#[cfg(windows)]
#[test]
fn a_removal_that_stopped_on_a_held_file_does_not_make_the_next_one_delete_what_git_refuses_to_delete() {
    // (1) a file that an exclude rule hid is no longer hidden
    let s = sides("rm_r1_exclude", &["wts/one"]);
    for repo in [&s.git, &s.native] {
        append(repo, ".git/info/exclude", "notes.local\n");
    }
    both(&s, |root| {
        append(root, "wts/one/notes.local", "my notes\n");
        append(root, "wts/one/ign/out.bin", "built\n");
    });
    let held = stop_on_a_held_ignored_file(&s, "wts/one");
    drop(held);
    // the ignored notes went with the first attempt (a rule ignored them, as in Git); the person writes new ones after
    // the stop, and takes the rule away
    git_ok(&s.native_root.join("wts/one"), &["checkout", "--", "."]);
    for repo in [&s.git, &s.native] {
        std::fs::write(repo.join(".git/info/exclude"), "").unwrap();
    }
    both(&s, |root| append(root, "wts/one/notes.local", "my notes, written after the stop\n"));
    same_refusal(&s, "wts/one", "an exclude rule that is gone", &["notes.local"]);

    // (2) a file of the ignored folder that the person staged with `git add -f`
    let s = sides("rm_r1_add_f", &["wts/one"]);
    both(&s, |root| append(root, "wts/one/ign/out.bin", "built\n"));
    let held = stop_on_a_held_ignored_file(&s, "wts/one");
    drop(held);
    both(&s, |root| append(root, "wts/one/ign/new.txt", "staged work\n"));
    for root in [&s.git_root, &s.native_root] {
        git_ok(&root.join("wts/one"), &["add", "-f", "ign/new.txt"]);
    }
    same_refusal(&s, "wts/one", "git add -f", &["ign/new.txt"]);

    // (3) `build/` leaves `.gitignore` and the person keeps notes there
    let s = sides("rm_r1_gitignore", &["wts/one"]);
    for root in [&s.git_root, &s.native_root] {
        let wt = root.join("wts/one");
        append(&wt, ".gitignore", "build/\n");
        git_dated_ok(&wt, T0 + 3, &["commit", "-qam", "ignore build"]);
        append(&wt, "build/out.bin", "built\n");
    }
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(s.native_root.join("wts/one/build/out.bin"))
            .unwrap();
        let outcome = native_side(&s, "wts/one", 0);
        assert!(matches!(outcome, Outcome::Partial(_)), "{outcome:?}");
        drop(held);
    }
    git_ok(&s.native_root.join("wts/one"), &["checkout", "--", "."]);
    for root in [&s.git_root, &s.native_root] {
        let wt = root.join("wts/one");
        let text = std::fs::read_to_string(wt.join(".gitignore")).unwrap().replace("build/\n", "");
        std::fs::write(wt.join(".gitignore"), text).unwrap();
        git_dated_ok(&wt, T0 + 4, &["commit", "-qam", "build is not ignored any more"]);
        append(&wt, "build/notes.txt", "a week of notes\n");
    }
    same_refusal(&s, "wts/one", "build/ left .gitignore", &["build/notes.txt"]);
}

/// The same three, after a stop in the second part (the committed files started to go). The marker is there then; it
/// holds only while HEAD and the index are what they were.
#[test]
fn a_marker_does_not_excuse_a_worktree_that_was_changed_after_the_stop() {
    for variant in ["restored-and-untracked", "git-add-f", "committed-and-untracked", "restored-then-staged-change"] {
        let s = sides(&format!("rm_r1_marker_{variant}"), &["wts/one"]);
        let wt = s.native_root.join("wts/one");
        sgd_core::native_write::set_failpoint(Some(Box::new(|at| {
            (at == "worktree-remove:files-gone").then_some(false)
        })));
        let first = native_side(&s, "wts/one", 0);
        sgd_core::native_write::set_failpoint(None);
        assert!(matches!(first, Outcome::Partial(_)), "{variant}: {first:?}");
        assert!(s.native.join(".git/worktrees/one/sgd-removing").exists(), "{variant}: the marker");
        assert!(!wt.join("a.txt").exists(), "{variant}: the committed files are gone");
        // the person restores the files and goes on; Git's side is in the same state
        git_ok(&wt, &["checkout", "--", "."]);
        git_ok(&wt, &["status", "--short"]);
        let kept: &[&str] = match variant {
            "restored-and-untracked" => {
                both(&s, |root| append(root, "wts/one/notes.local", "my notes\n"));
                &["notes.local"]
            }
            "git-add-f" => {
                for root in [&s.git_root, &s.native_root] {
                    append(root, "wts/one/ign/new.txt", "staged work\n");
                    git_ok(&root.join("wts/one"), &["add", "-f", "ign/new.txt"]);
                }
                &["ign/new.txt"]
            }
            "committed-and-untracked" => {
                for root in [&s.git_root, &s.native_root] {
                    let wt = root.join("wts/one");
                    append(&wt, "a.txt", "more\n");
                    git_dated_ok(&wt, T0 + 5, &["commit", "-qam", "more"]);
                    append(&wt, "notes.local", "my notes\n");
                }
                &["notes.local"]
            }
            _ => {
                for root in [&s.git_root, &s.native_root] {
                    let wt = root.join("wts/one");
                    append(&wt, "a.txt", "an edit\n");
                    git_ok(&wt, &["add", "a.txt"]);
                }
                &["a.txt"]
            }
        };
        let git_outcome = git_side(&s, "wts/one", 0);
        let ours = native_side(&s, "wts/one", 0);
        assert!(matches!(git_outcome, Outcome::Failed(128, _)), "{variant}: Git: {git_outcome:?}");
        assert!(matches!(ours, Outcome::Failed(128, _) | Outcome::Partial(_)), "{variant}: ours: {ours:?}");
        for path in kept {
            assert!(wt.join(path).exists(), "{variant}: {path} of the person was deleted");
        }
        assert!(s.native.join(".git/worktrees/one").exists(), "{variant}: the registration is gone");
    }
}

/// With the marker still current (HEAD and the index as the stop left them), the second removal finishes without the
/// whole check, and still never deletes a file that no rule ignores.
#[test]
fn a_current_marker_lets_the_second_removal_finish_but_not_delete_a_new_file() {
    let s = sides("rm_r1_marker_current", &["wts/one"]);
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:files-gone").then_some(false))));
    assert!(matches!(native_side(&s, "wts/one", 0), Outcome::Partial(_)));
    sgd_core::native_write::set_failpoint(None);
    both(&s, |root| append(root, "wts/one/late.txt", "late\n"));
    let outcome = native_side(&s, "wts/one", 0);
    let Outcome::Failed(128, text) = &outcome else { panic!("{outcome:?}") };
    assert!(text.contains("contains modified or untracked files"), "{text}");
    assert_eq!(std::fs::read_to_string(s.native_root.join("wts/one/late.txt")).unwrap(), "late\n");
    std::fs::remove_file(s.native_root.join("wts/one/late.txt")).unwrap();
    assert_eq!(native_side(&s, "wts/one", 0), Outcome::Done);
    assert!(!s.native_root.join("wts/one").exists());
}

// ------------------------------------------------------------------------------------ the smaller findings

/// R3: a `locked` file that cannot be read is not "not locked": Git dies, so does this engine, and nothing changes.
#[test]
fn a_lock_file_that_cannot_be_read_stops_remove_move_lock_and_unlock() {
    let s = sides("rm_r3_locked", &["wts/one"]);
    let git = native();
    let location = location(&s.native);
    let worktree = worktree_of(&git, &s.native, &s.native_root.join("wts/one"));
    std::fs::create_dir_all(s.native.join(".git/worktrees/one/locked")).unwrap();
    let before = dump(&s.native, &s.native_root);
    let moved = s.native_root.join("wts/moved");
    let errors = [
        ("remove", git.remove_worktree_with(&location, &worktree, 0)),
        ("move", git.move_worktree(&location, &worktree, &moved)),
        ("lock", git.lock_worktree(&location, &worktree, None)),
        ("unlock", git.unlock_worktree(&location, &worktree)),
    ];
    for (what, result) in errors {
        let error = result.expect_err(what);
        let text = format!("{error:#}");
        assert!(text.contains("failed to read '.git/worktrees/one/locked'"), "{what}: {text}");
    }
    assert_eq!(dump(&s.native, &s.native_root), before, "something changed");
    assert!(s.native_root.join("wts/one/a.txt").exists());
}

/// R5: a listing of the folder that fails at the end is a partial error, and `.git` stays, so that the folder still
/// points to its registration.
#[cfg(windows)]
#[test]
fn a_folder_that_cannot_be_listed_at_the_end_keeps_its_git_file() {
    let s = sides("rm_r5_listing", &["wts/one"]);
    let wt = s.native_root.join("wts/one");
    // Held open with no sharing from the last step on, so that nothing can list it. A denial by `icacls` is not enough:
    // on the Windows runner the folder was listed and removed in spite of it (an inference, until a Windows run of this
    // shows it: that account's backup privilege gets around the denial, and nothing gets around a sharing mode).
    use std::os::windows::fs::OpenOptionsExt;
    let held = std::sync::Arc::new(std::sync::Mutex::new(None));
    let (keep, folder) = (held.clone(), wt.clone());
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree-remove:leftovers-gone" {
            // (FILE_FLAG_BACKUP_SEMANTICS: a folder's handle)
            let mut options = std::fs::OpenOptions::new();
            options.read(true).share_mode(0).custom_flags(0x0200_0000);
            *keep.lock().unwrap() = Some(options.open(&folder).expect("hold the folder"));
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(held.lock().unwrap().take().is_some(), "the removal did not reach the end of the folder");
    let Outcome::Partial(text) = &outcome else { panic!("{outcome:?}") };
    assert!(text.contains("could not be listed"), "{text}");
    assert!(wt.join(".git").exists(), "the .git file went although the folder could not be listed");
    assert!(s.native.join(".git/worktrees/one").exists());
    assert_eq!(native_side(&s, "wts/one", 0), Outcome::Done);
}

/// Difference 5: a worktree asked for under another spelling of the same folder (case only) is found and removed.
#[cfg(windows)]
#[test]
fn a_worktree_asked_for_with_other_letter_case_in_its_folder_name_is_removed() {
    let s = sides("rm_case_folder", &["wts/One"]);
    let git = native();
    let location = location(&s.native);
    let mut worktree = worktree_of(&git, &s.native, &s.native_root.join("wts/One"));
    worktree.path = PathBuf::from(
        worktree.path.display().to_string().replace("wts/One", "wts/oNE").replace("wts\\One", "wts\\oNE"),
    );
    git.remove_worktree_with(&location, &worktree, 0).expect("removed under another spelling");
    assert!(!s.native_root.join("wts/One").exists());
    assert!(!s.native.join(".git/worktrees/One").exists());
}

/// R7: what the person reads for a removal names the removal.
#[test]
fn the_messages_of_a_removal_that_stopped_name_the_removal() {
    let s = sides("rm_r7_words", &["wts/one"]);
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:files-gone").then_some(false))));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    let Outcome::Partial(text) = &outcome else { panic!("{outcome:?}") };
    assert!(!text.contains("remove a worktree stopped"), "{text}");
    assert!(text.starts_with("The attempt to remove the worktree stopped halfway."), "{text}");
}

// ------------------------------------------------------------------------------------- R2: deletes of ignored files

/// R2 of the review: an ignored file in a folder that another program swaps for a junction during the removal. The
/// delete does not go through the junction: the file outside the worktree is whole, the removal stops with the
/// worktree kept, and the committed files are untouched. Swapped before the removal of the path starts, and in the
/// moment between the look at the holding folder and the delete.
#[cfg(windows)]
#[test]
fn an_ignored_file_below_a_folder_swapped_for_a_junction_is_not_deleted_through_it() {
    for (variant, at) in [("before", "worktree-remove:proved"), ("inside", "remove-untracked:logs/x.log")] {
        let s = sides(&format!("rm_r2_swap_{variant}"), &["wts/one"]);
        let outside = s._sb.path("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("x.log"), "precious, outside the worktree\n").unwrap();
        let wt = s.native_root.join("wts/one");
        append(&wt, "logs/x.log", "ignored log\n");
        let (wt2, out2, moved) = (wt.clone(), outside.clone(), s._sb.path("moved-logs"));
        let mut done = false;
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            if name == at && !done {
                done = true;
                std::fs::rename(wt2.join("logs"), &moved).unwrap();
                junction(&wt2.join("logs"), &out2);
            }
            None
        })));
        let outcome = native_side(&s, "wts/one", 0);
        sgd_core::native_write::set_failpoint(None);
        assert_eq!(
            std::fs::read_to_string(outside.join("x.log")).unwrap_or_default(),
            "precious, outside the worktree\n",
            "{variant}: a file outside the worktree was deleted ({outcome:?})"
        );
        assert!(matches!(outcome, Outcome::Partial(_)), "{variant}: {outcome:?}");
        assert!(s.native.join(".git/worktrees/one").exists(), "{variant}: the registration is gone");
        assert!(wt.join("a.txt").exists(), "{variant}: a committed file was removed before the ignored ones");
    }
}

/// With force, the same: the contents are removed through the writer's call, a link as a link.
#[cfg(windows)]
#[test]
fn a_forced_removal_never_deletes_through_a_junction_swapped_in_during_it() {
    let s = sides("rm_r2_forced", &["wts/one"]);
    let outside = s._sb.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("x.log"), "precious, outside the worktree\n").unwrap();
    let wt = s.native_root.join("wts/one");
    append(&wt, "logs/x.log", "ignored log\n");
    let (wt2, out2, moved) = (wt.clone(), outside.clone(), s._sb.path("moved-logs"));
    let mut done = false;
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name == "worktree-remove:contents" && !done {
            done = true;
            std::fs::rename(wt2.join("logs"), &moved).unwrap();
            junction(&wt2.join("logs"), &out2);
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 1);
    sgd_core::native_write::set_failpoint(None);
    assert_eq!(
        std::fs::read_to_string(outside.join("x.log")).unwrap(),
        "precious, outside the worktree\n",
        "{outcome:?}"
    );
    assert!(!wt.exists() || matches!(outcome, Outcome::Partial(_)), "{outcome:?}");
}

// ------------------------------------------------------------------------------ the second recheck (N2, N3, D5)

/// N2: a rewrite of the index that changes no entry (the untracked cache that "Speed up Git" turns on, a stat refresh)
/// does not drop the marker: the second removal still finishes.
#[test]
fn an_index_rewrite_that_changes_no_entry_keeps_the_marker() {
    let s = sides("rm_n2_untracked_cache", &["wts/one"]);
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:files-gone").then_some(false))));
    assert!(matches!(native_side(&s, "wts/one", 0), Outcome::Partial(_)));
    sgd_core::native_write::set_failpoint(None);
    let wt = s.native_root.join("wts/one");
    let index = s.native.join(".git/worktrees/one/index");
    let before = std::fs::read(&index).unwrap();
    git_ok(&wt, &["-c", "core.untrackedCache=true", "update-index", "--untracked-cache"]);
    git_ok(&wt, &["-c", "core.untrackedCache=true", "status", "--porcelain"]);
    let _ = git_try(&wt, &["update-index", "--really-refresh"]);
    assert_ne!(std::fs::read(&index).unwrap(), before, "the test must rewrite the index file");
    assert_eq!(native_side(&s, "wts/one", 0), Outcome::Done);
    assert!(!wt.exists());
}

/// N2, the other way: a real change of an entry (staging a file) still drops the marker.
#[test]
fn staging_after_a_stop_drops_the_marker() {
    let s = sides("rm_n2_staged", &["wts/one"]);
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:files-gone").then_some(false))));
    assert!(matches!(native_side(&s, "wts/one", 0), Outcome::Partial(_)));
    sgd_core::native_write::set_failpoint(None);
    let wt = s.native_root.join("wts/one");
    append(&wt, "new.txt", "staged\n");
    git_ok(&wt, &["add", "new.txt"]);
    let outcome = native_side(&s, "wts/one", 0);
    assert!(matches!(outcome, Outcome::Failed(..)), "{outcome:?}");
    assert!(wt.join("new.txt").exists());
    assert!(!s.native.join(".git/worktrees/one/sgd-removing").exists(), "the stale marker is kept");
}

/// N1 (core): the pending removal is told apart for the app, and is not told for a worktree that was changed.
#[test]
fn a_pending_removal_is_known_while_head_and_the_entries_are_as_the_stop_left_them() {
    let s = sides("rm_n1_pending", &["wts/one"]);
    let git = native();
    let location = location(&s.native);
    let worktree = worktree_of(&git, &s.native, &s.native_root.join("wts/one"));
    assert!(!git.worktree_removal_pending(&location, &worktree), "nothing stopped yet");
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:files-gone").then_some(false))));
    assert!(matches!(native_side(&s, "wts/one", 0), Outcome::Partial(_)));
    sgd_core::native_write::set_failpoint(None);
    assert!(git.worktree_removal_pending(&location, &worktree));
    let wt = s.native_root.join("wts/one");
    append(&wt, "new.txt", "staged\n");
    git_ok(&wt, &["add", "new.txt"]);
    assert!(!git.worktree_removal_pending(&location, &worktree), "an index with a new entry");
}

/// N3: when the writer keeps a changed file after the ignored files and the other committed files are gone, the
/// message says what is gone and what is kept, in the words of a removal.
#[test]
fn a_file_kept_by_the_writer_is_told_with_what_is_gone_and_what_is_kept() {
    let s = sides("rm_n3_words", &["wts/one"]);
    both(&s, |root| append(root, "wts/one/ign/build.txt", "built\n"));
    let wt = s.native_root.join("wts/one");
    let root = wt.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree-remove:ignored-gone" {
            append(&root, "a.txt", "a line added a moment ago\n");
        }
        None
    })));
    let outcome = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    let Outcome::Partial(text) = &outcome else { panic!("{outcome:?}") };
    assert!(text.contains("a.txt changed while the worktree was being removed"), "{text}");
    assert!(!text.contains("branch"), "{text}");
    assert!(text.contains("ignored files and the other committed files of the worktree are gone"), "{text}");
    assert!(text.contains("Kept as they are"), "{text}");
    assert!(text.contains("delete the worktree again"), "{text}");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "a\na line added a moment ago\n");
    assert!(!wt.join("ign").exists() && !wt.join("sub/deep/b.txt").exists());
}

/// Difference 5, with lane C's db253f2: a file whose capitals changed on the disk (`a.txt` as `A.txt`) goes with the
/// worktree, as Git removes it.
#[cfg(windows)]
#[test]
fn a_file_whose_capitals_changed_on_the_disk_is_removed_as_git_removes_it() {
    let s = sides("rm_d5_case", &["wts/one"]);
    both(&s, |root| std::fs::rename(root.join("wts/one/a.txt"), root.join("wts/one/A.txt")).unwrap());
    assert_eq!(remove_both(&s, "wts/one", 0, "a.txt on the disk as A.txt"), Outcome::Done);
    assert!(!s.native_root.join("wts/one").exists());
}

/// I1: with the marker the status is not asked, and a file the person edited after the stop is refused in Git's words
/// and with Git's exit code, not in the writer's.
#[test]
fn a_file_edited_after_a_stop_is_refused_in_gits_words_when_the_marker_is_trusted() {
    let s = sides("rm_i1_words", &["wts/one"]);
    let wt = s.native_root.join("wts/one");
    let restored = wt.join("a.txt");
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == "worktree-remove:files-gone" {
            std::fs::write(&restored, "edited by the person\n").unwrap();
            return Some(false);
        }
        None
    })));
    let first = native_side(&s, "wts/one", 0);
    sgd_core::native_write::set_failpoint(None);
    assert!(matches!(first, Outcome::Partial(_)), "{first:?}");
    assert!(s.native.join(".git/worktrees/one/sgd-removing").exists(), "the marker");
    let second = native_side(&s, "wts/one", 0);
    let Outcome::Failed(128, text) = &second else { panic!("{second:?}") };
    assert!(text.contains("contains modified or untracked files, use --force to delete it"), "{text}");
    assert!(!text.contains("overwritten"), "{text}");
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "edited by the person\n");
}

// ------------------------------------------------------------------------------------------- F1 and F4 of the recheck

/// F1: the folder of the worktree is swapped for a junction after its files are gone. Nothing outside it is deleted:
/// not the `.git` file of the junction's target, not its empty folders.
#[cfg(windows)]
#[test]
fn the_worktree_folder_swapped_for_a_junction_near_the_end_is_not_deleted_through() {
    // a junction, and a plain folder made under the name (it could carry the times of the first one: the identity the
    // system gives a file is what tells them apart)
    for (at, as_junction) in [
        ("worktree-remove:files-gone", true),
        ("worktree-remove:leftovers-gone", true),
        ("worktree-remove:files-gone", false),
        ("worktree-remove:leftovers-gone", false),
    ] {
        let s = sides(&format!("rm_f1_{}_{as_junction}", at.replace(':', "_")), &["wts/one"]);
        let wt = s.native_root.join("wts/one");
        let outside = s.native_root.join("elsewhere");
        std::fs::create_dir_all(outside.join("sub/deep")).unwrap();
        std::fs::write(outside.join(".git"), "gitdir: somewhere else\n").unwrap();
        let aside = s.native_root.join("wts/one-aside");
        let (wt2, outside2, aside2) = (wt.clone(), outside.clone(), aside.clone());
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            if name == at {
                // the worktree folder is moved away and a junction to another folder takes its name
                std::fs::rename(&wt2, &aside2).unwrap();
                if as_junction {
                    junction(&wt2, &outside2);
                } else {
                    std::fs::create_dir_all(wt2.join("sub/deep")).unwrap();
                    std::fs::write(wt2.join(".git"), "gitdir: somewhere else\n").unwrap();
                }
            }
            None
        })));
        let outcome = native_side(&s, "wts/one", 0);
        sgd_core::native_write::set_failpoint(None);
        assert!(matches!(outcome, Outcome::Partial(_)), "{at}: {outcome:?}");
        let other = if as_junction { &outside } else { &wt };
        assert_eq!(std::fs::read_to_string(other.join(".git")).unwrap(), "gitdir: somewhere else\n", "{at}");
        assert!(other.join("sub/deep").is_dir(), "{at}: an empty folder outside the worktree was removed");
        assert!(s.native.join(".git/worktrees/one").exists(), "{at}: the registration is gone");
    }
}

/// F4: a marker copied into another worktree's registration is not trusted there: the worktree whose file the person
/// deleted is refused as Git refuses it.
#[test]
fn a_marker_copied_into_another_registration_is_not_trusted() {
    let s = sides("rm_f4_copied", &["wts/one", "wts/two"]);
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "worktree-remove:files-gone").then_some(false))));
    assert!(matches!(native_side(&s, "wts/one", 0), Outcome::Partial(_)));
    sgd_core::native_write::set_failpoint(None);
    let marker = std::fs::read(s.native.join(".git/worktrees/one/sgd-removing")).unwrap();
    std::fs::write(s.native.join(".git/worktrees/two/sgd-removing"), marker).unwrap();
    std::fs::remove_file(s.native_root.join("wts/two/a.txt")).unwrap();
    let outcome = native_side(&s, "wts/two", 0);
    assert!(
        matches!(&outcome, Outcome::Failed(128, text) if text.contains("contains modified or untracked files")),
        "{outcome:?}"
    );
    assert!(s.native_root.join("wts/two/sub/deep/b.txt").exists());
}

/// Reviewer C's H1 for `remove_untracked`: on Windows a name that only looks different (`a.txt.`, made through a `\\?\`
/// path) is the file `a.txt` for every ordinary call. Unignored it is an untracked file: the removal ends as Git's does
/// (refused, `a.txt` untouched). Ignored (by its name, or by a pattern that also takes `a.txt`, which is tracked and so
/// never listed), Git itself cannot finish (it fails with "Directory not empty"), so the oracle gives no result to
/// copy; what must hold is that the tracked file is not deleted through the alias while the removal is refused, that a
/// finished removal leaves nothing, and that the answer is not a lie.
#[cfg(windows)]
#[test]
fn a_name_that_windows_reads_as_a_tracked_file_is_not_a_way_to_delete_it() {
    let verbatim = |root: &Path, relative: &str| -> PathBuf {
        PathBuf::from(format!(r"\\?\{}", root.join(relative).display().to_string().replace('/', "\\")))
    };
    for (n, rule) in [None, Some("a.txt.\n"), Some("a.txt*\n")].into_iter().enumerate() {
        let s = sides(&format!("rm_alias_{n}"), &["wts/one"]);
        both(&s, |root| std::fs::write(verbatim(root, "wts/one/a.txt."), "alias\n").unwrap());
        if let Some(rule) = rule {
            for repo in [&s.git, &s.native] {
                append(repo, ".git/info/exclude", rule);
            }
        }
        // the alias really is a second name (else the test proves nothing)
        for root in [&s.git_root, &s.native_root] {
            assert!(verbatim(root, "wts/one/a.txt.").exists());
        }
        if rule.is_none() {
            let outcome = remove_both(&s, "wts/one", 0, "alias, not ignored");
            let Outcome::Failed(128, text) = &outcome else { panic!("{outcome:?}") };
            assert!(text.contains("contains modified or untracked files"), "{text}");
            assert_eq!(std::fs::read_to_string(s.native_root.join("wts/one/a.txt")).unwrap(), "a\n");
            continue;
        }
        let outcome = native_side(&s, "wts/one", 0);
        let folder = s.native_root.join("wts/one");
        match &outcome {
            Outcome::Done => assert!(!folder.exists(), "rule {rule:?}: reported removed, the folder is there"),
            other => {
                assert!(s.native.join(".git/worktrees/one").exists(), "rule {rule:?}: {other:?}");
                assert_eq!(
                    std::fs::read_to_string(folder.join("a.txt")).ok().as_deref(),
                    Some("a\n"),
                    "rule {rule:?}: the tracked file was deleted through the alias; {other:?}"
                );
                assert!(verbatim(&s.native_root, "wts/one/a.txt.").exists(), "rule {rule:?}: {other:?}");
            }
        }
    }
}

#[cfg(windows)]
fn rv7_copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let kind = std::fs::symlink_metadata(&src).unwrap().file_type();
        if kind.is_dir() {
            rv7_copy_tree(&src, &dst);
        } else if kind.is_file() {
            // CopyFile keeps the modification time: the copy has the size and the time the index holds
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

#[cfg(windows)]
fn rv7_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, at: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let p = entry.path();
            if std::fs::symlink_metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                walk(base, &p, out);
            } else {
                out.push(p.strip_prefix(base).unwrap().display().to_string().replace('\\', "/"));
            }
        }
    }
    walk(root, root, &mut out);
    out.sort();
    out
}

/// P1-1 (reviewer A, round 3): the worktree's folder is swapped for another one (a junction, or a plain folder) at a step
/// before the bulk deletes. Byte-identical copies, and the person's own different files, sit in the other folder: none of
/// them is deleted, and the removal does not say it finished.
#[cfg(windows)]
#[test]
fn a_folder_put_under_the_worktrees_name_before_the_deletes_is_not_emptied() {
    for (at, force) in [
        ("worktree-remove:guarded", 0u8),
        ("worktree-remove:proved", 0),
        ("worktree-remove:ignored-gone", 0),
        ("worktree-remove:contents", 1),
    ] {
        for (copies, as_junction) in [(true, true), (true, false), (false, true)] {
            let s = sides(&format!("rm_p11_{}_{copies}_{as_junction}", at.replace([':', '.'], "_")), &["wts/one"]);
            let wt = s.native_root.join("wts/one");
            append(&wt, "notes.log", "ignored notes\n");
            let outside = s.native_root.join("elsewhere");
            if copies {
                rv7_copy_tree(&wt, &outside);
            } else {
                for (path, text) in [
                    ("notes.log", "the person's own log, not a copy\n"),
                    ("a.txt", "the person's own a.txt\n"),
                    ("sub/mine.txt", "a file only the other folder has\n"),
                    ("other.txt", "a name the worktree does not have\n"),
                ] {
                    append(&outside, path, text);
                }
            }
            let before = rv7_files(&outside);
            let contents_before: Vec<String> =
                before.iter().map(|f| std::fs::read_to_string(outside.join(f)).unwrap_or_default()).collect();
            let aside = s.native_root.join("wts/one-aside");
            let (wt2, outside2, aside2) = (wt.clone(), outside.clone(), aside.clone());
            sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
                if name == at {
                    std::fs::rename(&wt2, &aside2).unwrap();
                    if as_junction {
                        junction(&wt2, &outside2);
                    } else {
                        rv7_copy_tree(&outside2, &wt2);
                    }
                }
                None
            })));
            let outcome = native_side(&s, "wts/one", force);
            sgd_core::native_write::set_failpoint(None);
            let label = format!("swap at {at} force {force} copies {copies} junction {as_junction}: {outcome:?}");
            let target = if as_junction { outside.clone() } else { wt.clone() };
            let after = rv7_files(&target);
            let lost: Vec<&String> = before.iter().filter(|f| !after.contains(f)).collect();
            assert!(lost.is_empty(), "{label}: lost in the folder under the name: {lost:?}");
            let now: Vec<String> =
                before.iter().map(|f| std::fs::read_to_string(target.join(f)).unwrap_or_default()).collect();
            assert_eq!(now, contents_before, "{label}: a file in the folder under the name changed");
            assert!(!matches!(outcome, Outcome::Done), "{label}: the removal said it was done");
            if as_junction {
                let _ = std::fs::remove_dir(&wt);
            }
        }
    }
}

/// B1 (reviewer A): a plain folder renamed into the worktree's name AFTER the last identity check, at a step inside the
/// bulk delete: the canonical path is the same, but the folder is another one. Nothing more is deleted in it, and the
/// answer says that what was deleted before is gone.
#[cfg(windows)]
#[test]
fn a_plain_folder_renamed_into_the_worktrees_name_during_the_deletes_is_not_emptied() {
    for (at, force) in [
        ("remove-untracked:notes.log", 0u8),
        ("remove-untracked:entry:notes.log", 0),
        ("worktree:removals", 0),
        ("remove-untracked:a.txt", 1),
        ("remove-untracked:entry:a.txt", 1),
    ] {
        let s = sides(&format!("rm_b1_{}_{force}", at.replace([':', '.'], "_")), &["wts/one"]);
        let wt = s.native_root.join("wts/one");
        append(&wt, "notes.log", "ignored notes\n");
        let other = s.native_root.join("elsewhere");
        for (path, text) in [
            ("notes.log", "the person's own log, not a copy\n"),
            ("a.txt", "the person's own a.txt\n"),
            ("sub/mine.txt", "a file only the other folder has\n"),
            ("other.txt", "a name the worktree does not have\n"),
        ] {
            append(&other, path, text);
        }
        let before = rv7_files(&other);
        let contents_before: Vec<String> =
            before.iter().map(|f| std::fs::read_to_string(other.join(f)).unwrap_or_default()).collect();
        let aside = s.native_root.join("wts/one-aside");
        let (wt2, other2, aside2) = (wt.clone(), other.clone(), aside.clone());
        let swapped = std::sync::atomic::AtomicBool::new(false);
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            // the first time the step is reached: the folder is renamed away and another plain folder takes its name
            if name == at && !swapped.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::rename(&wt2, &aside2).unwrap();
                std::fs::rename(&other2, &wt2).unwrap();
            }
            None
        })));
        let outcome = native_side(&s, "wts/one", force);
        sgd_core::native_write::set_failpoint(None);
        let label = format!("swap at {at} force {force}: {outcome:?}");
        let after = rv7_files(&wt);
        let lost: Vec<&String> = before.iter().filter(|f| !after.contains(f)).collect();
        assert!(lost.is_empty(), "{label}: lost in the folder under the name: {lost:?}");
        let now: Vec<String> = before.iter().map(|f| std::fs::read_to_string(wt.join(f)).unwrap_or_default()).collect();
        assert_eq!(now, contents_before, "{label}: a file in the folder under the name changed");
        let Outcome::Partial(text) = &outcome else { panic!("{label}: the removal did not say it stopped") };
        assert!(
            text.contains("replaced") || text.contains("changed while"),
            "{label}: the answer does not say the folder was replaced: {text}"
        );
    }
}

/// `remove_untracked` given a working folder that is itself a link deletes nothing in its target.
#[cfg(windows)]
#[test]
fn a_working_folder_that_is_a_link_is_not_a_root_to_delete_in() {
    let sb = Sandbox::new("rm_root_link");
    let target = sb.path("elsewhere");
    append(&target, "a.txt", "the person's own\n");
    append(&target, "sub/mine.txt", "also theirs\n");
    let link = sb.path("name");
    junction(&link, &target);
    let removal = sgd_core::native_write::remove_untracked(&link, &["a.txt".to_string(), "sub".to_string()]);
    assert!(removal.removed.is_empty(), "{removal:?}");
    assert_eq!(removal.notices.len(), 2, "{removal:?}");
    assert_eq!(std::fs::read_to_string(target.join("a.txt")).unwrap(), "the person's own\n");
    assert_eq!(std::fs::read_to_string(target.join("sub/mine.txt")).unwrap(), "also theirs\n");
}

/// A Git LFS file that nobody changed, whose content is in no store: Git calls it clean and lets it go. With the rule in a
/// `.gitattributes`, outside the commits, or gone by now: the content goes into the store first.
#[test]
fn the_only_copy_of_a_git_lfs_content_is_not_lost() {
    let oid = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03"; // (of "hello\n")
    for (file, rule_goes) in
        [(".gitattributes", false), (".git/info/attributes", false), (".git/info/attributes", true)]
    {
        let s = sides("wtrm_lfs", &[]);
        write(&s.native, file, "*.bin filter=lfs -text\n");
        write(&s.native, "a.bin", &format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 6\n"));
        git_ok(&s.native, &["add", "."]);
        git_dated_ok(&s.native, T0 + 1, &["commit", "-q", "-m", "large"]);
        let folder = s.native_root.join("wt");
        git_ok(&s.native, &["worktree", "add", "-q", "-b", "br", "--", &folder.display().to_string()]);
        write(&folder, "a.bin", "hello\n");
        // (as git-lfs leaves the index: the file is what its entry says)
        let clean = format!(
            "filter.lfs.clean=printf 'version https://git-lfs.github.com/spec/v1\\noid sha256:{oid}\\nsize 6\\n'"
        );
        git_ok(&folder, &["-c", &clean, "add", "a.bin"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        git_ok(&folder, &["-c", &clean, "update-index", "--refresh"]);
        if rule_goes {
            std::fs::remove_file(s.native.join(file)).unwrap();
            assert_eq!(git_ok(&folder, &["status", "--porcelain"]), "", "the premise: Git calls it unchanged");
        }
        let outcome = native_side(&s, "wt", 0);
        let stored = s.native.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(oid);
        assert_eq!(outcome, Outcome::Done, "{file} {rule_goes}");
        assert!(!folder.exists(), "{file} {rule_goes}");
        assert_eq!(std::fs::read_to_string(stored).unwrap(), "hello\n", "{file} {rule_goes}");
    }
}

/// The same where the size in the pointer is not the file's, as an extension of git-lfs made another content of it, and
/// the rule is gone: nothing but the pointer in the index tells what the file is.
#[test]
fn the_only_copy_of_a_content_with_an_extension_is_not_removed() {
    let s = sides("wtrm_lfs_extension", &[]);
    let (one, other) = ("5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03", "1".repeat(64));
    let pointer =
        format!("version https://git-lfs.github.com/spec/v1\next-0-zip sha256:{one}\noid sha256:{other}\nsize 26\n");
    write(&s.native, ".git/info/attributes", "*.bin filter=lfs -text\n");
    write(&s.native, "a.bin", &pointer);
    git_ok(&s.native, &["add", "."]);
    git_dated_ok(&s.native, T0 + 1, &["commit", "-q", "-m", "large"]);
    let folder = s.native_root.join("wt");
    git_ok(&s.native, &["worktree", "add", "-q", "-b", "br", "--", &folder.display().to_string()]);
    write(&folder, "a.bin", "hello\n");
    let clean = format!("filter.lfs.clean=printf '{}'", pointer.replace('\n', "\\n"));
    git_ok(&folder, &["-c", &clean, "add", "a.bin"]);
    // (an index younger than the file: it would be read again otherwise)
    std::thread::sleep(std::time::Duration::from_millis(1100));
    git_ok(&folder, &["-c", &clean, "update-index", "--force-write-index", "--refresh"]);
    std::fs::remove_file(s.native.join(".git/info/attributes")).unwrap();
    assert_eq!(git_ok(&folder, &["status", "--porcelain"]), "", "the premise: Git calls it unchanged");
    let outcome = native_side(&s, "wt", 0);
    // (what the extension makes of the file is not known here, so the file counts as changed)
    let said = format!("{outcome:?}");
    assert!(said.contains("contains modified or untracked files") && said.contains("Nothing was deleted"), "{said}");
    assert_eq!(std::fs::read_to_string(folder.join("a.bin")).unwrap(), "hello\n");
}

/// An object of the store that is a link into the folder goes with the folder, and so does one of a store whose folder is
/// such a link. A link to another place is a store like any other. (The rule is gone, as above.)
#[cfg(unix)]
#[test]
fn a_store_that_leads_into_the_folder_does_not_let_it_go() {
    use std::os::unix::fs::symlink;
    let oid = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03"; // (of "hello\n")
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 6\n");
    let name = format!("{}/{}/{oid}", &oid[..2], &oid[2..4]);
    for (case, goes) in [("object", false), ("store", false), ("away", true)] {
        let s = sides(&format!("wtrm_lfs_link_{case}"), &[]);
        write(&s.native, ".git/info/attributes", "*.bin filter=lfs -text\n");
        write(&s.native, ".git/info/exclude", "kept/\n");
        write(&s.native, "a.bin", &pointer);
        git_ok(&s.native, &["add", "."]);
        git_dated_ok(&s.native, T0 + 1, &["commit", "-q", "-m", "large"]);
        let folder = s.native_root.join("wt");
        git_ok(&s.native, &["worktree", "add", "-q", "-b", "br", "--", &folder.display().to_string()]);
        write(&folder, "a.bin", "hello\n");
        let clean = format!("filter.lfs.clean=printf '{}'", pointer.replace('\n', "\\n"));
        git_ok(&folder, &["-c", &clean, "add", "a.bin"]);
        // (an index younger than the file: it would be read again otherwise)
        std::thread::sleep(std::time::Duration::from_millis(1100));
        git_ok(&folder, &["-c", &clean, "update-index", "--force-write-index", "--refresh"]);
        std::fs::remove_file(s.native.join(".git/info/attributes")).unwrap();
        let store = s.native.join(".git/lfs/objects");
        if case == "object" {
            std::fs::create_dir_all(store.join(&name).parent().unwrap()).unwrap();
            symlink(folder.join("a.bin"), store.join(&name)).unwrap();
        } else {
            let place = if case == "store" { folder.join("kept") } else { s.native_root.join("elsewhere") };
            write(&place, &name, "hello\n");
            std::fs::create_dir_all(store.parent().unwrap()).unwrap();
            symlink(&place, &store).unwrap();
        }
        assert_eq!(git_ok(&folder, &["status", "--porcelain"]), "", "{case}: the premise: Git calls it unchanged");
        let outcome = native_side(&s, "wt", 0);
        if goes {
            assert!(matches!(outcome, Outcome::Done), "{case}: {outcome:?}");
            assert_eq!(std::fs::read_to_string(store.join(&name)).unwrap(), "hello\n");
        } else {
            assert!(format!("{outcome:?}").contains("only in this folder"), "{case}: {outcome:?}");
            assert_eq!(std::fs::read_to_string(store.join(&name)).unwrap(), "hello\n", "{case}");
        }
    }
}

/// The last copy of a content whose blob is missing or damaged (a crash can leave an object empty or full of zeros) is the
/// file. Git does not look, and deletes it.
#[test]
fn a_file_whose_blob_is_not_whole_does_not_go() {
    let blob = |repo: &Path, name: &str| git_ok(repo, &["rev-parse", &format!("HEAD:{name}")]).trim().to_string();
    let damage = |repo: &Path, name: &str, kind: &str| {
        let id = blob(repo, name);
        let file = repo.join(".git/objects").join(&id[..2]).join(&id[2..]);
        let length = std::fs::metadata(&file).unwrap().len() as usize;
        let mut rights = std::fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        std::fs::set_permissions(&file, rights).unwrap();
        match kind {
            "missing" => std::fs::remove_file(&file).unwrap(),
            "empty" => std::fs::write(&file, "").unwrap(),
            _ => std::fs::write(&file, vec![0; length]).unwrap(),
        }
    };
    for is_settled in [true, false] {
        for (kind, names) in [
            ("missing", &["sub/deep/b.txt"][..]),
            ("empty", &["sub/deep/b.txt"]),
            ("zeros", &["sub/deep/b.txt"]),
            ("missing", &["sub/deep/b.txt", "a.txt"]),
        ] {
            let case = format!("{kind} {} settled {is_settled}", names.len());
            let s = sides(&format!("wtrm_blob_{kind}_{}_{is_settled}", names.len()), &["wt"]);
            if is_settled {
                // (an index younger than the files: they are not read again then)
                std::thread::sleep(std::time::Duration::from_millis(1100));
                both(&s, |root| {
                    git_ok(&root.join("wt"), &["update-index", "-q", "--refresh", "--force-write-index"]);
                });
            }
            for repo in [&s.git, &s.native] {
                names.iter().for_each(|name| damage(repo, name, kind));
            }
            let before = dump(&s.native, &s.native_root);
            assert_eq!(git_side(&s, "wt", 0), Outcome::Done, "{case}");
            assert!(!s.git_root.join("wt").exists(), "{case}");
            let outcome = native_side(&s, "wt", 0);
            let Outcome::Refused(said) = &outcome else { panic!("{case}: {outcome:?}") };
            assert!(said.contains("nothing was changed"), "{case}: {said}");
            // (of two the first in the order of the index)
            if kind == "missing" {
                assert!(said.contains(&blob(&s.native, names.last().unwrap())), "{case}: {said}");
            }
            assert_eq!(dump(&s.native, &s.native_root), before, "{case}");
            assert_eq!(std::fs::read_to_string(s.native_root.join("wt/sub/deep/b.txt")).unwrap(), "b\n", "{case}");
        }
    }
}

/// In a partial clone the blob of a file outside the sparse checkout may not be there. The file is not there either, so nothing
/// can be lost with it. One that is there all the same is judged like any other, and by what stands there alone: its times can
/// be those of its entry (on Windows a file written within one second with the checkout is enough, as the index has no number
/// of the file there).
#[test]
fn a_file_outside_a_sparse_checkout_keeps_a_worktree_only_when_it_is_there() {
    // (the case; what stands at the file's place; whether its blob is here; whether Git and ours remove the worktree)
    let cases = [
        ("away", None, true, true, true),
        ("partial", None, false, true, true),
        ("own", Some("own text\n"), true, false, false),
        ("own_partial", Some("own text\n"), false, false, false),
        ("own_as_long", Some("o\n"), true, false, false),
        // (the status counts such a file as not looked at, whatever is in it: see docs/REFUSALS.md)
        ("same", Some("b\n"), true, true, false),
        ("same_partial", Some("b\n"), false, true, false),
    ];
    let mut wrong = Vec::new();
    for (case, there, has_blob, git_goes, we_go) in cases {
        for with_its_second in [false, true] {
            if with_its_second && there.is_none() {
                continue;
            }
            let case = if with_its_second { format!("{case}_in_its_second") } else { case.to_string() };
            let s = sides(&format!("wtrm_sparse_{case}"), &["wt"]);
            both(&s, |root| {
                let wt = root.join("wt");
                git_ok(&wt, &["sparse-checkout", "set", "--no-cone", "/*", "!/sub/"]);
                assert!(!wt.join("sub").exists(), "{case}: the fixture leaves the folder out");
                if let Some(text) = there {
                    write(&wt, "sub/deep/b.txt", text);
                }
                if with_its_second {
                    give_the_entry_the_files_second(&wt, "sub/deep/b.txt");
                }
                if !has_blob {
                    let id = git_ok(&root.join("repo"), &["rev-parse", "HEAD:sub/deep/b.txt"]);
                    let objects = root.join("repo/.git/objects");
                    let (folder, file) = id.trim().split_at(2);
                    std::fs::rename(objects.join(folder).join(file), objects.join("away")).unwrap();
                }
            });
            let gits = git_side(&s, "wt", 0);
            if (gits == Outcome::Done) != git_goes {
                wrong.push(format!("{case}: Git: {gits:?}"));
            }
            let outcome = native_side(&s, "wt", 0);
            evidence(&format!("outside a sparse checkout, {case}"), format!("{outcome:?}"));
            let folder = s.native_root.join("wt");
            let text = std::fs::read_to_string(folder.join("sub/deep/b.txt")).ok();
            let is_whole = text.as_deref() == there && folder.join("a.txt").exists();
            if (outcome == Outcome::Done) != we_go || folder.exists() == we_go || (!we_go && !is_whole) {
                wrong.push(format!("{case}: {outcome:?}; there: {}; whole: {is_whole}", folder.exists()));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same after a removal that stopped halfway: the next one goes by the marker and does not ask the status, so the proof
/// alone keeps what the person has written there since. Without the file it finishes.
#[test]
fn a_file_outside_a_sparse_checkout_stays_when_a_stopped_removal_is_finished() {
    let mut wrong = Vec::new();
    // (the case; what the person writes; whether the blob of the file is here)
    let cases = [("own", "own text\n", true), ("own_as_long", "o\n", true), ("same_partial", "b\n", false)];
    for (case, text, has_blob) in cases {
        for with_its_second in [false, true] {
            let case = if with_its_second { format!("{case}_in_its_second") } else { case.to_string() };
            let s = sides(&format!("wtrm_sparse_stop_{case}"), &["wt"]);
            let (wt, file) = (s.native_root.join("wt"), s.native_root.join("wt/sub/deep/b.txt"));
            git_ok(&wt, &["sparse-checkout", "set", "--no-cone", "/*", "!/sub/"]);
            if !has_blob {
                let id = git_ok(&s.native, &["rev-parse", "HEAD:sub/deep/b.txt"]);
                let objects = s.native.join(".git/objects");
                let (folder, name) = id.trim().split_at(2);
                std::fs::rename(objects.join(folder).join(name), objects.join("away")).unwrap();
            }
            sgd_core::native_write::set_failpoint(Some(Box::new(|at| {
                (at == "worktree-remove:files-gone").then_some(false)
            })));
            let first = native_side(&s, "wt", 0);
            sgd_core::native_write::set_failpoint(None);
            assert!(matches!(first, Outcome::Partial(_)), "{case}: {first:?}");
            assert!(!wt.join("a.txt").exists() && !wt.join("sub").exists(), "{case}: the files are gone");

            write(&wt, "sub/deep/b.txt", text);
            if with_its_second {
                give_the_entry_the_files_second(&wt, "sub/deep/b.txt");
            }
            let second = native_side(&s, "wt", 0);
            evidence(&format!("outside a sparse checkout after a stop, {case}"), format!("{second:?}"));
            // (still there: the marker counted, so this was not the status's answer)
            let is_marked = s.native.join(".git/worktrees/wt/sgd-removing").exists();
            if second == Outcome::Done || std::fs::read_to_string(&file).ok().as_deref() != Some(text) || !is_marked {
                wrong.push(format!("{case}: {second:?}; there: {}; marked: {is_marked}", file.exists()));
                continue;
            }
            std::fs::remove_file(&file).unwrap();
            let third = native_side(&s, "wt", 0);
            if third != Outcome::Done || wt.exists() {
                wrong.push(format!("{case}: without the file: {third:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// As if the file at `path` had been checked out in the second in which it was written: whoever compares it has to read it.
fn give_the_entry_the_files_second(folder: &Path, path: &str) {
    let mut index = git2::Repository::open(folder).unwrap().index().unwrap();
    let mut entry = index.get_path(Path::new(path), 0).unwrap();
    assert!(entry.flags_extended & 0x4000 != 0, "the file is marked as left out");
    let meta = std::fs::symlink_metadata(folder.join(path)).unwrap();
    let seconds = |time: std::io::Result<std::time::SystemTime>| {
        time.unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i32
    };
    // (the time of the index that stands for the change is the creation's on Windows)
    #[cfg(unix)]
    let changed = std::os::unix::fs::MetadataExt::ctime(&meta) as i32;
    #[cfg(not(unix))]
    let changed = seconds(meta.created());
    entry.mtime = git2::IndexTime::new(seconds(meta.modified()), 1);
    entry.ctime = git2::IndexTime::new(changed, 1);
    entry.file_size = meta.len() as u32;
    (entry.ino, entry.dev) = (0, 0);
    index.add(&entry).unwrap();
    index.write().unwrap();
}
