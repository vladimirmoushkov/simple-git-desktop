//! Port of the read side of `ChangesUnitTests.cs` (`ChangeSelectionTests`) and `ChangesGitTests.cs`.

mod common;

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use gpui::TestAppContext;
use sgd_core::{Change, Commit, CommitFile};
use sgd_workspace::workflow::{ChangeSection, ChangeSelection, CommitItem, FileItem};

use common::{Harness, Sandbox, pump};

fn change(path: &str, index: char, worktree: char, untracked: bool, unmerged: bool) -> Change {
    Change {
        path: path.into(),
        old_path: None,
        index_code: index,
        worktree_code: worktree,
        is_untracked: untracked,
        is_unmerged: unmerged,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

fn u(path: &str) -> Arc<FileItem> {
    Arc::new(FileItem::from_change(&change(path, '.', 'M', false, false), false))
}

fn s(path: &str) -> Arc<FileItem> {
    Arc::new(FileItem::from_change(&change(path, 'M', '.', false, false), true))
}

fn untracked(path: &str) -> Arc<FileItem> {
    Arc::new(FileItem::from_change(&change(path, '?', '?', true, false), false))
}

fn paths(selection: &ChangeSelection) -> Vec<&str> {
    selection.items().iter().map(|item| item.path.as_str()).collect()
}

fn moved(paths: &[&str]) -> HashSet<String> {
    paths.iter().map(|path| path.to_string()).collect()
}

// C#: ChangeSelectionTests.Restore_keeps_the_paths_in_the_owning_section_then_follows_them_to_the_other.
#[test]
fn restore_keeps_the_paths_in_the_owning_section_then_follows_them_to_the_other() {
    let unstaged = [u("a"), u("b"), u("c")];
    let previous = ChangeSelection::new(
        ChangeSection::Unstaged,
        vec![unstaged[0].clone(), unstaged[2].clone()],
        Some(unstaged[2].clone()),
    );
    let reread = [u("a"), u("b"), u("c")];
    let restored = ChangeSelection::restore(&previous, &reread, &[]);
    assert_eq!(restored.section(), ChangeSection::Unstaged);
    assert_eq!(paths(&restored), ["a", "c"]);
    assert!(Arc::ptr_eq(restored.primary().unwrap(), &reread[2]));

    // Staged elsewhere: R32 looks the same paths up in the other list.
    let staged = [s("a"), s("c")];
    let followed = ChangeSelection::restore(&previous, &[u("b")], &staged);
    assert_eq!(followed.section(), ChangeSection::Staged);
    assert_eq!(paths(&followed), ["a", "c"]);
    assert_eq!(followed.primary().unwrap().path, "c");

    assert!(ChangeSelection::restore(&previous, &[u("z")], &[]).is_empty());
}

// C#: ChangeSelectionTests.After_staging_the_selection_moves_to_the_file_that_took_its_place.
#[test]
fn after_staging_the_selection_moves_to_the_file_that_took_its_place() {
    let before = [u("a"), u("b"), u("c"), u("d")];
    let after = ChangeSelection::after_move(
        ChangeSection::Unstaged,
        &before,
        &moved(&["b"]),
        Some("b"),
        &[u("a"), u("c"), u("d")],
        &[s("b")],
    );
    assert_eq!(after.primary().unwrap().path, "c");
    assert_eq!(after.section(), ChangeSection::Unstaged);

    // The last file: the one before it.
    let last = ChangeSelection::after_move(
        ChangeSection::Unstaged,
        &before,
        &moved(&["d"]),
        Some("d"),
        &[u("a"), u("b"), u("c")],
        &[s("d")],
    );
    assert_eq!(last.primary().unwrap().path, "c");

    // Several files: the first file after the first moved one that is still there.
    let several = ChangeSelection::after_move(
        ChangeSection::Unstaged,
        &before,
        &moved(&["b", "c"]),
        Some("c"),
        &[u("a"), u("d")],
        &[s("b"), s("c")],
    );
    assert_eq!(several.primary().unwrap().path, "d");
}

// C#: ChangeSelectionTests.After_staging_everything_the_selection_follows_the_files_to_Staged.
#[test]
fn after_staging_everything_the_selection_follows_the_files_to_staged() {
    let before = [u("a"), u("b")];
    let after = ChangeSelection::after_move(
        ChangeSection::Unstaged,
        &before,
        &moved(&["a", "b"]),
        Some("b"),
        &[],
        &[s("a"), s("b")],
    );
    assert_eq!(after.section(), ChangeSection::Staged);
    assert_eq!(after.count(), 2);
    assert_eq!(after.primary().unwrap().path, "b");
}

// C#: ChangeSelectionTests.A_partially_staged_file_stays_and_is_not_reselected.
#[test]
fn a_partially_staged_file_stays_and_is_not_reselected() {
    // Unstaging a file that also has worktree edits: it leaves Staged, the next staged file is selected.
    let before = [s("a"), s("b")];
    let after =
        ChangeSelection::after_move(ChangeSection::Staged, &before, &moved(&["a"]), Some("a"), &[u("a")], &[s("b")]);
    assert_eq!(after.section(), ChangeSection::Staged);
    assert_eq!(after.primary().unwrap().path, "b");
}

// C#: ChangeSelectionTests.Section_commands_select_all_clear_and_invert.
#[test]
fn section_commands_select_all_clear_and_invert() {
    let list = [u("a"), u("b"), u("c")];
    let one = ChangeSelection::new(ChangeSection::Unstaged, vec![list[1].clone()], Some(list[1].clone()));
    assert!(ChangeSelection::can_select_all(ChangeSection::Unstaged, &list, &one));
    let all = ChangeSelection::all(ChangeSection::Unstaged, &list, &one);
    assert_eq!(all.count(), 3);
    assert!(Arc::ptr_eq(all.primary().unwrap(), &list[1]));
    assert!(!ChangeSelection::can_select_all(ChangeSection::Unstaged, &list, &all));
    let inverted = ChangeSelection::invert(ChangeSection::Unstaged, &list, &one);
    assert_eq!(paths(&inverted), ["a", "c"]);
    assert!(ChangeSelection::can_clear(ChangeSection::Unstaged, &one));
    assert!(!ChangeSelection::can_clear(ChangeSection::Staged, &one));
    // A selection in the other section counts as nothing selected here.
    let other = ChangeSelection::single(Some(&s("x")));
    assert_eq!(ChangeSelection::invert(ChangeSection::Unstaged, &list, &other).count(), 3);
}

// C#: ChangeSelectionTests.Selections_compare_by_files_section_and_primary.
#[test]
fn selections_compare_by_files_section_and_primary() {
    let (a, b) = (u("a"), u("b"));
    let section = ChangeSection::Unstaged;
    assert_eq!(
        ChangeSelection::new(section, vec![a.clone(), b.clone()], Some(b.clone())),
        ChangeSelection::new(section, vec![b.clone(), a.clone()], Some(b.clone()))
    );
    assert_ne!(
        ChangeSelection::new(section, vec![a.clone(), b.clone()], Some(a.clone())),
        ChangeSelection::new(section, vec![a.clone(), b.clone()], Some(b.clone()))
    );
    assert!(Arc::ptr_eq(ChangeSelection::new(section, vec![a.clone(), b.clone()], None).primary().unwrap(), &b));
    assert!(Arc::ptr_eq(ChangeSelection::new(section, vec![a.clone()], Some(b.clone())).primary().unwrap(), &a));
}

// C#: ChangeSelectionTests.Rows_name_the_file_its_status_and_section_for_screen_readers.
#[test]
fn rows_name_the_file_its_status_and_section_for_screen_readers() {
    let item = FileItem::from_change(&change("docs/notes/README.md", 'M', '.', false, false), true);
    assert_eq!(item.accessible_name(), "README.md in docs/notes, Modified, staged");
    assert_eq!(item.stage_action_name(), "Unstage README.md");
    assert_eq!(untracked("x.txt").letter.as_ref(), "U");
    assert_eq!(untracked("x.txt").status_word, "Untracked");
}

// C#: ChangeSelectionTests.History_rows_have_names_not_type_names (without `ToString` and `PropertyChanged`: Rust
// rows have no display text of their own, and the view reads `accessible_name` when it draws).
#[test]
fn history_rows_have_names_not_type_names() {
    let renamed = FileItem::from_commit_file(&CommitFile {
        path: "src/new.txt".into(),
        old_path: Some("lib/old.txt".into()),
        code: 'R',
    });
    assert_eq!(renamed.accessible_name(), "new.txt in src, Renamed from lib/old.txt");
    let modified = FileItem::from_commit_file(&CommitFile { path: "src/app.txt".into(), old_path: None, code: 'M' });
    assert_eq!(modified.accessible_name(), "app.txt in src, Modified");

    let now = Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap();
    let commit = CommitItem::new(Commit {
        id: "1f970a32c0ffee00000000000000000000000000".into(),
        parents: Vec::new(),
        author: "Ada".into(),
        date: "2026-12-01T12:00:00+00:00".into(),
        subject: "Fix the parser".into(),
    });
    assert_eq!(commit.accessible_name(now), format!("Fix the parser, {}, Ada, 5 days ago", commit.short_id));
    // The same row a day later.
    assert_eq!(commit.age(now + chrono::Duration::days(1)), "6 days ago");
    assert!(commit.set_unpushed(true));
    assert!(commit.accessible_name(now).ends_with(", not pushed"));
}

// C#: ChangesGitTests.Refresh_with_nothing_changed_keeps_lists_selection_and_comparison.
#[gpui::test]
fn refresh_with_nothing_changed_keeps_lists_selection_and_comparison(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("refresh_keeps");
    let repo = sandbox.repository("refresh", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    sandbox.write(&repo, "a.txt", "a changed\n");
    sandbox.write(&repo, "b.txt", "b changed\n");
    let app = Harness::open(cx, &repo);
    let comparison = app.changes.read_with(cx, |changes, _| changes.comparison().clone());
    let complete = |cx: &mut TestAppContext, path: &str| {
        comparison.read_with(cx, |comparison, _| {
            comparison.document().is_some_and(|shown| {
                shown.document.status() == sgd_model::Status::Complete && shown.request.path == path
            })
        })
    };
    assert!(pump(cx, |cx| complete(cx, "a.txt")));
    let (a, b) = (app.unstaged(cx, "a.txt"), app.unstaged(cx, "b.txt"));
    app.changes.update(cx, |changes, cx| {
        changes.set_selection(ChangeSelection::new(ChangeSection::Unstaged, vec![a, b.clone()], Some(b)), cx)
    });
    assert!(pump(cx, |cx| complete(cx, "b.txt")));
    let before = app.changes.read_with(cx, |changes, cx| {
        (changes.unstaged().clone(), changes.selection().clone(), changes.comparison().read(cx).document().cloned())
    });
    let loading_seen = std::rc::Rc::new(std::cell::Cell::new(false));
    let _watch = {
        let seen = loading_seen.clone();
        cx.update(|cx| {
            cx.observe(&comparison, move |comparison, cx| {
                if comparison.read(cx).is_loading() {
                    seen.set(true);
                }
            })
        })
    };
    app.refresh(cx);
    let after = app.changes.read_with(cx, |changes, cx| {
        (changes.unstaged().clone(), changes.selection().clone(), changes.comparison().read(cx).document().cloned())
    });
    assert!(Arc::ptr_eq(&before.0, &after.0));
    assert_eq!(before.1, after.1);
    assert!(Arc::ptr_eq(&before.2.unwrap().document, &after.2.unwrap().document));
    assert!(!loading_seen.get());

    // A selection the user cleared stays cleared.
    app.changes.update(cx, |changes, cx| changes.clear_selection(ChangeSection::Unstaged, cx));
    app.refresh(cx);
    assert!(app.changes.read_with(cx, |changes, _| changes.selection().is_empty()));
}

#[gpui::test]
fn a_file_below_a_folder_that_is_a_file_now_is_shown_as_deleted(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("file_for_folder");
    let repo = sandbox.repository("file_for_folder", &[]);
    std::fs::create_dir(repo.join("d")).unwrap();
    sandbox.write(&repo, "d/f.txt", "one\n");
    sandbox.commit(&repo, "Initial import");
    std::fs::remove_dir_all(repo.join("d")).unwrap();
    sandbox.write(&repo, "d", "a file now\n");
    let app = Harness::open(cx, &repo);
    let comparison = app.changes.read_with(cx, |changes, _| changes.comparison().clone());
    let deleted = app.unstaged(cx, "d/f.txt");
    app.changes.update(cx, |changes, cx| {
        changes.set_selection(ChangeSelection::single(Some(&deleted)), cx);
    });
    assert!(pump(cx, |cx| {
        comparison.read_with(cx, |comparison, _| {
            comparison.document().is_some_and(|shown| {
                shown.document.status() == sgd_model::Status::Complete && shown.request.path == "d/f.txt"
            })
        })
    }));
}
