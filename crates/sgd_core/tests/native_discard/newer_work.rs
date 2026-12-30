//! What the person, an editor or a hook writes while a discard or its Undo runs is still there afterwards, whatever the
//! moment; and what the discard took is on the disk or in the stash list, whatever goes wrong.

use super::*;
use crate::common::every_step::{EveryStep, same_times, settle};
use std::path::PathBuf;

/// Runs `work` with `at` called at every named step (it says what becomes of the step).
fn with_steps<T>(at: impl FnMut(&str) -> Option<bool> + 'static, work: impl FnOnce() -> T) -> T {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            sgd_core::native_write::set_failpoint(None);
        }
    }
    sgd_core::native_write::set_failpoint(Some(Box::new(at)));
    let _off = Off;
    work()
}

/// How a program saves a file.
#[derive(Debug, Clone, Copy)]
enum Save {
    InPlace,
    /// A new file is given the name, as many editors do.
    Renamed,
    /// As long as what was discarded, with the times of the file that is there.
    SameSizeAndTime,
}

const NEWER: &str = "one\nSIX\nthree\n";

fn save(how: Save, dir: &Path, name: &str) {
    let path = dir.join(name);
    let time = std::fs::symlink_metadata(&path).and_then(|meta| meta.modified()).ok();
    match how {
        Save::InPlace => write(dir, name, NEWER),
        Save::Renamed => {
            write(dir, "saved.tmp", NEWER);
            std::fs::rename(dir.join("saved.tmp"), &path).unwrap();
        }
        Save::SameSizeAndTime => {
            write(dir, name, NEWER);
            if let Some(time) = time {
                std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            }
        }
    }
}

/// Everything that is in the stash list: each version of `name` in the commits of the entries.
fn in_the_list(dir: &Path, name: &str) -> Vec<String> {
    let entries = git_ok(dir, &["stash", "list", "--format=%H"]);
    let mut found = Vec::new();
    for entry in entries.lines() {
        for part in ["", "^2", "^3"] {
            let shown = git_try(dir, &["show", &format!("{entry}{part}:{name}")]);
            if shown.ok() {
                found.push(shown.stdout);
            }
        }
    }
    found
}

/// The scenes: what is set up, the list, the files chosen, and the one that is saved meanwhile.
type Case = (&'static str, fn(&Path), DiscardList, &'static [&'static str], &'static str);

const CASES: &[Case] = &[
    ("changed", two_changed, DiscardList::Unstaged, &["a.txt", "b.txt"], "a.txt"),
    ("new", new_and_changed, DiscardList::Unstaged, &["new.txt", "b.txt"], "new.txt"),
    ("staged", staged_twice, DiscardList::Staged, &["a.txt", "b.txt"], "a.txt"),
    ("converted", with_other_line_ends, DiscardList::Unstaged, &["a.txt", "b.txt"], "a.txt"),
];

fn two_changed(dir: &Path) {
    change_a(dir);
    write(dir, "b.txt", "changed bee\n");
}

fn new_and_changed(dir: &Path) {
    write(dir, "new.txt", "one\nTWO\nthree\n");
    write(dir, "b.txt", "changed bee\n");
}

fn staged_twice(dir: &Path) {
    write(dir, "b.txt", "staged bee\n");
    write(dir, "a.txt", "staged\n");
    git_ok(dir, &["add", "a.txt", "b.txt"]);
    change_a(dir);
}

/// Undo writes this file twice: as a checkout does, then with the bytes that it had.
fn with_other_line_ends(dir: &Path) {
    git_ok(dir, &["config", "core.autocrlf", "input"]);
    write(dir, "a.txt", "one\r\nTWO\nthree\n");
    write(dir, "b.txt", "changed bee\n");
}

/// The scene, with files that are older than the index. Once (it takes its time) also with files that are as new as the index:
/// they are read again for it, which makes more steps.
fn prepared(sb: &Sandbox, setup: fn(&Path), is_first: bool) -> Vec<PathBuf> {
    let ages: &[bool] = if is_first { &[false, true] } else { &[false] };
    let scene = |is_young: &bool| {
        let dir = sb.path(&format!("engine, young {is_young}"));
        fixture(&dir);
        setup(&dir);
        settle(&dir, *is_young);
        dir
    };
    ages.iter().map(scene).collect()
}

/// Not for a save in place while the app writes this very file, from its creation to its last byte: both write into one file
/// then, as with Git's own writes.
fn is_within_the_write(how: Save, step: &str, name: &str) -> bool {
    !matches!(how, Save::Renamed) && step == format!("worktree:write:{name}")
}

/// A save at each step of the discard, then Undo.
#[test]
fn a_save_at_any_step_of_the_discard_is_never_lost() {
    for (name, setup, list, chosen, saved) in CASES {
        for how in [Save::InPlace, Save::Renamed, Save::SameSizeAndTime] {
            let sb = Sandbox::new(name);
            let scenes = prepared(&sb, *setup, *name == CASES[0].0 && matches!(how, Save::InPlace));
            let runs = scenes.iter().flat_map(|scene| EveryStep::default().map(move |run| (scene, run)));
            for (number, (scene, run)) in runs.enumerate() {
                let dir = sb.path(&format!("run {number}"));
                copy_folder(scene, &dir);
                same_times(scene, &dir);
                // (a stash has the text with Git's line ends)
                let was = read(&dir, saved).replace("\r\n", "\n");
                let git = engine();
                let seen = preview(&git, &dir, *list, chosen).unwrap();
                let (this, folder) = (run.clone(), dir.clone());
                let hook = move |step: &str| {
                    if this.is_at(step) && !is_within_the_write(how, step, saved) {
                        save(how, &folder, saved);
                    }
                    None
                };
                let done = with_steps(hook, || git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()));
                let Some(reached) = run.reached() else { continue };
                if is_within_the_write(how, &reached.name, saved) {
                    continue;
                }
                let told = format!("{name}, {how:?} at {reached:?}: {done:?}");
                assert_eq!(read(&dir, saved), NEWER, "the newer work is gone: {told}");
                let Ok(done) = done else {
                    assert_eq!(stash_list(&dir), "", "{told}");
                    continue;
                };
                assert!(in_the_list(&dir, saved).contains(&was), "no copy: {told}");
                let is_named = done.notices.iter().any(|notice| notice.contains(saved));
                assert_eq!(done.left.iter().any(|path| path == saved), is_named, "{told}");
                let undone = git.undo_discard(&location(&dir), &done, None, &Cancel::new());
                assert_eq!(read(&dir, saved), NEWER, "Undo wrote over it: {told}; {undone:?}");
                assert!(in_the_list(&dir, saved).contains(&was), "Undo dropped the copy: {told}; {undone:?}");
            }
        }
    }
}

/// The same at each step of Undo.
#[test]
fn a_save_at_any_step_of_undo_is_never_lost() {
    for (name, setup, list, chosen, saved) in CASES {
        for how in [Save::InPlace, Save::Renamed, Save::SameSizeAndTime] {
            let sb = Sandbox::new(name);
            let scenes = prepared(&sb, *setup, *name == CASES[0].0 && matches!(how, Save::InPlace));
            let runs = scenes.iter().flat_map(|scene| EveryStep::default().map(move |run| (scene, run)));
            for (number, (scene, run)) in runs.enumerate() {
                let dir = sb.path(&format!("run {number}"));
                copy_folder(scene, &dir);
                same_times(scene, &dir);
                // (a stash has the text with Git's line ends)
                let was = read(&dir, saved).replace("\r\n", "\n");
                let git = engine();
                let done = discard(&git, &dir, *list, chosen).unwrap();
                let (this, folder) = (run.clone(), dir.clone());
                let hook = move |step: &str| {
                    if this.is_at(step) && !is_within_the_write(how, step, saved) {
                        save(how, &folder, saved);
                    }
                    None
                };
                let undone = with_steps(hook, || git.undo_discard(&location(&dir), &done, None, &Cancel::new()));
                let Some(reached) = run.reached() else { continue };
                if is_within_the_write(how, &reached.name, saved) {
                    continue;
                }
                let told = format!("{name}, {how:?} at {reached:?}: {undone:?}");
                assert_eq!(read(&dir, saved), NEWER, "the newer work is gone: {told}");
                // (saved after Undo had put the file back: then the person saw it, and wrote over it)
                let was_back = matches!(&undone, Ok(notices) if notices.is_empty());
                assert!(was_back || in_the_list(&dir, saved).contains(&was), "no copy: {told}");
            }
        }
    }
}

/// The old file is gone and the new one could not be written (a disk that fails): the copy alone has what was there. Undo
/// brings that file back too.
#[test]
fn a_file_that_could_not_be_written_is_brought_back_by_undo() {
    for list in [DiscardList::Unstaged, DiscardList::Staged] {
        let (_sb, dir) = case("not-written");
        two_changed(&dir);
        if list == DiscardList::Staged {
            git_ok(&dir, &["add", "a.txt", "b.txt"]);
        }
        let before = state(&dir);
        let git = engine();
        let seen = preview(&git, &dir, list, &["a.txt", "b.txt"]).unwrap();
        let fails = |step: &str| (step == "worktree:create:a.txt").then_some(false);
        let done = with_steps(fails, || git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new())).unwrap();
        assert!(done.notices.iter().any(|notice| notice.contains("a.txt was not written")), "{:?}", done.notices);
        assert_eq!(done.left, ["a.txt"]);
        assert!(!dir.join("a.txt").exists());
        assert_eq!(done.restored, ["b.txt"]);
        let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
        assert_eq!(notices, Vec::<String>::new());
        assert_eq!(state(&dir), before, "{list:?}");
        assert_eq!(stash_list(&dir), "");
    }
}

/// What a discard says about the next step when something is in its way: only where the reason tells what to do. After a
/// cancel nothing is to be fixed, and in another folder the list shows what nobody chose.
#[test]
fn the_next_step_is_named_only_where_the_reason_tells_it() {
    const NEXT: &str = "Fix that, then discard again those of the chosen files that the list still shows.";
    type Act = fn(&Path, &Cancel) -> Option<bool>;
    let object = |dir: &Path| {
        let id = git_ok(dir, &["cat-file", "blob", "HEAD:large.bin"]);
        let id = id.lines().find_map(|line| line.strip_prefix("oid sha256:")).unwrap().to_string();
        dir.join(format!(".git/lfs/objects/{}/{}/{id}", &id[..2], &id[2..4]))
    };
    // the step, what happens there, what is said, and whether the next step is
    let rows: &[(&str, Act, &str, bool)] = &[
        ("discard:index", |_, _| Some(false), "The index could not be saved", true),
        (
            "worktree:create:large.bin",
            |_, cancel| {
                cancel.cancel();
                None
            },
            "halfway. It was cancelled",
            false,
        ),
        (
            "worktree:create:large.bin",
            |dir, _| {
                let object = std::fs::read_to_string(dir.join(".git/object-of-large")).unwrap();
                std::fs::write(object, "another content").unwrap();
                None
            },
            "was changed after it had been checked",
            false,
        ),
        #[cfg(unix)]
        (
            "worktree:writes",
            |dir, _| {
                std::fs::rename(dir, dir.with_extension("away")).unwrap();
                std::fs::create_dir(dir).unwrap();
                std::fs::write(dir.join("a.txt"), "of another folder\n").unwrap();
                None
            },
            "replaced by another one",
            false,
        ),
    ];
    for (at, act, words, is_named) in rows {
        let (_sb, dir) = case("next-step");
        write(&dir, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
        let git = engine();
        std::fs::write(dir.join("large.bin"), vec![b'1'; 600_000]).unwrap();
        git.stage(&location(&dir), &git.status(&location(&dir)).unwrap().changes).unwrap();
        git_ok(&dir, &["-c", "filter.lfs.clean=cat", "commit", "-q", "-m", "large"]);
        std::fs::write(dir.join(".git/object-of-large"), object(&dir).to_str().unwrap()).unwrap();
        std::fs::write(dir.join("large.bin"), vec![b'2'; 600_000]).unwrap();
        change_a(&dir);
        write(&dir, "new.txt", "new\n");
        let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt", "large.bin", "new.txt"]).unwrap();
        let cancel = Cancel::new();
        let (folder, cancels, mut is_over) = (dir.clone(), cancel.clone(), false);
        let hook = move |step: &str| {
            if step != *at || is_over {
                return None;
            }
            is_over = true;
            act(&folder, &cancels)
        };
        let said = with_steps(hook, || git.discard(&location(&dir), &seen, &keep(), None, &cancel));
        let said = format!("{:#}", said.expect_err("a discard that stopped"));
        println!("{at}: {said}");
        assert!(said.contains("stopped halfway") && said.contains(words), "{at}: {said}");
        assert!(said.contains("The copy is in the stash list"), "{at}: {said}");
        assert_eq!(said.contains(NEXT), *is_named, "{at}: {said}");
        assert_eq!(said.contains("Fix that"), *is_named, "{at}: {said}");
        let is_away = dir.with_extension("away").exists();
        let place = if is_away { dir.with_extension("away") } else { dir.clone() };
        assert_eq!(git_ok(&place, &["show", "stash@{0}:a.txt"]), "one\nTWO\nthree\n", "{at}");
        assert_eq!(git_ok(&place, &["show", "stash@{0}^3:new.txt"]), "new\n", "{at}");
        assert!(git_ok(&place, &["show", "stash@{0}:large.bin"]).starts_with("version https://git-lfs"), "{at}");
        if is_away {
            assert_eq!(files(&dir).into_keys().collect::<Vec<_>>(), ["a.txt"], "the other folder");
            assert_eq!(read(&dir, "a.txt"), "of another folder\n");
        } else if !is_named {
            assert!(std::fs::read(dir.join("large.bin")).unwrap() == vec![b'2'; 600_000], "{at}: as it was");
        }
    }
}

/// No right to write there, and a content that is gone after the check: the file is left and named, and the discard goes on
/// to its end.
#[cfg(unix)]
#[test]
fn what_cannot_be_written_does_not_stop_the_discard() {
    use std::os::unix::fs::PermissionsExt;
    for is_right in [true, false] {
        let (_sb, dir) = case("goes-on");
        write(&dir, "b.txt", "changed bee\n");
        write(&dir, "sub/c.txt", "changed sea\n");
        let git = engine();
        let seen = preview(&git, &dir, DiscardList::Unstaged, &["b.txt", "sub/c.txt"]).unwrap();
        let folder = dir.clone();
        let hook = move |step: &str| {
            if step == "worktree:writes" {
                if is_right {
                    std::fs::set_permissions(folder.join("sub"), std::fs::Permissions::from_mode(0o555)).unwrap();
                } else {
                    let id = git_ok(&folder, &["rev-parse", ":sub/c.txt"]);
                    std::fs::remove_file(folder.join(format!(".git/objects/{}/{}", &id[..2], id[2..].trim()))).unwrap();
                }
            }
            None
        };
        let done = with_steps(hook, || git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()));
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let done = done.unwrap();
        println!("no right {is_right}: left {:?}, {:?}", done.left, done.notices);
        assert_eq!(
            (done.restored.as_slice(), done.left.as_slice()),
            (&["b.txt".to_string()][..], &["sub/c.txt".to_string()][..])
        );
        assert!(done.notices.iter().any(|notice| notice.contains("sub/c.txt")), "{:?}", done.notices);
        assert!(!done.notices.iter().any(|notice| notice.contains("Fix that")), "{:?}", done.notices);
        assert_eq!(read(&dir, "sub/c.txt"), "changed sea\n");
        assert_eq!(git_ok(&dir, &["show", "stash@{0}:sub/c.txt"]), "changed sea\n");
    }
}

/// A file that the discard left alone is in the copy as it was when the question was answered: Undo of the others does not
/// drop the only place that has it.
#[test]
fn undo_keeps_a_copy_that_has_more_than_it_brought_back() {
    let (_sb, dir) = case("left-alone");
    two_changed(&dir);
    let git = engine();
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt", "b.txt"]).unwrap();
    let folder = dir.clone();
    let saves = move |step: &str| {
        if step == "discard:files" {
            save(Save::InPlace, &folder, "a.txt");
        }
        None
    };
    let done = with_steps(saves, || git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new())).unwrap();
    assert_eq!(done.restored, ["b.txt"]);
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!((read(&dir, "a.txt").as_str(), read(&dir, "b.txt").as_str()), (NEWER, "changed bee\n"));
    assert!(notices.iter().any(|notice| notice.contains("a.txt") && notice.contains("stash list")), "{notices:?}");
    assert_eq!(git_ok(&dir, &["show", "stash@{0}:a.txt"]), "one\nTWO\nthree\n");
}

/// A discard that is over has no part in the next stash (`sgd-written` is what a stash that stopped leaves).
#[test]
fn a_stash_after_a_discard_that_left_a_file_is_made() {
    let (_sb, dir) = case("stash-after");
    write(&dir, "b.txt", "changed bee\n");
    write(&dir, "new.txt", "new\n");
    let git = engine();
    let seen = preview(&git, &dir, DiscardList::Unstaged, &["new.txt", "b.txt"]).unwrap();
    let fails = |step: &str| (step == "worktree:create:b.txt").then_some(false);
    let done = with_steps(fails, || git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new())).unwrap();
    assert_eq!(done.deleted, ["new.txt"]);
    write(&dir, "b.txt", "changed bee\n");
    let pushed = git.stash(&location(&dir), Some("mine"), true, &Cancel::new());
    assert!(pushed.as_ref().is_ok_and(|pushed| pushed.created), "{pushed:?}");
}

/// Undo says where the copy is only while it is there.
#[test]
fn a_refused_undo_says_whether_the_copy_is_still_there() {
    let (_sb, dir) = case("dropped");
    change_a(&dir);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    write(&dir, "a.txt", "newer\n");
    let say = || format!("{:#}", git.undo_discard(&location(&dir), &done, None, &Cancel::new()).expect_err("undone"));
    assert!(say().contains("The copy is in the stash list"), "{}", say());
    git_ok(&dir, &["stash", "drop", "-q"]);
    assert!(!say().contains("is in the stash list"), "{}", say());
    // dropped and pruned, with the file as the discard left it
    write(&dir, "a.txt", "one\ntwo\nthree\n");
    git_ok(&dir, &["gc", "-q", "--prune=now"]);
    let before = state(&dir);
    assert!(!say().contains("is in the stash list"), "{}", say());
    assert_eq!(state(&dir), before);
}

/// Dropped from the list only: the objects are still there, and Undo needs no more.
#[test]
fn undo_works_after_the_entry_was_dropped() {
    let (_sb, dir) = case("dropped-only");
    staged_and_more(&dir);
    write(&dir, "new.txt", "new\n");
    let before = state(&dir);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt", "new.txt"]).unwrap();
    git_ok(&dir, &["stash", "drop", "-q"]);
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!((notices, state(&dir)), (Vec::new(), before));
}

/// The stash list cannot be read when Undo is over: the files are back, which is what the answer says.
#[test]
fn a_list_that_cannot_be_read_does_not_make_an_error_of_a_finished_undo() {
    let (_sb, dir) = case("unreadable-list");
    change_a(&dir);
    let before = state(&dir);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    std::fs::write(dir.join(".git/logs/refs/stash"), b"this is no line of a reflog\n").unwrap();
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!(state(&dir), before);
    assert!(notices.iter().any(|notice| notice.contains("stash list")), "{notices:?}");
}

/// Pressed twice, and a second discard of the same file in between.
#[test]
fn undo_pressed_twice_and_after_another_discard_changes_nothing() {
    let (_sb, dir) = case("twice");
    change_a(&dir);
    let git = engine();
    let first = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    write(&dir, "a.txt", "another change\n");
    let second = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    assert_eq!(stash_list(&dir).lines().count(), 2);
    // the file is as both left it: each Undo brings its own back, and drops its own copy
    assert!(git.undo_discard(&location(&dir), &second, None, &Cancel::new()).unwrap().is_empty());
    assert_eq!(read(&dir, "a.txt"), "another change\n");
    for done in [&second, &first] {
        let before = (state(&dir), stash_list(&dir));
        assert!(git.undo_discard(&location(&dir), done, None, &Cancel::new()).is_err());
        assert_eq!((state(&dir), stash_list(&dir)), before);
    }
    git_ok(&dir, &["restore", "a.txt"]);
    assert!(git.undo_discard(&location(&dir), &first, None, &Cancel::new()).unwrap().is_empty());
    assert_eq!((read(&dir, "a.txt").as_str(), stash_list(&dir).as_str()), ("one\nTWO\nthree\n", ""));
}
