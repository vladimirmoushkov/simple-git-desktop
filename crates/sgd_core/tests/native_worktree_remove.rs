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
    for _ in 0..force {
        args.push("--force");
    }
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
    assert_eq!(actual, expected, "outcome of {context}");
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
    let s = sides("rm_refusals", &["wts/locked", "wts/reason", "wts/gone", "wts/lockedgone"]);
    // not a worktree, and the main one (named as a linked one: the app never does, the engine still answers as Git)
    let outcome = remove_both(&s, "nowhere", 0, "not a worktree");
    assert!(matches!(&outcome, Outcome::Failed(128, text) if text.contains("is not a working tree")), "{outcome:?}");
    let main = format!("repo");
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
    assert_eq!(actual, expected, "the main worktree ({main})");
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
    // a folder that is gone: the registration goes (and a locked one is refused like any locked one)
    both(&s, |root| {
        std::fs::remove_dir_all(root.join("wts/gone")).unwrap();
        std::fs::remove_dir_all(root.join("wts/lockedgone")).unwrap();
    });
    for (repo, root) in [(&s.git, &s.git_root), (&s.native, &s.native_root)] {
        git_ok(repo, &["worktree", "lock", "--", &root.join("wts/lockedgone").display().to_string()]);
    }
    assert_eq!(remove_both(&s, "wts/gone", 0, "missing folder"), Outcome::Done);
    let outcome = remove_both(&s, "wts/lockedgone", 0, "locked and missing");
    assert!(matches!(outcome, Outcome::Failed(128, _)), "{outcome:?}");
    assert_eq!(remove_both(&s, "wts/lockedgone", 2, "locked and missing, forced twice"), Outcome::Done);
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
    for force in [0] {
        let outcome = remove_both(&s, "wts/populated", force, "populated submodule");
        assert!(
            matches!(&outcome, Outcome::Failed(128, text) if text.contains("working trees containing submodules cannot be moved or removed")),
            "{outcome:?}"
        );
    }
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
    // an ignored junction: the status of this engine does not read through it, so a removal without force is refused
    // (nothing changed); forced, the junction goes as a link
    junction(&s.native_root.join("wts/ignored/ign"), &outside);
    junction(&s.native_root.join("wts/forced/jn"), &outside);
    let outcome = native_side(&s, "wts/ignored", 0);
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert!(s.native_root.join("wts/ignored/ign").exists() && outside.join("keep.txt").exists());
    assert_eq!(native_side(&s, "wts/ignored", 1), Outcome::Done);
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
            "worktree-remove:proved",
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

/// Git does not look for untracked files when `status.showUntrackedFiles` is `no`, and deletes them. This engine
/// refuses instead (nothing changed), because it cannot tell what the person would lose.
#[test]
fn hidden_untracked_files_are_not_deleted_silently() {
    let s = sides("rm_show_no", &["wts/one"]);
    both(&s, |root| append(root, "wts/one/u.txt", "untracked\n"));
    git_ok(&s.native, &["config", "status.showUntrackedFiles", "no"]);
    let outcome = native_side(&s, "wts/one", 0);
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert_eq!(std::fs::read_to_string(s.native_root.join("wts/one/u.txt")).unwrap(), "untracked\n");
    assert!(s.native.join(".git/worktrees/one").exists());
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
