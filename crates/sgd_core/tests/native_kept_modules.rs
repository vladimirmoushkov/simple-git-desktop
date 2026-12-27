//! The repositories that the submodules of a linked worktree have in its registration, against every call that deletes a
//! registration. A known difference from Git, which these tests show beside it: when the worktree's folder is gone, Git 2.56.1
//! deletes them with the commits that are nowhere else. (With the folder there and `--force` both do.)

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, HalfMadeKind, HalfMadeRefusal, Worktree, half_made_refusal};
use std::path::{Path, PathBuf};
use support::*;

const NAME: &str = "libs/one";

struct Made {
    dir: PathBuf,
    folder: PathBuf,
    admin: PathBuf,
    /// The repository of the submodule, and the commit that is only there.
    repository: PathBuf,
    commit: String,
}

fn repository(sb: &Sandbox, name: &str) -> PathBuf {
    let dir = sb.path(name);
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    write(&dir, "a.txt", "a\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    dir
}

/// The worktree `side` with a submodule in which a commit was made.
fn made(sb: &Sandbox) -> Made {
    allow_folders();
    let library = repository(sb, "library");
    let dir = repository(sb, "repo");
    let file = ["-c", "protocol.file.allow=always"];
    git_ok(&dir, &[&file[..], &["submodule", "--quiet", "add", library.to_str().unwrap(), NAME]].concat());
    git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-m", "with a submodule"]);
    let folder = sb.path("side");
    git_ok(&dir, &["worktree", "add", "-q", "-b", "side", folder.to_str().unwrap()]);
    git_ok(&folder, &[&file[..], &["submodule", "--quiet", "update", "--init"]].concat());
    let inside = folder.join(NAME);
    write(&inside, "new.txt", "only here\n");
    git_ok(&inside, &["add", "."]);
    git_dated_ok(&inside, T0 + 2, &["commit", "-q", "-m", "only here"]);
    let commit = git_ok(&inside, &["rev-parse", "HEAD"]).trim().to_string();
    let admin = dir.join(".git/worktrees/side");
    Made { repository: admin.join("modules").join(NAME), dir, folder, admin, commit }
}

impl Made {
    fn tree(&self) -> Worktree {
        let all = native().worktrees(&location(&self.dir)).unwrap();
        all.into_iter().find(|tree| !tree.is_main).expect("the linked worktree")
    }

    /// The commit can still be read, from the repository in the registration.
    fn has_the_commit_in(&self, repository: &Path) -> bool {
        git2::Repository::open_bare(repository)
            .is_ok_and(|repo| repo.find_commit(git2::Oid::from_str(&self.commit).unwrap()).is_ok())
    }

    /// What is refused is said by name, with the place.
    fn is_named(&self, text: &str) {
        assert!(
            text.contains(NAME) && text.contains("modules") && text.contains("in the copy, not in the original"),
            "{text}"
        );
    }
}

/// The folder is missing, or it is there and the removal is forced.
#[test]
fn a_removal_keeps_a_submodules_only_repository() {
    for (missing, force) in [(true, 0), (true, 1), (true, 2), (false, 0), (false, 1), (false, 2)] {
        let what = format!("missing {missing}, force {force}");
        for by_git in [true, false] {
            let sb = Sandbox::new("kept_modules_remove");
            let made = made(&sb);
            if missing {
                std::fs::remove_dir_all(&made.folder).unwrap();
            }
            if by_git {
                let mut args = vec!["worktree", "remove"];
                args.extend(std::iter::repeat_n("--force", force as usize));
                args.push(made.folder.to_str().unwrap());
                let done = common::command().current_dir(&made.dir).args(&args).output().unwrap();
                assert_eq!(done.status.success(), missing || force > 0, "{what}: {done:?}");
                assert_eq!(made.has_the_commit_in(&made.repository), !missing && force == 0, "{what}");
                continue;
            }
            let outcome = native().remove_worktree_with(&location(&made.dir), &made.tree(), force);
            if !missing && force > 0 {
                outcome.expect(&what);
                assert!(!made.has_the_commit_in(&made.repository), "{what}: as with Git");
                continue;
            }
            let error = outcome.expect_err(&what);
            match (missing, force) {
                // (Git's own words)
                (false, 0) => assert!(format!("{error:#}").contains("containing submodules"), "{what}: {error:#}"),
                _ => made.is_named(&format!("{error:#}")),
            }
            assert!(made.has_the_commit_in(&made.repository), "{what}");
            assert_eq!(made.folder.join(NAME).join("new.txt").exists(), !missing, "{what}: nothing was changed");
        }
    }
}

/// `git worktree prune` deletes it; no call of the engine prunes, so a worktree that is added meanwhile, and one of the same
/// name, leave the registration alone.
#[test]
fn nothing_prunes_a_registration_on_the_way() {
    let sb = Sandbox::new("kept_modules_prune");
    let made = made(&sb);
    std::fs::remove_dir_all(&made.folder).unwrap();
    let (git, at) = (native(), location(&made.dir));
    git.add_worktree(&at, &sb.path("other"), "other", Some("main"), None, &Cancel::new()).unwrap();
    git.create_branch(&at, "more").unwrap();
    git.worktrees(&at).unwrap();
    let other = git.worktrees(&at).unwrap().into_iter().find(|tree| tree.path.ends_with("other")).unwrap();
    git.remove_worktree(&at, &other).unwrap();
    assert!(made.has_the_commit_in(&made.repository));
    git_ok(&made.dir, &["worktree", "prune", "--expire", "now"]);
    assert!(!made.repository.exists(), "Git's own prune takes it");
}

/// Without a repository in it the registration goes as before: no `modules`, an empty one, one with empty folders.
#[test]
fn a_registration_without_a_repository_goes() {
    for modules in [None, Some(""), Some("libs/one")] {
        let sb = Sandbox::new("kept_modules_empty");
        let made = made(&sb);
        std::fs::remove_dir_all(&made.folder).unwrap();
        std::fs::remove_dir_all(made.admin.join("modules")).unwrap();
        if let Some(inside) = modules {
            std::fs::create_dir_all(made.admin.join("modules").join(inside)).unwrap();
        }
        native().remove_worktree(&location(&made.dir), &made.tree()).unwrap();
        assert!(!made.admin.exists(), "{modules:?}");
    }
}

/// A damaged repository, and a folder that cannot be read, are kept too.
#[test]
fn what_cannot_be_read_counts_as_a_repository() {
    let sb = Sandbox::new("kept_modules_unread");
    let made = made(&sb);
    std::fs::remove_dir_all(&made.folder).unwrap();
    std::fs::write(made.repository.join("HEAD"), "nonsense").unwrap();
    std::fs::remove_file(made.repository.join("config")).unwrap();
    let error = native().remove_worktree(&location(&made.dir), &made.tree()).unwrap_err();
    made.is_named(&format!("{error:#}"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let above = made.admin.join("modules/libs");
        let mode = |mode| std::fs::set_permissions(&above, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        if std::fs::read_dir(&above).is_ok() {
            // (root reads everything)
            mode(0o755);
            return;
        }
        let error = native().remove_worktree(&location(&made.dir), &made.tree()).unwrap_err();
        mode(0o755);
        assert!(format!("{error:#}").contains("could not be looked at"), "{error:#}");
    }
    assert!(made.repository.join("objects").exists());
}

/// A submodule that comes while the folder is deleted: the registration stays, and the next removal names it.
#[test]
fn one_that_comes_during_the_removal_is_kept() {
    let sb = Sandbox::new("kept_modules_meanwhile");
    let made = made(&sb);
    let aside = sb.path("aside");
    std::fs::rename(made.admin.join("modules"), &aside).unwrap();
    std::fs::remove_dir_all(made.folder.join(NAME)).unwrap();
    std::fs::create_dir(made.folder.join(NAME)).unwrap();
    let to = made.admin.join("modules");
    set_failpoint(Some(Box::new(move |step| {
        if step == "worktree-remove:registration" {
            std::fs::rename(&aside, &to).unwrap();
        }
        None
    })));
    let outcome = native().remove_worktree(&location(&made.dir), &made.tree());
    set_failpoint(None);
    made.is_named(&format!("{:#}", outcome.unwrap_err()));
    assert!(made.has_the_commit_in(&made.repository));
    made.is_named(&format!("{:#}", native().remove_worktree(&location(&made.dir), &made.tree()).unwrap_err()));
    assert!(made.has_the_commit_in(&made.repository));
}

/// The registration has the mark of a making that was stopped: by hand, since no making puts a submodule into it.
#[test]
fn a_half_made_worktree_with_one_stays() {
    for at_step in [false, true] {
        let sb = Sandbox::new("kept_modules_half");
        let made = made(&sb);
        std::fs::write(made.admin.join("locked"), "initializing\n").unwrap();
        std::fs::remove_file(made.admin.join("index")).unwrap();
        let (git, at) = (native(), location(&made.dir));
        let aside = sb.path("aside");
        let modules = made.admin.join("modules");
        sgd_core::native_write::half_made::set_needed_quiet(Some(std::time::Duration::ZERO));
        let lost = git.lost_with_half_made_worktree(&at, "side").unwrap();
        if at_step {
            std::fs::rename(&modules, &aside).unwrap();
            set_failpoint(Some(Box::new(move |step| {
                if step == "half-made:registration" {
                    std::fs::rename(&aside, &modules).unwrap();
                }
                None
            })));
        }
        let outcome = git.remove_half_made_worktree(&at, "side", &lost, true);
        set_failpoint(None);
        sgd_core::native_write::half_made::set_needed_quiet(None);
        made.is_named(&format!("{:#}", outcome.unwrap_err()));
        assert!(made.has_the_commit_in(&made.repository), "at the step: {at_step}");
        assert!(made.folder.join(NAME).join("new.txt").exists(), "at the step: {at_step}");
    }
}

/// A registration that an earlier removal gave the final name.
#[test]
fn a_leftover_with_one_is_only_named() {
    let sb = Sandbox::new("kept_modules_leftover");
    let made = made(&sb);
    std::fs::remove_dir_all(&made.folder).unwrap();
    let name = "sgd-gone-worktree-0123456789abcdef";
    let gone = made.dir.join(".git").join(name);
    std::fs::rename(&made.admin, &gone).unwrap();
    let (git, at) = (native(), location(&made.dir));
    let kept = gone.join("modules").join(NAME);
    let found = git.half_made_worktrees(&at).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].kind, found[0].id.as_str()), (HalfMadeKind::Unproven, name));
    let error = git.remove_half_made_worktree(&at, name, &Default::default(), true).unwrap_err();
    assert!(matches!(half_made_refusal(&error), Some(HalfMadeRefusal::Unproven(_))), "{error:#}");
    assert!(made.has_the_commit_in(&kept));
    // the next removal cleans up what others left, and names this
    let notes = git.remove_submodule(&at, NAME, &Default::default()).unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    made.is_named(&notes[0]);
    assert!(made.has_the_commit_in(&kept));
}

/// The making of a worktree fails after a hook, or another program, put a submodule into the new registration.
#[test]
fn the_undo_of_a_new_worktree_keeps_one() {
    let sb = Sandbox::new("kept_modules_undo");
    let made = made(&sb);
    let (from, to) = (made.admin.join("modules"), made.dir.join(".git/worktrees/other/modules"));
    let there = to.clone();
    set_failpoint(Some(Box::new(move |step| {
        if step != "add:index" {
            return None;
        }
        std::fs::rename(&from, &there).unwrap();
        Some(false)
    })));
    let to_make = sb.path("other");
    let outcome = native().add_worktree(&location(&made.dir), &to_make, "other", Some("main"), None, &Cancel::new());
    set_failpoint(None);
    made.is_named(&format!("{:#}", outcome.expect_err("the step fails")));
    assert!(made.has_the_commit_in(&to.join(NAME)));
}

/// Removing the submodule itself, in the linked worktree: its repository stays, as with Git.
#[test]
fn removing_the_submodule_leaves_its_repository() {
    let sb = Sandbox::new("kept_modules_submodule");
    let made = made(&sb);
    let (git, at) = (native(), location(&made.folder));
    let lost = git.lost_with_submodule(&at, NAME).unwrap();
    git.remove_submodule(&at, NAME, &lost).unwrap();
    assert!(!made.folder.join(NAME).exists() && made.has_the_commit_in(&made.repository));
}

/// The way out that the message names, from start to finish: the copy opens here and in Git, with the commit, the stash and what
/// was staged; the original is as it was; and once that is deleted the worktree goes.
#[test]
fn the_way_out_of_the_message_works() {
    let sb = Sandbox::new("kept_modules_way_out");
    let made = made(&sb);
    let inside = made.folder.join(NAME);
    write(&inside, "l.txt", "stashed\n");
    git_ok(&inside, &["add", "l.txt"]);
    git_ok(&inside, &["-c", "user.name=x", "-c", "user.email=x@example.com", "stash", "push", "-q", "-m", "a stash"]);
    write(&inside, "staged.txt", "staged\n");
    git_ok(&inside, &["add", "staged.txt"]);
    std::fs::remove_dir_all(&made.folder).unwrap();
    let text = format!("{:#}", native().remove_worktree(&location(&made.dir), &made.tree()).unwrap_err());
    let place = made.repository.file_name().unwrap().to_str().unwrap();
    assert!(text.contains(&format!("{place}. Commits")), "the folder itself is named: {text}");

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
            match entry.file_type().unwrap().is_dir() {
                true => copy(&entry.path(), &to.join(entry.file_name())),
                false => drop(std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap()),
            }
        }
    }
    let before = std::fs::read(made.repository.join("config")).unwrap();
    let saved = sb.path("saved");
    copy(&made.repository, &saved.join(".git"));
    let config = std::fs::read_to_string(saved.join(".git/config")).unwrap();
    let lines: Vec<&str> = config.lines().filter(|line| !line.trim_start().starts_with("worktree")).collect();
    assert_eq!(lines.len() + 1, config.lines().count());
    std::fs::write(saved.join(".git/config"), lines.join("\n") + "\n").unwrap();

    // in Git
    assert_eq!(git_ok(&saved, &["rev-parse", "HEAD"]).trim(), made.commit);
    assert!(git_ok(&saved, &["stash", "list"]).contains("a stash"));
    assert_eq!(git_ok(&saved, &["show", ":staged.txt"]), "staged\n");
    // and here
    let git = native();
    let at = git.open(&saved).unwrap();
    assert_eq!(git.resolve_tip(&at).unwrap(), Some(made.commit.clone()));
    let stashes = git.stashes(&at).unwrap();
    assert_eq!(stashes.len(), 1, "{stashes:?}");
    let status = git.status(&at).unwrap();
    assert!(status.unread.is_empty() && status.changes.iter().any(|row| row.path == "staged.txt"), "{status:?}");

    assert_eq!(std::fs::read(made.repository.join("config")).unwrap(), before);
    std::fs::remove_dir_all(&made.repository).unwrap();
    git.remove_worktree(&location(&made.dir), &made.tree()).unwrap();
    assert!(!made.admin.exists());
}

/// Every message whose way out would be `git worktree prune` or `remove` warns of it.
#[test]
fn no_message_sends_the_person_to_a_command_that_deletes_it() {
    for kept in [true, false] {
        let sb = Sandbox::new("kept_modules_advice");
        let made = made(&sb);
        std::fs::remove_dir_all(&made.folder).unwrap();
        if !kept {
            std::fs::remove_dir_all(made.admin.join("modules")).unwrap();
        }
        let (git, at) = (native(), location(&made.dir));
        git_ok(&made.dir, &["branch", "more"]);
        let add = || git.add_worktree(&at, &made.folder, "again", Some("main"), None, &Cancel::new()).unwrap_err();
        let delete = || git.delete_branch(&at, "more").unwrap_err();
        let mut texts = vec![("missing", "already registered", add())];
        std::fs::write(made.admin.join("locked"), "").unwrap();
        texts.push(("missing and locked", "missing but locked", add()));
        std::fs::remove_file(made.admin.join("locked")).unwrap();
        std::fs::write(made.admin.join("HEAD"), "").unwrap();
        texts.push(("HEAD is damaged", "side' cannot be read", delete()));
        std::fs::remove_file(made.admin.join("gitdir")).unwrap();
        texts.push(("HEAD is damaged, the folder is not known", "worktree 'side' cannot be read", delete()));
        for (state, own, error) in texts {
            let text = format!("{error:#}");
            assert!(text.contains(own) && text.contains("prune"), "{state}: {text}");
            assert_eq!(text.contains("Do not run 'git worktree prune'"), kept, "{state}: {text}");
            if kept {
                made.is_named(&text);
            }
        }
    }
}

/// The refusal says how much would be lost, in the submodules of submodules too; what cannot be counted is never "nothing".
#[test]
fn the_refusal_counts_what_would_be_lost() {
    let refused = |prepare: &dyn Fn(&Sandbox, &Made)| {
        let sb = Sandbox::new("kept_modules_count");
        let made = made(&sb);
        prepare(&sb, &made);
        std::fs::remove_dir_all(&made.folder).unwrap();
        let error = native().remove_worktree(&location(&made.dir), &made.tree()).unwrap_err();
        made.is_named(&format!("{error:#}"));
        assert!(made.has_the_commit_in(&made.repository));
        format!("{error:#}")
    };
    let one = refused(&|_, _| {});
    assert!(one.contains("1 commit that no remote branch has"), "{one}");
    assert!(!one.contains("stash that") && one.contains("as far as the last fetch tells"), "{one}");

    let stash = refused(&|_, made| {
        write(&made.folder.join(NAME), "new.txt", "changed\n");
        git_ok(&made.folder.join(NAME), &["stash", "-q"]);
    });
    assert!(stash.contains("1 commit that no remote branch has and 1 stash"), "{stash}");

    let nothing = refused(&|_, made| {
        let inside = made.folder.join(NAME);
        git_ok(&inside, &["update-ref", "refs/remotes/origin/more", "HEAD"]);
    });
    assert!(nothing.contains("Every commit there is on a remote branch"), "{nothing}");

    let nested = refused(&|sb, made| {
        let inner = made.repository.join("modules/inner");
        std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
        let from = repository(sb, "inner");
        git_ok(&from, &["clone", "-q", "--bare", ".", inner.to_str().unwrap()]);
    });
    assert!(nested.contains("2 commits that no remote branch has"), "{nested}");

    // (what a file manager leaves in a folder above is not the submodule `libs`)
    let shown_once = refused(&|_, made| {
        std::fs::write(made.repository.parent().unwrap().join(".DS_Store"), "x").unwrap();
    });
    assert!(shown_once.contains("1 commit that no remote branch has"), "{shown_once}");

    let rest = refused(&|_, made| {
        let other = made.admin.join("modules/rest");
        std::fs::create_dir_all(other.join("objects")).unwrap();
        std::fs::write(other.join("index"), "x").unwrap();
    });
    assert!(rest.contains("submodules") && rest.contains("rest") && rest.contains("could not be counted"), "{rest}");

    let damaged = refused(&|_, made| {
        std::fs::write(made.repository.join("refs/heads/broken"), "no id\n").unwrap();
    });
    assert!(damaged.contains("could not be counted") && !damaged.contains("Every commit"), "{damaged}");
}

/// Cancelled while it counts: nothing is deleted.
#[test]
fn a_cancelled_count_deletes_nothing() {
    let sb = Sandbox::new("kept_modules_cancel");
    let made = made(&sb);
    std::fs::remove_dir_all(&made.folder).unwrap();
    let cancel = Cancel::new();
    cancel.cancel();
    native().remove_worktree_with_cancel(&location(&made.dir), &made.tree(), 0, &cancel).unwrap_err();
    assert!(made.has_the_commit_in(&made.repository));
}
