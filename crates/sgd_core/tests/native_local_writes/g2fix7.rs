//! The words of the writer's messages follow the operation that asked: a file changed under it, the staged and the
//! changed files in one refusal, and the label of a path that is not text.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::checkout_guards::changes_for;
use sgd_core::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
use sgd_core::native_write::{set_failpoint, switch_branch, switch_branch_with_notices, worktree_writer};

/// `edit2` changes both `a.txt` and `b.txt`.
fn add_edit2_branch(pair: &Pair) {
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "edit2", "main"]);
        write(d, "a.txt", "a2\n");
        write(d, "b.txt", "b2\n");
        git_ok(d, &["add", "a.txt", "b.txt"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "edit2"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
}

/// Staged files and files changed in the working folder: Git prints a list for each kind, under one "Aborting".
#[test]
fn a_staged_file_and_a_changed_file_are_two_lists_in_one_refusal_like_gits() {
    let sb = Sandbox::new("g2fix7_one_list");
    let pair = Pair::new(&sb);
    add_edit2_branch(&pair);
    pair.both(|d| {
        write(d, "a.txt", "staged work\n");
        git_ok(d, &["add", "a.txt"]);
        write(d, "a.txt", "a\n");
        write(d, "b.txt", "b changed in the folder\n");
    });
    let oracle = git_try(&pair.git, &["switch", "-q", "edit2"]);
    assert!(!oracle.ok(), "{}", oracle.text());
    let error = switch_branch(&native(), &pair.location(), "edit2", &Cancel::new()).expect_err("must refuse");
    let text = error.to_string();
    assert_eq!(text.matches("would be overwritten by checkout").count(), 2, "{text}");
    assert_eq!(
        text.trim(),
        format!("{}\n{}", oracle.stdout.trim(), oracle.stderr.trim()).trim(),
        "git: {}",
        oracle.text()
    );
    assert_same("refused switch with a staged and a changed file", &pair);
}

/// A removal asks in its own words: "removal", "remove the worktree", and the notice for a file that changed under it.
#[test]
fn a_removal_is_refused_and_noticed_in_its_own_words() {
    let sb = Sandbox::new("g2fix7_removal");
    let pair = Pair::new(&sb);
    let d = pair.native.clone();
    write(&d, "a.txt", "staged work\n");
    git_ok(&d, &["add", "a.txt"]);
    write(&d, "a.txt", "a\n");
    write(&d, "b.txt", "b changed in the folder\n");
    let repo = git2::Repository::open(&d).unwrap();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let empty = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
    let changes = changes_for(&repo, Some(&head), &empty, "remove a worktree").unwrap();
    let git = native();
    let location = pair.location();
    let request = MoveRequest {
        git: &git,
        location: &location,
        operation: "remove a worktree",
        wording: Wording::REMOVE_WORKTREE,
        changes: &changes,
        reading: sgd_core::native_write::worktree_guard::Reading::new(&sgd_core::Cancel::new()),
    };
    let error = match prove_move(&request, &repo, &repo.index().unwrap()) {
        Ok(_) => panic!("the staged and the changed file must refuse the removal"),
        Err(error) => error.to_string(),
    };
    // `git worktree remove` does not list files: it says the folder contains modified or untracked files, and ours adds that nothing was deleted (the folder as
    // the engine resolved it, which may spell a long name where the fixture's path has a short one)
    assert!(
        error.trim().starts_with("fatal: '")
            && error.trim().ends_with(
                "/native' contains modified or untracked files, use --force to delete it\nNothing was deleted."
            ),
        "{error}"
    );
    // clean again: the proof passes, a file saved before the writer runs is kept, and the notice says what was going on
    git_ok(&d, &["reset", "-q", "--hard"]);
    let mut index = repo.index().unwrap();
    index.read(true).unwrap();
    let token = prove_move(&request, &repo, &index).expect("a clean worktree can be removed");
    write(&d, "a.txt", "saved after the proof, and longer\n");
    let applied = worktree_writer::apply(token, &repo, &mut index).expect("the removal runs");
    assert_eq!(
        applied.notices,
        vec!["a.txt changed while the worktree was being removed and was left as it is".to_string()]
    );
    assert_eq!(read(&d, "a.txt"), "saved after the proof, and longer\n");
}

/// The same notice for a switch says the branch was being switched.
#[test]
fn a_file_saved_under_a_switch_is_noticed_in_the_switchs_words() {
    let sb = Sandbox::new("g2fix7_switch_notice");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let d = pair.native.clone();
    let editing = d.clone();
    // `other` has c.txt only; the edit branch removes nothing, so go back from edit to main: a.txt and z.txt change
    git_ok(&d, &["switch", "-q", "edit"]);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:removals" {
            std::fs::write(editing.join("z.txt"), "saved late, and longer than before\n").unwrap();
        }
        None
    })));
    let result = switch_branch_with_notices(&native(), &pair.location(), "main", &Cancel::new());
    set_failpoint(None);
    let notices = result.expect("the switch finishes");
    assert_eq!(notices, vec!["z.txt changed while the branch was being switched and was left as it is".to_string()]);
}

/// The sentences about the operation read as sentences, whatever the operation is called.
#[test]
fn the_interruption_sentences_name_the_operation_as_a_verb_phrase() {
    let partial =
        sgd_core::native_write::PartialWrite { operation: "remove a worktree".into(), detail: "Run it again.".into() };
    assert_eq!(partial.to_string(), "The attempt to remove a worktree stopped halfway. Run it again.");
    let held = sgd_core::native_write::LockHeld {
        operation: "switch branches".into(),
        lock: "index.lock".into(),
        folder: None,
    };
    assert!(
        held.to_string().starts_with(
            "Another program is using this repository, so the attempt to switch branches did not go ahead and nothing was changed (index.lock exists)."
        ),
        "{held}"
    );
}

/// A path that is not text is refused in the caller's words.
#[test]
fn a_path_that_is_not_text_names_the_operation_that_asked() {
    let sb = Sandbox::new("g2fix7_not_text");
    let pair = Pair::new(&sb);
    let repo = git2::Repository::open(&pair.native).unwrap();
    let blob = repo.blob(b"x\n").unwrap();
    let mut builder = repo.treebuilder(None).unwrap();
    builder.insert(b"\xff.txt".as_slice(), blob, 0o100644).unwrap();
    let tree = repo.find_tree(builder.write().unwrap()).unwrap();
    let error = changes_for(&repo, None, &tree, "pull").expect_err("refused");
    let text = error.to_string();
    assert!(text.contains("pull") && !text.contains("switch branches"), "{text}");
}

/// A submodule folder that holds files and is going gives the reason in the caller's words, not the switch's.
#[test]
fn a_submodule_folder_that_is_going_says_why_in_the_callers_words() {
    let sb = Sandbox::new("g2fix7_submodule_words");
    let pair = Pair::new(&sb);
    write(&pair.native, "sub/loose.txt", "a loose file\n");
    let mut change = sgd_core::native_write::checkout_guards::Change {
        path: "sub".into(),
        old: Some((git2::Oid::from_str("1111111111111111111111111111111111111111").unwrap(), 0o160000)),
        new: None,
    };
    let ask = |wording: Wording, change: &sgd_core::native_write::checkout_guards::Change| {
        sgd_core::native_write::checkout_guards::refuse_submodule_removal(
            &pair.native,
            "do it",
            wording.submodule_gone,
            std::slice::from_ref(change),
        )
    };
    // (a switch leaves the folder where it is: g2_f01_submodule.rs)
    ask(Wording::SWITCH, &change).unwrap();
    let text = ask(Wording::REMOVE_WORKTREE, &change).expect_err("a folder with files is refused").to_string();
    assert!(text.contains("belongs to the worktree you are removing") && !text.contains("switching"), "{text}");
    change.new = Some((change.old.unwrap().0, 0o100644));
    let text = ask(Wording::SWITCH, &change).expect_err("a file would take its place").to_string();
    assert!(text.contains("this would put files where the submodule sub is"), "{text}");
}
