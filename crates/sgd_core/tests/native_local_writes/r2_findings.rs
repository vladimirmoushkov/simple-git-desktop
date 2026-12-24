//! Review round 2 of nogit/wire-switch: M1 (a switch during a cherry-pick or revert of several commits) and L1 (a
//! `MERGE_AUTOSTASH` goes to the stash list on a switch). Every case runs Git in one copy and the engine in the other.

use super::g2fix3_writer::commit_all;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{switch_branch, switch_branch_with_notices};

/// Two commits on `side`, one commit on `main` that conflicts with the first, then `cherry-pick` or `revert` of the
/// two with the first step resolved and committed: only `sequencer/` is left.
fn sequenced(pair: &Pair, verb: &str) {
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "side", "main"]);
        write(d, "a.txt", "side a\n");
        commit_all(d, T0 + 200, "p1");
        write(d, "b.txt", "side b\n");
        commit_all(d, T0 + 260, "p2");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "a.txt", "main a\n");
        commit_all(d, T0 + 320, "main a");
        if verb == "revert" {
            // reverting p1 then p2 on top of side: both revert cleanly, so make the first conflict by editing p1's line
            git_ok(d, &["switch", "-q", "side"]);
            write(d, "a.txt", "later a\n");
            commit_all(d, T0 + 380, "later");
            let out = git_dated_try(d, T0 + 440, &["revert", "--no-edit", "side~2", "side~1"]);
            assert!(!out.ok(), "the first revert conflicts: {}", out.text());
        } else {
            let out = git_dated_try(d, T0 + 440, &["cherry-pick", "side~1", "side"]);
            assert!(!out.ok(), "the first pick conflicts: {}", out.text());
        }
        write(d, "a.txt", "resolved\n");
        git_ok(d, &["add", "a.txt"]);
        git_dated_ok(d, T0 + 500, &["commit", "--no-edit", "-q"]);
        // between the steps the folder is `sequencer/` alone
        assert!(git_dir(d).join("sequencer/todo").is_file(), "the todo is left");
        assert!(!git_dir(d).join("CHERRY_PICK_HEAD").exists() && !git_dir(d).join("REVERT_HEAD").exists());
    });
}

fn refused_like_git(pair: &Pair, what: &str) {
    let oracle = git_try(&pair.git, &["switch", "-q", "other"]);
    assert_eq!(oracle.code, 128, "{what}: {}", oracle.text());
    let before = snapshot(&pair.native);
    let ours = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err(what);
    assert_eq!(format!("{ours:#}").trim(), oracle.stderr.trim(), "{what}: Git's two sentences");
    assert_eq!(snapshot(&pair.native), before, "{what}: nothing changed");
}

#[test]
fn a_switch_between_the_steps_of_a_cherry_pick_is_refused_like_gits() {
    let sb = Sandbox::new("r2_m1_pick");
    let pair = Pair::new(&sb);
    sequenced(&pair, "cherry-pick");
    refused_like_git(&pair, "cherry-pick");
}

#[test]
fn a_switch_between_the_steps_of_a_revert_is_refused_like_gits() {
    let sb = Sandbox::new("r2_m1_revert");
    let pair = Pair::new(&sb);
    sequenced(&pair, "revert");
    refused_like_git(&pair, "revert");
}

#[test]
fn a_merge_autostash_goes_to_the_stash_list_on_a_switch_as_it_does_in_git() {
    for existing in [false, true] {
        let sb = Sandbox::new("r2_l1");
        let pair = Pair::new(&sb);
        pair.both(|d| {
            if existing {
                write(d, "a.txt", "old stash\n");
                git_dated_ok(d, T0 + 150, &["stash", "push", "-q", "-m", "earlier"]);
            }
            write(d, "a.txt", "stashed\n");
        });
        // the same commit in both copies: the stash commit is made by Git, once, and copied as an object
        let id = git_dated_ok(&pair.git, T0 + 160, &["stash", "create"]).trim().to_string();
        pair.both(|d| git_ok(d, &["checkout", "-q", "--", "a.txt"]));
        let objects_from = git_dir(&pair.git).join("objects");
        let objects_to = git_dir(&pair.native).join("objects");
        for hash in git_ok(&pair.git, &["rev-list", "--objects", "--no-walk", &id]).lines() {
            let hash = hash.split_whitespace().next().unwrap();
            let (folder, rest) = hash.split_at(2);
            let from = objects_from.join(folder).join(rest);
            if from.is_file() && !objects_to.join(folder).join(rest).exists() {
                std::fs::create_dir_all(objects_to.join(folder)).unwrap();
                std::fs::copy(&from, objects_to.join(folder).join(rest)).unwrap();
            }
        }
        pair.both(|d| std::fs::write(git_dir(d).join("MERGE_AUTOSTASH"), format!("{id}\n")).unwrap());
        let oracle = git_try(&pair.git, &["switch", "-q", "other"]);
        assert!(oracle.ok(), "{}", oracle.text());
        let ours =
            switch_branch_with_notices(&native(), &pair.location(), "other", &Cancel::new()).expect("the switch");
        assert!(oracle.stderr.contains("Autostash exists; creating a new stash entry."), "{}", oracle.text());
        assert!(
            ours.iter().any(|note| note.contains("Autostash exists; creating a new stash entry.")),
            "the person is told: {ours:?}"
        );
        assert!(!git_dir(&pair.git).join("MERGE_AUTOSTASH").exists());
        assert!(!git_dir(&pair.native).join("MERGE_AUTOSTASH").exists(), "the file is gone, the stash has it");
        assert_same(&format!("l1 existing {existing}"), &pair);
        assert_eq!(
            git_ok(&pair.git, &["stash", "list"]),
            git_ok(&pair.native, &["stash", "list"]),
            "the same stash list"
        );
    }
}

/// `other` changes `a.txt` and `b.txt` and adds `c.txt`; the copy has a changed `a.txt`, a staged `b.txt` and an
/// untracked `c.txt`: Git's three lists, in its order, under one "Aborting".
#[test]
fn l2_staged_changed_and_untracked_files_are_three_lists_like_gits() {
    let sb = Sandbox::new("r2_l2");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "other"]);
        write(d, "a.txt", "other a\n");
        write(d, "b.txt", "other b\n");
        commit_all(d, T0 + 300, "other changes");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "a.txt", "local a\n");
        write(d, "b.txt", "staged b\n");
        git_ok(d, &["add", "b.txt"]);
        write(d, "c.txt", "local c\n");
    });
    let oracle = git_try(&pair.git, &["switch", "-q", "other"]);
    assert_eq!(oracle.code, 1, "{}", oracle.text());
    assert!(oracle.stderr.matches("error:").count() == 3, "Git prints three lists: {}", oracle.stderr);
    let before = snapshot(&pair.native);
    let ours = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("refused");
    assert_eq!(format!("{ours:#}").trim(), oracle.stderr.trim());
    assert_eq!(snapshot(&pair.native), before, "nothing changed");
}

/// L5: `git worktree remove` of a folder with changes or untracked files says one sentence, whatever the change is;
/// ours adds that nothing was deleted.
#[test]
fn l5_removing_a_worktree_with_local_changes_says_gits_sentence() {
    use sgd_core::native_write::checkout_guards::changes_for;
    use sgd_core::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
    for (what, make) in [
        ("changed", (|d: &std::path::Path| write(d, "a.txt", "changed\n")) as fn(&std::path::Path)),
        // a staged change counts as well (an untracked file is the caller's own look, not the proof's)
        ("staged", |d: &std::path::Path| {
            write(d, "a.txt", "staged\n");
            git_ok(d, &["add", "a.txt"]);
        }),
    ] {
        let sb = Sandbox::new("r2_l5");
        let pair = Pair::new(&sb);
        let linked = sb.path("linked");
        let linked_text = linked.to_string_lossy().replace('\\', "/");
        git_ok(&pair.git, &["worktree", "add", "-q", "--detach", &linked_text, "main"]);
        make(&linked);
        let oracle = git_try(&pair.git, &["worktree", "remove", &linked_text]);
        assert_eq!(oracle.code, 128, "{}", oracle.text());
        // the engine opens the linked worktree as the app does and asks the same question
        let repo = git2::Repository::open(&linked).unwrap();
        let head = repo.head().unwrap().peel_to_tree().unwrap();
        let empty = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
        let changes = changes_for(&repo, Some(&head), &empty, "remove a worktree").unwrap();
        let git = native();
        let location = location(&linked);
        let request = MoveRequest {
            git: &git,
            location: &location,
            operation: "remove a worktree",
            wording: Wording::REMOVE_WORKTREE,
            changes: &changes,
            reading: sgd_core::native_write::worktree_guard::Reading::new(&sgd_core::Cancel::new()),
        };
        let error = prove_move(&request, &repo, &repo.index().unwrap()).err().expect("refused");
        // Git prints the folder as it resolved it (8.3 short names on this machine): the sentence around it is compared
        let around = |text: &str| {
            let text = text.trim().to_string();
            let (head, rest) = text.split_once("'").expect("a quoted folder");
            let (_, tail) = rest.split_once("' ").expect("the quote ends");
            format!("{head}'<folder>' {tail}")
        };
        assert_eq!(around(&error.to_string()), format!("{}\nNothing was deleted.", around(&oracle.stderr)), "{what}");
        assert!(error.to_string().contains("/r2_l5-"), "{what}: the folder is named");
    }
}

/// L9: the branch renames `a.txt` to `A.TXT` and the disk already has `A.TXT`. Git switches. This engine refuses, with
/// the reason as it is (a rename in capitals only), not as "untracked files would be overwritten".
#[test]
fn l9_a_case_only_rename_the_disk_already_has_is_refused_for_what_it_is() {
    let sb = Sandbox::new("r2_l9");
    let pair = Pair::new(&sb);
    if !super::g2fix3_writer::disk_ignores_case(&pair.native) {
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        git_ok(d, &["switch", "-q", "-c", "t", "main"]);
        git_ok(d, &["mv", "a.txt", "tmp.txt"]);
        git_ok(d, &["mv", "tmp.txt", "A.TXT"]);
        git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "rename in capitals"]);
        git_ok(d, &["switch", "-q", "main"]);
        // the person already renamed it on the disk (the index still says a.txt)
        std::fs::rename(d.join("a.txt"), d.join("tmp.txt")).unwrap();
        std::fs::rename(d.join("tmp.txt"), d.join("A.TXT")).unwrap();
    });
    let oracle = git_try(&pair.git, &["switch", "-q", "t"]);
    assert!(oracle.ok(), "Git switches: {}", oracle.text());
    let before = snapshot(&pair.native);
    let ours = switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect_err("refused");
    let text = format!("{ours:#}");
    assert!(text.contains("renames a file in capitals only"), "{text}");
    assert!(!text.contains("untracked"), "{text}");
    assert!(text.contains("A.TXT (renamed from a.txt)"), "{text}");
    assert_eq!(snapshot(&pair.native), before, "nothing changed");
}

/// L4: a HEAD that cannot be replaced (held open by another program) is named in the failure, in Git's words, not
/// with the operating system's raw text.
#[cfg(windows)]
#[test]
fn l4_a_head_that_cannot_be_replaced_is_named_in_gits_words() {
    use sgd_core::native_write::head::detach_head_for_tests;
    use sgd_core::native_write::identity::Ident;
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("r2_l4");
    let pair = Pair::new(&sb);
    let admin = git_dir(&pair.native);
    let target = crate::common::oid(git_ok(&pair.native, &["rev-parse", "other"]).trim());
    let old = crate::common::oid(git_ok(&pair.native, &["rev-parse", "main"]).trim());
    let who = Ident { name: COMMITTER.0.to_string(), email: COMMITTER.1.to_string() };
    let before = std::fs::read(admin.join("HEAD")).unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(admin.join("HEAD")).unwrap();
    let error = detach_head_for_tests(&admin, old, target, &who, "checkout: moving").expect_err("HEAD is held");
    drop(held);
    let text = format!("{error:#}");
    assert!(text.contains("update_ref failed for ref 'HEAD': couldn't set 'HEAD'"), "{text}");
    assert!(!text.contains("os error"), "{text}");
    assert_eq!(std::fs::read(admin.join("HEAD")).unwrap(), before, "HEAD is as it was");
    assert!(!admin.join("HEAD.lock").exists(), "no lock is left");
}

/// I2 of the pull review: a stop where nothing was changed leaves no `sgd-written` record; one where files were
/// written keeps it (the next try accepts those files).
#[test]
fn i2_the_record_of_written_files_is_left_only_where_something_was_written() {
    use super::g2_common::add_edit_branch;
    use sgd_core::native_write::set_failpoint;
    let record = |d: &std::path::Path| git_dir(d).join("sgd-written").exists();
    for (stop_at, expected) in [("worktree:removals", false), ("worktree:writes", false), ("worktree:index", true)] {
        let sb = Sandbox::new("r2_i2");
        let pair = Pair::new(&sb);
        add_edit_branch(&pair);
        let before = snapshot(&pair.native);
        set_failpoint(Some(Box::new(move |name| (name == stop_at).then_some(false))));
        let result = switch_branch(&native(), &pair.location(), "edit", &Cancel::new());
        set_failpoint(None);
        assert!(result.is_err(), "{stop_at}: the switch stopped");
        assert_eq!(record(&pair.native), expected, "{stop_at}: the record is there only if files were written");
        if !expected {
            assert_eq!(snapshot(&pair.native), before, "{stop_at}: nothing changed");
            let leftovers: Vec<_> = std::fs::read_dir(git_dir(&pair.native))
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("sgd-written"))
                .collect();
            assert!(leftovers.is_empty(), "{stop_at}: no record or temporary file: {leftovers:?}");
        }
    }
}

/// N2: Git reads only the first word of `sequencer/todo` (after any white space), and only when a space or a tab
/// follows it. Hand-edited files are switched over or refused as Git does, with its words for the verb.
#[test]
fn a_hand_edited_todo_is_read_as_gits_first_word_rule() {
    let cases: [(&str, &str); 16] = [
        ("pick", "pick abc subject\n"),
        ("p", "p abc subject\n"),
        ("revert", "revert abc s\n"),
        ("reword is not revert", "r abc s\n"),
        ("reword word", "reword abc s\n"),
        ("comment first", "# c\npick abc s\n"),
        ("comment first revert", "# c\nrevert abc s\n"),
        ("blank first", "\npick abc\n"),
        ("indented", "  pick abc\n"),
        ("tab", "pick\tabc\n"),
        ("revert alone", "revert\n"),
        ("pick alone", "pick\n"),
        ("word then newline then more", "pick\n abc\n"),
        ("word with more", "pickx abc\n"),
        ("capital", "Pick abc\n"),
        ("crlf blank first", "\r\npick abc\n"),
    ];
    for (name, todo) in cases {
        let sb = Sandbox::new("r2_n2");
        let pair = Pair::new(&sb);
        pair.both(|d| {
            git_ok(d, &["branch", "-q", "other-n2"]);
            std::fs::create_dir_all(git_dir(d).join("sequencer")).unwrap();
            std::fs::write(git_dir(d).join("sequencer/todo"), todo).unwrap();
        });
        let oracle = git_try(&pair.git, &["switch", "-q", "other-n2"]);
        let ours = switch_branch(&native(), &pair.location(), "other-n2", &Cancel::new());
        match (oracle.code, ours) {
            (0, Ok(())) => {}
            (128, Err(error)) => assert_eq!(format!("{error:#}").trim(), oracle.stderr.trim(), "{name}"),
            (code, ours) => panic!("{name}: git {code} {}, ours {ours:?}", oracle.text()),
        }
    }
}

/// N4: where the branch has a file and the disk has a folder with untracked files in it, Git names the folder ("directories
/// would lose untracked files in them"), with an untracked file of its own listed after it.
#[test]
fn a_folder_with_untracked_files_where_the_branch_has_a_file_is_named_as_the_folder() {
    for (name, extra_file) in [("folder_only", false), ("folder_and_file", true)] {
        let sb = Sandbox::new("r2_n4");
        let pair = Pair::new(&sb);
        pair.both(|d| {
            git_ok(d, &["switch", "-q", "-c", "filey", "main"]);
            write(d, "d", "d is a file here\n");
            write(d, "e", "e is a file here\n");
            commit_all(d, T0 + 200, "d and e are files");
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "d/sub/x", "untracked\n");
            write(d, "d/y", "untracked too\n");
            if extra_file {
                write(d, "e", "untracked e\n");
            }
        });
        let oracle = git_try(&pair.git, &["switch", "filey"]);
        assert!(!oracle.ok(), "{name}: {}", oracle.text());
        let before = snapshot(&pair.native);
        let ours = switch_branch(&native(), &pair.location(), "filey", &Cancel::new()).expect_err(name);
        assert_eq!(format!("{ours:#}").trim(), oracle.stderr.trim(), "{name}");
        assert_eq!(snapshot(&pair.native), before, "{name}: nothing changed");
    }
}

/// N3: a switch whose HEAD cannot be replaced says what Git says for a symbolic reference (`create_symref`), not the
/// words of a detach.
#[cfg(windows)]
#[test]
fn n3_a_head_that_cannot_be_pointed_at_the_branch_is_named_in_gits_words() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("r2_n3");
    let pair = Pair::new(&sb);
    let admin = git_dir(&pair.native);
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(admin.join("HEAD")).unwrap();
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("HEAD is held");
    drop(held);
    let text = format!("{error:#}");
    assert!(text.contains("error: couldn't set 'HEAD'"), "{text}");
    assert!(text.contains("fatal: unable to update HEAD"), "{text}");
    assert!(!text.contains("update_ref failed") && !text.contains("os error"), "{text}");
}

/// The same in a linked worktree, where Git was told to keep no reflogs: the stash and its log are shared by all
/// worktrees, and the entry must be in the list.
#[test]
fn an_autostash_in_a_linked_worktree_is_in_the_shared_list() {
    for earlier in [false, true] {
        an_autostash_in_a_linked_worktree(earlier);
    }
}

/// `earlier`: there is a stash already, whose log is gone.
fn an_autostash_in_a_linked_worktree(earlier: bool) {
    let sb = Sandbox::new("r2_autostash_linked");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.logAllRefUpdates", "false"]);
        if earlier {
            write(d, "a.txt", "earlier\n");
            git_dated_ok(d, T0 + 150, &["stash", "push", "-q", "-m", "earlier"]);
            std::fs::remove_file(git_dir(d).join("logs/refs/stash")).unwrap();
        }
        let linked = d.with_extension("linked");
        git_ok(d, &["worktree", "add", "-q", "--detach", linked.to_str().unwrap(), "main"]);
        write(&linked, "a.txt", "stashed\n");
        let id = git_dated_ok(&linked, T0 + 160, &["stash", "create"]).trim().to_string();
        git_ok(&linked, &["checkout", "-q", "--", "a.txt"]);
        let own = git_ok(&linked, &["rev-parse", "--absolute-git-dir"]).trim().to_string();
        std::fs::write(std::path::Path::new(&own).join("MERGE_AUTOSTASH"), format!("{id}\n")).unwrap();
    });
    let (git, ours) = (pair.git.with_extension("linked"), pair.native.with_extension("linked"));
    git_ok(&git, &["switch", "-q", "other"]);
    let notes = switch_branch_with_notices(&native(), &location(&ours), "other", &Cancel::new()).expect("the switch");
    assert!(notes.iter().any(|note| note.contains("Autostash exists")), "{notes:?}");
    let list = git_ok(&git, &["stash", "list", "--format=%H %gs"]);
    assert!(list.contains("autostash"), "{list}");
    assert_eq!(git_ok(&ours, &["stash", "list", "--format=%H %gs"]), list);
    assert_same("the main worktree", &pair);
}
